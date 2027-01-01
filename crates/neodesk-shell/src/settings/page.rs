// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Renders a page's layout as GTK widgets and keeps them in step with the real settings (`neodesk.settings.page`).
//!
//! The widgets are the Python page's, built the same way in the same order with the same properties, classes and
//! accessible names. What a control reads comes from Settings' thread ([`super::service`]); what the user does
//! goes back to it as a [`Command`]. A value the user is changing is not put back by a reading that left before
//! the change (the Python page applied every change at once, so none could), and a field being typed in is never
//! rewritten.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;

use super::arrangement_view::ArrangementView;
use super::controls::{GalleryState, fmt_g};
use super::view::{
    Command, ControlId, ControlView, Input, Kind, PageView, Reading, RowActionView, RowView, SectionView, Status,
    StatusMessage, Value,
};
use crate::ui::a11y;

/// Space between rows.
pub const ROW_SPACING: i32 = 12;
/// A slider's and a meter's width on desktop sheets.
pub const SLIDER_WIDTH_PX: i32 = 220;
/// A slider's and a meter's width on compact portrait / 2x `HiDPI` sheets.
pub const COMPACT_SLIDER_WIDTH_PX: i32 = 110;
/// How often a meter reads its level.
pub const METER_INTERVAL_MS: u64 = 100;
/// Minimum time an informational/success status banner stays before dismissing itself (`#363`).
pub const MESSAGE_DISMISS_BASE_MS: u64 = 4_000;
/// Character threshold above which extra reading time is added to a status banner (`#363`).
pub const MESSAGE_DISMISS_BASE_CHARS: usize = 40;
/// Extra reading time per character beyond [`MESSAGE_DISMISS_BASE_CHARS`] (`#363`).
pub const MESSAGE_DISMISS_EXTRA_MS_PER_CHAR: u64 = 60;
/// Fallback double-click guard window when GTK reports an invalid `gtk-double-click-time`.
const DEFAULT_DOUBLE_CLICK_MS: u64 = 400;
/// An app icon's size in a row.
pub const APP_ICON_PX: i32 = 32;
/// A text field's width: a path or a font name read whole (GTK's default shows ~20 characters).
pub const TEXT_WIDTH_CHARS: i32 = 34;
/// The two names of the button that uninstalls an app: the first press asks, the second one does it.
const UNINSTALL: &str = "Uninstall";
const REALLY_UNINSTALL: &str = "Really uninstall";

/// Sends a command to Settings' thread.
pub type Send = Rc<dyn Fn(Command)>;

/// Stable key for an item or dynamic row across refreshes: `(name, occurrence)`.
type Keyed = (String, usize);

/// What command is expected to produce the next [`Effect::Readings`] reply.
#[derive(Clone, Copy)]
enum PendingCommand {
    Refresh,
    Set(ControlId),
    RowAction(ActionIdOf),
}

/// Live GTK widgets of one row inside a [`Kind::Items`] list.
struct ItemRowWidgets {
    row: gtk::Box,
    label: gtk::Label,
    index: Rc<Cell<usize>>,
    buttons: Vec<gtk::Button>,
}

/// Live GTK widgets of one action button (and optional inline text/password field) in a [`Kind::Rows`] line.
struct RowActionWidgets {
    view: RowActionView,
    action_id: Rc<Cell<ActionIdOf>>,
    widget: gtk::Widget,
    button: gtk::Button,
    entry: Option<gtk::Widget>,
    last_submitted: Rc<RefCell<Option<String>>>,
}

/// Live GTK widgets of one line inside a [`Kind::Rows`] list.
struct DynamicRowWidgets {
    title: String,
    detail: String,
    icon: String,
    app_icon: String,
    line: gtk::Box,
    icon_widget: Option<gtk::Image>,
    app_icon_widget: Option<gtk::Image>,
    text_box: gtk::Box,
    detail_label: Option<gtk::Label>,
    actions: Vec<RowActionWidgets>,
}

/// What one control is on screen.
enum Widget {
    Toggle {
        switch: gtk::Switch,
        updating: Rc<Cell<bool>>,
    },
    Choice {
        menu: gtk::DropDown,
        values: Rc<RefCell<Vec<String>>>,
        updating: Rc<Cell<bool>>,
    },
    Slider {
        scale: gtk::Scale,
        updating: Rc<Cell<bool>>,
    },
    Text {
        entry: gtk::Entry,
        file_picker_wrap: Option<gtk::Box>,
        last_sent: Rc<RefCell<String>>,
    },
    Search {
        entry: gtk::SearchEntry,
        last_sent: Rc<RefCell<String>>,
    },
    Items {
        holder: gtk::Box,
        reorderable: bool,
        all: Rc<RefCell<Vec<String>>>,
        last_items: RefCell<Option<Vec<(String, String)>>>,
        live_rows: RefCell<Vec<(Keyed, ItemRowWidgets)>>,
    },
    Rows {
        holder: gtk::Box,
        empty: String,
        last_rows: RefCell<Option<Vec<RowView>>>,
        live_rows: RefCell<Vec<(Keyed, DynamicRowWidgets)>>,
        empty_label: RefCell<Option<gtk::Label>>,
    },
    Info {
        value: gtk::Label,
    },
    Meter {
        bar: gtk::LevelBar,
        level: super::controls::Level,
        timer: RefCell<Option<glib::SourceId>>,
    },
    Group {
        holder: gtk::Box,
        empty: String,
        live_children: RefCell<Vec<(ControlId, gtk::Box, gtk::Widget)>>,
        empty_label: RefCell<Option<gtk::Label>>,
    },
    Arrangement {
        view: ArrangementView,
    },
    Gallery {
        hero_picture: gtk::Picture,
        hero_live: RefCell<Option<(String, gtk::MediaFile)>>,
        hero_title: gtk::Label,
        hero_subtitle: gtk::Label,
        hero_live_badge: gtk::Label,
        hero_frame: gtk::Overlay,
        hero_css: gtk::CssProvider,
        grid: gtk::FlowBox,
        last_items: RefCell<Vec<super::controls::GalleryItem>>,
    },
    Button,
}

struct RowAnchor {
    section: String,
    label: String,
    row: gtk::Widget,
    focus_target: gtk::Widget,
    advanced: bool,
    pinned: bool,
    group_id: Option<ControlId>,
}

struct GroupMeta {
    section: String,
    advanced: bool,
    pinned: bool,
}

struct Inner {
    id: String,
    root: gtk::Box,
    pinned: gtk::Box,
    scroller: gtk::ScrolledWindow,
    body: gtk::Box,
    message: gtk::Label,
    message_timer: RefCell<Option<glib::SourceId>>,
    message_dismiss_ms: Cell<Option<u64>>,
    message_hovered: Cell<bool>,
    message_focused: Cell<bool>,
    send: Send,
    widgets: RefCell<HashMap<ControlId, Widget>>,
    /// The sliders' rows, shown or hidden by what each reads ([`Value::Hidden`]).
    slider_rows: RefCell<HashMap<ControlId, gtk::Box>>,
    /// Indexed row anchors for search result navigation (`#314`).
    anchors: RefCell<Vec<RowAnchor>>,
    /// Section/advanced metadata for each `Widget::Group` so rebuilt child rows register anchors (`#314`).
    group_meta: RefCell<HashMap<ControlId, GroupMeta>>,
    /// The `"Advanced"` expander, if this page has Advanced sections.
    advanced_expander: RefCell<Option<gtk::Expander>>,
    /// Currently highlighted row widget (if any) and its auto-clear timer.
    highlighted_row: RefCell<Option<gtk::Widget>>,
    highlight_timer: RefCell<Option<glib::SourceId>>,
    /// The list with a `"Really uninstall"` button, and the time after which that goes back to `"Uninstall"` unless
    /// the mouse or the keyboard is on it (`#391`).
    confirm_timer: RefCell<Option<glib::SourceId>>,
    confirm_owner: Cell<Option<ControlId>>,
    confirm_hovered: Cell<bool>,
    confirm_focused: Cell<bool>,
    /// Rows with wide controls (text entries, dropdowns, sliders, meters) that stack vertically on compact sheets.
    stackable_rows: RefCell<HashMap<ControlId, gtk::Box>>,
    /// Row title labels that wrap only on compact portrait/zoomed sheets (keeping desktop measurement exact).
    row_labels: RefCell<HashMap<ControlId, gtk::Label>>,
    /// Row description labels whose `width_chars` shrinks only on compact sheets.
    detail_labels: RefCell<HashMap<ControlId, gtk::Label>>,
    /// The text fields, to tell Settings' thread which are being typed in.
    entries: RefCell<Vec<(ControlId, gtk::Entry)>>,
    /// Changes sent and not yet answered, by control.
    in_flight: RefCell<HashMap<ControlId, u32>>,
    /// For each command sent that is answered with a reading, what triggered it.
    expected: RefCell<VecDeque<PendingCommand>>,
    /// Hardware keycodes currently pressed on this page, so held-Enter key repeats never auto-confirm destructive buttons (`#362`).
    keys_held: RefCell<HashSet<u32>>,
    /// Whether the current capture-phase key-pressed event is an auto-repeat of a held key.
    last_key_was_repeat: Cell<bool>,
    built: Cell<bool>,
    /// Its first reading has been applied.
    ready: Cell<bool>,
    /// The next page has been prepared after this one.
    prepared: Cell<bool>,
    shown: Cell<bool>,
    compact: Cell<bool>,
    has_pinned: Cell<bool>,
}

/// One page's widgets; [`Page::refresh`] asks for every value again.
#[derive(Clone)]
pub struct Page {
    inner: Rc<Inner>,
}

impl Page {
    /// The page `id`'s (empty) root, filled when its layout arrives ([`Page::fill`]); building it is asked for.
    #[must_use]
    pub fn new(id: &str, send: Send) -> Self {
        let root =
            gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(0).hexpand(true).vexpand(true).build();
        let pinned = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .visible(false)
            .build();
        pinned.add_css_class("settings-pinned-zone");
        // Float status/confirmation banners inside an overlay over the scroller so showing or hiding
        // a notice never shifts the list rows underneath the pointer (`#124`).
        let message = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .visible(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(14)
            .margin_start(24)
            .margin_end(24)
            .build();
        message.add_css_class("settings-message");
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).hexpand(true).build();
        body.add_css_class("settings-scroll-body");
        let scroller = gtk::ScrolledWindow::builder()
            .child(&body)
            .hexpand(true)
            .vexpand(true)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        scroller.set_overflow(gtk::Overflow::Hidden);
        scroller.add_css_class("settings-page-scroll");
        let overlay = gtk::Overlay::builder().child(&scroller).hexpand(true).vexpand(true).build();
        overlay.add_overlay(&message);
        root.append(&pinned);
        root.append(&overlay);
        let page = Self {
            inner: Rc::new(Inner {
                id: id.to_owned(),
                root: root.clone(),
                pinned,
                scroller,
                body,
                message: message.clone(),
                message_timer: RefCell::new(None),
                message_dismiss_ms: Cell::new(None),
                message_hovered: Cell::new(false),
                message_focused: Cell::new(false),
                send,
                widgets: RefCell::new(HashMap::new()),
                slider_rows: RefCell::new(HashMap::new()),
                anchors: RefCell::new(Vec::new()),
                group_meta: RefCell::new(HashMap::new()),
                advanced_expander: RefCell::new(None),
                highlighted_row: RefCell::new(None),
                highlight_timer: RefCell::new(None),
                stackable_rows: RefCell::new(HashMap::new()),
                row_labels: RefCell::new(HashMap::new()),
                detail_labels: RefCell::new(HashMap::new()),
                confirm_timer: RefCell::new(None),
                confirm_owner: Cell::new(None),
                confirm_hovered: Cell::new(false),
                confirm_focused: Cell::new(false),
                entries: RefCell::new(Vec::new()),
                in_flight: RefCell::new(HashMap::new()),
                expected: RefCell::new(VecDeque::new()),
                keys_held: RefCell::new(HashSet::new()),
                last_key_was_repeat: Cell::new(false),
                built: Cell::new(false),
                ready: Cell::new(false),
                prepared: Cell::new(false),
                shown: Cell::new(false),
                compact: Cell::new(false),
                has_pinned: Cell::new(false),
            }),
        };
        page.wire_controllers(&root, &message);
        page.inner.expected.borrow_mut().push_back(PendingCommand::Refresh); // the build's first refresh
        (page.inner.send)(Command::Build(id.to_owned()));
        page
    }

