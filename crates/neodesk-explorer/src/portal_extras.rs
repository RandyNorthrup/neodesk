// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Additional XDG Desktop Portal backend interfaces exported alongside `FileChooser` on
//! `org.freedesktop.impl.portal.desktop.neodesk` (`/org/freedesktop/portal/desktop`):
//!
//! - `org.freedesktop.impl.portal.Settings` (v2): broadcasts NeoDesk's live `color-scheme`, `accent-color`,
//!   `contrast`, and `reduced-motion` to Flatpak, Firefox, Chromium, GTK 4, and Electron apps via `gio::FileMonitor`
//!   (zero polling).
//! - `org.freedesktop.impl.portal.Inhibit` (v3) + `org.freedesktop.ScreenSaver`: real `systemd-logind` inhibitors,
//!   `CreateMonitor`, and automatic caller-exit cleanup ([`crate::portal_inhibit`]).
//! - `org.freedesktop.impl.portal.Screenshot` (v2): captures screenshots cleanly over Wayland and delegates
//!   interactive `PickColor` requests to `neodesk-shell`'s native colour picker without touching the clipboard.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::theme::model as theme_model;
use neodesk_core::{config, ipc, paths};

use crate::portal::{PORTAL_OBJECT_PATH, RESPONSE_CANCELLED, RESPONSE_OK, RESPONSE_OTHER};
use crate::portal_inhibit::{self, InhibitRegistrations};

/// `org.freedesktop.impl.portal.Settings` interface name.
pub const SETTINGS_INTERFACE: &str = "org.freedesktop.impl.portal.Settings";
/// `org.freedesktop.impl.portal.Screenshot` interface name.
pub const SCREENSHOT_INTERFACE: &str = "org.freedesktop.impl.portal.Screenshot";
/// Standard appearance namespace defined by the XDG Desktop Portal Settings spec.
pub const APPEARANCE_NS: &str = "org.freedesktop.appearance";

const SETTINGS_VERSION: u32 = 2;
const PREFER_DARK: u32 = 1;
const PREFER_LIGHT: u32 = 2;
/// How often the screenshot status is polled while a capture runs.
const SCREENSHOT_POLL: Duration = Duration::from_millis(100);
/// How often an open portal `PickColor` verifies `neodesk-shell` is still alive (event-driven socket handles picks).
const PICK_LIVENESS_POLL: Duration = Duration::from_secs(1);
const SCREENSHOT_VERSION: u32 = 2;

static NEXT_PICK_SOCKET: AtomicU64 = AtomicU64::new(1);

const SETTINGS_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Settings">
    <method name="ReadAll">
      <arg type="as" name="namespaces" direction="in"/>
      <arg type="a{sa{sv}}" name="value" direction="out"/>
    </method>
    <method name="Read">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
    <method name="ReadOne">
      <arg type="s" name="namespace" direction="in"/>
      <arg type="s" name="key" direction="in"/>
      <arg type="v" name="value" direction="out"/>
    </method>
    <signal name="SettingChanged">
      <arg type="s" name="namespace"/>
      <arg type="s" name="key"/>
      <arg type="v" name="value"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const SCREENSHOT_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Screenshot">
    <method name="Screenshot">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="PickColor">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

/// Snapshot of appearance portal values derived from NeoDesk's `config.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct AppearanceSnapshot {
    /// `1` = prefer dark, `2` = prefer light, as the theme is.
    pub color_scheme: u32,
    /// Accent RGB in `0.0..=1.0`.
    pub accent_color: (f64, f64, f64),
    /// `0` = normal contrast, `1` = high contrast.
    pub contrast: u32,
    /// `0` = full animations, `1` = reduced motion.
    pub reduced_motion: u32,
}

impl AppearanceSnapshot {
    /// Compute portal appearance values from a validated NeoDesk [`config::Config`].
    #[must_use]
    pub fn from_config(cfg: &config::Config) -> Self {
        Self::of(theme_model::builtin(&cfg.appearance.theme).ok().as_ref(), &cfg.appearance.animations)
    }

