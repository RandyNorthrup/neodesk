// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `fprintd` Touch ID / fingerprint verification over System D-Bus (`net.reactivated.Fprint`)
//! plus Apple T2 SEP lockout detection.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use neodesk_core::biometric::{
    BiometricKind, TOUCHID_STATUS_PATH, classify_biometric_kind, is_apple_hardware, read_dmi_vendor,
};
use neodesk_services::dbus::{self, Subscription};
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const FPRINT_BUS: &str = "net.reactivated.Fprint";
const FPRINT_MANAGER_PATH: &str = "/net/reactivated/Fprint/Manager";
const FPRINT_MANAGER: &str = "net.reactivated.Fprint.Manager";
const FPRINT_DEVICE: &str = "net.reactivated.Fprint.Device";
const DBUS_PROPS: &str = "org.freedesktop.DBus.Properties";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_DELAY: Duration = Duration::from_millis(600);

/// Notice shown when Apple T2 SEP keeps Touch ID locked until a macOS password login.
pub const T2_SEP_LOCKED_MESSAGE: &str = neodesk_core::biometric::T2_SEP_LOCKED_MESSAGE;

/// Parsed outcome of a `net.reactivated.Fprint.Device::VerifyStatus` signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// Fingerprint matched the enrolled user: unlock immediately.
    Match,
    /// Temporary scan issue or mismatch: display hint and keep/restart verification.
    Retry {
        /// Plain-text user feedback.
        message: String,
        /// Whether `fprintd` ended the current `VerifyStart` round and needs a fresh start.
        restart: bool,
    },
    /// Fatal or hardware error: stop fingerprint polling and leave password entry ready.
    Unavailable(Option<String>),
}

/// Interpret `fprintd`'s `(result, done)` `VerifyStatus` signal parameters.
#[must_use]
pub fn classify_verify_status(result: &str, done: bool) -> VerifyOutcome {
    match result {
        "verify-match" => VerifyOutcome::Match,
        "verify-no-match" => VerifyOutcome::Retry { message: "Fingerprint not recognized".to_owned(), restart: done },
        "verify-retry-scan" => VerifyOutcome::Retry { message: "Try scanning again".to_owned(), restart: done },
        "verify-swipe-too-short" => VerifyOutcome::Retry { message: "Hold finger on sensor".to_owned(), restart: done },
        "verify-finger-not-centered" => {
            VerifyOutcome::Retry { message: "Center finger on sensor".to_owned(), restart: done }
        }
        "verify-remove-and-retry" => {
            VerifyOutcome::Retry { message: "Lift finger and try again".to_owned(), restart: done }
        }
        "verify-disconnected" => VerifyOutcome::Unavailable(Some("Fingerprint sensor disconnected".to_owned())),
        _ => VerifyOutcome::Unavailable(None),
    }
}

/// Detect whether Apple T2 `t2-touchid` journal entries report that the SEP still has Touch ID locked.
#[must_use]
pub fn parse_t2_sep_locked(journal_output: &str) -> bool {
    for line in journal_output.lines() {
        if line.contains("SEP is still locked") {
            return true;
        }
        if line.contains("enrolled finger(s)") || line.contains("recognised finger") {
            return false;
        }
    }
    false
}

/// Query current boot's `t2-touchid` journal entries (returns `false` on non-Apple machines or missing `journalctl`).
#[must_use]
pub fn check_t2_sep_locked() -> bool {
    if !is_apple_hardware() {
        return false;
    }
    let Ok(out) = Command::new("journalctl").args(["-t", "t2-touchid", "-b", "-r", "-o", "cat", "--no-pager"]).output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    parse_t2_sep_locked(&String::from_utf8_lossy(&out.stdout))
}

