// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fingerprints through fprintd: list, remove and enrol (enrolment reports progress as the user touches the
//! sensor) (`neodesk.settings.backends.fingerprint`).
//!
//! fprintd asks polkit; enrolling and deleting one's own fingerprints is allowed for the user at the seat.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;

use super::{LazyBus, millis};
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;

/// fprintd's bus name.
pub const FPRINT: &str = "net.reactivated.Fprint";
/// fprintd's manager.
pub const MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const MANAGER_IFACE: &str = "net.reactivated.Fprint.Manager";
/// A reader.
pub const DEVICE_IFACE: &str = "net.reactivated.Fprint.Device";
/// How long the reader may take to answer.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Every finger, in the order they are offered.
pub const FINGERS: [&str; 10] = [
    "right-index-finger",
    "left-index-finger",
    "right-thumb",
    "left-thumb",
    "right-middle-finger",
    "left-middle-finger",
    "right-ring-finger",
    "left-ring-finger",
    "right-little-finger",
    "left-little-finger",
];
/// The enrolment finished with a saved print.
pub const DONE_OK: &str = "enroll-completed";
/// What to tell the user for each retry.
pub const RETRY: [(&str, &str); 4] = [
    ("enroll-retry-scan", "Touch the sensor again"),
    ("enroll-swipe-too-short", "Swipe a little more slowly"),
    ("enroll-finger-not-centered", "Centre your finger on the sensor"),
    ("enroll-remove-and-retry", "Lift your finger and touch again"),
];
const AGAIN: &str = "Touch the sensor again";

/// `right-index-finger` → `Right index finger`.
#[must_use]
pub fn finger_name(finger: &str) -> String {
    capitalize(&finger.replace('-', " "))
}

/// Python's `str.capitalize()`: the first character in title case, the rest in lower case.
#[must_use]
pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else { return String::new() };
    let title: String = title_case(first);
    title + &chars.as_str().to_lowercase()
}

/// One character in title case: the digraphs' own title forms, otherwise the first character of its upper case
/// and the rest in lower case (`ß` → `Ss`, `ﬁ` → `Fi`), as Unicode's title case mapping gives for them.
fn title_case(c: char) -> String {
    match c {
        'ǆ' | 'ǅ' | 'Ǆ' => "ǅ".to_owned(),
        'ǉ' | 'ǈ' | 'Ǉ' => "ǈ".to_owned(),
        'ǌ' | 'ǋ' | 'Ǌ' => "ǋ".to_owned(),
        'ǳ' | 'ǲ' | 'Ǳ' => "ǲ".to_owned(),
        other => {
            let upper: String = other.to_uppercase().collect();
            let mut chars = upper.chars();
            chars.next().map_or_else(String::new, |first| first.to_string() + &chars.as_str().to_lowercase())
        }
    }
}

/// Instructions while enrolling.
pub type Progress = Rc<dyn Fn(&str)>;
/// The outcome of enrolling (saved, message).
pub type Done = Rc<dyn Fn(bool, &str)>;

/// What the Lock & login page asks of the reader (tests pass a fake).
pub trait Prints {
    /// Whether this machine has a fingerprint reader attached.
    fn has_reader(&self) -> bool {
        true
    }
    /// Fingers saved on the reader.
    fn enrolled(&self) -> Vec<String>;
    /// Delete one saved finger; the message to show.
    ///
    /// # Errors
    /// No reader, or it refused.
    fn remove(&self, finger: &str) -> Res<String>;
    /// The first finger not yet saved.
    ///
    /// # Errors
    /// Every finger is saved.
    fn next_finger(&self) -> Res<String>;
    /// Start saving `finger`; `progress` gets instructions, `done` the outcome (the reader is then freed).
    ///
    /// # Errors
    /// No reader, or it refused.
    fn enroll(&self, finger: &str, progress: Progress, done: Done) -> Res<()>;
    /// Stop enrolling and free the reader.
    fn cancel_enroll(&self);
}

struct Inner {
    bus: LazyBus,
    user: String,
    subscription: RefCell<Option<gio::SignalSubscription>>,
}

/// The user's fingerprints on the default reader.
pub struct Fingerprints {
    inner: Rc<Inner>,
}

impl Fingerprints {
    /// The prints of `user` on `bus`.
    #[must_use]
    pub fn new(bus: LazyBus, user: &str) -> Self {
        Self { inner: Rc::new(Inner { bus, user: user.to_owned(), subscription: RefCell::new(None) }) }
    }

    /// The prints of the user running Settings (`getpass.getuser()`), on the system bus.
    #[must_use]
    pub fn system() -> Self {
        Self::new(LazyBus::default(), &current_user())
    }

    /// The default reader's object path (None: no reader or fprintd missing).
    #[must_use]
    pub fn device(&self) -> Option<String> {
        self.inner.device()
    }
}

