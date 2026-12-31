// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Additional XDG Desktop Portal backend interfaces exported alongside `FileChooser` on
//! `org.freedesktop.impl.portal.desktop.neodesk` (`/org/freedesktop/portal/desktop`):
//!
//! - `org.freedesktop.impl.portal.Settings` (v2): broadcasts NeoDesk's live `color-scheme`, `accent-color`,
//!   `contrast`, and `reduced-motion` to Flatpak, Firefox, Chromium, GTK 4, and Electron apps via `gio::FileMonitor`
//!   (zero polling).
//! - `org.freedesktop.impl.portal.Inhibit` (v3): tracks session inhibit requests with `Request.Close()` cleanup.
//! - `org.freedesktop.impl.portal.Screenshot` (v2): captures screenshots cleanly over Wayland via `grim`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::theme::model as theme_model;
use neodesk_core::{config, ipc, paths};

use crate::portal::{PORTAL_OBJECT_PATH, RESPONSE_OK, RESPONSE_OTHER};

/// `org.freedesktop.impl.portal.Settings` interface name.
pub const SETTINGS_INTERFACE: &str = "org.freedesktop.impl.portal.Settings";
/// `org.freedesktop.impl.portal.Inhibit` interface name.
pub const INHIBIT_INTERFACE: &str = "org.freedesktop.impl.portal.Inhibit";
/// `org.freedesktop.impl.portal.Screenshot` interface name.
pub const SCREENSHOT_INTERFACE: &str = "org.freedesktop.impl.portal.Screenshot";
/// Standard appearance namespace defined by the XDG Desktop Portal Settings spec.
pub const APPEARANCE_NS: &str = "org.freedesktop.appearance";

const SETTINGS_VERSION: u32 = 2;
const PREFER_DARK: u32 = 1;
const PREFER_LIGHT: u32 = 2;
/// How often the screenshot status is polled while a capture runs.
const SCREENSHOT_POLL: Duration = Duration::from_millis(100);
const INHIBIT_VERSION: u32 = 3;
const SCREENSHOT_VERSION: u32 = 2;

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

const INHIBIT_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Inhibit">
    <method name="Inhibit">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="window" direction="in"/>
      <arg type="u" name="flags" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <method name="QueryEndResponse">
      <arg type="o" name="session_handle" direction="in"/>
    </method>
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

    // 2. org.freedesktop.impl.portal.Inhibit
    let inhibitors: Rc<RefCell<HashSet<String>>> = Rc::default();
    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(INHIBIT_XML).ok().and_then(|n| n.lookup_interface(INHIBIT_INTERFACE))
    {
        let active = Rc::clone(&inhibitors);
        let req_iface = request_iface.clone();
        if let Ok(reg) = connection
            .register_object(PORTAL_OBJECT_PATH, &iface)
            .method_call(move |conn, _, _, _, method, params, inv| {
                handle_inhibit_call(&conn, &req_iface, &active, method, &params, inv);
            })
            .property(
                |_, _, _, _, prop| if prop == "version" { INHIBIT_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
        {
            regs.push(reg);
        }
    }

    // 3. org.freedesktop.impl.portal.Screenshot
    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(SCREENSHOT_XML).ok().and_then(|n| n.lookup_interface(SCREENSHOT_INTERFACE))
        && let Ok(reg) = connection
            .register_object(PORTAL_OBJECT_PATH, &iface)
            .method_call(|_, _, _, _, method, _, inv| handle_screenshot_call(method, inv))
            .property(
                |_, _, _, _, prop| if prop == "version" { SCREENSHOT_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
    {
        regs.push(reg);
    }

    ExtraPortalRegistrations { _registrations: regs, _config_monitor: config_monitor }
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

fn handle_inhibit_call(
    conn: &gio::DBusConnection,
    request_iface: &gio::DBusInterfaceInfo,
    active: &Rc<RefCell<HashSet<String>>>,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "Inhibit" => {
            let Some((handle, _app_id, _window, _flags, _opts)) =
                params.get::<(glib::variant::ObjectPath, String, String, u32, HashMap<String, glib::Variant>)>()
            else {
                invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (ossua{sv})");
                return;
            };
            let handle_str = handle.as_str().to_owned();
            active.borrow_mut().insert(handle_str.clone());
            if handle_str.starts_with('/') {
                let active_close = Rc::clone(active);
                let h = handle_str.clone();
                let _ = conn
                    .register_object(&handle_str, request_iface)
                    .method_call(move |_, _, _, _, m, _, req_inv| {
                        if m == "Close" {
                            active_close.borrow_mut().remove(&h);
                            req_inv.return_value(None);
                        } else {
                            req_inv.return_error(gio::IOErrorEnum::NotSupported, "unknown Request method");
                        }
                    })
                    .build();
            }
            invocation.return_value(None);
        }
        "QueryEndResponse" => invocation.return_value(None),
        _ => invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown Inhibit portal method"),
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

fn handle_screenshot_call(method: &str, invocation: gio::DBusMethodInvocation) {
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
        "PickColor" => {
            if let Ok(dirs) = paths::resolve()
                && let Ok(socket) = dirs.socket(ipc::WARM_SOCKET)
            {
                let _ = ipc::call(
                    &socket,
                    &ipc::Request::new("colour-picker").with("action", "open"),
                    ipc::DEFAULT_TIMEOUT,
                );
            }
            let results: HashMap<String, glib::Variant> = HashMap::new();
            invocation.return_value(Some(&(RESPONSE_OTHER, results).to_variant()));
        }
        _ => invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown Screenshot portal method"),
    }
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
}
