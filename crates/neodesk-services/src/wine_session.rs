// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! End running Windows sessions cleanly when NeoDesk logs out, restarts, or shuts down (`#434`).
//!
//! Discovers every running `wineserver` owned by the current user, ends all prefixes in parallel via
//! `wineboot --end-session --shutdown` so background and tray-icon Windows programs receive
//! `WM_QUERYENDSESSION` and `WM_ENDSESSION`, streams any blocking apps and `ShutdownBlockReasonCreate`
//! reasons into the `#415` session-end panel, and flushes registry hives (`wineserver -k` + `wineserver -w`)
//! once user apps have exited cleanly. Cancelling or choosing *Anyway* aborts helper processes immediately
//! without hanging even if a `wineserver` is wedged.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use neodesk_core::session::Ending;
use serde::Deserialize;
use wait_timeout::ChildExt;

use crate::power_actions::Blocker;

/// Line prefix written by NeoDesk-patched `wineboot --end-session --shutdown` when `NEODESK_END_SESSION_REPORT=1`.
pub const REPORT_PREFIX: &str = "NEODESK_WINE_END:";

/// Wine system helper binaries that do not represent user-facing background apps when deriving fallback names.
const WINE_SYSTEM_EXES: &[&str] = &[
    "conhost.exe",
    "explorer.exe",
    "plugplay.exe",
    "rpcss.exe",
    "services.exe",
    "start.exe",
    "svchost.exe",
    "tabtip.exe",
    "wineboot.exe",
    "winedevice.exe",
    "winemenubuilder.exe",
];

const FORWARDED_ENV_KEYS: &[&str] = &[
    "WINEPREFIX",
    "WINEARCH",
    "WINELOADER",
    "WINESERVER",
    "WINEDLLPATH",
    "LD_LIBRARY_PATH",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

const FALLBACK_BUSY_AFTER: Duration = Duration::from_millis(800);
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Maximum time given to `wineboot` to deliver `WM_ENDSESSION(FALSE)` on user Cancel before force-killing it.
const CANCEL_GRACE: Duration = Duration::from_millis(800);
/// Maximum time given to `wineboot` to complete Pass 2 (`WM_ENDSESSION(TRUE)`) and Pass 3 (console control events)
/// after the user overrides blockers via *Anyway* before force-killing it.
const FORCE_FINISH_GRACE: Duration = Duration::from_secs(12);
/// Maximum time given to `wineserver -k` / `-w` after *Anyway* before continuing session exit.
const FLUSH_FORCE_GRACE: Duration = Duration::from_secs(3);

/// A running Wine prefix discovered from `/proc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinePrefix {
    /// Canonicalized `WINEPREFIX` directory.
    pub prefix_dir: PathBuf,
    /// `wineboot` binary matching the running `wineserver` installation.
    pub wineboot_bin: PathBuf,
    /// `wineserver` binary matching the running `wineserver` installation.
    pub wineserver_bin: PathBuf,
    /// Selected environment variables inherited from the live `wineserver`.
    pub env: Vec<(String, String)>,
    /// Whether at least one non-`wineserver` process currently shares this prefix.
    pub has_clients: bool,
    /// Friendly names of non-system `.exe` processes seen in this prefix (used as fallback if unpatched Wine runs).
    pub app_names: Vec<String>,
}

/// Structured live status record emitted by NeoDesk-patched `wineboot --end-session --shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WineReportLine {
    /// `"waiting"`, `"blocked"`, or `"clear"`.
    pub state: String,
    /// Windows process ID.
    pub pid: u32,
    /// Human-readable application name (window title, product description, or executable stem).
    #[serde(default)]
    pub name: String,
    /// Optional `ShutdownBlockReasonCreate` string provided by the application.
    #[serde(default)]
    pub reason: String,
}

/// Parse one stdout line from `wineboot --end-session --shutdown` if it carries a [`REPORT_PREFIX`] payload.
#[must_use]
pub fn parse_report_line(line: &str) -> Option<WineReportLine> {
    let json = line.trim().strip_prefix(REPORT_PREFIX)?;
    serde_json::from_str(json).ok()
}

