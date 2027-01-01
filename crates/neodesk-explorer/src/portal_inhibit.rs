// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Real power-inhibit & screensaver D-Bus services backed by `systemd-logind`:
//!
//! - `org.freedesktop.impl.portal.Inhibit` (v3) on `/org/freedesktop/portal/desktop`:
//!   - `Inhibit(handle, app_id, window, flags, options)`: acquires real `org.freedesktop.login1.Manager.Inhibit`
//!     `"block"` file descriptors (`4` → `sleep`, `8` → `idle`, `1` → `shutdown`) held until `Request.Close()` or
//!     caller disconnect.
//!   - `CreateMonitor(handle, session_handle, app_id, window) -> (response)`: exports `org.freedesktop.impl.portal.Session`
//!     and emits `StateChanged` on session lock/unlock and shutdown transitions.
//!   - `QueryEndResponse(session_handle)`: acknowledges `Query End` notifications.
//! - `org.freedesktop.ScreenSaver` on `/org/freedesktop/ScreenSaver` and `/ScreenSaver`:
//!   - `Inhibit(app, reason) -> (cookie)` / `UnInhibit(cookie)` backed by real `logind` `"idle"` `"block"` inhibitors
//!     auto-released on `UnInhibit` or caller exit/crash, plus `SimulateUserActivity`, `GetActive`, `GetActiveTime`,
//!     `SetActive`, `Lock`, and `ActiveChanged`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::Instant;

use gio_unix::DesktopAppInfo;
use gtk::prelude::*;
use gtk::{gio, glib};
use neodesk_core::compositor::neodesk::{Event as CompEvent, Reply as CompReply, Request as CompRequest};
use neodesk_services::compositor::NeoDeskClient;
use neodesk_services::idle::{LOGIND, LOGIND_MANAGER, LOGIND_PATH, LOGIND_SESSION, session_object_path};

use crate::portal::{PORTAL_OBJECT_PATH, RESPONSE_OK};

/// `org.freedesktop.impl.portal.Inhibit` interface name.
pub const INHIBIT_INTERFACE: &str = "org.freedesktop.impl.portal.Inhibit";
/// `org.freedesktop.impl.portal.Session` interface name.
pub const SESSION_INTERFACE: &str = "org.freedesktop.impl.portal.Session";
/// `org.freedesktop.ScreenSaver` bus name and interface name.
pub const SCREENSAVER_BUS_NAME: &str = "org.freedesktop.ScreenSaver";
/// Primary `org.freedesktop.ScreenSaver` object path.
pub const SCREENSAVER_OBJECT_PATH: &str = "/org/freedesktop/ScreenSaver";
/// Legacy KDE/Qt/Steam `org.freedesktop.ScreenSaver` object path.
pub const SCREENSAVER_LEGACY_PATH: &str = "/ScreenSaver";

const INHIBIT_VERSION: u32 = 3;
const SESSION_VERSION: u32 = 1;
const LOGIND_TIMEOUT_MS: i32 = 5_000;
const DBUS_PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// XDG Inhibit portal flag: inhibit logout.
pub const FLAG_LOGOUT: u32 = 1;
/// XDG Inhibit portal flag: inhibit suspend.
pub const FLAG_SUSPEND: u32 = 4;
/// XDG Inhibit portal flag: inhibit idle.
pub const FLAG_IDLE: u32 = 8;

/// XDG Inhibit portal `session-state`: normal running session.
const SESSION_STATE_RUNNING: u32 = 1;
/// XDG Inhibit portal `session-state`: session ending / shutting down.
const SESSION_STATE_ENDING: u32 = 3;

const DEFAULT_WHO: &str = "Application";
const DEFAULT_WHY: &str = "Keeping the computer awake";
const MAX_LOGIND_TEXT_CHARS: usize = 256;

const INHIBIT_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Inhibit">
    <method name="Inhibit">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="window" direction="in"/>
      <arg type="u" name="flags" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <method name="CreateMonitor">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="window" direction="in"/>
      <arg type="u" name="response" direction="out"/>
    </method>
    <method name="QueryEndResponse">
      <arg type="o" name="session_handle" direction="in"/>
    </method>
    <signal name="StateChanged">
      <arg type="o" name="session_handle"/>
      <arg type="a{sv}" name="state"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const SESSION_XML: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Session">
    <method name="Close"/>
    <signal name="Closed"/>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;

