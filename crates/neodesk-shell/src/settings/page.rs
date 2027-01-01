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
use std::collections::{HashMap, VecDeque};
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
/// An app icon's size in a row.
pub const APP_ICON_PX: i32 = 32;
/// A text field's width: a path or a font name read whole (GTK's default shows ~20 characters).
pub const TEXT_WIDTH_CHARS: i32 = 34;
/// Minimum time before an armed `"Really uninstall"` confirmation disarms when idle (`#391`).
pub const CONFIRM_DISMISS_BASE_MS: u64 = 4_000;
/// Character count covered by [`CONFIRM_DISMISS_BASE_MS`].
pub const CONFIRM_DISMISS_BASE_CHARS: usize = 40;
/// Extra reading time per character beyond [`CONFIRM_DISMISS_BASE_CHARS`].
pub const CONFIRM_DISMISS_EXTRA_MS_PER_CHAR: u64 = 60;
/// Fallback double-click threshold (ms) when GTK settings are unavailable (`#391`).
pub const CONFIRM_DOUBLE_CLICK_FALLBACK_MS: u64 = 400;

/// Sends a command to Settings' thread.
pub type Send = Rc<dyn Fn(Command)>;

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
    },
    Items {
        holder: gtk::Box,
        reorderable: bool,
    },
    Rows {
        holder: gtk::Box,
        empty: String,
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
    /// Auto-disarm timer and hover/focus/double-click guards for two-step `"Really uninstall"` confirmation (`#391`).
    confirm_timer: RefCell<Option<glib::SourceId>>,
    confirm_owner: Cell<Option<ControlId>>,
    confirm_armed_row: RefCell<Option<(ControlId, String)>>,
    confirm_armed_at: Cell<Option<Instant>>,
    confirm_hovered: Cell<bool>,
    confirm_focused: Cell<bool>,
    /// Rows with wide controls (text entries, dropdowns, sliders, meters) that stack vertically on compact sheets.
    stackable_rows: RefCell<Vec<gtk::Box>>,
    /// Row title labels that wrap only on compact portrait/zoomed sheets (keeping desktop measurement exact).
    row_labels: RefCell<Vec<gtk::Label>>,
    /// Row description labels whose `width_chars` shrinks only on compact sheets.
    detail_labels: RefCell<Vec<gtk::Label>>,
    /// The text fields, to tell Settings' thread which are being typed in.
    entries: RefCell<Vec<(ControlId, gtk::Entry)>>,
    /// Changes sent and not yet answered, by control.
    in_flight: RefCell<HashMap<ControlId, u32>>,
    /// For each command sent that is answered with a reading, the control it changed (None: a plain refresh).
    expected: RefCell<VecDeque<Option<ControlId>>>,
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
            .visible(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .margin_bottom(14)
            .margin_start(24)
            .margin_end(24)
            .can_target(false)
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
                root,
                pinned,
                scroller,
                body,
                message,
                send,
                widgets: RefCell::new(HashMap::new()),
                slider_rows: RefCell::new(HashMap::new()),
                anchors: RefCell::new(Vec::new()),
                group_meta: RefCell::new(HashMap::new()),
                advanced_expander: RefCell::new(None),
                highlighted_row: RefCell::new(None),
                highlight_timer: RefCell::new(None),
                confirm_timer: RefCell::new(None),
                confirm_owner: Cell::new(None),
                confirm_armed_row: RefCell::new(None),
                confirm_armed_at: Cell::new(None),
                confirm_hovered: Cell::new(false),
                confirm_focused: Cell::new(false),
                stackable_rows: RefCell::new(Vec::new()),
                row_labels: RefCell::new(Vec::new()),
                detail_labels: RefCell::new(Vec::new()),
                entries: RefCell::new(Vec::new()),
                in_flight: RefCell::new(HashMap::new()),
                expected: RefCell::new(VecDeque::new()),
                built: Cell::new(false),
                ready: Cell::new(false),
                prepared: Cell::new(false),
                shown: Cell::new(false),
                compact: Cell::new(false),
                has_pinned: Cell::new(false),
            }),
        };
        page.inner.expected.borrow_mut().push_back(None); // the build's first refresh
        (page.inner.send)(Command::Build(id.to_owned()));
        page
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
        for label in self.inner.row_labels.borrow().iter() {
            label.set_wrap(compact);
            label.set_width_chars(width_chars);
        }
        for label in self.inner.detail_labels.borrow().iter() {
            label.set_width_chars(width_chars);
        }
        for row in self.inner.stackable_rows.borrow().iter() {
            row.set_orientation(if compact { gtk::Orientation::Vertical } else { gtk::Orientation::Horizontal });
            row.set_spacing(if compact { 6 } else { ROW_SPACING });
        }
        for widget in self.inner.widgets.borrow().values() {
            match widget {
                Widget::Slider { scale, .. } => scale.set_size_request(width, -1),
                Widget::Meter { bar, .. } => bar.set_size_request(width, -1),
                Widget::Text { entry, file_picker_wrap } => {
                    entry.set_width_chars(entry_width_chars(compact, file_picker_wrap.is_some()));
                    entry.set_hexpand(compact || file_picker_wrap.is_some());
                    if let Some(wrap) = file_picker_wrap {
                        wrap.set_hexpand(compact);
                    }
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
        self.inner.expected.borrow_mut().push_back(None);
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
        self.inner.confirm_armed_row.replace(None);
        self.inner.confirm_armed_at.set(None);
        self.inner.confirm_hovered.set(false);
        self.inner.confirm_focused.set(false);
    }

    fn confirm_double_click_ms(widget: &impl IsA<gtk::Widget>) -> u64 {
        u64::try_from(gtk::Settings::for_display(&widget.display()).gtk_double_click_time())
            .ok()
            .filter(|&ms| ms > 0)
            .unwrap_or(CONFIRM_DOUBLE_CLICK_FALLBACK_MS)
    }

    fn confirm_elapsed_ok(&self, widget: &impl IsA<gtk::Widget>) -> bool {
        let min_ms = Self::confirm_double_click_ms(widget);
        self.inner.confirm_armed_at.get().is_none_or(|at| confirm_click_allowed(1, at.elapsed(), min_ms))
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
        let delay = confirm_dismiss_ms(self.inner.message.label().as_str());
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
            page.inner.expected.borrow_mut().push_back(None);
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
            self.clear_highlight();
            self.reset_confirm_state();
            self.show_message(None);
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

    /// Show (or hide) the page's status banner, styling errors distinctly from neutral/success notices (`#124`).
    pub fn show_message(&self, msg: Option<&StatusMessage>) {
        let text = msg.map_or("", |m| m.text.as_str());
        let is_error = msg.is_some_and(|m| m.is_error);
        self.inner.message.set_label(text);
        if is_error {
            self.inner.message.add_css_class("settings-message-error");
        } else {
            self.inner.message.remove_css_class("settings-message-error");
        }
        self.inner.message.set_visible(!text.is_empty());
    }

    /// Apply what the controls read (after showing or hiding `message`); the first problem is shown.
    pub fn apply(&self, message: Status, readings: Vec<Reading>) {
        if let Some(Some(changed)) = self.inner.expected.borrow_mut().pop_front()
            && let Some(count) = self.inner.in_flight.borrow_mut().get_mut(&changed)
        {
            *count = count.saturating_sub(1);
        }
        if let Status::Set(message) = message {
            self.show_message(message.as_ref());
        }
        let mut problems = Vec::new();
        for (id, reading) in readings {
            match reading {
                Ok(value) => self.apply_value(id, value, &mut problems),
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

    fn changing(&self, id: ControlId) -> bool {
        self.inner.in_flight.borrow().get(&id).is_some_and(|count| *count > 0)
    }

    fn apply_value(&self, id: ControlId, value: Value, problems: &mut Vec<String>) {
        if let Value::Group { rebuilt, children, problem } = value {
            if let Some(views) = rebuilt {
                self.rebuild_group(id, &views);
            }
            for (child, value) in children {
                self.apply_value(child, value, problems);
            }
            problems.extend(problem);
            return;
        }
        if let Some(row) = self.inner.slider_rows.borrow().get(&id) {
            row.set_visible(!matches!(value, Value::Hidden));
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
            (Widget::Text { entry, .. }, Value::Text(Some(text))) => {
                let editing = entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
                if !editing && entry.text() != text {
                    entry.set_text(&text);
                }
            }
            (Widget::Items { holder, reorderable }, Value::Items(items)) => {
                self.fill_items(id, holder, *reorderable, &items);
            }
            (Widget::Rows { holder, empty }, Value::Rows(rows)) => self.fill_rows(id, holder, empty, &rows),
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
                Kind::Text { .. } if control.label.eq_ignore_ascii_case("Search apps") => {
                    // Keep the Installed apps search bar pinned cleanly above the scrolling app list.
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
                    if matches!(control.kind, Kind::Group { .. }) {
                        self.inner
                            .group_meta
                            .borrow_mut()
                            .insert(control.id, GroupMeta { section: section.title.clone(), advanced, pinned: false });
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
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let title = gtk::Label::builder().label(section.title.to_uppercase().as_str()).xalign(0.0).build();
        title.add_css_class("accent-text");
        title.add_css_class("settings-section");
        holder.append(&title);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("settings-section-card");
        card.set_overflow(gtk::Overflow::Hidden);
        for (idx, row) in scrolling_rows.into_iter().enumerate() {
            if idx > 0 {
                let sep = gtk::Separator::new(gtk::Orientation::Horizontal);
                sep.add_css_class("settings-row-sep");
                card.append(&sep);
            }
            card.append(&row);
        }
        holder.append(&card);
        Some(holder)
    }

    fn build_row(&self, control: &ControlView) -> (gtk::Box, gtk::Widget) {
        // A live list (networks, devices, apps) can be taller than the window: its label goes above it, where it
        // stays in view, and the list takes the full width.
        let row = gtk::Box::new(gtk::Orientation::Horizontal, ROW_SPACING);
        let compact = self.inner.compact.get();
        let stackable =
            matches!(control.kind, Kind::Text { .. } | Kind::Choice | Kind::Slider { .. } | Kind::Meter { .. });
        let full_width =
            matches!(control.kind, Kind::Rows { .. } | Kind::Group { .. } | Kind::Arrangement | Kind::Gallery);
        if full_width || (stackable && compact) {
            row.set_orientation(gtk::Orientation::Vertical);
            row.set_spacing(if full_width { 10 } else { 6 });
        }
        if stackable {
            self.inner.stackable_rows.borrow_mut().push(row.clone());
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
        self.inner.row_labels.borrow_mut().push(title.clone());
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
            self.inner.detail_labels.borrow_mut().push(detail.clone());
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
            Kind::Items { reorderable, .. } => {
                let holder = gtk::Box::new(gtk::Orientation::Vertical, 4);
                (holder.clone().upcast(), Widget::Items { holder, reorderable: *reorderable })
            }
            Kind::Rows { empty } => {
                let holder = gtk::Box::new(gtk::Orientation::Vertical, 4);
                (holder.clone().upcast(), Widget::Rows { holder, empty: empty.clone() })
            }
            Kind::Meter { level } => {
                let bar = gtk::LevelBar::builder().min_value(0.0).max_value(1.0).valign(gtk::Align::Center).build();
                let width = if self.inner.compact.get() { COMPACT_SLIDER_WIDTH_PX } else { SLIDER_WIDTH_PX };
                bar.set_size_request(width, -1);
                (bar.clone().upcast(), Widget::Meter { bar, level: level.clone(), timer: RefCell::new(None) })
            }
            Kind::Group { empty } => {
                let holder = gtk::Box::new(gtk::Orientation::Vertical, 4);
                (holder.clone().upcast(), Widget::Group { holder, empty: empty.clone() })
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
                if *destructive {
                    button.add_css_class("settings-danger");
                }
                let page = self.clone();
                button.connect_clicked(move |_| {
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
            (wrap.clone().upcast(), Widget::Text { entry, file_picker_wrap: Some(wrap) })
        } else {
            (entry.clone().upcast(), Widget::Text { entry, file_picker_wrap: None })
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
        self.inner.expected.borrow_mut().push_back(Some(id));
        (self.inner.send)(Command::Set { page: self.inner.id.clone(), control: id, input, editing: self.editing() });
    }

    fn row_action(&self, action: ActionIdOf, text: String) {
        self.inner.expected.borrow_mut().push_back(None);
        (self.inner.send)(Command::RowAction { page: self.inner.id.clone(), action, text, editing: self.editing() });
    }

    fn rebuild_group(&self, id: ControlId, views: &[ControlView]) {
        let (holder, empty) = match self.inner.widgets.borrow().get(&id) {
            Some(Widget::Group { holder, empty }) => (holder.clone(), empty.clone()),
            _ => return,
        };
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        self.inner.entries.borrow_mut().retain(|(_, entry)| entry.parent().is_some());
        self.inner.anchors.borrow_mut().retain(|a| a.group_id != Some(id));
        let meta = self.inner.group_meta.borrow().get(&id).map(|m| (m.section.clone(), m.advanced, m.pinned));
        for view in views {
            let (child_row, focus_target) = self.build_row(view);
            if let Some((section, advanced, pinned)) = &meta
                && !view.label.trim().is_empty()
            {
                self.inner.anchors.borrow_mut().push(RowAnchor {
                    section: section.clone(),
                    label: view.label.clone(),
                    row: child_row.clone().upcast(),
                    focus_target,
                    advanced: *advanced,
                    pinned: *pinned,
                    group_id: Some(id),
                });
            }
            holder.append(&child_row);
        }
        if views.is_empty() {
            if empty.is_empty() {
                if let Some(row) = holder.parent() {
                    row.set_visible(false);
                }
            } else {
                if let Some(row) = holder.parent() {
                    row.set_visible(true);
                }
                let empty_lbl = gtk::Label::builder().label(empty.as_str()).xalign(0.0).wrap(true).build();
                empty_lbl.add_css_class("settings-detail");
                holder.append(&empty_lbl);
            }
        } else if let Some(row) = holder.parent() {
            row.set_visible(true);
        }
    }

    fn fill_items(&self, id: ControlId, holder: &gtk::Box, reorderable: bool, items: &[(String, String)]) {
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        let all: Vec<String> = items.iter().map(|(item, _)| item.clone()).collect();
        for (index, (item, described)) in items.iter().enumerate() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            row.append(
                &gtk::Label::builder()
                    .label(described.as_str())
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .width_chars(1)
                    .build(),
            );
            let mut buttons: Vec<(&str, String, Vec<String>)> = Vec::new();
            if reorderable {
                buttons.push(("go-up-symbolic", format!("Move {item} up"), moved(&all, index, -1)));
                buttons.push(("go-down-symbolic", format!("Move {item} down"), moved(&all, index, 1)));
            }
            let mut without = all.clone();
            without.remove(index);
            buttons.push(("list-remove-symbolic", format!("Remove {described}"), without));
            for (icon, name, change) in buttons {
                let button = gtk::Button::from_icon_name(icon);
                a11y::name(&button, &name, None);
                let page = self.clone();
                button.connect_clicked(move |_| page.set(id, Input::List(change.clone())));
                row.append(&button);
            }
            holder.append(&row);
        }
    }

    fn fill_rows(&self, id: ControlId, holder: &gtk::Box, empty: &str, rows: &[RowView]) {
        let prev_armed = if self.inner.confirm_owner.get() == Some(id) {
            let saved = (self.inner.confirm_armed_row.borrow().clone(), self.inner.confirm_armed_at.get());
            self.reset_confirm_state();
            saved
        } else {
            (None, None)
        };
        if let (Some(key), Some(at)) = prev_armed {
            self.inner.confirm_armed_row.replace(Some(key));
            self.inner.confirm_armed_at.set(Some(at));
        }
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        if rows.is_empty() {
            holder.append(&gtk::Label::builder().label(empty).xalign(0.0).wrap(true).build());
        }
        for row in rows {
            holder.append(&self.dynamic_row(id, row));
        }
        if self.inner.confirm_owner.get() == Some(id) {
            self.schedule_confirm_disarm();
        } else {
            self.inner.confirm_armed_row.replace(None);
            self.inner.confirm_armed_at.set(None);
        }
    }

    fn dynamic_row(&self, control_id: ControlId, row: &RowView) -> gtk::Box {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        if !row.icon.is_empty() {
            line.append(&gtk::Image::from_icon_name(&row.icon));
        }
        if !row.app_icon.is_empty() {
            let image = match gio::Icon::for_string(&row.app_icon) {
                Ok(icon) => gtk::Image::from_gicon(&icon),
                Err(_) => gtk::Image::new(),
            };
            image.set_pixel_size(APP_ICON_PX);
            line.append(&image);
        }
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        // Names come from the outside world (network names, device and app names) and can be any length: a long
        // one ends in "…" instead of stretching the sheet or pushing the buttons out of it.
        text.append(
            &gtk::Label::builder()
                .label(row.title.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build(),
        );
        if !row.detail.is_empty() {
            let detail = gtk::Label::builder()
                .label(row.detail.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .width_chars(1)
                .build();
            detail.add_css_class("settings-detail");
            text.append(&detail);
        }
        line.append(&text);
        for action in &row.actions {
            line.append(&self.row_button(control_id, row, action));
        }
        let name = if row.detail.is_empty() { row.title.clone() } else { format!("{}, {}", row.title, row.detail) };
        a11y::name(&line, &name, None);
        line
    }

    fn attach_really_uninstall_guards(&self, control_id: ControlId, row_title: &str, button: &gtk::Button) {
        self.inner.confirm_owner.set(Some(control_id));
        let armed_key = (control_id, row_title.to_owned());
        if self.inner.confirm_armed_row.borrow().as_ref() != Some(&armed_key)
            || self.inner.confirm_armed_at.get().is_none()
        {
            self.inner.confirm_armed_row.replace(Some(armed_key));
            self.inner.confirm_armed_at.set(Some(Instant::now()));
        }
        let click_guard = gtk::GestureClick::new();
        click_guard.set_propagation_phase(gtk::PropagationPhase::Capture);
        let guard_inner = Rc::downgrade(&self.inner);
        click_guard.connect_pressed(move |gesture, n_press, _, _| {
            let Some(inner) = guard_inner.upgrade() else { return };
            let min_ms =
                gesture.widget().map_or(CONFIRM_DOUBLE_CLICK_FALLBACK_MS, |w| Self::confirm_double_click_ms(&w));
            let elapsed = inner.confirm_armed_at.get().map_or(Duration::MAX, |at| at.elapsed());
            if !confirm_click_allowed(n_press, elapsed, min_ms) {
                // The next press has to keep its distance from this one, not only from the first.
                inner.confirm_armed_at.set(Some(Instant::now()));
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
        });
        button.add_controller(click_guard);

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

        // Only visible keyboard focus keeps confirmation armed; pointer focus after a mouse click must not block disarm.
        let on_state = Rc::downgrade(&self.inner);
        button.connect_state_flags_changed(move |btn, _| {
            let Some(inner) = on_state.upgrade() else { return };
            let visible_focus = btn.state_flags().contains(gtk::StateFlags::FOCUS_VISIBLE);
            if visible_focus == inner.confirm_focused.get() {
                return;
            }
            inner.confirm_focused.set(visible_focus);
            if visible_focus {
                Self { inner }.cancel_confirm_timer();
            } else {
                Self { inner }.schedule_confirm_disarm();
            }
        });
    }

    fn row_button(&self, control_id: ControlId, row: &RowView, action: &RowActionView) -> gtk::Widget {
        let is_uninstall_confirm =
            action.destructive && matches!(action.label.as_str(), "Uninstall" | "Really uninstall");
        let button = if is_uninstall_confirm {
            let alternate = if action.label == "Uninstall" { "Really uninstall" } else { "Uninstall" };
            confirm_width_button(&action.label, alternate)
        } else {
            gtk::Button::with_label(&action.label)
        };
        a11y::name(&button, &format!("{} {}", action.label, row.title), None);
        if action.destructive {
            button.add_css_class("settings-danger");
            if action.label == "Really uninstall" {
                self.attach_really_uninstall_guards(control_id, &row.title, &button);
            }
        }
        let is_really_uninstall = action.destructive && action.label == "Really uninstall";
        let number = action.id;
        let Some(hint) = &action.text_hint else {
            let page = self.clone();
            button.connect_clicked(move |btn| {
                if is_really_uninstall && !page.confirm_elapsed_ok(btn) {
                    // A held Enter key presses again and again.
                    page.inner.confirm_armed_at.set(Some(Instant::now()));
                    return;
                }
                page.row_action(number, String::new());
            });
            return button.upcast();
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
        let (page, field) = (self.clone(), entry.clone());
        button.connect_clicked(move |_| {
            if !field.is_visible() {
                field.set_visible(true);
                field.grab_focus();
                return;
            }
            page.row_action(number, text_of(&field));
        });
        let page = self.clone();
        let activated = move |field: &gtk::Widget| page.row_action(number, text_of(field));
        if let Some(password) = entry.downcast_ref::<gtk::PasswordEntry>() {
            password.connect_activate(move |field| activated(field.upcast_ref()));
        } else if let Some(plain) = entry.downcast_ref::<gtk::Entry>() {
            plain.connect_activate(move |field| activated(field.upcast_ref()));
        }
        holder.append(&entry);
        holder.append(&button);
        holder.upcast()
    }
}

type ActionIdOf = super::view::ActionId;

const fn entry_width_chars(compact: bool, has_file_picker: bool) -> i32 {
    match (compact, has_file_picker) {
        (true, true) => 8,
        (true, false) => 12,
        (false, _) => TEXT_WIDTH_CHARS,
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

/// Whether a click on an armed `"Really uninstall"` confirmation button should execute (`#391`).
///
/// Only the first press of a click sequence (`n_press == 1`) after GTK's `gtk-double-click-time` has
/// elapsed since the button was armed is accepted, so double-clicking `"Uninstall"` never confirms it.
fn confirm_click_allowed(n_press: i32, elapsed_since_armed: Duration, double_click_ms: u64) -> bool {
    n_press == 1 && elapsed_since_armed >= Duration::from_millis(double_click_ms)
}

/// Reading-length-scaled auto-disarm duration for `"Really uninstall"` confirmation notices (`#391`).
#[must_use]
fn confirm_dismiss_ms(text: &str) -> u64 {
    let extra = text.chars().count().saturating_sub(CONFIRM_DISMISS_BASE_CHARS) as u64;
    CONFIRM_DISMISS_BASE_MS.saturating_add(extra.saturating_mul(CONFIRM_DISMISS_EXTRA_MS_PER_CHAR))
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
    use std::time::Duration;

    use super::{CONFIRM_DISMISS_BASE_MS, confirm_click_allowed, confirm_dismiss_ms, moved};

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
    fn confirm_dismiss_duration_scales_with_message_length() {
        assert_eq!(confirm_dismiss_ms(""), CONFIRM_DISMISS_BASE_MS);
        assert_eq!(confirm_dismiss_ms("Press Really uninstall to remove App"), CONFIRM_DISMISS_BASE_MS);
        let long = "Press Really uninstall to remove A Very Long Application Display Name";
        assert!(confirm_dismiss_ms(long) > CONFIRM_DISMISS_BASE_MS + 1_000);
    }

    #[test]
    fn confirm_click_guard_blocks_double_click_and_sub_threshold_clicks() {
        assert!(!confirm_click_allowed(1, Duration::from_millis(0), 400));
        assert!(!confirm_click_allowed(1, Duration::from_millis(300), 400));
        assert!(!confirm_click_allowed(2, Duration::from_millis(300), 400));
        assert!(!confirm_click_allowed(2, Duration::from_millis(500), 400));
        assert!(confirm_click_allowed(1, Duration::from_millis(400), 400));
        assert!(confirm_click_allowed(1, Duration::from_millis(500), 400));
    }
}
