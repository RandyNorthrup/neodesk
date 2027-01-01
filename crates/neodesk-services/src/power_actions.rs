// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Session and power actions shared by the power menu and the bar's Power flyout: Lock, Sleep, Restart, Shut down
//! and Log out.
//!
//! `loginctl lock-session`, `systemctl suspend`, `systemctl reboot` and `systemctl poweroff` are front ends for
//! logind's D-Bus methods. NeoDesk calls logind directly (interactive, so polkit may ask for a password), and asks the
//! compositor to end the session.
//!
//! Everything here happens at once. Before the session ends, the desktop process has every app close
//! ([`neodesk_core::session`]).
//!
//! Both `neodesk-shell` and `neodesk-bar` run as user services outside the graphical session's scope, so "the current
//! session" is logind's `auto` session: the caller's own, or else its user's display session.

use glib::prelude::*;
use neodesk_core::session::Ending;

use crate::idle::PowerButtonAction;
use crate::log;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const CURRENT_SESSION: &str = "auto";
const CALL_TIMEOUT_MS: i32 = -1; // D-Bus's default: an interactive call may wait for a polkit password
const INTERACTIVE: bool = true;
/// logind goes on though a program holds up the PC (`SD_LOGIND_SKIP_INHIBITORS`); polkit asks for a password first.
const SKIP_INHIBITORS: u64 = 1 << 4;
/// What such a program holds up.
const SHUTDOWN: &str = "shutdown";
/// It holds it up until it is done, instead of for a moment.
const BLOCK: &str = "block";

/// A session or power action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `loginctl lock-session`.
    Lock,
    /// `systemctl suspend`.
    Sleep,
    /// `systemctl hibernate`.
    Hibernate,
    /// `systemctl reboot`.
    Restart,
    /// `systemctl poweroff`.
    ShutDown,
    /// The compositor quits.
    LogOut,
}

impl Action {
    /// How it ends the session (`None`: the session goes on).
    #[must_use]
    pub const fn ending(self) -> Option<Ending> {
        match self {
            Self::Lock | Self::Sleep | Self::Hibernate => None,
            Self::Restart => Some(Ending::Restart),
            Self::ShutDown => Some(Ending::ShutDown),
            Self::LogOut => Some(Ending::LogOut),
        }
    }
}

impl From<Ending> for Action {
    fn from(ending: Ending) -> Self {
        match ending {
            Ending::LogOut => Self::LogOut,
            Ending::Restart => Self::Restart,
            Ending::ShutDown => Self::ShutDown,
        }
    }
}

/// A program that holds up restarting and shutting down, an installation for example.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    /// What it calls itself.
    pub who: String,
    /// What it is doing.
    pub why: String,
}

/// Those in logind's answer to `ListInhibitors`.
fn blockers_of(reply: &glib::Variant) -> Vec<Blocker> {
    type Inhibitors = Vec<(String, String, String, String, u32, u32)>; // what, who, why, mode, user, process
    let (all,) = reply.get::<(Inhibitors,)>().unwrap_or_default();
    all.into_iter()
        .filter(|(what, _, _, mode, ..)| mode == BLOCK && what.split(':').any(|part| part == SHUTDOWN))
        .map(|(_, who, why, ..)| Blocker { who, why })
        .collect()
}

/// logind's method and arguments for `action` (None: log out, which is the compositor's).
#[must_use]
pub fn logind_call(action: Action) -> Option<(&'static str, glib::Variant)> {
    match action {
        Action::Lock => Some(("LockSession", (CURRENT_SESSION,).to_variant())),
        Action::Sleep => Some(("Suspend", (INTERACTIVE,).to_variant())),
        Action::Hibernate => Some(("Hibernate", (INTERACTIVE,).to_variant())),
        Action::Restart => Some(("Reboot", (INTERACTIVE,).to_variant())),
        Action::ShutDown => Some(("PowerOff", (INTERACTIVE,).to_variant())),
        Action::LogOut => None,
    }
}