const SCREENSAVER_XML: &str = r#"<node>
  <interface name="org.freedesktop.ScreenSaver">
    <method name="Inhibit">
      <arg type="s" name="application_name" direction="in"/>
      <arg type="s" name="reason_for_inhibit" direction="in"/>
      <arg type="u" name="cookie" direction="out"/>
    </method>
    <method name="UnInhibit">
      <arg type="u" name="cookie" direction="in"/>
    </method>
    <method name="SimulateUserActivity"/>
    <method name="GetActive">
      <arg type="b" name="active" direction="out"/>
    </method>
    <method name="GetActiveTime">
      <arg type="u" name="seconds" direction="out"/>
    </method>
    <method name="SetActive">
      <arg type="b" name="e" direction="in"/>
    </method>
    <method name="Lock"/>
    <signal name="ActiveChanged">
      <arg type="b" name="new_value"/>
    </signal>
  </interface>
</node>"#;

/// Convert XDG Inhibit portal `flags` bitmask into `systemd-logind`'s colon-separated `what` list.
///
/// - `4` (`Suspend`) → `sleep`
/// - `8` (`Idle`) → `idle`
/// - `1` (`Logout`) → `shutdown`
#[must_use]
pub fn portal_flags_to_logind_what(flags: u32) -> String {
    let mut parts = Vec::with_capacity(3);
    if flags & FLAG_SUSPEND != 0 {
        parts.push("sleep");
    }
    if flags & FLAG_IDLE != 0 {
        parts.push("idle");
    }
    if flags & FLAG_LOGOUT != 0 {
        parts.push("shutdown");
    }
    parts.join(":")
}

/// Sanitize a `who` or `why` string for `systemd-logind` (no control chars, non-empty, bounded length).
#[must_use]
pub fn sanitize_logind_text(raw: &str, fallback: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_LOGIND_TEXT_CHARS));
    let mut prev_space = true;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() { ' ' } else { ch };
        if mapped == ' ' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(mapped);
            prev_space = false;
        }
        if cleaned.chars().count() >= MAX_LOGIND_TEXT_CHARS {
            break;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() { fallback.to_owned() } else { trimmed.to_owned() }
}

/// Resolve an XDG `app_id` or application name to a human-readable display name for `logind` and Settings.
#[must_use]
pub fn resolve_app_name(raw_id: &str) -> String {
    let trimmed = raw_id.trim();
    if trimmed.is_empty() {
        return DEFAULT_WHO.to_owned();
    }
    let desktop_id = if trimmed.ends_with(".desktop") { trimmed.to_owned() } else { format!("{trimmed}.desktop") };
    if let Some(info) = DesktopAppInfo::new(&desktop_id) {
        let display = info.display_name();
        if !display.trim().is_empty() {
            return sanitize_logind_text(&display, DEFAULT_WHO);
        }
    }
    sanitize_logind_text(trimmed, DEFAULT_WHO)
}

struct PortalInhibitEntry {
    sender: String,
    request_reg: Option<gio::RegistrationId>,
    fd: Option<OwnedFd>,
}

struct MonitorSessionEntry {
    sender: String,
    session_reg: Option<gio::RegistrationId>,
}

struct ScreenSaverEntry {
    sender: String,
    fd: Option<OwnedFd>,
}

struct InhibitState {
    session_bus: gio::DBusConnection,
    system_bus: RefCell<Option<gio::DBusConnection>>,
    system_signals: RefCell<Vec<gio::SignalSubscription>>,
    compositor: RefCell<Option<NeoDeskClient>>,
    portal_inhibits: RefCell<HashMap<String, PortalInhibitEntry>>,
    monitor_sessions: RefCell<HashMap<String, MonitorSessionEntry>>,
    screensaver_inhibits: RefCell<HashMap<u32, ScreenSaverEntry>>,
    sender_watchers: RefCell<HashMap<String, gio::WatcherId>>,
    next_cookie: Cell<u32>,
    screensaver_active: Cell<bool>,
    active_since: Cell<Option<Instant>>,
    session_state: Cell<u32>,
}

impl InhibitState {
    fn new(session_bus: gio::DBusConnection) -> Rc<Self> {
        Rc::new(Self {
            session_bus,
            system_bus: RefCell::new(None),
            system_signals: RefCell::new(Vec::new()),
            compositor: RefCell::new(None),
            portal_inhibits: RefCell::new(HashMap::new()),
            monitor_sessions: RefCell::new(HashMap::new()),
            screensaver_inhibits: RefCell::new(HashMap::new()),
            sender_watchers: RefCell::new(HashMap::new()),
            next_cookie: Cell::new(1),
            screensaver_active: Cell::new(false),
            active_since: Cell::new(None),
            session_state: Cell::new(SESSION_STATE_RUNNING),
        })
    }