fn read_environ_map(path: &Path) -> HashMap<String, String> {
    let Ok(raw) = fs::read(path) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for entry in raw.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let Ok(kv) = std::str::from_utf8(entry) else {
            continue;
        };
        if let Some((k, v)) = kv.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

fn resolve_prefix_dir(env: &HashMap<String, String>, home_dir: Option<&Path>) -> Option<PathBuf> {
    let raw = env
        .get("WINEPREFIX")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env.get("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".wine")))
        .or_else(|| home_dir.map(|h| h.join(".wine")))?;
    Some(fs::canonicalize(&raw).unwrap_or(raw))
}

fn strip_deleted_suffix(path: PathBuf) -> PathBuf {
    let trimmed = path.to_string_lossy().strip_suffix(" (deleted)").map(PathBuf::from);
    trimmed.unwrap_or(path)
}

fn friendly_exe_name(raw_arg: &str) -> Option<String> {
    let file = raw_arg.rsplit(['/', '\\']).next().unwrap_or(raw_arg).trim();
    if file.is_empty() {
        return None;
    }
    let lower = file.to_ascii_lowercase();
    if !Path::new(file).extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        || WINE_SYSTEM_EXES.contains(&lower.as_str())
    {
        return None;
    }
    let stem = file[..file.len() - 4].trim();
    if stem.is_empty() { None } else { Some(stem.to_owned()) }
}

fn exe_name_from_cmdline(cmdline_path: &Path) -> Option<String> {
    let raw = fs::read(cmdline_path).ok()?;
    for arg in raw.split(|&b| b == 0) {
        if arg.is_empty() {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(arg)
            && let Some(name) = friendly_exe_name(text)
        {
            return Some(name);
        }
    }
    None
}

/// Session identity used to avoid interfering with Windows processes belonging to another session (for example,
/// an isolated headless test session must never signal prefixes running on the live desktop).
#[derive(Debug, Clone, Default)]
pub struct SessionScope {
    /// Current session `XDG_RUNTIME_DIR`, if set.
    pub xdg_runtime_dir: Option<PathBuf>,
    /// Current session `WAYLAND_DISPLAY`, if set.
    pub wayland_display: Option<String>,
    /// Whether `wineserver` processes without `XDG_RUNTIME_DIR` in their environment belong to this session.
    pub allow_unset_runtime_dir: bool,
}

impl SessionScope {
    /// Build the scope of the current process's desktop session.
    #[must_use]
    pub fn current(uid: Option<u32>) -> Self {
        let xdg_runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(|v| {
            let p = PathBuf::from(v);
            fs::canonicalize(&p).unwrap_or(p)
        });
        let wayland_display = std::env::var("WAYLAND_DISPLAY").ok().filter(|v| !v.is_empty());
        let allow_unset_runtime_dir = match (&xdg_runtime_dir, uid) {
            (None, _) => true,
            (Some(dir), Some(u)) => {
                let default_dir = PathBuf::from(format!("/run/user/{u}"));
                let canon_default = fs::canonicalize(&default_dir).unwrap_or(default_dir);
                *dir == canon_default
            }
            (Some(_), None) => false,
        };
        Self { xdg_runtime_dir, wayland_display, allow_unset_runtime_dir }
    }

    fn matches(&self, env_map: &HashMap<String, String>) -> bool {
        if let Some(our_rt) = &self.xdg_runtime_dir {
            match env_map.get("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
                Some(their_raw) => {
                    let p = PathBuf::from(their_raw);
                    let their_rt = fs::canonicalize(&p).unwrap_or(p);
                    if &their_rt != our_rt {
                        return false;
                    }
                }
                None => {
                    if !self.allow_unset_runtime_dir {
                        return false;
                    }
                }
            }
        }
        if let Some(our_wl) = &self.wayland_display
            && let Some(their_wl) = env_map.get("WAYLAND_DISPLAY").filter(|v| !v.is_empty())
            && their_wl != our_wl
        {
            return false;
        }
        true
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    ma.dev() == mb.dev() && ma.ino() == mb.ino()
}

/// Resolve host `(wineserver_bin, wineboot_bin)` for a running `wineserver` PID only when `/proc/<pid>/exe`
/// refers to the exact same file inside and outside (never falling back to `PATH` so another Wine installation
/// can never touch or upgrade a sandboxed prefix).
fn resolve_host_wine_bins(proc_root: &Path, pid_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let self_mnt = proc_root.join("self/ns/mnt");
    let pid_mnt = pid_dir.join("ns/mnt");
    if self_mnt.exists() && pid_mnt.exists() && !same_file(&self_mnt, &pid_mnt) {
        return None;
    }

    let exe_link = pid_dir.join("exe");
    let raw_exe = fs::read_link(&exe_link).ok()?;
    let is_deleted = raw_exe.to_string_lossy().ends_with(" (deleted)");
    let wineserver_bin = strip_deleted_suffix(raw_exe);

    if is_deleted {
        // After an in-place package upgrade before Restart, `/proc/<pid>/exe` ends in ` (deleted)` while
        // the mount namespace still matches our own host session.
        if !self_mnt.exists() || !pid_mnt.exists() || !wineserver_bin.is_file() {
            return None;
        }
    } else if !same_file(&exe_link, &wineserver_bin) {
        return None;
    }

    let wineboot_bin = wineserver_bin.parent().map(|dir| dir.join("wineboot")).filter(|p| p.is_file())?;
    Some((wineserver_bin, wineboot_bin))
}

/// Verify that `wineserver`'s `/tmp/.wine-<uid>/server-<dev>-<ino>` socket directory is the exact same folder
/// seen from inside the process (`/proc/<pid>/root` and `/proc/<pid>/cwd`) and from outside on the host.
fn shares_host_server_dir(pid_dir: &Path, prefix_dir: &Path, tmp_root: &Path, server_uid: u32) -> bool {
    let Ok(prefix_meta) = fs::metadata(prefix_dir) else {
        return false;
    };
    let server_rel = format!(".wine-{server_uid}/server-{:x}-{:x}", prefix_meta.dev(), prefix_meta.ino());
    let host_server_dir = tmp_root.join(&server_rel);
    if fs::metadata(&host_server_dir).is_err() || fs::symlink_metadata(host_server_dir.join("socket")).is_err() {
        return false;
    }

    let pid_root = pid_dir.join("root");
    let tmp_rel = tmp_root.strip_prefix("/").unwrap_or(tmp_root);
    let inside_server_dir = pid_root.join(tmp_rel).join(&server_rel);
    if !same_file(&inside_server_dir, &host_server_dir) {
        return false;
    }

    let pid_cwd = pid_dir.join("cwd");
    !pid_cwd.exists() || same_file(&pid_cwd, &host_server_dir)
}

/// Discover every running host-accessible `wineserver` owned by `filter_uid` (if `Some`) in `scope` under `proc_root`.
#[must_use]
pub fn discover_running_prefixes_in(
    proc_root: &Path,
    tmp_root: &Path,
    filter_uid: Option<u32>,
    home_dir: Option<&Path>,
    scope: &SessionScope,
) -> Vec<WinePrefix> {
    let Ok(entries) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut servers: BTreeMap<PathBuf, WinePrefix> = BTreeMap::new();
    let mut client_prefixes: HashSet<PathBuf> = HashSet::new();
    let mut prefix_apps: HashMap<PathBuf, Vec<String>> = HashMap::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let pid_dir = entry.path();
        let Ok(pid_meta) = fs::metadata(&pid_dir) else {
            continue;
        };
        let pid_uid = pid_meta.uid();
        if let Some(uid) = filter_uid
            && pid_uid != uid
        {
            continue;
        }
        let comm = fs::read_to_string(pid_dir.join("comm")).unwrap_or_default();
        let comm = comm.trim();
        let env_map = read_environ_map(&pid_dir.join("environ"));
        let Some(prefix_dir) = resolve_prefix_dir(&env_map, home_dir) else {
            continue;
        };

        if comm == "wineserver" {
            if !scope.matches(&env_map) || servers.contains_key(&prefix_dir) {
                continue;
            }
            let Some((wineserver_bin, wineboot_bin)) = resolve_host_wine_bins(proc_root, &pid_dir) else {
                continue;
            };
            if !shares_host_server_dir(&pid_dir, &prefix_dir, tmp_root, pid_uid) {
                continue;
            }
            let mut env: Vec<(String, String)> =
                FORWARDED_ENV_KEYS.iter().filter_map(|&k| env_map.get(k).map(|v| (k.to_owned(), v.clone()))).collect();
            if !env.iter().any(|(k, _)| k == "WINEPREFIX") {
                env.push(("WINEPREFIX".to_owned(), prefix_dir.to_string_lossy().into_owned()));
            }
            servers.insert(
                prefix_dir.clone(),
                WinePrefix { prefix_dir, wineboot_bin, wineserver_bin, env, has_clients: false, app_names: Vec::new() },
            );
        } else if env_map.contains_key("WINEPREFIX") || exe_name_from_cmdline(&pid_dir.join("cmdline")).is_some() {
            client_prefixes.insert(prefix_dir.clone());
            if let Some(app_name) = exe_name_from_cmdline(&pid_dir.join("cmdline")) {
                let names = prefix_apps.entry(prefix_dir).or_default();
                if !names.contains(&app_name) {
                    names.push(app_name);
                }
            }
        }
    }

    servers
        .into_values()
        .map(|mut pfx| {
            pfx.has_clients = client_prefixes.contains(&pfx.prefix_dir);
            if let Some(mut names) = prefix_apps.remove(&pfx.prefix_dir) {
                names.sort();
                pfx.app_names = names;
            }
            pfx
        })
        .collect()
}

/// Discover every running Wine prefix owned by the current user in the active session from `/proc`.
#[must_use]
pub fn discover_running_prefixes() -> Vec<WinePrefix> {
    let uid = fs::metadata("/proc/self").ok().map(|m| m.uid());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let scope = SessionScope::current(uid);
    discover_running_prefixes_in(Path::new("/proc"), Path::new("/tmp"), uid, home.as_deref(), &scope)
}

const fn ending_arg(ending: Ending) -> &'static str {
    match ending {
        Ending::LogOut => "log-out",
        Ending::Restart => "restart",
        Ending::ShutDown => "shut-down",
    }
}

const fn default_refusal_detail(ending: Ending) -> &'static str {
    match ending {
        Ending::LogOut => "Preventing sign-out",
        Ending::Restart => "Preventing restart",
        Ending::ShutDown => "Preventing shut down",
    }
}

#[derive(Default)]
struct PrefixProgress {
    done: bool,
    started_at: Option<Instant>,
    reported: BTreeMap<u32, Blocker>,
    fallback_names: Vec<String>,
    structured_protocol: bool,
    flushing: bool,
}

struct SharedState {
    cancelled: AtomicBool,
    force_abort: AtomicBool,
    force_continue: AtomicBool,
    prefixes: Mutex<Vec<PrefixProgress>>,
}

fn wait_child_cancellable(child: &mut Child, shared: &SharedState, force_limit: Option<Duration>) -> Option<bool> {
    let started = Instant::now();
    loop {
        if shared.cancelled.load(Ordering::SeqCst) || shared.force_abort.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        if let Some(limit) = force_limit
            && shared.force_continue.load(Ordering::SeqCst)
            && started.elapsed() >= limit
        {
            let _ = child.kill();
            let _ = child.wait();
            return Some(false);
        }
        match child.wait_timeout(CHILD_POLL_INTERVAL) {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) => {}
            Err(_) => return Some(false),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinebootOutcome {
    /// Helper exited `0` cleanly (or timed out after the user chose *Anyway*).
    Clean,
    /// An application refused session end (`wineboot --end-session` exited `1`).
    Refused,
    /// Helper could not execute or died abnormally (`126`, `127`, signal, or other error) without asking apps.
    Unavailable,
    /// Session end was cancelled or aborted.
    Cancelled,
}

fn wait_wineboot_cancellable(
    index: usize,
    child: &mut Child,
    mut stdin: Option<std::process::ChildStdin>,
    shared: &SharedState,
) -> WinebootOutcome {
    let mut cancel_started: Option<Instant> = None;
    let mut force_started: Option<Instant> = None;
    loop {
        if shared.force_abort.load(Ordering::SeqCst) {
            drop(stdin.take());
            let _ = child.kill();
            let _ = child.wait();
            return WinebootOutcome::Cancelled;
        }
        if shared.cancelled.load(Ordering::SeqCst) {
            if let Some(mut pipe) = stdin.take() {
                let _ = pipe.write_all(b"cancel\n");
                let _ = pipe.flush();
                drop(pipe);
                cancel_started = Some(Instant::now());
            } else if cancel_started.is_none_or(|t| t.elapsed() >= CANCEL_GRACE) {
                let _ = child.kill();
                let _ = child.wait();
                return WinebootOutcome::Cancelled;
            }
        } else if shared.force_continue.load(Ordering::SeqCst) {
            if force_started.is_none() {
                if let Some(pipe) = stdin.as_mut() {
                    let _ = pipe.write_all(b"force\n");
                    let _ = pipe.flush();
                }
                if let Ok(mut guard) = shared.prefixes.lock()
                    && let Some(slot) = guard.get_mut(index)
                {
                    slot.reported.clear();
                    slot.flushing = true;
                }
                force_started = Some(Instant::now());
            } else if force_started.is_some_and(|t| t.elapsed() >= FORCE_FINISH_GRACE) {
                drop(stdin.take());
                let _ = child.kill();
                let _ = child.wait();
                return WinebootOutcome::Clean;
            }
        }
        match child.wait_timeout(CHILD_POLL_INTERVAL) {
            Ok(Some(status)) => {
                if shared.cancelled.load(Ordering::SeqCst) || shared.force_abort.load(Ordering::SeqCst) {
                    return WinebootOutcome::Cancelled;
                }
                return match status.code() {
                    Some(0) => WinebootOutcome::Clean,
                    Some(1) => WinebootOutcome::Refused,
                    _ => WinebootOutcome::Unavailable,
                };
            }
            Ok(None) => {}
            Err(_) => return WinebootOutcome::Unavailable,
        }
    }
}

fn apply_report_line(index: usize, line: &str, ending: Ending, shared: &SharedState) {
    let Some(report) = parse_report_line(line) else {
        return;
    };
    let Ok(mut guard) = shared.prefixes.lock() else {
        return;
    };
    let Some(slot) = guard.get_mut(index) else {
        return;
    };
    slot.structured_protocol = true;
    if report.state == "ready" {
        return;
    }
    if report.state == "clear" {
        slot.reported.remove(&report.pid);
        return;
    }
    let who = if report.name.trim().is_empty() { "Background app".to_owned() } else { report.name.trim().to_owned() };
    let default_why =
        if report.state == "blocked" { default_refusal_detail(ending) } else { "Closing in the background" };
    let why = if report.reason.trim().is_empty() { default_why.to_owned() } else { report.reason.trim().to_owned() };
    slot.reported.insert(report.pid, Blocker { who, why });
}

/// Run `wineboot --end-session --shutdown` and stream live blocker lines.
/// Returns `true` when it is safe to proceed to the registry flush, `false` when cancelled or blocked.
fn run_prefix_wineboot(index: usize, prefix: &WinePrefix, ending: Ending, shared: &Arc<SharedState>) -> bool {
    let mut cmd = Command::new(&prefix.wineboot_bin);
    cmd.args(["--end-session", "--shutdown"])
        .env("WINEBOOT_HIDE_DIALOG", "1")
        .env("NEODESK_END_SESSION_REPORT", "1")
        .env("NEODESK_END_SESSION_CANCEL_STDIN", "1")
        .env("NEODESK_END_SESSION_ACTION", ending_arg(ending))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in &prefix.env {
        cmd.env(k, v);
    }
    let Ok(mut child) = cmd.spawn() else {
        // `wineboot` unavailable for this prefix; still attempt clean registry flush.
        return true;
    };

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let shared_reader = Arc::clone(shared);
    let reader_handle = stdout.map(|out| {
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                apply_report_line(index, &line, ending, &shared_reader);
            }
        })
    });

    let outcome = wait_wineboot_cancellable(index, &mut child, stdin, shared);
    if outcome == WinebootOutcome::Cancelled {
        // Cancelled: child was already killed and reaped; do not block waiting on reader_handle if a grandchild kept
        // stdout open.
        return false;
    }
    if let Some(handle) = reader_handle {
        let _ = handle.join();
    }
    match outcome {
        WinebootOutcome::Clean => true,
        WinebootOutcome::Unavailable => {
            if let Ok(mut guard) = shared.prefixes.lock()
                && let Some(slot) = guard.get_mut(index)
            {
                slot.reported.clear();
            }
            true
        }
        WinebootOutcome::Cancelled => false,
        WinebootOutcome::Refused => {
            // An app refused without keeping wineboot open (e.g. unpatched Wine): keep blocker visible
            // until the user cancels or chooses Anyway (in which case run `--force` so cooperative apps still get
            // `WM_ENDSESSION(TRUE)`).
            if let Ok(mut guard) = shared.prefixes.lock()
                && let Some(slot) = guard.get_mut(index)
                && slot.reported.is_empty()
            {
                let who = slot.fallback_names.first().cloned().unwrap_or_else(|| "Background app".to_owned());
                slot.reported.insert(0, Blocker { who, why: default_refusal_detail(ending).to_owned() });
            }
            while !shared.force_continue.load(Ordering::SeqCst) {
                if shared.cancelled.load(Ordering::SeqCst) || shared.force_abort.load(Ordering::SeqCst) {
                    return false;
                }
                thread::sleep(CHILD_POLL_INTERVAL);
            }
            let mut force_cmd = Command::new(&prefix.wineboot_bin);
            force_cmd
                .args(["--end-session", "--shutdown", "--force"])
                .env("WINEBOOT_HIDE_DIALOG", "1")
                .env("NEODESK_END_SESSION_ACTION", ending_arg(ending))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            for (k, v) in &prefix.env {
                force_cmd.env(k, v);
            }
            if let Ok(mut force_child) = force_cmd.spawn()
                && wait_child_cancellable(&mut force_child, shared, Some(FORCE_FINISH_GRACE)).is_none()
            {
                return false;
            }
            true
        }
    }
}

