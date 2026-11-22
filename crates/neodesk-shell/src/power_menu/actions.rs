//! What the power menu's choices do, through the system's own interfaces instead of the script's commands
//! (`neodesk.power_menu.actions`).
//!
//! `loginctl lock-session`, `systemctl suspend`, `systemctl reboot` and `systemctl poweroff` are front ends for
//! logind's D-Bus methods, and `hyprctl dispatch 'hl.dsp.exit()'` asks Hyprland to quit. NeoDesk calls logind
//! directly (interactive, so polkit may ask for a password exactly as the commands did) and asks Hyprland to end the
//! session. A failure is logged with logind's or Hyprland's message; the script's commands printed theirs to a
//! terminal nobody saw.
//!
//! The desktop process runs as a user service, outside the graphical session's scope, so "the current session" is
//! logind's `auto` session: the caller's own, or else its user's display session.

use glib::prelude::*;
use neodesk_services::compositor::{Hyprland, hyprland_dir};

use super::model::Action;

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const CURRENT_SESSION: &str = "auto";
const CALL_TIMEOUT_MS: i32 = -1; // D-Bus's default: an interactive call may wait for a polkit password
const INTERACTIVE: bool = true;
/// Hyprland's Lua dispatcher for quitting (what `~/.local/bin/power-menu` ran).
pub const EXIT_DISPATCHER: &str = "hl.dsp.exit()";

fn warn(message: &str) {
    glib::g_warning!("neodesk-shell", "{message}");
}

/// logind's method and arguments for an action (None: log out, which is the compositor's).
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

/// Start `action`; logind's answer arrives later and only a failure is reported (in the journal).
pub fn run(action: Action) {
    let Some((method, parameters)) = logind_call(action) else {
        if let Err(why) = exit_session() {
            warn(&format!("the power menu could not end the session: {why}"));
        }
        return;
    };
    let bus = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            warn(&format!("the power menu could not reach logind for {method}: {}", err.message()));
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
                warn(&format!("logind refused {method}: {}", neodesk_services::players::plain(&err)));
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
