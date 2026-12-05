//! GTK 4 + `ext-session-lock-v1` fullscreen multi-monitor lock UI.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::gdk;
use gtk::prelude::*;
use gtk4_session_lock::SessionLockInstance;
use neodesk_core::theme::model::Theme;

use crate::config::{Backdrop, ResolvedLock};
use crate::fprint::{FprintVerifier, check_t2_sep_locked};
use crate::state::{LockEffect, LockEvent, LockState, RingState};

const CLOCK_INTERVAL: Duration = Duration::from_secs(1);
const CAPSLOCK_COLOR: &str = "#e8c27f";
const FAIL_COLOR: &str = "#e8737c";

/// Pluggable authentication callback (in production: `neodesk_pam::authenticate`).
pub type Authenticator = std::sync::Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

struct MonitorSurface {
    time_label: gtk::Label,
    date_label: gtk::Label,
    entry: gtk::Entry,
    status_label: gtk::Label,
}

struct LockController {
    username: String,
    resolved: ResolvedLock,
    auth: Authenticator,
    lock: SessionLockInstance,
    main_loop: glib::MainLoop,
    state: RefCell<LockState>,
    surfaces: RefCell<Vec<MonitorSurface>>,
    fprint: RefCell<Option<Rc<FprintVerifier>>>,
    pam_tx: mpsc::UnboundedSender<Result<(), String>>,
    syncing_text: Cell<bool>,
    was_checking: Cell<bool>,
    exit_code: Cell<i32>,
}

const LOCK_CSS_TEMPLATE: &str = "
window.neodesk-lock { background-color: @BG@; color: @HI@; }
window.neodesk-lock *, window.neodesk-lock *:focus, window.neodesk-lock *:focus-visible, window.neodesk-lock *:focus-within {
    outline: none; outline-width: 0; -gtk-icon-shadow: none;
}
.lock-scrim { background: radial-gradient(circle at 50% 48%, rgba(0, 0, 0, 0.14) 0%, rgba(0, 0, 0, 0.48) 100%); }
.lock-clock {
    font-size: 68px; font-weight: 700; letter-spacing: -0.5px; font-feature-settings: \"tnum\";
    color: @LIGHT@; text-shadow: 0 3px 18px rgba(0, 0, 0, 0.55);
}
.lock-date { font-size: 18px; font-weight: 500; color: rgba(@LIGHT_RGB@, 0.88); text-shadow: 0 2px 10px rgba(0, 0, 0, 0.48); }
.lock-card {
    background: rgba(@BG_RGB@, 0.94); border: 2px solid @ACCENT@; border-radius: 14px; padding: 14px 16px;
    box-shadow: 0 0 0 2px rgba(@ACCENT_RGB@, 0.24), 0 0 14px rgba(@ACCENT_RGB@, 0.30),
                0 0 30px rgba(@ACCENT_RGB@, 0.16), 0 14px 36px rgba(0, 0, 0, 0.52);
}
entry.lock-input {
    min-width: 244px; min-height: 36px; padding: 0 12px; border-radius: @RADIUS@px;
    background-color: @SURFACE@; background-image: none; color: @HI@; caret-color: @LIGHT@;
    font-size: 13.5px; font-weight: 500; border: 1.5px solid @ACCENT@; box-shadow: none;
    transition: border-color 140ms ease;
}
entry.lock-input text { background: transparent; color: @HI@; caret-color: @LIGHT@; }
entry.lock-input text selection { background-color: rgba(@ACCENT_RGB@, 0.36); color: @HI@; }
entry.lock-input text placeholder { color: rgba(@LIGHT_RGB@, 0.56); }
entry.lock-input.checking { border-color: @LIGHT@; }
entry.lock-input.capslock { border-color: @CAPSLOCK@; }
entry.lock-input.failed { border-color: @FAIL@; }
.lock-status { font-size: 12.5px; font-weight: 500; color: @LIGHT@; margin-top: 2px; }
.lock-status.failed { color: @FAIL@; }
.lock-status.capslock { color: @CAPSLOCK@; }
";

