// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Hardware-gated biometric availability model and canonical lock/login prompt strings.
//!
//! Shared by `neodesk-greeter`, `neodesk-lock`, `neodesk-setup`, and `neodesk-shell` so Touch ID / fingerprint
//! prompts are only shown when real biometric hardware (and enrolled fingers, where applicable) exist on the device.

use std::fs;
use std::path::Path;

/// Path written by Apple T2 `t2-touchid` udev/boot helpers when SEP keeps Touch ID locked after power loss.
pub const TOUCHID_STATUS_PATH: &str = "/run/touchid-status";

/// Notice shown when Apple T2 SEP keeps Touch ID locked until a macOS password login.
pub const T2_SEP_LOCKED_MESSAGE: &str =
    "Touch ID is locked. Use your password, then log into macOS once to re-enable it.";

/// Kind of biometric hardware present on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BiometricKind {
    /// No fingerprint reader is available on this device.
    #[default]
    None,
    /// Standard Linux `fprintd` fingerprint sensor (`ThinkPad`, Dell, HP, Framework, USB reader, etc.).
    Fingerprint,
    /// Apple T2 / Apple Silicon Touch ID sensor.
    TouchId,
}

impl BiometricKind {
    /// Human-readable sensor label (`"Touch ID"`, `"Fingerprint"`, or `None` when absent).
    #[must_use]
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Fingerprint => Some("Fingerprint"),
            Self::TouchId => Some("Touch ID"),
        }
    }

    /// Whether any biometric hardware is present.
    #[must_use]
    pub const fn is_present(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Resolved biometric readiness for a specific user on the current host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BiometricStatus {
    /// Whether an `fprintd` fingerprint device is physically present on the machine.
    pub device_present: bool,
    /// Sensor family (`None`, `Fingerprint`, or `TouchId`).
    pub kind: BiometricKind,
    /// Whether the target user has at least one enrolled fingerprint on the device.
    pub enrolled: bool,
    /// Apple T2 SEP lockout state (only meaningful when `kind == BiometricKind::TouchId`).
    pub t2_sep_locked: bool,
}

impl BiometricStatus {
    /// No biometric hardware or no enrolled fingers available.
    #[must_use]
    pub const fn none() -> Self {
        Self { device_present: false, kind: BiometricKind::None, enrolled: false, t2_sep_locked: false }
    }

    /// True when the user can actively authenticate with their biometric sensor right now.
    #[must_use]
    pub const fn can_authenticate(self) -> bool {
        self.device_present && self.enrolled && self.kind.is_present() && !self.t2_sep_locked
    }

    /// True when the Apple T2 Touch ID lockout notice should be displayed.
    #[must_use]
    pub const fn show_t2_lockout(self) -> bool {
        self.device_present && matches!(self.kind, BiometricKind::TouchId) && self.t2_sep_locked
    }
}

/// Detect whether the host is Apple hardware by reading DMI `sys_vendor`.
#[must_use]
pub fn is_apple_dmi_vendor(dmi_vendor: &str) -> bool {
    dmi_vendor.to_ascii_lowercase().contains("apple")
}

/// Read host DMI `sys_vendor` from sysfs (returns empty string in containers or non-DMI platforms).
#[must_use]
pub fn read_dmi_vendor() -> String {
    fs::read_to_string("/sys/class/dmi/id/sys_vendor").map_or_else(|_| String::new(), |s| s.trim().to_owned())
}

/// Detect whether this host is Apple hardware.
#[must_use]
pub fn is_apple_hardware() -> bool {
    is_apple_dmi_vendor(&read_dmi_vendor()) || Path::new(TOUCHID_STATUS_PATH).exists()
}

/// Classify a detected `fprintd` device into [`BiometricKind::TouchId`] vs [`BiometricKind::Fingerprint`].
#[must_use]
pub fn classify_biometric_kind(device_name: &str, dmi_vendor: &str, has_touchid_status_file: bool) -> BiometricKind {
    let lower = device_name.to_ascii_lowercase();
    if has_touchid_status_file
        || is_apple_dmi_vendor(dmi_vendor)
        || lower.contains("touch id")
        || lower.contains("touchid")
        || lower.contains("apple")
        || lower.contains("t2")
    {
        BiometricKind::TouchId
    } else {
        BiometricKind::Fingerprint
    }
}

/// Canonical placeholder text for the `neodesk-lock` password/PIN input pill.
#[must_use]
pub const fn lock_placeholder(status: BiometricStatus, has_pin: bool, checking: bool) -> &'static str {
    if checking {
        return "Checking…";
    }
    if status.can_authenticate() {
        return match (status.kind, has_pin) {
            (BiometricKind::TouchId, true) => "Touch ID, PIN or password",
            (BiometricKind::TouchId, false) => "Touch ID or password",
            (BiometricKind::Fingerprint, true) => "Fingerprint, PIN or password",
            (BiometricKind::Fingerprint, false) => "Fingerprint or password",
            (BiometricKind::None, true) => "PIN or password",
            (BiometricKind::None, false) => "Password",
        };
    }
    if has_pin { "PIN or password" } else { "Password" }
}

