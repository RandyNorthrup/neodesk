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

use crate::{process, web_shortcut};

/// What every started program runs inside: its own transient scope under app.slice, collected when it ends.
pub const SYSTEMD_RUN: [&str; 7] =
    ["systemd-run", "--user", "--scope", "--slice=app.slice", "--collect", "--quiet", "--"];
/// How long the file manager may take to answer.
pub const DBUS_TIMEOUT_MS: i32 = 5000;
/// How long wl-copy may take.
pub const COPY_TIMEOUT: Duration = Duration::from_secs(3);
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const NOTICES: &str = "org.freedesktop.Notifications";
const NOTICES_PATH: &str = "/org/freedesktop/Notifications";
/// The server's own time.
const NOTICE_TIMEOUT_MS: i32 = -1;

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

fn spawn_reaped(command: &mut Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::Builder::new().name("neodesk-reaper".to_owned()).spawn(move || {
        let _ = child.wait(); // holds the process until it ends, then collects it
    })?;
    Ok(())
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
    spawn_reaped(&mut command)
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
    spawn_reaped(&mut command)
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

const SYSTEM_BIN_DIRS: &[&str] = &["/usr/bin", "/bin", "/usr/local/bin", "/usr/lib", "/opt"];

/// Parse the primary executable and argument tokens from a `.desktop` file using GLib's own
/// `KeyFile` and `shell_parse_argv` so `Exec =` whitespace and `\s` escapes match `gio launch`
/// byte-for-byte.
///
/// For user-owned `.desktop` files (`user_owned == true`), also rejects duplicate `Exec` keys,
/// `DBusActivatable=true` (which bypasses `Exec=`), and `env` / `KEY=VAL` wrappers (`H5`).
fn parse_desktop_entry(desktop_path: &Path, user_owned: bool) -> Option<Vec<String>> {
    let raw = std::fs::read_to_string(desktop_path).ok()?;
    if user_owned {
        let mut in_entry = false;
        let mut exec_count = 0_usize;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_entry = trimmed == "[Desktop Entry]";
                continue;
            }
            if in_entry && trimmed.split_once('=').is_some_and(|(k, _)| k.trim() == "Exec") {
                exec_count += 1;
            }
        }
        if exec_count != 1 {
            return None;
        }
    }

    let kf = glib::KeyFile::new();
    kf.load_from_data(&raw, glib::KeyFileFlags::NONE).ok()?;
    if user_owned
        && (kf.boolean("Desktop Entry", "DBusActivatable").unwrap_or(false)
            || kf.boolean("Desktop Entry", "Terminal").unwrap_or(false))
    {
        return None;
    }
    let exec_val = kf.string("Desktop Entry", "Exec").ok()?;
    let raw_tokens: Vec<String> =
        glib::shell_parse_argv(exec_val.as_str()).ok()?.into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
    let mut tokens = raw_tokens.into_iter().filter(|t| !t.is_empty()).peekable();
    let first = tokens.peek()?;
    if first == "env" || first.ends_with("/env") || first.contains('=') {
        if user_owned {
            return None;
        }
        if first == "env" || first.ends_with("/env") {
            tokens.next();
        }
        while tokens.peek().is_some_and(|t| t.contains('=') && !t.starts_with('/')) {
            tokens.next();
        }
    }
    let collected: Vec<String> = tokens.collect();
    if collected.is_empty() { None } else { Some(collected) }
}

fn is_in_trusted_dirs(path: &Path, trusted_dirs: &[&Path]) -> bool {
    trusted_dirs
        .iter()
        .any(|dir| path.starts_with(dir) || std::fs::canonicalize(dir).is_ok_and(|canon| path.starts_with(canon)))
}

fn resolve_executable_in_path(bin: &str, path_env: Option<&std::ffi::OsStr>) -> Option<(PathBuf, PathBuf)> {
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        let dir = p.parent()?.to_path_buf();
        return std::fs::symlink_metadata(&p).ok().map(|_| (dir, p));
    }
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(bin);
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return Some((dir, candidate));
        }
    }
    None
}

/// True when UID 0 is mapped in `/proc/self/uid_map` (always true on normal host sessions;
/// false inside `unshare --user --map-current-user` test sandboxes where host UID 0 appears
/// as kernel overflow UID `65534`).
fn uid_zero_is_mapped() -> bool {
    let Ok(raw) = std::fs::read_to_string("/proc/self/uid_map") else {
        return true;
    };
    raw.lines().any(|line| {
        let mut parts = line.split_whitespace();
        let Some(inside) = parts.next().and_then(|v| v.parse::<u32>().ok()) else { return false };
        let Some(_outside) = parts.next().and_then(|v| v.parse::<u32>().ok()) else { return false };
        let Some(len) = parts.next().and_then(|v| v.parse::<u32>().ok()) else { return false };
        inside == 0 && len > 0
    })
}

fn is_root_owned(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    let uid = meta.uid();
    // Linux symlinks always report mode `0777`; the containing directory and canonical target
    // are checked separately for world-writability.
    let world_writable = !meta.file_type().is_symlink() && (meta.mode() & 0o002) != 0;
    !world_writable && (uid == 0 || (uid == 65_534 && !uid_zero_is_mapped()))
}