fn run_prefix_shutdown(index: usize, prefix: &WinePrefix, ending: Ending, shared: &Arc<SharedState>) {
    if shared.cancelled.load(Ordering::SeqCst) {
        return;
    }

    // Phase 1: send WM_QUERYENDSESSION + WM_ENDSESSION via wineboot when Windows processes are running.
    if prefix.has_clients && !run_prefix_wineboot(index, prefix, ending, shared) {
        return;
    }

    if shared.cancelled.load(Ordering::SeqCst) {
        return;
    }

    // Phase 2: flush registry hives and open files to disk before session exit (`wineserver -k` + `wineserver -w`).
    if let Ok(mut guard) = shared.prefixes.lock()
        && let Some(slot) = guard.get_mut(index)
    {
        slot.reported.clear();
        slot.flushing = true;
    }
    let mut kill_cmd = Command::new(&prefix.wineserver_bin);
    kill_cmd.arg("-k").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (k, v) in &prefix.env {
        kill_cmd.env(k, v);
    }
    if let Ok(mut child) = kill_cmd.spawn()
        && wait_child_cancellable(&mut child, shared, Some(FLUSH_FORCE_GRACE)).is_none()
    {
        return;
    }

    if shared.cancelled.load(Ordering::SeqCst) {
        return;
    }

    let mut wait_cmd = Command::new(&prefix.wineserver_bin);
    wait_cmd.arg("-w").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (k, v) in &prefix.env {
        wait_cmd.env(k, v);
    }
    if let Ok(mut child) = wait_cmd.spawn()
        && wait_child_cancellable(&mut child, shared, Some(FLUSH_FORCE_GRACE)).is_none()
    {
        return;
    }

    if let Ok(mut guard) = shared.prefixes.lock()
        && let Some(slot) = guard.get_mut(index)
    {
        slot.reported.clear();
        slot.flushing = false;
        slot.done = true;
    }
}

