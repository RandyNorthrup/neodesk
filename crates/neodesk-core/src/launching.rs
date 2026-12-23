// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Opening things the way the desktop expects.
//!
//! Apps and files start in their own systemd scope with the defaults from mimeapps.list; files can be revealed in
//! the file manager; text can be copied.
//!
//! Every command is a fixed argument list; nothing typed by the user is ever passed to a shell.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use gio::prelude::*;

use crate::process;

/// What every started program runs inside: its own transient scope under app.slice, collected when it ends.
pub const SYSTEMD_RUN: [&str; 7] =
    ["systemd-run", "--user", "--scope", "--slice=app.slice", "--collect", "--quiet", "--"];
/// How long the file manager may take to answer.
pub const DBUS_TIMEOUT_MS: i32 = 5000;
/// How long wl-copy may take.
pub const COPY_TIMEOUT: Duration = Duration::from_secs(3);
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";

/// Something that starts a command (tests record the commands instead).
pub type Spawner<'a> = &'a mut dyn FnMut(&[String]) -> io::Result<()>;

/// `name` found in the folders of `path_var` (an executable regular file), as `GLib`'s spawn finds it.
fn find_program(name: &str, path_var: Option<OsString>) -> Option<PathBuf> {
    if name.contains('/') {
        return Some(PathBuf::from(name));
    }
    let path_var = path_var.unwrap_or_else(|| OsString::from("/bin:/usr/bin:."));
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// Resolve a live X11/`XWayland` `DISPLAY` string (e.g. `":0"`) when the caller's environment does not
/// carry one (for example, resident services started by `neodesk-comp` in parallel before `XWayland`
/// finished initializing). Queries `systemctl --user show-environment` first and falls back to the
/// first active `/tmp/.X11-unix/X<n>` socket.
fn resolve_session_display() -> Option<String> {
    if let Ok(out) = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && out.status.success()
        && let Some(disp) = parse_display_from_env_output(&String::from_utf8_lossy(&out.stdout))
    {
        return Some(disp);
    }
    first_x11_socket_display(Path::new("/tmp/.X11-unix"))
}

fn parse_display_from_env_output(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let val = line.strip_prefix("DISPLAY=")?.trim();
        (!val.is_empty()).then(|| val.to_owned())
    })
}

fn first_x11_socket_display(dir: &Path) -> Option<String> {
    let mut nums: Vec<u32> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok()?.strip_prefix('X')?.parse::<u32>().ok())
        .collect();
    nums.sort_unstable();
    nums.first().map(|n| format!(":{n}"))
}

/// Start `argv` in its own systemd scope under app.slice (as GNOME does), detached from NeoDesk.
///
/// In its own scope the program lives on when NeoDesk (or the bar) restarts: a service's own processes are stopped
/// with it. A thread collects the process the moment it ends, so none is ever left behind as a zombie. `env`
/// replaces the environment (None: NeoDesk's own, automatically injecting the live `XWayland` `DISPLAY` if missing);
/// `systemd-run` is looked up in its `PATH`, else in NeoDesk's.
///
/// # Errors
/// `systemd-run` cannot be found or started.
pub fn spawn<S: std::hash::BuildHasher>(argv: &[String], env: Option<&HashMap<String, String, S>>) -> io::Result<()> {
    let path_var = env.and_then(|e| e.get("PATH").map(OsString::from)).or_else(|| std::env::var_os("PATH"));
    let program = find_program(SYSTEMD_RUN[0], path_var).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("Failed to execute child process “{}” (No such file or directory)", SYSTEMD_RUN[0]),
        )
    })?;
    let mut command = Command::new(program);
    command.args(&SYSTEMD_RUN[1..]).args(argv).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(env) = env {
        command.env_clear().envs(env);
    } else if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
        && let Some(disp) = resolve_session_display()
    {
        command.env("DISPLAY", disp);
    }
    let mut child = command.spawn()?;
    std::thread::Builder::new().name("neodesk-reaper".to_owned()).spawn(move || {
        let _ = child.wait(); // holds the process until it ends, then collects it
    })?;
    Ok(())
}

/// [`spawn`] with NeoDesk's own environment, as a [`Spawner`] takes it.
///
/// # Errors
/// As [`spawn`].
pub fn spawn_here(argv: &[String]) -> io::Result<()> {
    spawn::<std::hash::RandomState>(argv, None)
}

