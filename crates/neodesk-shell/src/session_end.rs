// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Logging out, restarting, and shutting down: every app closes first.
//!
//! An app with unsaved work asks in its own window what to do with it. Apps that take longer than a moment are listed
//! in a small panel, which stays out of their way: the user can go to them, stay in the session, or go on and lose what
//! is not saved. Programs that hold up the PC, such as an installation, are on that list too. When nothing is left, the
//! session ends.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_core::compositor::neodesk::{Event, WireWindow};
use neodesk_core::compositor::{Backend, CompositorError, Window, is_minimised};
use neodesk_core::desktop_entries::WindowApp;
use neodesk_core::session::Ending;
use neodesk_services::compositor::NeoDeskClient;
use neodesk_services::power_actions::{self, Blocker};
use neodesk_services::wine_session::WineSessionEnd;

use crate::apps::Apps;
use crate::not_responding::name_of;
use crate::switcher::model;
use crate::switcher::window::{SessionBackend, compositor};
use crate::ui::{a11y, glass, layer};

const NAMESPACE: &str = "neodesk-session-end";
const TITLE: &str = "End session";
/// How often the apps are looked at while they close.
const TICK: Duration = Duration::from_millis(250);
/// Apps that close within this time are not mentioned.
const QUIET: Duration = Duration::from_secs(1);
/// A program whose windows are closed may take this long to write its files and end.
const SETTLE: Duration = Duration::from_secs(3);
/// NeoDesk's own programs stay without a window, and have nothing left to write then.
const OWN_PROGRAMS: &str = "neodesk";

const WIDTH_PX: i32 = 460;
const LIST_MAX_PX: i32 = 300;
/// Above the dock.
const BOTTOM_PX: i32 = 84;
const ICON_PX: i32 = 32;
const ROW_SPACING: i32 = 12;
const DETAIL_CHARS: i32 = 34;

/// The windows that were open when the user decided, and that were not asked to close yet.
struct Closing {
    to_ask: HashSet<String>,
    programs: HashSet<u32>,
}

impl Closing {
    fn of(windows: &[WireWindow]) -> Self {
        let used = || windows.iter().filter(|w| !w.auxiliary);
        Self { to_ask: used().map(|w| w.address.clone()).collect(), programs: used().filter_map(|w| w.pid).collect() }
    }

    /// The windows to ask now. One that a dialog blocks has its turn after the dialog. One that opened since then is
    /// left alone: it may be the app's question.
    fn next<'a>(&mut self, windows: &'a [WireWindow]) -> Vec<&'a WireWindow> {
        waited_for(windows).filter(|w| self.to_ask.remove(&w.address)).collect()
    }
}

/// The windows that the session waits for. A dialog stands for the window it blocks.
fn waited_for(windows: &[WireWindow]) -> impl Iterator<Item = &WireWindow> {
    windows.iter().filter(|w| !w.auxiliary && !w.blocked)
}

/// Whether the program `pid` of this user still runs.
fn runs(pid: u32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .is_ok_and(|program| program.file_name().is_some_and(|n| !n.to_string_lossy().starts_with(OWN_PROGRAMS)))
}

/// One line of the panel.
#[derive(Clone, PartialEq)]
struct Row {
    /// The window to go to (`None`: a program without one).
    window: Option<Window>,
    icon: Option<gio::Icon>,
    name: String,
    detail: String,
}

fn rows<S: BuildHasher>(
    windows: &[WireWindow],
    blockers: &[Blocker],
    hang: &HashSet<String>,
    apps: &HashMap<String, WindowApp, S>,
) -> Vec<Row> {
    let of_window = |wire: &WireWindow| {
        let window = Window::from(wire.clone());
        let name = name_of(&window, apps);
        let detail = if hang.contains(&wire.address) {
            "Not responding".to_owned()
        } else if name == window.title.trim() {
            String::new()
        } else {
            window.title.trim().to_owned()
        };
        Row { icon: model::lookup(apps, &window).icon, window: Some(window), name, detail }
    };
    let of_blocker = |b: &Blocker| Row { window: None, icon: None, name: b.who.clone(), detail: b.why.clone() };
    waited_for(windows).map(of_window).chain(blockers.iter().map(of_blocker)).collect()
}

