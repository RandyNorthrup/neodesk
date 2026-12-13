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

use gtk::prelude::*;

use super::arrangement_view::ArrangementView;
use super::controls::fmt_g;
use super::view::{
    Command, ControlId, ControlView, Input, Kind, PageView, Reading, RowActionView, RowView, SectionView, Status, Value,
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

/// Sends a command to Settings' thread.
pub type Send = Rc<dyn Fn(Command)>;

/// What one control is on screen.
enum Widget {
    Toggle { switch: gtk::Switch, updating: Rc<Cell<bool>> },
    Choice { menu: gtk::DropDown, values: Rc<RefCell<Vec<String>>>, updating: Rc<Cell<bool>> },
    Slider { scale: gtk::Scale, updating: Rc<Cell<bool>> },
    Text { entry: gtk::Entry },
    Items { holder: gtk::Box, reorderable: bool },
    Rows { holder: gtk::Box, empty: String },
    Info { value: gtk::Label },
    Meter { bar: gtk::LevelBar, level: super::controls::Level, timer: RefCell<Option<glib::SourceId>> },
    Group { holder: gtk::Box, empty: String },
    Arrangement { view: ArrangementView },
    Button,
}

struct Inner {
    id: String,
    root: gtk::Box,
    message: gtk::Label,
    send: Send,
    widgets: RefCell<HashMap<ControlId, Widget>>,
    /// The sliders' rows, shown or hidden by what each reads ([`Value::Hidden`]).
    slider_rows: RefCell<HashMap<ControlId, gtk::Box>>,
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
        let root = gtk::Box::new(gtk::Orientation::Vertical, ROW_SPACING);
        let message = gtk::Label::builder().xalign(0.0).wrap(true).visible(false).build();
        message.add_css_class("settings-message");
        let page = Self {
            inner: Rc::new(Inner {
                id: id.to_owned(),
                root,
                message,
                send,
                widgets: RefCell::new(HashMap::new()),
                slider_rows: RefCell::new(HashMap::new()),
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
                Widget::Text { entry } => {
                    entry.set_width_chars(if compact { 12 } else { TEXT_WIDTH_CHARS });
                    entry.set_hexpand(compact);
                }
                Widget::Choice { menu, .. } => {
                    menu.set_hexpand(compact);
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

    /// Build the widgets of `view` (the Python `Page.__init__`).
    pub fn fill(&self, view: &PageView) {
        if self.inner.built.replace(true) {
            return;
        }
        let root = &self.inner.root;
        let heading = gtk::Label::builder().label(view.title.as_str()).xalign(0.0).build();
        heading.add_css_class("heading");
        root.append(&heading);
        root.append(&self.inner.message);
        for section in &view.basic {
            root.append(&self.section(section));
        }
        if !view.advanced.is_empty() {
            let holder = gtk::Box::new(gtk::Orientation::Vertical, ROW_SPACING);
            for section in &view.advanced {
                holder.append(&self.section(section));
            }
            let expander = gtk::Expander::builder().label("Advanced").child(&holder).build();
            a11y::name(&expander, &format!("Advanced {} settings", view.title), None);
            root.append(&expander);
        }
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

    /// Settings shows or hides this page (live readings such as the input meter run only while shown).
    pub fn set_shown(&self, shown: bool) {
        if shown == self.inner.shown.replace(shown) {
            return;
        }
        (self.inner.send)(Command::Shown { page: self.inner.id.clone(), shown });
        for widget in self.inner.widgets.borrow().values() {
            if let Widget::Meter { bar, level, timer } = widget {
                if let Some(source) = timer.take() {
                    source.remove();
                }
                if shown {
                    let (bar, level) = (bar.clone(), level.clone());
                    timer.replace(Some(glib::timeout_add_local(
                        std::time::Duration::from_millis(METER_INTERVAL_MS),
                        move || {
                            bar.set_value(level.get());
                            glib::ControlFlow::Continue
                        },
                    )));
                } else {
                    bar.set_value(0.0);
                }
            }
        }
    }

    /// Show (or hide) the page's status line.
    pub fn show_message(&self, text: Option<&str>) {
        let text = text.unwrap_or_default();
        self.inner.message.set_label(text);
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
            self.show_message(message.as_deref());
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
            self.show_message(Some(first));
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
            (Widget::Text { entry }, Value::Text(Some(text))) => {
                let editing = entry.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
                if !editing && entry.text() != text {
                    entry.set_text(&text);
                }
            }
            (Widget::Items { holder, reorderable }, Value::Items(items)) => {
                self.fill_items(id, holder, *reorderable, &items);
            }
            (Widget::Rows { holder, empty }, Value::Rows(rows)) => self.fill_rows(holder, empty, &rows),
            (Widget::Info { value }, Value::Info(text)) => value.set_label(&text),
            (Widget::Arrangement { view }, Value::Arrangement(screens)) => view.refresh(screens),
            _ => {}
        }
    }

    fn section(&self, section: &SectionView) -> gtk::Box {
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let title = gtk::Label::builder().label(section.title.to_uppercase().as_str()).xalign(0.0).build();
        title.add_css_class("accent-text");
        title.add_css_class("settings-section");
        holder.append(&title);
        for control in &section.controls {
            holder.append(&self.row(control));
        }
        holder
    }

    fn row(&self, control: &ControlView) -> gtk::Box {
        // A live list (networks, devices, apps) can be taller than the window: its label goes above it, where it
        // stays in view, and the list takes the full width.
        let row = gtk::Box::new(gtk::Orientation::Horizontal, ROW_SPACING);
        let compact = self.inner.compact.get();
        let stackable =
            matches!(control.kind, Kind::Text { .. } | Kind::Choice | Kind::Slider { .. } | Kind::Meter { .. });
        if matches!(control.kind, Kind::Rows { .. }) || (stackable && compact) {
            row.set_orientation(gtk::Orientation::Vertical);
            if stackable {
                row.set_spacing(6);
            }
        }
        if stackable {
            self.inner.stackable_rows.borrow_mut().push(row.clone());
        }
        row.add_css_class("settings-row");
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
        a11y::name(&widget, &control.label, description);
        row.append(&widget);
        if matches!(control.kind, Kind::Slider { .. }) {
            self.inner.slider_rows.borrow_mut().insert(control.id, row.clone());
        }
        row
    }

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
            Kind::Text { placeholder } => self.text_widget(id, placeholder),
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
                let page = self.clone();
                let view = ArrangementView::new(Rc::new(move |name, x, y| page.set(id, Input::Move(name, x, y))));
                (view.area().clone().upcast(), Widget::Arrangement { view })
            }
            Kind::Action { destructive } => {
                let button = gtk::Button::with_label(&control.label);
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
                let value = gtk::Label::builder().xalign(1.0).selectable(true).wrap(true).build();
                (value.clone().upcast(), Widget::Info { value })
            }
        };
        self.inner.widgets.borrow_mut().insert(id, state);
        widget
    }

    fn text_widget(&self, id: ControlId, placeholder: &str) -> (gtk::Widget, Widget) {
        let compact = self.inner.compact.get();
        let entry = gtk::Entry::builder()
            .placeholder_text(placeholder)
            .valign(gtk::Align::Center)
            .width_chars(if compact { 12 } else { TEXT_WIDTH_CHARS })
            .hexpand(compact)
            .build();
        let page = self.clone();
        entry.connect_activate(move |entry| page.set(id, Input::Text(entry.text().to_string())));
        self.inner.entries.borrow_mut().push((id, entry.clone()));
        (entry.clone().upcast(), Widget::Text { entry })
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
        for view in views {
            holder.append(&self.row(view));
        }
        if views.is_empty() {
            holder.append(&gtk::Label::builder().label(empty.as_str()).xalign(0.0).build());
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

    fn fill_rows(&self, holder: &gtk::Box, empty: &str, rows: &[RowView]) {
        while let Some(child) = holder.first_child() {
            holder.remove(&child);
        }
        if rows.is_empty() {
            holder.append(&gtk::Label::builder().label(empty).xalign(0.0).build());
        }
        for row in rows {
            holder.append(&self.dynamic_row(row));
        }
    }

    fn dynamic_row(&self, row: &RowView) -> gtk::Box {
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
                .build(),
        );
        if !row.detail.is_empty() {
            let detail = gtk::Label::builder()
                .label(row.detail.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            detail.add_css_class("settings-detail");
            text.append(&detail);
        }
        line.append(&text);
        for action in &row.actions {
            line.append(&self.row_button(row, action));
        }
        let name = if row.detail.is_empty() { row.title.clone() } else { format!("{}, {}", row.title, row.detail) };
        a11y::name(&line, &name, None);
        line
    }

    fn row_button(&self, row: &RowView, action: &RowActionView) -> gtk::Widget {
        let button = gtk::Button::with_label(&action.label);
        a11y::name(&button, &format!("{} {}", action.label, row.title), None);
        if action.destructive {
            button.add_css_class("settings-danger");
        }
        let number = action.id;
        let Some(hint) = &action.text_hint else {
            let page = self.clone();
            button.connect_clicked(move |_| page.row_action(number, String::new()));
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

/// A menu's chosen option as a label that ends in "…" when it does not fit.
fn shortened_option() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            let label = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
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
    use super::moved;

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
}