/// `getpass.getuser()`: LOGNAME, USER, LNAME or USERNAME, else the account of this process.
#[must_use]
pub fn current_user() -> String {
    for name in ["LOGNAME", "USER", "LNAME", "USERNAME"] {
        if let Some(user) = std::env::var_os(name).filter(|v| !v.is_empty()) {
            return user.to_string_lossy().into_owned();
        }
    }
    nix::unistd::User::from_uid(nix::unistd::getuid()).ok().flatten().map_or_default(|user| user.name)
}

impl Inner {
    fn call(&self, path: &str, iface: &str, method: &str, args: Option<&Variant>) -> Res<Variant> {
        self.bus
            .get()?
            .call_sync(
                Some(FPRINT),
                path,
                iface,
                method,
                args,
                None,
                gio::DBusCallFlags::NONE,
                millis(CALL_TIMEOUT),
                gio::Cancellable::NONE,
            )
            .map_err(|err| {
                if tools::remote_name(&err).ends_with("NoSuchDevice") {
                    SettingError::new("there is no fingerprint reader")
                } else {
                    SettingError(format!("the fingerprint reader refused: {}", tools::plain(&err)))
                }
            })
    }

    fn device(&self) -> Option<String> {
        let reply = self.call(MANAGER_PATH, MANAGER_IFACE, "GetDefaultDevice", None).ok()?;
        Some(super::power::shown(&reply.child_value(0)))
    }

    fn require(&self) -> Res<String> {
        self.device().ok_or_else(|| SettingError::new("there is no fingerprint reader"))
    }

    fn enrolled(&self) -> Vec<String> {
        let Some(path) = self.device() else { return Vec::new() };
        // fprintd reports "no enrolled prints" as an error
        let Ok(reply) =
            self.call(&path, DEVICE_IFACE, "ListEnrolledFingers", Some(&(self.user.as_str(),).to_variant()))
        else {
            return Vec::new();
        };
        reply.child_value(0).get::<Vec<String>>().unwrap_or_default()
    }

    fn cancel_enroll(&self, path: Option<&str>) {
        self.subscription.replace(None);
        let Some(device) = path.map(str::to_owned).or_else(|| self.device()) else { return };
        for method in ["EnrollStop", "Release"] {
            let _ = self.call(&device, DEVICE_IFACE, method, None); // not enrolling / not claimed any more
        }
    }
}

impl Prints for Fingerprints {
    fn has_reader(&self) -> bool {
        self.device().is_some()
    }

    fn enrolled(&self) -> Vec<String> {
        self.inner.enrolled()
    }

    fn remove(&self, finger: &str) -> Res<String> {
        let inner = &self.inner;
        let path = inner.require()?;
        inner.call(&path, DEVICE_IFACE, "Claim", Some(&(inner.user.as_str(),).to_variant()))?;
        let deleted = inner.call(&path, DEVICE_IFACE, "DeleteEnrolledFinger", Some(&(finger,).to_variant()));
        let released = inner.call(&path, DEVICE_IFACE, "Release", None);
        released?; // as Python's `finally`: a failed release is the error even after a failed delete
        deleted?;
        Ok(format!("{} removed", finger_name(finger)))
    }

    fn next_finger(&self) -> Res<String> {
        let taken = self.enrolled();
        FINGERS
            .iter()
            .find(|f| !taken.iter().any(|t| t == *f))
            .map(|f| (*f).to_owned())
            .ok_or_else(|| SettingError::new("every finger is already saved"))
    }

    fn enroll(&self, finger: &str, progress: Progress, done: Done) -> Res<()> {
        let inner = &self.inner;
        let path = inner.require()?;
        inner.call(&path, DEVICE_IFACE, "Claim", Some(&(inner.user.as_str(),).to_variant()))?;
        let weak: Weak<Inner> = Rc::downgrade(inner);
        let (device, shown) = (path.clone(), Rc::clone(&progress));
        let subscription = inner.bus.get()?.subscribe_to_signal(
            Some(FPRINT),
            Some(DEVICE_IFACE),
            Some("EnrollStatus"),
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some((result, finished)) = signal.parameters.get::<(String, bool)>() else { return };
                if !finished {
                    shown(RETRY.iter().find(|(r, _)| *r == result).map_or(AGAIN, |(_, m)| m));
                    return;
                }
                if let Some(inner) = weak.upgrade() {
                    inner.cancel_enroll(Some(&device));
                }
                let saved = result == DONE_OK;
                done(saved, &if saved { "Fingerprint saved".to_owned() } else { format!("Not saved ({result})") });
            },
        );
        inner.subscription.replace(Some(subscription));
        if let Err(err) = inner.call(&path, DEVICE_IFACE, "EnrollStart", Some(&(finger,).to_variant())) {
            inner.cancel_enroll(Some(&path));
            return Err(err);
        }
        progress(&format!("Touch the sensor with your {}", finger_name(finger).to_lowercase()));
        Ok(())
    }

    fn cancel_enroll(&self) {
        self.inner.cancel_enroll(None);
    }
}
