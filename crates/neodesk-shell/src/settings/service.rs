// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings' own thread: the pages, their controls and their backends (`neodesk.settings.page`'s reading and writing).
//!
//! The thread runs a GLib main loop of its own, so backends follow their services (D-Bus signals, NetworkManager's
//! cache, `pactl subscribe`) and answer their agents' calls there, as they did on the Python warm host's loop. It
//! takes [`Command`]s one at a time, in the order GTK's thread sent them, and sends back [`Effect`]s: a page's
//! layout when it is built, what its controls read, messages and prompts. A backend that waits (an administrator
//! prompt, a slow tool) holds up only Settings, never the desktop's other surfaces or its socket.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use futures_channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures_util::StreamExt;
use neodesk_core::paths::XdgDirs;

use super::context::{Desktop, Outbox};
use super::controls::{Control, PageSpec, RowRun, Section};
use super::view::{
    ActionId, Command, ControlId, ControlView, Effect, Input, Kind, PageView, Reading, RowActionView, RowView,
    SearchItem, SectionView, Status, StatusMessage, Value,
};

/// Builds every page (and what the pages share: backends, agents) on Settings' thread.
pub type Pages = Box<dyn FnOnce(&Rc<Desktop>) -> Vec<PageSpec> + Send>;

/// GTK's thread's handle on Settings' thread.
#[derive(Clone)]
pub struct Service {
    commands: UnboundedSender<Command>,
}

impl Service {
    /// Start Settings' thread: `pages` builds the pages there; effects come back through `effects`.
    ///
    /// # Errors
    /// The thread could not be started.
    pub fn start(dirs: XdgDirs, effects: UnboundedSender<Effect>, pages: Pages) -> std::io::Result<Self> {
        let (commands, received) = mpsc::unbounded();
        std::thread::Builder::new().name("neodesk-settings".to_owned()).spawn(move || {
            run(dirs, Outbox::new(effects), pages, received);
        })?;
        Ok(Self { commands })
    }

    /// Send `command` to Settings' thread.
    pub fn send(&self, command: Command) {
        let _ = self.commands.unbounded_send(command); // the thread ends only with the process
    }
}

fn run(dirs: XdgDirs, out: Outbox, pages: Pages, mut received: UnboundedReceiver<Command>) {
    let context = glib::MainContext::new();
    let main_loop = glib::MainLoop::new(Some(&context), false);
    let ran = context.with_thread_default(|| {
        let desktop = Desktop::new(dirs, out.clone());
        let registry = Registry::new(Rc::clone(&desktop), pages(&desktop), out);
        context.spawn_local(async move {
            while let Some(command) = received.next().await {
                registry.handle(command);
            }
        });
        main_loop.run();
    });
    if let Err(err) = ran {
        glib::g_critical!("neodesk-shell", "Settings could not start: {err}");
    }
}

/// Key identifying a row action across readings: `(row_title, row_occurrence, action_label, action_occurrence)`.
type ActionKey = (String, usize, String, usize);

/// A Rows control's live actions, keyed stably so unchanged unique-title rows keep their [`ActionId`] across
/// readings while duplicate-title rows retire old IDs on every refresh (`#362`).
struct LiveRows {
    actions: HashMap<ActionKey, ActionId>,
    title_counts: HashMap<String, usize>,
}

/// Identity of a dynamic group child across readings: backend [`Control::key`] when supplied (preventing renumbered
/// labels like `"Firefox 1"`/`"Firefox 2"` from inheriting a vanished stream's [`ControlId`]), otherwise its label.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum GroupKey {
    Identity(String),
    Label(String),
}

/// One live child inside a Group control.
struct LiveGroupChild {
    id: ControlId,
    view: ControlView,
}

/// A Group control's children as shown.
struct LiveGroup {
    by_key: HashMap<GroupKey, LiveGroupChild>,
    children: Vec<ControlId>,
    key_counts: HashMap<GroupKey, usize>,
}

/// A built section's control list, kept so live refreshes can rebuild search items (`#314`).
struct BuiltSection {
    title: String,
    advanced: bool,
    controls: Vec<ControlId>,
}

/// One built page's controls.
struct Built {
    controls: HashMap<ControlId, Control>,
    /// The controls with something to read, in the order the page built them (the Python page's refreshers).
    order: Vec<ControlId>,
    sections: Vec<BuiltSection>,
    last_search_items: Vec<SearchItem>,
    /// The groups that were read at least once.
    groups: HashMap<ControlId, LiveGroup>,
    rows: HashMap<ControlId, LiveRows>,
    actions: HashMap<ActionId, RowRun>,
    meters: Vec<ControlId>,
    next: u64,
    shown: bool,
}

impl Built {
    fn new() -> Self {
        Self {
            controls: HashMap::new(),
            order: Vec::new(),
            sections: Vec::new(),
            last_search_items: Vec::new(),
            groups: HashMap::new(),
            rows: HashMap::new(),
            actions: HashMap::new(),
            meters: Vec::new(),
            next: 1,
            shown: false,
        }
    }