/// Events emitted by [`FprintVerifier`] to the lock UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FprintEvent {
    /// Enrolled biometric sensor is claimed and listening (`Touch ID` on Apple hardware, `Fingerprint` otherwise).
    Ready(BiometricKind),
    /// Sensor matched the user.
    Matched,
    /// Temporary mismatch or scan retry hint.
    Hint(String),
    /// Sensor unavailable (no reader, no enrolled fingers, or hardware disconnect).
    Unavailable(Option<String>),
}

/// Live `fprintd` verification session on the GLib main loop; stops and releases the device on [`Self::stop`].
pub struct FprintVerifier {
    bus: RefCell<Option<Connection>>,
    device: RefCell<Option<String>>,
    stopped: Cell<bool>,
    subscription: RefCell<Option<Subscription>>,
    on_event: Rc<dyn Fn(FprintEvent)>,
}

impl FprintVerifier {
    /// Begin claiming the default fingerprint reader for `username` if enrolled fingers exist.
    #[must_use]
    pub fn start(username: String, on_event: impl Fn(FprintEvent) + 'static) -> Rc<Self> {
        let verifier = Rc::new(Self {
            bus: RefCell::new(None),
            device: RefCell::new(None),
            stopped: Cell::new(false),
            subscription: RefCell::new(None),
            on_event: Rc::new(on_event),
        });
        let weak = Rc::downgrade(&verifier);
        dbus::spawn(async move {
            let Ok(bus) = dbus::connect(zbus::Address::system()).await else {
                if let Some(v) = weak.upgrade() {
                    (v.on_event)(FprintEvent::Unavailable(None));
                }
                return;
            };
            let Some(v) = weak.upgrade() else { return };
            if v.stopped.get() {
                return;
            }
            v.run_claim(bus, username).await;
        });
        verifier
    }

