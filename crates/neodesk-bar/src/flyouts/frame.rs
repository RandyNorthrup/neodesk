//! The flyouts' shared frame: rose gold glass panels that hang from their bar item, as desktop-menus drew them
//! (`neodesk.bar.flyouts.frame`).
//!
//! The same look (desktop-menus' CSS, scoped to the flyout windows so nothing else in the bar's process is restyled)
//! and the same behaviour: a click anywhere else closes the flyout (a transparent full-screen layer under it catches
//! the click, the bar's own items included, so a second click on the item closes it), and so do Esc and the focus
//! moving elsewhere. A menu is a table of sections of items with a search box: type to filter, arrows to move, Enter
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

use crate::{layer, theming};

/// Longer names are shortened with an ellipsis.
pub const NAME_MAX: usize = 28;
const MAX_LIST_HEIGHT: i32 = 560;
/// Minimum distance from the screen edges.
const EDGE_GAP: i32 = 8;
const METER_BARS: i64 = 4;
/// Percent per bar.
const METER_STEP: i64 = 25;
const METER_BAR_WIDTH: i32 = 4;
const METER_BAR_BASE: i32 = 4;
const METER_BAR_RISE: i32 = 3;
const NAME_WIDTH_CHARS: i32 = 16;
const CONTROL_VALUE_CHARS: i32 = 5;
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
    "
window.dropdown .panel { ",
    "background: linear-gradient(170deg, rgba(74, 44, 51, 0.62) 0%, rgba(20, 12, 14, 0.58) 45%,
                                     rgba(13, 8, 9, 0.66) 100%);
         border: 1px solid rgba(224, 191, 184, 0.32); border-top: none; border-radius: 0 0 20px 20px;
         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(18px);
         box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);",
    " }