const fn goes_on(ending: Ending) -> &'static str {
    match ending {
        Ending::LogOut => "You are logged out after that.",
        Ending::Restart => "The PC restarts after that.",
        Ending::ShutDown => "The PC shuts down after that.",
    }
}

const fn anyway(ending: Ending) -> &'static str {
    match ending {
        Ending::LogOut => "Log Out Anyway",
        Ending::Restart => "Restart Anyway",
        Ending::ShutDown => "Shut Down Anyway",
    }
}

fn heading(rows: &[Row]) -> String {
    let apps = if rows.len() == 1 { "1 app".to_owned() } else { format!("{} apps", rows.len()) };
    let what = if rows.iter().any(|r| r.window.is_none()) { "finish" } else { "close" };
    format!("Waiting for {apps} to {what}")
}

/// The first app in the list that may be asking the user something.
fn may_ask<'a>(rows: &'a [Row], hang: &HashSet<String>) -> Option<&'a Window> {
    rows.iter().filter_map(|r| r.window.as_ref()).find(|w| !hang.contains(&w.address))
}

/// A session that ends.
struct Under {
    ending: Ending,
    closing: Closing,
    since: Instant,
    /// Since when no window is left.
    closed: Option<Instant>,
    /// Running Windows prefixes being ended cleanly after visible windows have closed (`#434`).
    wine: Option<WineSessionEnd>,
    /// Whether running Windows prefixes have already been discovered for this session-end attempt.
    wine_checked: bool,
    /// The user chose *Anyway* while Windows apps were still running their end-session passes.
    forcing: bool,
}

struct Inner {
    window: gtk::Window,
    apps: Apps,
    under: RefCell<Option<Under>>,
    shown: RefCell<Vec<Row>>,
    /// The window the user was brought to.
    fronted: RefCell<Option<String>>,
    /// The user asked for the same again: the keyboard belongs to the panel, not to the apps.
    insists: Cell<bool>,
    hang: RefCell<HashSet<String>>,
    /// The programs that hold up the PC (`None`: not known yet).
    blockers: RefCell<Option<Vec<Blocker>>>,
    asking: Cell<bool>,
    place: RefCell<Option<layer::ActiveTarget>>,
}

/// Ends the session once every app has closed.
#[derive(Clone)]
pub struct SessionEnd {
    inner: Rc<Inner>,
}

impl SessionEnd {
    /// Build the (hidden) panel.
    #[must_use]
    pub fn new(apps: &Apps) -> Self {
        let window = gtk::Window::builder().title(TITLE).build();
        window.add_css_class("neodesk-surface");
        layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &[Edge::Bottom], &[(Edge::Bottom, BOTTOM_PX)]);
        let this = Self {
            inner: Rc::new(Inner {
                window,
                apps: apps.clone(),
                under: RefCell::new(None),
                shown: RefCell::default(),
                fronted: RefCell::new(None),
                insists: Cell::new(false),
                hang: RefCell::default(),
                blockers: RefCell::new(None),
                asking: Cell::new(false),
                place: RefCell::new(None),
            }),
        };
        let weak = Rc::downgrade(&this.inner);
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape {
                Self::with(&weak, Self::cancel);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        this.inner.window.add_controller(keys);
        let weak = Rc::downgrade(&this.inner);
        this.inner.window.connect_close_request(move |_| {
            Self::with(&weak, Self::cancel);
            glib::Propagation::Stop // the surface stays for the next time
        });
        this
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    /// Hear from `comp` which apps hang.
    pub fn follow(&self, comp: &NeoDeskClient) {
        let weak = Rc::downgrade(&self.inner);
        comp.listen(Rc::new(move |event| {
            let Some(inner) = weak.upgrade() else { return };
            match event {
                Event::WindowNotResponding { window } => drop(inner.hang.borrow_mut().insert(window.address.clone())),
                Event::WindowResponding { address } | Event::WindowClosed { address } => {
                    inner.hang.borrow_mut().remove(address);
                }
                _ => {}
            }
        }));
    }

    /// The panel.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        &self.inner.window
    }