    fn allocate_cookie(&self) -> u32 {
        let map = self.screensaver_inhibits.borrow();
        let mut candidate = self.next_cookie.get().max(1);
        while candidate == 0 || map.contains_key(&candidate) {
            candidate = candidate.wrapping_add(1).max(1);
        }
        self.next_cookie.set(candidate.wrapping_add(1).max(1));
        candidate
    }

    fn watch_sender(self: &Rc<Self>, sender: &str) {
        if sender.is_empty() || self.sender_watchers.borrow().contains_key(sender) {
            return;
        }
        let state = Rc::downgrade(self);
        let name = sender.to_owned();
        let watcher = gio::bus_watch_name_on_connection(
            &self.session_bus,
            sender,
            gio::BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, _| {
                if let Some(state) = state.upgrade() {
                    state.release_sender(&name);
                }
            },
        );
        self.sender_watchers.borrow_mut().insert(sender.to_owned(), watcher);
    }

    fn maybe_unwatch_sender(&self, sender: &str) {
        if sender.is_empty() {
            return;
        }
        let still_active = self.portal_inhibits.borrow().values().any(|e| e.sender == sender)
            || self.monitor_sessions.borrow().values().any(|e| e.sender == sender)
            || self.screensaver_inhibits.borrow().values().any(|e| e.sender == sender);
        if !still_active && let Some(watcher) = self.sender_watchers.borrow_mut().remove(sender) {
            gio::bus_unwatch_name(watcher);
        }
    }

    fn release_sender(&self, sender: &str) {
        let portal_keys: Vec<String> =
            self.portal_inhibits.borrow().iter().filter(|(_, v)| v.sender == sender).map(|(k, _)| k.clone()).collect();
        for key in portal_keys {
            self.release_portal_inhibit(&key);
        }

        let monitor_keys: Vec<String> =
            self.monitor_sessions.borrow().iter().filter(|(_, v)| v.sender == sender).map(|(k, _)| k.clone()).collect();
        for key in monitor_keys {
            self.release_monitor_session(&key);
        }

        let cookies: Vec<u32> =
            self.screensaver_inhibits.borrow().iter().filter_map(|(k, v)| (v.sender == sender).then_some(*k)).collect();
        for cookie in cookies {
            self.screensaver_inhibits.borrow_mut().remove(&cookie);
        }

        if let Some(watcher) = self.sender_watchers.borrow_mut().remove(sender) {
            gio::bus_unwatch_name(watcher);
        }
    }

    fn release_portal_inhibit(&self, handle: &str) {
        let removed = self.portal_inhibits.borrow_mut().remove(handle);
        if let Some(mut entry) = removed {
            drop(entry.fd.take());
            if let Some(reg) = entry.request_reg.take() {
                let bus = self.session_bus.clone();
                glib::idle_add_local_once(move || {
                    let _ = bus.unregister_object(reg);
                });
            }
            self.maybe_unwatch_sender(&entry.sender);
        }
    }

    fn release_monitor_session(&self, session_handle: &str) {
        let removed = self.monitor_sessions.borrow_mut().remove(session_handle);
        if let Some(mut entry) = removed {
            if let Some(reg) = entry.session_reg.take() {
                let bus = self.session_bus.clone();
                glib::idle_add_local_once(move || {
                    let _ = bus.unregister_object(reg);
                });
            }
            self.maybe_unwatch_sender(&entry.sender);
        }
    }

    fn release_screensaver_cookie(&self, cookie: u32, sender: &str) -> bool {
        let mut map = self.screensaver_inhibits.borrow_mut();
        let owns = map.get(&cookie).is_some_and(|e| e.sender == sender);
        if !owns {
            return false;
        }
        let removed = map.remove(&cookie);
        drop(map);
        if let Some(mut entry) = removed {
            drop(entry.fd.take());
            self.maybe_unwatch_sender(&entry.sender);
        }
        true
    }

    fn set_locked(&self, locked: bool) {
        if self.screensaver_active.replace(locked) == locked {
            return;
        }
        self.active_since.set(locked.then(Instant::now));
        self.broadcast_state_changed();
        for path in [SCREENSAVER_OBJECT_PATH, SCREENSAVER_LEGACY_PATH] {
            let _ = self.session_bus.emit_signal(
                None,
                path,
                SCREENSAVER_BUS_NAME,
                "ActiveChanged",
                Some(&(locked,).to_variant()),
            );
        }
    }

    fn set_session_state(&self, next_state: u32) {
        if self.session_state.replace(next_state) == next_state {
            return;
        }
        self.broadcast_state_changed();
    }