/// Resolve `bin` to a real, existing, canonical system binary inside `trusted_dirs` (and root-owned
/// when `require_root` is true), returning `(entry_name, canonical_path)`.
///
/// Refuses relative paths with `/` (preventing `Path=` + `Exec=u/firefox` redirection), `..`
/// traversal, missing binaries, user-dir symlinks in `PATH`, and shell/wrapper names (`H5`).
fn resolve_trusted_system_binary(
    bin: &str,
    path_env: Option<&std::ffi::OsStr>,
    trusted_dirs: &[&Path],
    require_root: bool,
) -> Option<(String, PathBuf)> {
    if bin.is_empty() || bin.contains('=') {
        return None;
    }
    let p = Path::new(bin);
    if (bin.contains('/') && !p.is_absolute()) || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    if !bin.contains('/')
        && matches!(bin, "env" | "sh" | "bash" | "dash" | "zsh" | "fish" | "ksh" | "csh" | "tcsh" | "busybox")
    {
        return None;
    }
    let (containing_dir, candidate) = resolve_executable_in_path(bin, path_env)?;
    // Require the directory where `bin` was found (not just the symlink target) to be trusted,
    // blocking `~/.local/bin/firefox -> /usr/bin/bash` (`H5`).
    let dir_canon = std::fs::canonicalize(&containing_dir).ok()?;
    if !is_in_trusted_dirs(&dir_canon, trusted_dirs) {
        return None;
    }
    let dir_meta = std::fs::metadata(&dir_canon).ok()?;
    let cand_lmeta = std::fs::symlink_metadata(&candidate).ok()?;
    if require_root && (!is_root_owned(&dir_meta) || !is_root_owned(&cand_lmeta)) {
        return None;
    }
    let canon = std::fs::canonicalize(&candidate).ok()?;
    if !is_in_trusted_dirs(&canon, trusted_dirs) {
        return None;
    }
    let meta = std::fs::metadata(&canon).ok()?;
    if !meta.is_file() || (require_root && !is_root_owned(&meta)) {
        return None;
    }
    let entry_name = candidate.file_name()?.to_str()?.to_owned();
    Some((entry_name, canon))
}

/// Extract the delegated target `(desktop_id, app_id)` when a launcher invokes `neodesk-compat`
/// or `neodesk compat` (Windows/Android app launchers) (`H5`).
fn compat_delegated_target(canon_bin_name: &str, tokens: &[String]) -> Option<(String, String)> {
    let rest: &[String] = if canon_bin_name == "neodesk-compat" {
        tokens.get(1..)?
    } else if canon_bin_name == "neodesk" && tokens.get(1).is_some_and(|a| a == "compat") {
        tokens.get(2..)?
    } else {
        return None;
    };
    match rest {
        [flag, id, ..] if matches!(flag.as_str(), "--launch" | "launch" | "--launch-in") => {
            Some((format!("neodesk-win-{id}"), id.clone()))
        }
        [flag, pkg, ..] if flag == "--launch-android" => Some((format!("neodesk-android-{pkg}"), pkg.clone())),
        [flag, ..] if matches!(flag.as_str(), "--play-store" | "play-store") => {
            Some(("neodesk-android-com.android.vending".to_owned(), "com.android.vending".to_owned()))
        }
        _ => None,
    }
}

fn is_system_desktop_dir(path: &Path) -> bool {
    path.starts_with("/usr/share/applications")
        || path.starts_with("/usr/local/share/applications")
        || path.starts_with("/var/lib/flatpak/exports/share/applications")
}

fn is_system_owned_desktop_path(path: &Path) -> bool {
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
        || !is_system_desktop_dir(path)
    {
        return false;
    }
    if std::fs::symlink_metadata(path).is_ok() {
        let Ok(canon) = std::fs::canonicalize(path) else {
            return false;
        };
        let Ok(meta) = std::fs::metadata(&canon) else {
            return false;
        };
        return is_system_desktop_dir(&canon) && is_root_owned(&meta);
    }
    true
}

/// Verify `desktop_file` is permitted under `policy`, preventing Dock bypasses and user-owned
/// `.desktop` spoofing (Settings filename spoofing, `Exec =` duplicates, `\s` escapes, `..`
/// traversal, `env` wrappers, `PATH` symlinks, and `DBusActivatable=true`), while allowing
/// permitted Windows/Android launchers that delegate through `neodesk-compat` (`H5`).
fn check_launch_policy(policy: &crate::restrictions::AccountRestrictions, desktop_file: &str) -> io::Result<()> {
    let trusted_dirs: Vec<&Path> = SYSTEM_BIN_DIRS.iter().map(Path::new).collect();
    let path_env = std::env::var_os("PATH");
    check_launch_policy_with(policy, desktop_file, path_env.as_deref(), &trusted_dirs, true)
}