    /// Whether the session is about to end.
    #[must_use]
    pub fn is_under_way(&self) -> bool {
        self.inner.under.borrow().is_some()
    }

    /// Ask every app to close, and end the session after that. Asking again while the apps are being waited for brings
    /// the keyboard to the panel.
    pub fn begin(&self, ending: Ending) {
        if let Some(under) = self.inner.under.borrow_mut().as_mut() {
            under.ending = ending;
            if !under.forcing {
                self.inner.shown.borrow_mut().clear(); // the texts change
                self.inner.insists.set(true);
            }
            return;
        }
        let windows = match windows_of(&compositor()) {
            Ok(windows) => windows,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "the open windows are not known, the session ends now: {err}");
                power_actions::run(ending.into());
                return;
            }
        };
        self.inner.under.replace(Some(Under {
            ending,
            closing: Closing::of(&windows),
            since: Instant::now(),
            closed: None,
            wine: None,
            wine_checked: false,
            forcing: false,
        }));
        self.inner.shown.borrow_mut().clear();
        self.inner.fronted.replace(None);
        self.inner.blockers.replace(None);
        self.inner.insists.set(false);
        self.look();
        let weak = Rc::downgrade(&self.inner);
        glib::timeout_add_local(TICK, move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            let this = Self { inner };
            this.look();
            if this.is_under_way() { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
        });
    }

    /// Stay in the session. Apps that have closed stay closed.
    pub fn cancel(&self) {
        if let Some(under) = self.inner.under.borrow_mut().take()
            && let Some(wine) = under.wine
        {
            wine.cancel();
        }
        self.hide();
    }

    fn abort(&self) {
        if let Some(under) = self.inner.under.borrow_mut().take()
            && let Some(wine) = under.wine
        {
            wine.abort();
        }
        self.hide();
    }

    fn finish_anyway(&self, ending: Ending) {
        let pending_wine = {
            let mut under_ref = self.inner.under.borrow_mut();
            if let Some(under) = under_ref.as_mut() {
                if !under.wine_checked {
                    under.wine_checked = true;
                    under.wine = WineSessionEnd::start_discovered(ending);
                }
                if let Some(wine) = &under.wine
                    && !wine.is_done()
                {
                    under.ending = ending;
                    under.forcing = true;
                    wine.force_continue();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if pending_wine {
            // Let background Windows apps finish WM_ENDSESSION(TRUE) + console events and registry flush;
            // `look()` invokes `power_actions::run_anyway` as soon as `wine.is_done()`.
            self.hide();
            return;
        }
        self.abort();
        power_actions::run_anyway(ending.into());
    }

    fn hide(&self) {
        self.inner.place.replace(None);
        self.inner.window.set_visible(false);
    }

    /// See which apps are still open, and do what is next.
    fn look(&self) {
        let forcing = {
            let under = self.inner.under.borrow();
            let Some(under) = under.as_ref() else { return };
            if under.forcing {
                Some((under.ending, under.wine.as_ref().is_none_or(WineSessionEnd::is_done)))
            } else {
                None
            }
        };
        if let Some((ending, wine_done)) = forcing {
            if wine_done {
                self.inner.under.replace(None);
                self.hide();
                power_actions::run_anyway(ending.into());
            }
            return;
        }
        let compositor = compositor();
        let windows = match windows_of(&compositor) {
            Ok(windows) => windows,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "the open windows are not known: {err}");
                return;
            }
        };
        let (next, ending, since) = {
            let mut under = self.inner.under.borrow_mut();
            let Some(under) = under.as_mut() else { return };
            let next: Vec<Window> = under.closing.next(&windows).into_iter().cloned().map(Into::into).collect();
            (next, under.ending, under.since)
        };
        for window in &next {
            if let Err(err) = compositor.close_window(window) {
                glib::g_warning!("neodesk-shell", "could not ask window {} to close: {err}", window.address);
            }
        }
        if ending == Ending::LogOut {
            self.inner.blockers.replace(Some(Vec::new())); // they hold up the PC, not the session
        } else {
            self.ask_for_blockers();
        }
        let (wine_done, wine_blockers) = {
            let mut under = self.inner.under.borrow_mut();
            if let Some(under) = under.as_mut() {
                if waited_for(&windows).next().is_none() && !under.wine_checked {
                    under.wine_checked = true;
                    under.wine = WineSessionEnd::start_discovered(ending);
                }
                let done = under.wine.as_ref().is_none_or(WineSessionEnd::is_done);
                let wb = under.wine.as_ref().map_or_else(Vec::new, WineSessionEnd::blockers);
                (done, wb)
            } else {
                (true, Vec::new())
            }
        };
        let blockers = self.inner.blockers.borrow().clone();
        let mut all_blockers = blockers.clone().unwrap_or_default();
        all_blockers.extend(wine_blockers);
        let rows = rows(&windows, &all_blockers, &self.inner.hang.borrow(), &self.inner.apps.current().by_window_class);
        if rows.is_empty() && wine_done {
            self.end_when_settled(ending, blockers.is_some());
        } else if !rows.is_empty() && since.elapsed() >= QUIET {
            self.show(ending, rows, &compositor);
        }
    }

    /// No window is left: go on once the programs have ended, too.
    fn end_when_settled(&self, ending: Ending, blockers_known: bool) {
        self.hide();
        let settled = {
            let mut under = self.inner.under.borrow_mut();
            let Some(under) = under.as_mut() else { return };
            let closed = *under.closed.get_or_insert_with(Instant::now);
            closed.elapsed() >= SETTLE || blockers_known && !under.closing.programs.iter().any(|&pid| runs(pid))
        };
        if settled {
            self.inner.under.replace(None);
            power_actions::run(ending.into());
        }
    }

    fn ask_for_blockers(&self) {
        if self.inner.asking.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        power_actions::shutdown_blockers(move |blockers| {
            if let Some(inner) = weak.upgrade() {
                inner.asking.set(false);
                inner.blockers.replace(Some(blockers));
            }
        });
    }

    fn show(&self, ending: Ending, rows: Vec<Row>, compositor: &SessionBackend) {
        if let Some(under) = self.inner.under.borrow_mut().as_mut() {
            under.closed = None;
        }
        if *self.inner.shown.borrow() == rows && self.inner.window.is_visible() {
            return;
        }
        let (content, cancel) = self.content(ending, &rows);
        self.inner.window.set_child(Some(&content));
        self.bring_to_front(&rows, compositor);
        let has_keyboard = self.place_keyboard(&rows);
        if !self.inner.window.is_visible() {
            layer::place_on_active_target(&self.inner.window, &mut self.inner.place.borrow_mut());
            self.inner.window.present();
        }
        // Enter is no way to lose work by accident. A window that is not shown yet would forget this.
        cancel.grab_focus();
        self.inner.window.set_focus_visible(has_keyboard);
        self.inner.shown.replace(rows);
    }

    /// Bring the user to an app that may be asking something, one after another.
    fn bring_to_front(&self, rows: &[Row], compositor: &SessionBackend) {
        let hang = self.inner.hang.borrow();
        let may_still_ask = |address: &String| {
            !hang.contains(address) && rows.iter().any(|r| r.window.as_ref().is_some_and(|w| w.address == *address))
        };
        if self.inner.fronted.borrow().as_ref().is_some_and(may_still_ask) {
            return;
        }
        let first = may_ask(rows, &hang);
        if let Some(window) = first {
            go_to(compositor, window);
        }
        self.inner.fronted.replace(first.map(|w| w.address.clone()));
    }

    /// The keyboard stays with an app that may be asking something. If there is none, the decision is made here.
    /// Returns whether the panel has it.
    fn place_keyboard(&self, rows: &[Row]) -> bool {
        let here = self.inner.insists.get() || may_ask(rows, &self.inner.hang.borrow()).is_none();
        layer::set_keyboard(&self.inner.window, if here { KeyboardMode::Exclusive } else { KeyboardMode::None });
        here
    }

    /// What the panel shows, and its button that loses nothing.
    fn content(&self, ending: Ending, rows: &[Row]) -> (gtk::Box, gtk::Button) {
        let (sheet, body) = glass::sheet(&heading(rows));
        sheet.add_css_class("neodesk-panel");
        sheet.set_size_request(WIDTH_PX, -1);
        let mut message = goes_on(ending).to_owned();
        if may_ask(rows, &self.inner.hang.borrow()).is_some() {
            message.push_str(" An app with unsaved work asks what to do with it.");
        }
        body.append(&gtk::Label::builder().label(message).xalign(0.0).wrap(true).build());
        let list = gtk::Box::new(gtk::Orientation::Vertical, ROW_SPACING);
        for row in rows {
            list.append(&self.line(row));
        }
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_MAX_PX)
            .child(&list)
            .build();
        body.append(&scrolled);

        let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
        let cancel = gtk::Button::with_label("Cancel");
        let weak = Rc::downgrade(&self.inner);
        cancel.connect_clicked(move |_| Self::with(&weak, Self::cancel));
        buttons.append(&cancel);
        let go_on = gtk::Button::with_label(anyway(ending));
        go_on.add_css_class("destructive-action");
        go_on.set_tooltip_text(Some("What is not saved will be lost"));
        let weak = Rc::downgrade(&self.inner);
        go_on.connect_clicked(move |_| {
            Self::with(&weak, |this| this.finish_anyway(ending));
        });
        buttons.append(&go_on);
        body.append(&buttons);
        (sheet, cancel)
    }

    fn line(&self, row: &Row) -> gtk::Box {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, ROW_SPACING);
        let icon =
            row.icon.as_ref().map_or_else(|| gtk::Image::from_icon_name(glass::FALLBACK_ICON), gtk::Image::from_gicon);
        icon.set_pixel_size(ICON_PX);
        line.append(&icon);
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let label = |words: &str| {
            gtk::Label::builder()
                .label(words)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(DETAIL_CHARS)
                .build()
        };
        text.append(&label(&row.name));
        if !row.detail.is_empty() {
            let detail = label(&row.detail);
            detail.add_css_class("dim-label");
            text.append(&detail);
        }
        line.append(&text);
        if let Some(window) = row.window.clone() {
            let show = gtk::Button::builder().label("Show").valign(gtk::Align::Center).build();
            a11y::name(&show, &format!("Show {}", row.name), None);
            let weak = Rc::downgrade(&self.inner);
            show.connect_clicked(move |_| {
                Self::with(&weak, |this| {
                    this.inner.insists.set(false);
                    layer::set_keyboard(&this.inner.window, KeyboardMode::None);
                    this.inner.fronted.replace(Some(window.address.clone()));
                });
                go_to(&compositor(), &window);
            });
            line.append(&show);
        }
        line
    }
}

