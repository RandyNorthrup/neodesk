// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Running the desktop's command-line tools (wpctl, pactl, systemctl, hyprctl…) for Settings backends
//! (`neodesk.settings.backends.tools`), and the plain text of a failed GDBus call (`neodesk.dbus_error`).

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use wait_timeout::ChildExt;

use super::controls::{Res, SettingError};

/// How long a tool may take.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(5);

/// Runs a tool by name with separate arguments and returns its output (tests pass a recorder).
pub type Runner = Rc<dyn Fn(&[&str]) -> Res<String>>;

/// The real [`run_tool`] as a [`Runner`].
#[must_use]
pub fn runner() -> Runner {
    Rc::new(run_tool)
}

/// Where a program is on `PATH` (`shutil.which`).
#[must_use]
pub fn which(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return is_executable(&path).then_some(path);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| is_executable(candidate))
}

fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Python's `str.strip()`.
fn strip(text: &str) -> &str {
    neodesk_core::pyrepr::strip(text)
}

/// Run a tool by name with separate arguments and return its output; any failure becomes a [`SettingError`].
///
/// # Errors
/// The tool is not installed, did not answer within [`TOOL_TIMEOUT`], or failed (its error output is the message).
pub fn run_tool(args: &[&str]) -> Res<String> {
    let Some((name, rest)) = args.split_first() else { return Err(SettingError::new("no tool to run")) };
    let Some(tool) = which(name) else { return Err(SettingError(format!("{name} is not installed"))) };
    let mut child = Command::new(&tool)
        .args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| SettingError(format!("{name} failed: {err}")))?;
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let read_out = std::thread::spawn(move || read_all(stdout));
    let read_err = std::thread::spawn(move || read_all(stderr));
    let Ok(Some(status)) = child.wait_timeout(TOOL_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(SettingError(format!("{name} did not answer")));
    };
    let out = read_out.join().unwrap_or_default();
    let err = read_err.join().unwrap_or_default();
    if !status.success() {
        let reason = if strip(&err).is_empty() { strip(&out) } else { strip(&err) };
        return Err(SettingError(format!("{name} failed: {reason}")));
    }
    Ok(out)
}

fn read_all(pipe: Option<impl std::io::Read>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Run `argv` and call `on_line` with each line it prints (on this thread's main loop); None when the program is
/// missing.
///
/// The program is started under `setpriv --pdeathsig TERM`, so it ends when this process ends, however that
/// happens: a `pactl subscribe` left behind by every restart of the warm host had piled up to 28.
pub fn follow_lines(argv: &[&str], on_line: impl Fn(&str) + 'static) -> Option<gio::Subprocess> {
    let (name, rest) = argv.split_first()?;
    let (tool, setpriv) = (which(name)?, which("setpriv")?);
    let mut full: Vec<&OsStr> = vec![setpriv.as_os_str(), OsStr::new("--pdeathsig"), OsStr::new("TERM")];
    full.push(OsStr::new("--"));
    full.push(tool.as_os_str());
    full.extend(rest.iter().map(OsStr::new));
    let process = gio::Subprocess::newv(&full, gio::SubprocessFlags::STDOUT_PIPE).ok()?;
    let Some(pipe) = process.stdout_pipe() else { return Some(process) };
    let lines = gio::DataInputStream::new(&pipe);
    read_next(&lines, Rc::new(on_line));
    Some(process)
}

fn read_next(lines: &gio::DataInputStream, on_line: Rc<dyn Fn(&str)>) {
    let stream = lines.clone();
    lines.read_line_utf8_async(glib::Priority::DEFAULT, gio::Cancellable::NONE, move |result| {
        let Ok(Some(line)) = result else { return }; // the program ended, or its output is not text
        on_line(&line);
        read_next(&stream, on_line);
    });
}

/// GDBus's prefix of a remote error's message.
pub const REMOTE_PREFIX: &str = "GDBus.Error:";

/// `error`'s message without GDBus's `GDBus.Error:<name>: ` prefix (other errors unchanged), as the Python
/// `neodesk.dbus_error.plain` read it.
#[must_use]
pub fn plain(error: &glib::Error) -> String {
    let message = error.message();
    match gio::DBusError::remote_error(error) {
        Some(name) => message.strip_prefix(&format!("{REMOTE_PREFIX}{name}: ")).unwrap_or(message).to_owned(),
        None => message.to_owned(),
    }
}

/// The message of a failed GDBus call as PyGObject handed it to Python (`err.message`: the prefix kept).
#[must_use]
pub fn message(error: &glib::Error) -> String {
    error.message().to_owned()
}

/// The remote error's D-Bus name (`Gio.dbus_error_get_remote_error`), "" for a local failure.
#[must_use]
pub fn remote_name(error: &glib::Error) -> String {
    gio::DBusError::remote_error(error).map_or_default(|n| n.to_string())
}

/// Runs the polkit helper (`neodesk_core::helper::run_status`; tests pass a recorder).
pub type Helper = Rc<dyn Fn(&[String]) -> Result<(i32, String), String>>;

/// The real helper.
#[must_use]
pub fn helper() -> Helper {
    Rc::new(neodesk_core::helper::run_status)
}

/// Ask the helper for `action` (the Python `client.ask`); its refusal is the setting's message.
///
/// # Errors
/// The helper refused, the password was not given, or it failed.
pub fn ask_helper(helper: &Helper, action: &[&str], what: &str) -> Res<()> {
    neodesk_core::helper::ask(action, what, &|argv| helper(argv)).map_err(|err| SettingError(err.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_tool_is_named() {
        assert_eq!(
            run_tool(&["neodesk-no-such-tool"]),
            Err(SettingError::new("neodesk-no-such-tool is not installed"))
        );
    }

    #[test]
    fn a_failing_tool_says_why() {
        let failed = run_tool(&["sh", "-c", "echo out; echo ' bad thing ' >&2; exit 3"]);
        assert_eq!(failed, Err(SettingError::new("sh failed: bad thing")));
        let quiet = run_tool(&["sh", "-c", "echo ' only out '; exit 1"]);
        assert_eq!(quiet, Err(SettingError::new("sh failed: only out")));
    }

    #[test]
    fn output_comes_back_whole() {
        assert_eq!(run_tool(&["printf", "a\\nb\\n"]), Ok("a\nb\n".to_owned()));
    }
}
