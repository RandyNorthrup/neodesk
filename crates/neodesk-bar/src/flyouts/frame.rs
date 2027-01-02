// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The flyouts' shared frame: rose gold glass panels that hang from their bar item, as desktop-menus drew them
//! (`neodesk.bar.flyouts.frame`).
//!
//! The same look (desktop-menus' CSS, scoped to the flyout windows so nothing else in the bar's process is restyled)
//! and the same behaviour: a click anywhere else closes the flyout (a transparent layer under it catches a click
//! outside the bar; the bar closes it on a click of its own, or swaps in another item's), and so do Esc and the focus
//! moving elsewhere. While a flyout is on screen the bar shows no tooltip ([`any_open`]). A menu is a table of sections of items with a search box: type to filter, arrows to move, Enter
//! to choose. The chosen action comes back through a callback once the flyout has closed, and a menu is updated in
//! place when what it shows changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib, pango};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use indexmap::IndexMap;

use crate::{layer, log, theming};

/// Longer names are shortened with an ellipsis.
pub const NAME_MAX: usize = 28;
/// Uniform logical width shared by every bar flyout panel (Clock, Sound, Wi-Fi, Bluetooth, Power, Notifications).
pub const FLYOUT_WIDTH: i32 = 420;
const MAX_LIST_HEIGHT: i32 = 620;
/// Timeout for asking the warm process to open Settings before launching it directly.
const SETTINGS_CALL_TIMEOUT: Duration = Duration::from_millis(500);
/// Settle window before a focus check may dismiss the flyout.
const FOCUS_SETTLE: Duration = Duration::from_millis(150);
/// Minimum distance from the screen edges.
const EDGE_GAP: i32 = 8;
const ROW_SPACING: i32 = 8;
const METER_BARS: i64 = 4;
/// Percent per bar.
const METER_STEP: i64 = 25;
const METER_BAR_WIDTH: i32 = 4;
const METER_BAR_BASE: i32 = 4;
const METER_BAR_RISE: i32 = 3;
const CONTROL_VALUE_CHARS: i32 = 5;
const CONTROL_LABEL_MAX_CHARS: i32 = 12;
const SLIDER_MIN_WIDTH: i32 = 140;
const METER_TEXT_CHARS: i32 = 4;
/// The popup's own key handler (GTK adds others to every window).
const KEYS_CONTROLLER: &str = "flyout-keys";
/// Every flyout rule, installed once per display (the Python bar's `frame.CSS`: the windows' backgrounds, then the
/// frosted rose gold glass panel, whose backdrop-filter makes GTK ask Hyprland to blur what is behind it).
pub const CSS: &str = concat!(
    "
window.dropdown { background: transparent; }
window.click-catcher { background: rgba(0, 0, 0, 0.004); }
",
    neodesk_services::shared_css!()
);

/// What a chosen row does.
pub type Action = Rc<dyn Fn()>;

/// What a column holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// Text.
    Text,
    /// The name (ellipsized, bold when current).
    Name,
    /// Text followed by four bars filled from the row's meters.
    Meter,
}

/// How a column is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    /// Its key in a row's cells.
    pub key: &'static str,
    /// Right-aligned.
    pub end: bool,
    /// Dimmed.
    pub dim: bool,
    /// What it holds.
    pub content: Content,
    /// Minimum character width reserved so dynamic values (e.g. "Muted") never widen the flyout.
    pub min_chars: Option<i32>,
    /// Maximum character width before ellipsizing (keeps compact columns inside [`FLYOUT_WIDTH`]).
    pub max_chars: Option<i32>,
}

impl Column {
    /// A plain column.
    #[must_use]
    pub const fn plain(key: &'static str) -> Self {
        Self { key, end: false, dim: false, content: Content::Text, min_chars: None, max_chars: None }
    }

    /// Reserve a minimum character width for this column.
    #[must_use]
    pub const fn with_min_chars(mut self, chars: i32) -> Self {
        self.min_chars = Some(chars);
        self
    }

    /// Ellipsize text beyond `chars` characters.
    #[must_use]
    pub const fn with_max_chars(mut self, chars: i32) -> Self {
        self.max_chars = Some(chars);
        self
    }

    /// A dimmed column.
    #[must_use]
    pub const fn dim(key: &'static str) -> Self {
        Self { dim: true, ..Self::plain(key) }
    }

    /// The name column.
    #[must_use]
    pub const fn name(key: &'static str) -> Self {
        Self { content: Content::Name, ..Self::plain(key) }
    }

    /// A meter column.
    #[must_use]
    pub const fn meter(key: &'static str) -> Self {
        Self { content: Content::Meter, ..Self::plain(key) }
    }

    /// A dimmed column, right-aligned.
    #[must_use]
    pub const fn dim_end(key: &'static str) -> Self {
        Self { end: true, ..Self::dim(key) }
    }
}

/// A row's cells: column key → text, or a single "label" for a full-width row (in the order they were given).
pub type Cells = IndexMap<String, String>;

/// Cells from pairs.
#[must_use]
pub fn cells(pairs: &[(&str, &str)]) -> Cells {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// A full-width row's cells.
#[must_use]
pub fn label(text: &str) -> Cells {
    cells(&[("label", text)])
}

/// A row. Rows without an action are dimmed and cannot be chosen; `key` keeps the selection on the same row when the
/// menu is updated.
#[derive(Clone)]
pub struct Item {
    /// What it shows.
    pub cells: Cells,
    /// What choosing it does.
    pub action: Option<Action>,
    /// The current choice.
    pub active: bool,
    /// Meter columns' fill, by column key.
    pub meters: IndexMap<String, Option<i64>>,
    /// Its identity across updates.
    pub key: String,
}

impl Item {
    /// A row with these cells; its key is its cells (as `json.dumps(cells, sort_keys=True)`).
    #[must_use]
    pub fn new(cells: Cells, action: Option<Action>) -> Self {
        let mut sorted: Vec<(&String, &String)> = cells.iter().collect();
        sorted.sort();
        let object: serde_json::Map<String, serde_json::Value> =
            sorted.into_iter().map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone()))).collect();
        let key =
            neodesk_core::pyjson::dumps(&serde_json::Value::Object(object), neodesk_core::pyjson::Style::default());
        Self { cells, action, active: false, meters: IndexMap::new(), key }
    }

    /// The same row, marked as the current choice (or not).
    #[must_use]
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// The same row with its meters.
    #[must_use]
    pub fn meters(mut self, meters: &[(&str, Option<i64>)]) -> Self {
        self.meters = meters.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        self
    }

    /// The same row with an identity of its own.
    #[must_use]
    pub fn key(mut self, key: &str) -> Self {
        key.clone_into(&mut self.key);
        self
    }
}

/// A titled group of rows, with optional column headers.
#[derive(Clone, Default)]
pub struct Section {
    /// Its heading.
    pub title: String,
    /// Column headers.
    pub headers: Option<Cells>,
    /// Its rows.
    pub items: Vec<Item>,
}

impl Section {
    /// A section with a heading and optional headers.
    #[must_use]
    pub fn new(title: &str, headers: Option<Cells>) -> Self {
        Self { title: title.to_owned(), headers, items: Vec::new() }
    }
}

/// A mute toggle button next to a slider (clickable speaker or microphone icon).
#[derive(Clone)]
pub struct ControlMute {
    /// Icon name when unmuted.
    pub icon: &'static str,
    /// Icon name when muted.
    pub muted_icon: &'static str,
    /// Current muted state.
    pub muted: bool,
    /// Underlying unmuted value to snap back to when unmuting.
    pub restore_value: i64,
    /// Called with the new muted state when clicked.
    pub on_toggle: Rc<dyn Fn(bool)>,
}

/// A live slider above the list (a volume or brightness): its change callback gets each new value at once.
#[derive(Clone)]
pub struct Control {
    /// Stable identity across live updates (defaults to `label`).
    pub key: String,
    /// Its name (used for accessibility, tooltips, and optional text label).
    pub label: String,
    /// Whether to display the text label next to the slider (false when an icon button represents it).
    pub show_label: bool,
    /// Minimum slider value (0 for audio/keyboard, 1 for display brightness).
    pub min: i64,
    /// Its displayed value (0 while muted).
    pub value: i64,
    /// Told each new value.
    pub on_change: Rc<dyn Fn(i64)>,
    /// What follows the value ("%").
    pub suffix: String,
    /// Optional clickable mute button beside the slider.
    pub mute: Option<ControlMute>,
}

impl Control {
    /// A slider in percent.
    #[must_use]
    pub fn new(label: &str, value: i64, on_change: Rc<dyn Fn(i64)>) -> Self {
        Self {
            key: label.to_owned(),
            label: label.to_owned(),
            show_label: true,
            min: 0,
            value,
            on_change,
            suffix: "%".to_owned(),
            mute: None,
        }
    }

