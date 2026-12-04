// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fullscreen frosted-glass GTK 4 login screen for `neodesk-greeter` matching NeoDesk's lock screen aesthetic.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use neodesk_core::theme::{model as theme_model, recolour};

use crate::protocol::GreetdClient;
use crate::sessions::{GreeterConfig, SessionEntry, UserAccount, discover_system_sessions, discover_system_users};

const CLOCK_POLL_MS: u64 = 1000;
const RESULT_POLL_MS: u64 = 40;
const CARD_WIDTH: i32 = 380;

const CSS: &str = r#"
window.greeter-app { background: radial-gradient(circle at 30% 20%, #2d1820 0%, #12090d 72%, #0a0507 100%);
                     color: #f8ebe8; }
.greeter-scrim { background: rgba(12, 6, 9, 0.42); }
.greeter-clock { font-size: 62pt; font-weight: 300; color: #fdf2f0; letter-spacing: -0.02em;
                 font-feature-settings: "tnum"; text-shadow: 0 4px 24px rgba(0, 0, 0, 0.55); }
.greeter-date { font-size: 14pt; font-weight: 500; color: rgba(245, 224, 220, 0.82); margin-bottom: 24px;
                text-shadow: 0 2px 12px rgba(0, 0, 0, 0.45); }

.greeter-card { background: rgba(30, 17, 22, 0.78); border: 1px solid rgba(183, 110, 121, 0.36);
                border-radius: 22px; padding: 28px 30px; box-shadow: 0 22px 60px rgba(0, 0, 0, 0.52); }
.greeter-avatar { background: linear-gradient(145deg, #c98591 0%, #8f4e59 100%); color: #160c0f;
                  border-radius: 999px; min-width: 72px; min-height: 72px; font-size: 22pt; font-weight: bold; }
.greeter-user-title { font-size: 15pt; font-weight: bold; color: #fdf2f0; margin-top: 6px; }
.greeter-entry { background: rgba(255, 255, 255, 0.08); color: #fdf2f0;
                 border: 1px solid rgba(183, 110, 121, 0.34); border-radius: 12px; padding: 8px 12px;
                 min-height: 36px; font-size: 11pt; }
.greeter-entry:focus-within { border-color: #d4949f; background: rgba(255, 255, 255, 0.11); }
.greeter-submit { background: #b76e79; color: #160c0f; font-weight: bold; border-radius: 12px;
                  min-height: 40px; border: none; font-size: 11pt; box-shadow: none; }
.greeter-submit:hover { background: #c98591; }
.greeter-submit:disabled { opacity: 0.45; }

.greeter-status { font-size: 9.5pt; color: rgba(240, 212, 207, 0.78); min-height: 20px; }
.greeter-status.error { color: #f59ba3; font-weight: 600; }
.greeter-caps { font-size: 8.5pt; font-weight: bold; color: #f7c78a; }
.greeter-session dropdown button { background: rgba(255, 255, 255, 0.06); color: #f0d4cf;
                                   border: 1px solid rgba(183, 110, 121, 0.28); border-radius: 10px;
                                   min-height: 32px; box-shadow: none; }
.greeter-power-bar { margin: 22px; }
.greeter-power-btn { background: rgba(30, 17, 22, 0.72); color: #f0d4cf;
                     border: 1px solid rgba(183, 110, 121, 0.30); border-radius: 999px;
                     padding: 6px 14px; font-size: 9.5pt; box-shadow: none; }
.greeter-power-btn:hover { background: rgba(183, 110, 121, 0.32); border-color: rgba(224, 191, 184, 0.45); }
"#;

/// Install the active NeoDesk theme-recoloured greeter CSS on `display`.
pub fn install_style(display: &gdk::Display, theme_name: &str) {
    let css = theme_model::builtin(theme_name)
        .and_then(|theme| recolour::recolour(CSS, &theme))
        .unwrap_or_else(|_| CSS.to_owned());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css);
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

/// Top-level fullscreen NeoDesk Greeter window controller.
pub struct GreeterWindow {
    window: gtk::ApplicationWindow,
    socket: Option<PathBuf>,
    users: Vec<UserAccount>,
    sessions: Vec<SessionEntry>,
    busy: Cell<bool>,

    avatar_lbl: gtk::Label,
    user_drop: Option<gtk::DropDown>,
    user_entry: Option<gtk::Entry>,
    session_drop: gtk::DropDown,
    password_entry: gtk::PasswordEntry,
    submit_btn: gtk::Button,
    status_lbl: gtk::Label,
}

impl GreeterWindow {
    /// Build and present the fullscreen login window.
    pub fn open(app: &gtk::Application, cfg: &GreeterConfig, socket: Option<PathBuf>) {
        let users = discover_system_users();
        let sessions = discover_system_sessions();

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("NeoDesk Login")
            .decorated(false)
            .css_classes(["greeter-app"])
            .build();
        window.fullscreen();

        let overlay = gtk::Overlay::new();
        if !cfg.wallpaper.is_empty() && Path::new(&cfg.wallpaper).is_file() {
            let picture = gtk::Picture::for_filename(&cfg.wallpaper);
            picture.set_content_fit(gtk::ContentFit::Cover);
            picture.set_hexpand(true);
            picture.set_vexpand(true);
            overlay.set_child(Some(&picture));
        } else {
            let backdrop = gtk::Box::new(gtk::Orientation::Vertical, 0);
            backdrop.set_hexpand(true);
            backdrop.set_vexpand(true);
            overlay.set_child(Some(&backdrop));
        }

        let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scrim.add_css_class("greeter-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);

        let center = gtk::Box::new(gtk::Orientation::Vertical, 4);
        center.set_halign(gtk::Align::Center);
        center.set_valign(gtk::Align::Center);
        center.set_vexpand(true);

        let clock_lbl = gtk::Label::builder().css_classes(["greeter-clock"]).build();
        let date_lbl = gtk::Label::builder().css_classes(["greeter-date"]).build();
        update_clock(&clock_lbl, &date_lbl, cfg.clock_24h);
        let c_lbl = clock_lbl.clone();
        let d_lbl = date_lbl.clone();
        let use_24h = cfg.clock_24h;
        glib::timeout_add_local(Duration::from_millis(CLOCK_POLL_MS), move || {
            update_clock(&c_lbl, &d_lbl, use_24h);
            glib::ControlFlow::Continue
        });

        let card = build_login_card(cfg, &users, &sessions);
        center.append(&clock_lbl);
        center.append(&date_lbl);
        center.append(&card.container);

        scrim.append(&center);
        scrim.append(&build_power_bar());
        overlay.add_overlay(&scrim);
        window.set_child(Some(&overlay));

        let state = Rc::new(Self {
            window,
            socket,
            users,
            sessions,
            busy: Cell::new(false),
            avatar_lbl: card.avatar_lbl,
            user_drop: card.user_drop,
            user_entry: card.user_entry,
            session_drop: card.session_drop,
            password_entry: card.password_entry,
            submit_btn: card.submit_btn,
            status_lbl: card.status_lbl,
        });
        state.wire_signals(&card.caps_lbl);
        state.window.present();
        if let Some(ref entry) = state.user_entry {
            entry.grab_focus();
        } else {
            state.password_entry.grab_focus();
        }
    }

    fn wire_signals(self: &Rc<Self>, caps_lbl: &gtk::Label) {
        if let Some(ref drop) = self.user_drop {
            let s = Rc::clone(self);
            drop.connect_selected_notify(move |dd| {
                let idx = usize::try_from(dd.selected()).unwrap_or(0);
                if let Some(u) = s.users.get(idx) {
                    s.avatar_lbl.set_label(&u.initials());
                }
            });
        }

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

    fn selected_username(&self) -> String {
        if let Some(ref entry) = self.user_entry {
            return entry.text().trim().to_owned();
        }
        if let Some(ref drop) = self.user_drop {
            let idx = usize::try_from(drop.selected()).unwrap_or(0);
            if let Some(u) = self.users.get(idx) {
                return u.username.clone();
            }
        }
        String::new()
    }

    fn selected_session(&self) -> SessionEntry {
        let idx = usize::try_from(self.session_drop.selected()).unwrap_or(0);
        self.sessions.get(idx).cloned().unwrap_or_else(|| SessionEntry {
            name: "Hyprland".to_owned(),
            cmd: vec!["Hyprland".to_owned()],
            desktop_name: "hyprland".to_owned(),
        })
    }

    fn set_status(&self, text: &str, is_error: bool) {
        self.status_lbl.set_label(text);
        if is_error {
            self.status_lbl.add_css_class("error");
        } else {
            self.status_lbl.remove_css_class("error");
        }
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.password_entry.set_sensitive(!busy);
        self.submit_btn.set_sensitive(!busy);
        self.session_drop.set_sensitive(!busy);
        if let Some(ref d) = self.user_drop {
            d.set_sensitive(!busy);
        }
        if let Some(ref e) = self.user_entry {
            e.set_sensitive(!busy);
        }
    }

    fn begin_login(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let username = self.selected_username();
        if username.is_empty() {
            self.set_status("Enter a username", true);
            return;
        }
        let Some(socket) = self.socket.clone() else {
            self.set_status("GREETD_SOCK is not set (preview mode)", true);
            return;
        };

        let password = self.password_entry.text().to_string();
        let session = self.selected_session();
        let env = vec![
            "XDG_SESSION_TYPE=wayland".to_owned(),
            format!("XDG_CURRENT_DESKTOP={}", session.name),
            format!("DESKTOP_SESSION={}", session.desktop_name),
        ];

        self.set_busy(true);
        self.set_status("Signing in…", false);

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        thread::spawn(move || {
            let outcome = GreetdClient::authenticate_and_start(&socket, &username, &password, session.cmd, env);
            let _ = tx.send(outcome);
        });

        let state = Rc::clone(self);
        glib::timeout_add_local(Duration::from_millis(RESULT_POLL_MS), move || match rx.try_recv() {
            Ok(Ok(())) => {
                state.set_status("Starting session…", false);
                state.window.close();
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

struct CardParts {
    container: gtk::Box,
    avatar_lbl: gtk::Label,
    user_drop: Option<gtk::DropDown>,
    user_entry: Option<gtk::Entry>,
    session_drop: gtk::DropDown,
    password_entry: gtk::PasswordEntry,
    submit_btn: gtk::Button,
    status_lbl: gtk::Label,
    caps_lbl: gtk::Label,
}

fn build_login_card(cfg: &GreeterConfig, users: &[UserAccount], sessions: &[SessionEntry]) -> CardParts {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 12);
    card.set_width_request(CARD_WIDTH);
    card.add_css_class("greeter-card");

    let initial_badge = users.first().map_or_else(|| "U".to_owned(), UserAccount::initials);
    let avatar_lbl =
        gtk::Label::builder().label(&initial_badge).halign(gtk::Align::Center).css_classes(["greeter-avatar"]).build();
    card.append(&avatar_lbl);

    let (user_drop, user_entry) = if cfg.hide_users || users.is_empty() {
        let entry = gtk::Entry::builder().placeholder_text("Username").css_classes(["greeter-entry"]).build();
        entry.update_property(&[gtk::accessible::Property::Label("Username")]);
        card.append(&entry);
        (None, Some(entry))
    } else {
        let names: Vec<String> = users
            .iter()
            .map(|u| {
                if u.display_name == u.username {
                    u.username.clone()
                } else {
                    format!("{} ({})", u.display_name, u.username)
                }
            })
            .collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let drop = gtk::DropDown::new(Some(gtk::StringList::new(&refs)), gtk::Expression::NONE);
        drop.update_property(&[gtk::accessible::Property::Label("User account")]);
        card.append(&drop);
        (Some(drop), None)
    };

    let password_entry = gtk::PasswordEntry::builder()
        .placeholder_text("Password")
        .show_peek_icon(true)
        .css_classes(["greeter-entry"])
        .build();
    password_entry.update_property(&[gtk::accessible::Property::Label("Password")]);
    card.append(&password_entry);

    let caps_lbl = gtk::Label::builder()
        .label("Caps Lock is on")
        .halign(gtk::Align::Start)
        .visible(false)
        .css_classes(["greeter-caps"])
        .build();
    card.append(&caps_lbl);

    let submit_btn = gtk::Button::builder().label("Sign In").css_classes(["greeter-submit"]).build();
    card.append(&submit_btn);

    let status_lbl =
        gtk::Label::builder().halign(gtk::Align::Center).wrap(true).css_classes(["greeter-status"]).build();
    card.append(&status_lbl);

    let session_names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    let session_drop = gtk::DropDown::new(Some(gtk::StringList::new(&session_names)), gtk::Expression::NONE);
    if let Some(pos) = sessions.iter().position(|s| s.name.eq_ignore_ascii_case(&cfg.default_session)) {
        session_drop.set_selected(u32::try_from(pos).unwrap_or(0));
    }
    session_drop.update_property(&[gtk::accessible::Property::Label("Desktop session")]);
    let session_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    session_box.set_halign(gtk::Align::Center);
    session_box.add_css_class("greeter-session");
    session_box.append(&gtk::Label::builder().label("Session").css_classes(["greeter-status"]).build());
    session_box.append(&session_drop);
    card.append(&session_box);

    CardParts {
        container: card,
        avatar_lbl,
        user_drop,
        user_entry,
        session_drop,
        password_entry,
        submit_btn,
        status_lbl,
        caps_lbl,
    }
}

fn build_power_bar() -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.set_halign(gtk::Align::End);
    bar.add_css_class("greeter-power-bar");

    for (label, verb) in [("Sleep", "suspend"), ("Restart", "reboot"), ("Shut down", "poweroff")] {
        let btn = gtk::Button::builder().label(label).css_classes(["greeter-power-btn"]).build();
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