/// Canonical placeholder text for the `neodesk-greeter` password/PIN input pill.
///
/// Mirrors [`lock_placeholder`] strictly and never mentions Touch ID or fingerprint unless real hardware and
/// enrolled fingers are available for the selected user.
#[must_use]
pub const fn greeter_placeholder(status: BiometricStatus, has_pin: bool, checking: bool) -> &'static str {
    if checking {
        return "Checking…";
    }
    if status.show_t2_lockout() {
        return if has_pin { "PIN or password (Touch ID locked)" } else { "Password (Touch ID locked)" };
    }
    if status.can_authenticate() {
        return match (status.kind, has_pin) {
            (BiometricKind::TouchId, true) => "Touch ID, PIN or password",
            (BiometricKind::TouchId, false) => "Touch ID or password",
            (BiometricKind::Fingerprint, true) => "Fingerprint, PIN or password",
            (BiometricKind::Fingerprint, false) => "Fingerprint or password",
            (BiometricKind::None, true) => "PIN or password",
            (BiometricKind::None, false) => "Password",
        };
    }
    if has_pin { "PIN or password" } else { "Password" }
}

/// Status prompt displayed when the user initiates biometric login with an empty password field on `neodesk-greeter`.
#[must_use]
pub const fn greeter_biometric_prompt(kind: BiometricKind) -> &'static str {
    match kind {
        BiometricKind::TouchId => "Touch the Touch ID sensor…",
        BiometricKind::Fingerprint => "Touch the fingerprint sensor…",
        BiometricKind::None => "Logging in…",
    }
}

/// Plain-text error shown when the user presses Enter with an empty password field and biometric auth is unavailable.
#[must_use]
pub const fn greeter_empty_password_error(status: BiometricStatus, has_pin: bool) -> &'static str {
    if status.show_t2_lockout() {
        return if has_pin {
            "Touch ID is locked. Enter your PIN or password."
        } else {
            "Touch ID is locked. Enter your password."
        };
    }
    if has_pin { "Enter your PIN or password" } else { "Enter your password" }
}