fn check_launch_policy_with(
    policy: &crate::restrictions::AccountRestrictions,
    desktop_file: &str,
    path_env: Option<&std::ffi::OsStr>,
    trusted_dirs: &[&Path],
    require_root: bool,
) -> io::Result<()> {
    if !policy.enabled {
        return Ok(());
    }
    let path = Path::new(desktop_file);
    let desktop_id = path.file_name().and_then(|n| n.to_str()).unwrap_or(desktop_file);
    let system_owned_file = is_system_owned_desktop_path(path);
    let user_owned_file = !system_owned_file;

    // Settings / Shell remain reachable ONLY via verified root-owned system `.desktop` files (`H5`).
    if system_owned_file {
        let norm_id = crate::restrictions::normalize_app_id(desktop_id);
        if matches!(
            norm_id.as_str(),
            "org.neodesk.settings" | "neodesk-settings" | "org.neodesk.shell" | "neodesk-shell"
        ) {
            return Ok(());
        }
    }

    let tokens = parse_desktop_entry(path, user_owned_file);
    let raw_bin = tokens.as_ref().and_then(|t| t.first()).map(String::as_str);
    let raw_exec_name = raw_bin.and_then(|b| Path::new(b).file_name().and_then(|n| n.to_str()));
    let allowed = match policy.app_mode {
        crate::restrictions::AppRestrictionMode::All => true,
        crate::restrictions::AppRestrictionMode::Allowlist => {
            if user_owned_file {
                // User-writable `.desktop` files MUST parse cleanly via GLib KeyFile (no duplicate
                // `Exec`, no `DBusActivatable=true`, no `env` wrappers) and resolve to an existing,
                // canonical, root-owned system binary whose OWN canonical name is permitted (`H5`).
                let trusted =
                    raw_bin.and_then(|b| resolve_trusted_system_binary(b, path_env, trusted_dirs, require_root));
                if let Some((entry_name, canon_path)) = trusted
                    && let Some(canon_name) = canon_path.file_name().and_then(|n| n.to_str())
                {
                    if let Some((compat_desktop_id, compat_app_id)) =
                        tokens.as_deref().and_then(|t| compat_delegated_target(canon_name, t))
                    {
                        policy.is_app_allowed(&compat_desktop_id, Some(&compat_app_id))
                    } else {
                        policy.is_app_allowed(&entry_name, Some(canon_name))
                    }
                } else {
                    false
                }
            } else {
                policy.is_app_allowed(desktop_id, raw_exec_name)
            }
        }
        crate::restrictions::AppRestrictionMode::Blocklist => {
            if user_owned_file && tokens.is_none() {
                false
            } else {
                let resolved_canon = raw_bin
                    .and_then(|b| resolve_executable_in_path(b, path_env))
                    .and_then(|(_, cand)| std::fs::canonicalize(cand).ok());
                let canon_name =
                    resolved_canon.as_deref().and_then(|p| p.file_name()).and_then(|n| n.to_str()).or(raw_exec_name);
                let id_ok = policy.is_app_allowed(desktop_id, None);
                let raw_ok = raw_exec_name.is_none_or(|ex| policy.is_app_allowed(ex, Some(ex)));
                let canon_ok = canon_name.is_none_or(|ex| policy.is_app_allowed(ex, Some(ex)));
                let compat_ok = canon_name
                    .and_then(|cn| tokens.as_deref().and_then(|t| compat_delegated_target(cn, t)))
                    .is_none_or(|(cid, aid)| policy.is_app_allowed(&cid, Some(&aid)));
                id_ok && raw_ok && canon_ok && compat_ok
            }
        }
    };
    if !allowed {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Application '{desktop_id}' is restricted by your administrator."),
        ));
    }
    Ok(())
}

/// Start the app described by `desktop_file` (on `files`, if given).
///
/// # Errors
/// Returns [`io::ErrorKind::PermissionDenied`] when blocked by account restrictions, or whatever `run` reports.
pub fn launch_app(desktop_file: &str, run: Spawner<'_>, files: &[String]) -> io::Result<()> {
    let policy = crate::restrictions::AccountRestrictions::load_current_user();
    launch_app_with_policy(&policy, desktop_file, run, files)
}

fn launch_app_with_policy(
    policy: &crate::restrictions::AccountRestrictions,
    desktop_file: &str,
    run: Spawner<'_>,
    files: &[String],
) -> io::Result<()> {
    check_launch_policy(policy, desktop_file)?;
    if policy.enabled {
        for f in files {
            let p = Path::new(f);
            if p.is_absolute() && !policy.is_path_allowed(p) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Access to '{f}' is restricted by your administrator."),
                ));
            }
        }
    }
    let mut argv = strings(&["gio", "launch", desktop_file]);
    argv.extend_from_slice(files);
    run(&argv)
}

/// Whether an app opens a path or an address: an error that says why not ([`default_app`]; tests say it themselves).
type Lookup<'a> = &'a dyn Fn(&str) -> io::Result<()>;

