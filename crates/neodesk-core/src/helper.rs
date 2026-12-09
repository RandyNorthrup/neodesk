//! Asking the privileged helper to do something (one polkit administrator prompt per request).
//!
//! The helper itself (`neodesk-helper`) decides what it accepts; this is the client side every NeoDesk process
//! uses, with the Python implementation's messages.

use std::time::Duration;

use crate::process::{self, RunError};
use crate::pyrepr;

/// The helper, installed by the package.
pub const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
/// polkit's launcher.
pub const PKEXEC: &str = "/usr/bin/pkexec";
/// The user may take a while at the password prompt; package removal can be slow.
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// The helper's own "refused: nothing was done".
pub const EXIT_REFUSED: i32 = 2;
/// The prefix the helper puts on its messages.
const HELPER_PREFIX: &str = "neodesk-helper: ";

/// Packages whose removal would break the system or NeoDesk itself.
pub const PROTECTED: [&str; 20] = [
    "base",
    "linux",
    "linux-lts",
    "linux-zen",
    "linux-t2",
    "linux-firmware",
    "glibc",
    "systemd",
    "pacman",
    "sudo",
    "polkit",
    "bash",
    "coreutils",
    "filesystem",
    "hyprland",
    "neodesk",
    "python",
    "gtk4",
    "networkmanager",
    "sddm",
];

/// Official Arch packages required for a complete, turn-key NeoDesk desktop environment (native Wayland
/// compositor + `XWayland`, Windows app & Game Mode subsystem, audio, networking, Bluetooth, keyring, power,
/// fingerprints, clipboard, thumbnail sandboxing, icons, and screen recording).
///
/// Installed automatically by `packaging/arch/PKGBUILD` (`depends`) and enforced during first-run setup
/// (`neodesk-setup` -> `neodesk-helper install-system-components`).
pub const MANDATORY_SYSTEM_PACKAGES: [&str; 19] = [
    "xorg-xwayland",
    "wine",
    "scx-scheds",
    "gamescope",
    "mangohud",
    "greetd",
    "cage",
    "wl-clipboard",
    "networkmanager",
    "bluez",
    "gnome-keyring",
    "pipewire-pulse",
    "power-profiles-daemon",
    "upower",
    "fprintd",
    "bubblewrap",
    "wf-recorder",
    "ffmpeg",
    "papirus-icon-theme",
];

/// pkexec's own failures, by exit status.
#[must_use]
pub fn pkexec_reason(code: i32) -> Option<&'static str> {
    match code {
        126 => Some("the administrator password was not given"),
        127 => Some("authorisation failed"),
        _ => None,
    }
}

/// The helper did not do it; the message says why (refused, cancelled, failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperError(pub String);

impl std::fmt::Display for HelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HelperError {}

/// Runs a command and gives its exit status and its error output (or its output when that is empty).
pub type StatusRunner<'a> = &'a dyn Fn(&[String]) -> Result<(i32, String), String>;

/// Run `argv` and return (exit status, error output or output); a command that cannot run is an error message.
///
/// # Errors
/// The command could not start or did not finish in time (Python's wording).
pub fn run_status(argv: &[String]) -> Result<(i32, String), String> {
    match process::run(argv, TIMEOUT) {
        Ok(out) => Ok((out.code, if out.stderr.is_empty() { out.stdout } else { out.stderr })),
        Err(err @ (RunError::Spawn(_) | RunError::TimedOut | RunError::Wait(_))) => {
            Err(err.python_message(argv, TIMEOUT))
        }
    }
}

/// Run one helper action through pkexec; `what` names it in the error ("the lid action was not changed").
///
/// # Errors
/// The helper refused, the password was not given, or it failed (the message says which).
pub fn ask(action: &[&str], what: &str, run: StatusRunner<'_>) -> Result<(), HelperError> {
    let mut argv = vec![PKEXEC.to_owned(), HELPER.to_owned()];
    argv.extend(action.iter().map(|a| (*a).to_owned()));
    let (code, output) = run(&argv).map_err(|reason| HelperError(format!("{what}: {reason}")))?;
    if code == 0 {
        return Ok(());
    }
    let stripped = pyrepr::strip(&output);
    let reason = pkexec_reason(code).map_or_else(
        || {
            let message = stripped.strip_prefix(HELPER_PREFIX).unwrap_or(stripped);
            if message.is_empty() { format!("exit {code}") } else { message.to_owned() }
        },
        str::to_owned,
    );
    Err(HelperError(format!("{what}: {reason}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_explained_as_the_python_client_explains_them() {
        let said = |code: i32, output: &'static str| move |_: &[String]| Ok((code, output.to_owned()));
        assert_eq!(ask(&["x"], "x was not done", &said(0, "")), Ok(()));
        assert_eq!(
            ask(&["x"], "calc was not removed", &said(126, "")).unwrap_err().0,
            "calc was not removed: the administrator password was not given"
        );
        assert_eq!(
            ask(&["x"], "w", &said(2, "neodesk-helper: sddm is protected\n")).unwrap_err().0,
            "w: sddm is protected"
        );
        assert_eq!(ask(&["x"], "w", &said(3, "  ")).unwrap_err().0, "w: exit 3");
        let asked = std::cell::RefCell::new(Vec::new());
        let record = |argv: &[String]| {
            asked.borrow_mut().extend_from_slice(argv);
            Ok((0, String::new()))
        };
        ask(&["remove-package", "calc"], "w", &record).unwrap();
        assert_eq!(*asked.borrow(), [PKEXEC, HELPER, "remove-package", "calc"]);
    }
}