    fn of(theme: Option<&theme_model::Theme>, animations: &str) -> Self {
        let accent = theme.map_or((0.718, 0.431, 0.475), |t| {
            (f64::from(t.accent.r) / 255.0, f64::from(t.accent.g) / 255.0, f64::from(t.accent.b) / 255.0)
        });
        let color_scheme = if theme.is_some_and(theme_model::Theme::is_light) { PREFER_LIGHT } else { PREFER_DARK };
        let reduced_motion = u32::from(animations != "full");
        Self { color_scheme, accent_color: accent, contrast: 0, reduced_motion }
    }

    /// Load the active appearance values from `$XDG_CONFIG_HOME/neodesk/config.toml` (falling back to defaults).
    #[must_use]
    pub fn load_active() -> Self {
        let cfg = paths::resolve().ok().and_then(|dirs| config::load(&dirs.config_file()).ok()).unwrap_or_default();
        Self::from_config(&cfg)
    }

    /// Encode one key inside `org.freedesktop.appearance` as its D-Bus `glib::Variant`.
    #[must_use]
    pub fn value_for_key(&self, key: &str) -> Option<glib::Variant> {
        match key {
            "color-scheme" => Some(self.color_scheme.to_variant()),
            "accent-color" => Some(self.accent_color.to_variant()),
            "contrast" => Some(self.contrast.to_variant()),
            "reduced-motion" => Some(self.reduced_motion.to_variant()),
            _ => None,
        }
    }

    /// All keys in `org.freedesktop.appearance`.
    #[must_use]
    pub fn all_entries(&self) -> HashMap<String, glib::Variant> {
        HashMap::from([
            ("color-scheme".to_owned(), self.color_scheme.to_variant()),
            ("accent-color".to_owned(), self.accent_color.to_variant()),
            ("contrast".to_owned(), self.contrast.to_variant()),
            ("reduced-motion".to_owned(), self.reduced_motion.to_variant()),
        ])
    }
}

/// Whether `namespace` matches the XDG portal `ReadAll(namespaces)` glob list.
#[must_use]
pub fn namespace_matches(patterns: &[String], namespace: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|pat| {
        if pat.is_empty() || pat == "*" {
            return true;
        }
        if let Some(prefix) = pat.strip_suffix(".*") {
            return namespace == prefix
                || (namespace.starts_with(prefix) && namespace.as_bytes().get(prefix.len()) == Some(&b'.'));
        }
        pat == namespace
    })
}

/// Active D-Bus registrations & file monitor kept alive for the lifetime of the portal bus connection.
pub struct ExtraPortalRegistrations {
    _registrations: Vec<gio::RegistrationId>,
    _config_monitor: Option<gio::FileMonitor>,
    _inhibit: InhibitRegistrations,
}

