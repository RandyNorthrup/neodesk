// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Resident desktop notification daemon (`org.freedesktop.Notifications` + `org.neodesk.Notifications`).
//!
//! Runs on GTK's main loop inside `neodesk-shell`: accepts standard desktop notifications, displays frosted-glass
//! toasts via [`toasts::ToastStack`], manages auto-expiry timers (paused while hovered), maintains the history ring
//! and Do Not Disturb state, and exposes `org.neodesk.Notifications` for the bar's Notification Centre and Settings.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gio::prelude::*;
use neodesk_core::config::NotificationsConfig;
use neodesk_services::notifications::{
    self, CAPABILITIES, CLOSE_CALL, CLOSE_DISMISSED, CLOSE_EXPIRED, FDO_BUS, FDO_INTERFACE, FDO_PATH, FDO_XML,
    IncomingNotification, NEODESK_BUS, NEODESK_INTERFACE, NEODESK_PATH, NEODESK_XML, NotificationStore, SERVER_NAME,
    SERVER_VENDOR, SERVER_VERSION, SPEC_VERSION, StateSnapshot,
};
use serde_json::{Value, json};

pub mod toasts;

use toasts::{Callbacks, ToastStack};

fn now_unix_s() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_secs()).ok()).unwrap_or(0)
}

/// Direct in-process callback invoked when the user clicks an action button on a local OS toast.
pub type LocalActionCallback = Rc<dyn Fn(&str)>;

struct Inner {
    bus: gio::DBusConnection,
    store: RefCell<NotificationStore>,
    stack: ToastStack,
    timers: RefCell<HashMap<u32, glib::SourceId>>,
    hovered: RefCell<HashSet<u32>>,
    local_actions: RefCell<HashMap<u32, LocalActionCallback>>,
    _fdo_reg: gio::RegistrationId,
    _neodesk_reg: gio::RegistrationId,
    fdo_owner: RefCell<Option<gio::OwnerId>>,
    neodesk_owner: RefCell<Option<gio::OwnerId>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        for (_, source) in self.timers.borrow_mut().drain() {
            source.remove();
        }
        if let Some(id) = self.fdo_owner.borrow_mut().take() {
            gio::bus_unown_name(id);
        }
        if let Some(id) = self.neodesk_owner.borrow_mut().take() {
            gio::bus_unown_name(id);
        }
    }
}

/// The resident notification daemon and frosted-glass toast stack.
#[derive(Clone)]
pub struct NotificationDaemon {
    inner: Rc<Inner>,
}

