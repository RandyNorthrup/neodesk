// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fullscreen frosted-glass GTK 4 login screen for `neodesk-greeter`, matching the classic NeoDesk SDDM theme layout
//! with the clock, compact login card, Touch ID status banner, and power pills cleanly centered on screen.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell as _};
use neodesk_core::compositor::{PrimaryCandidate, choose_primary_monitor};
use neodesk_core::theme::model::{self as theme_model, Theme};

use crate::protocol::GreetdClient;
use crate::sessions::{GreeterConfig, SessionEntry, UserAccount, discover_system_sessions, discover_system_users};

const CLOCK_POLL_MS: u64 = 1000;
const TOUCHID_POLL_MS: u64 = 3000;
const RESULT_POLL_MS: u64 = 40;
const CARD_WIDTH: i32 = 286;
const TOUCHID_STATUS_PATH: &str = "/run/touchid-status";

const GREETER_CSS_TEMPLATE: &str = r#"
window.greeter-app { background-color: @BG@; color: @HI@; }
window.greeter-app *, window.greeter-app *:focus, window.greeter-app *:focus-visible, window.greeter-app *:focus-within {
    outline: none; outline-width: 0; -gtk-icon-shadow: none;
}
.greeter-scrim { background: radial-gradient(circle at 50% 48%, rgba(0, 0, 0, 0.14) 0%, rgba(0, 0, 0, 0.44) 100%); }
.greeter-topbar {
    min-height: 38px; padding: 0 12px;
    background: linear-gradient(90deg, @ACCENT@ 0%, @LIGHT@ 50%, @ACCENT@ 100%);
    box-shadow: 0 2px 10px rgba(0, 0, 0, 0.28);
}
.greeter-topbar-label { color: @DEEP@; font-size: 13px; font-weight: 600; }
.greeter-session-drop button {
    min-height: 26px; padding: 2px 10px; border-radius: 6px;
    background: @DEEP@; color: @HI@; border: 1px solid rgba(@LIGHT_RGB@, 0.28);
    font-size: 12.5px; font-weight: 500; box-shadow: none;
}
.greeter-session-drop button:hover { background: @BASE@; border-color: @LIGHT@; }
.greeter-session-drop popover contents {
    background: rgba(@BG_RGB@, 0.96); color: @HI@; border: 1px solid @ACCENT@; border-radius: 8px; padding: 4px;
}
.greeter-session-drop popover listview row { padding: 5px 10px; border-radius: 5px; color: @HI@; }
.greeter-session-drop popover listview row:hover,
.greeter-session-drop popover listview row:selected { background: rgba(@ACCENT_RGB@, 0.28); color: @HI@; }
.greeter-clock {
    font-size: 68px; font-weight: 700; color: @LIGHT@; letter-spacing: -0.5px;
    font-feature-settings: "tnum"; text-shadow: 0 3px 18px rgba(0, 0, 0, 0.55);
}
.greeter-date {
    font-size: 18px; font-weight: 500; color: rgba(@LIGHT_RGB@, 0.88); margin-bottom: 22px;
    text-shadow: 0 2px 10px rgba(0, 0, 0, 0.48);
}
.greeter-card {
    background: rgba(@BG_RGB@, 0.94); border: 2px solid @ACCENT@; border-radius: 14px; padding: 14px 16px;
    box-shadow: 0 0 0 2px rgba(@ACCENT_RGB@, 0.24), 0 0 14px rgba(@ACCENT_RGB@, 0.30),
                0 0 30px rgba(@ACCENT_RGB@, 0.16), 0 14px 36px rgba(0, 0, 0, 0.52);
}
.greeter-host { font-size: 17px; font-weight: 700; color: @LIGHT@; margin-bottom: 2px; }
.greeter-builtin-backdrop { background-color: #000000; }
entry.greeter-entry, passwordentry.greeter-entry {
    min-height: 32px; padding: 0 10px; border-radius: 8px;
    background-color: @BASE@; background-image: none; color: @HI@; caret-color: @LIGHT@;
    font-size: 12.5px; border: 1px solid rgba(@ACCENT_RGB@, 0.48); box-shadow: none;
    transition: border-color 120ms ease;
}
entry.greeter-entry:hover, passwordentry.greeter-entry:hover { border-color: rgba(@LIGHT_RGB@, 0.72); }
entry.greeter-entry:focus-within, passwordentry.greeter-entry:focus-within {
    border-color: @ACCENT@; box-shadow: inset 0 0 0 1px rgba(@ACCENT_RGB@, 0.35);
}
entry.greeter-entry text, passwordentry.greeter-entry text { background: transparent; color: @HI@; caret-color: @LIGHT@; }
entry.greeter-entry text selection, passwordentry.greeter-entry text selection { background-color: rgba(@ACCENT_RGB@, 0.36); color: @HI@; }
entry.greeter-entry text placeholder, passwordentry.greeter-entry text placeholder { color: rgba(@LIGHT_RGB@, 0.52); }
passwordentry.greeter-entry image { color: rgba(@LIGHT_RGB@, 0.65); background: transparent; border: none; box-shadow: none; }
passwordentry.greeter-entry image:hover { color: @LIGHT@; }
button.greeter-submit {
    min-height: 32px; padding: 0 12px; border-radius: 7px; border: none;
    background-image: linear-gradient(90deg, @ACCENT@ 0%, @LIGHT@ 50%, @ACCENT@ 100%);
    background-color: @ACCENT@; color: @DEEP@; font-weight: 700; font-size: 12.5px; box-shadow: none;
}
button.greeter-submit:hover { filter: brightness(1.06); }
button.greeter-submit:active { filter: brightness(0.95); }
button.greeter-submit:disabled { opacity: 0.48; }
.greeter-status { font-size: 12px; color: @LIGHT@; margin-top: 2px; }
.greeter-status.error { color: #f59ba3; font-weight: 600; }
.greeter-caps { font-size: 11px; font-weight: 600; color: #e8c27f; }
.greeter-touchid-banner {
    background: rgba(@BG_RGB@, 0.94); border: 1px solid @ACCENT@; border-radius: 14px;
    padding: 10px 14px; margin-top: 14px; box-shadow: 0 8px 24px rgba(0, 0, 0, 0.42);
}
.greeter-touchid-text { color: @LIGHT@; font-size: 12.5px; }
.greeter-power-bar { margin-top: 20px; }
button.greeter-power-btn {
    min-width: 104px; min-height: 32px; padding: 0 14px; border-radius: 16px;
    background-color: rgba(@BG_RGB@, 0.90); background-image: none; color: @LIGHT@;
    border: 1px solid @ACCENT@; font-size: 12.5px; font-weight: 500; box-shadow: none;
    transition: background-color 120ms ease, color 120ms ease;
}
button.greeter-power-btn:hover { background-color: @ACCENT@; color: @DEEP@; }
"#;

/// Build theme-matched CSS for the greeter from the active NeoDesk [`Theme`].
#[must_use]
pub fn build_css(theme: &Theme) -> String {
    GREETER_CSS_TEMPLATE
        .replace("@ACCENT@", &theme.accent.hex())
        .replace("@ACCENT_RGB@", &theme.accent.triplet())
        .replace("@LIGHT@", &theme.light.hex())
        .replace("@LIGHT_RGB@", &theme.light.triplet())
        .replace("@HI@", &theme.hi.hex())
        .replace("@DEEP@", &theme.deep.hex())
        .replace("@BASE@", &theme.base.hex())
        .replace("@BG@", &theme.bg.hex())
        .replace("@BG_RGB@", &theme.bg.triplet())
}

/// Install the active NeoDesk theme CSS on `display` and disable GTK's automatic entry text selection on focus.
pub fn install_style(display: &gdk::Display, theme_name: &str) {
    gtk::Settings::for_display(display).set_gtk_entry_select_on_focus(false);
    let theme = theme_model::builtin(theme_name)
        .or_else(|_| theme_model::builtin("rose-gold"))
        .unwrap_or_else(|_| fallback_theme());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&build_css(&theme));
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

fn fallback_theme() -> Theme {
    theme_model::builtin("rose-gold").unwrap_or_else(|_| unreachable!("rose-gold is embedded at compile time"))
}

fn read_hostname() -> String {
    fs::read_to_string("/etc/hostname").map_or_default(|s| s.trim().to_owned())
}

fn touchid_is_locked() -> bool {
    fs::read_to_string(TOUCHID_STATUS_PATH).is_ok_and(|s| s.trim() == "locked")
}

/// Top-level fullscreen NeoDesk Greeter window controller.
pub struct GreeterWindow {
    app: gtk::Application,
    window: gtk::ApplicationWindow,
    backdrops: RefCell<Vec<gtk::ApplicationWindow>>,
    wallpaper: String,
    primary_pref: String,
    socket: Option<PathBuf>,
    sessions: Vec<SessionEntry>,
    busy: Cell<bool>,
    touchid_locked: Cell<bool>,

    user_entry: gtk::Entry,
    session_drop: gtk::DropDown,
    password_entry: gtk::PasswordEntry,
    submit_btn: gtk::Button,
    status_lbl: gtk::Label,
    touchid_banner: gtk::Box,
}

fn monitor_candidates(display: &gdk::Display, preferred: &str) -> (Vec<gdk::Monitor>, Option<gdk::Monitor>) {
    let list = display.monitors();
    let monitors: Vec<gdk::Monitor> =
        (0..list.n_items()).filter_map(|i| list.item(i).and_downcast::<gdk::Monitor>()).collect();
    let candidates: Vec<PrimaryCandidate> = monitors
        .iter()
        .filter_map(|m| {
            let name = m.connector()?.to_string();
            let geo = m.geometry();
            let scale = i64::from(m.scale_factor().max(1));
            Some(PrimaryCandidate {
                preferred_primary: !preferred.is_empty() && name == preferred,
                name,
                enabled: true,
                width: i64::from(geo.width().max(1)).saturating_mul(scale),
                height: i64::from(geo.height().max(1)).saturating_mul(scale),
                refresh_hz: f64::from(m.refresh_rate().max(0)) / 1000.0,
            })
        })
        .collect();
    let primary_name = choose_primary_monitor(&candidates);
    let primary = primary_name
        .as_deref()
        .and_then(|target| monitors.iter().find(|m| m.connector().as_deref() == Some(target)).cloned())
        .or_else(|| monitors.first().cloned());
    (monitors, primary)
}

fn configure_layer_fullscreen(
    window: &gtk::ApplicationWindow,
    monitor: Option<&gdk::Monitor>,
    keyboard: KeyboardMode,
    namespace: &str,
) {
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Bottom, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, true);
    window.set_exclusive_zone(-1);
    window.set_keyboard_mode(keyboard);
    window.set_namespace(Some(namespace));
    window.set_monitor(monitor);
}

fn build_secondary_backdrop_window(
    app: &gtk::Application,
    monitor: &gdk::Monitor,
    wallpaper: &str,
) -> gtk::ApplicationWindow {
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title("NeoDesk Login Backdrop")
        .decorated(false)
        .css_classes(["greeter-app"])
        .build();
    configure_layer_fullscreen(&win, Some(monitor), KeyboardMode::None, "neodesk-greeter-backdrop");

    let overlay = build_backdrop(wallpaper);
    let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scrim.add_css_class("greeter-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    overlay.add_overlay(&scrim);
    win.set_child(Some(&overlay));
    win.present();
    win
}

impl GreeterWindow {
    /// Build and present the fullscreen login window on the primary display, plus clean wallpaper backdrops on
    /// every secondary monitor when the compositor supports `wlr-layer-shell`.
    pub fn open(app: &gtk::Application, cfg: &GreeterConfig, socket: Option<PathBuf>) {
        let users = discover_system_users();
        let sessions = discover_system_sessions();
        let locked = touchid_is_locked();
        let use_layer_shell = gtk4_layer_shell::is_supported();
        let primary = gdk::Display::default().and_then(|d| monitor_candidates(&d, &cfg.primary_monitor).1);

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("NeoDesk Login")
            .decorated(false)
            .css_classes(["greeter-app"])
            .build();
        if use_layer_shell {
            configure_layer_fullscreen(&window, primary.as_ref(), KeyboardMode::Exclusive, "neodesk-greeter");
        } else if let Some(ref mon) = primary {
            window.fullscreen_on_monitor(mon);
        } else {
            window.fullscreen();
        }

        let resolved_wallpaper =
            cfg.resolved_wallpaper().map_or_else(|| cfg.wallpaper.clone(), |p| p.to_string_lossy().into_owned());
        let overlay = build_backdrop(&resolved_wallpaper);
        let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scrim.add_css_class("greeter-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let (topbar, session_drop) = build_topbar(cfg, &sessions);
        scrim.append(&topbar);

        let center = gtk::Box::new(gtk::Orientation::Vertical, 0);
        center.set_halign(gtk::Align::Center);
        center.set_valign(gtk::Align::Center);
        center.set_vexpand(true);

        let clock_lbl = gtk::Label::builder().css_classes(["greeter-clock"]).can_focus(false).build();
        let date_lbl = gtk::Label::builder().css_classes(["greeter-date"]).can_focus(false).build();
        update_clock(&clock_lbl, &date_lbl, cfg.clock_24h);
        let (c_lbl, d_lbl, use_24h) = (clock_lbl.clone(), date_lbl.clone(), cfg.clock_24h);
        glib::timeout_add_local(Duration::from_millis(CLOCK_POLL_MS), move || {
            update_clock(&c_lbl, &d_lbl, use_24h);
            glib::ControlFlow::Continue
        });

        let card = build_login_card(cfg, &users, locked);
        let touchid_banner = build_touchid_banner(locked);

        center.append(&clock_lbl);
        center.append(&date_lbl);
        center.append(&card.container);
        center.append(&touchid_banner);
        center.append(&build_power_bar());

        scrim.append(&center);
        overlay.add_overlay(&scrim);
        window.set_child(Some(&overlay));

        let state = Rc::new(Self {
            app: app.clone(),
            window,
            backdrops: RefCell::new(Vec::new()),
            wallpaper: resolved_wallpaper,
            primary_pref: cfg.primary_monitor.clone(),
            socket,
            sessions,
            busy: Cell::new(false),
            touchid_locked: Cell::new(locked),
            user_entry: card.user_entry,
            session_drop,
            password_entry: card.password_entry,
            submit_btn: card.submit_btn,
            status_lbl: card.status_lbl,
            touchid_banner,
        });
        state.wire_signals(&card.caps_lbl);
        state.refresh_pin_placeholder();
        state.poll_touchid();
        state.window.present();
        if use_layer_shell {
            state.sync_monitors();
            if let Some(display) = gdk::Display::default() {
                let weak = Rc::downgrade(&state);
                display.monitors().connect_items_changed(move |_, _, _, _| {
                    if let Some(ctrl) = weak.upgrade() {
                        ctrl.sync_monitors();
                    }
                });
            }
        }

        // Focus username only when blank (e.g. hide_users = true); otherwise focus password immediately.
        if state.user_entry.text().trim().is_empty() {
            state.user_entry.grab_focus();
        } else {
            state.user_entry.select_region(0, 0);
            state.user_entry.set_position(-1);
            state.password_entry.grab_focus();
        }
    }

    /// Re-pin the primary login window and rebuild clean wallpaper-only backdrops for all secondary monitors.
    fn sync_monitors(&self) {
        let Some(display) = gdk::Display::default() else { return };
        let (monitors, primary) = monitor_candidates(&display, &self.primary_pref);
        if gtk4_layer_shell::is_supported() {
            self.window.set_monitor(primary.as_ref());
        }
        let old: Vec<gtk::ApplicationWindow> = self.backdrops.borrow_mut().drain(..).collect();
        for win in old {
            win.close();
        }
        if !gtk4_layer_shell::is_supported() {
            return;
        }
        let mut next = Vec::new();
        for monitor in monitors {
            if primary.as_ref().is_some_and(|p| p == &monitor) {
                continue;
            }
            next.push(build_secondary_backdrop_window(&self.app, &monitor, &self.wallpaper));
        }
        *self.backdrops.borrow_mut() = next;
    }

    fn close_all(&self) {
        let old: Vec<gtk::ApplicationWindow> = self.backdrops.borrow_mut().drain(..).collect();
        for win in old {
            win.close();
        }
        self.window.close();
        self.app.quit();
    }

    fn wire_signals(self: &Rc<Self>, caps_lbl: &gtk::Label) {
        let pw = self.password_entry.clone();
        self.user_entry.connect_activate(move |_| {
            pw.grab_focus();
        });

        let s_user = Rc::clone(self);
        self.user_entry.connect_changed(move |_| {
            s_user.refresh_pin_placeholder();
        });

        let s_pw = Rc::clone(self);
        self.password_entry.connect_changed(move |entry| {
            if s_pw.busy.get() {
                return;
            }
            let text = entry.text().to_string();
            let username = s_pw.selected_username();
            let meta = neodesk_pam::pin::read_system_pin_meta(&username);
            if neodesk_pam::pin::should_auto_submit(meta, false, &text) {
                s_pw.begin_login();
            }
        });

        let s_submit = Rc::clone(self);
        self.submit_btn.connect_clicked(move |_| s_submit.begin_login());

        let s_activate = Rc::clone(self);
        self.password_entry.connect_activate(move |_| s_activate.begin_login());

        let keys = gtk::EventControllerKey::new();
        let s_key = Rc::clone(self);
        let caps = caps_lbl.clone();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let locked = mods.contains(gdk::ModifierType::LOCK_MASK);
            caps.set_visible(locked);
            if key == gdk::Key::Escape {
                s_key.password_entry.set_text("");
                s_key.set_status("", false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn poll_touchid(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(TOUCHID_POLL_MS), move || {
            let Some(state) = weak.upgrade() else { return glib::ControlFlow::Break };
            let locked = touchid_is_locked();
            if state.touchid_locked.replace(locked) != locked {
                state.touchid_banner.set_visible(locked);
                state.refresh_pin_placeholder();
            }
            glib::ControlFlow::Continue
        });
    }

    fn refresh_pin_placeholder(&self) {
        let username = self.selected_username();
        let has_pin = neodesk_pam::pin::read_system_pin_meta(&username).is_some_and(|m| m.enabled);
        self.password_entry
            .set_placeholder_text(Some(password_placeholder_with_pin(self.touchid_locked.get(), has_pin)));
    }

    fn selected_username(&self) -> String {
        self.user_entry.text().trim().to_owned()
    }

    fn selected_session(&self) -> SessionEntry {
        let idx = usize::try_from(self.session_drop.selected()).unwrap_or(0);
        self.sessions.get(idx).cloned().unwrap_or_else(|| SessionEntry {
            name: "NeoDesk".to_owned(),
            cmd: vec!["/usr/bin/neodesk-comp".to_owned(), "--auto".to_owned(), "--quiet".to_owned()],
            desktop_name: "neodesk".to_owned(),
        })
    }

    fn set_status(&self, text: &str, is_error: bool) {
        self.status_lbl.set_label(text);
        self.status_lbl.set_visible(!text.is_empty());
        if is_error {
            self.status_lbl.add_css_class("error");
        } else {
            self.status_lbl.remove_css_class("error");
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.user_entry.set_sensitive(!busy);
        self.password_entry.set_sensitive(!busy);
        self.submit_btn.set_sensitive(!busy);
        self.session_drop.set_sensitive(!busy);
    }

    fn begin_login(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let username = self.selected_username();
        if username.is_empty() {
            self.set_status("Enter a username", true);
            self.user_entry.grab_focus();
            return;
        }
        let password = self.password_entry.text().to_string();
        if password.is_empty() && self.touchid_locked.get() {
            self.set_status("Touch ID is locked. Enter your password.", true);
            self.password_entry.grab_focus();
            return;
        }
        let Some(socket) = self.socket.clone() else {
            self.set_status("Preview mode (GREETD_SOCK not set)", true);
            return;
        };

        let session = self.selected_session();
        let env = vec![
            "XDG_SESSION_TYPE=wayland".to_owned(),
            "NEODESK_SILENT_SESSION=1".to_owned(),
            format!("XDG_CURRENT_DESKTOP={}", session.name),
            format!("DESKTOP_SESSION={}", session.desktop_name),
        ];

        self.set_busy(true);
        self.set_status(if password.is_empty() { "Touch the Touch ID sensor…" } else { "Logging in…" }, false);

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        thread::spawn(move || {
            let outcome = GreetdClient::authenticate_and_start(&socket, &username, &password, session.cmd, env);
            let _ = tx.send(outcome);
        });

        let state = Rc::clone(self);
        glib::timeout_add_local(Duration::from_millis(RESULT_POLL_MS), move || match rx.try_recv() {
            Ok(Ok(())) => {
                state.set_status("Starting session…", false);
                state.close_all();
                glib::ControlFlow::Break
            }
            Ok(Err(err)) => {
                state.set_busy(false);
                state.password_entry.set_text("");
                state.set_status(&err, true);
                state.password_entry.grab_focus();
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                state.set_busy(false);
                state.set_status("Authentication worker exited unexpectedly", true);
                glib::ControlFlow::Break
            }
        });
    }
}

fn password_placeholder(touchid_locked: bool) -> &'static str {
    password_placeholder_with_pin(touchid_locked, false)
}

fn password_placeholder_with_pin(touchid_locked: bool, has_pin: bool) -> &'static str {
    match (touchid_locked, has_pin) {
        (true, true) => "PIN or password (Touch ID locked)",
        (true, false) => "Password (Touch ID locked)",
        (false, true) => "PIN, password, or Enter for Touch ID",
        (false, false) => "Password, or Enter for Touch ID",
    }
}

fn build_backdrop(wallpaper: &str) -> gtk::Overlay {
    let overlay = gtk::Overlay::new();
    let path = Path::new(wallpaper);
    if !wallpaper.is_empty() && path.is_file() {
        let picture = gtk::Picture::for_filename(path);
        // NeoDesk's built-in Arc Burst Eclipse wallpapers sit on pure #000000 black, so Contain guarantees zero
        // emblem clipping across every screen shape (32:9 ultrawide through portrait) with seamless black margins.
        if neodesk_core::theme::is_builtin_theme_wallpaper(path) {
            picture.set_content_fit(gtk::ContentFit::Contain);
            overlay.add_css_class("greeter-builtin-backdrop");
        } else {
            picture.set_content_fit(gtk::ContentFit::Cover);
        }
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        overlay.set_child(Some(&picture));
    } else {
        let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);
        overlay.set_child(Some(&backdrop));
    }
    overlay
}

fn build_topbar(cfg: &GreeterConfig, sessions: &[SessionEntry]) -> (gtk::Box, gtk::DropDown) {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("greeter-topbar");
    bar.set_hexpand(true);
    bar.set_valign(gtk::Align::Start);

    let lbl = gtk::Label::builder().label("Session").css_classes(["greeter-topbar-label"]).can_focus(false).build();
    let session_names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    let session_drop = gtk::DropDown::new(Some(gtk::StringList::new(&session_names)), gtk::Expression::NONE);
    session_drop.add_css_class("greeter-session-drop");
    session_drop.set_valign(gtk::Align::Center);
    session_drop.set_can_focus(false);
    if let Some(pos) = sessions.iter().position(|s| s.name.eq_ignore_ascii_case(&cfg.default_session)) {
        session_drop.set_selected(u32::try_from(pos).unwrap_or(0));
    }
    session_drop.update_property(&[gtk::accessible::Property::Label("Desktop session")]);

    bar.append(&lbl);
    bar.append(&session_drop);
    (bar, session_drop)
}

struct CardParts {
    container: gtk::Box,
    user_entry: gtk::Entry,
    password_entry: gtk::PasswordEntry,
    submit_btn: gtk::Button,
    status_lbl: gtk::Label,
    caps_lbl: gtk::Label,
}

fn build_login_card(cfg: &GreeterConfig, users: &[UserAccount], touchid_locked: bool) -> CardParts {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 9);
    card.set_width_request(CARD_WIDTH);
    card.set_halign(gtk::Align::Center);
    card.add_css_class("greeter-card");

    let host = read_hostname();
    if !host.is_empty() {
        let host_lbl = gtk::Label::builder()
            .label(&host)
            .halign(gtk::Align::Center)
            .css_classes(["greeter-host"])
            .can_focus(false)
            .build();
        card.append(&host_lbl);
    }

    let initial_user =
        if cfg.hide_users { String::new() } else { users.first().map_or_else(String::new, |u| u.username.clone()) };
    let user_entry =
        gtk::Entry::builder().text(&initial_user).placeholder_text("Username").css_classes(["greeter-entry"]).build();
    user_entry.update_property(&[gtk::accessible::Property::Label("Username")]);
    card.append(&user_entry);

    let password_entry = gtk::PasswordEntry::builder()
        .placeholder_text(password_placeholder(touchid_locked))
        .show_peek_icon(true)
        .css_classes(["greeter-entry"])
        .build();
    password_entry.update_property(&[gtk::accessible::Property::Label("Password")]);
    card.append(&password_entry);

    let caps_lbl = gtk::Label::builder()
        .label("Caps Lock Is On")
        .halign(gtk::Align::Center)
        .visible(false)
        .can_focus(false)
        .css_classes(["greeter-caps"])
        .build();
    card.append(&caps_lbl);

    let submit_btn = gtk::Button::builder().label("Log In").css_classes(["greeter-submit"]).build();
    card.append(&submit_btn);

    let status_lbl = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .visible(false)
        .can_focus(false)
        .css_classes(["greeter-status"])
        .build();
    card.append(&status_lbl);

    CardParts { container: card, user_entry, password_entry, submit_btn, status_lbl, caps_lbl }
}

fn build_touchid_banner(visible: bool) -> gtk::Box {
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    banner.set_width_request(CARD_WIDTH);
    banner.set_halign(gtk::Align::Center);
    banner.add_css_class("greeter-touchid-banner");
    banner.set_visible(visible);

    let text = gtk::Label::builder()
        .label(
            "Touch ID is locked after a power loss. Log in with your password, then log into macOS once to turn it \
             back on.",
        )
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .max_width_chars(34)
        .can_focus(false)
        .css_classes(["greeter-touchid-text"])
        .build();
    banner.append(&text);
    banner
}

fn build_power_bar() -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    bar.set_halign(gtk::Align::Center);
    bar.add_css_class("greeter-power-bar");

    for (label, verb) in [("Shut down", "poweroff"), ("Restart", "reboot"), ("Sleep", "suspend")] {
        let btn = gtk::Button::builder().label(label).can_focus(false).css_classes(["greeter-power-btn"]).build();
        btn.connect_clicked(move |_| {
            let _ = Command::new("systemctl").arg(verb).spawn();
        });
        bar.append(&btn);
    }
    bar
}

fn update_clock(clock_lbl: &gtk::Label, date_lbl: &gtk::Label, clock_24h: bool) {
    let Ok(now) = glib::DateTime::now_local() else { return };
    let fmt = if clock_24h { "%H:%M" } else { "%I:%M %p" };
    if let Ok(t) = now.format(fmt) {
        clock_lbl.set_label(t.as_str().trim_start_matches('0'));
    }
    if let Ok(d) = now.format("%A, %B %-d") {
        date_lbl.set_label(d.as_str());
    }
}