fn windows_of(compositor: &SessionBackend) -> Result<Vec<WireWindow>, CompositorError> {
    match compositor {
        SessionBackend::NeoDesk(comp) => comp.wire_windows(),
        SessionBackend::Hyprland(_) => Ok(compositor.windows()?.into_iter().map(Into::into).collect()),
    }
}

fn go_to(compositor: &SessionBackend, window: &Window) {
    let gone = if is_minimised(window) { compositor.restore_window(window) } else { compositor.focus_window(window) };
    if let Err(err) = gone {
        glib::g_warning!("neodesk-shell", "could not go to window {}: {err}", window.address);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(address: &str, title: &str) -> WireWindow {
        WireWindow::from(Window {
            address: address.to_owned(),
            stable_id: String::new(),
            wm_class: "notes".to_owned(),
            initial_class: "notes".to_owned(),
            title: title.to_owned(),
            workspace: "1".to_owned(),
            blocked: false,
        })
    }

    fn addresses(windows: &[&WireWindow]) -> Vec<String> {
        windows.iter().map(|w| w.address.clone()).collect()
    }

    #[test]
    fn every_window_is_asked_once_and_the_question_of_an_app_never() {
        let (one, two) = (window("0x1", "One"), window("0x2", "Two"));
        let blocked = WireWindow { blocked: true, ..two.clone() };
        let tray = WireWindow { auxiliary: true, ..window("0x3", "") };
        let dialog = window("0x4", "Open a file");
        let mut closing = Closing::of(&[one.clone(), blocked.clone(), tray.clone(), dialog.clone()]);

        let all = [one.clone(), blocked.clone(), tray.clone(), dialog];
        assert_eq!(addresses(&closing.next(&all)), ["0x1", "0x4"], "the dialog first, then what it blocks");
        let question = window("0x5", "Save changes?");
        let all = [WireWindow { blocked: true, ..one.clone() }, two.clone(), tray.clone(), question.clone()];
        assert_eq!(addresses(&closing.next(&all)), ["0x2"]);
        let all = [one, two, tray, question];
        assert!(closing.next(&all).is_empty(), "nobody is asked twice, and the question stays");
        assert_eq!(addresses(&waited_for(&all).collect::<Vec<_>>()), ["0x1", "0x2", "0x5"]);
    }

    #[test]
    fn the_list_says_what_is_waited_for() {
        let notes = WindowApp { id: "notes.desktop".to_owned(), name: "Notes".to_owned(), icon: None };
        let apps = HashMap::from([("notes".to_owned(), notes)]);
        let windows = [window("0x1", "Shopping"), window("0x2", "Ideas"), window("0x3", "Notes")];
        let blockers = [Blocker { who: "Updates".to_owned(), why: "Installing".to_owned() }];
        let list = rows(&windows, &blockers, &HashSet::from(["0x2".to_owned()]), &apps);
        let said: Vec<(&str, &str)> = list.iter().map(|r| (r.name.as_str(), r.detail.as_str())).collect();
        assert_eq!(
            said,
            [("Notes", "Shopping"), ("Notes", "Not responding"), ("Notes", ""), ("Updates", "Installing")]
        );
        assert!(list[0].window.is_some() && list[3].window.is_none());
        assert_eq!(heading(&list), "Waiting for 4 apps to finish");
        assert_eq!(heading(&list[..3]), "Waiting for 3 apps to close");
        assert_eq!(heading(&list[..1]), "Waiting for 1 app to close");
    }

    #[test]
    fn the_user_is_brought_to_an_app_that_can_ask() {
        let (apps, hang) = (HashMap::<String, WindowApp>::new(), HashSet::from(["0x1".to_owned()]));
        let blockers = [Blocker { who: "Updates".to_owned(), why: "Installing".to_owned() }];
        let list = rows(&[window("0x1", "One"), window("0x2", "Two")], &blockers, &hang, &apps);
        assert_eq!(may_ask(&list, &hang).map(|w| w.address.as_str()), Some("0x2"));
        assert!(may_ask(&list[..1], &hang).is_none(), "it hangs");
        assert!(may_ask(&list[2..], &hang).is_none(), "a program without a window");
    }
}