/// Register `Settings`, `Inhibit`, and `Screenshot` portal interfaces on `connection`.
#[must_use]
pub fn register(connection: &gio::DBusConnection, request_iface: &gio::DBusInterfaceInfo) -> ExtraPortalRegistrations {
    let mut regs = Vec::new();
    let current_appearance = Rc::new(RefCell::new(AppearanceSnapshot::load_active()));

    // 1. org.freedesktop.impl.portal.Settings
    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(SETTINGS_XML).ok().and_then(|n| n.lookup_interface(SETTINGS_INTERFACE))
    {
        let state = Rc::clone(&current_appearance);
        if let Ok(reg) = connection
            .register_object(PORTAL_OBJECT_PATH, &iface)
            .method_call(move |_, _, _, _, method, params, inv| {
                handle_settings_call(&state.borrow(), method, &params, inv);
            })
            .property(
                |_, _, _, _, prop| if prop == "version" { SETTINGS_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
        {
            regs.push(reg);
        }
    }

    // Watch config.toml via gio::FileMonitor (event-driven, zero polling) and emit SettingChanged signals.
    let config_monitor = paths::resolve().ok().and_then(|dirs| {
        let mon = gio::File::for_path(dirs.config_file())
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()?;
        let conn = connection.clone();
        let state = Rc::clone(&current_appearance);
        mon.connect_changed(move |_, _, _, _| {
            let next = AppearanceSnapshot::load_active();
            let prev = state.replace(next.clone());
            emit_appearance_changes(&conn, &prev, &next);
        });
        Some(mon)
    });

    // 2. org.freedesktop.impl.portal.Inhibit + org.freedesktop.ScreenSaver
    let inhibit = portal_inhibit::register(connection, request_iface);

    // 3. org.freedesktop.impl.portal.Screenshot
    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(SCREENSHOT_XML).ok().and_then(|n| n.lookup_interface(SCREENSHOT_INTERFACE))
    {
        let req_iface = request_iface.clone();
        if let Ok(reg) = connection
            .register_object(PORTAL_OBJECT_PATH, &iface)
            .method_call(move |conn, sender, _, _, method, params, inv| {
                handle_screenshot_call(&conn, sender.unwrap_or(""), &req_iface, method, &params, inv);
            })
            .property(
                |_, _, _, _, prop| if prop == "version" { SCREENSHOT_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
        {
            regs.push(reg);
        }
    }

    ExtraPortalRegistrations { _registrations: regs, _config_monitor: config_monitor, _inhibit: inhibit }
}

fn handle_settings_call(
    appearance: &AppearanceSnapshot,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "ReadAll" => {
            let Some((patterns,)) = params.get::<(Vec<String>,)>() else {
                invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (as)");
                return;
            };
            let mut map: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
            if namespace_matches(&patterns, APPEARANCE_NS) {
                map.insert(APPEARANCE_NS.to_owned(), appearance.all_entries());
            }
            invocation.return_value(Some(&(map,).to_variant()));
        }
        "Read" | "ReadOne" => {
            let Some((ns, key)) = params.get::<(String, String)>() else {
                invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (ss)");
                return;
            };
            if ns == APPEARANCE_NS
                && let Some(val) = appearance.value_for_key(&key)
            {
                let reply = if method == "Read" { (val.to_variant(),).to_variant() } else { (val,).to_variant() };
                invocation.return_value(Some(&reply));
            } else {
                invocation.return_error(gio::IOErrorEnum::NotFound, "requested setting not found");
            }
        }
        _ => invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown Settings portal method"),
    }
}

fn emit_appearance_changes(conn: &gio::DBusConnection, prev: &AppearanceSnapshot, next: &AppearanceSnapshot) {
    let emit = |key: &str, val: glib::Variant| {
        let _ = conn.emit_signal(
            None,
            PORTAL_OBJECT_PATH,
            SETTINGS_INTERFACE,
            "SettingChanged",
            Some(&(APPEARANCE_NS, key, val).to_variant()),
        );
    };
    if prev.color_scheme != next.color_scheme {
        emit("color-scheme", next.color_scheme.to_variant());
    }
    if prev.accent_color != next.accent_color {
        emit("accent-color", next.accent_color.to_variant());
    }
    if prev.contrast != next.contrast {
        emit("contrast", next.contrast.to_variant());
    }
    if prev.reduced_motion != next.reduced_motion {
        emit("reduced-motion", next.reduced_motion.to_variant());
    }
}

fn capture_via_neodesk_shell() -> Option<PathBuf> {
    let dirs = paths::resolve().ok()?;
    let socket = dirs.socket(ipc::WARM_SOCKET).ok()?;
    let before: HashSet<String> =
        ipc::call(&socket, &ipc::Request::new("screenshot").with("action", "status"), ipc::DEFAULT_TIMEOUT)
            .ok()
            .and_then(|v| v.get("saved")?.as_array().cloned())
            .map_or_default(|arr| arr.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
    ipc::call(&socket, &ipc::Request::new("screenshot").with("action", "screen"), ipc::DEFAULT_TIMEOUT).ok()?;
    for _ in 0..40 {
        std::thread::sleep(SCREENSHOT_POLL);
        let Ok(status) =
            ipc::call(&socket, &ipc::Request::new("screenshot").with("action", "status"), ipc::DEFAULT_TIMEOUT)
        else {
            break;
        };
        if let Some(arr) = status.get("saved").and_then(serde_json::Value::as_array) {
            for item in arr.iter().rev() {
                if let Some(path) = item.as_str()
                    && !before.contains(path)
                {
                    let pb = PathBuf::from(path);
                    if pb.is_file() {
                        return Some(pb);
                    }
                }
            }
        }
    }
    None
}

/// Outcome of an interactive portal `PickColor` session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickColorOutcome {
    /// User picked an 8-bit sRGB pixel.
    Picked {
        /// Red channel (`0..=255`).
        r: u8,
        /// Green channel (`0..=255`).
        g: u8,
        /// Blue channel (`0..=255`).
        b: u8,
    },
    /// User cancelled with Escape, right-click, or window close.
    Cancelled,
    /// Closed by `Request.Close()`, caller exit, or picker failure.
    Closed,
}

/// Encode a [`PickColorOutcome`] as the exact `(ua{sv})` portal reply (`color` = `(ddd)` in `0.0..=1.0`).
#[must_use]
pub fn encode_pick_color_response(outcome: PickColorOutcome) -> glib::Variant {
    let mut results: HashMap<String, glib::Variant> = HashMap::new();
    let code = match outcome {
        PickColorOutcome::Picked { r, g, b } => {
            let rgb = (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
            results.insert("color".to_owned(), rgb.to_variant());
            RESPONSE_OK
        }
        PickColorOutcome::Cancelled => RESPONSE_CANCELLED,
        PickColorOutcome::Closed => RESPONSE_OTHER,
    };
    (code, results).to_variant()
}

/// Parse a JSON outcome payload sent by `neodesk-shell`'s portal colour-picker mode.
#[must_use]
pub fn parse_pick_color_payload(payload: &serde_json::Value) -> Option<PickColorOutcome> {
    match payload.get("status").and_then(serde_json::Value::as_str)? {
        "picked" => {
            let channel =
                |key: &str| payload.get(key).and_then(serde_json::Value::as_u64).and_then(|v| u8::try_from(v).ok());
            Some(PickColorOutcome::Picked { r: channel("r")?, g: channel("g")?, b: channel("b")? })
        }
        "cancelled" => Some(PickColorOutcome::Cancelled),
        "closed" | "unknown" => Some(PickColorOutcome::Closed),
        _ => None,
    }
}

struct ActivePick {
    connection: gio::DBusConnection,
    warm_socket: PathBuf,
    invocation: RefCell<Option<gio::DBusMethodInvocation>>,
    request_reg: RefCell<Option<gio::RegistrationId>>,
    sender_watcher: RefCell<Option<gio::WatcherId>>,
    notify_listener: RefCell<Option<ipc::Listening>>,
    notify_source: RefCell<Option<glib::SourceId>>,
    liveness_timer: RefCell<Option<glib::SourceId>>,
    request_id: RefCell<Option<u64>>,
}

impl ActivePick {
    fn is_done(&self) -> bool {
        self.invocation.borrow().is_none()
    }

    fn finish(&self, outcome: PickColorOutcome) {
        if let Some(src) = self.notify_source.borrow_mut().take() {
            src.remove();
        }
        if let Some(timer) = self.liveness_timer.borrow_mut().take() {
            timer.remove();
        }
        if let Some(reg) = self.request_reg.borrow_mut().take() {
            let _ = self.connection.unregister_object(reg);
        }
        if let Some(watcher) = self.sender_watcher.borrow_mut().take() {
            gio::bus_unwatch_name(watcher);
        }
        self.notify_listener.borrow_mut().take();
        if let Some(inv) = self.invocation.borrow_mut().take() {
            inv.return_value(Some(&encode_pick_color_response(outcome)));
        }
    }

    fn cancel_from_caller(&self) {
        let req_id = self.request_id.borrow_mut().take();
        self.finish(PickColorOutcome::Closed);
        if let Some(id) = req_id {
            send_portal_cancel(self.warm_socket.clone(), id);
        }
    }
}

fn send_portal_cancel(warm_socket: PathBuf, request_id: u64) {
    std::thread::spawn(move || {
        let _ = ipc::call(
            &warm_socket,
            &ipc::Request::new("colour-picker").with("action", "portal-cancel").with("request_id", request_id),
            ipc::DEFAULT_TIMEOUT,
        );
    });
}

fn handle_screenshot_call(
    conn: &gio::DBusConnection,
    sender: &str,
    request_iface: &gio::DBusInterfaceInfo,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "Screenshot" => {
            let (tx, rx) = futures_channel::oneshot::channel();
            std::thread::spawn(move || {
                let captured = capture_via_neodesk_shell().or_else(|| {
                    let dir = paths::resolve().ok().and_then(|d| d.runtime_dir).unwrap_or_else(std::env::temp_dir);
                    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
                    let out = dir.join(format!("neodesk-portal-shot-{ts}.png"));
                    (Command::new("grim").arg(&out).status().is_ok_and(|s| s.success()) && out.is_file()).then_some(out)
                });
                let _ = tx.send(captured);
            });
            glib::MainContext::default().spawn_local(async move {
                let captured = rx.await.ok().flatten();
                let mut results: HashMap<String, glib::Variant> = HashMap::new();
                let code = if let Some(out) = captured {
                    let uri = gio::File::for_path(&out).uri().to_string();
                    results.insert("uri".to_owned(), uri.to_variant());
                    RESPONSE_OK
                } else {
                    RESPONSE_OTHER
                };
                invocation.return_value(Some(&(code, results).to_variant()));
            });
        }
        "PickColor" => handle_pick_color(conn, sender, request_iface, params, invocation),
        _ => invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown Screenshot portal method"),
    }
}

fn handle_pick_color(
    conn: &gio::DBusConnection,
    sender: &str,
    request_iface: &gio::DBusInterfaceInfo,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    let Some((handle, _app_id, _parent_window, _options)) =
        params.get::<(glib::variant::ObjectPath, String, String, HashMap<String, glib::Variant>)>()
    else {
        invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (ossa{sv})");
        return;
    };
    let Ok(dirs) = paths::resolve() else {
        invocation.return_value(Some(&encode_pick_color_response(PickColorOutcome::Closed)));
        return;
    };
    let Ok(warm_socket) = dirs.socket(ipc::WARM_SOCKET) else {
        invocation.return_value(Some(&encode_pick_color_response(PickColorOutcome::Closed)));
        return;
    };
    let runtime_dir = dirs.runtime_dir.clone().unwrap_or_else(std::env::temp_dir);
    let seq = NEXT_PICK_SOCKET.fetch_add(1, Ordering::Relaxed);
    let notify_path = runtime_dir.join(format!("neodesk-pick-{}-{seq}.sock", std::process::id()));
    let Ok(listening) = ipc::Listening::at(&notify_path) else {
        invocation.return_value(Some(&encode_pick_color_response(PickColorOutcome::Closed)));
        return;
    };
    let _ = listening.listener.set_nonblocking(true);
    let listener_fd = listening.listener.as_raw_fd();

    let active = Rc::new(ActivePick {
        connection: conn.clone(),
        warm_socket: warm_socket.clone(),
        invocation: RefCell::new(Some(invocation)),
        request_reg: RefCell::new(None),
        sender_watcher: RefCell::new(None),
        notify_listener: RefCell::new(Some(listening)),
        notify_source: RefCell::new(None),
        liveness_timer: RefCell::new(None),
        request_id: RefCell::new(None),
    });

    wire_pick_cancellation(conn, sender, request_iface, handle.as_str(), &active);
    wire_pick_notify_socket(listener_fd, &active);

    let (tx, rx) = futures_channel::oneshot::channel();
    let notify_str = notify_path.to_string_lossy().into_owned();
    std::thread::spawn(move || {
        let req = ipc::Request::new("colour-picker").with("action", "portal-open").with("notify_socket", notify_str);
        let reply = ipc::call(&warm_socket, &req, ipc::DEFAULT_TIMEOUT).ok();
        let req_id = reply.and_then(|v| v.get("request_id").and_then(serde_json::Value::as_u64));
        let _ = tx.send(req_id);
    });

    let active_open = Rc::clone(&active);
    glib::MainContext::default().spawn_local(async move {
        let req_id = rx.await.ok().flatten();
        let Some(req_id) = req_id else {
            active_open.finish(PickColorOutcome::Closed);
            return;
        };
        if active_open.is_done() {
            send_portal_cancel(active_open.warm_socket.clone(), req_id);
            return;
        }
        active_open.request_id.replace(Some(req_id));
        arm_pick_liveness_check(&active_open, req_id);
    });
}

fn wire_pick_cancellation(
    conn: &gio::DBusConnection,
    sender: &str,
    request_iface: &gio::DBusInterfaceInfo,
    handle: &str,
    active: &Rc<ActivePick>,
) {
    if handle.starts_with('/') {
        let closer = Rc::clone(active);
        if let Ok(reg) = conn
            .register_object(handle, request_iface)
            .method_call(move |_, _, _, _, m, _, req_inv| {
                if m == "Close" {
                    closer.cancel_from_caller();
                    req_inv.return_value(None);
                } else {
                    req_inv.return_error(gio::IOErrorEnum::NotSupported, "unknown Request method");
                }
            })
            .build()
        {
            active.request_reg.replace(Some(reg));
        }
    }
    if !sender.is_empty() {
        let closer = Rc::downgrade(active);
        let watcher = gio::bus_watch_name_on_connection(
            conn,
            sender,
            gio::BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, _| {
                if let Some(active) = closer.upgrade() {
                    active.cancel_from_caller();
                }
            },
        );
        active.sender_watcher.replace(Some(watcher));
    }
}

fn wire_pick_notify_socket(listener_fd: i32, active: &Rc<ActivePick>) {
    let weak = Rc::downgrade(active);
    let source = glib_unix::unix_fd_add_local(listener_fd, glib::IOCondition::IN, move |_, _| {
        let Some(active) = weak.upgrade() else { return glib::ControlFlow::Break };
        let outcome = {
            let guard = active.notify_listener.borrow();
            let Some(listening) = guard.as_ref() else { return glib::ControlFlow::Break };
            match listening.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let mut buf = [0u8; 512];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    serde_json::from_slice::<serde_json::Value>(&buf[..n])
                        .ok()
                        .and_then(|v| parse_pick_color_payload(&v))
                        .unwrap_or(PickColorOutcome::Closed)
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return glib::ControlFlow::Continue,
                Err(_) => PickColorOutcome::Closed,
            }
        };
        // Detach source id before calling `finish` so `finish` does not double-remove it.
        active.notify_source.borrow_mut().take();
        active.finish(outcome);
        glib::ControlFlow::Break
    });
    active.notify_source.replace(Some(source));
}

fn arm_pick_liveness_check(active: &Rc<ActivePick>, request_id: u64) {
    let weak = Rc::downgrade(active);
    let in_flight = Rc::new(std::cell::Cell::new(false));
    let timer = glib::timeout_add_local(PICK_LIVENESS_POLL, move || {
        let Some(active) = weak.upgrade() else { return glib::ControlFlow::Break };
        if active.is_done() {
            return glib::ControlFlow::Break;
        }
        if in_flight.replace(true) {
            return glib::ControlFlow::Continue;
        }
        let warm_socket = active.warm_socket.clone();
        let (tx, rx) = futures_channel::oneshot::channel();
        std::thread::spawn(move || {
            let req = ipc::Request::new("colour-picker").with("action", "portal-result").with("request_id", request_id);
            let res = ipc::call(&warm_socket, &req, ipc::DEFAULT_TIMEOUT);
            let _ = tx.send(res);
        });
        let weak_done = Rc::downgrade(&active);
        let flag = Rc::clone(&in_flight);
        glib::MainContext::default().spawn_local(async move {
            let res = rx.await;
            flag.set(false);
            let Some(active) = weak_done.upgrade() else { return };
            if active.is_done() {
                return;
            }
            match res {
                Ok(Ok(val)) => {
                    if let Some(outcome) = parse_pick_color_payload(&val) {
                        active.finish(outcome);
                    }
                }
                _ => active.finish(PickColorOutcome::Closed),
            }
        });
        glib::ControlFlow::Continue
    });
    active.liveness_timer.replace(Some(timer));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_matching_follows_xdg_portal_glob_rules() {
        assert!(namespace_matches(&[], APPEARANCE_NS));
        assert!(namespace_matches(&[String::new()], APPEARANCE_NS));
        assert!(namespace_matches(&["org.freedesktop.*".to_owned()], APPEARANCE_NS));
        assert!(namespace_matches(&[APPEARANCE_NS.to_owned()], APPEARANCE_NS));
        assert!(!namespace_matches(&["org.gnome.*".to_owned()], APPEARANCE_NS));
        assert!(!namespace_matches(&["org.freedesktop.app.*".to_owned()], APPEARANCE_NS));
    }

    #[test]
    fn appearance_snapshot_reflects_theme_accent_and_reduced_motion() {
        let mut cfg = config::Config::default();
        cfg.appearance.theme = "powder-blue".to_owned();
        cfg.appearance.animations = "reduced".to_owned();
        let snap = AppearanceSnapshot::from_config(&cfg);
        assert_eq!(snap.color_scheme, PREFER_DARK);
        assert_eq!(snap.reduced_motion, 1);
        assert!(snap.accent_color.2 > snap.accent_color.0, "powder-blue accent should be blue-dominant");
        assert!(snap.value_for_key("accent-color").is_some());
        assert!(snap.value_for_key("unknown").is_none());
    }

    #[test]
    fn apps_are_told_whether_the_theme_is_dark_or_light() {
        let mut theme = theme_model::builtin("sand").expect("a built-in theme");
        assert_eq!(AppearanceSnapshot::of(Some(&theme), "full").color_scheme, PREFER_DARK);
        theme.bg = theme_model::Rgb { r: 0xf7, g: 0xf3, b: 0xec };
        assert_eq!(AppearanceSnapshot::of(Some(&theme), "full").color_scheme, PREFER_LIGHT);
    }

    #[test]
    fn pick_color_response_encodes_exact_portal_tuple_and_normalized_rgb() {
        let ok = encode_pick_color_response(PickColorOutcome::Picked { r: 255, g: 128, b: 0 });
        assert_eq!(ok.type_().as_str(), "(ua{sv})");
        let (code, dict) = ok.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid (ua{sv})");
        assert_eq!(code, RESPONSE_OK);
        let color_var = dict.get("color").expect("color key");
        assert_eq!(color_var.type_().as_str(), "(ddd)");
        let (r, g, b) = color_var.get::<(f64, f64, f64)>().expect("rgb tuple");
        assert!((r - 1.0).abs() < 1e-9);
        assert!((g - (128.0 / 255.0)).abs() < 1e-9);
        assert!(b.abs() < 1e-9);

        let cancelled = encode_pick_color_response(PickColorOutcome::Cancelled);
        let (code, dict) = cancelled.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid cancelled");
        assert_eq!(code, RESPONSE_CANCELLED);
        assert!(dict.is_empty());

        let closed = encode_pick_color_response(PickColorOutcome::Closed);
        let (code, dict) = closed.get::<(u32, HashMap<String, glib::Variant>)>().expect("valid closed");
        assert_eq!(code, RESPONSE_OTHER);
        assert!(dict.is_empty());
    }

    #[test]
    fn pick_color_payload_parser_handles_all_statuses() {
        assert_eq!(
            parse_pick_color_payload(&serde_json::json!({"status": "picked", "r": 12, "g": 34, "b": 56})),
            Some(PickColorOutcome::Picked { r: 12, g: 34, b: 56 })
        );
        assert_eq!(
            parse_pick_color_payload(&serde_json::json!({"status": "cancelled"})),
            Some(PickColorOutcome::Cancelled)
        );
        assert_eq!(parse_pick_color_payload(&serde_json::json!({"status": "closed"})), Some(PickColorOutcome::Closed));
        assert_eq!(parse_pick_color_payload(&serde_json::json!({"status": "pending"})), None);
        assert_eq!(parse_pick_color_payload(&serde_json::json!({"status": "picked", "r": 300, "g": 0, "b": 0})), None);
    }
}
