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
use std::collections::HashMap;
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

/// A Rows control's live actions.
struct LiveRows {
    actions: Vec<ActionId>,
}

/// A Group control's children as shown.
struct LiveGroup {
    labels: Vec<String>,
    children: Vec<ControlId>,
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
            Control::Items(c) => Kind::Items { reorderable: c.reorderable },
            Control::Rows(c) => Kind::Rows { empty: c.empty.clone() },
            Control::Action(c) => Kind::Action { destructive: c.destructive },
            Control::Info(_) => Kind::Info,
            Control::Meter(c) => {
                self.meters.push(id);
                Kind::Meter { level: c.level.clone() }
            }
            Control::Group(c) => {
                self.groups.insert(id, LiveGroup { labels: Vec::new(), children: Vec::new() });
                Kind::Group { empty: c.empty.clone() }
            }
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
            for action in rows.actions {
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

fn collect_hidden_ids(readings: &[Reading], hidden: &mut std::collections::HashSet<ControlId>) {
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

fn built_search_items(
    spec: &PageSpec,
    built: &Built,
    hidden: &std::collections::HashSet<ControlId>,
) -> Vec<SearchItem> {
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
    hidden: &std::collections::HashSet<ControlId>,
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
            let mut hidden = std::collections::HashSet::new();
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

    /// A Rows control's rows, their actions numbered (the previous reading's actions are forgotten).
    fn rows(&self, page: &str, id: ControlId, rows: Vec<super::controls::Row>) -> Vec<RowView> {
        let mut built = self.built.borrow_mut();
        let Some(built) = built.get_mut(page) else { return Vec::new() };
        if let Some(old) = built.rows.remove(&id) {
            for action in old.actions {
                built.actions.remove(&action);
            }
        }
        let mut live = LiveRows { actions: Vec::new() };
        let views = rows
            .into_iter()
            .map(|row| RowView {
                actions: row
                    .actions
                    .into_iter()
                    .map(|action| {
                        let number = built.number();
                        built.actions.insert(number, action.run);
                        live.actions.push(number);
                        RowActionView {
                            id: number,
                            label: action.label,
                            text_hint: action.text_hint,
                            secret: action.secret,
                            destructive: action.destructive,
                        }
                    })
                    .collect(),
                title: row.title,
                detail: row.detail,
                icon: row.icon,
                app_icon: row.app_icon,
            })
            .collect();
        built.rows.insert(id, live);
        views
    }

    /// A Group's reading: rebuilt only when the set of labels changed (so a slider being dragged survives), then
    /// each child read in order until one fails, as the Python group refreshed its own refreshers.
    fn group(&self, page: &str, id: ControlId, controls: Vec<Control>, editing: &[ControlId]) -> Value {
        let labels: Vec<String> = controls.iter().map(|c| c.label().to_owned()).collect();
        let (rebuilt, children) = {
            let mut built = self.built.borrow_mut();
            let Some(built) = built.get_mut(page) else {
                return Value::Group { rebuilt: None, children: Vec::new(), problem: None };
            };
            let same = built.groups.get(&id).is_some_and(|g| g.labels == labels);
            if same {
                (None, built.groups.get(&id).map_or_default(|g| g.children.clone()))
            } else {
                let old = built.groups.get(&id).map_or_default(|g| g.children.clone());
                for child in old {
                    built.remove(child);
                }
                let views: Vec<ControlView> = controls.into_iter().map(|c| built.add(c, false)).collect();
                let children: Vec<ControlId> = views.iter().map(|v| v.id).collect();
                built.groups.insert(id, LiveGroup { labels, children: children.clone() });
                (Some(views), children)
            }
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

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use futures_channel::mpsc;
    use neodesk_core::paths::XdgDirs;

    use super::{Desktop, Outbox, Registry};
    use crate::settings::controls::{PageSpec, Section, build};
    use crate::settings::view::{Command, Effect, Status};

    #[test]
    fn evicted_page_rebuilds_and_emits_page_and_readings_again() {
        let (tx, mut rx) = mpsc::unbounded();
        let out = Outbox::new(tx);
        let root = std::env::temp_dir().join("neodesk-settings-rebuild-test");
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
            on_leave: None,
        };
        let registry = Registry::new(desktop, vec![spec], out);

        // First open builds page + emits readings.
        registry.handle(Command::Build("appearance".to_owned()));
        let mut first = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            first.push(eff);
        }
        assert!(first.iter().any(|e| matches!(e, Effect::Page(v) if v.id == "appearance")));
        assert!(first.iter().any(|e| matches!(e, Effect::Readings { page, .. } if page == "appearance")));

        // Simulate idle eviction followed by reopening Settings: rebuilding the same page MUST emit fresh Page + Readings.
        registry.handle(Command::Build("appearance".to_owned()));
        let mut second = Vec::new();
        while let Ok(eff) = rx.try_recv() {
            second.push(eff);
        }
        assert!(
            second.iter().any(|e| matches!(e, Effect::Page(v) if v.id == "appearance")),
            "rebuilding an evicted page must emit Effect::Page"
        );
        assert!(
            second.iter().any(|e| matches!(e, Effect::Readings { page, .. } if page == "appearance")),
            "rebuilding an evicted page must emit Effect::Readings"
        );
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
            on_leave: None,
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
            on_leave: None,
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