/// Read whether Apple T2 `/run/touchid-status` currently reports `"locked"`.
#[must_use]
pub fn read_touchid_status_locked(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|s| s.trim() == "locked")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_apple_touchid_vs_generic_fingerprint_accurately() {
        assert_eq!(classify_biometric_kind("Virtual device with storage", "Apple Inc.", false), BiometricKind::TouchId);
        assert_eq!(classify_biometric_kind("Goodix MOC Fingerprint", "LENOVO", false), BiometricKind::Fingerprint);
        assert_eq!(classify_biometric_kind("Synaptics Prometheus", "Dell Inc.", false), BiometricKind::Fingerprint);
        assert_eq!(classify_biometric_kind("Any Sensor", "LENOVO", true), BiometricKind::TouchId);
        assert_eq!(BiometricKind::TouchId.label(), Some("Touch ID"));
        assert_eq!(BiometricKind::Fingerprint.label(), Some("Fingerprint"));
        assert_eq!(BiometricKind::None.label(), None);
    }

    #[test]
    fn non_fingerprint_devices_never_mention_touch_id_or_fingerprint() {
        let none = BiometricStatus::none();
        assert!(!none.can_authenticate());
        assert!(!none.show_t2_lockout());
        assert_eq!(lock_placeholder(none, false, false), "Password");
        assert_eq!(lock_placeholder(none, true, false), "PIN or password");
        assert_eq!(greeter_placeholder(none, false, false), "Password");
        assert_eq!(greeter_placeholder(none, true, false), "PIN or password");
        assert_eq!(greeter_empty_password_error(none, false), "Enter your password");
        assert_eq!(greeter_empty_password_error(none, true), "Enter your PIN or password");

        // Device present but user has no enrolled fingers -> still never prompts Touch ID/fingerprint.
        let unenrolled = BiometricStatus {
            device_present: true,
            kind: BiometricKind::TouchId,
            enrolled: false,
            t2_sep_locked: false,
        };
        assert!(!unenrolled.can_authenticate());
        assert_eq!(greeter_placeholder(unenrolled, false, false), "Password");
        assert_eq!(lock_placeholder(unenrolled, true, false), "PIN or password");
    }

    #[test]
    fn enrolled_touchid_and_generic_fingerprint_use_matching_labels() {
        let touchid = BiometricStatus {
            device_present: true,
            kind: BiometricKind::TouchId,
            enrolled: true,
            t2_sep_locked: false,
        };
        assert!(touchid.can_authenticate());
        assert_eq!(lock_placeholder(touchid, false, false), "Touch ID or password");
        assert_eq!(lock_placeholder(touchid, true, false), "Touch ID, PIN or password");
        assert_eq!(greeter_placeholder(touchid, false, false), "Touch ID or password");
        assert_eq!(greeter_placeholder(touchid, true, false), "Touch ID, PIN or password");
        assert_eq!(greeter_biometric_prompt(touchid.kind), "Touch the Touch ID sensor…");

        let fp = BiometricStatus {
            device_present: true,
            kind: BiometricKind::Fingerprint,
            enrolled: true,
            t2_sep_locked: false,
        };
        assert!(fp.can_authenticate());
        assert_eq!(lock_placeholder(fp, false, false), "Fingerprint or password");
        assert_eq!(lock_placeholder(fp, true, false), "Fingerprint, PIN or password");
        assert_eq!(greeter_placeholder(fp, false, false), "Fingerprint or password");
        assert_eq!(greeter_placeholder(fp, true, false), "Fingerprint, PIN or password");
        assert_eq!(greeter_biometric_prompt(fp.kind), "Touch the fingerprint sensor…");
    }

    #[test]
    fn t2_sep_lockout_only_applies_to_apple_touchid() {
        let locked_t2 =
            BiometricStatus { device_present: true, kind: BiometricKind::TouchId, enrolled: true, t2_sep_locked: true };
        assert!(!locked_t2.can_authenticate());
        assert!(locked_t2.show_t2_lockout());
        assert_eq!(greeter_placeholder(locked_t2, false, false), "Password (Touch ID locked)");
        assert_eq!(greeter_placeholder(locked_t2, true, false), "PIN or password (Touch ID locked)");
        assert_eq!(greeter_empty_password_error(locked_t2, false), "Touch ID is locked. Enter your password.");
        assert_eq!(lock_placeholder(locked_t2, false, true), "Checking…");
        assert_eq!(greeter_placeholder(locked_t2, false, true), "Checking…");

        // Non-Apple device ignores stale lockout flag cleanly.
        let non_apple =
            BiometricStatus { device_present: false, kind: BiometricKind::None, enrolled: false, t2_sep_locked: true };
        assert!(!non_apple.show_t2_lockout());
        assert_eq!(greeter_placeholder(non_apple, false, false), "Password");
    }
}
