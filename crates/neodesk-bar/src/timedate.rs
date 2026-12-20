// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The clock flyout's source: systemd-timedated over D-Bus (what timedatectl talks to), without starting a program
//! (`neodesk.bar.timedate`).
//!
//! The same properties and the same calls as `timedatectl` (interactive, so polkit may ask), and errors worded as
//! timedatectl worded them ("Failed to set time zone: ...").

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use zbus::Connection;

use crate::dbus::{self, Props, Subscription};
use crate::sources::Listeners;

const TIMEDATE: &str = "org.freedesktop.timedate1";
const TIMEDATE_PATH: &str = "/org/freedesktop/timedate1";
const READ_TIMEOUT: Duration = Duration::from_secs(3);
/// polkit may ask for a password first.
const CHANGE_TIMEOUT: Duration = Duration::from_secs(120);
const LOCALTIME: &str = "/etc/localtime";
const USEC: f64 = 1_000_000.0;

/// What `timedatectl show` reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeState {
    /// The time zone.
    pub timezone: String,
    /// Automatic time on.
    pub ntp: bool,
    /// Synchronised with a time server.
    pub synced: bool,
    /// A time sync service is installed.
    pub can_ntp: bool,
}

/// Gets "" on success, else timedatectl's message.
pub type Done = Box<dyn FnOnce(String)>;

/// What the clock flyout reads and changes: timedated, or a stand-in that has already answered.
pub trait TimeSource {
    /// The state (None until timedated has answered).
    fn state(&self) -> Option<TimeState>;
    /// Who hears every change.
    fn listeners(&self) -> &Listeners;
    /// Read the state again.
    fn refresh(&self);
    /// The time zones `timedatectl list-timezones` lists.
    fn zones(&self, then: Box<dyn FnOnce(Vec<String>)>);
    /// Turn automatic time on or off (timedatectl set-ntp).
    fn set_ntp(&self, on: bool, done: Done);
    /// Change the time zone (timedatectl set-timezone).
    fn set_timezone(&self, zone: &str, done: Done);
    /// Set the clock to a moment, in seconds since the epoch (timedatectl set-time).
    fn set_time(&self, epoch_seconds: f64, done: Done);
}

/// The system time zone straight from a localtime link (instant, before timedated has answered).
#[must_use]
pub fn local_zone(localtime: &str) -> String {
    let target =
        std::fs::canonicalize(localtime).map_or_else(|_| localtime.to_owned(), |p| p.to_string_lossy().into_owned());
    target.split_once("/zoneinfo/").map_or_else(|| "UTC".to_owned(), |(_, zone)| zone.to_owned())
}

/// The system time zone from /etc/localtime.
#[must_use]
pub fn system_zone() -> String {
    local_zone(LOCALTIME)
}

/// The flyout's reading of timedated's properties.
#[must_use]
pub fn state_of(props: &Props) -> TimeState {
    let zone = dbus::string(props, "Timezone");
    TimeState {
        timezone: if zone.is_empty() { "UTC".to_owned() } else { zone },
        ntp: dbus::boolean(props, "NTP"),
        synced: dbus::boolean(props, "NTPSynchronized"),
        can_ntp: dbus::boolean(props, "CanNTP"),
    }
}

/// timedated's state (None until it has answered), followed by signal; listeners hear every change.
pub struct TimeDate {
    bus: Option<Connection>,
    me: Weak<TimeDate>,
    state: RefCell<Option<TimeState>>,
    listeners: Listeners,
    subscription: RefCell<Option<Subscription>>,
}

impl TimeDate {
    /// Follow timedated on the system `bus` (None: nothing to follow).
    #[must_use]
    pub fn new(bus: Option<Connection>) -> Rc<Self> {
        let timedate = Rc::new_cyclic(|me| Self {
            bus: bus.clone(),
            me: me.clone(),
            state: RefCell::new(None),
            listeners: Listeners::default(),
            subscription: RefCell::new(None),
        });
        if let Some(bus) = bus {
            let weak = Rc::downgrade(&timedate);
            let subscription = dbus::subscribe(
                &bus,
                dbus::rule(None, Some(dbus::PROPERTIES), Some("PropertiesChanged"), Some(TIMEDATE_PATH)),
                move |_| {
                    if let Some(timedate) = weak.upgrade() {
                        timedate.refresh();
                    }
                },
                || {},
            );
            timedate.subscription.replace(Some(subscription));
        }
        timedate
    }

