// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live state of NeoDesk's native notification daemon (`org.neodesk.Notifications`) for the bar bell icon and
//! Notification Centre flyout.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use neodesk_services::notifications::{NEODESK_BUS, NEODESK_INTERFACE, NEODESK_PATH, StateSnapshot};
use zbus::Connection;

use crate::dbus::{self, Subscription};
use crate::sources::Listeners;

const CALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Follows `org.neodesk.Notifications` over the session bus; `state` is `None` when the daemon is not running.
pub struct Notifications {
    bus: Option<Connection>,
    /// Latest snapshot from `org.neodesk.Notifications` (`None` when daemon is absent).
    pub state: RefCell<Option<StateSnapshot>>,
    /// Listeners notified whenever `state` changes (the bar and any open Notification Centre flyout).
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl Notifications {
    /// Follow `org.neodesk.Notifications` on the session `bus` (`None`: nothing to follow).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Rc<Self> {
        let notifications = Rc::new(Self {
            bus: bus.clone(),
            state: RefCell::new(None),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
        });
        let Some(bus) = bus else { return notifications };

        let mut subs = Vec::new();
        let (weak, ready) = (Rc::downgrade(&notifications), Rc::downgrade(&notifications));
        subs.push(dbus::subscribe(
            &bus,
            dbus::rule(Some(NEODESK_BUS), Some(NEODESK_INTERFACE), Some("Changed"), Some(NEODESK_PATH)),
            move |_| {
                if let Some(n) = weak.upgrade() {
                    n.refresh();
                }
            },
            move || {
                if let Some(n) = ready.upgrade() {
                    n.refresh();
                }
            },
        ));

        let weak = Rc::downgrade(&notifications);
        subs.push(dbus::subscribe(
            &bus,
            dbus::rule_arg0(dbus::DBUS, "NameOwnerChanged", dbus::DBUS_PATH, NEODESK_BUS),
            move |msg| {
                let Some(n) = weak.upgrade() else { return };
                if let Ok((_, _, new_owner)) = msg.body().deserialize::<(String, String, String)>() {
                    if new_owner.is_empty() {
                        if n.state.replace(None).is_some() {
                            n.listeners.notify();
                        }
                    } else {
                        n.refresh();
                    }
                }
            },
            || {},
        ));

        notifications.subscriptions.replace(subs);
        notifications
    }

    /// Re-read the state snapshot from `org.neodesk.Notifications.GetState`.
    pub fn refresh(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply =
                dbus::call(&bus, (NEODESK_BUS, NEODESK_PATH, NEODESK_INTERFACE, "GetState"), &(), CALL_TIMEOUT).await;
            let Some(n) = weak.upgrade() else { return };
            let next = match reply {
                Ok(msg) => msg
                    .body()
                    .deserialize::<String>()
                    .ok()
                    .and_then(|json| serde_json::from_str::<StateSnapshot>(&json).ok()),
                Err(_) => None,
            };
            if *n.state.borrow() != next {
                n.state.replace(next);
                n.listeners.notify();
            }
        });
    }

    /// Latest snapshot (`None` when the daemon is not running).
    #[must_use]
    pub fn current(&self) -> Option<StateSnapshot> {
        self.state.borrow().clone()
    }

    /// Toggle Do Not Disturb on the daemon.
    pub fn set_dnd(&self, on: bool) {
        self.fire("SetDnd", (on,));
    }

    /// Dismiss one active popup notification.
    pub fn dismiss(&self, id: u32) {
        self.fire("Dismiss", (id,));
    }

    /// Dismiss all active popup notifications.
    pub fn dismiss_all(&self) {
        self.fire("DismissAll", ());
    }

    /// Remove one entry from history.
    pub fn remove_history(&self, id: u32) {
        self.fire("RemoveHistory", (id,));
    }

    /// Clear notification history.
    pub fn clear_history(&self) {
        self.fire("ClearHistory", ());
    }

    /// Mark all active & historical notifications read.
    pub fn mark_read(&self) {
        self.fire("MarkRead", ());
    }

    /// Invoke an action key on an active notification.
    pub fn invoke_action(&self, id: u32, key: &str) {
        self.fire("InvokeAction", (id, key.to_owned()));
    }

    fn fire<B>(&self, method: &'static str, body: B)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + 'static,
    {
        let Some(bus) = self.bus.clone() else { return };
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (NEODESK_BUS, NEODESK_PATH, NEODESK_INTERFACE, method), &body, CALL_TIMEOUT).await;
        });
    }
}