    fn state_variant(&self) -> HashMap<String, glib::Variant> {
        HashMap::from([
            ("screensaver-active".to_owned(), self.screensaver_active.get().to_variant()),
            ("session-state".to_owned(), self.session_state.get().to_variant()),
        ])
    }

    fn emit_state_changed(&self, session_handle: &str) {
        let Ok(obj_path) = glib::variant::ObjectPath::try_from(session_handle) else { return };
        let _ = self.session_bus.emit_signal(
            None,
            PORTAL_OBJECT_PATH,
            INHIBIT_INTERFACE,
            "StateChanged",
            Some(&(obj_path, self.state_variant()).to_variant()),
        );
    }

    fn broadcast_state_changed(&self) {
        let handles: Vec<String> = self.monitor_sessions.borrow().keys().cloned().collect();
        for handle in handles {
            self.emit_state_changed(&handle);
        }
    }

    fn clear_all(&self) {
        for (_, mut entry) in self.portal_inhibits.borrow_mut().drain() {
            if let Some(reg) = entry.request_reg.take() {
                let _ = self.session_bus.unregister_object(reg);
            }
            drop(entry.fd.take());
        }
        for (_, mut entry) in self.monitor_sessions.borrow_mut().drain() {
            if let Some(reg) = entry.session_reg.take() {
                let _ = self.session_bus.unregister_object(reg);
            }
        }
        self.screensaver_inhibits.borrow_mut().clear();
        for (_, watcher) in self.sender_watchers.borrow_mut().drain() {
            gio::bus_unwatch_name(watcher);
        }
        self.system_signals.borrow_mut().clear();
        self.compositor.borrow_mut().take();
    }
}

/// Active D-Bus registrations & name ownership for `Inhibit` and `ScreenSaver`.
pub struct InhibitRegistrations {
    session_bus: gio::DBusConnection,
    registrations: Vec<gio::RegistrationId>,
    screensaver_owner: Option<gio::OwnerId>,
    state: Rc<InhibitState>,
}

impl Drop for InhibitRegistrations {
    fn drop(&mut self) {
        self.state.clear_all();
        for reg in self.registrations.drain(..) {
            let _ = self.session_bus.unregister_object(reg);
        }
        if let Some(owner) = self.screensaver_owner.take() {
            gio::bus_unown_name(owner);
        }
    }
}