/// Active parallel shutdown of one or more running Windows sessions.
pub struct WineSessionEnd {
    shared: Arc<SharedState>,
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl WineSessionEnd {
    /// Discover running Wine prefixes and begin ending all of them in parallel (`None` when none are running).
    #[must_use]
    pub fn start_discovered(ending: Ending) -> Option<Self> {
        let prefixes = discover_running_prefixes();
        if prefixes.is_empty() {
            return None;
        }
        Some(Self::start(prefixes, ending))
    }

    /// Begin ending the provided `prefixes` in parallel.
    #[must_use]
    pub fn start(prefixes: Vec<WinePrefix>, ending: Ending) -> Self {
        let now = Instant::now();
        let initial: Vec<PrefixProgress> = prefixes
            .iter()
            .map(|p| PrefixProgress {
                done: false,
                started_at: Some(now),
                reported: BTreeMap::new(),
                fallback_names: p.app_names.clone(),
                structured_protocol: false,
                flushing: false,
            })
            .collect();
        let shared = Arc::new(SharedState {
            cancelled: AtomicBool::new(false),
            force_abort: AtomicBool::new(false),
            force_continue: AtomicBool::new(false),
            prefixes: Mutex::new(initial),
        });
        let mut workers = Vec::with_capacity(prefixes.len());
        for (index, prefix) in prefixes.into_iter().enumerate() {
            let shared_worker = Arc::clone(&shared);
            match thread::Builder::new()
                .name(format!("wine-session-end-{index}"))
                .spawn(move || run_prefix_shutdown(index, &prefix, ending, &shared_worker))
            {
                Ok(handle) => workers.push(handle),
                Err(_) => {
                    if let Ok(mut guard) = shared.prefixes.lock()
                        && let Some(slot) = guard.get_mut(index)
                    {
                        slot.done = true;
                    }
                }
            }
        }
        Self { shared, workers: Mutex::new(workers) }
    }

    /// Whether every discovered prefix has finished ending its Windows session and flushing registry hives.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.shared.prefixes.lock().is_ok_and(|guard| guard.iter().all(|p| p.done))
    }