/// Build CSS stylesheet for the lock screen from the active theme.
#[must_use]
pub fn build_css(theme: &Theme, radius: i64, solid_bg: Option<&str>) -> String {
    let default_bg = theme.bg.hex();
    let bg = solid_bg.unwrap_or(&default_bg);
    LOCK_CSS_TEMPLATE
        .replace("@BG@", bg)
        .replace("@BG_RGB@", &theme.bg.triplet())
        .replace("@SURFACE@", &theme.base.hex())
        .replace("@ACCENT@", &theme.accent.hex())
        .replace("@ACCENT_RGB@", &theme.accent.triplet())
        .replace("@LIGHT@", &theme.light.hex())
        .replace("@LIGHT_RGB@", &theme.light.triplet())
        .replace("@HI@", &theme.hi.hex())
        .replace("@RADIUS@", &radius.to_string())
        .replace("@CAPSLOCK@", CAPSLOCK_COLOR)
        .replace("@FAIL@", FAIL_COLOR)
}

fn format_clock() -> (String, String) {
    let Ok(now) = glib::DateTime::now_local() else {
        return (String::new(), String::new());
    };
    let time = now.format("%-I:%M %p").map_or_else(|_| String::new(), |s| s.to_string());
    let date = now.format("%A, %B %-d").map_or_else(|_| String::new(), |s| s.to_string());
    (time, date)
}