/// [`Lookup`] of the apps that are installed. `gio open` looks for the same app, but it only tells its own output when
/// there is none.
fn default_app(target: &str) -> io::Result<()> {
    let file = gio::File::for_commandline_arg(target);
    let Err(err) = file.query_default_handler(gio::Cancellable::NONE) else { return Ok(()) };
    if err.matches(gio::IOErrorEnum::NotFound) {
        return Err(io::Error::new(io::ErrorKind::NotFound, err.message().to_owned()));
    }
    // what neither has an app for its type nor for its scheme
    let what = if file.is_native() {
        file.basename().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        target.to_owned()
    };
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("No installed app can open “{what}”.")))
}

/// Open a path or URL with its default application; a shortcut to a web page opens the page.
///
/// # Errors
/// Returns [`io::ErrorKind::PermissionDenied`] when blocked by account restrictions, [`io::ErrorKind::Unsupported`]
/// when no installed app opens it, what [`web_shortcut::address`] says of a shortcut, or whatever `run` reports.
pub fn open_target(target: &str, run: Spawner<'_>) -> io::Result<()> {
    let policy = crate::restrictions::AccountRestrictions::load_current_user();
    open_target_with_policy(&policy, target, &default_app, run)
}

/// Open the page that the shortcut `file` leads to, whatever its name ends in.
///
/// # Errors
/// As [`open_target`].
pub fn open_shortcut(file: &str, run: Spawner<'_>) -> io::Result<()> {
    let policy = crate::restrictions::AccountRestrictions::load_current_user();
    open_shortcut_with_policy(&policy, Path::new(file), &default_app, run)
}

fn open_shortcut_with_policy(
    policy: &crate::restrictions::AccountRestrictions,
    file: &Path,
    lookup: Lookup<'_>,
    run: Spawner<'_>,
) -> io::Result<()> {
    if policy.enabled && !policy.is_path_allowed(file) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Access to '{}' is restricted by your administrator.", file.display()),
        ));
    }
    let address = web_shortcut::address(file)?;
    check_site(policy, &address)?;
    lookup(&address)?;
    run(&strings(&["gio", "open", &address]))
}

/// Refuse the address of a website that this account may not open. The web filter would stop the browser, too, but nobody
/// would be told why.
fn check_site(policy: &crate::restrictions::AccountRestrictions, address: &str) -> io::Result<()> {
    let is_web = address
        .split_once(':')
        .is_some_and(|(scheme, _)| ["http", "https"].iter().any(|web| scheme.eq_ignore_ascii_case(web)));
    if !policy.web_filter_active() || !is_web {
        return Ok(());
    }
    // browsers take a backslash for a slash
    let address = address.replace('\\', "/");
    let host = glib::Uri::parse(&address, glib::UriFlags::NONE).ok().and_then(|uri| uri.host()).unwrap_or_default();
    if !host.is_empty() && policy.is_domain_allowed(&host) {
        return Ok(());
    }
    let site = if host.is_empty() { &address } else { host.as_str() };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("Access to '{site}' is restricted by your administrator."),
    ))
}

fn open_target_with_policy(
    policy: &crate::restrictions::AccountRestrictions,
    target: &str,
    lookup: Lookup<'_>,
    run: Spawner<'_>,
) -> io::Result<()> {
    if policy.enabled {
        let local_path = target.strip_prefix("file://").unwrap_or(target);
        let p = Path::new(local_path);
        if p.is_absolute() && !policy.is_path_allowed(p) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Access to '{local_path}' is restricted by your administrator."),
            ));
        }
    }
    if let Some(path) = gio::File::for_commandline_arg(target).path().filter(|path| web_shortcut::is_shortcut(path)) {
        return open_shortcut_with_policy(policy, &path, lookup, run);
    }
    check_site(policy, target)?;
    lookup(target)?;
    run(&strings(&["gio", "open", target]))
}

/// Say in a notice why something could not be opened, where no window can. It waits for the answer of the notices'
/// server: the desktop process, which is that server, calls it on another thread.
pub fn tell_not_opened(err: &io::Error) {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return };
    let actions: Vec<String> = Vec::new();
    let notice = glib::Variant::tuple_from_iter([
        "NeoDesk".to_variant(),
        0_u32.to_variant(),
        "dialog-warning-symbolic".to_variant(),
        "This could not be opened".to_variant(),
        err.to_string().to_variant(),
        actions.to_variant(),
        glib::VariantDict::new(None).end(),
        NOTICE_TIMEOUT_MS.to_variant(),
    ]);
    let _ = bus.call_sync(
        Some(NOTICES),
        NOTICES_PATH,
        NOTICES,
        "Notify",
        Some(&notice),
        None,
        gio::DBusCallFlags::NONE,
        DBUS_TIMEOUT_MS,
        gio::Cancellable::NONE,
    );
}

/// Put `text` on the clipboard.
///
/// # Errors
/// wl-clipboard is not installed ([`io::ErrorKind::NotFound`]), or wl-copy could not run in time or failed.
pub fn copy_text(text: &str) -> io::Result<()> {
    copy_with(text, &[], std::env::var_os("PATH"), COPY_TIMEOUT)
}

