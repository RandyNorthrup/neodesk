// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The launcher surface: a glass search pill a fifth of the way down the screen that grows results as you type.
//!
//! Enter opens the selection with its default app; Ctrl+Enter shows a file in the file manager or copies a link;
//! Up/Down/Tab move the selection; Esc clears the search, then closes; a click outside closes. Suggestions are
//! fetched (with libsoup, off the main loop) after a pause in typing and never move the selection.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;
use gtk::prelude::*;
use neodesk_core::compositor::{Backend as _, Window as CompositorWindow};
use neodesk_core::config::SearchConfig;
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;
use neodesk_core::restrictions::AccountRestrictions;
use soup::prelude::*;

use super::calculator;
use super::convert;
use super::ranking::{self, Kind, Row, Sources};
use super::web::{self, Websites};
use crate::apps::{Apps, Snapshot};
use crate::state::{self, USAGE_FILE, Usage};
use crate::trace;
use crate::ui::{a11y, overlay::Overlay, style};
use neodesk_services::compositor::Outputs;

/// The pill's width.
pub const WIDTH_PX: i32 = 680;
/// The pill's top is this far down the screen.
pub const TOP_FRACTION: f64 = 0.22;
const FALLBACK_SCREEN_HEIGHT: i64 = 800;
/// The pill keeps this far above the screen's bottom edge (the dock's resting orb is there).
const BOTTOM_ROOM_PX: i32 = 120;
/// The results' scroller is never capped lower than this.
const MIN_RESULTS_PX: i32 = 200;
const ICON_PX: i32 = 32;
const CALC_ICON_PX: i32 = 40;
/// Suggestions are asked for after this pause in typing.
pub const SUGGEST_DELAY: Duration = Duration::from_millis(150);
const PLACEHOLDER: &str = "Search apps, files, folders and the web";
const HINT: &str = "⏎ open    ctrl+⏎ show in folder / copy link    esc close";
/// The launcher's own styling, above the theme stylesheet.
pub const CSS: &str = "
.launcher-pill { border-radius: 30px; }
.launcher-pill.expanded { border-radius: 24px; }
.launcher-search { padding: 4px 22px; }
entry.launcher-entry { background: none; border: none; box-shadow: none; outline: none; font-size: 17pt;
                       min-height: 52px; padding: 0 0 0 12px; }
.launcher-results { padding: 8px 10px 6px 10px; }
.launcher-section { font-weight: bold; font-size: 8.5pt; letter-spacing: 1px; margin: 10px 12px 4px 12px; }
.launcher-row { padding: 6px 12px; border-radius: 12px; border: 1px solid transparent; }
.launcher-row:hover { background: rgba(255, 255, 255, 0.07); }
.launcher-row.selected { background: rgba(255, 255, 255, 0.16); border-color: rgba(255, 255, 255, 0.25); }
.launcher-title { font-size: 11pt; }
.launcher-detail, .launcher-kind, .launcher-hint { font-size: 9pt; opacity: 0.75; }
.launcher-hint { margin: 6px 12px 0 12px; padding-top: 6px; border-top: 1px solid rgba(255, 255, 255, 0.12); }
.launcher-calc .launcher-title { font-size: 20pt; font-weight: bold; }
";

/// Opens a chosen row (`true`: reveal or copy instead).
pub type Opener = Rc<dyn Fn(&Row, bool)>;
/// Runs a built-in launcher quick action (`"emoji"`, `"colour-picker"`, `"clipboard"`, `"overview"`, `"snap"`, …).
pub type ActionRunner = Rc<dyn Fn(&str)>;

struct State {
    settings: SearchConfig,
    rows: Vec<(gtk::Box, Row)>,
    selected: Option<usize>,
    suggested: HashMap<String, Vec<String>>,
    suggest_source: Option<glib::SourceId>,
    /// The installed apps, as last taken from the shared list.
    apps: Rc<Snapshot>,
    /// Open windows snapshotted when the launcher opens.
    windows: Vec<CompositorWindow>,
    websites: Option<Rc<Websites>>,
    /// The files `websites` were read from: read again only when they change.
    websites_stamp: Option<web::Stamp>,
    websites_wanted: u64,
    favicons: HashMap<String, Option<gio::Icon>>,
}