    fn change<B>(&self, method: &'static str, body: B, what: &'static str, done: Done)
    where
        B: serde::Serialize + zbus::zvariant::DynamicType + 'static,
    {
        let Some(bus) = self.bus.clone() else {
            done(format!("Failed to set {what}: timedated is not available"));
            return;
        };
        let weak = self.me.clone();
        dbus::spawn(async move {
            let target = (TIMEDATE, TIMEDATE_PATH, TIMEDATE, method);
            match dbus::call_interactive(&bus, target, &body, CHANGE_TIMEOUT).await {
                Err(err) => done(format!("Failed to set {what}: {}", err.plain())), // as timedatectl prints it
                Ok(()) => done(String::new()),
            }
            if let Some(timedate) = weak.upgrade() {
                timedate.refresh();
            }
        });
    }
}

impl TimeSource for TimeDate {
    fn state(&self) -> Option<TimeState> {
        self.state.borrow().clone()
    }

    fn listeners(&self) -> &Listeners {
        &self.listeners
    }

    /// Read timedated's properties again (it is started on demand and exits when idle).
    fn refresh(&self) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = self.me.clone();
        dbus::spawn(async move {
            let target = (TIMEDATE, TIMEDATE_PATH, dbus::PROPERTIES, "GetAll");
            let reply: Result<(Props,), _> = dbus::call_for(&bus, target, &(TIMEDATE,), READ_TIMEOUT).await;
            let (Some(timedate), Ok((props,))) = (weak.upgrade(), reply) else { return };
            timedate.state.replace(Some(state_of(&props)));
            timedate.listeners.notify();
        });
    }

    /// The time zones (empty without timedated).
    fn zones(&self, then: Box<dyn FnOnce(Vec<String>)>) {
        let Some(bus) = self.bus.clone() else {
            then(Vec::new());
            return;
        };
        dbus::spawn(async move {
            let target = (TIMEDATE, TIMEDATE_PATH, TIMEDATE, "ListTimezones");
            let reply: Result<(Vec<String>,), _> = dbus::call_for(&bus, target, &(), READ_TIMEOUT).await;
            then(reply.map_or_default(|(zones,)| zones));
        });
    }

    fn set_ntp(&self, on: bool, done: Done) {
        self.change("SetNTP", (on, true), "ntp", done);
    }

    fn set_timezone(&self, zone: &str, done: Done) {
        self.change("SetTimezone", (zone.to_owned(), true), "time zone", done);
    }

    #[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
    fn set_time(&self, epoch_seconds: f64, done: Done) {
        self.change("SetTime", ((epoch_seconds * USEC).trunc() as i64, false, true), "time", done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zone_comes_from_the_localtime_link() {
        let dir = tempfile::tempdir().unwrap();
        let zoneinfo = dir.path().join("zoneinfo/America");
        std::fs::create_dir_all(&zoneinfo).unwrap();
        std::fs::write(zoneinfo.join("Los_Angeles"), "").unwrap();
        let link = dir.path().join("localtime");
        std::os::unix::fs::symlink(zoneinfo.join("Los_Angeles"), &link).unwrap();
        assert_eq!(local_zone(link.to_str().unwrap()), "America/Los_Angeles");
        assert_eq!(local_zone("/nonexistent/localtime"), "UTC");
    }

    #[test]
    fn without_timedated_a_change_says_so() {
        let timedate = TimeDate::new(None);
        let said = Rc::new(RefCell::new(String::new()));
        let heard = Rc::clone(&said);
        timedate.set_timezone("UTC", Box::new(move |message| heard.replace(message).clone_from(&String::new())));
        assert_eq!(*said.borrow(), "Failed to set time zone: timedated is not available");
    }
}