/// Register `org.freedesktop.impl.portal.Inhibit` and `org.freedesktop.ScreenSaver` on `connection`.
#[must_use]
pub fn register(connection: &gio::DBusConnection, request_iface: &gio::DBusInterfaceInfo) -> InhibitRegistrations {
    let state = InhibitState::new(connection.clone());
    let mut registrations = Vec::new();

    // Follow real compositor lock/unlock transitions (`Event::LockChanged`) immediately so
    // authenticating in `neodesk-lock` updates `GetActive`/`GetActiveTime` and `StateChanged`
    // even when logind's `LockedHint` / `Unlock` signal is not emitted.
    attach_compositor_lock_watcher(&state);

    // Connect to the system bus eagerly so logind lock/shutdown signals are already subscribed.
    let eager = Rc::clone(&state);
    glib::MainContext::default().spawn_local(async move {
        let _ = ensure_system_bus(&eager).await;
    });

    let session_iface =
        gio::DBusNodeInfo::for_xml(SESSION_XML).ok().and_then(|n| n.lookup_interface(SESSION_INTERFACE));

    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(INHIBIT_XML).ok().and_then(|n| n.lookup_interface(INHIBIT_INTERFACE))
    {
        let st = Rc::clone(&state);
        let req_iface = request_iface.clone();
        let sess_iface = session_iface.clone();
        if let Ok(reg) = connection
            .register_object(PORTAL_OBJECT_PATH, &iface)
            .method_call(move |conn, sender, _, _, method, params, inv| {
                handle_inhibit_call(
                    &conn,
                    sender.unwrap_or(""),
                    &req_iface,
                    sess_iface.as_ref(),
                    &st,
                    method,
                    &params,
                    inv,
                );
            })
            .property(
                |_, _, _, _, prop| if prop == "version" { INHIBIT_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
        {
            registrations.push(reg);
        }
    }

    let mut screensaver_owner = None;
    if let Some(iface) =
        gio::DBusNodeInfo::for_xml(SCREENSAVER_XML).ok().and_then(|n| n.lookup_interface(SCREENSAVER_BUS_NAME))
    {
        for path in [SCREENSAVER_OBJECT_PATH, SCREENSAVER_LEGACY_PATH] {
            let st = Rc::clone(&state);
            if let Ok(reg) = connection
                .register_object(path, &iface)
                .method_call(move |_, sender, _, _, method, params, inv| {
                    handle_screensaver_call(sender.unwrap_or(""), &st, method, &params, inv);
                })
                .build()
            {
                registrations.push(reg);
            }
        }
        screensaver_owner = Some(gio::bus_own_name_on_connection(
            connection,
            SCREENSAVER_BUS_NAME,
            gio::BusNameOwnerFlags::ALLOW_REPLACEMENT | gio::BusNameOwnerFlags::REPLACE,
            |_, _| {},
            |_, _| {},
        ));
    }

    InhibitRegistrations { session_bus: connection.clone(), registrations, screensaver_owner, state }
}

fn attach_compositor_lock_watcher(state: &Rc<InhibitState>) {
    if state.compositor.borrow().is_some() {
        return;
    }
    let Some(comp) = NeoDeskClient::of_session("ScreenSaver and Inhibit lock state will not follow neodesk-comp")
    else {
        return;
    };
    if let Ok(CompReply::LockState { locked, .. }) = comp.send(&CompRequest::LockState) {
        state.set_locked(locked);
    }
    let weak = Rc::downgrade(state);
    comp.listen(Rc::new(move |event| {
        if let CompEvent::LockChanged { locked } = event
            && let Some(state) = weak.upgrade()
        {
            state.set_locked(*locked);
        }
    }));
    state.compositor.replace(Some(comp));
}

fn notify_compositor_user_activity(state: &Rc<InhibitState>) -> Result<(), String> {
    if state.compositor.borrow().is_none() {
        attach_compositor_lock_watcher(state);
    }
    let Some(comp) = state.compositor.borrow().clone() else {
        return Ok(());
    };
    match comp.send(&CompRequest::NotifyUserActivity) {
        Ok(CompReply::Ok) => Ok(()),
        Ok(CompReply::Error { message }) => Err(message),
        Ok(other) => Err(format!("unexpected compositor reply: {other:?}")),
        Err(first_err) => {
            // Reconnect once in case the compositor restarted with a fresh socket.
            state.compositor.borrow_mut().take();
            attach_compositor_lock_watcher(state);
            let Some(retry) = state.compositor.borrow().clone() else {
                return Err(first_err.to_string());
            };
            match retry.send(&CompRequest::NotifyUserActivity) {
                Ok(CompReply::Ok) => Ok(()),
                Ok(CompReply::Error { message }) => Err(message),
                Ok(other) => Err(format!("unexpected compositor reply: {other:?}")),
                Err(err) => Err(err.to_string()),
            }
        }
    }
}

async fn ensure_system_bus(state: &Rc<InhibitState>) -> Result<gio::DBusConnection, String> {
    if let Some(existing) = state.system_bus.borrow().as_ref().filter(|c| !c.is_closed()) {
        return Ok(existing.clone());
    }
    let bus =
        gio::bus_get_future(gio::BusType::System).await.map_err(|err| format!("system bus unavailable: {err}"))?;
    state.system_bus.replace(Some(bus.clone()));
    attach_logind_signals(state, &bus);
    Ok(bus)
}

fn attach_logind_signals(state: &Rc<InhibitState>, sys: &gio::DBusConnection) {
    let mut subs = state.system_signals.borrow_mut();
    if !subs.is_empty() {
        return;
    }

    // Track PrepareForShutdown(bool) so monitoring sessions receive `Ending` state transitions.
    let weak_shutdown = Rc::downgrade(state);
    subs.push(sys.subscribe_to_signal(
        Some(LOGIND),
        Some(LOGIND_MANAGER),
        Some("PrepareForShutdown"),
        Some(LOGIND_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let (Some(state), Some((starting,))) = (weak_shutdown.upgrade(), signal.parameters.get::<(bool,)>()) {
                state.set_session_state(if starting { SESSION_STATE_ENDING } else { SESSION_STATE_RUNNING });
            }
        },
    ));

    if let Some(session_path) = current_session_path() {
        let weak_props = Rc::downgrade(state);
        subs.push(sys.subscribe_to_signal(
            Some(LOGIND),
            Some(DBUS_PROPERTIES),
            Some("PropertiesChanged"),
            Some(&session_path),
            Some(LOGIND_SESSION),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let (Some(state), Some((_iface, changed, _invalidated))) = (
                    weak_props.upgrade(),
                    signal.parameters.get::<(String, HashMap<String, glib::Variant>, Vec<String>)>(),
                ) && let Some(locked) = changed.get("LockedHint").and_then(glib::Variant::get::<bool>)
                {
                    state.set_locked(locked);
                }
            },
        ));

        let weak_init = Rc::downgrade(state);
        let bus = sys.clone();
        glib::MainContext::default().spawn_local(async move {
            if let Ok(reply) = bus
                .call_future(
                    Some(LOGIND),
                    &session_path,
                    DBUS_PROPERTIES,
                    "Get",
                    Some(&(LOGIND_SESSION, "LockedHint").to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    LOGIND_TIMEOUT_MS,
                )
                .await
                && let Some(state) = weak_init.upgrade()
                && let Some(locked) = reply.child_value(0).as_variant().and_then(|v| v.get::<bool>())
            {
                state.set_locked(locked);
            }
        });
    }
}

fn current_session_path() -> Option<String> {
    if let Ok(sid) = std::env::var("XDG_SESSION_ID")
        && let Some(path) = session_object_path(&sid)
    {
        return Some(path);
    }
    let path = format!("/run/systemd/users/{}", neodesk_services::polkit::current_uid());
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("DISPLAY=")
            && let Some(obj) = session_object_path(rest)
        {
            return Some(obj);
        }
    }
    None
}

async fn acquire_logind_inhibitor(
    state: &Rc<InhibitState>,
    what: &str,
    who: &str,
    why: &str,
) -> Result<OwnedFd, String> {
    let sys = ensure_system_bus(state).await?;
    let (reply, fd_list) = sys
        .call_with_unix_fd_list_future(
            Some(LOGIND),
            LOGIND_PATH,
            LOGIND_MANAGER,
            "Inhibit",
            Some(&(what, who, why, "block").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            LOGIND_TIMEOUT_MS,
            gio::UnixFDList::NONE,
        )
        .await
        .map_err(|err| format!("logind Inhibit failed: {err}"))?;
    let (glib::variant::Handle(idx),) =
        reply.get::<(glib::variant::Handle,)>().ok_or_else(|| "logind Inhibit returned unexpected reply".to_owned())?;
    let list = fd_list.ok_or_else(|| "logind Inhibit returned no file descriptor list".to_owned())?;
    list.get(idx).map_err(|err| format!("logind Inhibit fd extract failed: {err}"))
}

#[allow(clippy::too_many_arguments)]
fn handle_inhibit_call(
    conn: &gio::DBusConnection,
    sender: &str,
    request_iface: &gio::DBusInterfaceInfo,
    session_iface: Option<&gio::DBusInterfaceInfo>,
    state: &Rc<InhibitState>,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "Inhibit" => handle_portal_inhibit(conn, sender, request_iface, state, params, invocation),
        "CreateMonitor" => handle_create_monitor(conn, sender, session_iface, state, params, invocation),
        "QueryEndResponse" => {
            if params.get::<(glib::variant::ObjectPath,)>().is_none() {
                invocation.return_error(gio::DBusError::InvalidArgs, "expected (o)");
                return;
            }
            invocation.return_value(None);
        }
        _ => invocation.return_error(gio::DBusError::UnknownMethod, "unknown Inhibit portal method"),
    }
}

fn handle_portal_inhibit(
    conn: &gio::DBusConnection,
    sender: &str,
    request_iface: &gio::DBusInterfaceInfo,
    state: &Rc<InhibitState>,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    let Some((handle, app_id, _window, flags, opts)) =
        params.get::<(glib::variant::ObjectPath, String, String, u32, HashMap<String, glib::Variant>)>()
    else {
        invocation.return_error(gio::DBusError::InvalidArgs, "expected (ossua{sv})");
        return;
    };
    let handle_str = handle.as_str().to_owned();
    let what = portal_flags_to_logind_what(flags);
    let who = resolve_app_name(&app_id);
    let raw_reason = opts.get("reason").and_then(glib::Variant::get::<String>).unwrap_or_default();
    let why = sanitize_logind_text(&raw_reason, DEFAULT_WHY);

    // Replace any stale entry at the same handle path cleanly before registering the new one.
    state.release_portal_inhibit(&handle_str);

    let request_reg = if handle_str.starts_with('/') {
        let st_close = Rc::clone(state);
        let close_handle = handle_str.clone();
        conn.register_object(&handle_str, request_iface)
            .method_call(move |_, _, _, _, m, _, req_inv| {
                if m == "Close" {
                    st_close.release_portal_inhibit(&close_handle);
                    req_inv.return_value(None);
                } else {
                    req_inv.return_error(gio::DBusError::UnknownMethod, "unknown Request method");
                }
            })
            .build()
            .ok()
    } else {
        None
    };

    state
        .portal_inhibits
        .borrow_mut()
        .insert(handle_str.clone(), PortalInhibitEntry { sender: sender.to_owned(), request_reg, fd: None });
    state.watch_sender(sender);

    if what.is_empty() {
        invocation.return_value(None);
        return;
    }

    let st = Rc::clone(state);
    glib::MainContext::default().spawn_local(async move {
        match acquire_logind_inhibitor(&st, &what, &who, &why).await {
            Ok(fd) => {
                if let Some(entry) = st.portal_inhibits.borrow_mut().get_mut(&handle_str) {
                    entry.fd = Some(fd);
                } else {
                    // Request.Close() or caller disconnect happened while logind was answering: release now.
                    drop(fd);
                }
                invocation.return_value(None);
            }
            Err(err) => {
                st.release_portal_inhibit(&handle_str);
                glib::g_warning!("neodesk-explorer", "portal Inhibit failed: {err}");
                invocation.return_error(gio::IOErrorEnum::Failed, &err);
            }
        }
    });
}

fn handle_create_monitor(
    conn: &gio::DBusConnection,
    sender: &str,
    session_iface: Option<&gio::DBusInterfaceInfo>,
    state: &Rc<InhibitState>,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    let Some((_handle, session_handle, _app_id, _window)) =
        params.get::<(glib::variant::ObjectPath, glib::variant::ObjectPath, String, String)>()
    else {
        invocation.return_error(gio::DBusError::InvalidArgs, "expected (ooss)");
        return;
    };
    let session_str = session_handle.as_str().to_owned();
    state.release_monitor_session(&session_str);

    let session_reg = session_iface.filter(|_| session_str.starts_with('/')).and_then(|iface| {
        let st_close = Rc::clone(state);
        let close_path = session_str.clone();
        conn.register_object(&session_str, iface)
            .method_call(move |_, _, _, _, m, _, sess_inv| {
                if m == "Close" {
                    st_close.release_monitor_session(&close_path);
                    sess_inv.return_value(None);
                } else {
                    sess_inv.return_error(gio::DBusError::UnknownMethod, "unknown Session method");
                }
            })
            .property(
                |_, _, _, _, prop| if prop == "version" { SESSION_VERSION.to_variant() } else { 0_u32.to_variant() },
            )
            .build()
            .ok()
    });

    state
        .monitor_sessions
        .borrow_mut()
        .insert(session_str.clone(), MonitorSessionEntry { sender: sender.to_owned(), session_reg });
    state.watch_sender(sender);
    invocation.return_value(Some(&(RESPONSE_OK,).to_variant()));
    state.emit_state_changed(&session_str);
}

fn handle_screensaver_call(
    sender: &str,
    state: &Rc<InhibitState>,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    match method {
        "Inhibit" => {
            let Some((app_name, reason)) = params.get::<(String, String)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "expected (ss)");
                return;
            };
            let who = resolve_app_name(&app_name);
            let why = sanitize_logind_text(&reason, DEFAULT_WHY);
            let cookie = state.allocate_cookie();
            state
                .screensaver_inhibits
                .borrow_mut()
                .insert(cookie, ScreenSaverEntry { sender: sender.to_owned(), fd: None });
            state.watch_sender(sender);

            let st = Rc::clone(state);
            let owner = sender.to_owned();
            glib::MainContext::default().spawn_local(async move {
                match acquire_logind_inhibitor(&st, "idle", &who, &why).await {
                    Ok(fd) => {
                        if let Some(entry) = st.screensaver_inhibits.borrow_mut().get_mut(&cookie) {
                            entry.fd = Some(fd);
                        } else {
                            drop(fd);
                        }
                        invocation.return_value(Some(&(cookie,).to_variant()));
                    }
                    Err(err) => {
                        let _ = st.release_screensaver_cookie(cookie, &owner);
                        glib::g_warning!("neodesk-explorer", "ScreenSaver.Inhibit failed: {err}");
                        invocation.return_error(gio::IOErrorEnum::Failed, &err);
                    }
                }
            });
        }
        "UnInhibit" => {
            let Some((cookie,)) = params.get::<(u32,)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "expected (u)");
                return;
            };
            if state.release_screensaver_cookie(cookie, sender) {
                invocation.return_value(None);
            } else {
                invocation.return_error(gio::DBusError::InvalidArgs, "unknown inhibit cookie");
            }
        }
        "SimulateUserActivity" => match notify_compositor_user_activity(state) {
            Ok(()) => invocation.return_value(None),
            Err(err) => {
                glib::g_warning!("neodesk-explorer", "ScreenSaver.SimulateUserActivity failed: {err}");
                invocation.return_error(gio::IOErrorEnum::Failed, &err);
            }
        },
        "GetActive" => invocation.return_value(Some(&(state.screensaver_active.get(),).to_variant())),
        "GetActiveTime" => {
            let secs = state
                .active_since
                .get()
                .filter(|_| state.screensaver_active.get())
                .map_or(0_u32, |since| u32::try_from(since.elapsed().as_secs()).unwrap_or(u32::MAX));
            invocation.return_value(Some(&(secs,).to_variant()));
        }
        "SetActive" => {
            let Some((active,)) = params.get::<(bool,)>() else {
                invocation.return_error(gio::DBusError::InvalidArgs, "expected (b)");
                return;
            };
            if active {
                request_logind_lock(state);
            }
            invocation.return_value(None);
        }
        "Lock" => {
            request_logind_lock(state);
            invocation.return_value(None);
        }
        _ => invocation.return_error(gio::DBusError::UnknownMethod, "unknown ScreenSaver method"),
    }
}