    /// Current blocking or busy background Windows apps to display in the `#415` session-end panel.
    #[must_use]
    pub fn blockers(&self) -> Vec<Blocker> {
        let Ok(guard) = self.shared.prefixes.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for slot in guard.iter() {
            if slot.done {
                continue;
            }
            if !slot.reported.is_empty() {
                out.extend(slot.reported.values().cloned());
                continue;
            }
            if slot.started_at.is_some_and(|t| t.elapsed() >= FALLBACK_BUSY_AFTER) {
                if slot.flushing {
                    out.push(Blocker { who: "Background apps".to_owned(), why: "Saving data before exit".to_owned() });
                } else if !slot.structured_protocol {
                    if slot.fallback_names.is_empty() {
                        out.push(Blocker {
                            who: "Background apps".to_owned(),
                            why: "Closing in the background".to_owned(),
                        });
                    } else {
                        for name in &slot.fallback_names {
                            out.push(Blocker { who: name.clone(), why: "Closing in the background".to_owned() });
                        }
                    }
                }
            }
        }
        out
    }

    /// Cancel waiting cleanly: notify `wineboot` so queried Windows apps receive `WM_ENDSESSION(FALSE)` and remain
    /// running, falling back to killing the helper process if it does not exit promptly.
    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::SeqCst);
    }

    /// Override any refusing Windows apps and let `wineboot` complete `WM_ENDSESSION(TRUE)`, console
    /// `CTRL_LOGOFF_EVENT`/`CTRL_SHUTDOWN_EVENT` delivery, and registry hive flushing before the session exits
    /// (used for *Log Out / Restart / Shut Down Anyway*).
    pub fn force_continue(&self) {
        self.shared.force_continue.store(true, Ordering::SeqCst);
    }

    /// Abort waiting immediately, force-killing any helper `wineboot`/`wineserver` subprocesses without sending
    /// `WM_ENDSESSION(FALSE)`.
    pub fn abort(&self) {
        self.shared.force_abort.store(true, Ordering::SeqCst);
        self.shared.cancelled.store(true, Ordering::SeqCst);
    }
}