    fn number(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    /// Register `control` (and, for the page's own controls, its place in the refresh order).
    fn add(&mut self, control: Control, refreshed: bool) -> ControlView {
        let id = self.number();
        let kind = match &control {
            Control::Toggle(_) => Kind::Toggle,
            Control::Choice(_) => Kind::Choice,
            Control::Slider(c) => {
                Kind::Slider { minimum: c.minimum, maximum: c.maximum, step: c.step, unit: c.unit.clone() }
            }
            Control::Text(c) => Kind::Text {
                placeholder: c.placeholder.clone(),
                secret: c.secret,
                file_picker: c.file_picker.clone(),
                commit_on_blur: c.commit_on_blur,
            },
            Control::Search(c) => Kind::Search { placeholder: c.placeholder.clone(), pinned: c.pinned },
            Control::Items(c) => Kind::Items { reorderable: c.reorderable },
            Control::Rows(c) => Kind::Rows { empty: c.empty.clone() },
            Control::Action(c) => Kind::Action { destructive: c.destructive },
            Control::Info(_) => Kind::Info,
            Control::Meter(c) => {
                self.meters.push(id);
                Kind::Meter { level: c.level.clone() }
            }
            Control::Group(c) => Kind::Group { empty: c.empty.clone() },
            Control::Arrangement(_) => Kind::Arrangement,
            Control::Gallery(_) => Kind::Gallery,
        };
        if refreshed && reads(&control) {
            self.order.push(id);
        }
        let view =
            ControlView { id, label: control.label().to_owned(), description: control.description().to_owned(), kind };
        self.controls.insert(id, control);
        view
    }

    fn sections(&mut self, sections: Vec<Section>, advanced: bool) -> Vec<SectionView> {
        sections
            .into_iter()
            .map(|section| {
                let controls: Vec<ControlView> =
                    section.controls.into_iter().map(|control| self.add(control, true)).collect();
                let ids: Vec<ControlId> = controls.iter().map(|c| c.id).collect();
                self.sections.push(BuiltSection { title: section.title.clone(), advanced, controls: ids });
                SectionView { title: section.title, controls }
            })
            .collect()
    }

    /// Forget a control and everything inside it.
    fn remove(&mut self, id: ControlId) {
        self.controls.remove(&id);
        self.meters.retain(|m| *m != id);
        if let Some(rows) = self.rows.remove(&id) {
            for action in rows.actions.into_values() {
                self.actions.remove(&action);
            }
        }
        if let Some(group) = self.groups.remove(&id) {
            for child in group.children {
                self.remove(child);
            }
        }
    }
}

/// Whether a control has something to read on a refresh (an Action button and a meter do not).
fn reads(control: &Control) -> bool {
    !matches!(control, Control::Action(_) | Control::Meter(_))
}

struct Registry {
    desktop: Rc<Desktop>,
    specs: Vec<PageSpec>,
    built: RefCell<HashMap<String, Built>>,
    out: Outbox,
}

fn push_control_search_items(
    spec: &PageSpec,
    section_title: &str,
    is_advanced: bool,
    control: &Control,
    items: &mut Vec<SearchItem>,
) {
    if let Control::Slider(slider) = control
        && let Some(shown) = &slider.shown
        && !shown().unwrap_or(false)
    {
        return;
    }
    let label = control.label();
    if !label.trim().is_empty() {
        items.push(SearchItem {
            page_id: spec.id.clone(),
            page_title: spec.title.clone(),
            page_icon: spec.icon.clone(),
            section: section_title.to_owned(),
            label: label.to_owned(),
            description: control.description().to_owned(),
            advanced: is_advanced,
        });
    }
    if let Control::Group(group) = control
        && let Ok(children) = (group.controls)()
    {
        for child in &children {
            push_control_search_items(spec, section_title, is_advanced, child, items);
        }
    }
}

/// Extract searchable setting row entries from a page's Basic and Advanced sections,
/// excluding conditionally hidden sliders and expanding live `Control::Group` children (`#314`).
fn search_items(spec: &PageSpec, basic: &[Section], advanced: &[Section]) -> Vec<SearchItem> {
    let mut items = Vec::new();
    for (is_advanced, sections) in [(false, basic), (true, advanced)] {
        for section in sections {
            for control in &section.controls {
                push_control_search_items(spec, &section.title, is_advanced, control, &mut items);
            }
        }
    }
    items
}

fn collect_hidden_ids(readings: &[Reading], hidden: &mut HashSet<ControlId>) {
    for (id, reading) in readings {
        match reading {
            Ok(Value::Hidden) => {
                hidden.insert(*id);
            }
            Ok(Value::Group { children, .. }) => {
                for (cid, val) in children {
                    if matches!(val, Value::Hidden) {
                        hidden.insert(*cid);
                    }
                }
            }
            _ => {}
        }
    }
}

fn built_search_items(spec: &PageSpec, built: &Built, hidden: &HashSet<ControlId>) -> Vec<SearchItem> {
    let mut items = Vec::new();
    for section in &built.sections {
        for &id in &section.controls {
            push_built_control_search_items(spec, built, &section.title, section.advanced, id, hidden, &mut items);
        }
    }
    items
}

fn push_built_control_search_items(
    spec: &PageSpec,
    built: &Built,
    section_title: &str,
    advanced: bool,
    id: ControlId,
    hidden: &HashSet<ControlId>,
    items: &mut Vec<SearchItem>,
) {
    if hidden.contains(&id) {
        return;
    }
    let Some(control) = built.controls.get(&id) else { return };
    let label = control.label();
    if !label.trim().is_empty() {
        items.push(SearchItem {
            page_id: spec.id.clone(),
            page_title: spec.title.clone(),
            page_icon: spec.icon.clone(),
            section: section_title.to_owned(),
            label: label.to_owned(),
            description: control.description().to_owned(),
            advanced,
        });
    }
    if let Some(group) = built.groups.get(&id) {
        for &child_id in &group.children {
            push_built_control_search_items(spec, built, section_title, advanced, child_id, hidden, items);
        }
    }
}

impl Registry {
    fn new(desktop: Rc<Desktop>, specs: Vec<PageSpec>, out: Outbox) -> Self {
        Self { desktop, specs, built: RefCell::new(HashMap::new()), out }
    }

    fn handle(&self, command: Command) {
        match command {
            Command::Build(page) => self.build(&page),
            Command::Index => self.index_all(),
            Command::Refresh { page, editing } => self.refresh(&page, Status::Keep, &editing),
            Command::Set { page, control, input, editing } => {
                let result = self.apply(&page, control, input);
                let mut editing = editing;
                if result.is_ok() {
                    // When a change was saved, read the changed field again even while focused so
                    // cleared or normalized values show up right away (`#364`).
                    editing.retain(|id| *id != control);
                } else if !editing.contains(&control) {
                    // Keep refused typed text in place so the user can correct it (`#364`).
                    editing.push(control);
                }
                self.refresh(&page, Status::Set(result.err().map(|err| StatusMessage::error(err.0))), &editing);
            }
            Command::Press { page, control } => {
                let found = self.control(&page, control);
                if let Some(Control::Action(action)) = found {
                    let message = match (action.run)() {
                        Ok(message) => message.map(StatusMessage::info),
                        Err(err) => Some(StatusMessage::error(err.0)),
                    };
                    self.out.send(Effect::PageMessage(page, message));
                }
            }
            Command::RowAction { page, action, text, editing } => {
                let run = self.built.borrow().get(&page).and_then(|b| b.actions.get(&action).cloned());
                if let Some(run) = run {
                    let message = match run(text) {
                        Ok(message) => message.map(StatusMessage::info),
                        Err(err) => Some(StatusMessage::error(err.0)),
                    };
                    self.refresh(&page, Status::Set(message), &editing);
                } else {
                    // Keep the page's expected-readings queue in lockstep if a row disappeared mid-click.
                    self.refresh(&page, Status::Keep, &editing);
                }
            }
            Command::Shown { page, shown } => self.shown(&page, shown),
            Command::Disarm { page, editing } => {
                self.notify_leave(&page);
                self.refresh(&page, Status::Set(None), &editing);
            }
            Command::Answer { question, answer } => self.desktop.answered(question, answer),
        }
    }

    fn control(&self, page: &str, id: ControlId) -> Option<Control> {
        self.built.borrow().get(page).and_then(|b| b.controls.get(&id).cloned())
    }

    /// Build the full row-level search index across all Settings pages (`#314`).
    fn index_all(&self) {
        let mut items = Vec::new();
        for spec in &self.specs {
            let basic = (spec.basic)();
            let advanced = (spec.advanced)();
            items.extend(search_items(spec, &basic, &advanced));
        }
        self.out.send(Effect::SearchIndex(items));
    }

    /// Build (or rebuild after idle eviction) `page`: its sections, then a first refresh.
    fn build(&self, page: &str) {
        // Pages are evicted from the GTK stack after 60 s idle to reclaim RAM, then rebuilt on next open:
        // always drop any prior built state and emit fresh `Effect::Page` + `Effect::Readings` so reopening
        // Settings never stalls waiting on a page that already existed in `self.built`.
        self.shown(page, false);
        self.built.borrow_mut().remove(page);
        let Some(spec) = self.specs.iter().find(|s| s.id == page).cloned() else { return };
        let mut built = Built::new();
        let basic_raw = (spec.basic)();
        let advanced_raw = (spec.advanced)();
        let basic = built.sections(basic_raw, false);
        let advanced = built.sections(advanced_raw, true);
        self.built.borrow_mut().insert(page.to_owned(), built);
        self.out.send(Effect::Page(PageView { id: spec.id.clone(), title: spec.title.clone(), basic, advanced }));
        self.refresh(page, Status::Keep, &[]);
    }