fn request_logind_lock(state: &Rc<InhibitState>) {
    let Some(session_path) = current_session_path() else { return };
    let st = Rc::clone(state);
    glib::MainContext::default().spawn_local(async move {
        if let Ok(sys) = ensure_system_bus(&st).await {
            let _ = sys
                .call_future(
                    Some(LOGIND),
                    &session_path,
                    LOGIND_SESSION,
                    "Lock",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    LOGIND_TIMEOUT_MS,
                )
                .await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_flags_map_to_expected_logind_what_tokens() {
        const FLAG_USER_SWITCH: u32 = 2;
        assert_eq!(portal_flags_to_logind_what(0), "");
        assert_eq!(portal_flags_to_logind_what(FLAG_USER_SWITCH), "");
        assert_eq!(portal_flags_to_logind_what(FLAG_SUSPEND), "sleep");
        assert_eq!(portal_flags_to_logind_what(FLAG_IDLE), "idle");
        assert_eq!(portal_flags_to_logind_what(FLAG_SUSPEND | FLAG_IDLE), "sleep:idle");
        assert_eq!(portal_flags_to_logind_what(FLAG_LOGOUT | FLAG_SUSPEND | FLAG_IDLE), "sleep:idle:shutdown");
    }

    #[test]
    fn logind_text_sanitization_strips_controls_and_applies_fallbacks() {
        assert_eq!(sanitize_logind_text("", DEFAULT_WHY), DEFAULT_WHY);
        assert_eq!(sanitize_logind_text("   \n\t\r  ", DEFAULT_WHY), DEFAULT_WHY);
        assert_eq!(sanitize_logind_text("Copying\nfiles\tnow\x00!", DEFAULT_WHY), "Copying files now !");
        let long = "a".repeat(MAX_LOGIND_TEXT_CHARS + 50);
        assert_eq!(sanitize_logind_text(&long, DEFAULT_WHO).len(), MAX_LOGIND_TEXT_CHARS);
    }

    #[test]
    fn resolve_app_name_falls_back_cleanly_for_empty_or_plain_names() {
        assert_eq!(resolve_app_name(""), DEFAULT_WHO);
        assert_eq!(resolve_app_name("   "), DEFAULT_WHO);
        assert_eq!(resolve_app_name("VLC"), "VLC");
    }

    #[test]
    fn introspection_xml_parses_all_expected_interfaces() {
        let inhibit = gio::DBusNodeInfo::for_xml(INHIBIT_XML).expect("valid inhibit XML");
        let iface = inhibit.lookup_interface(INHIBIT_INTERFACE).expect("inhibit interface");
        assert!(iface.lookup_method("Inhibit").is_some());
        assert!(iface.lookup_method("CreateMonitor").is_some());
        assert!(iface.lookup_method("QueryEndResponse").is_some());
        assert!(iface.lookup_signal("StateChanged").is_some());

        let session = gio::DBusNodeInfo::for_xml(SESSION_XML).expect("valid session XML");
        let session_iface = session.lookup_interface(SESSION_INTERFACE).expect("session interface");
        assert!(session_iface.lookup_method("Close").is_some());
        assert!(session_iface.lookup_signal("Closed").is_some());

        let screensaver = gio::DBusNodeInfo::for_xml(SCREENSAVER_XML).expect("valid screensaver XML");
        let screensaver_iface = screensaver.lookup_interface(SCREENSAVER_BUS_NAME).expect("screensaver interface");
        assert!(screensaver_iface.lookup_method("Inhibit").is_some());
        assert!(screensaver_iface.lookup_method("UnInhibit").is_some());
        assert!(screensaver_iface.lookup_method("SimulateUserActivity").is_some());
        assert!(screensaver_iface.lookup_method("GetActive").is_some());
    }
}