fn apply_css(display: &gdk::Display, css: &str) {
    gtk::Settings::for_display(display).set_gtk_entry_select_on_focus(false);
    let provider = gtk::CssProvider::new();
    provider.load_from_string(css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

impl LockController {
    fn build_monitor_window(self: &Rc<Self>, monitor: &gdk::Monitor) -> gtk::Window {
        let window = gtk::Window::new();
        window.add_css_class("neodesk-lock");
        window.set_decorated(false);
        window.set_title(Some("NeoDesk Lock"));

        let overlay = gtk::Overlay::new();
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        if let Backdrop::Image(path) = &self.resolved.backdrop {
            let picture = gtk::Picture::for_filename(path);
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_hexpand(true);
            picture.set_vexpand(true);
            overlay.set_child(Some(&picture));
        } else {
            let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
            filler.set_hexpand(true);
            filler.set_vexpand(true);
            overlay.set_child(Some(&filler));
        }

        let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scrim.add_css_class("lock-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);
        overlay.add_overlay(&scrim);

        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.set_halign(gtk::Align::Center);
        column.set_valign(gtk::Align::Center);
        column.set_spacing(4);

        let (time_text, date_text) = format_clock();
        let time_label = gtk::Label::new(Some(&time_text));
        time_label.add_css_class("lock-clock");
        time_label.set_can_focus(false);
        let date_label = gtk::Label::new(Some(&date_text));
        date_label.add_css_class("lock-date");
        date_label.set_can_focus(false);
        date_label.set_margin_bottom(22);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
        card.add_css_class("lock-card");
        card.set_halign(gtk::Align::Center);
        card.set_width_request(272);

        let entry = gtk::Entry::new();
        entry.add_css_class("lock-input");
        entry.set_visibility(false);
        EntryExt::set_alignment(&entry, 0.5);
        entry.set_hexpand(true);
        entry.set_height_request(36);
        entry.set_input_purpose(gtk::InputPurpose::Password);

        let status_label = gtk::Label::new(None);
        status_label.add_css_class("lock-status");
        status_label.set_can_focus(false);
        status_label.set_visible(false);
        status_label.set_wrap(true);
        status_label.set_max_width_chars(34);
        status_label.set_justify(gtk::Justification::Center);

        card.append(&entry);
        card.append(&status_label);
        column.append(&time_label);
        column.append(&date_label);
        column.append(&card);
        overlay.add_overlay(&column);
        window.set_child(Some(&overlay));

        // Submit on Enter
        let weak_submit = Rc::downgrade(self);
        entry.connect_activate(move |e| {
            if let Some(ctrl) = weak_submit.upgrade() {
                let password = e.text().to_string();
                ctrl.dispatch(LockEvent::SubmitPassword(password));
            }
        });

        // Clear failed state + mirror typed text across multi-monitor surfaces
        let weak_change = Rc::downgrade(self);
        entry.connect_changed(move |e| {
            if let Some(ctrl) = weak_change.upgrade() {
                if ctrl.syncing_text.get() {
                    return;
                }
                let text = e.text().to_string();
                ctrl.mirror_text(e, &text);
                ctrl.dispatch(LockEvent::InputChanged);
            }
        });

        let surface = MonitorSurface { time_label, date_label, entry: entry.clone(), status_label };
        self.surfaces.borrow_mut().push(surface);
        self.refresh_ui();

        self.lock.assign_window_to_monitor(&window, monitor);
        entry.grab_focus();
        window
    }

    fn mirror_text(&self, source: &gtk::Entry, text: &str) {
        self.syncing_text.set(true);
        for surface in self.surfaces.borrow().iter() {
            if &surface.entry != source && surface.entry.text().as_str() != text {
                surface.entry.set_text(text);
                surface.entry.set_position(-1);
            }
        }
        self.syncing_text.set(false);
    }

    fn clear_inputs(&self) {
        self.syncing_text.set(true);
        for surface in self.surfaces.borrow().iter() {
            surface.entry.set_text("");
        }
        self.syncing_text.set(false);
    }

    fn refresh_clock(&self) {
        let (time_text, date_text) = format_clock();
        for surface in self.surfaces.borrow().iter() {
            surface.time_label.set_text(&time_text);
            surface.date_label.set_text(&date_text);
        }
    }

    fn refresh_ui(&self) {
        let state = self.state.borrow();
        let placeholder = state.placeholder();
        let status = state.status_text();
        let ring = state.ring_state();
        let checking = state.is_checking();
        let sensitive = !checking;
        let finished_checking = self.was_checking.replace(checking) && sensitive;
        for surface in self.surfaces.borrow().iter() {
            surface.entry.set_placeholder_text(Some(placeholder));
            surface.entry.set_sensitive(sensitive);
            for cls in ["checking", "capslock", "failed"] {
                surface.entry.remove_css_class(cls);
                surface.status_label.remove_css_class(cls);
            }
            match ring {
                RingState::Normal => {}
                RingState::Checking => surface.entry.add_css_class("checking"),
                RingState::CapsLock => {
                    surface.entry.add_css_class("capslock");
                    surface.status_label.add_css_class("capslock");
                }
                RingState::Failed => {
                    surface.entry.add_css_class("failed");
                    surface.status_label.add_css_class("failed");
                }
            }
            surface.status_label.set_text(&status);
            surface.status_label.set_visible(!status.is_empty());
            if finished_checking && !surface.entry.has_focus() {
                surface.entry.grab_focus();
            }
        }
    }

    fn dispatch(self: &Rc<Self>, event: LockEvent) {
        let effects = self.state.borrow_mut().handle(event);
        self.refresh_ui();
        for effect in effects {
            match effect {
                LockEffect::VerifyPassword(password) => {
                    let username = self.username.clone();
                    let auth = std::sync::Arc::clone(&self.auth);
                    let tx = self.pam_tx.clone();
                    std::thread::spawn(move || {
                        let res = auth(&username, &password);
                        let _ = tx.unbounded_send(res);
                    });
                }
                LockEffect::ClearInput => self.clear_inputs(),
                LockEffect::Unlock => {
                    if let Some(fprint) = self.fprint.borrow().as_ref() {
                        fprint.stop();
                    }
                    self.lock.unlock();
                }
            }
        }
    }
}

fn connect_lock_signals(lock: &SessionLockInstance, controller: &Rc<LockController>) {
    let weak_mon = Rc::downgrade(controller);
    lock.connect_monitor(move |monitor| {
        if let Some(ctrl) = weak_mon.upgrade() {
            let _ = ctrl.build_monitor_window(monitor);
        }
    });

    let weak_locked = Rc::downgrade(controller);
    lock.connect_locked(move || {
        let Some(ctrl) = weak_locked.upgrade() else { return };
        if ctrl.resolved.fingerprint {
            let weak_fp = Rc::downgrade(&ctrl);
            let verifier = FprintVerifier::start(ctrl.username.clone(), move |ev| {
                if let Some(c) = weak_fp.upgrade() {
                    c.dispatch(LockEvent::Fprint(ev));
                }
            });
            ctrl.fprint.replace(Some(verifier));
        }
    });

    let weak_failed = Rc::downgrade(controller);
    lock.connect_failed(move || {
        if let Some(ctrl) = weak_failed.upgrade() {
            glib::g_warning!("neodesk-lock", "session lock failed (another lock screen may already be active)");
            ctrl.exit_code.set(1);
            ctrl.main_loop.quit();
        }
    });

    let weak_unlocked = Rc::downgrade(controller);
    lock.connect_unlocked(move || {
        if let Some(ctrl) = weak_unlocked.upgrade() {
            if let Some(fprint) = ctrl.fprint.borrow().as_ref() {
                fprint.stop();
            }
            ctrl.surfaces.borrow_mut().clear();
            ctrl.main_loop.quit();
        }
    });
}

/// Lock all monitors using `ext-session-lock-v1` and block until unlocked (returns process exit code).
#[must_use]
pub fn run(username: &str, resolved: &ResolvedLock, auth: Authenticator) -> i32 {
    let Some(display) = gdk::Display::default() else {
        glib::g_critical!("neodesk-lock", "no Wayland display available");
        return 1;
    };
    if !gtk4_session_lock::is_supported() {
        glib::g_critical!("neodesk-lock", "compositor does not support ext-session-lock-v1");
        return 1;
    }

    let solid_bg = match &resolved.backdrop {
        Backdrop::Colour(c) => Some(c.as_str()),
        Backdrop::Image(_) => None,
    };
    apply_css(&display, &build_css(&resolved.theme, resolved.input_radius, solid_bg));

    let t2_locked = check_t2_sep_locked();
    let lock = SessionLockInstance::new();
    let main_loop = glib::MainLoop::new(None, false);
    let (pam_tx, mut pam_rx) = mpsc::unbounded::<Result<(), String>>();

    let controller = Rc::new(LockController {
        username: username.to_owned(),
        resolved: resolved.clone(),
        auth,
        lock: lock.clone(),
        main_loop: main_loop.clone(),
        state: RefCell::new(LockState::new(t2_locked)),
        surfaces: RefCell::new(Vec::new()),
        fprint: RefCell::new(None),
        pam_tx,
        syncing_text: Cell::new(false),
        was_checking: Cell::new(false),
        exit_code: Cell::new(0),
    });

    if let Some(seat) = display.default_seat()
        && let Some(keyboard) = seat.keyboard()
    {
        controller.dispatch(LockEvent::CapsLockChanged(keyboard.is_caps_locked()));
        let weak_caps = Rc::downgrade(&controller);
        keyboard.connect_caps_lock_state_notify(move |kb| {
            if let Some(ctrl) = weak_caps.upgrade() {
                ctrl.dispatch(LockEvent::CapsLockChanged(kb.is_caps_locked()));
            }
        });
    }

    let weak_pam = Rc::downgrade(&controller);
    glib::MainContext::default().spawn_local(async move {
        while let Some(res) = pam_rx.next().await {
            if let Some(ctrl) = weak_pam.upgrade() {
                ctrl.dispatch(LockEvent::PamFinished(res));
            }
        }
    });

    let weak_clock = Rc::downgrade(&controller);
    let clock_source = glib::timeout_add_local(CLOCK_INTERVAL, move || {
        if let Some(ctrl) = weak_clock.upgrade() {
            ctrl.refresh_clock();
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });

    connect_lock_signals(&lock, &controller);

    if !lock.lock() {
        glib::g_warning!("neodesk-lock", "could not start session lock");
        clock_source.remove();
        return 1;
    }

    main_loop.run();
    clock_source.remove();
    if let Some(fprint) = controller.fprint.borrow_mut().take() {
        fprint.release_blocking();
    }
    controller.exit_code.get()
}