/// [`logind_call`], though a program holds up the PC.
fn forced_call(action: Action) -> Option<(&'static str, glib::Variant)> {
    match action {
        Action::Restart => Some(("RebootWithFlags", (SKIP_INHIBITORS,).to_variant())),
        Action::ShutDown => Some(("PowerOffWithFlags", (SKIP_INHIBITORS,).to_variant())),
        Action::Lock | Action::Sleep | Action::Hibernate | Action::LogOut => logind_call(action),
    }
}

/// What pressing the power button should actually do given the user's `configured` preference and whether the screen
/// is currently `locked`.
///
/// While locked, `Sleep`, `Hibernate`, and `Nothing` stay as chosen; `PowerMenu`, `ShutDown`, and `Lock` become
/// `Sleep` so a session with unsaved work cannot be ended or prompted from behind the lock screen.
#[must_use]
pub const fn effective_power_button_action(configured: PowerButtonAction, locked: bool) -> PowerButtonAction {
    if !locked {
        return configured;
    }
    match configured {
        PowerButtonAction::Hibernate => PowerButtonAction::Hibernate,
        PowerButtonAction::Nothing => PowerButtonAction::Nothing,
        PowerButtonAction::Sleep
        | PowerButtonAction::PowerMenu
        | PowerButtonAction::ShutDown
        | PowerButtonAction::Lock => PowerButtonAction::Sleep,
    }
}

/// Suspend without interactive authorization (used when the screen is locked). If logind reports that suspending is
/// not allowed without a prompt (`CanSuspend != "yes"`) or refuses `Suspend(false)`, invokes `on_unavailable` (for
/// example turning screens off via `Sight::set_power(false)`) and leaves the session safely locked without prompting
/// or losing unsaved work.
pub fn run_locked_sleep(on_unavailable: impl FnOnce() + 'static) {
    call_logind_with_flags("CanSuspend", None, gio::DBusCallFlags::NONE, move |result| {
        let can_suspend = result.ok().and_then(|v| v.get::<(String,)>()).is_some_and(|(s,)| s == "yes");
        if !can_suspend {
            log::warn("locked power button: suspend unavailable without interactive authorization");
            on_unavailable();
            return;
        }
        let params = (false,).to_variant();
        call_logind_with_flags("Suspend", Some(&params), gio::DBusCallFlags::NONE, move |res| {
            if let Err(why) = res {
                log::warn(&format!("logind refused non-interactive Suspend: {why}"));
                on_unavailable();
            }
        });
    });
}

/// Hibernate without interactive authorization (used when the screen is locked). Falls back to [`run_locked_sleep`]
/// (and then `on_unavailable`) when `CanHibernate != "yes"` or `Hibernate(false)` is refused.
pub fn run_locked_hibernate(on_unavailable: impl FnOnce() + 'static) {
    call_logind_with_flags("CanHibernate", None, gio::DBusCallFlags::NONE, move |result| {
        let can_hibernate = result.ok().and_then(|v| v.get::<(String,)>()).is_some_and(|(s,)| s == "yes");
        if !can_hibernate {
            run_locked_sleep(on_unavailable);
            return;
        }
        let params = (false,).to_variant();
        call_logind_with_flags("Hibernate", Some(&params), gio::DBusCallFlags::NONE, move |res| {
            if let Err(why) = res {
                log::warn(&format!("logind refused non-interactive Hibernate: {why}"));
                run_locked_sleep(on_unavailable);
            }
        });
    });
}

/// Start `action`; logind's answer arrives later and only a failure is logged.
pub fn run(action: Action) {
    start(logind_call(action));
}

/// Like [`run`], though a program holds up the PC. polkit asks for a password if one does.
pub fn run_anyway(action: Action) {
    start(forced_call(action));
}