struct Inner {
    dirs: XdgDirs,
    /// The compositor's outputs, kept current from its events (the focused one places the pill).
    outputs: Option<Outputs>,
    opener: RefCell<Option<Opener>>,
    action_runner: RefCell<Option<ActionRunner>>,
    surface: Overlay,
    pill: gtk::Box,
    entry: gtk::Entry,
    list: gtk::Box,
    scroller: gtk::ScrolledWindow,
    results_box: gtk::Box,
    /// How tall the whole pill may be on the screen it opened on.
    room: Cell<i32>,
    /// The pill's height less the results' scroller (the search row, the hint, paddings), measured once per opening.
    chrome: Cell<Option<i32>>,
    usage: RefCell<Usage>,
    session: soup::Session,
    state: RefCell<State>,
    apps: Apps,
    _provider: gtk::CssProvider,
}

/// Owns the launcher overlay; [`Launcher::toggle`] opens it (optionally with a query) or closes it.
#[derive(Clone)]
pub struct Launcher {
    inner: Rc<Inner>,
}

impl Launcher {
    /// Build the surface (hidden); `compositor` says how tall the focused screen is.
    #[must_use]
    pub fn new(dirs: XdgDirs, settings: SearchConfig, outputs: Option<Outputs>, apps: Apps) -> Self {
        let provider = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let surface = Overlay::new("neodesk-launcher", "Launcher", false);
        let pill = gtk::Box::builder().orientation(gtk::Orientation::Vertical).width_request(WIDTH_PX).build();
        pill.add_css_class("neodesk-glass");
        pill.add_css_class("launcher-pill");
        let search = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        search.add_css_class("launcher-search");
        search.append(&gtk::Image::builder().icon_name("system-search-symbolic").pixel_size(24).build());
        let entry = gtk::Entry::builder().placeholder_text(PLACEHOLDER).hexpand(true).build();
        entry.add_css_class("launcher-entry");
        a11y::name(&entry, "Search", None);
        search.append(&entry);
        pill.append(&search);
        // A list of named items for screen readers (each row says what it shows); the reference's rows were plain
        // boxes, whose names GTK does not pass on.
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::List)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        let hint = gtk::Label::builder().label(HINT).xalign(0.0).build();
        hint.add_css_class("launcher-hint");
        let results_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).visible(false).build();
        results_box.add_css_class("launcher-results");
        results_box.append(&scroller);
        results_box.append(&hint);
        pill.append(&results_box);
        surface.set_child(&pill);
        let session = soup::Session::builder()
            .user_agent(web::USER_AGENT)
            .timeout(u32::try_from(web::SUGGEST_TIMEOUT.as_secs()).unwrap_or(2))
            .build();
        let usage = Usage::new(dirs.state_dir().join(USAGE_FILE));
        let inner = Rc::new(Inner {
            dirs,
            outputs,
            opener: RefCell::new(None),
            action_runner: RefCell::new(None),
            surface,
            pill,
            entry,
            list,
            scroller,
            results_box,
            room: Cell::new(0),
            chrome: Cell::new(None),
            usage: RefCell::new(usage),
            session,
            state: RefCell::new(State {
                settings,
                rows: Vec::new(),
                selected: None,
                suggested: HashMap::new(),
                suggest_source: None,
                apps: Rc::default(),
                windows: Vec::new(),
                websites: None,
                websites_stamp: None,
                websites_wanted: 0,
                favicons: HashMap::new(),
            }),
            apps,
            _provider: provider,
        });
        let launcher = Self { inner };
        launcher.connect();
        launcher
    }

    /// Cap the results' scroller so that the whole pill, not only its results, keeps [`BOTTOM_ROOM_PX`] clear.
    ///
    /// (The cap was the room left under the pill's top, as if the results were all of it: the search row, the hint
    /// and the paddings, about 90 px, then reached over the dock's orb.)
    fn fit_results(&self) {
        let inner = &self.inner;
        let chrome = inner.chrome.get().unwrap_or_else(|| {
            let whole = inner.pill.measure(gtk::Orientation::Vertical, -1).1;
            let chrome = whole - inner.scroller.measure(gtk::Orientation::Vertical, -1).1;
            inner.chrome.set(Some(chrome));
            chrome
        });
        inner.scroller.set_max_content_height(MIN_RESULTS_PX.max(inner.room.get() - chrome));
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    fn connect(&self) {
        let weak = self.weak();
        self.inner.entry.connect_changed(move |_| Self::with(&weak, |l| l.refresh(false)));
        let weak = self.weak();
        self.inner.entry.connect_activate(move |_| Self::with(&weak, |l| l.activate(false)));
        let keys = gtk::EventControllerKey::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let weak = self.weak();
        keys.connect_key_pressed(move |_, keyval, _, state| {
            let mut handled = false;
            Self::with(&weak, |l| handled = l.key_pressed(keyval, state));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.inner.surface.window().add_controller(keys);
        let weak = self.weak();
        self.inner.surface.set_on_closed(move || Self::with(&weak, Self::closed));
    }

    /// Open rows with `opener` instead of the desktop's defaults.
    pub fn set_opener(&self, opener: Opener) {
        self.inner.opener.replace(Some(opener));
    }

    /// The layer surface.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.surface.window()
    }

    /// Whether the launcher is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.surface.is_open()
    }

    /// Use new search settings.
    pub fn set_settings(&self, settings: SearchConfig) {
        let mut state = self.inner.state.borrow_mut();
        if state.settings.browsers != settings.browsers || !settings.browser_history {
            state.websites = None; // other browsers, or none: what was read does not apply
            state.websites_stamp = None;
            state.websites_wanted += 1;
        }
        state.settings = settings;
    }

    /// Install a handler for built-in quick actions (resident overlays open with zero subprocess latency).
    pub fn set_action_runner(&self, runner: ActionRunner) {
        self.inner.action_runner.replace(Some(runner));
    }

    /// Enable or disable subtle open micro-animation (`animations = "full"`).
    pub fn set_animated(&self, animated: bool) {
        self.inner.surface.set_animated(animated);
    }

    /// Get the surface ready at start-up, so that the first opening is not its first sight by GTK.
    ///
    /// Measured on the first opening after start: showing the surface took 10 to 14 ms (creating it, its styles,
    /// the accessibility objects of every widget) against 0.9 ms later, and reading this machine's apps 30 ms. The
    /// surface is created here, its content styled and measured without showing it, and the apps read.
    pub fn prepare(&self) {
        self.take_apps();
        WidgetExt::realize(self.inner.surface.window());
        let _ = self.inner.pill.measure(gtk::Orientation::Vertical, WIDTH_PX);
    }

    /// Take the latest installed apps (read off the main loop when they change; reading them here cost ~30 ms).
    fn take_apps(&self) {
        let current = self.inner.apps.current();
        let mut state = self.inner.state.borrow_mut();
        if !Rc::ptr_eq(&state.apps, &current) {
            state.apps = current;
            drop(state);
            trace::mark("launcher: apps taken (they had changed)");
        }
    }

    /// Open (with `query`) or close; returns whether it is now open.
    /// If already open on another monitor or workspace, relocates this single instance onto the active one.
    #[must_use = "tells whether the launcher is now open"]
    pub fn toggle(&self, query: &str) -> bool {
        if self.is_open() && !self.inner.surface.is_open_on_other_target() {
            self.inner.surface.close();
            return false;
        }
        self.take_apps();
        self.inner.state.borrow_mut().windows = crate::switcher::window::compositor().windows().unwrap_or_default();
        let height = self
            .inner
            .outputs
            .as_ref()
            .and_then(Outputs::focused)
            .map_or(FALLBACK_SCREEN_HEIGHT, |m| m.logical_size().1);
        trace::mark("launcher: focused monitor asked");
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // screen heights in pixels
        let top = (height as f64 * TOP_FRACTION) as i32;
        self.inner.surface.place_at_top(top);
        let room = i32::try_from(height).unwrap_or(i32::MAX).saturating_sub(top).saturating_sub(BOTTOM_ROOM_PX);
        self.inner.room.set(room);
        self.inner.chrome.set(None); // the text size may have changed since the last opening
        if self.inner.entry.text().as_str() != query {
            self.inner.entry.set_text(query);
        }
        self.refresh(false);
        trace::mark("launcher: results");
        self.inner.surface.open();
        trace::mark("launcher: surface shown");
        self.inner.entry.grab_focus();
        self.inner.entry.set_position(-1);
        self.refresh_websites_once_shown();
        true
    }

    /// Check browser profile mtimes and read history once the launcher's first frame is on screen.
    ///
    /// Walking browser profile directories and reading two profiles (1 700 and 19 000 pages) took 130 to 300 ms
    /// on the owner's laptop. Deferring both the mtime check and the worker read until after the first paint keeps
    /// `Super+Space` free of disk I/O while websites are still ready before the user types a second character.
    fn refresh_websites_once_shown(&self) {
        if !self.inner.state.borrow().settings.browser_history {
            return;
        }
        let window = self.inner.surface.window().clone();
        let Some(clock) = window.frame_clock() else {
            self.check_websites(); // not realized: nothing to wait for
            return;
        };
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let (once, weak) = (Rc::clone(&handler), self.weak());
        let id = clock.connect_after_paint(move |clock| {
            if let Some(id) = once.borrow_mut().take() {
                clock.disconnect(id);
            }
            Self::with(&weak, Self::check_websites);
        });
        handler.replace(Some(id));
    }

    fn check_websites(&self) {
        let history = {
            let state = self.inner.state.borrow();
            state
                .settings
                .browser_history
                .then(|| web::profiles(&self.inner.dirs.config_home, &state.settings.browsers))
        };
        if let Some(profiles) = history {
            let stamp = web::stamp(&profiles);
            if self.inner.state.borrow().websites_stamp.as_ref() != Some(&stamp) {
                self.inner.state.borrow_mut().websites = None;
                self.read_websites(profiles, stamp);
            }
        }
    }

    /// Read the browsers' history and bookmarks off the main loop; their results join the list when ready.
    fn read_websites(&self, profiles: Vec<PathBuf>, stamp: web::Stamp) {
        let wanted = {
            let mut state = self.inner.state.borrow_mut();
            state.websites_wanted += 1;
            state.websites_wanted
        };
        trace::mark("launcher: history reading started (on a worker)");
        let reading = gio::spawn_blocking(move || {
            let begun = std::time::Instant::now();
            let websites = Websites::new(&profiles);
            (websites, begun.elapsed())
        });
        let weak = self.weak();
        glib::spawn_future_local(async move {
            let Ok((websites, took)) = reading.await else { return };
            trace::mark(&format!("launcher: history read (worker: {:.1} ms)", took.as_secs_f64() * 1000.0));
            Self::with(&weak, |launcher| launcher.websites_read(wanted, websites, stamp));
        });
    }

    fn websites_read(&self, wanted: u64, websites: Websites, stamp: web::Stamp) {
        if self.inner.state.borrow().websites_wanted != wanted {
            return; // a newer read is on its way
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.websites = Some(Rc::new(websites));
            state.websites_stamp = Some(stamp);
        }
        if self.is_open() {
            self.refresh(true); // what was typed meanwhile gets its websites too
        }
    }

    /// Show results for the search text (`keep_selection` keeps the selected row when suggestions arrive).
    pub fn refresh(&self, keep_selection: bool) {
        let selected_key = {
            let state = self.inner.state.borrow();
            state.selected.filter(|_| keep_selection).and_then(|i| state.rows.get(i)).map(|(_, r)| r.key.clone())
        };
        while let Some(child) = self.inner.list.first_child() {
            self.inner.list.remove(&child);
        }
        {
            let mut state = self.inner.state.borrow_mut();
            state.rows.clear();
            state.selected = None;
        }
        let text = self.inner.entry.text().to_string();
        let query = neodesk_core::pyrepr::strip(&text).to_owned();
        self.inner.results_box.set_visible(!query.is_empty());
        if query.is_empty() {
            self.inner.pill.remove_css_class("expanded");
            return;
        }
        self.inner.pill.add_css_class("expanded");
        self.fit_results();
        let policy = AccountRestrictions::load_current_user();
        let sections = {
            let state = self.inner.state.borrow();
            let usage = self.inner.usage.borrow();
            let index = self.inner.dirs.cache_dir().join(neodesk_indexer::store::DB_NAME);
            let allowed_apps = super::filter_permitted_apps(&state.apps.installed, &policy);
            let sources = Sources {
                apps: &allowed_apps,
                index: &index,
                home: &self.inner.dirs.home,
                websites: state.websites.as_deref(),
                usage: &usage,
                now: state::now(),
            };
            let suggested = state.suggested.get(&query).cloned().unwrap_or_default();
            let sections = ranking::results_enriched(&query, &sources, &suggested, &state.windows, true);
            super::filter_sections_for_policy(sections, &policy)
        };
        if !keep_selection {
            self.ask_suggestions(&query);
        }
        for (title, items) in sections {
            let heading = gtk::Label::builder().label(title.as_str()).xalign(0.0).build();
            heading.add_css_class("launcher-section");
            heading.add_css_class("accent-text");
            self.inner.list.append(&heading);
            for row in items {
                self.add_row(row);
            }
        }
        let index = {
            let state = self.inner.state.borrow();
            selected_key.and_then(|key| state.rows.iter().position(|(_, r)| r.key == key)).unwrap_or(0)
        };
        self.select(index);
    }

    fn icon_for(&self, row: &Row) -> Option<gio::Icon> {
        let Some(site) = &row.favicon_of else { return row.icon.clone() };
        if self.inner.state.borrow().websites.is_none() {
            return row.icon.clone();
        }
        if let Some(found) = self.inner.state.borrow().favicons.get(&site.url) {
            return found.clone();
        }
        let icon = Websites::favicon(site)
            .map(|data| gio::BytesIcon::new(&glib::Bytes::from_owned(data)).upcast::<gio::Icon>())
            .or_else(|| row.icon.clone());
        self.inner.state.borrow_mut().favicons.insert(site.url.clone(), icon.clone());
        icon
    }

    fn add_row(&self, row: Row) {
        let line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .accessible_role(gtk::AccessibleRole::ListItem)
            .build();
        line.add_css_class("launcher-row");
        let calc = row.kind == Kind::Calc;
        if calc {
            line.add_css_class("launcher-calc");
        }
        if let Some(icon) = self.icon_for(&row) {
            line.append(
                &gtk::Image::builder().gicon(&icon).pixel_size(if calc { CALC_ICON_PX } else { ICON_PX }).build(),
            );
        }
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let name = gtk::Label::builder()
            .label(row.title.as_str())
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(1)
            .build();
        name.add_css_class("launcher-title");
        text.append(&name);
        if !row.detail.is_empty() {
            let detail = gtk::Label::builder()
                .label(row.detail.as_str())
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Start)
                .max_width_chars(1)
                .build();
            detail.add_css_class("launcher-detail");
            text.append(&detail);
        }
        line.append(&text);
        let kind = gtk::Label::builder()
            .label(if calc { "⏎ copies" } else { row.kind_label.as_str() })
            .valign(gtk::Align::Center)
            .build();
        kind.add_css_class("launcher-kind");
        line.append(&kind);
        let spoken =
            if row.kind_label.is_empty() { row.title.clone() } else { format!("{}, {}", row.title, row.kind_label) };
        a11y::name(&line, &spoken, None);
        if row.kind != Kind::Notice {
            let click = gtk::GestureClick::new();
            let (weak, chosen) = (self.weak(), row.clone());
            click.connect_released(move |_, _, _, _| Self::with(&weak, |l| l.finish(&chosen, false)));
            line.add_controller(click);
            self.inner.state.borrow_mut().rows.push((line.clone(), row));
        }
        self.inner.list.append(&line);
    }

    fn ask_suggestions(&self, query: &str) {
        if let Some(source) = self.inner.state.borrow_mut().suggest_source.take() {
            source.remove();
        }
        let wanted = {
            let state = self.inner.state.borrow();
            state.settings.web_suggestions
                && !state.suggested.contains_key(query)
                && calculator::calculate(query).is_none()
                && convert::convert(query).is_none()
        };
        if !wanted {
            return;
        }
        let (weak, query) = (self.weak(), query.to_owned());
        let source = glib::timeout_add_local_once(SUGGEST_DELAY, move || {
            Self::with(&weak, |launcher| {
                launcher.inner.state.borrow_mut().suggest_source = None;
                launcher.fetch_suggestions(&query);
            });
        });
        self.inner.state.borrow_mut().suggest_source = Some(source);
    }

    fn fetch_suggestions(&self, query: &str) {
        let enabled = self.inner.state.borrow().settings.web_suggestions;
        let Some(url) = suggestion_request(query, enabled) else {
            self.suggestions_arrived(query, Vec::new());
            return;
        };
        let Ok(message) = soup::Message::new("GET", &url) else {
            self.suggestions_arrived(query, Vec::new());
            return;
        };
        let (weak, query, session) = (self.weak(), query.to_owned(), self.inner.session.clone());
        glib::spawn_future_local(async move {
            let found = match read_reply(&session, &message).await {
                Some(body) => web::parse_suggestions(&query, &body),
                None => Vec::new(),
            };
            Self::with(&weak, |launcher| launcher.suggestions_arrived(&query, found));
        });
    }

    fn suggestions_arrived(&self, query: &str, found: Vec<String>) {
        let any = !found.is_empty();
        self.inner.state.borrow_mut().suggested.insert(query.to_owned(), found);
        let text = self.inner.entry.text().to_string();
        if self.is_open() && any && neodesk_core::pyrepr::strip(&text) == query {
            self.refresh(true);
        }
    }

    /// Select row `index` (clamped).
    pub fn select(&self, index: usize) {
        let mut state = self.inner.state.borrow_mut();
        if state.rows.is_empty() {
            return;
        }
        if let Some(current) = state.selected {
            state.rows[current].0.remove_css_class("selected");
            state.rows[current].0.update_state(&[gtk::accessible::State::Selected(Some(false))]);
        }
        let chosen = index.min(state.rows.len() - 1);
        state.selected = Some(chosen);
        state.rows[chosen].0.add_css_class("selected");
        state.rows[chosen].0.update_state(&[gtk::accessible::State::Selected(Some(true))]);
    }

    /// Open (or reveal) the selected row.
    pub fn activate(&self, reveal: bool) {
        let row = {
            let state = self.inner.state.borrow();
            state.selected.and_then(|i| state.rows.get(i)).map(|(_, r)| r.clone())
        };
        if let Some(row) = row {
            self.finish(&row, reveal);
        }
    }

    fn finish(&self, row: &Row, reveal: bool) {
        self.inner.surface.close();
        let opener = self.inner.opener.borrow().clone();
        match opener {
            Some(opener) => opener(row, reveal),
            None => self.open_row(row, reveal),
        }
    }

    /// Open `row` with the desktop's defaults (copy a sum or a link; reveal a file with Ctrl+Enter).
    pub fn open_row(&self, row: &Row, reveal: bool) {
        let policy = AccountRestrictions::load_current_user();
        let opened = match row.kind {
            Kind::Calc => {
                report(launching::copy_text(&row.target));
                return;
            }
            Kind::Window => {
                let win = self.inner.state.borrow().windows.iter().find(|w| w.address == row.target).cloned();
                if let Some(win) = win {
                    let comp = crate::switcher::window::compositor();
                    let res = if neodesk_core::compositor::is_minimised(&win) {
                        comp.restore_window(&win)
                    } else {
                        comp.focus_window(&win)
                    };
                    if let Err(err) = res {
                        glib::g_warning!("neodesk-shell", "the launcher could not focus the window: {err}");
                    }
                }
                return;
            }
            Kind::Action => {
                if !super::is_quick_action_permitted(&policy, &row.target) {
                    glib::g_warning!("neodesk-shell", "blocked restricted launcher quick action '{}'", row.target);
                    return;
                }
                let runner = self.inner.action_runner.borrow().clone();
                if let Some(runner) = runner {
                    runner(&row.target);
                }
                return;
            }
            Kind::Site | Kind::Url | Kind::Search if reveal => {
                report(launching::copy_text(&row.target));
                return;
            }
            Kind::Dir | Kind::File => {
                if !super::is_path_permitted(&policy, Path::new(&row.target)) {
                    glib::g_warning!("neodesk-shell", "blocked restricted path '{}'", row.target);
                    return;
                }
                if reveal {
                    launching::reveal(&row.target, &mut launching::spawn_here)
                } else {
                    launching::open_target(&row.target, &mut launching::spawn_here)
                }
            }
            Kind::App => {
                let (app_id, exec) = {
                    let state = self.inner.state.borrow();
                    let key_id = row.key.strip_prefix("app:");
                    let matched = state
                        .apps
                        .installed
                        .iter()
                        .find(|a| a.filename == row.target || key_id.is_some_and(|id| a.id == id));
                    let id = matched
                        .map(|a| a.id.clone())
                        .or_else(|| key_id.map(str::to_owned))
                        .unwrap_or_else(|| row.target.clone());
                    let exec = matched.and_then(|a| (!a.executable.is_empty()).then(|| a.executable.clone()));
                    (id, exec)
                };
                if !super::is_app_permitted(&policy, &app_id, exec.as_deref()) {
                    glib::g_warning!("neodesk-shell", "blocked launch of restricted app '{app_id}'");
                    return;
                }
                launching::launch_app(&row.target, &mut launching::spawn_here, &[])
            }
            _ => launching::open_target(&row.target, &mut launching::spawn_here),
        };
        report_opening(opened);
        if row.kind != Kind::Search
            && let Err(err) = self.inner.usage.borrow_mut().record(&row.key, state::now())
        {
            glib::g_warning!("neodesk-shell", "the usage record could not be saved: {err}");
        }
    }

    fn key_pressed(&self, keyval: gtk::gdk::Key, modifiers: gtk::gdk::ModifierType) -> bool {
        use gtk::gdk::Key;
        let ctrl = modifiers.contains(gtk::gdk::ModifierType::CONTROL_MASK);
        let (selected, count) = {
            let state = self.inner.state.borrow();
            (state.selected, state.rows.len())
        };
        match keyval {
            Key::Escape => {
                if self.inner.entry.text().is_empty() {
                    self.inner.surface.close();
                } else {
                    self.inner.entry.set_text("");
                }
            }
            Key::Down | Key::Up if selected.is_some() => {
                let current = selected.unwrap_or(0);
                self.select(if keyval == Key::Down { current + 1 } else { current.saturating_sub(1) });
            }
            Key::Tab | Key::ISO_Left_Tab if selected.is_some() && count > 0 => {
                let back = keyval == Key::ISO_Left_Tab || modifiers.contains(gtk::gdk::ModifierType::SHIFT_MASK);
                let current = selected.unwrap_or(0);
                self.select(if back { (current + count - 1) % count } else { (current + 1) % count });
            }
            Key::Return | Key::KP_Enter => self.activate(ctrl),
            _ => return false,
        }
        true
    }

    fn closed(&self) {
        let mut state = self.inner.state.borrow_mut();
        state.favicons.clear();
        state.windows.clear();
        if let Some(source) = state.suggest_source.take() {
            source.remove();
        }
    }
}

