// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fullscreen frosted-glass GTK 4 login screen for `neodesk-greeter`, matching `neodesk-lock` 1:1 with the same
//! minimalist centered clock, glowing frosted-glass card, single-pill password/PIN input, top-right battery pill,
//! slide-up on-screen keyboard, understated bottom power pills, and hardware-gated Touch ID / fingerprint detection.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell as _};
use neodesk_core::backdrop;
use neodesk_core::biometric::{
    BiometricKind, BiometricStatus, T2_SEP_LOCKED_MESSAGE, TOUCHID_STATUS_PATH, classify_biometric_kind,
    greeter_biometric_prompt, greeter_empty_password_error, greeter_placeholder, read_dmi_vendor,
    read_touchid_status_locked,
};
use neodesk_core::compositor::{PrimaryCandidate, choose_primary_monitor};
use neodesk_core::theme::model::{self as theme_model, Theme};
use neodesk_core::theme::render::neodesk_css;
use neodesk_pam::refusal::Proof;
use zbus::{OwnedObjectPath, OwnedVariant};

use crate::protocol::GreetdClient;
use crate::sessions::{GreeterConfig, SessionEntry, UserAccount, discover_system_sessions, discover_system_users};

const CLOCK_POLL_MS: u64 = 1000;
const BATTERY_POLL_TICKS: u32 = 30;
const TOUCHID_POLL_MS: u64 = 3000;
const RESULT_POLL_MS: u64 = 40;
const CARD_WIDTH: i32 = 272;
const INPUT_RADIUS: i64 = 12;
const CAPSLOCK_COLOR: &str = "#e8c27f";
const FAIL_COLOR: &str = "#e8737c";

const FPRINT_BUS: &str = "net.reactivated.Fprint";
const FPRINT_MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const FPRINT_MANAGER: &str = "net.reactivated.Fprint.Manager";
const FPRINT_DEVICE: &str = "net.reactivated.Fprint.Device";
const DBUS_PROPS: &str = "org.freedesktop.DBus.Properties";