    /// Stop listening for further fingerprint events; call [`Self::release_blocking`] once the main loop exits
    /// to flush `VerifyStop` and `Release` to `fprintd`.
    pub fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        self.subscription.borrow_mut().take();
    }

    /// Synchronously flush `VerifyStop` and `Release` to `fprintd` (call after `MainLoop::run` exits).
    pub fn release_blocking(&self) {
        self.stop();
        let bus = self.bus.borrow_mut().take();
        let device = self.device.borrow_mut().take();
        if let (Some(bus), Some(device)) = (bus, device) {
            let flush_timeout = Duration::from_millis(500);
            glib::MainContext::default().block_on(async move {
                let _ = dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "VerifyStop"), &(), flush_timeout).await;
                let _ = dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "Release"), &(), flush_timeout).await;
            });
        }
    }

    async fn run_claim(self: &Rc<Self>, bus: Connection, username: String) {
        let Ok((device_path,)) = dbus::call_for::<_, (OwnedObjectPath,)>(
            &bus,
            (FPRINT_BUS, FPRINT_MANAGER_PATH, FPRINT_MANAGER, "GetDefaultDevice"),
            &(),
            CALL_TIMEOUT,
        )
        .await
        else {
            (self.on_event)(FprintEvent::Unavailable(None));
            return;
        };
        let device = device_path.to_string();

        let Ok((fingers,)) = dbus::call_for::<_, (Vec<String>,)>(
            &bus,
            (FPRINT_BUS, &device, FPRINT_DEVICE, "ListEnrolledFingers"),
            &(username.as_str(),),
            CALL_TIMEOUT,
        )
        .await
        else {
            (self.on_event)(FprintEvent::Unavailable(None));
            return;
        };
        if fingers.is_empty() || self.stopped.get() {
            (self.on_event)(FprintEvent::Unavailable(None));
            return;
        }

        if dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "Claim"), &(username.as_str(),), CALL_TIMEOUT)
            .await
            .is_err()
        {
            (self.on_event)(FprintEvent::Unavailable(None));
            return;
        }
        if self.stopped.get() {
            let _ = dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "Release"), &(), CALL_TIMEOUT).await;
            return;
        }

        self.bus.replace(Some(bus.clone()));
        self.device.replace(Some(device.clone()));

        let weak = Rc::downgrade(self);
        let sub = dbus::subscribe(
            &bus,
            dbus::rule(None, Some(FPRINT_DEVICE), Some("VerifyStatus"), Some(&device)),
            move |msg| {
                if let (Some(v), Ok((result, done))) = (weak.upgrade(), msg.body().deserialize::<(String, bool)>()) {
                    v.handle_status(&result, done);
                }
            },
            || {},
        );
        self.subscription.replace(Some(sub));

        if dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "VerifyStart"), &("any",), CALL_TIMEOUT).await.is_ok()
        {
            let name = dbus::call_for::<_, (OwnedValue,)>(
                &bus,
                (FPRINT_BUS, &device, DBUS_PROPS, "Get"),
                &(FPRINT_DEVICE, "name"),
                CALL_TIMEOUT,
            )
            .await
            .ok()
            .and_then(|(v,)| String::try_from(v).ok())
            .unwrap_or_default();
            let kind = classify_biometric_kind(&name, &read_dmi_vendor(), Path::new(TOUCHID_STATUS_PATH).exists());
            (self.on_event)(FprintEvent::Ready(kind));
        } else {
            self.stop();
            (self.on_event)(FprintEvent::Unavailable(None));
        }
    }

    fn handle_status(self: &Rc<Self>, result: &str, done: bool) {
        if self.stopped.get() {
            return;
        }
        match classify_verify_status(result, done) {
            VerifyOutcome::Match => {
                self.stop();
                (self.on_event)(FprintEvent::Matched);
            }
            VerifyOutcome::Retry { message, restart } => {
                (self.on_event)(FprintEvent::Hint(message));
                if restart {
                    let weak = Rc::downgrade(self);
                    glib::timeout_add_local_once(RETRY_DELAY, move || {
                        if let Some(v) = weak.upgrade() {
                            v.restart_verify();
                        }
                    });
                }
            }
            VerifyOutcome::Unavailable(reason) => {
                self.stop();
                (self.on_event)(FprintEvent::Unavailable(reason));
            }
        }
    }

    fn restart_verify(self: &Rc<Self>) {
        if self.stopped.get() {
            return;
        }
        let (Some(bus), Some(device)) = (self.bus.borrow().clone(), self.device.borrow().clone()) else {
            return;
        };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let _ = dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "VerifyStop"), &(), CALL_TIMEOUT).await;
            if let Some(v) = weak.upgrade()
                && !v.stopped.get()
                && dbus::call(&bus, (FPRINT_BUS, &device, FPRINT_DEVICE, "VerifyStart"), &("any",), CALL_TIMEOUT)
                    .await
                    .is_err()
            {
                v.stop();
                (v.on_event)(FprintEvent::Unavailable(None));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_status_maps_match_retry_and_fatal_states() {
        assert_eq!(classify_verify_status("verify-match", true), VerifyOutcome::Match);
        assert_eq!(
            classify_verify_status("verify-no-match", true),
            VerifyOutcome::Retry { message: "Fingerprint not recognized".to_owned(), restart: true }
        );
        assert_eq!(
            classify_verify_status("verify-retry-scan", false),
            VerifyOutcome::Retry { message: "Try scanning again".to_owned(), restart: false }
        );
        assert!(matches!(classify_verify_status("verify-disconnected", true), VerifyOutcome::Unavailable(Some(_))));
        assert!(matches!(classify_verify_status("verify-unknown-error", true), VerifyOutcome::Unavailable(None)));
    }

    #[test]
    fn t2_sep_locked_parser_reads_latest_status_first() {
        assert!(parse_t2_sep_locked("t2-touchid: SEP is still locked\nolder enrolled finger(s)\n"));
        assert!(!parse_t2_sep_locked("recognised finger 1\nSEP is still locked\n"));
        assert!(!parse_t2_sep_locked("2 enrolled finger(s)\n"));
        assert!(!parse_t2_sep_locked(""));
    }
}