    fn wire_controllers(&self, root: &gtk::Box, message: &gtk::Label) {
        // Track held hardware keycodes at the page root (Capture runs outer-to-inner before button controllers)
        // so auto-repeated Enter/Space presses can never accidentally confirm a destructive button (`#362`).
        let root_keys = gtk::EventControllerKey::new();
        root_keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_press = Rc::downgrade(&self.inner);
        root_keys.connect_key_pressed(move |_, _, keycode, _| {
            if let Some(inner) = weak_press.upgrade() {
                let repeated = !inner.keys_held.borrow_mut().insert(keycode);
                inner.last_key_was_repeat.set(repeated);
            }
            glib::Propagation::Proceed
        });
        let weak_release = Rc::downgrade(&self.inner);
        root_keys.connect_key_released(move |_, _, keycode, _| {
            if let Some(inner) = weak_release.upgrade() {
                inner.keys_held.borrow_mut().remove(&keycode);
                inner.last_key_was_repeat.set(false);
            }
        });
        root.add_controller(root_keys);
        let root_focus = gtk::EventControllerFocus::new();
        let weak_leave = Rc::downgrade(&self.inner);
        root_focus.connect_leave(move |_| {
            if let Some(inner) = weak_leave.upgrade() {
                inner.keys_held.borrow_mut().clear();
                inner.last_key_was_repeat.set(false);
            }
        });
        root.add_controller(root_focus);
        // Whoever takes the mouse is no longer on the "Really uninstall" button that the keyboard left open (`#391`).
        let root_press =
            gtk::GestureClick::builder().button(0).propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak_press = Rc::downgrade(&self.inner);
        root_press.connect_pressed(move |_, _, _, _| {
            if let Some(inner) = weak_press.upgrade()
                && inner.confirm_focused.replace(false)
            {
                Self { inner }.schedule_confirm_disarm();
            }
        });
        root.add_controller(root_press);
        // Pause auto-dismiss while the pointer or keyboard focus rests on the status banner (`#363`).
        let banner_motion = gtk::EventControllerMotion::new();
        let weak_enter = Rc::downgrade(&self.inner);
        banner_motion.connect_enter(move |_, _, _| {
            if let Some(inner) = weak_enter.upgrade() {
                inner.message_hovered.set(true);
                cancel_inner_message_timer(&inner);
            }
        });
        let weak_leave_ptr = Rc::downgrade(&self.inner);
        banner_motion.connect_leave(move |_| {
            if let Some(inner) = weak_leave_ptr.upgrade() {
                inner.message_hovered.set(false);
                arm_inner_message_timer(&inner);
            }
        });
        message.add_controller(banner_motion);
        let banner_focus = gtk::EventControllerFocus::new();
        let weak_f_enter = Rc::downgrade(&self.inner);
        banner_focus.connect_enter(move |_| {
            if let Some(inner) = weak_f_enter.upgrade() {
                inner.message_focused.set(true);
                cancel_inner_message_timer(&inner);
            }
        });
        let weak_f_leave = Rc::downgrade(&self.inner);
        banner_focus.connect_leave(move |_| {
            if let Some(inner) = weak_f_leave.upgrade() {
                inner.message_focused.set(false);
                arm_inner_message_timer(&inner);
            }
        });
        message.add_controller(banner_focus);
    }

    /// The page's root widget.
    #[must_use]
    pub fn root(&self) -> &gtk::Box {
        &self.inner.root
    }