/// Frosted-glass stylesheet synchronized 1:1 with `neodesk-lock`.
const GREETER_CSS_TEMPLATE: &str = r#"
window.greeter-app { background-color: @BG@; color: @HI@; }
window.greeter-app *, window.greeter-app *:focus, window.greeter-app *:focus-visible, window.greeter-app *:focus-within {
    outline: none; outline-width: 0; -gtk-icon-shadow: none;
}
.greeter-builtin-backdrop { background-color: #000000; }
.greeter-scrim { background: radial-gradient(circle at 50% 48%, rgba(0, 0, 0, 0.14) 0%, rgba(0, 0, 0, 0.48) 100%); }
.greeter-clock {
    font-size: 68px; font-weight: 700; letter-spacing: -0.5px; font-feature-settings: "tnum";
    color: @LIGHT@; text-shadow: 0 3px 18px rgba(0, 0, 0, 0.55);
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
button.greeter-user-chip {
    background: transparent; border: none; box-shadow: none; padding: 0 6px 2px 6px; min-height: 0;
    color: @LIGHT@; font-size: 13px; font-weight: 600; letter-spacing: 0.2px;
}
button.greeter-user-chip:hover { color: @HI@; }
entry.greeter-input {
    min-width: 244px; min-height: 36px; padding: 0 12px; border-radius: @RADIUS@px;
    background-color: @BASE@; background-image: none; color: @HI@; caret-color: @LIGHT@;
    font-size: 13.5px; font-weight: 500; border: 1.5px solid @ACCENT@; box-shadow: none;
    transition: border-color 140ms ease;
}
entry.greeter-input text { background: transparent; color: @HI@; caret-color: @LIGHT@; }
entry.greeter-input text selection { background-color: rgba(@ACCENT_RGB@, 0.36); color: @HI@; }
entry.greeter-input text placeholder { color: rgba(@LIGHT_RGB@, 0.56); }
entry.greeter-input image { color: rgba(@LIGHT_RGB@, 0.72); background: transparent; border: none; box-shadow: none; }
entry.greeter-input image:hover { color: @HI@; }
entry.greeter-input.checking { border-color: @LIGHT@; }
entry.greeter-input.capslock { border-color: @CAPSLOCK@; }
entry.greeter-input.failed { border-color: @FAIL@; }
.greeter-status { font-size: 12.5px; font-weight: 500; color: @LIGHT@; margin-top: 2px; }
.greeter-status.failed { color: @FAIL@; }
.greeter-status.capslock { color: @CAPSLOCK@; }
.greeter-pill {
    background: rgba(@BG_RGB@, 0.84); border: 1px solid rgba(@ACCENT_RGB@, 0.45);
    border-radius: 999px; padding: 6px 14px; color: @LIGHT@; font-size: 12px; font-weight: 600;
}
.greeter-session-drop button {
    min-height: 28px; padding: 4px 12px; border-radius: 999px;
    background: rgba(@BG_RGB@, 0.84); color: @LIGHT@; border: 1px solid rgba(@ACCENT_RGB@, 0.45);
    font-size: 12px; font-weight: 600; box-shadow: none;
}
.greeter-session-drop button:hover { background: rgba(@ACCENT_RGB@, 0.28); color: @HI@; border-color: @ACCENT@; }
.greeter-session-drop popover contents {
    background: rgba(@BG_RGB@, 0.96); color: @HI@; border: 1px solid @ACCENT@; border-radius: 10px; padding: 4px;
}
.greeter-session-drop popover listview row { padding: 5px 10px; border-radius: 6px; color: @HI@; }
.greeter-session-drop popover listview row:hover,
.greeter-session-drop popover listview row:selected { background: rgba(@ACCENT_RGB@, 0.28); color: @HI@; }
button.greeter-osk-toggle {
    background: rgba(@BG_RGB@, 0.86); border: 1px solid rgba(@ACCENT_RGB@, 0.50);
    border-radius: 999px; color: @LIGHT@; padding: 6px 12px; font-size: 12px; box-shadow: none;
}
button.greeter-osk-toggle:hover { background: rgba(@ACCENT_RGB@, 0.30); }
.greeter-keypad {
    background: rgba(@BG_RGB@, 0.94); border: 1.5px solid rgba(@ACCENT_RGB@, 0.45);
    border-radius: 16px; padding: 10px 12px;
}
button.greeter-key {
    background: rgba(255, 255, 255, 0.08); color: @HI@; border: 1px solid rgba(@ACCENT_RGB@, 0.25);
    border-radius: 8px; min-width: 34px; min-height: 34px; padding: 0 8px; font-weight: 600; box-shadow: none;
}
button.greeter-key:hover { background: rgba(@ACCENT_RGB@, 0.32); }
.greeter-touchid-banner {
    background: rgba(@BG_RGB@, 0.94); border: 1px solid @ACCENT@; border-radius: 14px;
    padding: 10px 14px; margin-top: 14px; box-shadow: 0 8px 24px rgba(0, 0, 0, 0.42);
}
.greeter-touchid-text { color: @LIGHT@; font-size: 12.5px; }
button.greeter-power-btn {
    min-width: 88px; min-height: 30px; padding: 4px 14px; border-radius: 999px;
    background-color: rgba(@BG_RGB@, 0.84); background-image: none; color: @LIGHT@;
    border: 1px solid rgba(@ACCENT_RGB@, 0.45); font-size: 12px; font-weight: 600; box-shadow: none;
    transition: background-color 120ms ease, color 120ms ease, border-color 120ms ease;
}
button.greeter-power-btn:hover { background-color: rgba(@ACCENT_RGB@, 0.30); color: @HI@; border-color: @ACCENT@; }
"#;

/// Build theme-matched CSS for the greeter from the active NeoDesk [`Theme`].
#[must_use]
pub fn build_css(theme: &Theme) -> String {
    let base = GREETER_CSS_TEMPLATE
        .replace("@ACCENT@", &theme.accent.hex())
        .replace("@ACCENT_RGB@", &theme.accent.triplet())
        .replace("@LIGHT@", &theme.light.hex())
        .replace("@LIGHT_RGB@", &theme.light.triplet())
        .replace("@HI@", &theme.hi.hex())
        .replace("@BASE@", &theme.base.hex())
        .replace("@BG@", &theme.bg.hex())
        .replace("@BG_RGB@", &theme.bg.triplet())
        .replace("@RADIUS@", &INPUT_RADIUS.to_string())
        .replace("@CAPSLOCK@", CAPSLOCK_COLOR)
        .replace("@FAIL@", FAIL_COLOR);
    format!("{base}\n{}", neodesk_css::render_tooltip_css(theme))
}

/// Install the active NeoDesk theme CSS on `display`, prevent small-font top-row clipping (`#159`),
/// sync system interface font/icon defaults (`#163`), and disable GTK's automatic entry text selection on focus.
pub fn install_style(display: &gdk::Display, theme_name: &str) {
    let settings = gtk::Settings::for_display(display);
    settings.set_gtk_entry_select_on_focus(false);
    settings.set_gtk_font_rendering(gtk::FontRendering::Manual);
    settings.set_gtk_hint_font_metrics(true);
    if Path::new("/usr/share/glib-2.0/schemas/99-neodesk.gschema.override").is_file()
        && let Some(schema) =
            gio::SettingsSchemaSource::default().and_then(|s| s.lookup("org.gnome.desktop.interface", true))
    {
        let gs = gio::Settings::new("org.gnome.desktop.interface");
        if schema.has_key("font-name") {
            let font = gs.string("font-name");
            if !font.is_empty() {
                settings.set_gtk_font_name(Some(&font));
            }
        }
        if schema.has_key("icon-theme") {
            let icon = gs.string("icon-theme");
            if !icon.is_empty() {
                settings.set_gtk_icon_theme_name(Some(&icon));
            }
        }
    }
    let theme = theme_model::builtin(theme_name)
        .or_else(|_| theme_model::builtin("slate"))
        .unwrap_or_else(|_| fallback_theme());
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&build_css(&theme));
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
}

fn fallback_theme() -> Theme {
    theme_model::builtin("slate").unwrap_or_else(|_| unreachable!("slate is embedded at compile time"))
}

/// Read compact battery percentage & charging state directly from `power_supply` sysfs (matching `neodesk-lock`).
#[must_use]
pub fn read_battery_pill(power_supply: &Path) -> Option<String> {
    neodesk_core::battery::read_pill(power_supply)
}

async fn connect_system_bus() -> zbus::Result<zbus::Connection> {
    use std::os::unix::net::UnixStream;
    use zbus::address::transport::{Transport, UnixSocket};

    let address = zbus::Address::system()?;
    if let Transport::Unix(unix) = address.transport()
        && let UnixSocket::File(path) = unix.path()
    {
        let stream = UnixStream::connect(path).map_err(|err| zbus::Error::InputOutput(std::sync::Arc::new(err)))?;
        return zbus::connection::Builder::unix_stream(stream).build().await;
    }
    zbus::connection::Builder::address(address).build().await
}

/// Probe `fprintd` over System D-Bus without WirePlumber so Touch ID / fingerprint hints are shown strictly when a
/// real sensor exists on the machine and `username` has enrolled fingers.
async fn probe_user_biometric(username: &str) -> BiometricStatus {
    let Ok(bus) = connect_system_bus().await else {
        return BiometricStatus::none();
    };
    let Ok(dev_msg) =
        bus.call_method(Some(FPRINT_BUS), FPRINT_MANAGER_PATH, Some(FPRINT_MANAGER), "GetDefaultDevice", &()).await
    else {
        return BiometricStatus::none();
    };
    let Ok((device_path,)) = dev_msg.body().deserialize::<(OwnedObjectPath,)>() else {
        return BiometricStatus::none();
    };
    let device = device_path.to_string();
    let name = bus
        .call_method(Some(FPRINT_BUS), device.as_str(), Some(DBUS_PROPS), "Get", &(FPRINT_DEVICE, "name"))
        .await
        .ok()
        .and_then(|m| m.body().deserialize::<(OwnedVariant,)>().ok())
        .and_then(|(v,)| String::try_from(v).ok())
        .unwrap_or_default();
    let t2_path = Path::new(TOUCHID_STATUS_PATH);
    let kind = classify_biometric_kind(&name, &read_dmi_vendor(), t2_path.exists());
    let enrolled = if username.trim().is_empty() {
        false
    } else {
        bus.call_method(Some(FPRINT_BUS), device.as_str(), Some(FPRINT_DEVICE), "ListEnrolledFingers", &(username,))
            .await
            .ok()
            .and_then(|m| m.body().deserialize::<(Vec<String>,)>().ok())
            .is_some_and(|(fingers,)| !fingers.is_empty())
    };
    let t2_sep_locked = matches!(kind, BiometricKind::TouchId) && read_touchid_status_locked(t2_path);
    BiometricStatus { device_present: true, kind, enrolled, t2_sep_locked }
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
    caps_lock: Cell<bool>,
    failed: Cell<bool>,
    biometric: Cell<BiometricStatus>,
    probe_gen: Cell<u64>,
    clock_ticks: Cell<u32>,

    user_chip: gtk::Button,
    user_entry: gtk::Entry,
    session_drop: gtk::DropDown,
    password_entry: gtk::Entry,
    status_lbl: gtk::Label,
    touchid_banner: gtk::Box,
    battery_label: Option<gtk::Label>,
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

    let overlay = build_backdrop(wallpaper, Some(monitor));
    let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
    scrim.add_css_class("greeter-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    overlay.add_overlay(&scrim);
    win.set_child(Some(&overlay));
    win.present();
    win
}

fn build_touch_keypad(user_entry: &gtk::Entry, password_entry: &gtk::Entry) -> gtk::Revealer {
    let rows: [&[&str]; 4] = [
        &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
        &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
        &["a", "s", "d", "f", "g", "h", "j", "k", "l", "\u{232b}"],
        &["z", "x", "c", "v", "b", "n", "m", "Space", "\u{21b5}"],
    ];
    let outer = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .css_classes(["greeter-keypad"])
        .build();
    for row in rows {
        let rbox =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(5).halign(gtk::Align::Center).build();
        for &label in row {
            let btn = gtk::Button::builder().label(label).css_classes(["greeter-key"]).focusable(false).build();
            let u = user_entry.clone();
            let p = password_entry.clone();
            btn.connect_clicked(move |_| {
                let target = if WidgetExt::is_visible(&u) && u.has_focus() { &u } else { &p };
                match label {
                    "\u{232b}" => {
                        let mut text = target.text().to_string();
                        text.pop();
                        target.set_text(&text);
                        target.set_position(-1);
                    }
                    "\u{21b5}" => {
                        target.emit_activate();
                    }
                    "Space" => {
                        let mut text = target.text().to_string();
                        text.push(' ');
                        target.set_text(&text);
                        target.set_position(-1);
                    }
                    ch => {
                        let mut text = target.text().to_string();
                        text.push_str(ch);
                        target.set_text(&text);
                        target.set_position(-1);
                    }
                }
            });
            rbox.append(&btn);
        }
        outer.append(&rbox);
    }
    gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideUp)
        .reveal_child(false)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(64)
        .child(&outer)
        .build()
}

fn attach_greeter_accessories(
    overlay: &gtk::Overlay,
    cfg: &GreeterConfig,
    sessions: &[SessionEntry],
    user_entry: &gtk::Entry,
    password_entry: &gtk::Entry,
) -> (gtk::DropDown, Option<gtk::Label>) {
    let session_drop = build_session_pill(cfg, sessions);
    if sessions.len() > 1 {
        overlay.add_overlay(&session_drop);
    }

    let battery_label = read_battery_pill(Path::new("/sys/class/power_supply")).map(|bat_text| {
        let pill = gtk::Label::builder()
            .label(&bat_text)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(20)
            .margin_end(24)
            .css_classes(["greeter-pill"])
            .can_focus(false)
            .build();
        overlay.add_overlay(&pill);
        pill
    });

    overlay.add_overlay(&build_power_bar());

    let keypad_rev = build_touch_keypad(user_entry, password_entry);
    overlay.add_overlay(&keypad_rev);
    let osk_btn = gtk::Button::builder()
        .icon_name("input-keyboard-symbolic")
        .tooltip_text("On-Screen Keyboard")
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .margin_end(24)
        .margin_bottom(20)
        .focusable(false)
        .css_classes(["greeter-osk-toggle"])
        .build();
    osk_btn.update_property(&[gtk::accessible::Property::Label("Toggle Login Screen Keyboard")]);
    let rev_clone = keypad_rev.clone();
    osk_btn.connect_clicked(move |_| {
        rev_clone.set_reveal_child(!rev_clone.reveals_child());
    });
    overlay.add_overlay(&osk_btn);
    (session_drop, battery_label)
}

impl GreeterWindow {
    /// Build and present the fullscreen login window on the primary display, plus clean wallpaper backdrops on
    /// every secondary monitor when the compositor supports `wlr-layer-shell`.
    pub fn open(app: &gtk::Application, cfg: &GreeterConfig, socket: Option<PathBuf>) {
        let users = discover_system_users();
        let sessions = discover_system_sessions();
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
        let overlay = build_backdrop(&resolved_wallpaper, primary.as_ref());
        let scrim = gtk::Box::new(gtk::Orientation::Vertical, 0);
        scrim.add_css_class("greeter-scrim");
        scrim.set_hexpand(true);
        scrim.set_vexpand(true);
        overlay.add_overlay(&scrim);

        let center = gtk::Box::new(gtk::Orientation::Vertical, 0);
        center.set_halign(gtk::Align::Center);
        center.set_valign(gtk::Align::Center);
        center.set_spacing(4);

        let clock_lbl = gtk::Label::builder().css_classes(["greeter-clock"]).can_focus(false).build();
        let date_lbl = gtk::Label::builder().css_classes(["greeter-date"]).can_focus(false).build();
        update_clock(&clock_lbl, &date_lbl, cfg.clock_24h);

        let card = build_login_card(cfg, &users);
        let touchid_banner = build_touchid_banner(false);
        center.append(&clock_lbl);
        center.append(&date_lbl);
        center.append(&card.container);
        center.append(&touchid_banner);
        overlay.add_overlay(&center);

        let (session_drop, battery_label) =
            attach_greeter_accessories(&overlay, cfg, &sessions, &card.user_entry, &card.password_entry);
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
            caps_lock: Cell::new(false),
            failed: Cell::new(false),
            biometric: Cell::new(BiometricStatus::none()),
            probe_gen: Cell::new(0),
            clock_ticks: Cell::new(0),
            user_chip: card.user_chip,
            user_entry: card.user_entry,
            session_drop,
            password_entry: card.password_entry,
            status_lbl: card.status_lbl,
            touchid_banner,
            battery_label,
        });

        state.start_timers(clock_lbl, date_lbl, cfg.clock_24h);
        state.wire_signals();
        state.refresh_input_state();
        state.spawn_biometric_probe();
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

        if state.user_entry.text().trim().is_empty() {
            state.user_entry.grab_focus();
        } else {
            state.user_entry.select_region(0, 0);
            state.user_entry.set_position(-1);
            state.password_entry.grab_focus();
        }
    }

    fn start_timers(self: &Rc<Self>, clock_lbl: gtk::Label, date_lbl: gtk::Label, use_24h: bool) {
        let weak_clock = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(CLOCK_POLL_MS), move || {
            let Some(ctrl) = weak_clock.upgrade() else { return glib::ControlFlow::Break };
            update_clock(&clock_lbl, &date_lbl, use_24h);
            let ticks = ctrl.clock_ticks.get().wrapping_add(1);
            ctrl.clock_ticks.set(ticks);
            if ticks.is_multiple_of(BATTERY_POLL_TICKS)
                && let (Some(label), Some(text)) =
                    (&ctrl.battery_label, read_battery_pill(Path::new("/sys/class/power_supply")))
            {
                label.set_text(&text);
            }
            glib::ControlFlow::Continue
        });
        self.poll_touchid_lockout();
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

    fn wire_signals(self: &Rc<Self>) {
        let s_chip = Rc::clone(self);
        self.user_chip.connect_clicked(move |_| {
            let show_entry = !WidgetExt::is_visible(&s_chip.user_entry);
            s_chip.user_entry.set_visible(show_entry);
            if show_entry {
                s_chip.user_entry.grab_focus();
                s_chip.user_entry.set_position(-1);
            } else {
                s_chip.password_entry.grab_focus();
            }
        });

        let s_user_act = Rc::clone(self);
        self.user_entry.connect_activate(move |_| {
            let u = s_user_act.selected_username();
            if !u.is_empty() {
                s_user_act.user_chip.set_label(&u);
                s_user_act.user_chip.set_visible(true);
                s_user_act.user_entry.set_visible(false);
            }
            s_user_act.password_entry.grab_focus();
        });

        let s_user = Rc::clone(self);
        self.user_entry.connect_changed(move |_| {
            let u = s_user.selected_username();
            if !u.is_empty() {
                s_user.user_chip.set_label(&u);
            }
            s_user.biometric.set(BiometricStatus::none());
            s_user.refresh_input_state();
            s_user.spawn_biometric_probe();
        });

        let s_pw = Rc::clone(self);
        self.password_entry.connect_changed(move |entry| {
            if s_pw.busy.get() {
                return;
            }
            if s_pw.failed.replace(false) {
                s_pw.set_status("", false);
                s_pw.refresh_ring_classes();
            }
            let text = entry.text().to_string();
            let username = s_pw.selected_username();
            let meta = neodesk_pam::pin::read_system_pin_meta(&username);
            if neodesk_pam::pin::should_auto_submit(meta, false, &text) {
                s_pw.begin_login();
            }
        });

        let s_icon = Rc::clone(self);
        self.password_entry.connect_icon_press(move |_, pos| {
            if pos == gtk::EntryIconPosition::Secondary {
                s_icon.begin_login();
            }
        });

        let s_activate = Rc::clone(self);
        self.password_entry.connect_activate(move |_| s_activate.begin_login());

        if let Some(display) = gdk::Display::default()
            && let Some(seat) = display.default_seat()
            && let Some(keyboard) = seat.keyboard()
        {
            self.caps_lock.set(keyboard.is_caps_locked());
            let weak_caps = Rc::downgrade(self);
            keyboard.connect_caps_lock_state_notify(move |kb| {
                if let Some(ctrl) = weak_caps.upgrade() {
                    ctrl.caps_lock.set(kb.is_caps_locked());
                    ctrl.refresh_ring_classes();
                }
            });
        }

        let keys = gtk::EventControllerKey::new();
        let s_key = Rc::clone(self);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let locked = mods.contains(gdk::ModifierType::LOCK_MASK);
            if s_key.caps_lock.replace(locked) != locked {
                s_key.refresh_ring_classes();
            }
            if key == gdk::Key::Escape {
                s_key.password_entry.set_text("");
                s_key.failed.set(false);
                s_key.set_status("", false);
                s_key.refresh_ring_classes();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.window.add_controller(keys);
    }

    fn spawn_biometric_probe(self: &Rc<Self>) {
        let generation = self.probe_gen.get().wrapping_add(1);
        self.probe_gen.set(generation);
        let username = self.selected_username();
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let status = probe_user_biometric(&username).await;
            if let Some(ctrl) = weak.upgrade()
                && ctrl.probe_gen.get() == generation
            {
                ctrl.biometric.set(status);
                ctrl.refresh_input_state();
            }
        });
    }

    fn poll_touchid_lockout(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(TOUCHID_POLL_MS), move || {
            let Some(ctrl) = weak.upgrade() else { return glib::ControlFlow::Break };
            let mut status = ctrl.biometric.get();
            if status.device_present && matches!(status.kind, BiometricKind::TouchId) {
                let locked = read_touchid_status_locked(Path::new(TOUCHID_STATUS_PATH));
                if status.t2_sep_locked != locked {
                    status.t2_sep_locked = locked;
                    ctrl.biometric.set(status);
                    ctrl.refresh_input_state();
                }
            }
            glib::ControlFlow::Continue
        });
    }

    fn user_has_pin(&self) -> bool {
        let username = self.selected_username();
        neodesk_pam::pin::read_system_pin_meta(&username).is_some_and(|m| m.enabled)
    }

    fn refresh_input_state(&self) {
        let status = self.biometric.get();
        let username = self.selected_username();
        let has_pin = self.user_has_pin();
        let placeholder = if guest_allows_empty_login(&username, has_pin) && !self.busy.get() {
            "Press Enter for Guest session"
        } else if username == "guest" && has_pin && !self.busy.get() {
            "Enter Guest PIN"
        } else {
            greeter_placeholder(status, has_pin, self.busy.get())
        };
        self.password_entry.set_placeholder_text(Some(placeholder));
        self.touchid_banner.set_visible(status.show_t2_lockout());
        self.refresh_ring_classes();
    }

    fn refresh_ring_classes(&self) {
        for cls in ["checking", "capslock", "failed"] {
            self.password_entry.remove_css_class(cls);
            self.status_lbl.remove_css_class(cls);
        }
        if self.busy.get() {
            self.password_entry.add_css_class("checking");
        } else if self.failed.get() {
            self.password_entry.add_css_class("failed");
            self.status_lbl.add_css_class("failed");
        } else if self.caps_lock.get() {
            self.password_entry.add_css_class("capslock");
            self.status_lbl.add_css_class("capslock");
            if self.status_lbl.label().is_empty() {
                self.status_lbl.set_label("Caps Lock is on");
                self.status_lbl.set_visible(true);
            }
        } else if self.status_lbl.label() == "Caps Lock is on" {
            self.status_lbl.set_label("");
            self.status_lbl.set_visible(false);
        }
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
        self.failed.set(is_error);
        self.status_lbl.set_label(text);
        self.status_lbl.set_visible(!text.is_empty());
        self.refresh_ring_classes();
    }

    fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
        self.user_entry.set_editable(!busy);
        self.user_chip.set_sensitive(!busy);
        self.password_entry.set_editable(!busy);
        self.session_drop.set_sensitive(!busy);
        self.refresh_input_state();
    }

    fn begin_login(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let username = self.selected_username();
        if username.is_empty() {
            self.user_entry.set_visible(true);
            self.set_status("Enter a username", true);
            self.user_entry.grab_focus();
            return;
        }
        if let neodesk_core::restrictions::TimeAccessDecision::Denied(reason) =
            neodesk_core::restrictions::check_system_login_allowed(&username)
        {
            self.set_status(&reason, true);
            self.password_entry.set_text("");
            return;
        }
        let password = self.password_entry.text().to_string();
        let bio = self.biometric.get();
        let has_pin = self.user_has_pin();
        let guest_passwordless = guest_allows_empty_login(&username, has_pin);
        if password.is_empty() && !bio.can_authenticate() && !guest_passwordless {
            let msg = if username == "guest" && has_pin {
                "Enter Guest PIN"
            } else {
                greeter_empty_password_error(bio, has_pin)
            };
            self.set_status(msg, true);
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

        let proof = if !password.is_empty() {
            Proof::typed(has_pin)
        } else if bio.can_authenticate() {
            Proof::Finger
        } else {
            Proof::Nothing
        };

        self.set_busy(true);
        let busy_status = if guest_passwordless && password.is_empty() {
            "Starting Guest session…"
        } else if password.is_empty() {
            greeter_biometric_prompt(bio.kind)
        } else {
            "Checking…"
        };
        self.set_status(busy_status, false);

        let (tx, rx) = mpsc::channel::<Result<(), String>>();
        thread::spawn(move || {
            let outcome = GreetdClient::authenticate_and_start(&socket, &username, &password, proof, session.cmd, env);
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

/// Guest allows empty-password login only when no Guest PIN has been configured (`H282`).
#[must_use]
fn guest_allows_empty_login(username: &str, has_pin: bool) -> bool {
    username == "guest" && !has_pin
}

fn build_backdrop(wallpaper: &str, monitor: Option<&gdk::Monitor>) -> gtk::Overlay {
    let overlay = gtk::Overlay::new();
    let path = Path::new(wallpaper);
    if !wallpaper.is_empty() && path.is_file() {
        // NeoDesk's built-in Arc Burst Eclipse wallpapers sit on pure #000000 black, so Contain guarantees zero
        // emblem clipping across every screen shape (32:9 ultrawide through portrait) with seamless black margins.
        let fit = if neodesk_core::theme::is_builtin_theme_wallpaper(path) {
            overlay.add_css_class("greeter-builtin-backdrop");
            gtk::ContentFit::Contain
        } else {
            gtk::ContentFit::Cover
        };
        let shown = backdrop::load(path, fit, monitor.map_or((0, 0), backdrop::screen_size));
        let picture = gtk::Picture::builder().content_fit(fit).build();
        picture.set_paintable(shown.map(backdrop::Image::into_texture).ok().as_ref());
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        overlay.set_child(Some(&picture));
    } else {
        let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
        filler.set_hexpand(true);
        filler.set_vexpand(true);
        overlay.set_child(Some(&filler));
    }
    overlay
}

fn build_session_pill(cfg: &GreeterConfig, sessions: &[SessionEntry]) -> gtk::DropDown {
    let session_names: Vec<&str> = sessions.iter().map(|s| s.name.as_str()).collect();
    let session_drop = gtk::DropDown::new(Some(gtk::StringList::new(&session_names)), gtk::Expression::NONE);
    session_drop.add_css_class("greeter-session-drop");
    session_drop.set_halign(gtk::Align::Start);
    session_drop.set_valign(gtk::Align::Start);
    session_drop.set_margin_top(20);
    session_drop.set_margin_start(24);
    session_drop.set_can_focus(false);
    if let Some(pos) = sessions.iter().position(|s| s.name.eq_ignore_ascii_case(&cfg.default_session)) {
        session_drop.set_selected(u32::try_from(pos).unwrap_or(0));
    }
    neodesk_core::a11y::label_dropdown(&session_drop, "Desktop session", None);
    session_drop
}

struct CardParts {
    container: gtk::Box,
    user_chip: gtk::Button,
    user_entry: gtk::Entry,
    password_entry: gtk::Entry,
    status_lbl: gtk::Label,
}

fn build_login_card(cfg: &GreeterConfig, users: &[UserAccount]) -> CardParts {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 8);
    card.set_width_request(CARD_WIDTH);
    card.set_halign(gtk::Align::Center);
    card.add_css_class("greeter-card");

    let initial_user =
        if cfg.hide_users { String::new() } else { users.first().map_or_else(String::new, |u| u.username.clone()) };
    let show_user_entry = initial_user.is_empty();

    let user_chip = gtk::Button::builder()
        .label(&initial_user)
        .tooltip_text("Click to switch user")
        .halign(gtk::Align::Center)
        .visible(!show_user_entry)
        .focusable(false)
        .css_classes(["greeter-user-chip"])
        .build();
    card.append(&user_chip);

    let user_entry = gtk::Entry::builder()
        .text(&initial_user)
        .placeholder_text("Username")
        .hexpand(true)
        .height_request(36)
        .visible(show_user_entry)
        .css_classes(["greeter-input"])
        .build();
    EntryExt::set_alignment(&user_entry, 0.5);
    user_entry.update_property(&[gtk::accessible::Property::Label("Username")]);
    card.append(&user_entry);

    let password_entry = gtk::Entry::builder()
        .visibility(false)
        .input_purpose(gtk::InputPurpose::Password)
        .placeholder_text("Password")
        .hexpand(true)
        .height_request(36)
        .secondary_icon_name("go-next-symbolic")
        .secondary_icon_tooltip_text("Log in")
        .css_classes(["greeter-input"])
        .build();
    EntryExt::set_alignment(&password_entry, 0.5);
    password_entry.update_property(&[gtk::accessible::Property::Label("Password")]);
    card.append(&password_entry);

    let status_lbl = gtk::Label::builder()
        .halign(gtk::Align::Center)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .max_width_chars(34)
        .visible(false)
        .can_focus(false)
        .css_classes(["greeter-status"])
        .build();
    card.append(&status_lbl);

    CardParts { container: card, user_chip, user_entry, password_entry, status_lbl }
}

fn build_touchid_banner(visible: bool) -> gtk::Box {
    let banner = gtk::Box::new(gtk::Orientation::Vertical, 0);
    banner.set_width_request(CARD_WIDTH);
    banner.set_halign(gtk::Align::Center);
    banner.add_css_class("greeter-touchid-banner");
    banner.set_visible(visible);

    let text = gtk::Label::builder()
        .label(T2_SEP_LOCKED_MESSAGE)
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
    bar.set_valign(gtk::Align::End);
    bar.set_margin_bottom(20);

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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn greeter_css_matches_lock_screen_card_and_replaces_all_tokens() {
        let theme = theme_model::builtin("slate").expect("slate theme");
        let css = build_css(&theme);
        assert!(!css.contains('@'), "all CSS placeholders must be substituted");
        assert!(css.contains("border: 2px solid"));
        assert!(css.contains("font-size: 68px"));
        assert!(css.contains("entry.greeter-input.failed"));
        assert!(!css.contains(".greeter-topbar"), "legacy solid topbar must be removed");
    }

    #[test]
    fn read_battery_pill_parses_charging_and_discharging() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(read_battery_pill(dir.path()), None);

        // Peripheral mouse battery (scope=Device) must never show as the laptop battery pill.
        let mouse = dir.path().join("00_mouse");
        fs::create_dir(&mouse).expect("mkdir");
        fs::write(mouse.join("type"), "Battery\n").expect("type");
        fs::write(mouse.join("scope"), "Device\n").expect("scope");
        fs::write(mouse.join("capacity"), "12\n").expect("cap");
        fs::write(mouse.join("status"), "Discharging\n").expect("status");
        assert_eq!(read_battery_pill(dir.path()), None);

        let bat = dir.path().join("BAT0");
        fs::create_dir(&bat).expect("mkdir");
        fs::write(bat.join("type"), "Battery\n").expect("type");
        fs::write(bat.join("capacity"), "84\n").expect("cap");
        fs::write(bat.join("status"), "Discharging\n").expect("status");
        assert_eq!(read_battery_pill(dir.path()).as_deref(), Some("84%"));

        fs::write(bat.join("status"), "Charging\n").expect("charging");
        assert_eq!(read_battery_pill(dir.path()).as_deref(), Some("\u{26a1} 84%"));
    }

    #[test]
    fn guest_login_allows_empty_password_only_when_unprotected_by_pin() {
        assert!(guest_allows_empty_login("guest", false));
        assert!(!guest_allows_empty_login("guest", true));
        assert!(!guest_allows_empty_login("alice", false));
        assert!(!guest_allows_empty_login("alice", true));
    }
}