    /// Set a stable identity for dynamic slider lists (such as per-app playback streams).
    #[must_use]
    pub fn with_key(mut self, key: &str) -> Self {
        key.clone_into(&mut self.key);
        self
    }

    /// Set the minimum value allowed by the slider.
    #[must_use]
    pub const fn with_min(mut self, min: i64) -> Self {
        self.min = min;
        self
    }

    /// Hide the text label while preserving tooltips and accessible names.
    #[must_use]
    pub const fn without_label(mut self) -> Self {
        self.show_label = false;
        self
    }

    /// Attach a clickable mute icon button beside the slider.
    #[must_use]
    pub fn with_mute(mut self, mute: ControlMute) -> Self {
        self.mute = Some(mute);
        self
    }
}

/// Fluent UI vector icon drawn inside a flyout's bottom icon action row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FooterIcon {
    /// Fluent Lock Closed icon.
    Lock,
    /// Fluent Sign Out icon.
    LogOut,
    /// Fluent Arrow Clockwise (Restart) icon.
    Restart,
    /// Fluent Power (Shut down) icon.
    ShutDown,
}

/// A bottom-bar icon action button (e.g. Lock, Log out, Restart, Shut down in the Power flyout).
#[derive(Clone)]
pub struct FooterAction {
    /// Accessible name and tooltip label.
    pub name: &'static str,
    /// Tooltip description.
    pub tooltip: &'static str,
    /// Fluent UI icon to draw.
    pub icon: FooterIcon,
    /// Action executed once the flyout closes.
    pub action: Action,
}

/// An on/off switch in a flyout's header bar (Wi-Fi, Bluetooth).
#[derive(Clone)]
pub struct HeaderToggle {
    /// Accessible label (e.g. "Wi-Fi" or "Bluetooth").
    pub label: String,
    /// Current on/off state.
    pub active: bool,
    /// Whether the switch can be toggled.
    pub sensitive: bool,
    /// Called when the user flips the switch.
    pub on_toggle: Rc<dyn Fn(bool)>,
}

/// Open NeoDesk Settings on `page` (via the resident shell if running, else by spawning `neodesk settings <page>`).
pub fn open_settings(page: &str) {
    let page = page.to_owned();
    std::thread::spawn(move || {
        let req = neodesk_core::ipc::Request::new("settings").with("page", page.as_str());
        let sent = neodesk_core::paths::resolve().is_ok_and(|dirs| {
            dirs.socket(neodesk_core::ipc::WARM_SOCKET)
                .is_ok_and(|sock| neodesk_core::ipc::call(&sock, &req, SETTINGS_CALL_TIMEOUT).is_ok())
        });
        if !sent {
            let argv = vec!["neodesk".to_owned(), "settings".to_owned(), page];
            if let Err(err) = neodesk_core::launching::spawn_here(&argv) {
                log::warn(&format!("could not open Settings: {err}"));
            }
        }
    });
}

/// A settings gear icon button opening NeoDesk Settings on `page` after running `before_open`.
#[must_use]
pub fn settings_button(title: &str, page: &'static str, before_open: Option<Action>) -> gtk4::Button {
    let button = gtk4::Button::from_icon_name("emblem-system-symbolic");
    button.add_css_class("icon-button");
    let label = format!("Open {title} settings");
    button.set_tooltip_text(Some(&label));
    button.update_property(&[gtk4::accessible::Property::Label(&label)]);
    button.connect_clicked(move |_| {
        if let Some(before) = &before_open {
            before();
        }
        open_settings(page);
    });
    button
}

/// Where the flyout hangs from: the bar item's place on its monitor, in logical pixels.
#[derive(Debug, Clone)]
pub struct Anchor {
    /// The bar's monitor.
    pub monitor: gdk::Monitor,
    /// The item's left edge.
    pub x: i32,
    /// The item's width.
    pub width: i32,
    /// The bar's width.
    pub bar_width: i32,
}

/// `text` shortened with an ellipsis to at most `width` characters.
#[must_use]
pub fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut shortened: String = text.chars().take(width - 1).collect();
    shortened.push('…');
    shortened
}

/// How many of the four meter bars `percent` fills.
#[must_use]
pub fn bar_count(percent: Option<i64>) -> i64 {
    match percent {
        Some(p) if p > 0 => METER_BARS.min(1 + p.div_euclid(METER_STEP)),
        _ => 0,
    }
}

/// The table as plain text (for checking a menu's content without a window).
#[must_use]
pub fn render_text(columns: &[Column], sections: &[Section]) -> String {
    let mut rows: Vec<&Cells> = sections.iter().filter_map(|s| s.headers.as_ref()).collect();
    rows.extend(sections.iter().flat_map(|s| s.items.iter()).map(|i| &i.cells).filter(|c| !c.contains_key("label")));
    let get = |cells: &Cells, key: &str| cells.get(key).cloned().unwrap_or_default();
    let width: HashMap<&str, usize> = columns
        .iter()
        .map(|c| (c.key, rows.iter().map(|r| fit(&get(r, c.key), NAME_MAX).chars().count()).max().unwrap_or(0)))
        .collect();
    let line = |mark: &str, cells: &Cells| -> String {
        if let Some(text) = cells.get("label") {
            return format!("{mark} {text}");
        }
        let parts: Vec<String> = columns
            .iter()
            .map(|c| {
                let text = fit(&get(cells, c.key), NAME_MAX);
                let pad = width[c.key].saturating_sub(text.chars().count());
                if c.end { format!("{}{text}", " ".repeat(pad)) } else { format!("{text}{}", " ".repeat(pad)) }
            })
            .collect();
        format!("{mark} {}", parts.join("  ").trim_end())
    };
    let mut out: Vec<String> = Vec::new();
    for section in sections {
        out.push(String::new());
        out.push(section.title.clone());
        if let Some(headers) = &section.headers {
            out.push(line(" ", headers));
        }
        for item in &section.items {
            out.push(line(if item.active { "✓" } else { " " }, &item.cells));
        }
    }
    out.into_iter().skip(1).collect::<Vec<_>>().join("\n")
}

/// What a table shows, to tell whether new sections would look any different (actions are not compared).
type Signature =
    Vec<(String, Vec<(String, String)>, Vec<(String, Vec<(String, String)>, bool, bool, Vec<(String, Option<i64>)>)>)>;

fn sorted<V: Clone + Ord>(map: &IndexMap<String, V>) -> Vec<(String, V)> {
    let mut pairs: Vec<(String, V)> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    pairs.sort();
    pairs
}

