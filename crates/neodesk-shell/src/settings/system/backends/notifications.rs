// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native notifications backend for Settings: talks directly to NeoDesk's resident notification service
//! (`org.neodesk.Notifications`) and validates `[notifications]` config values (no `mako` / `makoctl` dependency).

use std::cell::RefCell;

use gio::prelude::*;
use neodesk_core::config::NotificationsConfig;
use neodesk_core::pyrepr;
use neodesk_services::notifications::{
    DEFAULT_HISTORY_SIZE, DEFAULT_POSITION, DEFAULT_TIMEOUT_SECONDS, NEODESK_BUS, NEODESK_INTERFACE, NEODESK_PATH,
    StateSnapshot, is_valid_app_name,
};

use crate::settings::controls::{Res, SettingError};

const CALL_TIMEOUT_MS: i32 = 3000;

/// A notification entry displayed in Settings' Recent list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The app that sent it.
    pub app: String,
    /// Its title.
    pub summary: String,
}

/// Transport to the resident notification daemon (`org.neodesk.Notifications`).
pub trait NotificationsClient {
    /// Read the current DND state, active toasts and history.
    ///
    /// # Errors
    /// The daemon cannot be reached or returned invalid JSON.
    fn state(&self) -> Res<StateSnapshot>;

    /// Turn Do Not Disturb on or off.
    ///
    /// # Errors
    /// The daemon rejected the call or is unreachable.
    fn set_dnd(&self, on: bool) -> Res<()>;

    /// Show the most recent historical notification again (`false` when history is empty).
    ///
    /// # Errors
    /// The daemon rejected the call or is unreachable.
    fn restore_last(&self) -> Res<bool>;
}

/// D-Bus client talking to `org.neodesk.Notifications` on the session bus.
#[derive(Default)]
pub struct SessionNotificationsClient {
    bus: RefCell<Option<gio::DBusConnection>>,
}

impl SessionNotificationsClient {
    fn bus(&self) -> Res<gio::DBusConnection> {
        if let Some(conn) = self.bus.borrow().clone() {
            return Ok(conn);
        }
        let conn = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .map_err(|err| SettingError(format!("session bus unavailable: {}", err.message())))?;
        self.bus.replace(Some(conn.clone()));
        Ok(conn)
    }

    fn call(&self, method: &str, params: Option<&glib::Variant>) -> Res<glib::Variant> {
        self.bus()?
            .call_sync(
                Some(NEODESK_BUS),
                NEODESK_PATH,
                NEODESK_INTERFACE,
                method,
                params,
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
            .map_err(|err| SettingError(format!("NeoDesk notifications ({method}): {}", err.message())))
    }
}

impl NotificationsClient for SessionNotificationsClient {
    fn state(&self) -> Res<StateSnapshot> {
        let reply = self.call("GetState", None)?;
        let json = reply
            .child_value(0)
            .get::<String>()
            .ok_or_else(|| SettingError("NeoDesk notifications returned an unexpected state".to_owned()))?;
        serde_json::from_str(&json)
            .map_err(|err| SettingError(format!("NeoDesk notifications state could not be parsed: {err}")))
    }

    fn set_dnd(&self, on: bool) -> Res<()> {
        self.call("SetDnd", Some(&(on,).to_variant())).map(drop)
    }

    fn restore_last(&self) -> Res<bool> {
        let reply = self.call("RestoreLast", None)?;
        Ok(reply.child_value(0).get::<bool>().unwrap_or(false))
    }
}

/// Native notifications backend for `Settings → Notifications`.
pub struct Notifications {
    client: Box<dyn NotificationsClient>,
}

impl Notifications {
    /// Connect to NeoDesk's live session notification daemon.
    #[must_use]
    pub fn session() -> Self {
        Self { client: Box::new(SessionNotificationsClient::default()) }
    }

    /// Build with an injected client (unit tests).
    #[must_use]
    pub fn with_client(client: Box<dyn NotificationsClient>) -> Self {
        Self { client }
    }

    /// Validate `[notifications]` before/after saving (config watch applies it live to the daemon).
    ///
    /// # Errors
    /// An app name in `muted` is empty, multi-line or too long.
    pub fn validate(&self, settings: &NotificationsConfig) -> Res<()> {
        if let Some(app) = settings.muted.iter().find(|app| !is_valid_app_name(app)) {
            return Err(SettingError(format!("{} is not a valid app name", pyrepr::string(app))));
        }
        Ok(())
    }

    /// Effective position shown on the page.
    #[must_use]
    pub fn position(settings: &NotificationsConfig) -> String {
        if settings.position.is_empty() { DEFAULT_POSITION.to_owned() } else { settings.position.clone() }
    }

    /// Effective timeout in seconds ("0": until dismissed).
    #[must_use]
    pub fn timeout_seconds(settings: &NotificationsConfig) -> String {
        let secs = if settings.timeout_seconds >= 0 { settings.timeout_seconds } else { DEFAULT_TIMEOUT_SECONDS };
        secs.to_string()
    }

    /// Effective history ring size.
    #[must_use]
    pub fn history_size(settings: &NotificationsConfig) -> String {
        let cap = if settings.history >= 0 {
            usize::try_from(settings.history).unwrap_or(DEFAULT_HISTORY_SIZE)
        } else {
            DEFAULT_HISTORY_SIZE
        };
        cap.to_string()
    }

    /// Whether Do Not Disturb is active.
    #[must_use]
    pub fn dnd(&self) -> bool {
        self.client.state().is_ok_and(|s| s.dnd)
    }

    /// Turn Do Not Disturb on or off.
    ///
    /// # Errors
    /// The notification daemon could not be reached.
    pub fn set_dnd(&self, on: bool) -> Res<()> {
        self.client.set_dnd(on)
    }

    /// Recent notifications, newest first (active popups followed by history).
    #[must_use]
    pub fn history(&self) -> Vec<Note> {
        let Ok(snapshot) = self.client.state() else { return Vec::new() };
        snapshot
            .active
            .into_iter()
            .chain(snapshot.history)
            .map(|n| Note {
                app: if n.app_name.is_empty() { "Unknown app".to_owned() } else { n.app_name },
                summary: n.summary,
            })
            .collect()
    }

    /// Show the most recent notification again.
    ///
    /// # Errors
    /// The notification daemon could not be reached.
    pub fn restore(&self) -> Res<String> {
        if self.client.restore_last()? { Ok("Shown again".to_owned()) } else { Ok("Nothing in history".to_owned()) }
    }
}