    fn apply(&self, page: &str, id: ControlId, input: Input) -> super::controls::Res<()> {
        let Some(control) = self.control(page, id) else { return Ok(()) };
        match (control, input) {
            (Control::Toggle(c), Input::Bool(on)) => (c.set)(on),
            (Control::Choice(c), Input::Text(value)) => (c.set)(value),
            (Control::Slider(c), Input::Number(value)) => (c.set)(value),
            (Control::Text(c), Input::Text(text)) => (c.set)(text),
            (Control::Search(c), Input::Text(text)) => (c.set)(text),
            (Control::Items(c), Input::List(items)) => (c.set)(items),
            (Control::Arrangement(c), Input::Move(name, x, y)) => (c.r#move)(name, x, y),
            (Control::Arrangement(c), Input::Select(name)) => {
                if let Some(select) = &c.select {
                    select(name)
                } else {
                    Ok(())
                }
            }
            (Control::Gallery(c), Input::Text(value)) => (c.set)(value),
            _ => Ok(()),
        }
    }

    fn notify_leave(&self, page: &str) {
        if let Some(on_leave) = self.specs.iter().find(|s| s.id == page).and_then(|s| s.on_leave.as_ref()) {
            on_leave();
        }
    }

    fn shown(&self, page: &str, shown: bool) {
        if !shown {
            self.notify_leave(page);
        }
        let meters: Vec<Control> = {
            let mut built = self.built.borrow_mut();
            let Some(built) = built.get_mut(page) else { return };
            if built.shown == shown {
                return;
            }
            built.shown = shown;
            built.meters.iter().filter_map(|id| built.controls.get(id).cloned()).collect()
        };
        for meter in meters {
            if let Control::Meter(meter) = meter {
                if shown {
                    (meter.start)();
                } else {
                    (meter.stop)();
                    meter.level.set(0.0);
                }
            }
        }
    }

    /// Read every control of `page` and send what they read, after `message` (see [`Effect::Readings`]).
    fn refresh(&self, page: &str, message: Status, editing: &[ControlId]) {
        let order = match self.built.borrow().get(page) {
            Some(built) => built.order.clone(),
            None => return,
        };
        let readings: Vec<Reading> = order.into_iter().map(|id| (id, self.read(page, id, editing))).collect();
        let updated_items = if let Some(spec) = self.specs.iter().find(|s| s.id == page) {
            let mut hidden = HashSet::new();
            collect_hidden_ids(&readings, &mut hidden);
            let mut built_map = self.built.borrow_mut();
            built_map.get_mut(page).and_then(|built| {
                let items = built_search_items(spec, built, &hidden);
                if items == built.last_search_items {
                    None
                } else {
                    built.last_search_items.clone_from(&items);
                    Some(items)
                }
            })
        } else {
            None
        };
        self.out.send(Effect::Readings { page: page.to_owned(), message, readings });
        if let Some(items) = updated_items {
            self.out.send(Effect::PageSearchItems { page: page.to_owned(), items });
        }
    }

    fn read(&self, page: &str, id: ControlId, editing: &[ControlId]) -> Result<Value, String> {
        let Some(control) = self.control(page, id) else { return Err(String::new()) };
        let failed = |err: super::controls::SettingError| err.0;
        Ok(match control {
            Control::Toggle(c) => Value::Toggle((c.get)().map_err(failed)?),
            Control::Choice(c) => {
                let options = (c.options)().map_err(failed)?;
                let current = (c.get)().map_err(failed);
                Value::Choice { options, current }
            }
            Control::Slider(c) => match &c.shown {
                Some(shown) if !shown().map_err(failed)? => Value::Hidden,
                _ => Value::Slider((c.get)().map_err(failed)?),
            },
            Control::Text(c) => {
                Value::Text(if editing.contains(&id) { None } else { Some((c.get)().map_err(failed)?) })
            }
            Control::Search(c) => Value::Text(Some((c.get)().map_err(failed)?)),
            Control::Items(c) => {
                let items = (c.get)().map_err(failed)?;
                let mut described = Vec::with_capacity(items.len());
                for item in items {
                    let text = match &c.describe {
                        Some(describe) => describe(&item).map_err(failed)?,
                        None => item.clone(),
                    };
                    described.push((item, text));
                }
                Value::Items(described)
            }
            Control::Rows(c) => Value::Rows(self.rows(page, id, (c.rows)().map_err(failed)?)),
            Control::Info(c) => Value::Info((c.get)().map_err(failed)?),
            Control::Arrangement(c) => Value::Arrangement((c.screens)().map_err(failed)?),
            Control::Gallery(c) => Value::Gallery((c.state)().map_err(failed)?),
            Control::Group(c) => {
                let controls = (c.controls)().map_err(failed)?;
                return Ok(self.group(page, id, controls, editing));
            }
            Control::Action(_) | Control::Meter(_) => return Err(String::new()),
        })
    }

    /// A Rows control's rows, keeping the [`ActionId`] of every action whose row has a unique title in both the
    /// previous and current readings (replacing only its closure) and minting fresh IDs whenever a title is
    /// duplicated or its row count changes so a queued click can never hit a shifted or reordered sibling (`#362`).
    fn rows(&self, page: &str, id: ControlId, rows: Vec<super::controls::Row>) -> Vec<RowView> {
        let mut built = self.built.borrow_mut();
        let Some(built) = built.get_mut(page) else { return Vec::new() };
        let prev = built.rows.remove(&id);
        let mut old = prev.as_ref().map_or_default(|l| l.actions.clone());
        let prev_title_counts = prev.map_or_default(|l| l.title_counts);
        let mut new_title_counts: HashMap<String, usize> = HashMap::new();
        for row in &rows {
            *new_title_counts.entry(row.title.clone()).or_insert(0) += 1;
        }
        let mut kept = HashMap::new();
        let mut seen_titles: HashMap<String, usize> = HashMap::new();
        let views = rows
            .into_iter()
            .map(|row| {
                let row_occ = *seen_titles.entry(row.title.clone()).and_modify(|n| *n += 1).or_insert(0);
                let unique_stable = prev_title_counts.get(&row.title).copied() == Some(1)
                    && new_title_counts.get(&row.title).copied() == Some(1);
                let mut action_counts: HashMap<String, usize> = HashMap::new();
                let actions = row
                    .actions
                    .into_iter()
                    .map(|action| {
                        let act_occ = *action_counts.entry(action.label.clone()).and_modify(|n| *n += 1).or_insert(0);
                        let key = (row.title.clone(), row_occ, action.label.clone(), act_occ);
                        let number = if unique_stable {
                            old.remove(&key).unwrap_or_else(|| built.number())
                        } else {
                            built.number()
                        };
                        built.actions.insert(number, action.run);
                        kept.insert(key, number);
                        RowActionView {
                            id: number,
                            label: action.label,
                            text_hint: action.text_hint,
                            secret: action.secret,
                            destructive: action.destructive,
                        }
                    })
                    .collect();
                RowView { actions, title: row.title, detail: row.detail, icon: row.icon, app_icon: row.app_icon }
            })
            .collect();
        for removed in old.into_values() {
            built.actions.remove(&removed);
        }
        built.rows.insert(id, LiveRows { actions: kept, title_counts: new_title_counts });
        views
    }

    /// A Group's reading: keeps the [`ControlId`] of every child that stayed (same unique identity/label, description,
    /// and control shape) while replacing its underlying [`Control`] closure so recreated backend streams (e.g. App
    /// volumes) are never driven through stale closures, and renumbered or duplicate-label siblings never inherit a
    /// vanished sibling's [`ControlId`] (`#362`).
    fn group(&self, page: &str, id: ControlId, controls: Vec<Control>, editing: &[ControlId]) -> Value {
        let (rebuilt, children) = {
            let mut built = self.built.borrow_mut();
            let Some(built) = built.get_mut(page) else {
                return Value::Group { rebuilt: None, children: Vec::new(), problem: None };
            };
            let prev = built.groups.remove(&id);
            // The page shows a group's text for "nothing here" when it hears of the group, so the first reading always
            // counts as a change, also when it is empty.
            let mut structure_changed = prev.is_none();
            let prev =
                prev.unwrap_or(LiveGroup { by_key: HashMap::new(), children: Vec::new(), key_counts: HashMap::new() });
            let mut old_by_key = prev.by_key;
            let old_children = prev.children;
            let prev_key_counts = prev.key_counts;
            let mut new_key_counts: HashMap<GroupKey, usize> = HashMap::new();
            for control in &controls {
                *new_key_counts.entry(group_key(control)).or_insert(0) += 1;
            }

            let mut new_by_key: HashMap<GroupKey, LiveGroupChild> = HashMap::new();
            let mut views: Vec<ControlView> = Vec::with_capacity(controls.len());
            let mut new_children: Vec<ControlId> = Vec::with_capacity(controls.len());
            let mut reused_ids: HashSet<ControlId> = HashSet::new();

            for control in controls {
                let key = group_key(&control);
                let unique_stable =
                    prev_key_counts.get(&key).copied() == Some(1) && new_key_counts.get(&key).copied() == Some(1);
                let reusable = unique_stable
                    && old_by_key.get(&key).is_some_and(|existing| {
                        built
                            .controls
                            .get(&existing.id)
                            .is_some_and(|prev_ctrl| same_control_shape(prev_ctrl, &control))
                    });
                let (child_id, view) = if reusable && let Some(mut existing) = old_by_key.remove(&key) {
                    if existing.view.label != control.label() || existing.view.description != control.description() {
                        control.label().clone_into(&mut existing.view.label);
                        control.description().clone_into(&mut existing.view.description);
                        structure_changed = true;
                    }
                    built.controls.insert(existing.id, control);
                    reused_ids.insert(existing.id);
                    (existing.id, existing.view)
                } else {
                    structure_changed = true;
                    let view = built.add(control, false);
                    (view.id, view)
                };
                new_children.push(child_id);
                if new_key_counts.get(&key).copied() == Some(1) {
                    new_by_key.insert(key, LiveGroupChild { id: child_id, view: view.clone() });
                }
                views.push(view);
            }

            for old_id in &old_children {
                if !reused_ids.contains(old_id) {
                    structure_changed = true;
                    built.remove(*old_id);
                }
            }

            if new_children != old_children {
                structure_changed = true;
            }
            built.groups.insert(
                id,
                LiveGroup { by_key: new_by_key, children: new_children.clone(), key_counts: new_key_counts },
            );
            (structure_changed.then_some(views), new_children)
        };
        let mut read = Vec::new();
        let mut problem = None;
        for child in children {
            let Some(control) = self.control(page, child) else { continue };
            if !reads(&control) {
                continue;
            }
            match self.read(page, child, editing) {
                Ok(value) => read.push((child, value)),
                Err(err) => {
                    problem = Some(err);
                    break;
                }
            }
        }
        Value::Group { rebuilt, children: read, problem }
    }
}

/// Stable reconciliation key for a dynamic [`Control::Group`] child.
fn group_key(control: &Control) -> GroupKey {
    match control.key() {
        Some(key) => GroupKey::Identity(key.to_owned()),
        None => GroupKey::Label(control.label().to_owned()),
    }
}

/// Whether two [`Control`]s produce compatible GTK widgets (same static kind configuration, plus matching
/// label/description for unkeyed controls), so an existing widget and [`ControlId`] can be kept while its
/// closures — and, for keyed controls, its label/description — are refreshed in place.
fn same_control_shape(old: &Control, new: &Control) -> bool {
    let keyed_match = old.key().is_some() && old.key() == new.key();
    if !keyed_match && (old.label() != new.label() || old.description() != new.description()) {
        return false;
    }
    match (old, new) {
        (Control::Toggle(_), Control::Toggle(_))
        | (Control::Choice(_), Control::Choice(_))
        | (Control::Info(_), Control::Info(_))
        | (Control::Arrangement(_), Control::Arrangement(_))
        | (Control::Gallery(_), Control::Gallery(_)) => true,
        (Control::Slider(a), Control::Slider(b)) => {
            a.minimum.to_bits() == b.minimum.to_bits()
                && a.maximum.to_bits() == b.maximum.to_bits()
                && a.step.to_bits() == b.step.to_bits()
                && a.unit == b.unit
        }
        (Control::Text(a), Control::Text(b)) => {
            a.placeholder == b.placeholder
                && a.secret == b.secret
                && a.file_picker == b.file_picker
                && a.commit_on_blur == b.commit_on_blur
        }
        (Control::Search(a), Control::Search(b)) => a.placeholder == b.placeholder && a.pinned == b.pinned,
        (Control::Items(a), Control::Items(b)) => a.reorderable == b.reorderable,
        (Control::Rows(a), Control::Rows(b)) => a.empty == b.empty,
        (Control::Action(a), Control::Action(b)) => a.destructive == b.destructive,
        (Control::Group(a), Control::Group(b)) => a.empty == b.empty,
        // A Meter carries a live `Level` handle (`Rc<Cell<f64>>`): rebuild it so the timer reads the new handle.
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use futures_channel::mpsc;
    use neodesk_core::paths::XdgDirs;

    use super::{Desktop, Outbox, Registry};
    use crate::settings::controls::{PageSpec, Row, RowAction, Section, SettingError, build};
    use crate::settings::view::{Command, Effect, Input, Status, Value};

    fn test_dirs(tag: &str) -> XdgDirs {
        let root = std::env::temp_dir().join(format!("neodesk-settings-{tag}-{}", std::process::id()));
        XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            data_home: root.join("data"),
            runtime_dir: None,
        }
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<Effect>) -> Vec<Effect> {
        let mut out = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            out.push(eff);
        }
        out
    }

