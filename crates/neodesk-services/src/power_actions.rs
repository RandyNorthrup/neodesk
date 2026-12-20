// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Session and power actions shared by the power menu and the bar's Power flyout: Lock, Sleep, Restart, Shut down
//! and Log out.
//!
//! `loginctl lock-session`, `systemctl suspend`, `systemctl reboot` and `systemctl poweroff` are front ends for
//! logind's D-Bus methods, and `hyprctl dispatch 'hl.dsp.exit()'` asks Hyprland to quit. NeoDesk calls logind
//! directly (interactive, so polkit may ask for a password) and asks Hyprland to end the session.
//!
//! Both `neodesk-shell` and `neodesk-bar` run as user services outside the graphical session's scope, so "the current
//! session" is logind's `auto` session: the caller's own, or else its user's display session.

use glib::prelude::*;

use crate::compositor::{Hyprland, hyprland_dir};
use crate::log;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const CURRENT_SESSION: &str = "auto";
const CALL_TIMEOUT_MS: i32 = -1; // D-Bus's default: an interactive call may wait for a polkit password
const INTERACTIVE: bool = true;
/// Hyprland's Lua dispatcher for quitting.
pub const EXIT_DISPATCHER: &str = "hl.dsp.exit()";

/// A session or power action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `loginctl lock-session`.
    Lock,
    /// `systemctl suspend`.
    Sleep,
    /// `systemctl reboot`.
    Restart,
    /// `systemctl poweroff`.
    ShutDown,
    /// `hyprctl dispatch 'hl.dsp.exit()'`.
    LogOut,
}

/// logind's method and arguments for `action` (None: log out, which is the compositor's).
#[must_use]
pub fn logind_call(action: Action) -> Option<(&'static str, glib::Variant)> {
    match action {
        Action::Lock => Some(("LockSession", (CURRENT_SESSION,).to_variant())),
        Action::Sleep => Some(("Suspend", (INTERACTIVE,).to_variant())),
        Action::Restart => Some(("Reboot", (INTERACTIVE,).to_variant())),
        Action::ShutDown => Some(("PowerOff", (INTERACTIVE,).to_variant())),
        Action::LogOut => None,
    }
}

/// Start `action`; logind's answer arrives later and only a failure is logged.
pub fn run(action: Action) {
    let Some((method, parameters)) = logind_call(action) else {
        if let Err(why) = exit_session() {
            log::warn(&format!("could not end the session: {why}"));
        }
        return;
    };
    let bus = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            log::warn(&format!("could not reach logind for {method}: {}", err.message()));
            return;
        }
    };
    bus.call(
        Some(LOGIND),
        MANAGER_PATH,
        MANAGER,
        method,
        Some(&parameters),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
        move |result| {
            if let Err(err) = result {
                log::warn(&format!("logind refused {method}: {}", crate::players::plain(&err)));
            }
        },
    );
}

/// Ask Hyprland to quit (`hyprctl dispatch 'hl.dsp.exit()'`).
///
/// # Errors
/// Not under Hyprland, Hyprland cannot be reached, or it answered something other than "ok".
pub fn exit_session() -> Result<(), String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let folder =
        hyprland_dir(runtime.as_deref(), signature.as_deref()).ok_or_else(|| "Hyprland is not running".to_owned())?;
    let answer = Hyprland::new(folder, "")
        .request(&format!("dispatch {EXIT_DISPATCHER}"))
        .map_err(|err| format!("Hyprland did not answer: {err}"))?;
    let answer = answer.trim();
    if !answer.is_empty() && !answer.eq_ignore_ascii_case("ok") {
        return Err(format!("Hyprland did not exit: {answer}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logind_calls_match_each_action() {
        assert_eq!(logind_call(Action::Lock).map(|(m, _)| m), Some("LockSession"));
        assert_eq!(logind_call(Action::Sleep).map(|(m, _)| m), Some("Suspend"));
        assert_eq!(logind_call(Action::Restart).map(|(m, _)| m), Some("Reboot"));
        assert_eq!(logind_call(Action::ShutDown).map(|(m, _)| m), Some("PowerOff"));
        assert!(logind_call(Action::LogOut).is_none());
    }
}