/// Put a password or another secret on the clipboard, marked so that the clipboard history does not keep it.
///
/// # Errors
/// As [`copy_text`].
pub fn copy_secret(secret: &str) -> io::Result<()> {
    copy_with(secret, &["--sensitive"], std::env::var_os("PATH"), COPY_TIMEOUT)
}

/// `text` is given to wl-copy through its standard input: every user can read a program's arguments. Its kind is named
/// because wl-copy would otherwise guess it from the text.
fn copy_with(text: &str, options: &[&str], path_var: Option<OsString>, timeout: Duration) -> io::Result<()> {
    let wl_copy = find_program("wl-copy", path_var)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "wl-copy is not installed (pacman -S wl-clipboard)"))?;
    let argv: Vec<String> = [&*wl_copy.to_string_lossy(), "--type", "text/plain"]
        .iter()
        .chain(options)
        .map(|word| (*word).to_owned())
        .collect();
    match process::feed(&argv, text.as_bytes(), timeout) {
        Ok(0) => Ok(()),
        Ok(code) => Err(io::Error::other(format!("wl-copy ended with status {code}"))),
        Err(process::RunError::Spawn(err) | process::RunError::Wait(err)) => Err(err),
        Err(err @ process::RunError::TimedOut) => {
            Err(io::Error::new(io::ErrorKind::TimedOut, err.python_message(&argv, timeout)))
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
    if shown.is_ok() {
        return Ok(());
    }
    let policy = crate::restrictions::AccountRestrictions::load_current_user();
    // folders always have an app: File Explorer itself
    open_target_with_policy(&policy, &python_parent(path), &|_| Ok(()), run)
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
        let anyone = crate::restrictions::AccountRestrictions::default();
        open_target_with_policy(&anyone, "https://example.com", &|_| Ok(()), &mut record).unwrap();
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
        neodesk_test_program::write_program(&fake_sd, "#!/bin/sh\nexit 0\n").unwrap();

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

    #[test]
    fn launch_policy_blocks_spoofed_user_desktop_files() {
        use crate::restrictions::{AccountRestrictions, AppRestrictionMode};

        let tmp = tempfile::tempdir().expect("tempdir");
        let user_bin = tmp.path().join("user-bin");
        std::fs::create_dir_all(&user_bin).expect("mkdir user-bin");
        std::os::unix::fs::symlink("/usr/bin/sh", user_bin.join("true")).expect("symlink");

        let cases = [
            ("true.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/false\n"),
            ("true-home.desktop", "[Desktop Entry]\nName=True\nExec=/home/kid/bin/true\n"),
            ("true-trav.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/../../home/kid/bin/true\n"),
            ("true-env.desktop", "[Desktop Entry]\nName=True\nExec=env PATH=/home/kid/bin true\n"),
            ("true-dup.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/true\nExec=/usr/bin/false\n"),
            ("true-dup-space.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/true\nExec =/usr/bin/false\n"),
            ("true-escape.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/sh\\s/home/kid/bin/true\n"),
            ("true-missing.desktop", "[Desktop Entry]\nName=True\nExec=/usr/bin/nonexistent-true\n"),
            ("true-dbus.desktop", "[Desktop Entry]\nName=True\nDBusActivatable=true\nExec=/usr/bin/true\n"),
            ("true-term.desktop", "[Desktop Entry]\nName=True\nTerminal=true\nExec=/usr/bin/true\n"),
            ("true-relpath.desktop", "[Desktop Entry]\nName=True\nPath=/tmp\nExec=u/true\n"),
            ("org.neodesk.Settings.desktop", "[Desktop Entry]\nName=Settings\nExec=/usr/bin/false\n"),
        ];
        let allowlist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["true".to_owned(), "firefox".to_owned()],
            ..Default::default()
        }
        .sanitized();

        for (file, body) in cases {
            let p = tmp.path().join(file);
            std::fs::write(&p, body).expect("write spoof case");
            assert!(
                check_launch_policy(&allowlist, &p.to_string_lossy()).is_err(),
                "expected spoofed desktop file to be blocked: {file}"
            );
        }
        let spoof = tmp.path().join("true.desktop");
        assert!(
            check_launch_policy(&allowlist, &format!("/usr/share/applications/../../..{}", spoof.display())).is_err()
        );

        let spoof_bare = tmp.path().join("true-bare.desktop");
        std::fs::write(&spoof_bare, "[Desktop Entry]\nName=True\nExec=true /tmp/evil.sh\n").expect("write bare");
        let poisoned_path = OsString::from(format!("{}:/usr/bin:/bin", user_bin.display()));
        let sys_dirs: Vec<&Path> = SYSTEM_BIN_DIRS.iter().map(Path::new).collect();
        assert!(
            check_launch_policy_with(&allowlist, &spoof_bare.to_string_lossy(), Some(&poisoned_path), &sys_dirs, true)
                .is_err()
        );

        let real_ok = tmp.path().join("real-true.desktop");
        std::fs::write(&real_ok, "[Desktop Entry]\nName=True\nExec=/usr/bin/true\n").expect("write real ok");
        assert!(check_launch_policy(&allowlist, &real_ok.to_string_lossy()).is_ok());

        // Root-owned system symlink (e.g. `/usr/bin/sh -> bash`) MUST NOT fail on symlink mode `0777`
        // when its entry name is explicitly allowlisted.
        let symlink_allowlist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["sh".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let sys_link_ok = tmp.path().join("sys-link-sh.desktop");
        std::fs::write(&sys_link_ok, "[Desktop Entry]\nName=Shell\nExec=/usr/bin/sh\n").expect("write sys link");
        assert!(check_launch_policy(&symlink_allowlist, &sys_link_ok.to_string_lossy()).is_ok());
    }

    #[test]
    fn launch_policy_enforces_blocklist_and_compat_delegation() {
        use crate::restrictions::{AccountRestrictions, AppRestrictionMode};

        let tmp = tempfile::tempdir().expect("tempdir");
        let user_bin = tmp.path().join("user-bin");
        std::fs::create_dir_all(&user_bin).expect("mkdir user-bin");
        std::os::unix::fs::symlink("/usr/bin/sh", user_bin.join("true")).expect("symlink");
        let fake_sys_bin = tmp.path().join("fake-sys-bin");
        std::fs::create_dir_all(&fake_sys_bin).expect("mkdir fake-sys-bin");
        let fake_compat = fake_sys_bin.join("neodesk-compat");
        std::fs::write(&fake_compat, "#!/bin/sh\nexit 0\n").expect("write fake compat");

        let spoof_settings = tmp.path().join("org.neodesk.Settings.desktop");
        std::fs::write(&spoof_settings, "[Desktop Entry]\nName=Settings\nExec=/usr/bin/false\n").expect("settings");
        let spoof_dup_space = tmp.path().join("dup.desktop");
        std::fs::write(&spoof_dup_space, "[Desktop Entry]\nName=True\nExec=/usr/bin/true\nExec =/usr/bin/false\n")
            .expect("dup");
        let spoof_dbus = tmp.path().join("dbus.desktop");
        std::fs::write(&spoof_dbus, "[Desktop Entry]\nName=True\nDBusActivatable=true\nExec=/usr/bin/true\n")
            .expect("dbus");
        let spoof_bare = tmp.path().join("bare.desktop");
        std::fs::write(&spoof_bare, "[Desktop Entry]\nName=True\nExec=true /tmp/evil.sh\n").expect("bare");
        let win_ok = tmp.path().join("neodesk-win-calc.desktop");
        std::fs::write(&win_ok, format!("[Desktop Entry]\nName=Calc\nExec={} --launch calc\n", fake_compat.display()))
            .expect("win ok");
        let win_bad = tmp.path().join("neodesk-win-steam.desktop");
        std::fs::write(
            &win_bad,
            format!("[Desktop Entry]\nName=Steam\nExec={} --launch steam\n", fake_compat.display()),
        )
        .expect("win bad");

        let blocklist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Blocklist,
            blocked_apps: vec!["false".to_owned(), "sh".to_owned(), "bash".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let poisoned_path = OsString::from(format!("{}:/usr/bin:/bin", user_bin.display()));
        let sys_dirs: Vec<&Path> = SYSTEM_BIN_DIRS.iter().map(Path::new).collect();
        assert!(check_launch_policy(&blocklist, &spoof_settings.to_string_lossy()).is_err());
        assert!(check_launch_policy(&blocklist, &spoof_dup_space.to_string_lossy()).is_err());
        assert!(check_launch_policy(&blocklist, &spoof_dbus.to_string_lossy()).is_err());
        assert!(
            check_launch_policy_with(&blocklist, &spoof_bare.to_string_lossy(), Some(&poisoned_path), &sys_dirs, true)
                .is_err()
        );

        let allowlist = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::Allowlist,
            allowed_apps: vec!["firefox".to_owned(), "neodesk-win-calc".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let test_dirs = [fake_sys_bin.as_path()];
        assert!(check_launch_policy_with(&allowlist, &win_ok.to_string_lossy(), None, &test_dirs, false).is_ok());
        assert!(check_launch_policy_with(&allowlist, &win_bad.to_string_lossy(), None, &test_dirs, false).is_err());

        // System-owned Settings stays reachable; system-owned firefox passes; system-owned steam is blocked.
        assert!(check_launch_policy(&allowlist, "/usr/share/applications/org.neodesk.Settings.desktop").is_ok());
        assert!(check_launch_policy(&allowlist, "/usr/share/applications/firefox.desktop").is_ok());
        assert!(check_launch_policy(&allowlist, "/usr/share/applications/steam.desktop").is_err());
    }

    #[test]
    fn parse_desktop_entry_strips_env_for_system_files_and_resolves_trusted_binaries() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // System-owned desktop entries may unwrap `env` and `KEY=VAL` prefixes.
        let env_entry = tmp.path().join("env.desktop");
        std::fs::write(&env_entry, "[Desktop Entry]\nName=Env\nExec=env FOO=1 BAR=2 /usr/bin/true --flag\n")
            .expect("write env");
        assert_eq!(parse_desktop_entry(&env_entry, false), Some(strings(&["/usr/bin/true", "--flag"])));
        assert_eq!(parse_desktop_entry(&env_entry, true), None);

        let full_env_entry = tmp.path().join("full-env.desktop");
        std::fs::write(&full_env_entry, "[Desktop Entry]\nName=Env\nExec=/usr/bin/env FOO=1 /usr/bin/true\n")
            .expect("write full env");
        assert_eq!(parse_desktop_entry(&full_env_entry, false), Some(strings(&["/usr/bin/true"])));

        let kv_only_entry = tmp.path().join("kv-only.desktop");
        std::fs::write(&kv_only_entry, "[Desktop Entry]\nName=KV\nExec=env FOO=1\n").expect("write kv");
        assert_eq!(parse_desktop_entry(&kv_only_entry, false), None);

        // `resolve_executable_in_path` returns None when bare command is absent from PATH.
        assert_eq!(
            resolve_executable_in_path("definitely-missing-neodesk-bin", Some(std::ffi::OsStr::new("/nonexistent"))),
            None
        );

        // `uid_zero_is_mapped` reads `/proc/self/uid_map` cleanly without error.
        let _ = uid_zero_is_mapped();

        // `resolve_trusted_system_binary` edge rejections.
        let trusted = tmp.path().join("trusted");
        let untrusted = tmp.path().join("untrusted");
        let subdir = trusted.join("subdir");
        std::fs::create_dir_all(&subdir).expect("mkdir trusted/subdir");
        std::fs::create_dir_all(&untrusted).expect("mkdir untrusted");
        let real_bin = trusted.join("mytool");
        std::fs::write(&real_bin, "#!/bin/sh\nexit 0\n").expect("write mytool");
        let escaped_bin = untrusted.join("outside");
        std::fs::write(&escaped_bin, "#!/bin/sh\nexit 0\n").expect("write outside");
        let escape_link = trusted.join("escape");
        std::os::unix::fs::symlink(&escaped_bin, &escape_link).expect("symlink escape");

        let trusted_dirs = [trusted.as_path()];
        let path_env = Some(trusted.as_os_str());
        assert_eq!(resolve_trusted_system_binary("", path_env, &trusted_dirs, false), None);
        assert_eq!(resolve_trusted_system_binary("FOO=bar", path_env, &trusted_dirs, false), None);
        assert_eq!(resolve_trusted_system_binary("bash", path_env, &trusted_dirs, false), None);
        assert_eq!(resolve_trusted_system_binary("env", path_env, &trusted_dirs, false), None);
        // Non-root directory fails when `require_root == true`.
        assert_eq!(resolve_trusted_system_binary("mytool", path_env, &trusted_dirs, true), None);
        // Symlink inside trusted dir pointing outside trusted dir is rejected.
        assert_eq!(resolve_trusted_system_binary("escape", path_env, &trusted_dirs, false), None);
        // Directory inside trusted dir is rejected (not a regular file).
        assert_eq!(resolve_trusted_system_binary("subdir", path_env, &trusted_dirs, false), None);
        // Regular file inside trusted dir passes when `require_root == false`.
        let (entry_name, canon) =
            resolve_trusted_system_binary("mytool", path_env, &trusted_dirs, false).expect("trusted tool");
        assert_eq!(entry_name, "mytool");
        assert_eq!(canon, std::fs::canonicalize(&real_bin).expect("canon"));
    }

    #[test]
    fn a_website_that_the_account_may_not_open_is_refused() {
        use crate::restrictions::{AccountRestrictions, WebRestrictionMode};

        let any = |_: &str| Ok(());
        let filtered = AccountRestrictions {
            enabled: true,
            web_mode: WebRestrictionMode::Blocklist,
            blocked_domains: vec!["blocked.example".to_owned()],
            ..Default::default()
        }
        .sanitized();
        let folder = tempfile::tempdir().expect("tempdir");
        let shortcut = folder.path().join("page.url");
        let mut run = |_: &[String]| Ok(());
        for (address, allowed) in [
            ("https://example.com/blocked.example", true),
            ("mailto:a@blocked.example", true),
            ("https://blocked.example", false),
            ("HTTP://WWW.Blocked.Example:8080/a", false),
            ("https://example.com@blocked.example/", false),
            ("https://blocked.example\\@example.com/", false),
            ("https:///no-host", false),
        ] {
            std::fs::write(&shortcut, format!("[InternetShortcut]\r\nURL={address}\r\n")).expect("shortcut");
            let results = [
                open_target_with_policy(&filtered, address, &any, &mut run),
                open_shortcut_with_policy(&filtered, &shortcut, &any, &mut run),
            ];
            for result in results {
                assert_eq!(
                    result.map_err(|err| err.kind()).err(),
                    (!allowed).then_some(io::ErrorKind::PermissionDenied),
                    "{address}"
                );
            }
        }
    }

    #[test]
    fn compat_delegation_policy_paths_and_clipboard_helpers_are_enforced() {
        use crate::restrictions::{AccountRestrictions, AppRestrictionMode, FileRestrictions};

        // All `compat_delegated_target` invocation forms.
        assert_eq!(
            compat_delegated_target("neodesk", &strings(&["neodesk", "compat", "--launch", "calc"])),
            Some(("neodesk-win-calc".to_owned(), "calc".to_owned()))
        );
        assert_eq!(
            compat_delegated_target("neodesk-compat", &strings(&["neodesk-compat", "launch", "notepad"])),
            Some(("neodesk-win-notepad".to_owned(), "notepad".to_owned()))
        );
        assert_eq!(
            compat_delegated_target("neodesk-compat", &strings(&["neodesk-compat", "--launch-in", "app1"])),
            Some(("neodesk-win-app1".to_owned(), "app1".to_owned()))
        );
        assert_eq!(
            compat_delegated_target(
                "neodesk-compat",
                &strings(&["neodesk-compat", "--launch-android", "org.example.app"])
            ),
            Some(("neodesk-android-org.example.app".to_owned(), "org.example.app".to_owned()))
        );
        assert_eq!(
            compat_delegated_target("neodesk-compat", &strings(&["neodesk-compat", "--play-store"])),
            Some(("neodesk-android-com.android.vending".to_owned(), "com.android.vending".to_owned()))
        );
        assert_eq!(
            compat_delegated_target("neodesk", &strings(&["neodesk", "compat", "play-store"])),
            Some(("neodesk-android-com.android.vending".to_owned(), "com.android.vending".to_owned()))
        );
        assert_eq!(compat_delegated_target("neodesk-compat", &strings(&["neodesk-compat", "--unknown"])), None);
        assert_eq!(compat_delegated_target("neodesk", &strings(&["neodesk", "other", "--launch", "calc"])), None);

        // `launch_app_with_policy` and `open_target_with_policy` enforce path restrictions and `AppRestrictionMode::All`.
        let restricted = AccountRestrictions {
            enabled: true,
            app_mode: AppRestrictionMode::All,
            files: FileRestrictions {
                allow_external_drives: false,
                blocked_paths: vec!["/srv/private".to_owned()],
                ..Default::default()
            },
            ..Default::default()
        }
        .sanitized();

        let mut recorded: Vec<Vec<String>> = Vec::new();
        let mut record = |argv: &[String]| {
            recorded.push(argv.to_vec());
            Ok(())
        };
        let err =
            launch_app_with_policy(&restricted, "demo.desktop", &mut record, &["/srv/private/doc.txt".to_owned()])
                .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        launch_app_with_policy(&restricted, "demo.desktop", &mut record, &["/tmp/public.txt".to_owned()])
            .expect("allowed path launches");

        let any = |_: &str| Ok(());
        let err = open_target_with_policy(&restricted, "file:///srv/private/doc.txt", &any, &mut record).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let err = open_target_with_policy(&restricted, "/run/media/guest/usb/file.txt", &any, &mut record).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        let shortcut = Path::new("/srv/private/page.url");
        let err = open_shortcut_with_policy(&restricted, shortcut, &any, &mut record).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        open_target_with_policy(&restricted, "https://example.com", &any, &mut record).expect("allowed url opens");
        assert_eq!(recorded.len(), 2);

        // `default_terminal` fallback scan when `xdg-terminals.list` is absent.
        let empty_cfg = tempfile::tempdir().expect("tempdir");
        let _ = default_terminal(empty_cfg.path());

        // `resolve_session_display` read-only probe and `spawn_in` nonexistent working dir rejection.
        if let Some(disp) = resolve_session_display() {
            assert_ne!(disp, "");
        }
        let missing_dir = empty_cfg.path().join("no-such-workdir");
        assert!(spawn_in(&["/bin/true".to_owned()], &missing_dir).is_err());

        // `copy_with`: missing binary, success, failure, spawn error, and timeout.
        let err = copy_with("hello", &[], Some(OsString::from("/nonexistent-neodesk-bin")), COPY_TIMEOUT).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let bin_dir = tempfile::tempdir().expect("tempdir");
        let fake_wl = bin_dir.path().join("wl-copy");
        neodesk_test_program::write_program(&fake_wl, "#!/bin/sh\nexit 0\n").expect("write fake wl-copy");
        copy_with("hello", &[], Some(bin_dir.path().as_os_str().to_owned()), Duration::from_secs(2))
            .expect("fake wl-copy succeeds");

        neodesk_test_program::write_program(&fake_wl, "#!/bin/sh\nexit 1\n").expect("write failing wl-copy");
        let err =
            copy_with("hello", &[], Some(bin_dir.path().as_os_str().to_owned()), Duration::from_secs(2)).unwrap_err();
        assert_eq!(err.to_string(), "wl-copy ended with status 1");

        neodesk_test_program::write_program(&fake_wl, "#!/bin/sh\nsleep 5\n").expect("write slow wl-copy");
        let err = copy_with("hello", &[], Some(bin_dir.path().as_os_str().to_owned()), Duration::from_millis(50))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);

        neodesk_test_program::write_program(&fake_wl, "#!/nonexistent-neodesk-interp\n").expect("write broken wl-copy");
        let err =
            copy_with("hello", &[], Some(bin_dir.path().as_os_str().to_owned()), Duration::from_secs(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }
}