/// The table's signature.
#[must_use]
pub fn signature(sections: &[Section]) -> Signature {
    sections
        .iter()
        .map(|section| {
            (
                section.title.clone(),
                section.headers.as_ref().map_or_default(sorted),
                section
                    .items
                    .iter()
                    .map(|item| {
                        (
                            item.key.clone(),
                            sorted(&item.cells),
                            item.active,
                            item.action.is_some(),
                            sorted(&item.meters),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

/// The flyouts' look on `display` (once), in the bar's theme.
pub fn install_css(display: &gdk::Display) {
    theming::install(display, "flyouts", CSS, theming::APPLICATION);
}

/// What a flyout's own keys do first (true: handled).
pub type KeyHandler = Rc<dyn Fn(gdk::Key, gdk::ModifierType) -> bool>;

/// Where the panel lines up with its item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    /// Left edges together.
    Start,
    /// Centred under the item.
    Center,
}

struct FlyoutInner {
    name: String,
    anchor: Option<Anchor>,
    on_close: RefCell<Rc<dyn Fn(Option<Action>)>>,
    align: Align,
    modal: bool,
    windows: RefCell<Vec<gtk4::Window>>,
    timers: RefCell<Vec<glib::SourceId>>,
    was_active: Cell<bool>,
    pointer_in_popup: Cell<bool>,
    pointer_on_catcher: Cell<bool>,
    focus_check: RefCell<Option<glib::SourceId>>,
}

impl Drop for FlyoutInner {
    fn drop(&mut self) {
        for timer in self.timers.borrow_mut().drain(..) {
            timer.remove();
        }
        if let Some(check) = self.focus_check.take() {
            check.remove();
        }
        for window in self.windows.borrow_mut().drain(..) {
            window.destroy();
        }
    }
}

/// The window side of a flyout: the popup under its item, the click-catcher, and closing.
///
/// "Start" lines the panel's left edge up with the item's, "center" centres it under the item; either way it stays
/// 8 px away from the screen edges. A modal flyout (a prompt that appears on its own) takes the keyboard exclusively
/// and stays until answered. The close callback gets the chosen action (None when dismissed) once the windows are
/// gone.
#[derive(Clone)]
pub struct Flyout(Rc<FlyoutInner>);

impl Flyout {
    /// A flyout called `name` (its layer namespace) hanging from `anchor`.
    #[must_use]
    pub fn new(name: &str, anchor: Option<Anchor>, align: Align, modal: bool) -> Self {
        Self(Rc::new(FlyoutInner {
            name: name.to_owned(),
            anchor,
            on_close: RefCell::new(Rc::new(|action: Option<Action>| {
                if let Some(action) = action {
                    action();
                }
            })),
            align,
            modal,
            windows: RefCell::new(Vec::new()),
            timers: RefCell::new(Vec::new()),
            was_active: Cell::new(false),
            pointer_in_popup: Cell::new(false),
            pointer_on_catcher: Cell::new(false),
            focus_check: RefCell::new(None),
        }))
    }

    /// What happens once the flyout has closed (it gets the chosen action, None when dismissed).
    pub fn on_close(&self, on_close: Rc<dyn Fn(Option<Action>)>) {
        self.0.on_close.replace(on_close);
    }

    /// Whether the flyout is on screen.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.0.windows.borrow().is_empty()
    }

    /// The flyout's windows (the popup first).
    #[must_use]
    pub fn windows(&self) -> Vec<gtk4::Window> {
        self.0.windows.borrow().clone()
    }

    /// Where it hangs from.
    #[must_use]
    pub fn anchor(&self) -> Option<&Anchor> {
        self.0.anchor.as_ref()
    }

    /// Take the flyout away; the close callback then gets `action`.
    pub fn close(&self, action: Option<Action>) {
        if self.0.windows.borrow().is_empty() {
            return;
        }
        let closing: Vec<gtk4::Window> = self.0.windows.borrow_mut().drain(..).collect(); // first: no second close
        for timer in self.0.timers.borrow_mut().drain(..) {
            timer.remove();
        }
        if let Some(check) = self.0.focus_check.take() {
            check.remove();
        }
        for window in closing {
            window.destroy();
        }
        let on_close = Rc::clone(&self.0.on_close.borrow());
        on_close(action);
    }

    /// Call `callback` every `every` while the flyout is open.
    pub fn every(&self, every: Duration, callback: Rc<dyn Fn()>) {
        let source = glib::timeout_add_local(every, move || {
            callback();
            glib::ControlFlow::Continue
        });
        self.0.timers.borrow_mut().push(source);
    }

    fn display(&self) -> Option<gdk::Display> {
        match &self.0.anchor {
            Some(anchor) => Some(anchor.monitor.display()),
            None => gdk::Display::default(),
        }
    }

    /// Show `panel` under the item: `on_key` sees key presses first, `focus` gets the keyboard once the popup is up,
    /// and typing anywhere goes to the `key_capture` search entry.
    pub fn open(
        &self,
        panel: &gtk4::Widget,
        on_key: Option<KeyHandler>,
        focus: Option<&gtk4::Widget>,
        key_capture: Option<&gtk4::SearchEntry>,
    ) {
        if let Some(display) = self.display() {
            install_css(&display);
        }
        let popup = gtk4::Window::builder().child(panel).resizable(false).build();
        popup.add_css_class("dropdown");
        layer::init(&popup, &self.0.name, Layer::Overlay, KeyboardMode::OnDemand);
        if let Some(anchor) = &self.0.anchor {
            layer::set_monitor(&popup, &anchor.monitor);
        }
        let keys = gtk4::EventControllerKey::new();
        keys.set_name(Some(KEYS_CONTROLLER));
        let weak = Rc::downgrade(&self.0);
        keys.connect_key_pressed(move |_, keyval, _code, state| {
            let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
            if on_key.as_ref().is_some_and(|handler| handler(keyval, state)) {
                return glib::Propagation::Stop;
            }
            if keyval == gdk::Key::Escape {
                Flyout(inner).close(None);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        popup.add_controller(keys);
        if let Some(entry) = key_capture {
            entry.set_key_capture_widget(Some(&popup));
        }
        if self.0.modal {
            layer::set_keyboard(&popup, KeyboardMode::Exclusive);
        } else {
            self.catcher();
            let popup_motion = gtk4::EventControllerMotion::new();
            let weak_enter = Rc::downgrade(&self.0);
            popup_motion.connect_enter(move |_, _, _| {
                if let Some(inner) = weak_enter.upgrade() {
                    inner.pointer_in_popup.set(true);
                }
            });
            let weak_leave = Rc::downgrade(&self.0);
            popup_motion.connect_leave(move |_| {
                if let Some(inner) = weak_leave.upgrade() {
                    inner.pointer_in_popup.set(false);
                }
            });
            popup.add_controller(popup_motion);
            // ON_DEMAND, not EXCLUSIVE: while a layer holds exclusive keyboard focus Hyprland sends pointer input only
            // to that layer, so the click-catcher would never see a click outside the menu.
            let weak: Weak<FlyoutInner> = Rc::downgrade(&self.0);
            popup.connect_is_active_notify(move |popup| {
                let Some(inner) = weak.upgrade() else { return };
                if popup.is_active() {
                    inner.was_active.set(true);
                } else if inner.was_active.get()
                    && !inner.windows.borrow().is_empty()
                    && inner.focus_check.borrow().is_none()
                {
                    // Decided after a brief settle window so tooltip popups and Hyprland follow_mouse hover moves
                    // never dismiss the flyout; only focus genuinely moving to another client closes it.
                    let weak = Rc::downgrade(&inner);
                    let popup = popup.clone();
                    let check = glib::timeout_add_local_once(FOCUS_SETTLE, move || {
                        let Some(inner) = weak.upgrade() else { return };
                        inner.focus_check.replace(None);
                        let pointer_on_ours =
                            inner.pointer_in_popup.get() || inner.pointer_on_catcher.get() || bar_hovered();
                        if !inner.windows.borrow().is_empty() && !popup.is_active() && !pointer_on_ours {
                            Flyout(inner).close(None);
                        }
                    });
                    inner.focus_check.replace(Some(check));
                }
            });
        }
        let weak = Rc::downgrade(&self.0);
        popup.connect_close_request(move |_| {
            if let Some(inner) = weak.upgrade() {
                Flyout(inner).close(None);
            }
            glib::Propagation::Stop
        });
        self.0.windows.borrow_mut().push(popup.clone());
        self.place(&popup);
        popup.present();
        if let Some(focus) = focus {
            focus.grab_focus();
        }
        OPENED.with(|opened| opened.borrow_mut().push(Rc::downgrade(&self.0)));
    }

    /// Show `card` as a centred frosted-glass overlay over a subtle scrim (matching Settings); Escape or clicking the
    /// scrim outside `card` dismisses it.
    pub fn open_centered(&self, card: &gtk4::Widget, on_key: Option<KeyHandler>, focus: Option<&gtk4::Widget>) {
        if let Some(display) = self.display() {
            install_css(&display);
        }
        let scrim = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).hexpand(true).vexpand(true).build();
        scrim.add_css_class("scrim");
        let sizer = gtk4::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .accessible_role(gtk4::AccessibleRole::None)
            .build();
        scrim.append(&sizer);
        let center = gtk4::Box::builder()
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .hexpand(true)
            .vexpand(true)
            .build();
        center.append(card);
        let stack = gtk4::Overlay::builder().hexpand(true).vexpand(true).child(&scrim).build();
        stack.add_overlay(&center);
        stack.set_measure_overlay(&center, true);
        let popup = gtk4::Window::builder().child(&stack).build();
        popup.add_css_class("dropdown");
        let click = gtk4::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        let card_ref = card.clone();
        let popup_ref = popup.clone();
        click.connect_released(move |gesture, _, x, y| {
            #[allow(clippy::cast_possible_truncation)]
            let point = gtk4::graphene::Point::new(x as f32, y as f32);
            let inside = card_ref.compute_bounds(&popup_ref).is_some_and(|bounds| bounds.contains_point(&point));
            if !inside && let Some(inner) = weak.upgrade() {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                Flyout(inner).close(None);
            }
        });
        popup.add_controller(click);
        layer::init(&popup, &self.0.name, Layer::Overlay, KeyboardMode::Exclusive);
        if let Some(anchor) = &self.0.anchor {
            layer::set_monitor(&popup, &anchor.monitor);
        }
        layer::anchor(&popup, &layer::ALL_EDGES, &[]);
        layer::cover_everything(&popup);
        let keys = gtk4::EventControllerKey::new();
        keys.set_name(Some(KEYS_CONTROLLER));
        let weak = Rc::downgrade(&self.0);
        keys.connect_key_pressed(move |_, keyval, _code, state| {
            let Some(inner) = weak.upgrade() else { return glib::Propagation::Proceed };
            if on_key.as_ref().is_some_and(|handler| handler(keyval, state)) {
                return glib::Propagation::Stop;
            }
            if keyval == gdk::Key::Escape {
                Flyout(inner).close(None);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        popup.add_controller(keys);
        let weak = Rc::downgrade(&self.0);
        popup.connect_close_request(move |_| {
            if let Some(inner) = weak.upgrade() {
                Flyout(inner).close(None);
            }
            glib::Propagation::Stop
        });
        self.0.windows.borrow_mut().push(popup.clone());
        popup.present();
        if let Some(focus) = focus {
            focus.grab_focus();
        }
        OPENED.with(|opened| opened.borrow_mut().push(Rc::downgrade(&self.0)));
    }

    /// A transparent layer under the popup over the rest of the output: a click anywhere else closes it.
    ///
    /// It leaves out the bar (it keeps to the space the bar does not reserve, as windows do), so a click on another
    /// bar item reaches the bar and opens that item's flyout in this one's place with one click, as the macOS menu
    /// bar does (the owner's decision of 2026-11-22); the bar closes the flyout on a click on anything else of it.
    fn catcher(&self) {
        let catcher = gtk4::Window::new();
        catcher.add_css_class("click-catcher");
        layer::init(&catcher, &format!("{}-catcher", self.0.name), Layer::Top, KeyboardMode::None);
        if let Some(anchor) = &self.0.anchor {
            layer::set_monitor(&catcher, &anchor.monitor);
        }
        layer::anchor(&catcher, &layer::ALL_EDGES, &[]);
        let click = gtk4::GestureClick::new();
        let weak = Rc::downgrade(&self.0);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                Flyout(inner).close(None);
            }
        });
        catcher.add_controller(click);
        let catcher_motion = gtk4::EventControllerMotion::new();
        let weak_enter = Rc::downgrade(&self.0);
        catcher_motion.connect_enter(move |_, _, _| {
            if let Some(inner) = weak_enter.upgrade() {
                inner.pointer_on_catcher.set(true);
            }
        });
        let weak_leave = Rc::downgrade(&self.0);
        catcher_motion.connect_leave(move |_| {
            if let Some(inner) = weak_leave.upgrade() {
                inner.pointer_on_catcher.set(false);
            }
        });
        catcher.add_controller(catcher_motion);
        catcher.present();
        self.0.windows.borrow_mut().push(catcher);
    }

    /// Directly under the bar (it reserves its height), lined up with the item, kept off the screen edges.
    fn place(&self, popup: &gtk4::Window) {
        let Some(anchor) = &self.0.anchor else {
            layer::anchor(popup, &[Edge::Top], &[]);
            return;
        };
        let width = popup.measure(gtk4::Orientation::Horizontal, -1).1;
        let ideal_left =
            if self.0.align == Align::Center { anchor.x + (anchor.width - width).div_euclid(2) } else { anchor.x };
        if ideal_left + width > anchor.bar_width - EDGE_GAP {
            // Anchor to the right edge so dynamic content updates can never push the flyout off-screen.
            layer::anchor(popup, &[Edge::Top, Edge::Right], &[(Edge::Right, EDGE_GAP)]);
        } else {
            let margin = EDGE_GAP.max(ideal_left);
            layer::anchor(popup, &[Edge::Top, Edge::Left], &[(Edge::Left, margin)]);
        }
    }
}

thread_local! {
    /// The flyouts that have opened, every bar's (GTK runs on this thread only); one is on screen while it has its
    /// windows, so a flyout closed or dropped in any way stops counting at once.
    static OPENED: RefCell<Vec<Weak<FlyoutInner>>> = const { RefCell::new(Vec::new()) };
    /// Whether the pointer is currently hovering over any NeoDesk bar window.
    static BAR_HOVERED: Cell<bool> = const { Cell::new(false) };
}

/// Record whether the pointer is currently over a bar window (prevents hover focus churn from closing flyouts).
pub fn set_bar_hovered(hovered: bool) {
    BAR_HOVERED.with(|flag| flag.set(hovered));
}

fn bar_hovered() -> bool {
    BAR_HOVERED.with(Cell::get)
}

/// Whether a flyout (a menu, a follow-up or a prompt) is on screen.
#[must_use]
pub fn any_open() -> bool {
    OPENED.with(|opened| {
        let mut opened = opened.borrow_mut();
        opened.retain(|flyout| flyout.upgrade().is_some_and(|f| !f.windows.borrow().is_empty()));
        !opened.is_empty()
    })
}

/// Close every flyout on screen, as Esc does.
pub fn close_all() {
    let opened: Vec<_> = OPENED.with(|opened| opened.borrow().iter().filter_map(Weak::upgrade).collect());
    for flyout in opened.into_iter().filter(|f| !f.windows.borrow().is_empty()) {
        Flyout(flyout).close(None);
    }
}

// Rows ---------------------------------------------------------------------------------------------------------------

/// What a row of a menu shows: its section, its item and the text the search matches.
#[derive(Clone)]
pub struct RowData {
    /// The section's index.
    pub section: usize,
    /// The item.
    pub item: Item,
    /// What the search matches (lower case).
    pub search: String,
}

mod menu_row {
    use std::cell::RefCell;

    use gtk4::glib;
    use gtk4::subclass::prelude::*;

    use super::RowData;

    #[derive(Default)]
    pub struct MenuRow {
        pub data: RefCell<Option<RowData>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MenuRow {
        const NAME: &'static str = "NeodeskFlyoutRow";
        type Type = super::MenuRow;
        type ParentType = gtk4::ListBoxRow;
    }

    impl ObjectImpl for MenuRow {}
    impl WidgetImpl for MenuRow {}
    impl ListBoxRowImpl for MenuRow {}
}

glib::wrapper! {
    /// A row of a menu, with the section and item it shows and the text the search matches.
    pub struct MenuRow(ObjectSubclass<menu_row::MenuRow>)
        @extends gtk4::ListBoxRow, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Actionable, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl MenuRow {
    fn new(child: &gtk4::Widget, data: RowData) -> Self {
        let row: Self = glib::Object::builder().property("child", child).build();
        // what the row says, for screen readers (its cells are separate labels)
        let name: Vec<&str> = data.item.cells.values().map(String::as_str).filter(|t| !t.is_empty()).collect();
        row.update_property(&[gtk4::accessible::Property::Label(&name.join(" "))]);
        row.imp().data.replace(Some(data));
        row
    }

    /// What the row shows.
    #[must_use]
    pub fn data(&self) -> Option<RowData> {
        self.imp().data.borrow().clone()
    }
}

/// What a menu shows (the arguments of desktop-menus' `show`).
#[derive(Clone, Default)]
pub struct MenuSpec {
    /// Its title.
    pub title: String,
    /// The search box's placeholder.
    pub placeholder: String,
    /// The table's columns.
    pub columns: Vec<Column>,
    /// The table.
    pub sections: Vec<Section>,
    /// Sliders above the table.
    pub controls: Vec<Control>,
    /// The sliders' heading.
    pub controls_title: Option<String>,
    /// Optional dynamic secondary slider group (e.g. per-app audio mixer in Sound).
    pub extra_controls: Vec<Control>,
    /// Heading for `extra_controls`.
    pub extra_controls_title: Option<String>,
    /// Optional custom widget placed immediately below the header bar (e.g. Now Playing card).
    pub top_widget: Option<gtk4::Widget>,
    /// Optional custom widget placed below the scrolled sections list (above footer actions).
    pub bottom_widget: Option<gtk4::Widget>,
    /// Facts above the table.
    pub info: Vec<(String, String)>,
    /// The facts' heading.
    pub info_title: Option<String>,
    /// Whether it has a search box.
    pub searchable: bool,
    /// Optional on/off toggle switch in the header bar.
    pub header_toggle: Option<HeaderToggle>,
    /// Optional Settings page id opened by a gear icon in the header bar.
    pub settings_page: Option<&'static str>,
    /// Optional row of Fluent UI icon buttons across the bottom of the flyout.
    pub footer_actions: Vec<FooterAction>,
}

impl MenuSpec {
    /// A searchable menu with a table.
    #[must_use]
    pub fn new(title: &str, placeholder: &str, columns: &[Column], sections: Vec<Section>) -> Self {
        Self {
            title: title.to_owned(),
            placeholder: placeholder.to_owned(),
            columns: columns.to_vec(),
            sections,
            searchable: true,
            ..Self::default()
        }
    }
}

type SliderRow = (Control, gtk4::Scale, gtk4::Label, Option<gtk4::Button>);

struct MenuInner {
    spec: RefCell<MenuSpec>,
    flyout: Flyout,
    groups: HashMap<String, gtk4::SizeGroup>,
    current: RefCell<Vec<Section>>,
    listbox: gtk4::ListBox,
    search: gtk4::SearchEntry,
    sliders: RefCell<Vec<SliderRow>>,
    controls: RefCell<Vec<Rc<RefCell<Control>>>>,
    extra_controls_box: gtk4::Box,
    extra_sliders: RefCell<Vec<SliderRow>>,
    extra_controls: RefCell<Vec<Rc<RefCell<Control>>>>,
    extra_keys: RefCell<Vec<String>>,
    header_switch: RefCell<Option<gtk4::Switch>>,
    updating_switch: Cell<bool>,
    info_box: RefCell<Option<gtk4::Box>>,
    info_grid: RefCell<Option<gtk4::Grid>>,
    panel: RefCell<Option<gtk4::Box>>,
}

/// A flyout menu: a table of sections of rows, sliders and facts above it, and a search box.
///
/// `open` shows it; the chosen row's action runs once the flyout has closed. `update` replaces the sections in place
/// (the selection stays on the same row), for menus whose content changes while they are open.
#[derive(Clone)]
pub struct Menu(Rc<MenuInner>);

impl Menu {
    /// A menu called `flyout_name` hanging from `anchor`.
    #[must_use]
    pub fn new(flyout_name: &str, anchor: Option<Anchor>, spec: MenuSpec) -> Self {
        let mut groups = HashMap::new();
        for key in std::iter::once("mark").chain(spec.columns.iter().map(|c| c.key)) {
            groups.insert(key.to_owned(), gtk4::SizeGroup::new(gtk4::SizeGroupMode::Horizontal));
        }
        let search = gtk4::SearchEntry::builder().placeholder_text(&spec.placeholder).build();
        search.update_property(&[gtk4::accessible::Property::Label(&spec.placeholder)]);
        let menu = Self(Rc::new(MenuInner {
            current: RefCell::new(spec.sections.clone()),
            spec: RefCell::new(spec),
            flyout: Flyout::new(flyout_name, anchor, Align::Start, false),
            groups,
            listbox: gtk4::ListBox::builder().selection_mode(gtk4::SelectionMode::Browse).build(),
            search,
            sliders: RefCell::new(Vec::new()),
            controls: RefCell::new(Vec::new()),
            extra_controls_box: gtk4::Box::new(gtk4::Orientation::Vertical, 2),
            extra_sliders: RefCell::new(Vec::new()),
            extra_controls: RefCell::new(Vec::new()),
            extra_keys: RefCell::new(Vec::new()),
            header_switch: RefCell::new(None),
            updating_switch: Cell::new(false),
            info_box: RefCell::new(None),
            info_grid: RefCell::new(None),
            panel: RefCell::new(None),
        }));
        let panel = menu.build_panel();
        menu.0.panel.replace(Some(panel));
        menu
    }

    /// The menu's flyout.
    #[must_use]
    pub fn flyout(&self) -> &Flyout {
        &self.0.flyout
    }

    /// The table.
    #[must_use]
    pub fn listbox(&self) -> &gtk4::ListBox {
        &self.0.listbox
    }

    /// The search box.
    #[must_use]
    pub fn search(&self) -> &gtk4::SearchEntry {
        &self.0.search
    }

    /// The sliders.
    #[must_use]
    pub fn sliders(&self) -> Vec<gtk4::Scale> {
        self.0.sliders.borrow().iter().map(|(_, s, _, _)| s.clone()).collect()
    }

    /// Sync the header on/off switch without firing its callback.
    pub fn set_toggle(&self, active: bool, sensitive: bool) {
        if let Some(switch) = self.0.header_switch.borrow().as_ref() {
            self.0.updating_switch.set(true);
            switch.set_active(active);
            switch.set_sensitive(sensitive);
            self.0.updating_switch.set(false);
        }
    }

    /// Whether the menu is on screen.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.0.flyout.is_open()
    }

    /// Show the menu (starting on the current choice).
    pub fn open(&self) {
        let sections = self.0.spec.borrow().sections.clone();
        self.populate(&sections);
        let searchable = self.0.spec.borrow().searchable;
        let first = self.0.listbox.selected_row().map(Cast::upcast::<gtk4::Widget>);
        let focus: Option<gtk4::Widget> = if searchable { Some(self.0.search.clone().upcast()) } else { first };
        let weak = Rc::downgrade(&self.0);
        let on_key: KeyHandler =
            Rc::new(move |keyval, _state| weak.upgrade().is_some_and(|inner| Menu(inner).key_pressed(keyval)));
        let Some(panel) = self.0.panel.borrow().clone() else { return };
        self.0.flyout.open(panel.upcast_ref(), Some(on_key), focus.as_ref(), searchable.then_some(&self.0.search));
    }

    /// Dismiss the menu.
    pub fn close(&self) {
        self.0.flyout.close(None);
    }

    /// Show new `sections`, `info` facts, and slider values (unless a slider is being dragged).
    ///
    /// Rows are rebuilt only when what they show changed: sources that report often (Bluetooth signal strengths while
    /// scanning) would otherwise rebuild the table under the pointer several times a second.
    pub fn update(&self, sections: &[Section], controls: &[i64], info: Option<Vec<(String, String)>>) {
        if signature(sections) != signature(&self.0.current.borrow()) {
            self.populate(sections);
        }
        if let Some(info) = info
            && info != self.0.spec.borrow().info
            && let Some(grid) = self.0.info_grid.borrow().clone()
        {
            let has_info = !info.is_empty();
            self.0.spec.borrow_mut().info = info;
            self.fill_info(&grid);
            if let Some(container) = self.0.info_box.borrow().as_ref() {
                container.set_visible(has_info);
            }
        }
        let controls_held: Vec<Rc<RefCell<Control>>> = self.0.controls.borrow().clone();
        let sliders = self.0.sliders.borrow().clone();
        for (((_, slider, value_label, _), control), value) in sliders.iter().zip(&controls_held).zip(controls) {
            #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
            let shown = slider.value().round_ties_even() as i64;
            if slider.has_focus() || shown == *value {
                continue; // never move a slider out from under the pointer or the keyboard
            }
            let suffix = {
                let mut held = control.borrow_mut();
                held.value = *value;
                held.suffix.clone()
            };
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            slider.set_value(*value as f64);
            value_label.set_label(&format!("{value}{suffix}"));
        }
    }

    /// Update slider values together with their mute states (snapping to 0 when muted and back on unmute).
    pub fn update_controls(&self, states: &[(i64, Option<(bool, i64)>)]) {
        apply_control_states(&self.0.sliders.borrow(), &self.0.controls.borrow(), states);
    }

    /// Synchronize the dynamic secondary slider group (rebuilding only when the set of keys changes).
    pub fn sync_extra_controls(&self, title: Option<&str>, controls: &[Control]) {
        let keys: Vec<String> = controls.iter().map(|c| c.key.clone()).collect();
        if keys == *self.0.extra_keys.borrow() {
            let states: Vec<(i64, Option<(bool, i64)>)> =
                controls.iter().map(|c| (c.value, c.mute.as_ref().map(|m| (m.muted, m.restore_value)))).collect();
            apply_control_states(&self.0.extra_sliders.borrow(), &self.0.extra_controls.borrow(), &states);
            return;
        }
        self.populate_extra_controls(title, controls);
    }

    fn populate_extra_controls(&self, title: Option<&str>, controls: &[Control]) {
        let container = &self.0.extra_controls_box;
        while let Some(child) = container.first_child() {
            container.remove(&child);
        }
        self.0.extra_sliders.borrow_mut().clear();
        self.0.extra_controls.borrow_mut().clear();
        self.0.extra_keys.replace(controls.iter().map(|c| c.key.clone()).collect());
        if controls.is_empty() {
            container.set_visible(false);
            return;
        }
        Self::section_title(container, title);
        let (grid, sliders, held) = build_controls_grid(controls);
        self.0.extra_sliders.replace(sliders);
        self.0.extra_controls.replace(held);
        container.append(&grid);
        container.set_visible(true);
    }

    // Cells ---------------------------------------------------------------------------------------------------------

    fn group(&self, key: &str, widget: &impl IsA<gtk4::Widget>) {
        if let Some(group) = self.0.groups.get(key) {
            group.add_widget(widget);
        }
    }

    fn label_cell(&self, column: &Column, text: &str, extra: &[&str]) -> gtk4::Label {
        let label = gtk4::Label::builder().label(text).xalign(if column.end { 1.0 } else { 0.0 }).build();
        if column.content == Content::Name {
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.set_hexpand(true);
            label.set_width_chars(1);
        } else {
            if let Some(min_chars) = column.min_chars {
                label.set_width_chars(min_chars);
            }
            if let Some(max_chars) = column.max_chars {
                label.set_ellipsize(pango::EllipsizeMode::End);
                label.set_max_width_chars(max_chars);
            }
        }
        if column.dim {
            label.add_css_class("dim");
        }
        for class in extra {
            label.add_css_class(class);
        }
        self.group(column.key, &label);
        label
    }

    fn meter_cell(&self, column: &Column, text: &str, percent: Option<i64>) -> gtk4::Box {
        let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        cell.append(&gtk4::Label::builder().label(text).xalign(1.0).width_chars(METER_TEXT_CHARS).build());
        if let Some(percent) = percent {
            let bars = gtk4::Box::builder().spacing(2).valign(gtk4::Align::Center).build();
            for index in 0..METER_BARS {
                let bar = gtk4::Box::builder().valign(gtk4::Align::End).build();
                let rise = METER_BAR_RISE * i32::try_from(index).unwrap_or(0);
                bar.set_size_request(METER_BAR_WIDTH, METER_BAR_BASE + rise);
                bar.add_css_class("bar");
                if index < bar_count(Some(percent)) {
                    bar.add_css_class("on");
                }
                bars.append(&bar);
            }
            cell.append(&bars);
        }
        self.group(column.key, &cell);
        cell
    }

    fn mark_cell(&self, text: &str, classes: &[&str]) -> gtk4::Label {
        let mark = gtk4::Label::new(Some(text));
        for class in classes {
            mark.add_css_class(class);
        }
        self.group("mark", &mark);
        mark
    }

    fn headers_row(&self, headers: &Cells) -> gtk4::Box {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, ROW_SPACING);
        row.add_css_class("columns");
        row.append(&self.mark_cell("", &[]));
        let columns = self.0.spec.borrow().columns.clone();
        for column in &columns {
            let text = headers.get(column.key).cloned().unwrap_or_default();
            let header = gtk4::Label::builder().label(&text).xalign(if column.end { 1.0 } else { 0.0 }).build();
            if column.content == Content::Name {
                header.set_hexpand(true);
            }
            self.group(column.key, &header);
            row.append(&header);
        }
        row
    }

    // Rows ----------------------------------------------------------------------------------------------------------

    /// Fill the table with `sections`, keeping the selection on the same row (else the current choice).
    pub fn populate(&self, sections: &[Section]) {
        let listbox = &self.0.listbox;
        let selected = listbox.selected_row().and_downcast::<MenuRow>();
        let keep_key = selected.as_ref().and_then(MenuRow::data).map(|d| d.item.key);
        let had_focus = selected.as_ref().is_some_and(WidgetExt::has_focus);
        listbox.remove_all();
        self.0.current.replace(sections.to_vec());
        let (mut target, mut current_row): (Option<MenuRow>, Option<MenuRow>) = (None, None);
        for (index, section) in sections.iter().enumerate() {
            for item in &section.items {
                let row = self.row(index, section, item);
                listbox.append(&row);
                if Some(&item.key) == keep_key.as_ref() && item.action.is_some() {
                    target = Some(row.clone());
                }
                if current_row.is_none() && item.active && item.action.is_some() {
                    current_row = Some(row);
                }
            }
        }
        let chosen = target.or(current_row).or_else(|| self.first_row()); // start on the current choice
        if let Some(chosen) = chosen {
            listbox.select_row(Some(&chosen));
            if had_focus {
                chosen.grab_focus();
            }
        }
    }

    fn row(&self, index: usize, section: &Section, item: &Item) -> MenuRow {
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, ROW_SPACING);
        line.append(&self.mark_cell(if item.active { "✓" } else { "" }, &["mark"]));
        if let Some(text) = item.cells.get("label") {
            line.append(
                &gtk4::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(pango::EllipsizeMode::End)
                    .width_chars(1)
                    .build(),
            );
        } else {
            let columns = self.0.spec.borrow().columns.clone();
            for column in &columns {
                let text = item.cells.get(column.key).cloned().unwrap_or_default();
                if column.content == Content::Meter {
                    line.append(&self.meter_cell(column, &text, item.meters.get(column.key).copied().flatten()));
                } else {
                    let extra: &[&str] =
                        if column.content == Content::Name && item.active { &["current"] } else { &[] };
                    line.append(&self.label_cell(column, &text, extra));
                }
            }
        }
        let search = std::iter::once(section.title.as_str())
            .chain(item.cells.values().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let row = MenuRow::new(line.upcast_ref(), RowData { section: index, item: item.clone(), search });
        if item.action.is_none() {
            row.set_sensitive(false);
            row.set_activatable(false);
        }
        row
    }

    fn header(&self, row: &gtk4::ListBoxRow, before: Option<&gtk4::ListBoxRow>) {
        let Some(data) = row.downcast_ref::<MenuRow>().and_then(MenuRow::data) else { return };
        let before = before.and_then(|b| b.downcast_ref::<MenuRow>()).and_then(MenuRow::data);
        if before.is_some_and(|b| b.section == data.section) {
            row.set_header(None::<&gtk4::Widget>);
            return;
        }
        let Some(section) = self.0.current.borrow().get(data.section).cloned() else { return };
        let header = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let heading = gtk4::Label::builder().label(&section.title).xalign(0.0).build();
        heading.add_css_class("section");
        header.append(&heading);
        if let Some(headers) = &section.headers {
            header.append(&self.headers_row(headers));
        }
        row.set_header(Some(&header));
    }

    fn first_row(&self) -> Option<MenuRow> {
        let mut index = 0;
        loop {
            let row = self.0.listbox.row_at_index(index)?;
            if row.is_child_visible() && row.is_sensitive() {
                return row.downcast::<MenuRow>().ok();
            }
            index += 1;
        }
    }

    fn filter(&self, row: &gtk4::ListBoxRow) -> bool {
        let query = self.0.search.text().to_lowercase();
        row.downcast_ref::<MenuRow>().and_then(MenuRow::data).is_some_and(|d| d.search.contains(&query))
    }

    fn searched(&self) {
        self.0.listbox.invalidate_filter();
        self.0.listbox.invalidate_headers();
        if let Some(row) = self.first_row() {
            self.0.listbox.select_row(Some(&row));
        }
    }

    fn choose(&self, row: Option<gtk4::ListBoxRow>) {
        if let Some(data) = row.and_then(|r| r.downcast::<MenuRow>().ok()).and_then(|r| r.data()) {
            self.0.flyout.close(data.item.action);
        }
    }

    fn key_pressed(&self, keyval: gdk::Key) -> bool {
        if matches!(keyval, gdk::Key::Down | gdk::Key::Up) && self.0.search.has_focus() {
            let row = self.0.listbox.selected_row().or_else(|| self.first_row().map(Cast::upcast));
            if let Some(row) = row {
                row.grab_focus();
            }
            return true;
        }
        false
    }

    // The panel -----------------------------------------------------------------------------------------------------

    #[allow(clippy::too_many_lines)]
    fn build_panel(&self) -> gtk4::Box {
        let spec = self.0.spec.borrow().clone();
        let weak = Rc::downgrade(&self.0);
        self.0.listbox.set_header_func(move |row, before| {
            if let Some(inner) = weak.upgrade() {
                Menu(inner).header(row, before);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.listbox.set_filter_func(move |row| weak.upgrade().is_some_and(|inner| Menu(inner).filter(row)));
        let weak = Rc::downgrade(&self.0);
        self.0.listbox.connect_row_activated(move |_, row| {
            if let Some(inner) = weak.upgrade() {
                Menu(inner).choose(Some(row.clone()));
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.search.connect_search_changed(move |_| {
            if let Some(inner) = weak.upgrade() {
                Menu(inner).searched();
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.search.connect_activate(move |_| {
            if let Some(inner) = weak.upgrade() {
                let menu = Menu(inner);
                let row = menu.0.listbox.selected_row().or_else(|| menu.first_row().map(Cast::upcast));
                menu.choose(row);
            }
        });
        let weak = Rc::downgrade(&self.0);
        self.0.search.connect_stop_search(move |_| {
            if let Some(inner) = weak.upgrade() {
                inner.flyout.close(None);
            }
        });
        let reserved_px = if spec.bottom_widget.is_some() { 380 } else { 170 };
        let list_cap = if spec.bottom_widget.is_some() { 460 } else { MAX_LIST_HEIGHT };
        let max_list_height = self
            .0
            .flyout
            .0
            .anchor
            .as_ref()
            .map_or(list_cap, |a| (a.monitor.geometry().height() - reserved_px).clamp(240, list_cap));
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(false)
            .max_content_height(max_list_height)
            .build();
        scroller.set_child(Some(&self.0.listbox));
        let heading = gtk4::Label::builder().label(&spec.title).xalign(0.0).hexpand(true).build();
        heading.add_css_class("title");
        let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        panel.add_css_class("panel");
        panel.set_width_request(FLYOUT_WIDTH);
        if spec.header_toggle.is_some() || spec.settings_page.is_some() {
            let bar = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
            bar.add_css_class("header-bar");
            bar.append(&heading);
            if let Some(toggle) = &spec.header_toggle {
                let switch = gtk4::Switch::builder()
                    .active(toggle.active)
                    .sensitive(toggle.sensitive)
                    .valign(gtk4::Align::Center)
                    .build();
                switch.update_property(&[gtk4::accessible::Property::Label(&toggle.label)]);
                let weak = Rc::downgrade(&self.0);
                let on_toggle = Rc::clone(&toggle.on_toggle);
                switch.connect_active_notify(move |sw| {
                    if weak.upgrade().is_some_and(|inner| !inner.updating_switch.get()) {
                        on_toggle(sw.is_active());
                    }
                });
                bar.append(&switch);
                self.0.header_switch.replace(Some(switch));
            }
            if let Some(page) = spec.settings_page {
                let weak = Rc::downgrade(&self.0);
                let close: Action = Rc::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.flyout.close(None);
                    }
                });
                bar.append(&settings_button(&spec.title, page, Some(close)));
            }
            panel.append(&bar);
        } else {
            panel.append(&heading);
        }
        if let Some(top) = &spec.top_widget {
            panel.append(top);
        }
        if !spec.info.is_empty() || spec.info_title.is_some() {
            self.info(&panel, spec.info_title.as_deref());
        }
        if !spec.controls.is_empty() {
            self.controls(&panel, &spec);
        }
        self.populate_extra_controls(spec.extra_controls_title.as_deref(), &spec.extra_controls);
        panel.append(&self.0.extra_controls_box);
        if spec.searchable {
            panel.append(&self.0.search);
        }
        panel.append(&scroller);
        if let Some(bottom) = &spec.bottom_widget {
            panel.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            panel.append(bottom);
        }
        if !spec.footer_actions.is_empty() {
            self.footer(&panel, &spec.footer_actions);
        }
        panel
    }

    fn footer(&self, panel: &gtk4::Box, actions: &[FooterAction]) {
        let bar = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).hexpand(true).build();
        bar.add_css_class("footer-bar");
        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .halign(gtk4::Align::Center)
            .hexpand(true)
            .build();
        for item in actions {
            let icon = gtk4::DrawingArea::builder()
                .content_width(20)
                .content_height(20)
                .halign(gtk4::Align::Center)
                .valign(gtk4::Align::Center)
                .build();
            let glyph = item.icon;
            icon.set_draw_func(move |_, cr, width, height| {
                draw_footer_icon(cr, f64::from(width), f64::from(height), glyph);
            });
            let btn = gtk4::Button::builder()
                .child(&icon)
                .hexpand(false)
                .halign(gtk4::Align::Center)
                .valign(gtk4::Align::Center)
                .build();
            btn.add_css_class("footer-action");
            btn.set_tooltip_text(Some(item.tooltip));
            btn.update_property(&[gtk4::accessible::Property::Label(item.name)]);
            let weak = Rc::downgrade(&self.0);
            let act = Rc::clone(&item.action);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.flyout.close(Some(Rc::clone(&act)));
                }
            });
            row.append(&btn);
        }
        bar.append(&row);
        panel.append(&bar);
    }

    fn section_title(panel: &gtk4::Box, title: Option<&str>) {
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            let heading = gtk4::Label::builder().label(title).xalign(0.0).build();
            heading.add_css_class("section");
            panel.append(&heading);
        }
    }

    fn info(&self, panel: &gtk4::Box, title: Option<&str>) {
        let container = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        Self::section_title(&container, title);
        let grid = gtk4::Grid::builder().column_spacing(16).row_spacing(4).build();
        grid.add_css_class("info");
        self.fill_info(&grid);
        grid.set_margin_bottom(4);
        container.append(&grid);
        container.set_visible(!self.0.spec.borrow().info.is_empty());
        panel.append(&container);
        self.0.info_box.replace(Some(container));
        self.0.info_grid.replace(Some(grid));
    }

    fn fill_info(&self, grid: &gtk4::Grid) {
        while let Some(child) = grid.first_child() {
            grid.remove(&child);
        }
        let info = self.0.spec.borrow().info.clone();
        for (index, (key, value)) in info.iter().enumerate() {
            let row = i32::try_from(index).unwrap_or(i32::MAX);
            let key_label = gtk4::Label::builder().label(key).xalign(0.0).build();
            key_label.add_css_class("info-label");
            let value_label = gtk4::Label::builder()
                .label(value)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(pango::EllipsizeMode::End)
                .width_chars(1)
                .max_width_chars(34)
                .build();
            value_label.add_css_class("info-value");
            grid.attach(&key_label, 0, row, 1, 1);
            grid.attach(&value_label, 1, row, 1, 1);
        }
    }

    fn controls(&self, panel: &gtk4::Box, spec: &MenuSpec) {
        Self::section_title(panel, spec.controls_title.as_deref());
        let (grid, sliders, held) = build_controls_grid(&spec.controls);
        self.0.sliders.replace(sliders);
        self.0.controls.replace(held);
        panel.append(&grid);
    }
}

fn apply_control_states(
    sliders: &[SliderRow],
    controls_held: &[Rc<RefCell<Control>>],
    states: &[(i64, Option<(bool, i64)>)],
) {
    for (((_, slider, value_label, mute_btn), control), (value, mute_state)) in
        sliders.iter().zip(controls_held).zip(states)
    {
        let mut held_ref = control.borrow_mut();
        let held = &mut *held_ref;
        let mut mute_changed = false;
        if let (Some(mute), Some((muted, restore))) = (held.mute.as_mut(), *mute_state) {
            if mute.muted != muted {
                mute_changed = true;
            }
            mute.muted = muted;
            if restore > 0 {
                mute.restore_value = restore;
            }
            if let Some(btn) = mute_btn {
                apply_mute_visual(btn, &held.label, mute);
            }
        }
        #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
        let shown = slider.value().round_ties_even() as i64;
        let suffix = held.suffix.clone();
        if (!slider.has_focus() || mute_changed) && shown != *value {
            held.value = *value;
            drop(held_ref);
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            slider.set_value(*value as f64);
            value_label.set_label(&format!("{value}{suffix}"));
        }
    }
}

fn build_controls_grid(controls: &[Control]) -> (gtk4::Grid, Vec<SliderRow>, Vec<Rc<RefCell<Control>>>) {
    let grid = gtk4::Grid::builder().column_spacing(8).row_spacing(2).build();
    let has_mute = controls.iter().any(|c| c.mute.is_some());
    let has_labels = controls.iter().any(|c| c.show_label);
    let mut sliders = Vec::new();
    let mut held_list = Vec::new();
    for (index, control) in controls.iter().enumerate() {
        let row = i32::try_from(index).unwrap_or(i32::MAX);
        let name_label = control.show_label.then(|| {
            let lbl = gtk4::Label::builder()
                .label(&control.label)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(CONTROL_LABEL_MAX_CHARS)
                .build();
            lbl.add_css_class("control-label");
            lbl
        });
        let value_label = gtk4::Label::builder()
            .label(format!("{}{}", control.value, control.suffix))
            .xalign(1.0)
            .width_chars(CONTROL_VALUE_CHARS)
            .max_width_chars(CONTROL_VALUE_CHARS)
            .build();
        value_label.add_css_class("control-value");
        #[allow(clippy::cast_precision_loss)] // 0..=100 is exact in f64
        let slider = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, control.min as f64, 100.0, 1.0);
        #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
        slider.set_value(control.value as f64);
        slider.set_draw_value(false);
        slider.set_hexpand(true);
        slider.set_size_request(SLIDER_MIN_WIDTH, -1);
        slider.set_tooltip_text(Some(&control.label));
        slider.add_css_class("control");
        slider.update_property(&[gtk4::accessible::Property::Label(&control.label)]);
        let held = Rc::new(RefCell::new(control.clone()));
        let mute_button =
            control.mute.as_ref().map(|mute| build_mute_button(&control.label, mute, &held, &slider, &value_label));
        let (moved, shown, mbtn) = (Rc::clone(&held), value_label.clone(), mute_button.clone());
        slider.connect_value_changed(move |slider| {
            #[allow(clippy::cast_possible_truncation)]
            // rounded on purpose, as the Python did
            let value = slider.value().round_ties_even() as i64;
            let (on_change, suffix, unmute) = {
                let mut ctrl_ref = moved.borrow_mut();
                let ctrl = &mut *ctrl_ref;
                if value == ctrl.value {
                    return; // set by update() or mute snap, not by the person dragging
                }
                ctrl.value = value;
                let mut unmute = None;
                if let Some(m) = ctrl.mute.as_mut() {
                    if value > 0 {
                        m.restore_value = value;
                    }
                    if m.muted && value > 0 {
                        m.muted = false;
                        if let Some(btn) = &mbtn {
                            apply_mute_visual(btn, &ctrl.label, m);
                        }
                        unmute = Some(Rc::clone(&m.on_toggle));
                    }
                }
                (Rc::clone(&ctrl.on_change), ctrl.suffix.clone(), unmute)
            };
            shown.set_label(&format!("{value}{suffix}"));
            if let Some(unmute) = unmute {
                unmute(false);
            }
            on_change(value);
        });
        let mut col = 0;
        if has_labels {
            if let Some(lbl) = &name_label {
                grid.attach(lbl, col, row, 1, 1);
            }
            col += 1;
        }
        if has_mute {
            if let Some(btn) = &mute_button {
                grid.attach(btn, col, row, 1, 1);
            }
            col += 1;
        }
        grid.attach(&slider, col, row, 1, 1);
        grid.attach(&value_label, col + 1, row, 1, 1);
        sliders.push((control.clone(), slider, value_label, mute_button));
        held_list.push(held);
    }
    grid.add_css_class("control");
    grid.set_margin_bottom(8);
    (grid, sliders, held_list)
}

fn build_mute_button(
    control_label: &str,
    mute: &ControlMute,
    held: &Rc<RefCell<Control>>,
    slider: &gtk4::Scale,
    value_label: &gtk4::Label,
) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(if mute.muted { mute.muted_icon } else { mute.icon });
    btn.add_css_class("icon-button");
    apply_mute_visual(&btn, control_label, mute);
    let (state, sc, lbl) = (Rc::clone(held), slider.clone(), value_label.clone());
    btn.connect_clicked(move |btn| {
        let (new_muted, target, suffix, on_toggle) = {
            let mut ctrl_ref = state.borrow_mut();
            let ctrl = &mut *ctrl_ref;
            let Some(m) = ctrl.mute.as_mut() else { return };
            let next = !m.muted;
            if next && ctrl.value > 0 {
                m.restore_value = ctrl.value;
            }
            m.muted = next;
            let snapped = if next { 0 } else { m.restore_value };
            ctrl.value = snapped;
            apply_mute_visual(btn, &ctrl.label, m);
            (next, snapped, ctrl.suffix.clone(), Rc::clone(&m.on_toggle))
        };
        #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
        sc.set_value(target as f64);
        lbl.set_label(&format!("{target}{suffix}"));
        on_toggle(new_muted);
    });
    btn
}

fn apply_mute_visual(btn: &gtk4::Button, control_label: &str, mute: &ControlMute) {
    btn.set_icon_name(if mute.muted { mute.muted_icon } else { mute.icon });
    if mute.muted {
        btn.add_css_class("muted");
    } else {
        btn.remove_css_class("muted");
    }
    let tip = format!("{} {control_label}", if mute.muted { "Unmute" } else { "Mute" });
    btn.set_tooltip_text(Some(&tip));
    btn.update_property(&[gtk4::accessible::Property::Label(&tip)]);
}

fn footer_icon_rgb() -> (f64, f64, f64) {
    theming::current().map_or((0.88, 0.75, 0.72), |t| {
        (f64::from(t.hi.r) / 255.0, f64::from(t.hi.g) / 255.0, f64::from(t.hi.b) / 255.0)
    })
}

/// Draw crisp Fluent UI 24px-grid vector icons (rounded strokes) for the Power flyout footer row.
fn draw_footer_icon(cr: &cairo::Context, width: f64, height: f64, icon: FooterIcon) {
    let pi = std::f64::consts::PI;
    let (r, g, b) = footer_icon_rgb();
    let _ = cr.save();
    cr.scale(width / 24.0, height / 24.0);
    cr.set_source_rgba(r, g, b, 0.92);
    cr.set_line_width(1.85);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    match icon {
        FooterIcon::Lock => {
            // Shackle arch
            cr.move_to(8.5, 10.0);
            cr.line_to(8.5, 7.5);
            cr.arc(12.0, 7.5, 3.5, pi, 2.0 * pi);
            cr.line_to(15.5, 10.0);
            let _ = cr.stroke();
            // Rounded padlock body
            let (left, top, bw, bh, rad) = (5.0, 10.0, 14.0, 10.0, 2.5);
            cr.new_sub_path();
            cr.arc(left + bw - rad, top + rad, rad, -pi / 2.0, 0.0);
            cr.arc(left + bw - rad, top + bh - rad, rad, 0.0, pi / 2.0);
            cr.arc(left + rad, top + bh - rad, rad, pi / 2.0, pi);
            cr.arc(left + rad, top + rad, rad, pi, 1.5 * pi);
            cr.close_path();
            let _ = cr.stroke();
            // Keyhole dot
            cr.arc(12.0, 15.0, 1.25, 0.0, 2.0 * pi);
            let _ = cr.fill();
        }
        FooterIcon::LogOut => {
            // Left rounded door frame
            cr.move_to(11.0, 4.5);
            cr.line_to(7.0, 4.5);
            cr.arc_negative(7.0, 6.5, 2.0, -pi / 2.0, -pi);
            cr.line_to(5.0, 17.5);
            cr.arc_negative(7.0, 17.5, 2.0, pi, pi / 2.0);
            cr.line_to(11.0, 19.5);
            let _ = cr.stroke();
            // Outward arrow
            cr.move_to(10.0, 12.0);
            cr.line_to(19.5, 12.0);
            cr.move_to(16.0, 8.5);
            cr.line_to(19.5, 12.0);
            cr.line_to(16.0, 15.5);
            let _ = cr.stroke();
        }
        FooterIcon::Restart => {
            // Clockwise arc + arrowhead
            cr.arc(12.0, 12.0, 6.8, -0.35 * pi, 1.35 * pi);
            let _ = cr.stroke();
            cr.move_to(15.2, 4.2);
            cr.line_to(16.0, 8.4);
            cr.line_to(11.8, 8.4);
            let _ = cr.stroke();
        }
        FooterIcon::ShutDown => {
            // Open power ring with top gap + vertical stem
            cr.arc(12.0, 12.8, 6.8, -0.28 * pi, 1.28 * pi);
            let _ = cr.stroke();
            cr.move_to(12.0, 4.2);
            cr.line_to(12.0, 11.2);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_shortened_and_meters_filled() {
        assert_eq!(fit("A very long device name that goes on", 28).chars().count(), 28);
        assert!(fit("A very long device name that goes on", 28).ends_with('…'));
        assert_eq!(fit("Short", 28), "Short");
        assert_eq!([None, Some(0), Some(1), Some(25), Some(74), Some(100)].map(bar_count), [0, 0, 1, 2, 3, 4]);
    }

    /// GTK draws a widget whose style class has no rule in its own colors, which match no theme.
    #[test]
    fn every_style_class_of_a_flyout_has_a_rule() {
        const OF_GTK: [&str; 1] = ["destructive-action"];
        let folder = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("src/flyouts");
        let mut sources = String::new();
        for file in std::fs::read_dir(folder).unwrap() {
            sources += &std::fs::read_to_string(file.unwrap().path()).unwrap();
        }
        let rules: String = sources.lines().chain(CSS.lines()).filter(|line| line.starts_with("window.")).collect();
        let used: Vec<&str> = sources
            .split("add_css_class(\"")
            .skip(1)
            .filter_map(|rest| rest.split_once("\")").map(|(class, _)| class))
            .filter(|class| !class.contains(|c: char| c.is_whitespace() || c == '\\'))
            .collect();
        assert!(used.contains(&"section"), "{used:?}");
        let without_rule: Vec<&str> = used
            .into_iter()
            .filter(|class| !OF_GTK.contains(class))
            .filter(|class| {
                !rules.split(&format!(".{class}")).skip(1).any(|rest| rest.starts_with([' ', '.', ':', ',']))
            })
            .collect();
        assert_eq!(without_rule, Vec::<&str>::new());
    }

    #[test]
    fn a_table_renders_as_text() {
        let columns = [Column::dim("type"), Column::name("name"), Column::plain("status")];
        let mut section =
            Section::new("MY DEVICES", Some(cells(&[("type", "Type"), ("name", "Device"), ("status", "Status")])));
        section.items.push(
            Item::new(cells(&[("type", "Headset"), ("name", "Buds"), ("status", "Connected")]), None).active(true),
        );
        let actions =
            Section { title: "ACTIONS".into(), headers: None, items: vec![Item::new(label("Turn off"), None)] };
        assert_eq!(
            render_text(&columns, &[section, actions]),
            "MY DEVICES\n  Type     Device  Status\n✓ Headset  Buds    Connected\n\nACTIONS\n  Turn off"
        );
    }

    #[test]
    fn a_row_is_keyed_by_its_cells_unless_given_a_key() {
        let row = Item::new(cells(&[("name", "Café"), ("detail", "")]), None);
        assert_eq!(row.key, "{\"detail\": \"\", \"name\": \"Caf\\u00e9\"}");
        assert_eq!(row.key("x").key, "x");
    }
}