    /// Whether its layout has arrived, been built and been read once (it can be shown).
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.inner.ready.get()
    }

    /// Toggle compact portrait/narrow sizing on sliders, meters, and row labels while keeping wide desktop sheets
    /// exact.
    pub fn set_compact(&self, compact: bool) {
        if self.inner.compact.replace(compact) == compact {
            return;
        }
        let width = if compact { COMPACT_SLIDER_WIDTH_PX } else { SLIDER_WIDTH_PX };
        let width_chars = if compact { 1 } else { -1 };
        self.inner.message.set_width_chars(width_chars);
        for label in self.inner.row_labels.borrow().values() {
            label.set_wrap(compact);
            label.set_width_chars(width_chars);
        }
        for label in self.inner.detail_labels.borrow().values() {
            label.set_width_chars(width_chars);
        }
        for row in self.inner.stackable_rows.borrow().values() {
            row.set_orientation(if compact { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            row.set_spacing(if compact { 6 } else { ROW_SPACING });
        }
        for widget in self.inner.widgets.borrow().values() {
            match widget {
                Widget::Slider { scale, .. } => scale.set_size_request(width, -1),
                Widget::Meter { bar, .. } => bar.set_size_request(width, -1),
                Widget::Text { entry, file_picker_wrap, .. } => {
                    entry.set_width_chars(entry_width_chars(compact, file_picker_wrap.is_some()));
                    entry.set_hexpand(compact || file_picker_wrap.is_some());
                    if let Some(wrap) = file_picker_wrap {
                        wrap.set_hexpand(compact);
                    }
                }
                Widget::Search { entry, .. } => {
                    entry.set_width_chars(entry_width_chars(compact, false));
                    entry.set_hexpand(compact);
                }
                Widget::Choice { menu, .. } => {
                    menu.set_hexpand(compact);
                }
                Widget::Arrangement { view } => {
                    view.set_compact(compact);
                }
                Widget::Gallery { grid, .. } => {
                    grid.set_min_children_per_line(if compact { 1 } else { 2 });
                    grid.set_max_children_per_line(if compact { 2 } else { 3 });
                }
                _ => {}
            }
        }
    }

    /// Whether the page after it has been prepared (see `window::Settings`).
    #[must_use]
    pub fn was_prepared(&self) -> bool {
        self.inner.prepared.get()
    }

    /// The page after it has been prepared.
    pub fn mark_prepared(&self) {
        self.inner.prepared.set(true);
    }

    /// Build the widgets of `view` with clean pinned top surfaces (Display canvas, Wallpaper live hero,
    /// Installed-apps search bar) separated from the independently scrolling grouped Section Cards below.
    pub fn fill(&self, view: &PageView) {
        if self.inner.built.replace(true) {
            return;
        }
        let mut has_pinned = false;
        let body = &self.inner.body;
        for section in &view.basic {
            if let Some(section_box) = self.build_section(section, false, &mut has_pinned) {
                body.append(&section_box);
            }
        }
        if !view.advanced.is_empty() {
            let holder = gtk::Box::new(gtk::Orientation::Vertical, 16);
            holder.set_margin_top(10);
            for section in &view.advanced {
                if let Some(section_box) = self.build_section(section, true, &mut has_pinned) {
                    holder.append(&section_box);
                }
            }
            let expander = gtk::Expander::builder().label("Advanced").child(&holder).build();
            expander.add_css_class("settings-advanced-card");
            a11y::name(&expander, &format!("Advanced {} settings", view.title), None);
            self.inner.advanced_expander.replace(Some(expander.clone()));
            body.append(&expander);
        }
        self.inner.has_pinned.set(has_pinned);
        self.sync_pinned_visibility();
    }

    /// Reveal, scroll into view, temporarily highlight, and focus a specific setting row (`#314`).
    pub fn focus_row(&self, section: &str, label: &str, advanced: bool) {
        let anchor = {
            let anchors = self.inner.anchors.borrow();
            anchors
                .iter()
                .find(|a| a.section == section && a.label == label && a.advanced == advanced)
                .or_else(|| anchors.iter().find(|a| a.label == label && a.advanced == advanced))
                .or_else(|| anchors.iter().find(|a| a.label.eq_ignore_ascii_case(label)))
                .map(|a| (a.row.clone(), a.focus_target.clone(), a.advanced, a.pinned))
        };
        let Some((row, focus_target, is_advanced, pinned)) = anchor else { return };
        if is_advanced && let Some(expander) = self.inner.advanced_expander.borrow().as_ref() {
            expander.set_expanded(true);
        }
        self.clear_highlight();
        row.add_css_class("settings-row-highlight");
        self.inner.highlighted_row.replace(Some(row.clone()));
        let weak = Rc::downgrade(&self.inner);
        let timer = glib::timeout_add_local_once(Duration::from_millis(2200), move || {
            if let Some(inner) = weak.upgrade() {
                inner.highlight_timer.replace(None);
                Self { inner }.clear_highlight();
            }
        });
        self.inner.highlight_timer.replace(Some(timer));

        let scroll_and_focus = |inner: &Rc<Inner>, row: &gtk::Widget, focus_target: &gtk::Widget, pinned: bool| {
            if !inner.shown.get() {
                return;
            }
            if pinned {
                inner.scroller.vadjustment().set_value(0.0);
            } else if let Some(bounds) = row.compute_bounds(&inner.body) {
                let vadj = inner.scroller.vadjustment();
                let max_scroll = (vadj.upper() - vadj.page_size()).max(0.0);
                let target = (f64::from(bounds.y()) - vadj.page_size() * 0.25).clamp(0.0, max_scroll);
                vadj.set_value(target);
            }
            if !focus_target.grab_focus() {
                row.child_focus(gtk::DirectionType::TabForward);
            }
        };

        let weak_idle = Rc::downgrade(&self.inner);
        let (row_idle, focus_idle) = (row.clone(), focus_target.clone());
        glib::idle_add_local_once(move || {
            if let Some(inner) = weak_idle.upgrade() {
                scroll_and_focus(&inner, &row_idle, &focus_idle, pinned);
            }
        });
        // Re-apply scroll once layout completes after a stack switch or Advanced expander reveal.
        let weak_settle = Rc::downgrade(&self.inner);
        glib::timeout_add_local_once(Duration::from_millis(60), move || {
            if let Some(inner) = weak_settle.upgrade() {
                scroll_and_focus(&inner, &row, &focus_target, pinned);
            }
        });
    }

    fn clear_highlight(&self) {
        if let Some(timer) = self.inner.highlight_timer.borrow_mut().take() {
            timer.remove();
        }
        if let Some(prev) = self.inner.highlighted_row.borrow_mut().take() {
            prev.remove_css_class("settings-row-highlight");
        }
    }

    fn sync_pinned_visibility(&self) {
        self.inner.pinned.set_visible(self.inner.has_pinned.get());
    }

    fn editing(&self) -> Vec<ControlId> {
        self.inner
            .entries
            .borrow()
            .iter()
            .filter(|(_, entry)| entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Show every control's current value (read on Settings' thread; a backend that cannot be read is reported on
    /// the page).
    pub fn refresh(&self) {
        if !self.inner.built.get() && self.inner.expected.borrow().is_empty() {
            return;
        }
        self.inner.expected.borrow_mut().push_back(PendingCommand::Refresh);
        (self.inner.send)(Command::Refresh { page: self.inner.id.clone(), editing: self.editing() });
    }

    fn cancel_confirm_timer(&self) {
        if let Some(id) = self.inner.confirm_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn reset_confirm_state(&self) {
        self.cancel_confirm_timer();
        self.inner.confirm_owner.set(None);
        self.inner.confirm_hovered.set(false);
        self.inner.confirm_focused.set(false);
        arm_inner_message_timer(&self.inner);
    }

    fn schedule_confirm_disarm(&self) {
        self.cancel_confirm_timer();
        if self.inner.confirm_owner.get().is_none()
            || !self.inner.shown.get()
            || self.inner.confirm_hovered.get()
            || self.inner.confirm_focused.get()
        {
            return;
        }
        let delay = self.inner.message_dismiss_ms.get().unwrap_or(MESSAGE_DISMISS_BASE_MS);
        let weak = Rc::downgrade(&self.inner);
        let id = glib::timeout_add_local_once(Duration::from_millis(delay), move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.confirm_timer.borrow_mut().take();
            let page = Self { inner };
            if page.inner.confirm_owner.get().is_none()
                || !page.inner.shown.get()
                || page.inner.confirm_hovered.get()
                || page.inner.confirm_focused.get()
            {
                return;
            }
            page.reset_confirm_state();
            page.inner.expected.borrow_mut().push_back(PendingCommand::Refresh);
            (page.inner.send)(Command::Disarm { page: page.inner.id.clone(), editing: page.editing() });
        });
        self.inner.confirm_timer.replace(Some(id));
    }

    /// Settings shows or hides this page (live readings such as the input meter run only while shown).
    pub fn set_shown(&self, shown: bool) {
        if shown == self.inner.shown.replace(shown) {
            return;
        }
        let had_confirm = !shown && self.inner.confirm_owner.get().is_some();
        if !shown {
            // Clear any banner, search highlight, and held-key state when closing Settings or switching pages (`#363`).
            self.clear_highlight();
            self.show_message(None);
            self.inner.keys_held.borrow_mut().clear();
            self.inner.last_key_was_repeat.set(false);
            self.reset_confirm_state();
        }
        (self.inner.send)(Command::Shown { page: self.inner.id.clone(), shown });
        if had_confirm {
            self.refresh();
        }
        for widget in self.inner.widgets.borrow().values() {
            match widget {
                Widget::Meter { bar, level, timer } => {
                    if let Some(source) = timer.take() {
                        source.remove();
                    }
                    if shown {
                        let (bar, level) = (bar.clone(), level.clone());
                        timer.replace(Some(glib::timeout_add_local(
                            Duration::from_millis(METER_INTERVAL_MS),
                            move || {
                                bar.set_value(level.get());
                                glib::ControlFlow::Continue
                            },
                        )));
                    } else {
                        bar.set_value(0.0);
                    }
                }
                Widget::Gallery { hero_live, .. } => {
                    if let Some((_, media)) = hero_live.borrow().as_ref() {
                        media.set_playing(shown);
                    }
                }
                _ => {}
            }
        }
    }

    /// Show (or hide) the page's status banner, styling errors distinctly from neutral/success notices (`#124`, `#363`).
    ///
    /// Short neutral notices dismiss themselves after [`banner_dismiss_ms`] (paused while hovered or focused);
    /// errors and notices carrying a generated passphrase stay until the next change, page switch, or close.
    pub fn show_message(&self, msg: Option<&StatusMessage>) {
        cancel_inner_message_timer(&self.inner);
        // Do not leave a late message sitting on a page that is already hidden/closed.
        if msg.is_some() && !self.inner.shown.get() && self.inner.ready.get() {
            hide_inner_message(&self.inner);
            return;
        }
        let text = msg.map_or("", |m| m.text.as_str());
        let is_error = msg.is_some_and(|m| m.is_error);
        if text.is_empty() {
            hide_inner_message(&self.inner);
            return;
        }
        self.inner.message.set_label(text);
        if is_error {
            self.inner.message.add_css_class("settings-message-error");
        } else {
            self.inner.message.remove_css_class("settings-message-error");
        }
        self.inner.message.set_visible(true);
        self.inner.message_dismiss_ms.set(if is_error { None } else { banner_dismiss_ms(text) });
        arm_inner_message_timer(&self.inner);
    }

    /// Apply what the controls read (after showing or hiding `message`); the first problem is shown.
    pub fn apply(&self, message: Status, readings: Vec<Reading>) {
        let pending = self.inner.expected.borrow_mut().pop_front();
        let applied_set = match pending {
            Some(PendingCommand::Set(changed)) => {
                if let Some(count) = self.inner.in_flight.borrow_mut().get_mut(&changed) {
                    *count = count.saturating_sub(1);
                }
                Some(changed)
            }
            _ => None,
        };
        let action_succeeded = match (&pending, &message) {
            (Some(PendingCommand::RowAction(_)), Status::Set(Some(StatusMessage { is_error: true, .. }))) => None,
            (Some(PendingCommand::RowAction(action_id)), _) => Some(*action_id),
            _ => None,
        };
        if let Status::Set(message) = message {
            self.show_message(message.as_ref());
        }
        if let Some(action_id) = action_succeeded {
            self.clear_action_entry(action_id);
        }
        let mut problems = Vec::new();
        for (id, reading) in readings {
            match reading {
                Ok(value) => self.apply_value(id, value, applied_set, &mut problems),
                Err(problem) if !problem.is_empty() => problems.push(problem),
                Err(_) => {}
            }
        }
        if let Some(first) = problems.first() {
            let err = StatusMessage::error(first.clone());
            self.show_message(Some(&err));
        }
        if self.inner.built.get() {
            self.inner.ready.set(true);
        }
    }

    /// Clear and hide the inline entry of a row action that succeeded when its text still matches the
    /// submitted value, preserving any newer draft the user typed while the action ran (`#362`).
    fn clear_action_entry(&self, action_id: ActionIdOf) {
        let widgets = self.inner.widgets.borrow();
        for widget in widgets.values() {
            if let Widget::Rows { live_rows, .. } = widget {
                for (_, row) in live_rows.borrow().iter() {
                    for action in &row.actions {
                        if action.action_id.get() == action_id
                            && let Some(entry) = &action.entry
                        {
                            let submitted = action.last_submitted.borrow_mut().take();
                            let current = entry.property::<glib::GString>("text").to_string();
                            if submitted.as_deref() == Some(current.as_str()) {
                                let had_focus = entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
                                entry.set_property("text", "");
                                if had_focus {
                                    action.button.grab_focus();
                                }
                                entry.set_visible(false);
                            }
                        }
                    }
                }
            }
        }
    }

    fn changing(&self, id: ControlId) -> bool {
        self.inner.in_flight.borrow().get(&id).is_some_and(|count| *count > 0)
    }

    fn apply_value(&self, id: ControlId, value: Value, applied_set: Option<ControlId>, problems: &mut Vec<String>) {
        if let Value::Group { rebuilt, children, problem } = value {
            if let Some(views) = rebuilt {
                self.rebuild_group(id, &views);
            }
            for (child, value) in children {
                self.apply_value(child, value, applied_set, problems);
            }
            problems.extend(problem);
            return;
        }
        if let Some(row) = self.inner.slider_rows.borrow().get(&id) {
            set_row_visible(row.upcast_ref(), !matches!(value, Value::Hidden));
        }
        let changing = self.changing(id);
        let widgets = self.inner.widgets.borrow();
        let Some(widget) = widgets.get(&id) else { return };
        match (widget, value) {
            (Widget::Toggle { switch, updating }, Value::Toggle(on)) if !changing => {
                updating.set(true);
                switch.set_active(on);
                updating.set(false);
            }
            (Widget::Choice { menu, values, updating }, Value::Choice { options, current }) if !changing => {
                updating.set(true);
                *values.borrow_mut() = options.iter().map(|(v, _)| v.clone()).collect();
                let labels: Vec<&str> = options.iter().map(|(_, l)| l.as_str()).collect();
                menu.set_model(Some(&gtk::StringList::new(&labels)));
                match current {
                    Ok(current) => {
                        let index = values.borrow().iter().position(|v| *v == current);
                        if let Some(index) = index.and_then(|i| u32::try_from(i).ok()) {
                            menu.set_selected(index);
                        }
                    }
                    Err(problem) => problems.push(problem),
                }
                updating.set(false);
            }
            (Widget::Slider { scale, updating }, Value::Slider(number)) if !changing => {
                updating.set(true);
                scale.set_value(number);
                updating.set(false);
            }
            (Widget::Text { entry, last_sent, .. }, Value::Text(Some(text))) => {
                let editing = entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
                let saved_for_this =
                    !changing && applied_set == Some(id) && entry.text().as_str() == last_sent.borrow().as_str();
                if !editing || saved_for_this {
                    if entry.text() != text {
                        entry.set_text(&text);
                    }
                    // Keep `last_sent` synced with every programmatic update so `commit_on_blur` never
                    // sends an unchanged value when focus passes through the field (`#364`).
                    last_sent.replace(text);
                }
            }
            // What is being typed is never replaced by an older text that has been looked up in the meantime.
            (Widget::Search { entry, last_sent }, Value::Text(Some(text)))
                if !changing && !entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) =>
            {
                last_sent.replace(text.clone());
                if entry.text() != text {
                    entry.set_text(&text);
                }
            }
            (Widget::Items { holder, reorderable, all, last_items, live_rows }, Value::Items(items)) => {
                self.fill_items(id, holder, *reorderable, all, last_items, live_rows, &items);
            }
            (Widget::Rows { holder, empty, last_rows, live_rows, empty_label }, Value::Rows(rows)) => {
                self.fill_rows(id, holder, empty, last_rows, live_rows, empty_label, &rows);
            }
            (Widget::Info { value }, Value::Info(text)) => value.set_label(&text),
            (Widget::Arrangement { view }, Value::Arrangement(screens)) => view.refresh(screens),
            (
                Widget::Gallery {
                    hero_picture,
                    hero_live,
                    hero_title,
                    hero_subtitle,
                    hero_live_badge,
                    hero_frame,
                    hero_css,
                    grid,
                    last_items,
                    ..
                },
                Value::Gallery(state),
            ) => self.fill_gallery(
                id,
                &state,
                hero_picture,
                hero_live,
                hero_title,
                hero_subtitle,
                hero_live_badge,
                hero_frame,
                hero_css,
                grid,
                last_items,
            ),
            _ => {}
        }
    }

    fn build_section(&self, section: &SectionView, advanced: bool, has_pinned: &mut bool) -> Option<gtk::Box> {
        let mut scrolling_rows: Vec<gtk::Box> = Vec::new();
        for control in &section.controls {
            match &control.kind {
                Kind::Arrangement => {
                    // Pin interactive Display arrangement canvas cleanly at the top so tweaking
                    // resolution, refresh rate, scale, or orientation below keeps the live layout visible.
                    let canvas = self.widget(control);
                    let description = (!control.description.is_empty()).then_some(control.description.as_str());
                    a11y::name(&canvas, &control.label, description);
                    self.inner.anchors.borrow_mut().push(RowAnchor {
                        section: section.title.clone(),
                        label: control.label.clone(),
                        row: canvas.clone(),
                        focus_target: canvas.clone(),
                        advanced,
                        pinned: true,
                        group_id: None,
                    });
                    self.inner.pinned.append(&canvas);
                    *has_pinned = true;
                }
                Kind::Gallery => {
                    // Pin the Live Wallpaper Hero Preview & Browse toolbar at the top while the
                    // thumbnail gallery scrolls smoothly with the rest of the Wallpaper sections below.
                    let (pinned_hero, grid_widget) = self.gallery_parts(control.id);
                    let description = (!control.description.is_empty()).then_some(control.description.as_str());
                    a11y::name(&grid_widget, &control.label, description);
                    self.inner.pinned.append(&pinned_hero);
                    *has_pinned = true;
                    let row = gtk::Box::new(gtk::Orientation::Vertical, 8);
                    row.add_css_class("settings-row");
                    row.add_css_class("settings-row-wide");
                    row.append(&grid_widget);
                    self.inner.anchors.borrow_mut().push(RowAnchor {
                        section: section.title.clone(),
                        label: control.label.clone(),
                        row: row.clone().upcast(),
                        focus_target: grid_widget,
                        advanced,
                        pinned: false,
                        group_id: None,
                    });
                    scrolling_rows.push(row);
                }
                Kind::Search { pinned: true, .. } => {
                    // Its list scrolls below it.
                    let (pinned_row, focus_target) = self.build_row(control);
                    pinned_row.remove_css_class("settings-row");
                    pinned_row.add_css_class("settings-pinned-row");
                    self.inner.anchors.borrow_mut().push(RowAnchor {
                        section: section.title.clone(),
                        label: control.label.clone(),
                        row: pinned_row.clone().upcast(),
                        focus_target,
                        advanced,
                        pinned: true,
                        group_id: None,
                    });
                    self.inner.pinned.append(&pinned_row);
                    *has_pinned = true;
                }
                _ => {
                    let (row, focus_target) = self.build_row(control);
                    if let Kind::Group { empty } = &control.kind {
                        self.inner
                            .group_meta
                            .borrow_mut()
                            .insert(control.id, GroupMeta { section: section.title.clone(), advanced, pinned: false });
                        if empty.is_empty() {
                            row.set_visible(false);
                        }
                    }
                    self.inner.anchors.borrow_mut().push(RowAnchor {
                        section: section.title.clone(),
                        label: control.label.clone(),
                        row: row.clone().upcast(),
                        focus_target,
                        advanced,
                        pinned: false,
                        group_id: None,
                    });
                    scrolling_rows.push(row);
                }
            }
        }
        if scrolling_rows.is_empty() {
            return None;
        }
        Some(build_section_card(&section.title, scrolling_rows))
    }

    /// Return `(control_label, displayed_text)` for every mapped `GtkDropDown` on this page whose button label is
    /// ellipsized by Pango at the current allocation.
    #[must_use]
    pub fn ellipsized_dropdowns(&self) -> Vec<(String, String)> {
        let mut found = Vec::new();
        collect_ellipsized_dropdowns(self.inner.root.upcast_ref(), &mut found);
        found
    }

    fn build_row(&self, control: &ControlView) -> (gtk::Box, gtk::Widget) {
        // A live list (networks, devices, apps) can be taller than the window: its label goes above it, where it
        // stays in view, and the list takes the full width.
        let row = gtk::Box::new(gtk::Orientation::Horizontal, ROW_SPACING);
        let compact = self.inner.compact.get();
        let stackable = matches!(
            control.kind,
            Kind::Text { .. } | Kind::Search { .. } | Kind::Choice | Kind::Slider { .. } | Kind::Meter { .. }
        );
        let full_width =
            matches!(control.kind, Kind::Rows { .. } | Kind::Group { .. } | Kind::Arrangement | Kind::Gallery);
        if full_width || (stackable && compact) {
            row.set_orientation(gtk::Orientation::Vertical);
            row.set_spacing(if full_width { 10 } else { 6 });
        }
        if stackable {
            self.inner.stackable_rows.borrow_mut().insert(control.id, row.clone());
        }
        row.add_css_class("settings-row");
        if full_width {
            row.add_css_class("settings-row-wide");
        }
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let width_chars = if compact { 1 } else { -1 };
        let title = gtk::Label::builder()
            .label(control.label.as_str())
            .xalign(0.0)
            .wrap(compact)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(width_chars)
            .build();
        self.inner.row_labels.borrow_mut().insert(control.id, title.clone());
        text.append(&title);
        if !control.description.is_empty() {
            let detail = gtk::Label::builder()
                .label(control.description.as_str())
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .width_chars(width_chars)
                .build();
            detail.add_css_class("settings-detail");
            self.inner.detail_labels.borrow_mut().insert(control.id, detail.clone());
            text.append(&detail);
        }
        row.append(&text);
        let widget = self.widget(control);
        let description = (!control.description.is_empty()).then_some(control.description.as_str());
        if let Some(dropdown) = widget.downcast_ref::<gtk::DropDown>() {
            a11y::dropdown_labelled_by(dropdown, &title, description);
        } else {
            a11y::name(&widget, &control.label, description);
        }
        row.append(&widget);
        if matches!(control.kind, Kind::Slider { .. }) {
            self.inner.slider_rows.borrow_mut().insert(control.id, row.clone());
        }
        if matches!(&control.kind, Kind::Group { empty } if empty.is_empty()) {
            row.set_visible(false);
        }
        (row, widget)
    }

    #[allow(clippy::too_many_lines)]
    fn widget(&self, control: &ControlView) -> gtk::Widget {
        let id = control.id;
        let (widget, state): (gtk::Widget, Widget) = match &control.kind {
            Kind::Toggle => {
                let switch = gtk::Switch::builder().valign(gtk::Align::Center).build();
                let updating = Rc::new(Cell::new(false));
                let (page, guard) = (self.clone(), Rc::clone(&updating));
                switch.connect_active_notify(move |switch| {
                    if !guard.get() {
                        page.set(id, Input::Bool(switch.is_active()));
                    }
                });
                (switch.clone().upcast(), Widget::Toggle { switch, updating })
            }
            Kind::Choice => {
                let menu =
                    gtk::DropDown::builder().valign(gtk::Align::Center).hexpand(self.inner.compact.get()).build();
                menu.set_widget_name(&control.label);
                menu.add_css_class("settings-dropdown");
                // A long option (a date format, a time zone) widened the whole sheet, and with it every page: the
                // menu shows the chosen option ending in "…" when it does not fit, and its list shows every option
                // whole.
                menu.set_list_factory(menu.factory().as_ref());
                menu.set_factory(Some(&shortened_option()));
                let values: Rc<RefCell<Vec<String>>> = Rc::default();
                let updating = Rc::new(Cell::new(false));
                let (page, guard, known) = (self.clone(), Rc::clone(&updating), Rc::clone(&values));
                menu.connect_selected_notify(move |menu| {
                    let index = menu.selected();
                    let value = usize::try_from(index).ok().and_then(|i| known.borrow().get(i).cloned());
                    if !guard.get()
                        && let Some(value) = value
                    {
                        page.set(id, Input::Text(value));
                    }
                });
                (menu.clone().upcast(), Widget::Choice { menu, values, updating })
            }
            Kind::Slider { minimum, maximum, step, unit } => {
                let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, *minimum, *maximum, *step);
                let width = if self.inner.compact.get() { COMPACT_SLIDER_WIDTH_PX } else { SLIDER_WIDTH_PX };
                scale.set_size_request(width, -1);
                scale.set_draw_value(true);
                let unit = unit.clone();
                scale.set_format_value_func(move |_, value| format!("{}{unit}", fmt_g(value)));
                let updating = Rc::new(Cell::new(false));
                let (page, guard) = (self.clone(), Rc::clone(&updating));
                scale.connect_value_changed(move |scale| {
                    if !guard.get() {
                        page.set(id, Input::Number(scale.value()));
                    }
                });
                (scale.clone().upcast(), Widget::Slider { scale, updating })
            }
            Kind::Text { placeholder, secret, file_picker, commit_on_blur } => {
                self.text_widget(id, placeholder, *secret, file_picker.as_ref(), *commit_on_blur)
            }
            Kind::Search { placeholder, .. } => self.search_widget(id, placeholder),
            Kind::Items { reorderable, .. } => {
                let holder = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(4)
                    .accessible_role(gtk::AccessibleRole::List)
                    .build();
                attach_temporary_focus_reset(holder.upcast_ref());
                (
                    holder.clone().upcast(),
                    Widget::Items {
                        holder,
                        reorderable: *reorderable,
                        all: Rc::default(),
                        last_items: RefCell::new(None),
                        live_rows: RefCell::new(Vec::new()),
                    },
                )
            }
            Kind::Rows { empty } => {
                let holder = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(4)
                    .accessible_role(gtk::AccessibleRole::List)
                    .build();
                attach_temporary_focus_reset(holder.upcast_ref());
                (
                    holder.clone().upcast(),
                    Widget::Rows {
                        holder,
                        empty: empty.clone(),
                        last_rows: RefCell::new(None),
                        live_rows: RefCell::new(Vec::new()),
                        empty_label: RefCell::new(None),
                    },
                )
            }
            Kind::Meter { level } => {
                let bar = gtk::LevelBar::builder().min_value(0.0).max_value(1.0).valign(gtk::Align::Center).build();
                let width = if self.inner.compact.get() { COMPACT_SLIDER_WIDTH_PX } else { SLIDER_WIDTH_PX };
                bar.set_size_request(width, -1);
                (bar.clone().upcast(), Widget::Meter { bar, level: level.clone(), timer: RefCell::new(None) })
            }
            Kind::Group { empty } => {
                let holder = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(4)
                    .accessible_role(gtk::AccessibleRole::Group)
                    .build();
                attach_temporary_focus_reset(holder.upcast_ref());
                (
                    holder.clone().upcast(),
                    Widget::Group {
                        holder,
                        empty: empty.clone(),
                        live_children: RefCell::new(Vec::new()),
                        empty_label: RefCell::new(None),
                    },
                )
            }
            Kind::Arrangement => {
                let (page_move, page_select) = (self.clone(), self.clone());
                let view = ArrangementView::new(
                    Rc::new(move |name, x, y| page_move.set(id, Input::Move(name, x, y))),
                    Rc::new(move |name| page_select.set(id, Input::Select(name))),
                );
                view.set_compact(self.inner.compact.get());
                (view.area().clone().upcast(), Widget::Arrangement { view })
            }
            Kind::Gallery => {
                let (pinned_hero, grid) = self.gallery_parts(id);
                let holder = gtk::Box::new(gtk::Orientation::Vertical, 12);
                holder.append(&pinned_hero);
                holder.append(&grid);
                return holder.upcast();
            }
            Kind::Action { destructive } => {
                let button = gtk::Button::with_label(&control.label);
                button.set_valign(gtk::Align::Center);
                let click_blocked = if *destructive {
                    button.add_css_class("settings-danger");
                    Some(self.guard_destructive_button(&button))
                } else {
                    None
                };
                let page = self.clone();
                button.connect_clicked(move |_| {
                    if click_blocked.as_ref().is_some_and(|b| b.replace(false)) {
                        return;
                    }
                    (page.inner.send)(Command::Press { page: page.inner.id.clone(), control: id });
                });
                (button.upcast(), Widget::Button)
            }
            Kind::Info => {
                let value = gtk::Label::builder()
                    .xalign(1.0)
                    .valign(gtk::Align::Center)
                    .selectable(true)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .max_width_chars(44)
                    .build();
                value.add_css_class("settings-info-value");
                (value.clone().upcast(), Widget::Info { value })
            }
        };
        self.inner.widgets.borrow_mut().insert(id, state);
        widget
    }

    /// A search field: the page follows while the user types, `Esc` empties it, and a second `Esc` closes Settings.
    fn search_widget(&self, id: ControlId, placeholder: &str) -> (gtk::Widget, Widget) {
        let compact = self.inner.compact.get();
        let entry = gtk::SearchEntry::builder()
            .placeholder_text(placeholder)
            .valign(gtk::Align::Center)
            .width_chars(entry_width_chars(compact, false))
            .hexpand(compact)
            .build();
        let last_sent = Rc::new(RefCell::new(String::new()));
        let look_up = {
            let (page, sent) = (self.clone(), Rc::clone(&last_sent));
            move |entry: &gtk::SearchEntry| {
                let text = entry.text().to_string();
                if *sent.borrow() != text {
                    sent.replace(text.clone());
                    page.set(id, Input::Text(text));
                }
            }
        };
        entry.connect_search_changed(look_up.clone());
        entry.connect_activate(look_up); // Enter does not wait for the pause in typing
        entry.connect_stop_search(|entry| {
            if !entry.text().is_empty() {
                entry.set_text("");
            } else if let Some(window) = entry.root().and_downcast::<gtk::Window>() {
                window.close();
            }
        });
        (entry.clone().upcast(), Widget::Search { entry, last_sent })
    }

    fn text_widget(
        &self,
        id: ControlId,
        placeholder: &str,
        secret: bool,
        file_picker: Option<&(String, Vec<String>)>,
        commit_on_blur: bool,
    ) -> (gtk::Widget, Widget) {
        let compact = self.inner.compact.get();
        let has_picker = file_picker.is_some();
        let entry = gtk::Entry::builder()
            .placeholder_text(placeholder)
            .valign(gtk::Align::Center)
            .width_chars(entry_width_chars(compact, has_picker))
            .hexpand(compact || has_picker)
            .build();
        if secret {
            entry.set_visibility(false);
            entry.set_input_purpose(gtk::InputPurpose::Password);
            entry.set_icon_from_icon_name(gtk::EntryIconPosition::Secondary, Some("view-reveal-symbolic"));
            entry.set_icon_tooltip_text(gtk::EntryIconPosition::Secondary, Some("Show or hide value"));
            entry.connect_icon_press(|entry, pos| {
                if pos == gtk::EntryIconPosition::Secondary {
                    let next = !EntryExt::is_visible(entry);
                    entry.set_visibility(next);
                    entry.set_icon_from_icon_name(
                        gtk::EntryIconPosition::Secondary,
                        Some(if next { "view-conceal-symbolic" } else { "view-reveal-symbolic" }),
                    );
                }
            });
        }
        let last_sent = Rc::new(RefCell::new(String::new()));
        {
            let (page, sent) = (self.clone(), Rc::clone(&last_sent));
            entry.connect_activate(move |entry| {
                let text = entry.text().to_string();
                sent.replace(text.clone());
                page.set(id, Input::Text(text));
            });
        }
        if commit_on_blur {
            let focus = gtk::EventControllerFocus::new();
            let (page, entry_ref, sent) = (self.clone(), entry.clone(), Rc::clone(&last_sent));
            focus.connect_leave(move |_| {
                let text = entry_ref.text().to_string();
                if *sent.borrow() != text {
                    sent.replace(text.clone());
                    page.set(id, Input::Text(text));
                }
            });
            entry.add_controller(focus);
        }
        self.inner.entries.borrow_mut().push((id, entry.clone()));
        if let Some((dialog_title, patterns)) = file_picker {
            let wrap = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(6)
                .valign(gtk::Align::Center)
                .hexpand(compact)
                .build();
            wrap.append(&entry);
            let browse = gtk::Button::with_label("Browse…");
            browse.set_valign(gtk::Align::Center);
            let title = dialog_title.clone();
            let pats = patterns.clone();
            let (page, entry_ref, sent) = (self.clone(), entry.clone(), Rc::clone(&last_sent));
            browse.connect_clicked(move |btn| {
                let dialog = gtk::FileDialog::builder().title(&title).build();
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                if !pats.is_empty() {
                    let filter = gtk::FileFilter::new();
                    filter.set_name(Some(&title));
                    for pat in &pats {
                        filter.add_pattern(pat);
                    }
                    filters.append(&filter);
                }
                let any = gtk::FileFilter::new();
                any.set_name(Some("All files"));
                any.add_pattern("*");
                filters.append(&any);
                dialog.set_filters(Some(&filters));
                let parent = btn.root().and_downcast::<gtk::Window>();
                let (page, entry_ref, sent) = (page.clone(), entry_ref.clone(), Rc::clone(&sent));
                dialog.open(parent.as_ref(), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        let chosen = path.display().to_string();
                        entry_ref.set_text(&chosen);
                        sent.replace(chosen.clone());
                        page.set(id, Input::Text(chosen));
                    }
                });
            });
            wrap.append(&browse);
            (wrap.clone().upcast(), Widget::Text { entry, file_picker_wrap: Some(wrap), last_sent })
        } else {
            (entry.clone().upcast(), Widget::Text { entry, file_picker_wrap: None, last_sent })
        }
    }

    #[allow(clippy::too_many_lines)]
    fn gallery_parts(&self, id: ControlId) -> (gtk::Widget, gtk::Widget) {
        let pinned_holder = gtk::Box::new(gtk::Orientation::Vertical, 10);
        pinned_holder.set_hexpand(true);

        // 1. Live / Static Hero Preview Banner (pinned above scrolling thumbnail gallery, clamped height
        // so the gallery thumbnails remain immediately visible below the browse toolbar without scrolling)
        let hero_clamp = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(false)
            .propagate_natural_width(false)
            .min_content_height(176)
            .max_content_height(176)
            .hexpand(true)
            .vexpand(false)
            .build();
        let hero_frame = gtk::Overlay::new();
        hero_frame.add_css_class("wallpaper-hero");
        hero_frame.set_overflow(gtk::Overflow::Hidden);
        hero_frame.set_size_request(-1, 176);
        hero_frame.set_hexpand(true);
        hero_frame.set_vexpand(false);

        let hero_css = crate::ui::style::add_provider("", gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);

        let hero_picture = gtk::Picture::builder()
            .can_shrink(true)
            .hexpand(true)
            .vexpand(false)
            .height_request(176)
            .content_fit(gtk::ContentFit::Cover)
            .build();
        hero_frame.set_child(Some(&hero_picture));
        hero_clamp.set_child(Some(&hero_frame));

        let hero_live_badge = gtk::Label::builder()
            .label("● LIVE")
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(10)
            .margin_end(10)
            .visible(false)
            .build();
        hero_live_badge.add_css_class("wallpaper-live-badge");
        hero_frame.add_overlay(&hero_live_badge);

        let caption = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .build();
        caption.add_css_class("wallpaper-hero-caption");
        let hero_title = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        hero_title.add_css_class("wallpaper-hero-title");
        let hero_subtitle = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        hero_subtitle.add_css_class("settings-detail");
        caption.append(&hero_title);
        caption.append(&hero_subtitle);
        hero_frame.add_overlay(&caption);
        pinned_holder.append(&hero_clamp);

        // 2. Native File & Live Package Picker Action Row (wraps cleanly on narrow / 420px sheets)
        let actions = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(false)
            .min_children_per_line(1)
            .max_children_per_line(3)
            .column_spacing(8)
            .row_spacing(6)
            .hexpand(true)
            .css_classes(["wallpaper-actions"])
            .build();
        let browse_file = gtk::Button::with_label("Browse Image or Video…");
        browse_file.add_css_class("wallpaper-browse-btn");
        {
            let page = self.clone();
            browse_file.connect_clicked(move |btn| {
                let dialog = gtk::FileDialog::builder().title("Choose Wallpaper or Live Video").build();
                let filter = gtk::FileFilter::new();
                filter.set_name(Some("Images & Live Wallpapers (PNG, JPG, WebP, GIF, MP4, WebM, MKV, MOV)"));
                for pat in ["*.png", "*.jpg", "*.jpeg", "*.webp", "*.gif", "*.mp4", "*.webm", "*.mkv", "*.mov", "*.m4v"]
                {
                    filter.add_pattern(pat);
                }
                let filters = gio::ListStore::new::<gtk::FileFilter>();
                filters.append(&filter);
                dialog.set_filters(Some(&filters));
                let parent = btn.root().and_downcast::<gtk::Window>();
                let page = page.clone();
                dialog.open(parent.as_ref(), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        page.set(id, Input::Text(path.display().to_string()));
                    }
                });
            });
        }
        let browse_folder = gtk::Button::with_label("Browse Live Package Folder…");
        browse_folder.add_css_class("wallpaper-browse-btn");
        {
            let page = self.clone();
            browse_folder.connect_clicked(move |btn| {
                let dialog =
                    gtk::FileDialog::builder().title("Choose Wallpaper Engine / Lively / Hidamari Folder").build();
                let parent = btn.root().and_downcast::<gtk::Window>();
                let page = page.clone();
                dialog.select_folder(parent.as_ref(), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        page.set(id, Input::Text(path.display().to_string()));
                    }
                });
            });
        }
        let reset_theme = gtk::Button::with_label("Match Active Theme");
        reset_theme.add_css_class("wallpaper-browse-btn");
        {
            let page = self.clone();
            reset_theme.connect_clicked(move |_| page.set(id, Input::Text(String::new())));
        }
        actions.insert(&browse_file, -1);
        actions.insert(&browse_folder, -1);
        actions.insert(&reset_theme, -1);
        pinned_holder.append(&actions);

        // 3. Visual Thumbnail Grid (Built-in 4K + User Static & Live Wallpapers)
        let compact = self.inner.compact.get();
        let grid = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(if compact { 1 } else { 2 })
            .max_children_per_line(if compact { 2 } else { 3 })
            .column_spacing(10)
            .row_spacing(10)
            .hexpand(true)
            .build();
        grid.add_css_class("wallpaper-grid");

        self.inner.widgets.borrow_mut().insert(
            id,
            Widget::Gallery {
                hero_picture,
                hero_live: RefCell::new(None),
                hero_title,
                hero_subtitle,
                hero_live_badge,
                hero_frame,
                hero_css,
                grid: grid.clone(),
                last_items: RefCell::new(Vec::new()),
            },
        );
        (pinned_holder.upcast(), grid.upcast())
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn fill_gallery(
        &self,
        id: ControlId,
        state: &GalleryState,
        hero_picture: &gtk::Picture,
        hero_live: &RefCell<Option<(String, gtk::MediaFile)>>,
        hero_title: &gtk::Label,
        hero_subtitle: &gtk::Label,
        hero_live_badge: &gtk::Label,
        _hero_frame: &gtk::Overlay,
        hero_css: &gtk::CssProvider,
        grid: &gtk::FlowBox,
        last_items: &RefCell<Vec<super::controls::GalleryItem>>,
    ) {
        hero_title.set_label(&state.active_title);
        hero_subtitle.set_label(&state.active_subtitle);
        hero_live_badge.set_visible(state.active_is_live && !state.is_colour_mode);

        let fit = match state.fit.as_str() {
            "fit" => gtk::ContentFit::Contain,
            "centre" => gtk::ContentFit::ScaleDown,
            "stretch" => gtk::ContentFit::Fill,
            _ => gtk::ContentFit::Cover,
        };
        hero_picture.set_content_fit(fit);
        hero_css.load_from_string(&format!(".wallpaper-hero {{ background: {}; }}", state.active_colour));

        if state.is_colour_mode {
            if let Some((_, old)) = hero_live.borrow_mut().take() {
                old.set_playing(false);
                old.clear();
            }
            hero_picture.set_paintable(None::<&gtk::gdk::Paintable>);
        } else if state.active_is_live
            && let Some(ref media_path) = state.active_media
        {
            let already = hero_live.borrow().as_ref().is_some_and(|(p, _)| p == media_path);
            if !already {
                if let Some((_, old)) = hero_live.borrow_mut().take() {
                    old.set_playing(false);
                    old.clear();
                }
                let media = gtk::MediaFile::for_filename(media_path);
                media.set_loop(true);
                media.set_muted(true);
                media.set_playing(self.inner.shown.get());
                hero_picture.set_paintable(Some(&media));
                hero_live.replace(Some((media_path.clone(), media)));
            }
        } else {
            if let Some((_, old)) = hero_live.borrow_mut().take() {
                old.set_playing(false);
                old.clear();
            }
            if let Some(ref preview_path) = state.active_preview {
                load_thumbnail_async(hero_picture.clone(), preview_path.clone(), 680, 400);
            } else {
                hero_picture.set_paintable(None::<&gtk::gdk::Paintable>);
            }
        }

        if *last_items.borrow() == state.items {
            return;
        }
        (*last_items.borrow_mut()).clone_from(&state.items);
        while let Some(child) = grid.first_child() {
            grid.remove(&child);
        }
        for item in &state.items {
            let card = gtk::Button::new();
            card.add_css_class("wallpaper-card");
            if item.selected {
                card.add_css_class("wallpaper-card-selected");
            }
            let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
            let thumb_overlay = gtk::Overlay::new();
            thumb_overlay.add_css_class("wallpaper-thumb-wrap");
            thumb_overlay.set_overflow(gtk::Overflow::Hidden);
            thumb_overlay.set_size_request(120, 100);

            let pic = gtk::Picture::builder()
                .can_shrink(true)
                .hexpand(true)
                .vexpand(true)
                .content_fit(gtk::ContentFit::Cover)
                .build();
            thumb_overlay.set_child(Some(&pic));
            if let Some(ref path) = item.preview_path {
                load_thumbnail_async(pic, path.clone(), 320, 200);
            }
            if item.is_live {
                let badge = gtk::Label::builder()
                    .label("LIVE")
                    .halign(gtk::Align::Start)
                    .valign(gtk::Align::Start)
                    .margin_top(6)
                    .margin_start(6)
                    .build();
                badge.add_css_class("wallpaper-live-badge");
                thumb_overlay.add_overlay(&badge);
            }
            if item.selected {
                let check = gtk::Image::from_icon_name("object-select-symbolic");
                check.set_halign(gtk::Align::End);
                check.set_valign(gtk::Align::Start);
                check.set_margin_top(6);
                check.set_margin_end(6);
                check.add_css_class("wallpaper-selected-check");
                thumb_overlay.add_overlay(&check);
            }
            inner.append(&thumb_overlay);

            let meta = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let title_lbl = gtk::Label::builder()
                .label(item.title.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            title_lbl.add_css_class("wallpaper-card-title");
            let sub_lbl = gtk::Label::builder()
                .label(item.subtitle.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            sub_lbl.add_css_class("settings-detail");
            meta.append(&title_lbl);
            meta.append(&sub_lbl);
            inner.append(&meta);

            card.set_child(Some(&inner));
            a11y::name(&card, &format!("{} ({})", item.title, item.subtitle), None);
            let page = self.clone();
            let value = item.value.clone();
            card.connect_clicked(move |_| page.set(id, Input::Text(value.clone())));
            grid.insert(&card, -1);
        }
    }

    /// The user changed control `id` to `input` (the Python `_apply`: set, show its outcome, refresh).
    fn set(&self, id: ControlId, input: Input) {
        *self.inner.in_flight.borrow_mut().entry(id).or_insert(0) += 1;
        self.inner.expected.borrow_mut().push_back(PendingCommand::Set(id));
        (self.inner.send)(Command::Set { page: self.inner.id.clone(), control: id, input, editing: self.editing() });
    }

    fn row_action(&self, action: ActionIdOf, text: String) -> bool {
        // Ignore repeated clicks/presses while the exact same row action is still running so "Back up now",
        // "Repair", or "Remove" cannot queue duplicate executions (`#362`).
        if self.inner.expected.borrow().iter().any(|p| matches!(p, PendingCommand::RowAction(id) if *id == action)) {
            return false;
        }
        self.inner.expected.borrow_mut().push_back(PendingCommand::RowAction(action));
        (self.inner.send)(Command::RowAction { page: self.inner.id.clone(), action, text, editing: self.editing() });
        true
    }

    /// Block auto-repeated Enter/Space presses AND pointer clicks within `gtk-double-click-time` of appearance from
    /// accidentally confirming a newly armed destructive button like `Really uninstall` (`#362`). Every blocked click
    /// starts that time again, so no row of quick clicks gets through, however long it is (`#391`).
    ///
    /// Returns a flag set when a pointer click within `gtk-double-click-time` was intercepted so `connect_clicked`
    /// drops it regardless of GTK4's internal `GtkButton` gesture ordering.
    fn guard_destructive_button(&self, button: &gtk::Button) -> Rc<Cell<bool>> {
        let click_blocked = Rc::new(Cell::new(false));
        self.guard_repeated_keys(button, &click_blocked);
        Self::guard_early_clicks(button, &click_blocked);
        click_blocked
    }

    fn guard_repeated_keys(&self, button: &gtk::Button, click_blocked: &Rc<Cell<bool>>) {
        let controller = gtk::EventControllerKey::new();
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (weak, blocked_key) = (Rc::downgrade(&self.inner), Rc::clone(click_blocked));
        controller.connect_key_pressed(move |_, key, _, _| {
            blocked_key.set(false);
            let activates = matches!(
                key,
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter | gtk::gdk::Key::ISO_Enter | gtk::gdk::Key::space
            );
            if activates && weak.upgrade().is_some_and(|inner| inner.last_key_was_repeat.get()) {
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        button.add_controller(controller);
    }

    fn guard_early_clicks(button: &gtk::Button, click_blocked: &Rc<Cell<bool>>) {
        let click_guard = gtk::GestureClick::new();
        click_guard.set_propagation_phase(gtk::PropagationPhase::Capture);
        let quiet_since = Cell::new(Instant::now());
        let (btn_weak, blocked_ptr) = (button.downgrade(), Rc::clone(click_blocked));
        click_guard.connect_pressed(move |gesture, _, _, _| {
            let double_click_ms = btn_weak
                .upgrade()
                .and_then(|btn| u64::try_from(btn.settings().gtk_double_click_time()).ok())
                .filter(|&ms| ms > 0)
                .unwrap_or(DEFAULT_DOUBLE_CLICK_MS);
            if quiet_since.get().elapsed() < Duration::from_millis(double_click_ms) {
                quiet_since.set(Instant::now());
                blocked_ptr.set(true);
                gesture.set_state(gtk::EventSequenceState::Claimed);
            } else {
                blocked_ptr.set(false);
            }
        });
        button.add_controller(click_guard);
    }

    /// Drop every map entry belonging to a removed dynamic control (and any nested group children).
    fn remove_control(&self, id: ControlId) {
        let removed = self.inner.widgets.borrow_mut().remove(&id);
        self.inner.slider_rows.borrow_mut().remove(&id);
        self.inner.stackable_rows.borrow_mut().remove(&id);
        self.inner.row_labels.borrow_mut().remove(&id);
        self.inner.detail_labels.borrow_mut().remove(&id);
        self.inner.entries.borrow_mut().retain(|(cid, _)| *cid != id);
        self.inner.in_flight.borrow_mut().remove(&id);
        match removed {
            Some(Widget::Meter { timer, .. }) => {
                if let Some(source) = timer.take() {
                    source.remove();
                }
            }
            Some(Widget::Gallery { hero_live, .. }) => {
                if let Some((_, media)) = hero_live.borrow_mut().take() {
                    media.set_playing(false);
                    media.clear();
                }
            }
            Some(Widget::Group { live_children, .. }) => {
                let nested: Vec<ControlId> = live_children.borrow().iter().map(|(cid, _, _)| *cid).collect();
                for child_id in nested {
                    self.remove_control(child_id);
                }
            }
            _ => {}
        }
    }

    /// Refresh a reused dynamic row's visible title, description, accessible name, and action text in place
    /// when a keyed control's label or description changes (e.g., renumbered streams) without recreating its widget.
    fn update_row_text(&self, view: &ControlView, focus_target: &gtk::Widget) {
        let title = self.inner.row_labels.borrow().get(&view.id).cloned();
        if let Some(title) = title.as_ref() {
            if title.label().as_str() != view.label {
                title.set_label(&view.label);
            }
            let existing_detail = self.inner.detail_labels.borrow().get(&view.id).cloned();
            if !view.description.is_empty() {
                if let Some(detail) = existing_detail {
                    if detail.label().as_str() != view.description {
                        detail.set_label(&view.description);
                    }
                    detail.set_visible(true);
                } else if let Some(text_box) = title.parent().and_downcast::<gtk::Box>() {
                    let compact = self.inner.compact.get();
                    let detail = gtk::Label::builder()
                        .label(view.description.as_str())
                        .xalign(0.0)
                        .wrap(true)
                        .wrap_mode(gtk::pango::WrapMode::WordChar)
                        .width_chars(if compact { 1 } else { -1 })
                        .build();
                    detail.add_css_class("settings-detail");
                    text_box.append(&detail);
                    self.inner.detail_labels.borrow_mut().insert(view.id, detail);
                }
            } else if let Some(detail) = existing_detail {
                detail.set_label("");
                detail.set_visible(false);
            }
        }
        let description = (!view.description.is_empty()).then_some(view.description.as_str());
        if let Some(dropdown) = focus_target.downcast_ref::<gtk::DropDown>()
            && let Some(title) = title.as_ref()
        {
            a11y::dropdown_labelled_by(dropdown, title, description);
        } else {
            a11y::name(focus_target, &view.label, description);
        }
        if matches!(view.kind, Kind::Action { .. })
            && let Some(button) = focus_target.downcast_ref::<gtk::Button>()
            && button.label().as_deref() != Some(view.label.as_str())
        {
            button.set_label(&view.label);
        }
    }

    fn rebuild_group(&self, id: ControlId, views: &[ControlView]) {
        let (holder, empty, old_children, empty_label) = match self.inner.widgets.borrow().get(&id) {
            Some(Widget::Group { holder, empty, live_children, empty_label }) => (
                holder.clone(),
                empty.clone(),
                std::mem::take(&mut *live_children.borrow_mut()),
                empty_label.borrow().clone(),
            ),
            _ => return,
        };
        let mut old_by_id: HashMap<ControlId, (gtk::Box, gtk::Widget)> =
            old_children.into_iter().map(|(cid, row, focus)| (cid, (row, focus))).collect();
        let mut new_live: Vec<(ControlId, gtk::Box, gtk::Widget)> = Vec::with_capacity(views.len());
        self.inner.anchors.borrow_mut().retain(|a| a.group_id != Some(id));
        let meta = self.inner.group_meta.borrow().get(&id).map(|m| (m.section.clone(), m.advanced, m.pinned));
        for view in views {
            let (child_row, focus_target) = if let Some((row, focus)) = old_by_id.remove(&view.id) {
                self.update_row_text(view, &focus);
                (row, focus)
            } else {
                self.build_row(view)
            };
            if let Some((section, advanced, pinned)) = &meta
                && !view.label.trim().is_empty()
            {
                self.inner.anchors.borrow_mut().push(RowAnchor {
                    section: section.clone(),
                    label: view.label.clone(),
                    row: child_row.clone().upcast(),
                    focus_target: focus_target.clone(),
                    advanced: *advanced,
                    pinned: *pinned,
                    group_id: Some(id),
                });
            }
            new_live.push((view.id, child_row, focus_target));
        }

        let (desired, next_empty_label): (Vec<gtk::Widget>, Option<gtk::Label>) = if !new_live.is_empty() {
            if let Some(row) = holder.parent() {
                set_row_visible(&row, true);
            }
            (new_live.iter().map(|(_, r, _)| r.clone().upcast()).collect(), None)
        } else if !empty.is_empty() {
            if let Some(row) = holder.parent() {
                set_row_visible(&row, true);
            }
            let lbl = empty_label.unwrap_or_else(|| {
                let lbl = gtk::Label::builder().label(empty.as_str()).xalign(0.0).wrap(true).build();
                lbl.add_css_class("settings-detail");
                lbl
            });
            lbl.set_label(&empty);
            (vec![lbl.clone().upcast()], Some(lbl))
        } else {
            (Vec::new(), None)
        };

        let target_rows: Vec<gtk::Box> = new_live.iter().map(|(_, r, _)| r.clone()).collect();
        let holder_for_focus = holder.clone();
        let hides_row = new_live.is_empty() && empty.is_empty();
        reconcile_children_after(&holder, None, &desired, |old_idx, _| {
            if let Some(row) = target_rows.get(old_idx).or_else(|| target_rows.last()) {
                let _ = row.child_focus(gtk::DirectionType::TabForward);
                return None;
            }
            if !hides_row {
                holder_for_focus.set_focusable(true);
                return Some(holder_for_focus.upcast());
            }
            if let Some(card) = holder_for_focus.parent().and_then(|r| r.parent())
                && card.is_visible()
            {
                card.set_focusable(true);
                return Some(card);
            }
            None
        });
        if !new_live.is_empty() {
            if holder.is_focus() {
                let _ = new_live[0].1.child_focus(gtk::DirectionType::TabForward);
            }
            holder.set_focusable(false);
        }

        if new_live.is_empty()
            && empty.is_empty()
            && let Some(row) = holder.parent()
        {
            set_row_visible(&row, false);
        }

        if let Some(Widget::Group { live_children, empty_label, .. }) = self.inner.widgets.borrow().get(&id) {
            *live_children.borrow_mut() = new_live;
            *empty_label.borrow_mut() = next_empty_label;
        }
        for removed_id in old_by_id.into_keys() {
            self.remove_control(removed_id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_items(
        &self,
        id: ControlId,
        holder: &gtk::Box,
        reorderable: bool,
        all: &Rc<RefCell<Vec<String>>>,
        last_items: &RefCell<Option<Vec<(String, String)>>>,
        live_rows: &RefCell<Vec<(Keyed, ItemRowWidgets)>>,
        items: &[(String, String)],
    ) {
        if last_items.borrow().as_deref() == Some(items) {
            return;
        }
        *last_items.borrow_mut() = Some(items.to_vec());
        *all.borrow_mut() = items.iter().map(|(item, _)| item.clone()).collect();

        let old_rows = std::mem::take(&mut *live_rows.borrow_mut());
        let old_buttons: Vec<Vec<gtk::Button>> = old_rows.iter().map(|(_, r)| r.buttons.clone()).collect();
        let mut old_by_key: HashMap<Keyed, ItemRowWidgets> = old_rows.into_iter().collect();

        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut new_live: Vec<(Keyed, ItemRowWidgets)> = Vec::with_capacity(items.len());
        for (index, (item, described)) in items.iter().enumerate() {
            let occ = *counts.entry(item.clone()).and_modify(|n| *n += 1).or_insert(0);
            let key = (item.clone(), occ);
            let entry = if let Some(existing) = old_by_key.remove(&key) {
                existing.index.set(index);
                if existing.label.label().as_str() != described.as_str() {
                    existing.label.set_label(described);
                    if let Some(remove_btn) = existing.buttons.last() {
                        a11y::name(remove_btn, &format!("Remove {described}"), None);
                    }
                }
                existing
            } else {
                self.build_item_row(id, reorderable, all, index, item, described)
            };
            new_live.push((key, entry));
        }

        let desired: Vec<gtk::Widget> = new_live.iter().map(|(_, r)| r.row.clone().upcast()).collect();
        reconcile_children_after(holder, None, &desired, |old_idx, focused| {
            let btn_idx = old_buttons
                .get(old_idx)
                .and_then(|btns| {
                    btns.iter().position(|b| focused == b.upcast_ref::<gtk::Widget>() || focused.is_ancestor(b))
                })
                .unwrap_or(0);
            if let Some((_, replacement)) = new_live.get(old_idx).or_else(|| new_live.last()) {
                return replacement
                    .buttons
                    .get(btn_idx)
                    .or_else(|| replacement.buttons.last())
                    .map(|b| b.clone().upcast());
            }
            holder.set_focusable(true);
            Some(holder.clone().upcast())
        });
        if !new_live.is_empty() {
            if holder.is_focus()
                && let Some(btn) = new_live[0].1.buttons.first()
            {
                btn.grab_focus();
            }
            holder.set_focusable(false);
        }
        *live_rows.borrow_mut() = new_live;
    }

    fn build_item_row(
        &self,
        id: ControlId,
        reorderable: bool,
        all: &Rc<RefCell<Vec<String>>>,
        index: usize,
        item: &str,
        described: &str,
    ) -> ItemRowWidgets {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let label = gtk::Label::builder()
            .label(described)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .width_chars(1)
            .build();
        row.append(&label);

        let index_cell = Rc::new(Cell::new(index));
        let mut buttons = Vec::new();
        if reorderable {
            for (icon, name, step) in [
                ("go-up-symbolic", format!("Move {item} up"), -1isize),
                ("go-down-symbolic", format!("Move {item} down"), 1isize),
            ] {
                let button = gtk::Button::from_icon_name(icon);
                a11y::name(&button, &name, None);
                let (page, all_ref, idx_ref) = (self.clone(), Rc::clone(all), Rc::clone(&index_cell));
                button.connect_clicked(move |_| {
                    let next = moved(&all_ref.borrow(), idx_ref.get(), step);
                    page.set(id, Input::List(next));
                });
                row.append(&button);
                buttons.push(button);
            }
        }
        let remove = gtk::Button::from_icon_name("list-remove-symbolic");
        a11y::name(&remove, &format!("Remove {described}"), None);
        let click_blocked = self.guard_destructive_button(&remove);
        let (page, all_ref, idx_ref) = (self.clone(), Rc::clone(all), Rc::clone(&index_cell));
        remove.connect_clicked(move |_| {
            if click_blocked.replace(false) {
                return;
            }
            let mut next = all_ref.borrow().clone();
            let pos = idx_ref.get();
            if pos < next.len() {
                next.remove(pos);
                page.set(id, Input::List(next));
            }
        });
        row.append(&remove);
        buttons.push(remove);

        ItemRowWidgets { row, label, index: index_cell, buttons }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rows(
        &self,
        id: ControlId,
        holder: &gtk::Box,
        empty: &str,
        last_rows: &RefCell<Option<Vec<RowView>>>,
        live_rows: &RefCell<Vec<(Keyed, DynamicRowWidgets)>>,
        empty_label: &RefCell<Option<gtk::Label>>,
        rows: &[RowView],
    ) {
        if last_rows.borrow().as_deref() == Some(rows) {
            return;
        }
        *last_rows.borrow_mut() = Some(rows.to_vec());

        let old_rows = std::mem::take(&mut *live_rows.borrow_mut());
        let old_action_widgets: Vec<Vec<gtk::Widget>> =
            old_rows.iter().map(|(_, r)| r.actions.iter().map(|a| a.widget.clone()).collect()).collect();
        let mut old_by_key: HashMap<Keyed, DynamicRowWidgets> = old_rows.into_iter().collect();

        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut new_live: Vec<(Keyed, DynamicRowWidgets)> = Vec::with_capacity(rows.len());
        for row in rows {
            let occ = *counts.entry(row.title.clone()).and_modify(|n| *n += 1).or_insert(0);
            let key = (row.title.clone(), occ);
            let entry = if let Some(mut existing) = old_by_key.remove(&key) {
                self.update_dynamic_row(&mut existing, row);
                existing
            } else {
                self.build_dynamic_row(row)
            };
            new_live.push((key, entry));
        }

        let (desired, next_empty_label): (Vec<gtk::Widget>, Option<gtk::Label>) = if new_live.is_empty() {
            let lbl = empty_label
                .borrow()
                .clone()
                .unwrap_or_else(|| gtk::Label::builder().label(empty).xalign(0.0).wrap(true).build());
            lbl.set_label(empty);
            (vec![lbl.clone().upcast()], Some(lbl))
        } else {
            (new_live.iter().map(|(_, r)| r.line.clone().upcast()).collect(), None)
        };

        reconcile_children_after(holder, None, &desired, |old_idx, focused| {
            let act_idx = old_action_widgets
                .get(old_idx)
                .and_then(|acts| acts.iter().position(|w| focused == w || focused.is_ancestor(w)))
                .unwrap_or(0);
            if let Some((_, replacement)) = new_live.get(old_idx).or_else(|| new_live.last()) {
                return replacement
                    .actions
                    .get(act_idx)
                    .or_else(|| replacement.actions.last())
                    .map(|a| a.button.clone().upcast());
            }
            holder.set_focusable(true);
            Some(holder.clone().upcast())
        });
        if !new_live.is_empty() {
            if holder.is_focus()
                && let Some(action) = new_live[0].1.actions.first()
            {
                action.button.grab_focus();
            }
            holder.set_focusable(false);
        }

        *empty_label.borrow_mut() = next_empty_label;
        *live_rows.borrow_mut() = new_live;

        if rows.iter().any(|row| row.actions.iter().any(|action| action.label == REALLY_UNINSTALL)) {
            // The question stays as long as the button that answers it.
            self.inner.confirm_owner.set(Some(id));
            cancel_inner_message_timer(&self.inner);
            self.schedule_confirm_disarm();
        } else if self.inner.confirm_owner.get() == Some(id) {
            self.reset_confirm_state();
        }
    }

    fn build_dynamic_row(&self, row: &RowView) -> DynamicRowWidgets {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon_widget = if row.icon.is_empty() {
            None
        } else {
            let img = gtk::Image::from_icon_name(&row.icon);
            line.append(&img);
            Some(img)
        };
        let app_icon_widget = if row.app_icon.is_empty() {
            None
        } else {
            let img = app_icon_image(&row.app_icon);
            line.append(&img);
            Some(img)
        };
        let text_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        // Names come from the outside world (network names, device and app names) and can be any length: a long
        // one ends in "…" instead of stretching the sheet or pushing the buttons out of it.
        text_box.append(
            &gtk::Label::builder()
                .label(row.title.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build(),
        );
        let detail_label = if row.detail.is_empty() {
            None
        } else {
            let detail = gtk::Label::builder()
                .label(row.detail.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            detail.add_css_class("settings-detail");
            text_box.append(&detail);
            Some(detail)
        };
        line.append(&text_box);
        let mut actions = Vec::with_capacity(row.actions.len());
        for action in &row.actions {
            let built = self.row_button(row, action);
            line.append(&built.widget);
            actions.push(built);
        }
        let name = if row.detail.is_empty() { row.title.clone() } else { format!("{}, {}", row.title, row.detail) };
        a11y::name(&line, &name, None);
        DynamicRowWidgets {
            title: row.title.clone(),
            detail: row.detail.clone(),
            icon: row.icon.clone(),
            app_icon: row.app_icon.clone(),
            line,
            icon_widget,
            app_icon_widget,
            text_box,
            detail_label,
            actions,
        }
    }

    fn update_dynamic_row(&self, existing: &mut DynamicRowWidgets, row: &RowView) {
        if existing.icon != row.icon {
            if row.icon.is_empty() {
                if let Some(img) = existing.icon_widget.take() {
                    existing.line.remove(&img);
                }
            } else if let Some(img) = &existing.icon_widget {
                img.set_icon_name(Some(&row.icon));
            } else {
                let img = gtk::Image::from_icon_name(&row.icon);
                existing.line.prepend(&img);
                existing.icon_widget = Some(img);
            }
            existing.icon.clone_from(&row.icon);
        }
        if existing.app_icon != row.app_icon {
            if row.app_icon.is_empty() {
                if let Some(img) = existing.app_icon_widget.take() {
                    existing.line.remove(&img);
                }
            } else if let Some(img) = &existing.app_icon_widget {
                match gio::Icon::for_string(&row.app_icon) {
                    Ok(icon) => img.set_from_gicon(&icon),
                    Err(_) => img.clear(),
                }
            } else {
                let img = app_icon_image(&row.app_icon);
                existing.line.insert_child_after(&img, existing.icon_widget.as_ref());
                existing.app_icon_widget = Some(img);
            }
            existing.app_icon.clone_from(&row.app_icon);
        }
        if existing.detail != row.detail {
            if row.detail.is_empty() {
                if let Some(lbl) = existing.detail_label.take() {
                    existing.text_box.remove(&lbl);
                }
            } else if let Some(lbl) = &existing.detail_label {
                lbl.set_label(&row.detail);
            } else {
                let detail = gtk::Label::builder()
                    .label(row.detail.as_str())
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(1)
                    .build();
                detail.add_css_class("settings-detail");
                existing.text_box.append(&detail);
                existing.detail_label = Some(detail);
            }
            existing.detail.clone_from(&row.detail);
            let name = if row.detail.is_empty() {
                existing.title.clone()
            } else {
                format!("{}, {}", existing.title, row.detail)
            };
            a11y::name(&existing.line, &name, None);
        }

        let mut old_actions = std::mem::take(&mut existing.actions);
        let mut new_actions: Vec<RowActionWidgets> = Vec::with_capacity(row.actions.len());
        for action in &row.actions {
            let pos = old_actions.iter().position(|a| a.view == *action).or_else(|| {
                // For non-destructive actions whose ID rotated (duplicate-title rows), keep the widget and any
                // open inline password entry alive while updating the dispatched ActionId in place. Destructive
                // buttons whose ID changed are rebuilt so they get a fresh double-click guard.
                (!action.destructive).then(|| {
                    old_actions.iter().position(|a| {
                        a.view.label == action.label
                            && a.view.text_hint == action.text_hint
                            && a.view.secret == action.secret
                            && a.view.destructive == action.destructive
                    })
                })?
            });
            let built = if let Some(idx) = pos {
                let mut kept = old_actions.remove(idx);
                kept.action_id.set(action.id);
                kept.view = action.clone();
                kept
            } else {
                self.row_button(row, action)
            };
            new_actions.push(built);
        }
        let desired: Vec<gtk::Widget> = new_actions.iter().map(|a| a.widget.clone()).collect();
        reconcile_children_after(&existing.line, Some(existing.text_box.upcast_ref()), &desired, |old_act_idx, _| {
            new_actions.get(old_act_idx).or_else(|| new_actions.last()).map(|a| a.button.clone().upcast())
        });
        existing.actions = new_actions;
    }

    /// Keep the question of a `"Really uninstall"` button open while the mouse or the keyboard is on it (`#391`).
    fn watch_confirm_button(&self, button: &gtk::Button) {
        self.inner.confirm_hovered.set(false);
        self.inner.confirm_focused.set(false);
        let motion = gtk::EventControllerMotion::new();
        let on_hover_enter = Rc::downgrade(&self.inner);
        motion.connect_enter(move |_, _, _| {
            if let Some(inner) = on_hover_enter.upgrade() {
                inner.confirm_hovered.set(true);
                Self { inner }.cancel_confirm_timer();
            }
        });
        let on_hover_leave = Rc::downgrade(&self.inner);
        motion.connect_leave(move |_| {
            if let Some(inner) = on_hover_leave.upgrade() {
                inner.confirm_hovered.set(false);
                Self { inner }.schedule_confirm_disarm();
            }
        });
        button.add_controller(motion);

        // Only the keyboard keeps the question open, not the focus that a mouse click leaves behind. GTK takes the
        // frame around the focus away after three seconds, but whoever came by keyboard is still on the button.
        let on_state = Rc::downgrade(&self.inner);
        button.connect_state_flags_changed(move |btn, _| {
            let Some(inner) = on_state.upgrade() else { return };
            let flags = btn.state_flags();
            let by_keyboard = flags.contains(gtk::StateFlags::FOCUSED)
                && (flags.contains(gtk::StateFlags::FOCUS_VISIBLE) || inner.confirm_focused.get());
            if by_keyboard == inner.confirm_focused.get() {
                return;
            }
            inner.confirm_focused.set(by_keyboard);
            if by_keyboard {
                Self { inner }.cancel_confirm_timer();
            } else {
                Self { inner }.schedule_confirm_disarm();
            }
        });
    }

    fn row_button(&self, row: &RowView, action: &RowActionView) -> RowActionWidgets {
        let button = match action.label.as_str() {
            UNINSTALL => confirm_width_button(UNINSTALL, REALLY_UNINSTALL),
            REALLY_UNINSTALL => confirm_width_button(REALLY_UNINSTALL, UNINSTALL),
            label => gtk::Button::with_label(label),
        };
        a11y::name(&button, &format!("{} {}", action.label, row.title), None);
        let click_blocked = Rc::new(Cell::new(false));
        if action.destructive {
            button.add_css_class("settings-danger");
            self.guard_repeated_keys(&button, &click_blocked);
            // "Uninstall" only asks, so a click on it counts from the moment it is there.
            if action.label != UNINSTALL {
                Self::guard_early_clicks(&button, &click_blocked);
            }
            if action.label == REALLY_UNINSTALL {
                self.watch_confirm_button(&button);
            }
        }
        let action_id = Rc::new(Cell::new(action.id));
        let last_submitted: Rc<RefCell<Option<String>>> = Rc::default();
        let Some(hint) = &action.text_hint else {
            let (page, id_cell) = (self.clone(), Rc::clone(&action_id));
            button.connect_clicked(move |_| {
                if click_blocked.replace(false) {
                    return;
                }
                let _ = page.row_action(id_cell.get(), String::new());
            });
            return RowActionWidgets {
                view: action.clone(),
                action_id,
                widget: button.clone().upcast(),
                button,
                entry: None,
                last_submitted,
            };
        };
        let holder = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let entry: gtk::Widget = if action.secret {
            gtk::PasswordEntry::builder().show_peek_icon(true).build().upcast()
        } else {
            gtk::Entry::new().upcast()
        };
        entry.set_visible(false);
        entry.set_property("placeholder-text", hint.as_str());
        a11y::name(&entry, &format!("{hint} for {}", row.title), None);
        let text_of = |entry: &gtk::Widget| entry.property::<glib::GString>("text").to_string();
        let (page, field, id_cell, sent_btn) =
            (self.clone(), entry.clone(), Rc::clone(&action_id), Rc::clone(&last_submitted));
        button.connect_clicked(move |_| {
            if click_blocked.replace(false) {
                return;
            }
            if !field.is_visible() {
                field.set_visible(true);
                field.grab_focus();
                return;
            }
            let submitted = text_of(&field);
            if page.row_action(id_cell.get(), submitted.clone()) {
                sent_btn.replace(Some(submitted));
            }
        });
        let (page, id_cell, sent_act) = (self.clone(), Rc::clone(&action_id), Rc::clone(&last_submitted));
        let activated = move |field: &gtk::Widget| {
            let submitted = text_of(field);
            if page.row_action(id_cell.get(), submitted.clone()) {
                sent_act.replace(Some(submitted));
            }
        };
        if let Some(password) = entry.downcast_ref::<gtk::PasswordEntry>() {
            password.connect_activate(move |field| activated(field.upcast_ref()));
        } else if let Some(plain) = entry.downcast_ref::<gtk::Entry>() {
            plain.connect_activate(move |field| activated(field.upcast_ref()));
        }
        holder.append(&entry);
        holder.append(&button);
        RowActionWidgets {
            view: action.clone(),
            action_id,
            widget: holder.upcast(),
            button,
            entry: Some(entry),
            last_submitted,
        }
    }
}

/// Make `desired` the children of `holder` (after `anchor`, or from the start when `anchor` is `None`) without
/// removing kept widgets from their parent: kept children are only reordered, new children are inserted, keyboard
/// focus on any leaving child is handed off first, and leaving children are removed last so GTK never jumps focus
/// or scrolls the page (`#362`).
fn reconcile_children_after(
    holder: &gtk::Box,
    anchor: Option<&gtk::Widget>,
    desired: &[gtk::Widget],
    focus_on_leave: impl FnOnce(usize, &gtk::Widget) -> Option<gtk::Widget>,
) {
    let mut old_children = Vec::new();
    let mut cur = anchor.map_or_else(|| holder.first_child(), WidgetExt::next_sibling);
    while let Some(child) = cur {
        let next = child.next_sibling();
        old_children.push(child);
        cur = next;
    }

    let focused = holder.root().and_downcast::<gtk::Window>().and_then(|w| GtkWindowExt::focus(&w));
    let leaving_focus = focused.and_then(|focus| {
        let idx = old_children.iter().position(|child| focus == *child || focus.is_ancestor(child))?;
        let kept = desired.contains(&old_children[idx]);
        (!kept).then_some((idx, focus))
    });

    let mut prev: Option<gtk::Widget> = anchor.cloned();
    for widget in desired {
        if widget.parent().as_ref() != Some(holder.upcast_ref::<gtk::Widget>()) {
            holder.insert_child_after(widget, prev.as_ref());
        } else if widget.prev_sibling() != prev {
            holder.reorder_child_after(widget, prev.as_ref());
        }
        prev = Some(widget.clone());
    }

    if let Some((old_idx, focused_widget)) = leaving_focus
        && let Some(target) = focus_on_leave(old_idx, &focused_widget)
    {
        target.grab_focus();
    }

    for child in old_children {
        if !desired.contains(&child) {
            holder.remove(&child);
        }
    }
}

/// Clear temporary `focusable` on an empty-list placeholder or box once focus leaves it so it never lingers as an
/// extra Tab stop (`#362`).
fn attach_temporary_focus_reset(widget: &gtk::Widget) {
    widget.set_focus_on_click(false);
    let focus = gtk::EventControllerFocus::new();
    let weak = widget.downgrade();
    focus.connect_leave(move |_| {
        if let Some(widget) = weak.upgrade() {
            widget.set_focusable(false);
        }
    });
    widget.add_controller(focus);
}

fn app_icon_image(icon_str: &str) -> gtk::Image {
    let image = match gio::Icon::for_string(icon_str) {
        Ok(icon) => gtk::Image::from_gicon(&icon),
        Err(_) => gtk::Image::new(),
    };
    image.set_pixel_size(APP_ICON_PX);
    image
}

type ActionIdOf = super::view::ActionId;

const fn entry_width_chars(compact: bool, has_file_picker: bool) -> i32 {
    match (compact, has_file_picker) {
        (true, true) => 8,
        (true, false) => 12,
        (false, _) => TEXT_WIDTH_CHARS,
    }
}

fn build_section_card(section_title: &str, scrolling_rows: Vec<gtk::Box>) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let title = gtk::Label::builder().label(section_title.to_uppercase().as_str()).xalign(0.0).build();
    title.add_css_class("accent-text");
    title.add_css_class("settings-section");
    holder.append(&title);

    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("settings-section-card");
    card.set_overflow(gtk::Overflow::Hidden);
    attach_temporary_focus_reset(card.upcast_ref());
    for (idx, row) in scrolling_rows.into_iter().enumerate() {
        if idx > 0 {
            let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
            sep.add_css_class("settings-row-sep");
            card.append(&sep);
        }
        card.append(&row);
    }
    sync_card_separators(&card);
    holder.append(&card);
    holder
}

fn set_row_visible(row: &gtk::Widget, visible: bool) {
    row.set_visible(visible);
    if let Some(card) = row.parent().and_downcast::<gtk::Box>() {
        sync_card_separators(&card);
    }
}

/// One line between each two rows that are shown, and none before the first or after the last.
///
/// It asks each row itself (`get_visible`), not whether it is on the screen (`is_visible`): the first values come while
/// Settings is still closed.
fn sync_card_separators(card: &gtk::Box) {
    let mut seen_visible_row = false;
    let mut pending_sep: Option<gtk::Widget> = None;
    let mut child = card.first_child();
    while let Some(widget) = child {
        let next = widget.next_sibling();
        if widget.has_css_class("settings-row-sep") {
            widget.set_visible(false);
            pending_sep = Some(widget);
        } else if widget.get_visible() {
            if seen_visible_row && let Some(sep) = pending_sep.take() {
                sep.set_visible(true);
            }
            seen_visible_row = true;
            pending_sep = None;
        }
        child = next;
    }
}

fn find_first_label(widget: &gtk::Widget) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        return Some(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        if let Some(found) = find_first_label(&next) {
            return Some(found);
        }
        child = next.next_sibling();
    }
    None
}

fn dropdown_button_label(dropdown: &gtk::DropDown) -> Option<gtk::Label> {
    let mut child = dropdown.first_child();
    while let Some(widget) = child {
        if let Some(button) = widget.downcast_ref::<gtk::ToggleButton>() {
            return find_first_label(button.upcast_ref());
        }
        child = widget.next_sibling();
    }
    None
}

fn collect_ellipsized_dropdowns(widget: &gtk::Widget, out: &mut Vec<(String, String)>) {
    if !widget.is_mapped() {
        return;
    }
    if let Some(dropdown) = widget.downcast_ref::<gtk::DropDown>() {
        if let Some(label) = dropdown_button_label(dropdown)
            && label.layout().is_ellipsized()
        {
            out.push((dropdown.widget_name().to_string(), label.text().to_string()));
        }
        return;
    }
    let mut child = widget.first_child();
    while let Some(next) = child {
        collect_ellipsized_dropdowns(&next, out);
        child = next.next_sibling();
    }
}

/// A menu's chosen option as a label that ends in "…" when it does not fit.
fn shortened_option() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let label =
                gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).width_chars(1).build();
            item.set_child(Some(&label));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (label, option) =
            (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>());
        if let (Some(label), Some(option)) = (label, option) {
            label.set_label(&option.string());
        }
    });
    factory
}

/// Decode and downscale a wallpaper preview thumbnail off the UI thread so large 4K PNGs never stall Settings.
fn load_thumbnail_async(picture: gtk::Picture, path: String, max_w: i32, max_h: i32) {
    let task = gio::spawn_blocking(move || {
        let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(&path, max_w, max_h, true).ok()?;
        let fmt = if pb.has_alpha() { gtk::gdk::MemoryFormat::R8g8b8a8 } else { gtk::gdk::MemoryFormat::R8g8b8 };
        let stride = usize::try_from(pb.rowstride()).ok()?;
        let bytes = pb.read_pixel_bytes();
        Some(gtk::gdk::MemoryTexture::new(pb.width(), pb.height(), fmt, &bytes, stride))
    });
    glib::spawn_future_local(async move {
        if let Ok(Some(texture)) = task.await {
            picture.set_paintable(Some(&texture));
        }
    });
}

fn cancel_inner_message_timer(inner: &Inner) {
    if let Some(source) = inner.message_timer.borrow_mut().take() {
        source.remove();
    }
}

fn hide_inner_message(inner: &Inner) {
    cancel_inner_message_timer(inner);
    inner.message_dismiss_ms.set(None);
    inner.message_hovered.set(false);
    inner.message_focused.set(false);
    inner.message.set_label("");
    inner.message.remove_css_class("settings-message-error");
    inner.message.set_visible(false);
}

fn arm_inner_message_timer(inner: &Rc<Inner>) {
    cancel_inner_message_timer(inner);
    if inner.message_hovered.get() || inner.message_focused.get() || inner.confirm_owner.get().is_some() {
        return;
    }
    let Some(ms) = inner.message_dismiss_ms.get() else { return };
    let weak = Rc::downgrade(inner);
    let timer = glib::timeout_add_local_once(Duration::from_millis(ms), move || {
        if let Some(inner) = weak.upgrade() {
            inner.message_timer.replace(None);
            hide_inner_message(&inner);
        }
    });
    inner.message_timer.replace(Some(timer));
}

/// Reading-length-scaled auto-dismiss duration for non-error status banners (`None` when the banner carries a
/// generated passphrase or other persistent secret that must remain visible until closed or navigated away, `#363`).
#[must_use]
fn banner_dismiss_ms(text: &str) -> Option<u64> {
    if text.is_empty() || is_persistent_notice(text) {
        return None;
    }
    let extra = text.chars().count().saturating_sub(MESSAGE_DISMISS_BASE_CHARS) as u64;
    Some(MESSAGE_DISMISS_BASE_MS.saturating_add(extra.saturating_mul(MESSAGE_DISMISS_EXTRA_MS_PER_CHAR)))
}

fn is_persistent_notice(text: &str) -> bool {
    text.to_ascii_lowercase().contains("passphrase:")
}

/// Build a button sized to the wider of `active_label` and `alternate_label` in the live font & theme,
/// using a homogeneous `GtkStack` so switching labels never shifts neighboring buttons (`#391`).
fn confirm_width_button(active_label: &str, alternate_label: &str) -> gtk::Button {
    let stack = gtk::Stack::builder()
        .hhomogeneous(true)
        .vhomogeneous(true)
        .transition_type(gtk::StackTransitionType::None)
        .build();
    let active = gtk::Label::new(Some(active_label));
    let alternate =
        gtk::Label::builder().label(alternate_label).accessible_role(gtk::AccessibleRole::Presentation).build();
    stack.add_named(&active, Some("active"));
    stack.add_named(&alternate, Some("alternate"));
    stack.set_visible_child_name("active");
    let button = gtk::Button::builder().child(&stack).build();
    button.add_css_class("text-button");
    button
}

/// `items` with the item at `index` swapped with its neighbour `step` away (unchanged at either end).
#[must_use]
pub fn moved(items: &[String], index: usize, step: isize) -> Vec<String> {
    let Some(target) = index.checked_add_signed(step).filter(|t| *t < items.len()) else { return items.to_vec() };
    let mut moved = items.to_vec();
    moved.swap(index, target);
    moved
}

#[cfg(test)]
mod tests {
    use super::{MESSAGE_DISMISS_BASE_MS, banner_dismiss_ms, moved};

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn an_item_moves_one_place_and_stays_at_the_ends() {
        let items = list(&["a", "b", "c"]);
        assert_eq!(moved(&items, 1, -1), list(&["b", "a", "c"]));
        assert_eq!(moved(&items, 1, 1), list(&["a", "c", "b"]));
        assert_eq!(moved(&items, 0, -1), items);
        assert_eq!(moved(&items, 2, 1), items);
    }

    #[test]
    fn banner_dismiss_scales_with_length_and_keeps_passphrases() {
        assert_eq!(banner_dismiss_ms(""), None);
        assert_eq!(banner_dismiss_ms("Saved"), Some(MESSAGE_DISMISS_BASE_MS));
        let long = "Not active on ext4 — Btrfs installs enable automatic bootable snapshots before updates";
        assert!(banner_dismiss_ms(long).unwrap() > MESSAGE_DISMISS_BASE_MS + 2_000);
        assert_eq!(
            banner_dismiss_ms("Sharing Internet over Wi-Fi (NeoDesk) · passphrase: apple-mango-cedar"),
            None,
            "generated Wi-Fi sharing passphrase must stay visible until dismissed or page changes"
        );
    }
}