window.dropdown .title { font-weight: bold; font-size: 12pt; color: #f0d4cf; margin: 0 4px 8px 4px; }
window.dropdown entry { background: rgba(26, 16, 19, 0.75); color: #e0bfb8; border: 1px solid rgba(183, 110, 121, 0.45);
        border-radius: 8px; min-height: 30px; caret-color: #b76e79; box-shadow: none; outline: none; }
window.dropdown entry:focus-within { border-color: #b76e79; }
window.dropdown entry image { color: #b76e79; }
window.dropdown scrolledwindow, window.dropdown list { background: transparent; }
window.dropdown .section { color: #b76e79; font-weight: bold; font-size: 9pt; letter-spacing: 1px;
           margin: 14px 4px 4px 4px; padding-bottom: 4px; border-bottom: 1px solid rgba(183, 110, 121, 0.35); }
window.dropdown .columns { color: rgba(224, 191, 184, 0.5); font-size: 8.5pt; padding: 4px 10px 2px 10px; }
window.dropdown row { padding: 6px 10px; border-radius: 10px; color: #e0bfb8; outline: none; background: transparent; }
window.dropdown row:hover { background: rgba(224, 191, 184, 0.08); }
window.dropdown row:selected, window.dropdown row:focus { background: rgba(183, 110, 121, 0.28); color: #ffffff;
                          box-shadow: inset 0 0 0 1px rgba(224, 191, 184, 0.22); }
window.dropdown row:disabled { color: rgba(224, 191, 184, 0.5); }
window.dropdown .mark { color: #b76e79; font-weight: bold; }
window.dropdown .current { font-weight: bold; color: #f0d4cf; }
window.dropdown .dim { color: rgba(224, 191, 184, 0.6); }
window.dropdown row:selected .dim, window.dropdown row:focus .dim { color: rgba(255, 255, 255, 0.75); }
window.dropdown .bar { background: rgba(224, 191, 184, 0.18); border-radius: 1px; }
window.dropdown .bar.on { background: #b76e79; }
window.dropdown .control { padding: 2px 10px; }
window.dropdown .control-label { color: #e0bfb8; }
window.dropdown .control-value { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info { padding: 2px 10px; }
window.dropdown .info-label { color: rgba(224, 191, 184, 0.6); }
window.dropdown .info-value { color: #e0bfb8; }
/* GTK's own theme outlines a slider's trough and focused fields in its blue accent: none of it in the flyouts. */
window.dropdown scale { outline: none; }
window.dropdown scale trough { background: rgba(224, 191, 184, 0.18); min-height: 4px; border-radius: 2px;
               border: none; outline: none; box-shadow: none; }
window.dropdown scale highlight { background: #b76e79; border-radius: 2px; }
window.dropdown scale slider { background: #f0d4cf; min-width: 14px; min-height: 14px; border-radius: 7px; margin: -6px;
               box-shadow: none; }
window.dropdown scale:focus-within slider { background: #ffffff; }
/* Form controls (clock settings, password prompt) */
window.dropdown .setting { padding: 5px 2px; }
window.dropdown .setting-label { color: #e0bfb8; }
window.dropdown .setting-detail { font-size: 9pt; color: rgba(224, 191, 184, 0.6); }
window.dropdown .error { font-size: 9pt; color: #e8737c; }
window.dropdown switch { background: rgba(224, 191, 184, 0.18); border: none; border-radius: 13px; box-shadow: none; }
window.dropdown switch:checked { background: #b76e79; }
window.dropdown switch slider { background: #f0d4cf; border: none; border-radius: 11px; min-width: 20px;
                min-height: 20px; box-shadow: none; }
window.dropdown spinbutton { background: rgba(26, 16, 19, 0.75); color: #e0bfb8;
             border: 1px solid rgba(183, 110, 121, 0.45); border-radius: 8px; box-shadow: none; }
window.dropdown spinbutton button { background: none; border: none; color: #b76e79; box-shadow: none; }
window.dropdown spinbutton:focus-within { border-color: #b76e79; outline: none; box-shadow: none; }
window.dropdown selection { background: rgba(183, 110, 121, 0.55); color: #ffffff; }
window.dropdown *:focus-visible { outline-color: rgba(224, 191, 184, 0.55); }
window.dropdown button.pill { background: rgba(26, 16, 19, 0.75); color: #e0bfb8;
              border: 1px solid rgba(183, 110, 121, 0.45); border-radius: 8px; box-shadow: none; min-height: 28px;
              padding: 0 10px; }
window.dropdown button.pill:checked, window.dropdown button.pill.primary { background: #b76e79; color: #1a0f12;
                                                                          font-weight: bold; }
window.dropdown button.pill:hover { border-color: #e0bfb8; }
"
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
}

impl Column {
    /// A plain column.
    #[must_use]
    pub const fn plain(key: &'static str) -> Self {
        Self { key, end: false, dim: false, content: Content::Text }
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

/// A live slider above the list (a volume): its change callback gets each new 0-100 value at once.
#[derive(Clone)]
pub struct Control {
    /// Its name.
    pub label: String,
    /// Its value.
    pub value: i64,
    /// Told each new value.
    pub on_change: Rc<dyn Fn(i64)>,
    /// What follows the value ("%").
    pub suffix: String,
}

impl Control {
    /// A slider in percent.
    #[must_use]
    pub fn new(label: &str, value: i64, on_change: Rc<dyn Fn(i64)>) -> Self {
        Self { label: label.to_owned(), value, on_change, suffix: "%".to_owned() }
    }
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
                section.headers.as_ref().map(sorted).unwrap_or_default(),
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
    focus_check: RefCell<Option<glib::SourceId>>,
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
        let popup = gtk4::Window::builder().child(panel).build();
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
                    // Decided once the events already received are handled: a compositor may take the keyboard away
                    // and give it straight back (Sway does on a click inside the popup); only focus that has really
                    // moved elsewhere (another window, a shortcut) closes the flyout.
                    let weak = Rc::downgrade(&inner);
                    let popup = popup.clone();
                    let check = glib::idle_add_local_once(move || {
                        let Some(inner) = weak.upgrade() else { return };
                        inner.focus_check.replace(None);
                        if !inner.windows.borrow().is_empty() && !popup.is_active() {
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
        let left =
            if self.0.align == Align::Center { anchor.x + (anchor.width - width).div_euclid(2) } else { anchor.x };
        let margin = EDGE_GAP.max(left.min(anchor.bar_width - width - EDGE_GAP));
        layer::anchor(popup, &[Edge::Top, Edge::Left], &[(Edge::Left, margin)]);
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
    /// Facts above the table.
    pub info: Vec<(String, String)>,
    /// The facts' heading.
    pub info_title: Option<String>,
    /// Whether it has a search box.
    pub searchable: bool,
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

struct MenuInner {
    spec: RefCell<MenuSpec>,
    flyout: Flyout,
    groups: HashMap<String, gtk4::SizeGroup>,
    current: RefCell<Vec<Section>>,
    listbox: gtk4::ListBox,
    search: gtk4::SearchEntry,
    sliders: RefCell<Vec<(Control, gtk4::Scale, gtk4::Label)>>,
    controls: RefCell<Vec<Rc<RefCell<Control>>>>,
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
        self.0.sliders.borrow().iter().map(|(_, s, _)| s.clone()).collect()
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
            self.0.spec.borrow_mut().info = info;
            self.fill_info(&grid);
        }
        let controls_held: Vec<Rc<RefCell<Control>>> = self.0.controls.borrow().clone();
        let sliders = self.0.sliders.borrow().clone();
        for (((_, slider, value_label), control), value) in sliders.iter().zip(&controls_held).zip(controls) {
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
            label.set_max_width_chars(i32::try_from(NAME_MAX).unwrap_or(i32::MAX));
            label.set_width_chars(NAME_WIDTH_CHARS);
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
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        row.add_css_class("columns");
        row.append(&self.mark_cell("", &[]));
        let columns = self.0.spec.borrow().columns.clone();
        for column in &columns {
            let text = headers.get(column.key).cloned().unwrap_or_default();
            let header = gtk4::Label::builder().label(&text).xalign(if column.end { 1.0 } else { 0.0 }).build();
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
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        line.append(&self.mark_cell(if item.active { "✓" } else { "" }, &["mark"]));
        if let Some(text) = item.cells.get("label") {
            line.append(&gtk4::Label::builder().label(text).xalign(0.0).build());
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
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .max_content_height(MAX_LIST_HEIGHT)
            .build();
        scroller.set_child(Some(&self.0.listbox));
        let heading = gtk4::Label::builder().label(&spec.title).xalign(0.0).build();
        heading.add_css_class("title");
        let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        panel.add_css_class("panel");
        panel.append(&heading);
        if !spec.info.is_empty() {
            self.info(&panel, spec.info_title.as_deref());
        }
        if !spec.controls.is_empty() {
            self.controls(&panel, &spec);
        }
        if spec.searchable {
            panel.append(&self.0.search);
        }
        panel.append(&scroller);
        panel
    }

    fn section_title(panel: &gtk4::Box, title: Option<&str>) {
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            let heading = gtk4::Label::builder().label(title).xalign(0.0).build();
            heading.add_css_class("section");
            panel.append(&heading);
        }
    }

    fn info(&self, panel: &gtk4::Box, title: Option<&str>) {
        Self::section_title(panel, title);
        let grid = gtk4::Grid::builder().column_spacing(24).row_spacing(4).build();
        grid.add_css_class("info");
        self.fill_info(&grid);
        grid.set_margin_bottom(4);
        panel.append(&grid);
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
            let value_label = gtk4::Label::builder().label(value).xalign(0.0).build();
            value_label.add_css_class("info-value");
            grid.attach(&key_label, 0, row, 1, 1);
            grid.attach(&value_label, 1, row, 1, 1);
        }
    }

    fn controls(&self, panel: &gtk4::Box, spec: &MenuSpec) {
        Self::section_title(panel, spec.controls_title.as_deref());
        let grid = gtk4::Grid::builder().column_spacing(12).row_spacing(2).build();
        for (index, control) in spec.controls.iter().enumerate() {
            let row = i32::try_from(index).unwrap_or(i32::MAX);
            let name_label = gtk4::Label::builder().label(&control.label).xalign(0.0).build();
            name_label.add_css_class("control-label");
            let value_label = gtk4::Label::builder()
                .label(format!("{}{}", control.value, control.suffix))
                .xalign(1.0)
                .width_chars(CONTROL_VALUE_CHARS)
                .build();
            value_label.add_css_class("control-value");
            let slider = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            slider.set_value(control.value as f64);
            slider.set_draw_value(false);
            slider.set_hexpand(true);
            slider.add_css_class("control");
            slider.update_property(&[gtk4::accessible::Property::Label(&control.label)]);
            let held = Rc::new(RefCell::new(control.clone()));
            let (moved, shown) = (Rc::clone(&held), value_label.clone());
            slider.connect_value_changed(move |slider| {
                #[allow(clippy::cast_possible_truncation)]
                // rounded on purpose, as the Python did
                let value = slider.value().round_ties_even() as i64;
                let (on_change, suffix) = {
                    let mut control = moved.borrow_mut();
                    if value == control.value {
                        return; // set by update(), not by the person dragging
                    }
                    control.value = value;
                    (Rc::clone(&control.on_change), control.suffix.clone())
                };
                shown.set_label(&format!("{value}{suffix}"));
                on_change(value);
            });
            grid.attach(&name_label, 0, row, 1, 1);
            grid.attach(&slider, 1, row, 1, 1);
            grid.attach(&value_label, 2, row, 1, 1);
            self.0.sliders.borrow_mut().push((control.clone(), slider, value_label));
            self.0.controls.borrow_mut().push(held);
        }
        grid.add_css_class("control");
        grid.set_margin_bottom(8);
        panel.append(&grid);
    }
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