/// The address to fetch suggestions for `query` from, when suggestions are enabled and the query is long enough.
#[must_use]
pub fn suggestion_request(query: &str, enabled: bool) -> Option<String> {
    enabled.then(|| web::suggestion_url(query)).flatten().filter(|url| url.starts_with(web::SUGGEST_ENDPOINT))
}

/// The reply's body, at most one byte past the limit (so an overlong reply is recognised); None on any failure.
async fn read_reply(session: &soup::Session, message: &soup::Message) -> Option<Vec<u8>> {
    let stream = session.send_future(message, glib::Priority::DEFAULT).await.ok()?;
    if message.status() != soup::Status::Ok {
        return None;
    }
    let buffer = vec![0u8; web::SUGGEST_MAX_BYTES + 1];
    let (buffer, read, _) = stream.read_all_future(buffer, glib::Priority::DEFAULT).await.ok()?;
    let _ = stream.close_future(glib::Priority::DEFAULT).await;
    Some(buffer[..read].to_vec())
}

fn report(result: std::io::Result<()>) {
    if let Err(err) = result {
        glib::g_warning!("neodesk-shell", "the launcher could not open it: {err}");
    }
}

/// [`report`], and a notice: the launcher has closed, so nothing else would say that nothing opens.
fn report_opening(result: std::io::Result<()>) {
    let Err(err) = result else { return };
    glib::g_warning!("neodesk-shell", "the launcher could not open it: {err}");
    // on a thread of its own: this process is the notices' server and answers here
    let told =
        std::thread::Builder::new().name("launcher-notice".to_owned()).spawn(move || launching::tell_not_opened(&err));
    if let Err(err) = told {
        glib::g_warning!("neodesk-shell", "the launcher could not say so: {err}");
    }
}