    #[test]
    fn evicted_page_rebuilds_and_emits_page_and_readings_again() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("rebuild"), out.clone());
        let spec = PageSpec {
            on_leave: None,
            id: "appearance".to_owned(),
            title: "Appearance".to_owned(),
            icon: "preferences-desktop-appearance-symbolic".to_owned(),
            basic: Rc::new(|| {
                vec![Section::new(
                    "General",
                    vec![build::toggle("Demo", Rc::new(|| Ok(true)), Rc::new(|_| Ok(())), "")],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);

        // First open builds page + emits readings.
        registry.handle(Command::Build("appearance".to_owned()));
        let first = drain(&mut rx);
        assert!(first.iter().any(|e| matches!(e, Effect::Page(v) if v.id == "appearance")));
        assert!(first.iter().any(|e| matches!(e, Effect::Readings { page, .. } if page == "appearance")));

        // Simulate idle eviction followed by reopening Settings: rebuilding the same page MUST emit fresh Page + Readings.
        registry.handle(Command::Build("appearance".to_owned()));
        let second = drain(&mut rx);
        assert!(
            second.iter().any(|e| matches!(e, Effect::Page(v) if v.id == "appearance")),
            "rebuilding an evicted page must emit Effect::Page"
        );
        assert!(
            second.iter().any(|e| matches!(e, Effect::Readings { page, .. } if page == "appearance")),
            "rebuilding an evicted page must emit Effect::Readings"
        );
    }

    fn extract_rows(effects: Vec<Effect>) -> Vec<crate::settings::view::RowView> {
        effects
            .into_iter()
            .find_map(|e| match e {
                Effect::Readings { readings, .. } => readings.into_iter().find_map(|(_, r)| match r {
                    Ok(Value::Rows(rows)) => Some(rows),
                    _ => None,
                }),
                _ => None,
            })
            .expect("rows reading")
    }

    #[test]
    fn rows_keep_stable_action_ids_and_refresh_closures() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("rows-stable"), out.clone());
        let round = Rc::new(Cell::new(0u32));
        let confirming = Rc::new(Cell::new(false));
        let invoked = Rc::new(RefCell::new(Vec::<String>::new()));

        let (g, conf, inv) = (Rc::clone(&round), Rc::clone(&confirming), Rc::clone(&invoked));
        let spec = PageSpec {
            on_leave: None,
            id: "apps".to_owned(),
            title: "Apps".to_owned(),
            icon: "application-x-executable-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (g, conf, inv) = (Rc::clone(&g), Rc::clone(&conf), Rc::clone(&inv));
                vec![Section::new(
                    "Apps",
                    vec![build::rows(
                        "Installed",
                        Rc::new(move || {
                            let cur = g.get() + 1;
                            g.set(cur);
                            let label = if conf.get() { "Really uninstall" } else { "Uninstall" };
                            let (inv1, inv2, inv3) = (Rc::clone(&inv), Rc::clone(&inv), Rc::clone(&inv));
                            Ok(vec![
                                Row::new(
                                    "Demo App",
                                    "first",
                                    vec![RowAction::new(label, move || {
                                        inv1.borrow_mut().push(format!("first-{cur}-{label}"));
                                        Ok(String::new())
                                    })],
                                    "",
                                ),
                                Row::new(
                                    "Helper App",
                                    "second",
                                    vec![RowAction::new("Open", move || {
                                        inv2.borrow_mut().push(format!("second-{cur}"));
                                        Ok(String::new())
                                    })],
                                    "",
                                ),
                                Row::new(
                                    "Other",
                                    "steady",
                                    vec![RowAction::new("Connect", move || {
                                        inv3.borrow_mut().push(format!("other-{cur}"));
                                        Ok(String::new())
                                    })],
                                    "",
                                ),
                            ])
                        }),
                        "None",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);

        registry.handle(Command::Build("apps".to_owned()));
        let r1 = extract_rows(drain(&mut rx));
        registry.handle(Command::Refresh { page: "apps".to_owned(), editing: Vec::new() });
        let r2 = extract_rows(drain(&mut rx));

        assert_eq!(r1, r2);
        let (uninstall_id, connect_id) = (r1[0].actions[0].id, r1[2].actions[0].id);

        // Clicking an unchanged ActionId executes the latest (generation 2) closure, not a stale one.
        registry.handle(Command::RowAction {
            page: "apps".to_owned(),
            action: connect_id,
            text: String::new(),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert_eq!(invoked.borrow().as_slice(), ["other-2"]);

        // Changing "Uninstall" -> "Really uninstall" mints a new ActionId and retires the old one.
        confirming.set(true);
        registry.handle(Command::Refresh { page: "apps".to_owned(), editing: Vec::new() });
        let r3 = extract_rows(drain(&mut rx));
        assert_ne!(r3[0].actions[0].id, uninstall_id);
        assert_eq!(r3[2].actions[0].id, connect_id);

        // Stale click for the retired "Uninstall" ActionId does NOT run "Really uninstall", and still answers with Readings.
        registry.handle(Command::RowAction {
            page: "apps".to_owned(),
            action: uninstall_id,
            text: String::new(),
            editing: Vec::new(),
        });
        assert!(drain(&mut rx).iter().any(|e| matches!(e, Effect::Readings { .. })));
        assert_eq!(invoked.borrow().as_slice(), ["other-2"]);
    }

    #[test]
    fn group_keeps_control_ids_and_replaces_stale_stream_closures() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("group-stable"), out.clone());
        let stream_gen = Rc::new(Cell::new(1u32));
        let include_second = Rc::new(Cell::new(false));
        let writes = Rc::new(RefCell::new(Vec::<(u32, f64)>::new()));

        let (sg, with_music, wr) = (Rc::clone(&stream_gen), Rc::clone(&include_second), Rc::clone(&writes));
        let spec = PageSpec {
            on_leave: None,
            id: "sound".to_owned(),
            title: "Sound".to_owned(),
            icon: "audio-speakers-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (sg, with_music, wr) = (Rc::clone(&sg), Rc::clone(&with_music), Rc::clone(&wr));
                vec![Section::new(
                    "Apps",
                    vec![build::group(
                        "App volumes",
                        Rc::new(move || {
                            let cur_stream = sg.get();
                            let w1 = Rc::clone(&wr);
                            let mut out = vec![build::slider(
                                "Firefox",
                                0.0,
                                100.0,
                                1.0,
                                Rc::new(move || Ok(f64::from(cur_stream * 10))),
                                Rc::new(move |v| {
                                    w1.borrow_mut().push((cur_stream, v));
                                    Ok(())
                                }),
                                "%",
                                "",
                            )];
                            if with_music.get() {
                                let w2 = Rc::clone(&wr);
                                out.push(build::slider(
                                    "Music",
                                    0.0,
                                    100.0,
                                    1.0,
                                    Rc::new(|| Ok(50.0)),
                                    Rc::new(move |v| {
                                        w2.borrow_mut().push((99, v));
                                        Ok(())
                                    }),
                                    "%",
                                    "",
                                ));
                            }
                            Ok(out)
                        }),
                        "No apps",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        let extract_group = |effects: Vec<Effect>| {
            effects
                .into_iter()
                .find_map(|e| match e {
                    Effect::Readings { readings, .. } => readings.into_iter().find_map(|(_, r)| match r {
                        Ok(Value::Group { rebuilt, children, .. }) => Some((rebuilt, children)),
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("group reading")
        };

        registry.handle(Command::Build("sound".to_owned()));
        let (rebuilt1, children1) = extract_group(drain(&mut rx));
        let firefox_id = rebuilt1.expect("initial build")[0].id;
        assert_eq!(children1.len(), 1);

        // Stream 1 ends and stream 2 starts with the exact same label ("Firefox").
        stream_gen.set(2);
        registry.handle(Command::Refresh { page: "sound".to_owned(), editing: Vec::new() });
        let (rebuilt2, children2) = extract_group(drain(&mut rx));
        assert!(rebuilt2.is_none(), "same label keeps widgets without rebuild");
        assert_eq!(children2[0].0, firefox_id);

        // Moving the slider under the kept ControlId MUST write to stream 2, not stale stream 1.
        registry.handle(Command::Set {
            page: "sound".to_owned(),
            control: firefox_id,
            input: Input::Number(75.0),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert_eq!(writes.borrow().as_slice(), [(2, 75.0)]);

        // Adding a sibling ("Music") rebuilds the list while keeping Firefox's ControlId intact.
        include_second.set(true);
        registry.handle(Command::Refresh { page: "sound".to_owned(), editing: Vec::new() });
        let (rebuilt3, _) = extract_group(drain(&mut rx));
        let views3 = rebuilt3.expect("added child");
        assert_eq!(views3.len(), 2);
        assert_eq!(views3[0].id, firefox_id);
        assert_ne!(views3[1].id, firefox_id);
    }

    #[test]
    fn an_empty_group_is_told_with_its_first_reading() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("empty-group"), out.clone());
        let spec = PageSpec {
            on_leave: None,
            id: "sound".to_owned(),
            title: "Sound".to_owned(),
            icon: "audio-volume-high-symbolic".to_owned(),
            basic: Rc::new(|| {
                vec![Section::new(
                    "Apps",
                    vec![build::group("App volumes", Rc::new(|| Ok(Vec::new())), "No app is playing sound", "")],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        let mut told = || {
            drain(&mut rx).into_iter().find_map(|effect| match effect {
                Effect::Readings { readings, .. } => readings.into_iter().find_map(|(_, reading)| match reading {
                    Ok(Value::Group { rebuilt, .. }) => Some(rebuilt.map(|views| views.len())),
                    _ => None,
                }),
                _ => None,
            })
        };

        registry.handle(Command::Build("sound".to_owned()));
        assert_eq!(told(), Some(Some(0)), "the page needs to hear of the empty group to show its text");
        registry.handle(Command::Refresh { page: "sound".to_owned(), editing: Vec::new() });
        assert_eq!(told(), Some(None), "and nothing changes with the next reading");
    }

    #[test]
    fn set_rereads_focused_text_field_when_saved_and_preserves_when_refused() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("text-reread"), out.clone());
        let stored = Rc::new(RefCell::new(String::new()));
        let s_get = Rc::clone(&stored);
        let s_set = Rc::clone(&stored);
        let spec = PageSpec {
            on_leave: None,
            id: "network".to_owned(),
            title: "Network".to_owned(),
            icon: "network-wireless-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (g, s) = (Rc::clone(&s_get), Rc::clone(&s_set));
                vec![Section::new(
                    "Ad blocker",
                    vec![build::text(
                        "Allow a site",
                        Rc::new(move || Ok(g.borrow().clone())),
                        Rc::new(move |val| {
                            if val.contains(' ') {
                                return Err(SettingError("not a web address".to_owned()));
                            }
                            s.borrow_mut().clear();
                            Ok(())
                        }),
                        "example.com",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        registry.handle(Command::Build("network".to_owned()));
        let init = drain(&mut rx);
        let field_id = init
            .into_iter()
            .find_map(|e| match e {
                Effect::Page(v) => Some(v.basic[0].controls[0].id),
                _ => None,
            })
            .expect("field id");

        // Refused save keeps `Value::Text(None)` so typed text stays for editing.
        registry.handle(Command::Set {
            page: "network".to_owned(),
            control: field_id,
            input: Input::Text("x y".to_owned()),
            editing: vec![field_id],
        });
        let refused = drain(&mut rx);
        let refused_val = refused.into_iter().find_map(|e| match e {
            Effect::Readings { readings, .. } => readings.into_iter().find_map(|(id, r)| {
                (id == field_id).then(|| match r {
                    Ok(Value::Text(v)) => v,
                    _ => panic!("expected text value"),
                })
            }),
            _ => None,
        });
        assert_eq!(refused_val, Some(None));

        // Successful save re-reads the field (`Value::Text(Some(""))`) even while focused.
        registry.handle(Command::Set {
            page: "network".to_owned(),
            control: field_id,
            input: Input::Text("shop.example.com".to_owned()),
            editing: vec![field_id],
        });
        let saved = drain(&mut rx);
        let saved_val = saved.into_iter().find_map(|e| match e {
            Effect::Readings { readings, .. } => readings.into_iter().find_map(|(id, r)| {
                (id == field_id).then(|| match r {
                    Ok(Value::Text(v)) => v,
                    _ => panic!("expected text value"),
                })
            }),
            _ => None,
        });
        assert_eq!(saved_val, Some(Some(String::new())));
    }

    #[test]
    fn duplicate_title_rows_retire_old_action_ids_on_removal_and_reorder() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("dup-rows"), out.clone());
        let items: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(vec!["A", "B"]));
        let removed: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let items_ref = Rc::clone(&items);
        let removed_ref = Rc::clone(&removed);
        let spec = PageSpec {
            on_leave: None,
            id: "vpn".to_owned(),
            title: "VPN".to_owned(),
            icon: "network-vpn-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (items, removed) = (Rc::clone(&items_ref), Rc::clone(&removed_ref));
                vec![Section::new(
                    "VPNs",
                    vec![build::rows(
                        "VPNs",
                        Rc::new(move || {
                            let list = items.borrow().clone();
                            let mut out = Vec::new();
                            for id in list {
                                let (items_c, rem_c) = (Rc::clone(&items), Rc::clone(&removed));
                                out.push(Row::new(
                                    "Backup",
                                    "",
                                    vec![RowAction::new("Remove", move || {
                                        items_c.borrow_mut().retain(|x| *x != id);
                                        rem_c.borrow_mut().push(id);
                                        Ok(String::new())
                                    })],
                                    "",
                                ));
                            }
                            Ok(out)
                        }),
                        "None",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        registry.handle(Command::Build("vpn".to_owned()));
        let rows1 = extract_rows(drain(&mut rx));
        let first_remove_id = rows1[0].actions[0].id;
        let second_remove_id = rows1[1].actions[0].id;
        assert_ne!(first_remove_id, second_remove_id);

        // First press removes A; surviving "Backup" (B) MUST get a brand-new ActionId so a stale second press on
        // `first_remove_id` is retired instead of deleting B.
        registry.handle(Command::RowAction {
            page: "vpn".to_owned(),
            action: first_remove_id,
            text: String::new(),
            editing: Vec::new(),
        });
        let rows2 = extract_rows(drain(&mut rx));
        assert_eq!(rows2.len(), 1);
        assert_ne!(rows2[0].actions[0].id, first_remove_id);
        assert_ne!(rows2[0].actions[0].id, second_remove_id);

        // Stale second press on `first_remove_id` is dropped cleanly; B stays intact.
        registry.handle(Command::RowAction {
            page: "vpn".to_owned(),
            action: first_remove_id,
            text: String::new(),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert_eq!(removed.borrow().as_slice(), ["A"]);
        assert_eq!(items.borrow().as_slice(), ["B"]);
    }

    #[test]
    fn duplicate_label_group_children_retire_control_ids_on_reorder() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("dup-group"), out.clone());
        let order: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(vec!["card-1", "card-2"]));
        let written: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let (order_ref, written_ref) = (Rc::clone(&order), Rc::clone(&written));
        let spec = PageSpec {
            on_leave: None,
            id: "sound".to_owned(),
            title: "Sound".to_owned(),
            icon: "audio-speakers-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (order, written) = (Rc::clone(&order_ref), Rc::clone(&written_ref));
                vec![Section::new(
                    "Hardware",
                    vec![build::group(
                        "Profiles",
                        Rc::new(move || {
                            let cards = order.borrow().clone();
                            let mut controls = Vec::new();
                            for card in cards {
                                let written_c = Rc::clone(&written);
                                controls.push(build::slider(
                                    "USB Audio",
                                    0.0,
                                    100.0,
                                    1.0,
                                    Rc::new(|| Ok(50.0)),
                                    Rc::new(move |_| {
                                        written_c.borrow_mut().push(card);
                                        Ok(())
                                    }),
                                    "%",
                                    "",
                                ));
                            }
                            Ok(controls)
                        }),
                        "No devices",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        let extract_ids = |effects: Vec<Effect>| {
            effects
                .into_iter()
                .find_map(|e| match e {
                    Effect::Readings { readings, .. } => readings.into_iter().find_map(|(_, r)| match r {
                        Ok(Value::Group { rebuilt, .. }) => {
                            rebuilt.map(|views| views.into_iter().map(|v| v.id).collect::<Vec<_>>())
                        }
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("group views")
        };

        registry.handle(Command::Build("sound".to_owned()));
        let ids1 = extract_ids(drain(&mut rx));
        assert_eq!(ids1.len(), 2);

        // Reorder two identically labeled group children ("USB Audio"): both old ControlIds must retire so a
        // queued Set for card-1 cannot silently mutate card-2.
        order.borrow_mut().reverse();
        registry.handle(Command::Refresh { page: "sound".to_owned(), editing: Vec::new() });
        let ids2 = extract_ids(drain(&mut rx));
        assert_eq!(ids2.len(), 2);
        assert_ne!(ids2[0], ids1[0]);
        assert_ne!(ids2[1], ids1[1]);

        // Stale Set on old card-1 ControlId is ignored cleanly.
        registry.handle(Command::Set {
            page: "sound".to_owned(),
            control: ids1[0],
            input: Input::Number(75.0),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert_eq!(written.borrow().as_slice(), Vec::<&str>::new());
    }

    #[test]
    fn renumbered_stream_controls_retire_vanished_control_id() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let desktop = Desktop::new(test_dirs("renumbered-streams"), out.clone());
        let streams: Rc<RefCell<Vec<i64>>> = Rc::new(RefCell::new(vec![10, 20, 30]));
        let written: Rc<RefCell<Vec<i64>>> = Rc::new(RefCell::new(Vec::new()));
        let (streams_ref, written_ref) = (Rc::clone(&streams), Rc::clone(&written));
        let spec = PageSpec {
            on_leave: None,
            id: "sound".to_owned(),
            title: "Sound".to_owned(),
            icon: "audio-speakers-symbolic".to_owned(),
            basic: Rc::new(move || {
                let (streams, written) = (Rc::clone(&streams_ref), Rc::clone(&written_ref));
                vec![Section::new(
                    "Apps",
                    vec![build::group(
                        "App volumes",
                        Rc::new(move || {
                            let current = streams.borrow().clone();
                            let controls = current
                                .into_iter()
                                .enumerate()
                                .map(|(idx, stream_id)| {
                                    let written_c = Rc::clone(&written);
                                    let label = format!("Firefox {}", idx + 1);
                                    build::slider(
                                        &label,
                                        0.0,
                                        100.0,
                                        1.0,
                                        Rc::new(|| Ok(50.0)),
                                        Rc::new(move |_| {
                                            written_c.borrow_mut().push(stream_id);
                                            Ok(())
                                        }),
                                        " %",
                                        "",
                                    )
                                    .with_key(format!("stream:{stream_id}:volume"))
                                })
                                .collect();
                            Ok(controls)
                        }),
                        "No app is playing sound",
                        "",
                    )],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        let extract_views = |effects: &[Effect]| {
            effects
                .iter()
                .find_map(|e| match e {
                    Effect::Readings { readings, .. } => readings.iter().find_map(|(_, r)| match r {
                        Ok(Value::Group { rebuilt, .. }) => rebuilt.clone(),
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("group views")
        };

        registry.handle(Command::Build("sound".to_owned()));
        let ids1: Vec<_> = extract_views(&drain(&mut rx)).iter().map(|v| v.id).collect();
        assert_eq!(ids1.len(), 3);

        // Stream 10 vanishes; streams 20 and 30 renumber to "Firefox 1"/"Firefox 2" while keeping their ControlIds.
        streams.borrow_mut().remove(0);
        registry.handle(Command::Refresh { page: "sound".to_owned(), editing: Vec::new() });
        let effects2 = drain(&mut rx);
        let views2 = extract_views(&effects2);
        assert_eq!(views2.iter().map(|v| v.id).collect::<Vec<_>>(), vec![ids1[1], ids1[2]]);
        assert_eq!(views2.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(), vec!["Firefox 1", "Firefox 2"]);
        let search_labels: Vec<String> = effects2
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::PageSearchItems { items, .. } => Some(items.iter().map(|i| i.label.clone()).collect()),
                _ => None,
            })
            .expect("updated search items");
        assert!(search_labels.contains(&"Firefox 1".to_owned()) && search_labels.contains(&"Firefox 2".to_owned()));
        assert!(!search_labels.contains(&"Firefox 3".to_owned()));

        // A queued Set targeting vanished stream 10's old ControlId must be dropped, never mutating stream 20.
        registry.handle(Command::Set {
            page: "sound".to_owned(),
            control: ids1[0],
            input: Input::Number(25.0),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert!(written.borrow().is_empty());

        // Subsequent Set on stream 20's preserved ControlId still mutates stream 20 (never stream 30).
        registry.handle(Command::Set {
            page: "sound".to_owned(),
            control: ids1[1],
            input: Input::Number(60.0),
            editing: Vec::new(),
        });
        let _ = drain(&mut rx);
        assert_eq!(written.borrow().as_slice(), &[20]);
    }

    #[test]
    fn command_index_collects_basic_and_advanced_setting_rows() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let root = std::env::temp_dir().join("neodesk-settings-index-test");
        let dirs = XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            data_home: root.join("data"),
            runtime_dir: None,
        };
        let desktop = Desktop::new(dirs, out.clone());
        let spec = PageSpec {
            on_leave: None,
            id: "display".to_owned(),
            title: "Display".to_owned(),
            icon: "video-display-symbolic".to_owned(),
            basic: Rc::new(|| {
                vec![Section::new(
                    "Display settings",
                    vec![build::toggle("Night light", Rc::new(|| Ok(false)), Rc::new(|_| Ok(())), "Warm colors")],
                )]
            }),
            advanced: Rc::new(|| {
                vec![Section::new(
                    "Night light schedule",
                    vec![build::toggle("Follow schedule", Rc::new(|| Ok(false)), Rc::new(|_| Ok(())), "By clock")],
                )]
            }),
        };
        let registry = Registry::new(desktop, vec![spec], out);
        registry.handle(Command::Index);
        let mut indexed = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            if let Effect::SearchIndex(items) = eff {
                indexed = items;
            }
        }
        assert_eq!(indexed.len(), 2);
        assert_eq!(indexed[0].label, "Night light");
        assert_eq!(indexed[0].description, "Warm colors");
        assert!(!indexed[0].advanced);
        assert_eq!(indexed[1].label, "Follow schedule");
        assert_eq!(indexed[1].section, "Night light schedule");
        assert!(indexed[1].advanced);
    }

    #[test]
    fn search_index_tracks_conditional_visibility_and_live_group_children() {
        use std::cell::Cell;

        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let root = std::env::temp_dir().join("neodesk-settings-live-index-test");
        let dirs = XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            data_home: root.join("data"),
            runtime_dir: None,
        };
        let desktop = Desktop::new(dirs, out.clone());
        let has_backlight = Rc::new(Cell::new(false));
        let vpn_selected = Rc::new(Cell::new(false));
        let hb_flag = Rc::clone(&has_backlight);
        let vpn_flag = Rc::clone(&vpn_selected);

        let spec = PageSpec {
            on_leave: None,
            id: "network".to_owned(),
            title: "Network".to_owned(),
            icon: "network-wired-symbolic".to_owned(),
            basic: Rc::new(move || {
                let hb = Rc::clone(&hb_flag);
                let vpn = Rc::clone(&vpn_flag);
                let mut brightness = build::slider(
                    "Brightness",
                    0.0,
                    100.0,
                    1.0,
                    Rc::new(|| Ok(50.0)),
                    Rc::new(|_| Ok(())),
                    "%",
                    "Backlight level",
                );
                if let super::Control::Slider(ref mut slider) = brightness {
                    slider.shown = Some(Rc::new(move || Ok(hb.get())));
                }
                vec![Section::new(
                    "Connections",
                    vec![
                        brightness,
                        build::group(
                            "VPN setup",
                            Rc::new(move || {
                                if vpn.get() {
                                    Ok(vec![build::text(
                                        "Server / Gateway",
                                        Rc::new(|| Ok(String::new())),
                                        Rc::new(|_| Ok(())),
                                        "vpn.example.com",
                                        "VPN endpoint",
                                    )])
                                } else {
                                    Ok(Vec::new())
                                }
                            }),
                            "",
                            "Configure VPN",
                        ),
                    ],
                )]
            }),
            advanced: Rc::new(Vec::new),
        };

        let registry = Registry::new(desktop, vec![spec], out);

        // Initial index excludes hidden Brightness and empty group children.
        registry.handle(Command::Index);
        let mut indexed = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            if let Effect::SearchIndex(items) = eff {
                indexed = items;
            }
        }
        assert!(indexed.iter().all(|i| i.label != "Brightness"));
        assert!(indexed.iter().all(|i| i.label != "Server / Gateway"));

        // Building the page refreshes and keeps Brightness excluded while hidden.
        registry.handle(Command::Build("network".to_owned()));
        let mut page_items = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            if let Effect::PageSearchItems { items, .. } = eff {
                page_items = items;
            }
        }
        assert!(page_items.iter().all(|i| i.label != "Brightness"));
        assert!(page_items.iter().all(|i| i.label != "Server / Gateway"));

        // Enabling backlight + VPN fields and refreshing emits updated search items containing both.
        has_backlight.set(true);
        vpn_selected.set(true);
        registry.handle(Command::Refresh { page: "network".to_owned(), editing: Vec::new() });
        while let Ok(eff) = rx.try_recv() {
            if let Effect::PageSearchItems { items, .. } = eff {
                page_items = items;
            }
        }
        assert!(page_items.iter().any(|i| i.label == "Brightness"));
        assert!(page_items.iter().any(|i| i.label == "Server / Gateway"));
    }

    #[test]
    fn shown_false_and_disarm_invoke_on_leave_and_clear_banner() {
        use std::cell::Cell;

        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let root = std::env::temp_dir().join("neodesk-settings-disarm-test");
        let dirs = XdgDirs {
            home: root.clone(),
            config_home: root.join("config"),
            cache_home: root.join("cache"),
            state_home: root.join("state"),
            data_home: root.join("data"),
            runtime_dir: None,
        };
        let desktop = Desktop::new(dirs, out.clone());
        let armed = Rc::new(Cell::new(true));
        let armed_leave = Rc::clone(&armed);
        let armed_read = Rc::clone(&armed);
        let spec = PageSpec::basic_only("installed-apps", "Installed apps", "view-app-grid-symbolic", move || {
            let armed_read = Rc::clone(&armed_read);
            vec![Section::new(
                "Apps",
                vec![build::info(
                    "State",
                    Rc::new(move || Ok(if armed_read.get() { "armed".to_owned() } else { "idle".to_owned() })),
                )],
            )]
        })
        .with_on_leave(move || armed_leave.set(false));

        let registry = Registry::new(desktop, vec![spec], out);
        registry.handle(Command::Build("installed-apps".to_owned()));
        // Build calls shown(false) before inserting, so re-arm after initial build.
        armed.set(true);
        registry.handle(Command::Shown { page: "installed-apps".to_owned(), shown: true });
        assert!(armed.get());

        // Leaving the page (Settings closed or switched away) disarms immediately.
        registry.handle(Command::Shown { page: "installed-apps".to_owned(), shown: false });
        assert!(!armed.get(), "Command::Shown(false) must invoke PageSpec::on_leave");

        // Command::Disarm invokes on_leave and refreshes with Status::Set(None) to hide the banner.
        armed.set(true);
        while rx.try_recv().is_ok() {}
        registry.handle(Command::Disarm { page: "installed-apps".to_owned(), editing: Vec::new() });
        assert!(!armed.get(), "Command::Disarm must invoke PageSpec::on_leave");
        let mut saw_clear = false;
        while let Ok(eff) = rx.try_recv() {
            if let Effect::Readings { page, message, .. } = eff
                && page == "installed-apps"
                && message == Status::Set(None)
            {
                saw_clear = true;
            }
        }
        assert!(saw_clear, "Command::Disarm must emit Readings with Status::Set(None)");
    }
}