impl NotificationDaemon {
    /// Register `org.freedesktop.Notifications` and `org.neodesk.Notifications` on `bus` and create the toast stack.
    ///
    /// # Errors
    /// Returns an error if the D-Bus objects cannot be registered on `bus`.
    pub fn start(
        display: &gtk::gdk::Display,
        bus: gio::DBusConnection,
        config: NotificationsConfig,
    ) -> Result<Self, glib::Error> {
        let fdo_node = gio::DBusNodeInfo::for_xml(FDO_XML)?;
        let fdo_iface = fdo_node
            .lookup_interface(FDO_INTERFACE)
            .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::InvalidData, "missing FDO notifications interface"))?;
        let neo_node = gio::DBusNodeInfo::for_xml(NEODESK_XML)?;
        let neo_iface = neo_node.lookup_interface(NEODESK_INTERFACE).ok_or_else(|| {
            glib::Error::new(gio::IOErrorEnum::InvalidData, "missing NeoDesk notifications interface")
        })?;

        let daemon_slot: Rc<RefCell<Weak<Inner>>> = Rc::new(RefCell::new(Weak::new()));

        let callbacks = {
            let slot_dismiss = Rc::clone(&daemon_slot);
            let slot_action = Rc::clone(&daemon_slot);
            let slot_hover = Rc::clone(&daemon_slot);
            Callbacks {
                on_dismiss: Rc::new(move |id| {
                    if let Some(d) = upgrade_slot(&slot_dismiss) {
                        d.dismiss_by_user(id);
                    }
                }),
                on_action: Rc::new(move |id, key| {
                    if let Some(d) = upgrade_slot(&slot_action) {
                        d.invoke_action(id, &key);
                    }
                }),
                on_hover: Rc::new(move |id, inside| {
                    if let Some(d) = upgrade_slot(&slot_hover) {
                        d.set_hovered(id, inside);
                    }
                }),
            }
        };

        let mut store = NotificationStore::new(config);
        if let Ok(dirs) = neodesk_core::paths::resolve() {
            store.set_android_system_packages_path(dirs.data_home.join("neodesk/android-system-packages.txt"));
        }
        let stack = ToastStack::new(display, store.anchor(), callbacks);

        let fdo_slot = Rc::clone(&daemon_slot);
        let fdo_reg = bus
            .register_object(FDO_PATH, &fdo_iface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                if let Some(d) = upgrade_slot(&fdo_slot) {
                    d.handle_fdo_call(method, &params, invocation);
                } else {
                    invocation
                        .return_error(gio::IOErrorEnum::Cancelled, "NeoDesk notification daemon is shutting down");
                }
            })
            .build()?;

        let neo_slot = Rc::clone(&daemon_slot);
        let neodesk_reg = bus
            .register_object(NEODESK_PATH, &neo_iface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                if let Some(d) = upgrade_slot(&neo_slot) {
                    d.handle_neodesk_call(method, &params, invocation);
                } else {
                    invocation
                        .return_error(gio::IOErrorEnum::Cancelled, "NeoDesk notification daemon is shutting down");
                }
            })
            .build()?;

        let fdo_owner = gio::bus_own_name_on_connection(
            &bus,
            FDO_BUS,
            gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
            |_, _| {},
            |_, _| {},
        );
        let neodesk_owner = gio::bus_own_name_on_connection(
            &bus,
            NEODESK_BUS,
            gio::BusNameOwnerFlags::ALLOW_REPLACEMENT,
            |_, _| {},
            |_, _| {},
        );

        let inner = Rc::new(Inner {
            bus,
            store: RefCell::new(store),
            stack,
            timers: RefCell::new(HashMap::new()),
            hovered: RefCell::new(HashSet::new()),
            local_actions: RefCell::new(HashMap::new()),
            _fdo_reg: fdo_reg,
            _neodesk_reg: neodesk_reg,
            fdo_owner: RefCell::new(Some(fdo_owner)),
            neodesk_owner: RefCell::new(Some(neodesk_owner)),
        });
        *daemon_slot.borrow_mut() = Rc::downgrade(&inner);
        Ok(Self { inner })
    }

    /// Apply updated `[notifications]` settings live (anchor position, timeout, history cap, muted apps).
    pub fn apply_config(&self, config: NotificationsConfig) {
        let anchor = {
            let mut store = self.inner.store.borrow_mut();
            store.apply_config(config);
            store.anchor()
        };
        self.inner.stack.set_position(anchor);
        self.emit_changed();
    }

    /// Current state snapshot (for IPC / tests).
    #[must_use]
    pub fn snapshot(&self) -> StateSnapshot {
        self.inner.store.borrow().snapshot()
    }

    /// Whether a notice with this replacement tag is on screen.
    #[must_use]
    pub fn shows(&self, tag: &str) -> bool {
        self.inner.store.borrow().active().iter().any(|note| note.synchronous_tag.as_deref() == Some(tag))
    }

    /// Post an internal NeoDesk OS interactive toast (e.g. removable-media `AutoPlay`) directly without a D-Bus hop.
    pub fn post_local(&self, incoming: IncomingNotification, on_action: Option<LocalActionCallback>) {
        let outcome = self.inner.store.borrow_mut().notify(incoming, now_unix_s());
        self.cancel_timer(outcome.id);
        if outcome.show_toast {
            if let Some(cb) = on_action {
                self.inner.local_actions.borrow_mut().insert(outcome.id, cb);
            } else {
                self.inner.local_actions.borrow_mut().remove(&outcome.id);
            }
            self.render();
            if outcome.timeout_ms > 0 {
                self.arm_timer(outcome.id, outcome.timeout_ms);
            }
        } else {
            self.inner.local_actions.borrow_mut().remove(&outcome.id);
        }
        self.emit_changed();
    }

    /// Handle a `notifications` warm-socket IPC request (`state`, `dnd-on`, `dnd-off`, `dnd-toggle`, `dismiss-all`,
    /// `clear`, `restore`).
    ///
    /// # Errors
    /// Returns an error string when `action` is not recognised.
    pub fn handle_request(&self, action: &str) -> Result<Value, String> {
        match action {
            "" | "state" => Ok(serde_json::to_value(self.snapshot()).unwrap_or_else(|_| json!({}))),
            "dnd-on" => {
                self.set_dnd(true);
                Ok(json!({"dnd": true}))
            }
            "dnd-off" => {
                self.set_dnd(false);
                Ok(json!({"dnd": false}))
            }
            "dnd-toggle" => {
                let next = !self.inner.store.borrow().dnd();
                self.set_dnd(next);
                Ok(json!({"dnd": next}))
            }
            "dismiss-all" => {
                self.dismiss_all();
                Ok(json!({"dismissed": true}))
            }
            "clear" => {
                self.clear_history();
                Ok(json!({"cleared": true}))
            }
            "restore" => Ok(json!({"restored": self.restore_last()})),
            other => Err(format!(
                "notifications: unknown action '{other}' (state, dnd-on, dnd-off, dnd-toggle, dismiss-all, clear, restore)"
            )),
        }
    }

    /// The toast stack window.
    #[must_use]
    pub fn window(&self) -> &gtk::Window {
        self.inner.stack.window()
    }

    fn handle_fdo_call(&self, method: &str, params: &glib::Variant, invocation: gio::DBusMethodInvocation) {
        match method {
            "GetCapabilities" => {
                let caps: Vec<&str> = CAPABILITIES.to_vec();
                invocation.return_value(Some(&(caps,).to_variant()));
            }
            "GetServerInformation" => {
                invocation.return_value(Some(&(SERVER_NAME, SERVER_VENDOR, SERVER_VERSION, SPEC_VERSION).to_variant()));
            }
            "Notify" => match notifications::parse_notify_variant(params) {
                Ok(incoming) => {
                    let outcome = self.inner.store.borrow_mut().notify(incoming, now_unix_s());
                    if !outcome.dropped {
                        self.cancel_timer(outcome.id);
                        if outcome.show_toast {
                            self.render();
                            if outcome.timeout_ms > 0 {
                                self.arm_timer(outcome.id, outcome.timeout_ms);
                            }
                        }
                        self.emit_changed();
                    }
                    invocation.return_value(Some(&(outcome.id,).to_variant()));
                }
                Err(err) => {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, &err);
                }
            },
            "CloseNotification" => {
                if let Some(id) = params.child_value(0).get::<u32>() {
                    self.close_active_with_reason(id, CLOSE_CALL);
                    invocation.return_value(None);
                } else {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected notification id");
                }
            }
            _ => {
                invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown method");
            }
        }
    }

    fn handle_neodesk_call(&self, method: &str, params: &glib::Variant, invocation: gio::DBusMethodInvocation) {
        match method {
            "GetState" => {
                let json_text = serde_json::to_string(&self.snapshot()).unwrap_or_else(|_| "{}".to_owned());
                invocation.return_value(Some(&(json_text,).to_variant()));
            }
            "SetDnd" => {
                if let Some(on) = params.child_value(0).get::<bool>() {
                    self.set_dnd(on);
                    invocation.return_value(None);
                } else {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected bool");
                }
            }
            "Dismiss" => {
                if let Some(id) = params.child_value(0).get::<u32>() {
                    self.dismiss_by_user(id);
                    invocation.return_value(None);
                } else {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected id");
                }
            }
            "DismissAll" => {
                self.dismiss_all();
                invocation.return_value(None);
            }
            "RemoveHistory" => {
                if let Some(id) = params.child_value(0).get::<u32>() {
                    if self.inner.store.borrow_mut().remove_history(id) {
                        self.emit_changed();
                    }
                    invocation.return_value(None);
                } else {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected id");
                }
            }
            "ClearHistory" => {
                self.clear_history();
                invocation.return_value(None);
            }
            "MarkRead" => {
                self.inner.store.borrow_mut().mark_read();
                self.emit_changed();
                invocation.return_value(None);
            }
            "RestoreLast" => {
                let restored = self.restore_last();
                invocation.return_value(Some(&(restored,).to_variant()));
            }
            "InvokeAction" => {
                if let (Some(id), Some(key)) =
                    (params.child_value(0).get::<u32>(), params.child_value(1).get::<String>())
                {
                    self.invoke_action(id, &key);
                    invocation.return_value(None);
                } else {
                    invocation.return_error(gio::IOErrorEnum::InvalidArgument, "expected (u32, string)");
                }
            }
            _ => {
                invocation.return_error(gio::IOErrorEnum::NotSupported, "unknown method");
            }
        }
    }

    fn set_dnd(&self, on: bool) {
        self.inner.store.borrow_mut().set_dnd(on);
        self.emit_changed();
    }

    fn dismiss_by_user(&self, id: u32) {
        self.close_active_with_reason(id, CLOSE_DISMISSED);
    }

    fn dismiss_all(&self) {
        let ids = self.inner.store.borrow_mut().dismiss_all();
        for id in &ids {
            self.cancel_timer(*id);
            self.inner.hovered.borrow_mut().remove(id);
            self.inner.local_actions.borrow_mut().remove(id);
            self.emit_closed(*id, CLOSE_DISMISSED);
        }
        self.render();
        self.emit_changed();
    }

    fn clear_history(&self) {
        self.inner.store.borrow_mut().clear_history();
        self.emit_changed();
    }

    fn restore_last(&self) -> bool {
        let restored = self.inner.store.borrow_mut().restore_last(now_unix_s());
        let Some(note) = restored else { return false };
        self.render();
        if note.timeout_ms > 0 {
            self.arm_timer(note.id, note.timeout_ms);
        }
        self.emit_changed();
        true
    }

    fn invoke_action(&self, id: u32, key: &str) {
        let resident = self.inner.store.borrow().active_by_id(id).is_some_and(|n| n.resident);
        let local_cb = self.inner.local_actions.borrow().get(&id).cloned();
        let _ =
            self.inner.bus.emit_signal(None, FDO_PATH, FDO_INTERFACE, "ActionInvoked", Some(&(id, key).to_variant()));
        if !resident {
            self.close_active_with_reason(id, CLOSE_DISMISSED);
        }
        if let Some(cb) = local_cb {
            cb(key);
        }
    }

    fn close_active_with_reason(&self, id: u32, reason: u32) {
        self.cancel_timer(id);
        self.inner.hovered.borrow_mut().remove(&id);
        self.inner.local_actions.borrow_mut().remove(&id);
        if self.inner.store.borrow_mut().close_active(id).is_some() {
            self.render();
            self.emit_closed(id, reason);
            self.emit_changed();
        }
    }

    fn set_hovered(&self, id: u32, inside: bool) {
        if inside {
            self.inner.hovered.borrow_mut().insert(id);
            self.cancel_timer(id);
            return;
        }
        self.inner.hovered.borrow_mut().remove(&id);
        if let Some(timeout_ms) = self.inner.store.borrow().active_by_id(id).map(|n| n.timeout_ms)
            && timeout_ms > 0
        {
            self.arm_timer(id, timeout_ms);
        }
    }

    fn arm_timer(&self, id: u32, timeout_ms: u32) {
        self.cancel_timer(id);
        let weak = Rc::downgrade(&self.inner);
        let source = glib::timeout_add_local_once(Duration::from_millis(u64::from(timeout_ms)), move || {
            let Some(inner) = weak.upgrade() else { return };
            let daemon = Self { inner };
            daemon.inner.timers.borrow_mut().remove(&id);
            if daemon.inner.hovered.borrow().contains(&id) {
                return;
            }
            daemon.close_active_with_reason(id, CLOSE_EXPIRED);
        });
        self.inner.timers.borrow_mut().insert(id, source);
    }

    fn cancel_timer(&self, id: u32) {
        if let Some(source) = self.inner.timers.borrow_mut().remove(&id) {
            source.remove();
        }
    }

    fn render(&self) {
        let active = self.inner.store.borrow().active().to_vec();
        self.inner.stack.render(&active);
    }

    fn emit_closed(&self, id: u32, reason: u32) {
        let _ = self.inner.bus.emit_signal(
            None,
            FDO_PATH,
            FDO_INTERFACE,
            "NotificationClosed",
            Some(&(id, reason).to_variant()),
        );
    }

    fn emit_changed(&self) {
        let _ = self.inner.bus.emit_signal(None, NEODESK_PATH, NEODESK_INTERFACE, "Changed", None);
    }
}

fn upgrade_slot(slot: &Rc<RefCell<Weak<Inner>>>) -> Option<NotificationDaemon> {
    slot.borrow().upgrade().map(|inner| NotificationDaemon { inner })
}