/// [`spawn`] in `folder` (with NeoDesk's own environment): what starts in it, a terminal, works there.
///
/// # Errors
/// As [`spawn`].
pub fn spawn_in(argv: &[String], folder: &Path) -> io::Result<()> {
    let program = find_program(SYSTEMD_RUN[0], std::env::var_os("PATH"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} cannot be found", SYSTEMD_RUN[0])))?;
    let mut command = Command::new(program);
    command
        .args(&SYSTEMD_RUN[1..])
        .args(argv)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
        && let Some(disp) = resolve_session_display()
    {
        command.env("DISPLAY", disp);
    }
    let mut child = command.spawn()?;
    std::thread::Builder::new().name("neodesk-reaper".to_owned()).spawn(move || {
        let _ = child.wait(); // holds the process until it ends, then collects it
    })?;
    Ok(())
}

/// The desktop-entry category of terminals.
pub const TERMINAL_CATEGORY: &str = "TerminalEmulator";
/// xdg-terminal-exec's list of preferred terminals (Settings > Default apps writes it).
pub const TERMINALS_LIST: &str = "xdg-terminals.list";

/// The preferred terminal: the first entry of xdg-terminals.list in `config_home`, or "".
#[must_use]
pub fn preferred_terminal(config_home: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(config_home.join(TERMINALS_LIST)) else { return String::new() };
    crate::pyrepr::splitlines(&text)
        .into_iter()
        .find(|line| !crate::pyrepr::strip(line).is_empty() && !line.starts_with('#'))
        .map_or_default(|line| crate::pyrepr::strip(line).to_owned())
}

/// The desktop's terminal, as the dock's `@terminal` finds it: the preferred one if installed, else the first
/// terminal installed.
#[must_use]
pub fn default_terminal(config_home: &Path) -> Option<gio_unix::DesktopAppInfo> {
    let chosen = preferred_terminal(config_home);
    let shown = |info: &gio_unix::DesktopAppInfo| info.should_show();
    if let Some(info) = gio_unix::DesktopAppInfo::new(&chosen).filter(shown) {
        return Some(info);
    }
    let mut all: Vec<gio_unix::DesktopAppInfo> =
        gio::AppInfo::all().into_iter().filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok()).collect();
    all.sort_by_cached_key(|info| info.name().to_lowercase()); // the order the dock lists apps in
    all.into_iter().find(|info| {
        shown(info) && info.categories().is_some_and(|c| c.split(';').any(|category| category == TERMINAL_CATEGORY))
    })
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

/// Start the app described by `desktop_file` (on `files`, if given).
///
/// # Errors
/// Whatever `run` reports.
pub fn launch_app(desktop_file: &str, run: Spawner<'_>, files: &[String]) -> io::Result<()> {
    let mut argv = strings(&["gio", "launch", desktop_file]);
    argv.extend_from_slice(files);
    run(&argv)
}

/// Open a path or URL with its default application.
///
/// # Errors
/// Whatever `run` reports.
pub fn open_target(target: &str, run: Spawner<'_>) -> io::Result<()> {
    run(&strings(&["gio", "open", target]))
}

/// Put `text` on the clipboard.
///
/// # Errors
/// wl-clipboard is not installed ([`io::ErrorKind::NotFound`]), or wl-copy could not run in time.
pub fn copy_text(text: &str) -> io::Result<()> {
    let wl_copy = find_program("wl-copy", std::env::var_os("PATH"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wl-copy is not installed (pacman -S wl-clipboard)"))?;
    let argv = vec![wl_copy.to_string_lossy().into_owned(), "--".to_owned(), text.to_owned()];
    match process::run(&argv, COPY_TIMEOUT) {
        Ok(_) => Ok(()),
        Err(process::RunError::Spawn(err) | process::RunError::Wait(err)) => Err(err),
        Err(err @ process::RunError::TimedOut) => {
            Err(io::Error::new(io::ErrorKind::TimedOut, err.python_message(&argv, COPY_TIMEOUT)))
        }
    }
}

/// The folder of `path` as Python's `Path(path).parent` gives it (`report.pdf` → `.`, `/` → `/`).
fn python_parent(path: &str) -> String {
    match Path::new(path).parent() {
        None => path.to_owned(),
        Some(parent) if parent.as_os_str().is_empty() => ".".to_owned(),
        Some(parent) => parent.to_string_lossy().into_owned(),
    }
}

/// Show `path` selected in the file manager (`org.freedesktop.FileManager1`), else open its folder.
///
/// # Errors
/// Opening the folder failed (after the file manager could not be asked).
pub fn reveal(path: &str, run: Spawner<'_>) -> io::Result<()> {
    reveal_on(gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE), path, run)
}

/// [`reveal`] over `bus` (the session bus, or a private bus in tests).
///
/// # Errors
/// As [`reveal`].
pub fn reveal_on(bus: Result<gio::DBusConnection, glib::Error>, path: &str, run: Spawner<'_>) -> io::Result<()> {
    let uri = gio::File::for_path(path).uri().to_string();
    let shown = bus.and_then(|bus| {
        bus.call_sync(
            Some(FILE_MANAGER),
            FILE_MANAGER_PATH,
            FILE_MANAGER,
            "ShowItems",
            Some(&(vec![uri], "").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            DBUS_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
    });
    match shown {
        Ok(_) => Ok(()),
        Err(_) => open_target(&python_parent(path), run),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_are_pythons() {
        assert_eq!(python_parent("/home/u/Documents/report.pdf"), "/home/u/Documents");
        assert_eq!(python_parent("report.pdf"), ".");
        assert_eq!(python_parent("/"), "/");
    }

    #[test]
    fn programs_are_found_on_the_given_path_only() {
        assert!(find_program("sh", Some(OsString::from("/usr/bin:/bin"))).is_some());
        assert_eq!(find_program("sh", Some(OsString::from("/nonexistent"))), None);
        assert_eq!(find_program("/abs/x", None), Some(PathBuf::from("/abs/x")));
    }

    #[test]
    fn preferred_terminal_launch_open_and_reveal_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(preferred_terminal(dir.path()), "");

        std::fs::write(
            dir.path().join(TERMINALS_LIST),
            "\n# comment\n  org.neodesk.Terminal.desktop  \nfoot.desktop\n",
        )
        .unwrap();
        assert_eq!(preferred_terminal(dir.path()), "org.neodesk.Terminal.desktop");
        let _ = default_terminal(dir.path());

        let mut recorded: Vec<Vec<String>> = Vec::new();
        let mut record = |argv: &[String]| {
            recorded.push(argv.to_vec());
            Ok(())
        };
        launch_app("demo.desktop", &mut record, &["/tmp/a.txt".to_owned()]).unwrap();
        open_target("https://example.com", &mut record).unwrap();
        let err_bus = Err(glib::Error::new(gio::IOErrorEnum::Failed, "no bus"));
        reveal_on(err_bus, "/home/u/Documents/report.pdf", &mut record).unwrap();

        assert_eq!(recorded[0], vec!["gio", "launch", "demo.desktop", "/tmp/a.txt"]);
        assert_eq!(recorded[1], vec!["gio", "open", "https://example.com"]);
        assert_eq!(recorded[2], vec!["gio", "open", "/home/u/Documents"]);
    }

    #[test]
    fn spawn_uses_provided_env_path_and_reports_missing_systemd_run() {
        let mut empty_env = HashMap::new();
        empty_env.insert("PATH".to_owned(), "/nonexistent-neodesk-bin".to_owned());
        let err = spawn(&["/bin/true".to_owned()], Some(&empty_env)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        // Provide a fake `systemd-run` executable in a temp dir so spawn runs cleanly without touching host systemd.
        let bin_dir = tempfile::tempdir().expect("tempdir");
        let fake_sd = bin_dir.path().join("systemd-run");
        std::fs::write(&fake_sd, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&fake_sd, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut env = HashMap::new();
        env.insert("PATH".to_owned(), bin_dir.path().to_string_lossy().into_owned());
        spawn(&["echo".to_owned(), "ok".to_owned()], Some(&env)).expect("spawn with fake systemd-run");
    }

    #[test]
    fn resolves_xwayland_display_from_systemd_env_and_x11_sockets() {
        assert_eq!(parse_display_from_env_output("WAYLAND_DISPLAY=wayland-1\nDISPLAY=:0\n"), Some(":0".to_owned()));
        assert_eq!(parse_display_from_env_output("DISPLAY=\nWAYLAND_DISPLAY=wayland-1\n"), None);
        assert_eq!(parse_display_from_env_output("WAYLAND_DISPLAY=wayland-1\n"), None);

        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(first_x11_socket_display(dir.path()), None);
        std::fs::write(dir.path().join("X2"), b"").unwrap();
        std::fs::write(dir.path().join("X0"), b"").unwrap();
        std::fs::write(dir.path().join("ignored"), b"").unwrap();
        assert_eq!(first_x11_socket_display(dir.path()), Some(":0".to_owned()));
    }
}