fn start(call: Option<(&'static str, glib::Variant)>) {
    let Some((method, parameters)) = call else {
        if let Err(err) = neodesk_core::compositor::active_backend().exit_session() {
            log::warn(&format!("could not end the session: {err}"));
        }
        return;
    };
    call_logind(method, Some(&parameters), move |result| {
        if let Err(why) = result {
            log::warn(&format!("logind refused {method}: {why}"));
        }
    });
}

/// Tell `done` which programs hold up restarting and shutting down now (none if logind doesn't say).
pub fn shutdown_blockers(done: impl FnOnce(Vec<Blocker>) + 'static) {
    call_logind("ListInhibitors", None, move |result| {
        done(result.map_or_else(
            |why| {
                log::warn(&format!("logind does not say what holds up the PC: {why}"));
                Vec::new()
            },
            |reply| blockers_of(&reply),
        ));
    });
}

fn call_logind(
    method: &'static str,
    parameters: Option<&glib::Variant>,
    done: impl FnOnce(Result<glib::Variant, String>) + 'static,
) {
    call_logind_with_flags(method, parameters, gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION, done);
}

fn call_logind_with_flags(
    method: &'static str,
    parameters: Option<&glib::Variant>,
    flags: gio::DBusCallFlags,
    done: impl FnOnce(Result<glib::Variant, String>) + 'static,
) {
    let bus = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => return done(Err(err.message().to_owned())),
    };
    bus.call(
        Some(LOGIND),
        MANAGER_PATH,
        MANAGER,
        method,
        parameters,
        None,
        flags,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
        move |result| done(result.map_err(|err| crate::players::plain(&err))),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logind_calls_match_each_action() {
        assert_eq!(logind_call(Action::Lock).map(|(m, _)| m), Some("LockSession"));
        assert_eq!(logind_call(Action::Sleep).map(|(m, _)| m), Some("Suspend"));
        assert_eq!(logind_call(Action::Hibernate).map(|(m, _)| m), Some("Hibernate"));
        assert_eq!(logind_call(Action::Restart).map(|(m, _)| m), Some("Reboot"));
        assert_eq!(logind_call(Action::ShutDown).map(|(m, _)| m), Some("PowerOff"));
        assert!(logind_call(Action::LogOut).is_none());
    }

    #[test]
    fn locked_power_button_never_opens_menu_or_shuts_down() {
        for action in [
            PowerButtonAction::PowerMenu,
            PowerButtonAction::Sleep,
            PowerButtonAction::Hibernate,
            PowerButtonAction::ShutDown,
            PowerButtonAction::Lock,
            PowerButtonAction::Nothing,
        ] {
            assert_eq!(effective_power_button_action(action, false), action);
        }
        assert_eq!(effective_power_button_action(PowerButtonAction::PowerMenu, true), PowerButtonAction::Sleep);
        assert_eq!(effective_power_button_action(PowerButtonAction::ShutDown, true), PowerButtonAction::Sleep);
        assert_eq!(effective_power_button_action(PowerButtonAction::Lock, true), PowerButtonAction::Sleep);
        assert_eq!(effective_power_button_action(PowerButtonAction::Sleep, true), PowerButtonAction::Sleep);
        assert_eq!(effective_power_button_action(PowerButtonAction::Hibernate, true), PowerButtonAction::Hibernate);
        assert_eq!(effective_power_button_action(PowerButtonAction::Nothing, true), PowerButtonAction::Nothing);
    }

    #[test]
    fn going_on_anyway_tells_logind_to_skip_what_holds_up_the_pc() {
        for (action, method) in [(Action::Restart, "RebootWithFlags"), (Action::ShutDown, "PowerOffWithFlags")] {
            let (called, flags) = forced_call(action).unwrap();
            assert_eq!((called, flags.get::<(u64,)>()), (method, Some((16,))));
        }
        assert!(forced_call(Action::LogOut).is_none());
    }

    #[test]
    fn only_programs_that_block_a_shutdown_hold_up_the_pc() {
        let inhibitor = |what: &str, who: &str, mode: &str| {
            (what.to_owned(), who.to_owned(), format!("{who} is busy"), mode.to_owned(), 1000_u32, 42_u32)
        };
        let reply = (vec![
            inhibitor("shutdown:sleep", "Updates", "block"),
            inhibitor("shutdown", "UPower", "delay"),
            inhibitor("idle", "VLC", "block"),
            inhibitor("handle-power-key", "NeoDesk", "block"),
        ],);
        let who: Vec<String> = blockers_of(&reply.to_variant()).into_iter().map(|b| b.who).collect();
        assert_eq!(who, ["Updates"]);
        assert_eq!(blockers_of(&().to_variant()), [], "an answer that means nothing");
    }
}