impl Drop for WineSessionEnd {
    fn drop(&mut self) {
        self.cancel();
        if let Ok(mut handles) = self.workers.lock() {
            let remaining: Vec<_> = handles.drain(..).filter(|h| !h.is_finished()).collect();
            if !remaining.is_empty() {
                let _ = thread::Builder::new().name("wine-session-end-reap".to_owned()).spawn(move || {
                    for handle in remaining {
                        let _ = handle.join();
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_wine_end_session_reports() {
        assert_eq!(parse_report_line("unrelated wine stdout"), None);
        let parsed = parse_report_line(
            r#"NEODESK_WINE_END:{"state":"blocked","pid":42,"name":"Backup Agent","reason":"Saving database"}"#,
        )
        .expect("parsed");
        assert_eq!(parsed.state, "blocked");
        assert_eq!(parsed.pid, 42);
        assert_eq!(parsed.name, "Backup Agent");
        assert_eq!(parsed.reason, "Saving database");
    }

    fn wire_host_wineserver(
        pid_dir: &Path,
        prefix_dir: &Path,
        tmp_root: &Path,
        host_wineserver: &Path,
        env_bytes: &[u8],
    ) {
        use std::os::unix::fs::symlink;

        fs::create_dir_all(pid_dir).unwrap();
        let uid = fs::metadata(pid_dir).unwrap().uid();
        let pfx_meta = fs::metadata(prefix_dir).unwrap();
        let srv_dir = tmp_root.join(format!(".wine-{uid}/server-{:x}-{:x}", pfx_meta.dev(), pfx_meta.ino()));
        fs::create_dir_all(&srv_dir).unwrap();
        fs::write(srv_dir.join("socket"), b"").unwrap();
        fs::write(pid_dir.join("comm"), "wineserver\n").unwrap();
        fs::write(pid_dir.join("environ"), env_bytes).unwrap();
        symlink(host_wineserver, pid_dir.join("exe")).unwrap();
        symlink(Path::new("/"), pid_dir.join("root")).unwrap();
        symlink(&srv_dir, pid_dir.join("cwd")).unwrap();
    }

    #[test]
    fn discovers_running_prefixes_and_client_apps_from_proc() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let proc_root = tmp.path().join("proc");
        let tmp_root = tmp.path().join("host-tmp");
        let wine_bin_dir = tmp.path().join("host-wine/bin");
        let host_wineserver = wine_bin_dir.join("wineserver");
        let host_wineboot = wine_bin_dir.join("wineboot");
        fs::create_dir_all(&wine_bin_dir).unwrap();
        fs::write(&host_wineserver, b"#!/bin/sh\n").unwrap();
        fs::write(&host_wineboot, b"#!/bin/sh\n").unwrap();

        let pfx_a = tmp.path().join("pfx-a");
        let pfx_b = tmp.path().join("pfx-b");
        fs::create_dir_all(&pfx_a).unwrap();
        fs::create_dir_all(&pfx_b).unwrap();

        // Prefix A: host wineserver + user tray app + system services.exe.
        wire_host_wineserver(
            &proc_root.join("100"),
            &pfx_a,
            &tmp_root,
            &host_wineserver,
            format!("WINEPREFIX={}\0WAYLAND_DISPLAY=wayland-0\0", pfx_a.display()).as_bytes(),
        );

        let app_a = proc_root.join("101");
        fs::create_dir_all(&app_a).unwrap();
        fs::write(app_a.join("comm"), "TraySync.exe\n").unwrap();
        fs::write(app_a.join("environ"), format!("WINEPREFIX={}\0", pfx_a.display()).as_bytes()).unwrap();
        fs::write(app_a.join("cmdline"), b"C:\\Program Files\\Sync\\TraySync.exe\0--tray\0").unwrap();

        let svc_a = proc_root.join("102");
        fs::create_dir_all(&svc_a).unwrap();
        fs::write(svc_a.join("comm"), "services.exe\n").unwrap();
        fs::write(svc_a.join("environ"), format!("WINEPREFIX={}\0", pfx_a.display()).as_bytes()).unwrap();
        fs::write(svc_a.join("cmdline"), b"C:\\windows\\system32\\services.exe\0").unwrap();

        // Prefix B: idle keepalive host wineserver only (no client processes).
        wire_host_wineserver(
            &proc_root.join("200"),
            &pfx_b,
            &tmp_root,
            &host_wineserver,
            format!("WINEPREFIX={}\0", pfx_b.display()).as_bytes(),
        );

        // Prefix C: wineserver belonging to a different session must be skipped.
        let pfx_other = tmp.path().join("pfx-other");
        fs::create_dir_all(&pfx_other).unwrap();
        wire_host_wineserver(
            &proc_root.join("300"),
            &pfx_other,
            &tmp_root,
            &host_wineserver,
            format!(
                "WINEPREFIX={}\0XDG_RUNTIME_DIR=/tmp/other-session\0WAYLAND_DISPLAY=wayland-9\0",
                pfx_other.display()
            )
            .as_bytes(),
        );

        let scope = SessionScope {
            xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
            wayland_display: Some("wayland-0".to_owned()),
            allow_unset_runtime_dir: true,
        };
        let found = discover_running_prefixes_in(&proc_root, &tmp_root, None, Some(tmp.path()), &scope);
        assert_eq!(found.len(), 2, "must discover only host-accessible prefixes A and B: {found:?}");
        assert_eq!(found[0].prefix_dir, fs::canonicalize(&pfx_a).unwrap());
        assert!(found[0].has_clients);
        assert_eq!(found[0].app_names, vec!["TraySync"]);
        assert_eq!(found[0].wineboot_bin, host_wineboot);
        assert_eq!(found[1].prefix_dir, fs::canonicalize(&pfx_b).unwrap());
        assert!(!found[1].has_clients);
        assert_eq!(found[1].app_names, Vec::<String>::new());

        // An isolated headless test scope must not pick up prefixes without a matching XDG_RUNTIME_DIR.
        let isolated = SessionScope {
            xdg_runtime_dir: Some(PathBuf::from("/tmp/headless-test-run")),
            wayland_display: Some("wayland-0".to_owned()),
            allow_unset_runtime_dir: false,
        };
        assert_eq!(
            discover_running_prefixes_in(&proc_root, &tmp_root, None, Some(tmp.path()), &isolated).len(),
            0,
            "isolated session scope must ignore host prefixes"
        );
    }

    #[test]
    fn skips_sandboxed_and_missing_wineboot_wineservers() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().expect("tempdir");
        let proc_root = tmp.path().join("proc");
        let tmp_root = tmp.path().join("host-tmp");
        let wine_bin_dir = tmp.path().join("host-wine/bin");
        let host_wineserver = wine_bin_dir.join("wineserver");
        fs::create_dir_all(&wine_bin_dir).unwrap();
        fs::write(&host_wineserver, b"#!/bin/sh\n").unwrap();
        fs::write(wine_bin_dir.join("wineboot"), b"#!/bin/sh\n").unwrap();

        // Sandbox with private /tmp (even sharing host wineserver binary!) must be skipped.
        let pfx_sandbox_tmp = tmp.path().join("pfx-sandbox-tmp");
        fs::create_dir_all(&pfx_sandbox_tmp).unwrap();
        let ws_sbx = proc_root.join("400");
        fs::create_dir_all(&ws_sbx).unwrap();
        let uid = fs::metadata(&ws_sbx).unwrap().uid();
        let sbx_meta = fs::metadata(&pfx_sandbox_tmp).unwrap();
        let sbx_rel = format!(".wine-{uid}/server-{:x}-{:x}", sbx_meta.dev(), sbx_meta.ino());
        let sbx_root = tmp.path().join("sandbox-root");
        let sbx_srv_dir = sbx_root.join(tmp_root.strip_prefix("/").unwrap()).join(&sbx_rel);
        fs::create_dir_all(&sbx_srv_dir).unwrap();
        fs::write(sbx_srv_dir.join("socket"), b"").unwrap();
        fs::write(ws_sbx.join("comm"), "wineserver\n").unwrap();
        fs::write(ws_sbx.join("environ"), format!("WINEPREFIX={}\0", pfx_sandbox_tmp.display()).as_bytes()).unwrap();
        symlink(&host_wineserver, ws_sbx.join("exe")).unwrap();
        symlink(&sbx_root, ws_sbx.join("root")).unwrap();
        symlink(&sbx_srv_dir, ws_sbx.join("cwd")).unwrap();

        // Sandbox with non-host `/opt/appwine/bin/wineserver` exe must be skipped (no PATH fallback).
        let pfx_sandbox_exe = tmp.path().join("pfx-sandbox-exe");
        fs::create_dir_all(&pfx_sandbox_exe).unwrap();
        wire_host_wineserver(
            &proc_root.join("500"),
            &pfx_sandbox_exe,
            &tmp_root,
            &host_wineserver,
            format!("WINEPREFIX={}\0", pfx_sandbox_exe.display()).as_bytes(),
        );
        fs::remove_file(proc_root.join("500/exe")).unwrap();
        symlink(Path::new("/opt/nonexistent-appwine/bin/wineserver"), proc_root.join("500/exe")).unwrap();

        // Host wineserver without sibling wineboot must be skipped (no PATH fallback).
        let solo_dir = tmp.path().join("solo-wine/bin");
        fs::create_dir_all(&solo_dir).unwrap();
        let solo_srv = solo_dir.join("wineserver");
        fs::write(&solo_srv, b"#!/bin/sh\n").unwrap();
        let pfx_no_boot = tmp.path().join("pfx-no-boot");
        fs::create_dir_all(&pfx_no_boot).unwrap();
        wire_host_wineserver(
            &proc_root.join("600"),
            &pfx_no_boot,
            &tmp_root,
            &solo_srv,
            format!("WINEPREFIX={}\0", pfx_no_boot.display()).as_bytes(),
        );

        let scope = SessionScope {
            xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
            wayland_display: Some("wayland-0".to_owned()),
            allow_unset_runtime_dir: true,
        };
        let found = discover_running_prefixes_in(&proc_root, &tmp_root, None, Some(tmp.path()), &scope);
        assert_eq!(found, Vec::new(), "sandboxed and missing-wineboot servers must all be skipped");
    }

    #[test]
    fn unavailable_wineboot_exit_127_or_126_does_not_blame_app_or_wait() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        for code in [126, 127] {
            let fake_boot = tmp.path().join(format!("broken-wineboot-{code}"));
            fs::write(&fake_boot, format!("#!/bin/sh\nexit {code}\n")).unwrap();
            fs::set_permissions(&fake_boot, fs::Permissions::from_mode(0o755)).unwrap();

            let fake_srv = tmp.path().join(format!("ok-srv-{code}"));
            fs::write(&fake_srv, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&fake_srv, fs::Permissions::from_mode(0o755)).unwrap();

            let dir = tmp.path().join(format!("pfx-{code}"));
            fs::create_dir_all(&dir).unwrap();
            let runner = WineSessionEnd::start(
                vec![WinePrefix {
                    prefix_dir: dir.clone(),
                    wineboot_bin: fake_boot,
                    wineserver_bin: fake_srv,
                    env: vec![("WINEPREFIX".to_owned(), dir.to_string_lossy().into_owned())],
                    has_clients: true,
                    app_names: vec!["esprobe".to_owned()],
                }],
                Ending::LogOut,
            );
            let t0 = Instant::now();
            while !runner.is_done() {
                assert!(t0.elapsed() < Duration::from_secs(3), "exit {code} must not block sign-out");
                assert_eq!(runner.blockers(), Vec::new(), "exit {code} must not blame esprobe");
                thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(runner.blockers(), Vec::new());
        }
    }

    #[test]
    fn drop_does_not_block_caller_thread_while_helper_exits() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let pid_file = tmp.path().join("slow.pid");
        let slow_boot = tmp.path().join("slow-cancel-wineboot");
        fs::write(&slow_boot, format!("#!/bin/sh\necho $$ > {}\nexec sleep 5\n", pid_file.display())).unwrap();
        fs::set_permissions(&slow_boot, fs::Permissions::from_mode(0o755)).unwrap();
        let fake_srv = tmp.path().join("ok-srv");
        fs::write(&fake_srv, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_srv, fs::Permissions::from_mode(0o755)).unwrap();

        let dir = tmp.path().join("pfx-drop");
        fs::create_dir_all(&dir).unwrap();
        let runner = WineSessionEnd::start(
            vec![WinePrefix {
                prefix_dir: dir.clone(),
                wineboot_bin: slow_boot,
                wineserver_bin: fake_srv,
                env: vec![("WINEPREFIX".to_owned(), dir.to_string_lossy().into_owned())],
                has_clients: true,
                app_names: vec!["SlowApp".to_owned()],
            }],
            Ending::LogOut,
        );
        let wait_start = Instant::now();
        while !pid_file.exists() {
            assert!(wait_start.elapsed() < Duration::from_secs(3), "slow helper did not start");
            thread::sleep(Duration::from_millis(20));
        }
        let child_pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        let t0 = Instant::now();
        drop(runner);
        assert!(t0.elapsed() < Duration::from_millis(200), "Drop must not block GTK main thread");

        // Wait for the detached reaper thread to terminate and reap `slow_boot` after CANCEL_GRACE so
        // no process outlives the test binary.
        let reap_start = Instant::now();
        let proc_entry = PathBuf::from(format!("/proc/{child_pid}"));
        while proc_entry.exists() {
            assert!(reap_start.elapsed() < Duration::from_secs(3), "reaper did not kill slow_boot");
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[test]
    fn runs_multiple_prefixes_in_parallel_and_cancels_hung_wineserver_immediately() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        // Fake wineboot that sleeps 0.3s and exits 0; two prefixes in parallel must finish in <0.7s, not 0.6s*2.
        let fake_boot = tmp.path().join("fake-wineboot");
        fs::write(
            &fake_boot,
            "#!/bin/sh\nprintf 'NEODESK_WINE_END:{\"state\":\"waiting\",\"pid\":7,\"name\":\"Sync\",\"reason\":\"Flushing\"}\\n'\nsleep 0.25\nprintf 'NEODESK_WINE_END:{\"state\":\"clear\",\"pid\":7}\\n'\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&fake_boot, fs::Permissions::from_mode(0o755)).unwrap();

        let fake_srv = tmp.path().join("fake-wineserver");
        let log_file = tmp.path().join("srv.log");
        fs::write(&fake_srv, format!("#!/bin/sh\necho \"$WINEPREFIX:$1\" >> {}\nexit 0\n", log_file.display()))
            .unwrap();
        fs::set_permissions(&fake_srv, fs::Permissions::from_mode(0o755)).unwrap();

        let mk = |name: &str| {
            let dir = tmp.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            WinePrefix {
                prefix_dir: dir.clone(),
                wineboot_bin: fake_boot.clone(),
                wineserver_bin: fake_srv.clone(),
                env: vec![("WINEPREFIX".to_owned(), dir.to_string_lossy().into_owned())],
                has_clients: true,
                app_names: vec!["Sync".to_owned()],
            }
        };

        let t0 = Instant::now();
        let runner = WineSessionEnd::start(vec![mk("p1"), mk("p2")], Ending::LogOut);
        let mut saw_reason = false;
        while !runner.is_done() {
            assert!(t0.elapsed() < Duration::from_secs(3), "parallel prefixes took too long");
            if runner.blockers().iter().any(|b| b.who == "Sync" && b.why == "Flushing") {
                saw_reason = true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(saw_reason, "must stream live ShutdownBlockReasonCreate updates while waiting");
        let srv_log = fs::read_to_string(&log_file).unwrap();
        assert!(srv_log.contains("p1:-k") && srv_log.contains("p1:-w"), "prefix 1 must flush registry: {srv_log}");
        assert!(srv_log.contains("p2:-k") && srv_log.contains("p2:-w"), "prefix 2 must flush registry: {srv_log}");

        // A wedged wineserver -w must never block cancel() / Anyway.
        let hung_srv = tmp.path().join("hung-wineserver");
        fs::write(&hung_srv, "#!/bin/sh\nif [ \"$1\" = \"-w\" ]; then exec sleep 30; fi\nexit 0\n").unwrap();
        fs::set_permissions(&hung_srv, fs::Permissions::from_mode(0o755)).unwrap();
        let hung_pfx = WinePrefix {
            prefix_dir: tmp.path().join("p-hung"),
            wineboot_bin: fake_boot,
            wineserver_bin: hung_srv,
            env: vec![("WINEPREFIX".to_owned(), tmp.path().join("p-hung").to_string_lossy().into_owned())],
            has_clients: false,
            app_names: Vec::new(),
        };
        let hung_runner = WineSessionEnd::start(vec![hung_pfx], Ending::ShutDown);
        thread::sleep(Duration::from_millis(120));
        assert!(!hung_runner.is_done());
        let cancel_t0 = Instant::now();
        hung_runner.cancel();
        assert!(cancel_t0.elapsed() < Duration::from_millis(500), "cancel() must return immediately");
        // Let the worker kill and reap `hung_srv` before the test binary exits so no child outlives test-scope.sh.
        let join_t0 = Instant::now();
        if let Ok(mut handles) = hung_runner.workers.lock() {
            for handle in handles.drain(..) {
                let _ = handle.join();
            }
        }
        assert!(join_t0.elapsed() < Duration::from_secs(1), "cancelled hung wineserver worker must exit promptly");
    }

    #[test]
    fn structured_ready_handshake_omits_hidden_no_reason_apps_from_panel() {
        let shared = SharedState {
            cancelled: AtomicBool::new(false),
            force_abort: AtomicBool::new(false),
            force_continue: AtomicBool::new(false),
            prefixes: Mutex::new(vec![PrefixProgress {
                done: false,
                started_at: Some(Instant::now().checked_sub(Duration::from_secs(2)).unwrap_or_else(Instant::now)),
                reported: BTreeMap::new(),
                fallback_names: vec!["HiddenHelper".to_owned()],
                structured_protocol: false,
                flushing: false,
            }]),
        };
        apply_report_line(
            0,
            r#"NEODESK_WINE_END:{"state":"ready","pid":0,"name":"","reason":""}"#,
            Ending::LogOut,
            &shared,
        );
        let runner = WineSessionEnd { shared: Arc::new(shared), workers: Mutex::new(Vec::new()) };
        assert!(
            runner.blockers().is_empty(),
            "structured wineboot must not list hidden apps without ShutdownBlockReasonCreate"
        );
    }

    #[test]
    fn force_continue_sends_force_command_and_completes_clean_flush() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let cmd_log = tmp.path().join("wineboot.cmd");
        let fake_boot = tmp.path().join("fake-wineboot-blocker");
        fs::write(
            &fake_boot,
            format!(
                "#!/bin/sh\nprintf 'NEODESK_WINE_END:{{\"state\":\"ready\",\"pid\":0,\"name\":\"\",\"reason\":\"\"}}\\n'\nprintf 'NEODESK_WINE_END:{{\"state\":\"blocked\",\"pid\":9,\"name\":\"Blocker\",\"reason\":\"Hold\"}}\\n'\nread line\necho \"$line\" > {}\nprintf 'NEODESK_WINE_END:{{\"state\":\"clear\",\"pid\":9,\"name\":\"\",\"reason\":\"\"}}\\n'\nexit 0\n",
                cmd_log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_boot, fs::Permissions::from_mode(0o755)).unwrap();

        let fake_srv = tmp.path().join("fake-wineserver");
        let srv_log = tmp.path().join("srv.log");
        fs::write(&fake_srv, format!("#!/bin/sh\necho \"$1\" >> {}\nexit 0\n", srv_log.display())).unwrap();
        fs::set_permissions(&fake_srv, fs::Permissions::from_mode(0o755)).unwrap();

        let dir = tmp.path().join("p-force");
        fs::create_dir_all(&dir).unwrap();
        let runner = WineSessionEnd::start(
            vec![WinePrefix {
                prefix_dir: dir.clone(),
                wineboot_bin: fake_boot,
                wineserver_bin: fake_srv,
                env: vec![("WINEPREFIX".to_owned(), dir.to_string_lossy().into_owned())],
                has_clients: true,
                app_names: vec!["Blocker".to_owned()],
            }],
            Ending::LogOut,
        );
        let t0 = Instant::now();
        while !runner.blockers().iter().any(|b| b.who == "Blocker") {
            assert!(t0.elapsed() < Duration::from_secs(3), "expected blocker report");
            thread::sleep(Duration::from_millis(20));
        }
        runner.force_continue();
        let t1 = Instant::now();
        while !runner.is_done() {
            assert!(t1.elapsed() < Duration::from_secs(3), "expected force_continue to complete");
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(&cmd_log).unwrap().trim(), "force");
        let srv = fs::read_to_string(&srv_log).unwrap();
        assert!(srv.contains("-k") && srv.contains("-w"), "expected registry flush after force_continue: {srv}");
    }
}
