// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Linux telemetry and management backend for the built-in Task Manager.
//!
//! Reads `/proc` and `/sys` directly (with injectable root paths so unit tests parse deterministic fixtures),
//! manages XDG autostart `.desktop` overrides without modifying `/etc/xdg/autostart`, sends POSIX signals and
//! priority changes safely (refusing PID <= 1 and the warm shell's own PID), and lists/controls systemd user and
//! system services (routing privileged system unit control exclusively through `neodesk-helper service`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use gio::prelude::IconExt;
use neodesk_core::{desktop_entries, helper, process};
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, SysconfVar, sysconf};

/// Number of 1-second history samples retained for live performance charts.
pub const HISTORY_LEN: usize = 60;
/// Maximum unit name length accepted by `systemctl` / `neodesk-helper service`.
const MAX_UNIT_LEN: usize = 128;
/// Timeout for the systemctl unit listing.
const LIST_UNITS_TIMEOUT: Duration = Duration::from_secs(5);
/// Systemd binary path (no PATH lookup or shell).
const SYSTEMCTL: &str = "/usr/bin/systemctl";
/// Renice binary path (no PATH lookup or shell).
const RENICE: &str = "/usr/bin/renice";
/// Sector size in bytes used by Linux `/proc/diskstats`.
const DISK_SECTOR_BYTES: u64 = 512;
/// Clock ticks per second fallback when `sysconf(_SC_CLK_TCK)` is unavailable.
const DEFAULT_CLK_TCK: f64 = 100.0;
/// Page size fallback when `sysconf(_SC_PAGESIZE)` is unavailable.
const DEFAULT_PAGE_BYTES: u64 = 4096;

/// Raw CPU jiffies from one `cpu...` line of `/proc/stat`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuRaw {
    /// Active (non-idle) jiffies.
    pub busy: u64,
    /// Total jiffies across all states.
    pub total: u64,
}

impl CpuRaw {
    /// Utilization percentage (`0.0..=100.0`) between `prev` and `self`.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn pct_since(self, prev: Self) -> f64 {
        let dt = self.total.saturating_sub(prev.total);
        if dt == 0 {
            return 0.0;
        }
        let db = self.busy.saturating_sub(prev.busy);
        ((db as f64 / dt as f64) * 100.0).clamp(0.0, 100.0)
    }
}

/// Memory and swap snapshot parsed from `/proc/meminfo` (all values in bytes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryInfo {
    /// Total physical RAM.
    pub total: u64,
    /// Available physical RAM (`MemAvailable`).
    pub available: u64,
    /// Active memory in use (`total - available`).
    pub used: u64,
    /// Page cache + buffers + reclaimable slab.
    pub cached: u64,
    /// Total swap space.
    pub swap_total: u64,
    /// Used swap space.
    pub swap_used: u64,
}

impl MemoryInfo {
    /// Percentage of physical RAM in use (`0.0..=100.0`).
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn used_pct(self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        ((self.used as f64 / self.total as f64) * 100.0).clamp(0.0, 100.0)
    }
}

/// Cumulative disk I/O byte counters across physical block devices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskRaw {
    /// Cumulative bytes read.
    pub read_bytes: u64,
    /// Cumulative bytes written.
    pub write_bytes: u64,
}

/// Cumulative network byte counters across non-loopback interfaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NetRaw {
    /// Cumulative bytes received.
    pub rx_bytes: u64,
    /// Cumulative bytes transmitted.
    pub tx_bytes: u64,
}

/// Live GPU telemetry read from DRM sysfs (when exposed by the driver).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuInfo {
    /// Whether any GPU card telemetry was found.
    pub available: bool,
    /// Card display label (e.g. `card0 · amdgpu`).
    pub name: String,
    /// Utilization percentage (`0.0..=100.0`).
    pub busy_pct: f64,
    /// Used VRAM in bytes (0 when shared/unavailable).
    pub vram_used: u64,
    /// Total VRAM in bytes (0 when shared/unavailable).
    pub vram_total: u64,
}

/// One running process from `/proc/<pid>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    /// Process ID.
    pub pid: i32,
    /// Parent process ID.
    pub ppid: i32,
    /// Human-friendly display name (desktop entry name or untruncated executable name).
    pub name: String,
    /// Full command line (plain text).
    pub cmdline: String,
    /// Optional themed icon name or path from the matching `.desktop` file.
    pub icon: Option<String>,
    /// Owning user name (or numeric UID if not in `/etc/passwd`).
    pub user: String,
    /// Numeric owning UID.
    pub uid: u32,
    /// Single-character kernel state (`R`, `S`, `D`, `Z`, `T`, ...).
    pub state: char,
    /// CPU utilization percentage (`0.0..=100.0` scaled to total system capacity).
    pub cpu_pct: f64,
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// Virtual memory size in bytes.
    pub vsize_bytes: u64,
    /// Thread count.
    pub threads: u32,
    /// Scheduling nice value (`-20..=19`).
    pub nice: i32,
    /// Cumulative process CPU jiffies (utime + stime) for delta tracking.
    pub raw_jiffies: u64,
    /// Interactive desktop app (owns a window or matches a user `.desktop` launcher).
    pub is_app: bool,
    /// Essential system/session process whose End task / Kill buttons must be hidden (`#131`).
    pub protected: bool,
    /// Optional background group label (e.g. `"Windows app support"` for Wine helpers).
    pub group_key: Option<String>,
}

/// Aggregated resource totals for one logged-in/active user.
#[derive(Debug, Clone, PartialEq)]
pub struct UserSummary {
    /// User login name.
    pub user: String,
    /// Numeric UID.
    pub uid: u32,
    /// Running process count.
    pub processes: usize,
    /// Combined CPU percentage.
    pub cpu_pct: f64,
    /// Combined resident memory in bytes.
    pub rss_bytes: u64,
}

/// One XDG autostart application entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupApp {
    /// File name without directory (e.g. `neodesk-bar.desktop`).
    pub id: String,
    /// Human-readable application name.
    pub name: String,
    /// Exec line.
    pub command: String,
    /// Description / comment.
    pub comment: String,
    /// Whether enabled at login (`Hidden != true`).
    pub enabled: bool,
    /// Source file path used when creating a user override.
    pub source_path: PathBuf,
}

/// Scope of a systemd service unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceScope {
    /// Current user session (`systemctl --user`).
    User,
    /// System-wide service (control goes through `neodesk-helper service`).
    System,
}

/// Allowed control actions on a systemd service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    /// Start the unit.
    Start,
    /// Stop the unit.
    Stop,
    /// Restart the unit.
    Restart,
}

impl ServiceAction {
    /// CLI verb passed to `systemctl` and `neodesk-helper service`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

/// One systemd `.service` unit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceUnit {
    /// Unit name (e.g. `bluetooth.service`).
    pub unit: String,
    /// Load state (`loaded`, `not-found`, ...).
    pub load: String,
    /// Active state (`active`, `inactive`, `failed`).
    pub active: String,
    /// Sub-state (`running`, `exited`, `dead`, ...).
    pub sub: String,
    /// Human-readable description.
    pub description: String,
    /// User or system scope.
    pub scope: ServiceScope,
}

/// Rolling history for the live Cairo performance charts.
#[derive(Debug, Clone)]
pub struct History {
    /// Overall CPU % (`0..=100`).
    pub cpu: VecDeque<f64>,
    /// Memory used % (`0..=100`).
    pub mem: VecDeque<f64>,
    /// Disk read throughput (bytes/sec).
    pub disk_read: VecDeque<f64>,
    /// Disk write throughput (bytes/sec).
    pub disk_write: VecDeque<f64>,
    /// Network receive throughput (bytes/sec).
    pub net_rx: VecDeque<f64>,
    /// Network transmit throughput (bytes/sec).
    pub net_tx: VecDeque<f64>,
    /// GPU busy % (`0..=100`).
    pub gpu: VecDeque<f64>,
}

impl Default for History {
    fn default() -> Self {
        let zeros = || VecDeque::from(vec![0.0; HISTORY_LEN]);
        Self {
            cpu: zeros(),
            mem: zeros(),
            disk_read: zeros(),
            disk_write: zeros(),
            net_rx: zeros(),
            net_tx: zeros(),
            gpu: zeros(),
        }
    }
}

impl History {
    fn push(queue: &mut VecDeque<f64>, value: f64) {
        if queue.len() >= HISTORY_LEN {
            queue.pop_front();
        }
        queue.push_back(value.max(0.0));
    }

    /// Record one new telemetry sample.
    pub fn record(&mut self, snap: &SystemSnapshot) {
        Self::push(&mut self.cpu, snap.cpu_pct);
        Self::push(&mut self.mem, snap.memory.used_pct());
        Self::push(&mut self.disk_read, snap.disk_read_bps);
        Self::push(&mut self.disk_write, snap.disk_write_bps);
        Self::push(&mut self.net_rx, snap.net_rx_bps);
        Self::push(&mut self.net_tx, snap.net_tx_bps);
        Self::push(&mut self.gpu, snap.gpu.busy_pct);
    }

    /// Slice-ready copy of a history series.
    #[must_use]
    pub fn as_vec(queue: &VecDeque<f64>) -> Vec<f64> {
        queue.iter().copied().collect()
    }
}

/// Complete telemetry snapshot produced on each refresh tick.
#[derive(Debug, Clone, Default)]
pub struct SystemSnapshot {
    /// CPU brand/model string.
    pub cpu_model: String,
    /// Current CPU frequency in MHz (0 if unavailable).
    pub cpu_freq_mhz: u64,
    /// Overall CPU utilization percentage.
    pub cpu_pct: f64,
    /// Per-logical-core CPU utilization percentages.
    pub per_core_pct: Vec<f64>,
    /// Total threads across all processes.
    pub total_threads: u32,
    /// System uptime in seconds.
    pub uptime_secs: u64,
    /// Memory & swap usage.
    pub memory: MemoryInfo,
    /// Disk read rate (bytes/sec).
    pub disk_read_bps: f64,
    /// Disk write rate (bytes/sec).
    pub disk_write_bps: f64,
    /// Network receive rate (bytes/sec).
    pub net_rx_bps: f64,
    /// Network transmit rate (bytes/sec).
    pub net_tx_bps: f64,
    /// GPU telemetry.
    pub gpu: GpuInfo,
    /// Running processes.
    pub processes: Vec<ProcessInfo>,
    /// Aggregated user summaries.
    pub users: Vec<UserSummary>,
}

/// Stateful Linux `/proc` & `/sys` collector that computes rate deltas across ticks.
pub struct Collector {
    proc_root: PathBuf,
    sys_root: PathBuf,
    passwd: HashMap<u32, String>,
    desktop_index: HashMap<String, (String, Option<String>)>,
    cpu_model: String,
    current_uid: u32,
    prev_cpu: Option<CpuRaw>,
    prev_cores: Vec<CpuRaw>,
    prev_disk: Option<DiskRaw>,
    prev_net: Option<NetRaw>,
    prev_proc_jiffies: HashMap<i32, u64>,
    prev_at: Option<Instant>,
    /// Live history ring buffers.
    pub history: History,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new(PathBuf::from("/proc"), PathBuf::from("/sys"), Path::new("/etc/passwd"))
    }
}

fn build_desktop_exe_index() -> HashMap<String, (String, Option<String>)> {
    let mut map = HashMap::new();
    // Index by StartupWMClass, desktop stem, and last dotted segment (covers `notepad++.exe` -> "Notepad++").
    for (key, win_app) in desktop_entries::by_window_class() {
        let icon = win_app.icon.as_ref().and_then(IconExt::to_string).map(|s| s.to_string()).filter(|s| !s.is_empty());
        map.entry(key).or_insert_with(|| (win_app.name, icon));
    }
    for app in desktop_entries::user_applications() {
        let icon = app.icon.as_ref().and_then(IconExt::to_string).map(|s| s.to_string()).filter(|s| !s.is_empty());
        // Match by .desktop Exec= binary basename (skipping env / wrappers / neodesk-compat).
        if let Some(exec_key) = extract_desktop_exec_key(&app.executable) {
            map.entry(exec_key).or_insert_with(|| (app.name.clone(), icon.clone()));
        }
        // Match by desktop id stem (e.g. `neodesk-explorer`).
        let id_stem = app.id.trim_end_matches(".desktop").to_ascii_lowercase();
        if let Some(last) = id_stem.rsplit('.').next()
            && !last.is_empty()
        {
            map.entry(last.to_owned()).or_insert_with(|| (app.name.clone(), icon.clone()));
        }
        if let Some(app_id) = id_stem.strip_prefix("neodesk-win-")
            && !app_id.is_empty()
        {
            map.entry(app_id.to_owned()).or_insert_with(|| (app.name.clone(), icon.clone()));
        }
    }
    // Always ensure first-party NeoDesk interactive apps resolve cleanly by binary basename.
    for (bin, label, icon) in [
        ("neodesk-explorer", "File Explorer", "org.neodesk.FileExplorer"),
        ("neodesk-terminal", "Terminal", "org.neodesk.Terminal"),
        ("neodesk-store", "App Store", "org.neodesk.AppStore"),
        ("neodesk-edit", "NeoDesk Edit", "org.neodesk.Edit"),
        ("neodesk-notes", "Notes", "org.neodesk.Notes"),
        ("neodesk-view", "Image Viewer", "org.neodesk.View"),
        ("neodesk-player", "Media Player", "org.neodesk.Player"),
        ("neodesk-calculator", "Calculator", "org.neodesk.Calculator"),
        ("neodesk-camera", "Camera", "org.neodesk.Camera"),
        ("neodesk-compat", "Games & Windows Apps", "org.neodesk.Games"),
        ("neodesk-setup", "First-Run Setup", "org.neodesk.Setup"),
    ] {
        map.entry(bin.to_owned()).or_insert_with(|| (label.to_owned(), Some(icon.to_owned())));
    }
    map
}

fn extract_desktop_exec_key(exec: &str) -> Option<String> {
    for raw in exec.split_whitespace() {
        let tok = raw.trim_matches(['"', '\'']);
        if tok.is_empty() || tok.starts_with('%') || tok.contains('=') {
            continue;
        }
        let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok).to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "env" | "sh" | "bash" | "flatpak" | "gtk-launch" | "neodesk-compat" | "wine" | "wine64"
        ) {
            continue;
        }
        return Some(base);
    }
    None
}

/// Extract the full, untruncated executable name from raw NUL-separated `/proc/<pid>/cmdline` bytes
/// BEFORE joining arguments with spaces, so paths containing spaces (such as `Program Files/notepad++/notepad++.exe`)
/// keep their real filename instead of truncating at `"Program"` (`#131`).
#[must_use]
pub fn extract_full_process_name_from_raw(comm: &str, raw_cmdline: &[u8]) -> String {
    let args: Vec<String> = raw_cmdline
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    extract_full_process_name_from_args(comm, &args)
}

fn extract_full_process_name_from_args(comm: &str, args: &[String]) -> String {
    let Some(first) = args.first() else {
        return comm.to_owned();
    };
    if first.starts_with('[') {
        return comm.to_owned();
    }
    let clean_first = first.trim_matches(['"', '\'']);
    let base_first = clean_first.rsplit(['/', '\\']).next().unwrap_or(clean_first);
    // If launched through a wine wrapper or interpreter, pick the Windows `.exe` argument when present.
    if matches!(
        base_first.to_ascii_lowercase().as_str(),
        "wine" | "wine64" | "wine-preloader" | "wine64-preloader" | "start.exe"
    ) {
        for arg in args.iter().skip(1) {
            let clean = arg.trim_matches(['"', '\'']);
            if clean.starts_with('-') {
                continue;
            }
            let b = clean.rsplit(['/', '\\']).next().unwrap_or(clean);
            if b.to_ascii_lowercase().ends_with(".exe") {
                return b.to_owned();
            }
        }
    }
    if base_first.is_empty() { comm.to_owned() } else { base_first.to_owned() }
}

/// Extract the full, untruncated executable name from a command line string (falling back to `comm`).
#[must_use]
pub fn extract_full_process_name(comm: &str, cmdline: &str) -> String {
    let trimmed = cmdline.trim();
    if trimmed.is_empty() || trimmed.starts_with('[') {
        return comm.to_owned();
    }
    // Preserve paths with spaces when the string itself ends with `.exe` or contains a path with `.exe`.
    if let Some(pos) = trimmed.to_ascii_lowercase().find(".exe") {
        let up_to_exe = &trimmed[..pos + 4];
        let base = up_to_exe.rsplit(['/', '\\']).next().unwrap_or(up_to_exe).trim_matches(['"', '\'']);
        if !base.is_empty() && !base.contains(' ') {
            return base.to_owned();
        }
    }
    let args: Vec<String> = trimmed.split_whitespace().map(str::to_owned).collect();
    extract_full_process_name_from_args(comm, &args)
}

fn is_windows_helper_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "wineserver"
            | "winedevice.exe"
            | "services.exe"
            | "plugplay.exe"
            | "rpcss.exe"
            | "svchost.exe"
            | "conhost.exe"
            | "tabtip.exe"
            | "explorer.exe"
            | "start.exe"
            | "winemenubuilder.exe"
            | "mscorsvw.exe"
            | "rundll32.exe"
            | "wineboot.exe"
            | "winecfg.exe"
    )
}

fn is_background_daemon_exe(exe_lower: &str) -> bool {
    matches!(
        exe_lower,
        "systemd"
            | "(sd-pam)"
            | "neodesk-comp"
            | "neodesk-shell"
            | "neodesk-bar"
            | "neodesk-indexer"
            | "neodesk-greeter"
            | "neodesk-lock"
            | "neodesk-helper"
            | "dbus-daemon"
            | "dbus-broker"
            | "dbus-broker-launch"
            | "pipewire"
            | "pipewire-pulse"
            | "wireplumber"
            | "gnome-keyring-daemon"
            | "ssh-agent"
            | "gpg-agent"
            | "dconf-service"
            | "polkitd"
            | "greetd"
            | "cage"
            | "xwayland"
            | "bash"
            | "zsh"
            | "sh"
            | "fish"
            | "sudo"
            | "su"
            | "sshd"
            | "login"
            | "agetty"
    ) || exe_lower.starts_with("xdg-desktop-portal")
        || exe_lower.starts_with("xdg-document-portal")
        || exe_lower.starts_with("xdg-permission-store")
        || exe_lower.starts_with("at-spi")
        || exe_lower.starts_with("gvfs")
        || exe_lower.starts_with("waydroid")
        || exe_lower.starts_with("lxc-")
        || exe_lower.starts_with("polkit-")
}

/// Linux kernel thread flag (`PF_KTHREAD` in field 9 of `/proc/<pid>/stat`, `#168`).
const PF_KTHREAD: u64 = 0x0020_0000;

/// Friendly display name and icon for NeoDesk's own system & desktop components (`#168`).
#[must_use]
pub fn friendly_neodesk_process(exe_lower: &str) -> Option<(&'static str, &'static str)> {
    match exe_lower {
        "neodesk-comp" => Some(("NeoDesk Window Manager", "computer-symbolic")),
        "neodesk-shell" => Some(("NeoDesk Desktop", "computer-symbolic")),
        "neodesk-bar" => Some(("NeoDesk Top Bar", "view-grid-symbolic")),
        "neodesk-explorer" => Some(("NeoDesk File Explorer", "system-file-manager")),
        "neodesk-indexer" => Some(("NeoDesk Search Indexer", "system-search-symbolic")),
        "neodesk-greeter" => Some(("NeoDesk Sign-In Screen", "system-lock-screen-symbolic")),
        "neodesk-lock" => Some(("NeoDesk Lock Screen", "system-lock-screen-symbolic")),
        "neodesk-helper" => Some(("NeoDesk System Helper", "applications-system-symbolic")),
        "neodesk-compat" => Some(("NeoDesk App Support", "applications-system-symbolic")),
        "neodesk-store" => Some(("NeoDesk App Store", "system-software-install")),
        "neodesk-terminal" => Some(("NeoDesk Terminal", "utilities-terminal")),
        "neodesk-notes" => Some(("NeoDesk Notes", "accessories-text-editor")),
        "neodesk-edit" => Some(("NeoDesk Text Editor", "accessories-text-editor")),
        "neodesk-view" => Some(("NeoDesk Image Viewer", "image-x-generic")),
        "neodesk-player" => Some(("NeoDesk Media Player", "multimedia-player")),
        "neodesk-camera" => Some(("NeoDesk Camera", "camera-photo")),
        "neodesk-calculator" => Some(("NeoDesk Calculator", "accessories-calculator")),
        "neodesk-setup" => Some(("NeoDesk Setup", "preferences-system-symbolic")),
        "neodesk-installer" => Some(("NeoDesk Installer", "system-software-install")),
        _ => None,
    }
}

/// Whether a process is essential to the OS or active NeoDesk desktop session and must not offer End task / Kill (`#131`, `#168`).
#[must_use]
pub fn is_protected_process(pid: i32, self_pid: i32, exe_lower: &str) -> bool {
    is_protected_pid(pid, self_pid)
        || matches!(
            exe_lower,
            "systemd"
                | "(sd-pam)"
                | "neodesk-comp"
                | "neodesk-shell"
                | "neodesk-bar"
                | "dbus-daemon"
                | "dbus-broker"
                | "dbus-broker-launch"
                | "greetd"
                | "cage"
        )
}

/// Live compositor window ownership snapshot for classifying Apps vs Background Processes (`#131`).
#[derive(Debug, Default)]
struct CompositorWindows {
    /// True when the compositor returned authoritative per-window PIDs (`neodesk-comp`).
    has_pids: bool,
    /// PIDs currently owning at least one mapped window.
    pids: HashSet<i32>,
    /// Mapped window `wm_class` (lowercase) by owning PID for `.desktop` display-name/icon lookup.
    class_by_pid: HashMap<i32, String>,
    /// Fallback window classes when running under a legacy compositor without `WireWindow.pid`.
    classes: HashSet<String>,
}

fn live_compositor_windows(proc_root: &Path) -> CompositorWindows {
    if proc_root != Path::new("/proc") {
        return CompositorWindows::default();
    }
    if let Some(comp) = neodesk_core::compositor::neodesk::NeoDeskComp::from_env()
        && let Ok(wins) = comp.wire_windows()
    {
        let mut out = CompositorWindows { has_pids: true, ..CompositorWindows::default() };
        for w in wins {
            let low = w.wm_class.trim().to_ascii_lowercase();
            if let Some(pid_u32) = w.pid
                && let Ok(pid) = i32::try_from(pid_u32)
            {
                out.pids.insert(pid);
                if !low.is_empty() {
                    out.class_by_pid.entry(pid).or_insert_with(|| low.clone());
                }
            }
            if !low.is_empty() {
                if let Some(last) = low.rsplit('.').next()
                    && !last.is_empty()
                {
                    out.classes.insert(last.to_owned());
                }
                out.classes.insert(low);
            }
        }
        return out;
    }
    let backend = neodesk_core::compositor::active_backend();
    let Ok(wins) = backend.windows() else {
        return CompositorWindows::default();
    };
    let mut out = CompositorWindows::default();
    for w in wins {
        for raw in [&w.wm_class, &w.initial_class] {
            let low = raw.trim().to_ascii_lowercase();
            if !low.is_empty() {
                if let Some(last) = low.rsplit('.').next()
                    && !last.is_empty()
                {
                    out.classes.insert(last.to_owned());
                }
                out.classes.insert(low);
            }
        }
    }
    out
}

/// True when `neodesk-compat` is running as a headless background helper/bridge or app launcher wrapper
/// rather than the interactive Games & Windows Apps Hub window (`#131`).
fn is_compat_background_invocation(exe_lower: &str, raw_cmdline: &[u8]) -> bool {
    if exe_lower != "neodesk-compat" {
        return false;
    }
    let args: Vec<String> = raw_cmdline
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).trim().to_owned())
        .collect();
    args.iter().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--vr-bridge"
                | "--ble-bridge"
                | "--watch-android"
                | "--usbmux-bridge"
                | "--launch"
                | "launch"
                | "--launch-in"
                | "--launch-android"
                | "--sync-android"
                | "--prune-orphans"
                | "--warm-base-prefix"
        )
    })
}

fn classify_is_app(
    is_user_proc: bool,
    is_win_helper: bool,
    protected: bool,
    exe_lower: &str,
    pid: i32,
    comp_wins: &CompositorWindows,
) -> bool {
    if !is_user_proc || is_win_helper || protected || is_background_daemon_exe(exe_lower) {
        return false;
    }
    if comp_wins.has_pids {
        // Authoritative compositor window ownership: ONLY processes owning an open window appear under Apps (#131).
        comp_wins.pids.contains(&pid)
    } else if !comp_wins.classes.is_empty() {
        comp_wins.classes.contains(exe_lower)
    } else {
        // Non-compositor / unit-test /proc snapshot fallback.
        Path::new(exe_lower).extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }
}

impl Collector {
    /// Create a collector reading from custom root directories (useful for tests).
    #[must_use]
    pub fn new(proc_root: PathBuf, sys_root: PathBuf, passwd_path: &Path) -> Self {
        let passwd = fs::read_to_string(passwd_path).map_or_default(|s| parse_passwd_map(&s));
        let cpu_model = fs::read_to_string(proc_root.join("cpuinfo"))
            .ok()
            .and_then(|s| parse_cpu_model(&s))
            .unwrap_or_else(|| "CPU".to_owned());
        let desktop_index = if proc_root == Path::new("/proc") { build_desktop_exe_index() } else { HashMap::new() };
        Self {
            proc_root,
            sys_root,
            passwd,
            desktop_index,
            cpu_model,
            current_uid: nix::unistd::getuid().as_raw(),
            prev_cpu: None,
            prev_cores: Vec::new(),
            prev_disk: None,
            prev_net: None,
            prev_proc_jiffies: HashMap::new(),
            prev_at: None,
            history: History::default(),
        }
    }

    /// Collect one fresh system snapshot and append it to `self.history`.
    #[allow(clippy::cast_precision_loss)]
    pub fn sample(&mut self) -> SystemSnapshot {
        let now = Instant::now();
        let elapsed_s = self.prev_at.map_or(1.0, |t| now.duration_since(t).as_secs_f64().max(0.1));

        let stat_text = fs::read_to_string(self.proc_root.join("stat")).unwrap_or_default();
        let (cpu_raw, cores_raw) = parse_proc_stat(&stat_text);
        let cpu_pct = self.prev_cpu.map_or(0.0, |prev| cpu_raw.pct_since(prev));
        let cpu_total_delta = self.prev_cpu.map_or(0, |prev| cpu_raw.total.saturating_sub(prev.total));
        let per_core_pct: Vec<f64> = cores_raw
            .iter()
            .enumerate()
            .map(|(i, cur)| self.prev_cores.get(i).map_or(0.0, |prev| cur.pct_since(*prev)))
            .collect();

        let mem_text = fs::read_to_string(self.proc_root.join("meminfo")).unwrap_or_default();
        let memory = parse_meminfo(&mem_text);

        let disk_text = fs::read_to_string(self.proc_root.join("diskstats")).unwrap_or_default();
        let disk_raw = parse_diskstats(&disk_text);
        let (disk_read_bps, disk_write_bps) = self.prev_disk.map_or((0.0, 0.0), |prev| {
            (
                disk_raw.read_bytes.saturating_sub(prev.read_bytes) as f64 / elapsed_s,
                disk_raw.write_bytes.saturating_sub(prev.write_bytes) as f64 / elapsed_s,
            )
        });

        let net_text = fs::read_to_string(self.proc_root.join("net/dev")).unwrap_or_default();
        let net_raw = parse_net_dev(&net_text);
        let (net_recv_bps, net_send_bps) = self.prev_net.map_or((0.0, 0.0), |prev| {
            (
                net_raw.rx_bytes.saturating_sub(prev.rx_bytes) as f64 / elapsed_s,
                net_raw.tx_bytes.saturating_sub(prev.tx_bytes) as f64 / elapsed_s,
            )
        });

        let uptime_secs =
            fs::read_to_string(self.proc_root.join("uptime")).ok().and_then(|s| parse_uptime_secs(&s)).unwrap_or(0);
        let cpu_freq_mhz = read_cpu_freq_mhz(&self.sys_root);
        let gpu = read_gpu_info(&self.sys_root);
        let (processes, next_jiffies, total_threads) = self.read_processes(cpu_total_delta, cores_raw.len().max(1));
        let users = aggregate_users(&processes);

        self.prev_cpu = Some(cpu_raw);
        self.prev_cores = cores_raw;
        self.prev_disk = Some(disk_raw);
        self.prev_net = Some(net_raw);
        self.prev_proc_jiffies = next_jiffies;
        self.prev_at = Some(now);

        let snap = SystemSnapshot {
            cpu_model: self.cpu_model.clone(),
            cpu_freq_mhz,
            cpu_pct,
            per_core_pct,
            total_threads,
            uptime_secs,
            memory,
            disk_read_bps,
            disk_write_bps,
            net_rx_bps: net_recv_bps,
            net_tx_bps: net_send_bps,
            gpu,
            processes,
            users,
        };
        self.history.record(&snap);
        snap
    }

    #[allow(clippy::cast_precision_loss)]
    fn read_processes(&self, cpu_total_delta: u64, num_cores: usize) -> (Vec<ProcessInfo>, HashMap<i32, u64>, u32) {
        let page_bytes = page_size_bytes();
        let self_pid = i32::try_from(std::process::id()).unwrap_or(0);
        let comp_wins = live_compositor_windows(&self.proc_root);
        let mut procs = Vec::new();
        let mut next_jiffies = HashMap::new();
        let mut total_threads = 0_u32;
        let Ok(entries) = fs::read_dir(&self.proc_root) else {
            return (procs, next_jiffies, 0);
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let Ok(pid) = name.parse::<i32>() else { continue };
            let dir = entry.path();
            let Ok(stat_str) = fs::read_to_string(dir.join("stat")) else { continue };
            let Some(parsed) = parse_proc_pid_stat(&stat_str, page_bytes) else { continue };
            let uid = fs::read_to_string(dir.join("status")).ok().and_then(|s| parse_proc_uid(&s)).unwrap_or(0);
            let raw_cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
            let cmdline = {
                let formatted = format_cmdline(&raw_cmdline);
                if formatted.is_empty() { parsed.name.clone() } else { formatted }
            };
            let cpu_pct = if cpu_total_delta > 0 {
                self.prev_proc_jiffies.get(&pid).map_or(0.0, |prev| {
                    let dj = parsed.jiffies.saturating_sub(*prev);
                    // Scale across all cores so total sums to ~100%, matching Windows Task Manager.
                    ((dj as f64 / cpu_total_delta as f64) * 100.0).clamp(0.0, 100.0 * num_cores as f64)
                })
            } else {
                0.0
            };
            let user = self.passwd.get(&uid).cloned().unwrap_or_else(|| uid.to_string());
            let full_exe = extract_full_process_name_from_raw(&parsed.name, &raw_cmdline);
            let exe_lower = full_exe.to_ascii_lowercase();
            let is_win_helper = is_windows_helper_exe(&exe_lower);
            let is_compat_bg = is_compat_background_invocation(&exe_lower, &raw_cmdline);
            // Only processes owned by the current user (and not kernel threads or essential session
            // daemons) may offer End task / Kill buttons (#131, #168).
            let protected =
                is_protected_process(pid, self_pid, &exe_lower) || uid != self.current_uid || parsed.is_kthread;
            let win_class_key = comp_wins.class_by_pid.get(&pid).map(String::as_str);
            let desktop_hit = if is_win_helper || is_compat_bg || parsed.is_kthread {
                None
            } else {
                self.desktop_index.get(&exe_lower).or_else(|| win_class_key.and_then(|cls| self.desktop_index.get(cls)))
            };
            let (display_name, icon) = match desktop_hit {
                Some((label, ico)) => (label.clone(), ico.clone()),
                None => match friendly_neodesk_process(&exe_lower) {
                    Some((friendly, ico)) => (friendly.to_owned(), Some(ico.to_owned())),
                    None => (full_exe, None),
                },
            };
            let is_user_proc =
                uid == self.current_uid && !parsed.is_kthread && parsed.rss_bytes > 0 && !cmdline.starts_with('[');
            let is_app =
                !is_compat_bg && classify_is_app(is_user_proc, is_win_helper, protected, &exe_lower, pid, &comp_wins);
            let group_key = if parsed.is_kthread {
                Some("System".to_owned())
            } else if is_win_helper {
                Some("Windows app support".to_owned())
            } else {
                None
            };
            total_threads = total_threads.saturating_add(parsed.threads);
            next_jiffies.insert(pid, parsed.jiffies);
            procs.push(ProcessInfo {
                pid,
                ppid: parsed.ppid,
                name: display_name,
                cmdline,
                icon,
                user,
                uid,
                state: parsed.state,
                cpu_pct,
                rss_bytes: parsed.rss_bytes,
                vsize_bytes: parsed.vsize_bytes,
                threads: parsed.threads,
                nice: parsed.nice,
                raw_jiffies: parsed.jiffies,
                is_app,
                protected,
                group_key,
            });
        }
        (procs, next_jiffies, total_threads)
    }
}

// Pure parsers --------------------------------------------------------------------------------------------------------

/// Parse total and per-core CPU counters from `/proc/stat`.
#[must_use]
pub fn parse_proc_stat(text: &str) -> (CpuRaw, Vec<CpuRaw>) {
    let mut total = CpuRaw::default();
    let mut cores = Vec::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(label) = parts.next() else { continue };
        if !label.starts_with("cpu") {
            continue;
        }
        let nums: Vec<u64> = parts.filter_map(|p| p.parse::<u64>().ok()).collect();
        if nums.len() < 4 {
            continue;
        }
        let idle = nums[3].saturating_add(nums.get(4).copied().unwrap_or(0));
        let sum: u64 = nums.iter().copied().fold(0_u64, u64::saturating_add);
        let raw = CpuRaw { busy: sum.saturating_sub(idle), total: sum };
        if label == "cpu" {
            total = raw;
        } else if label[3..].bytes().all(|b| b.is_ascii_digit()) {
            cores.push(raw);
        }
    }
    (total, cores)
}

/// Parse CPU model name from `/proc/cpuinfo`.
#[must_use]
pub fn parse_cpu_model(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((key, val)) = line.split_once(':')
            && matches!(key.trim(), "model name" | "Model" | "Hardware")
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Parse memory and swap statistics from `/proc/meminfo`.
#[must_use]
pub fn parse_meminfo(text: &str) -> MemoryInfo {
    let mut map: HashMap<&str, u64> = HashMap::new();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        let kb = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        map.insert(key.trim(), kb.saturating_mul(1024));
    }
    let total = map.get("MemTotal").copied().unwrap_or(0);
    let free = map.get("MemFree").copied().unwrap_or(0);
    let buffers = map.get("Buffers").copied().unwrap_or(0);
    let cached = map.get("Cached").copied().unwrap_or(0);
    let sreclaim = map.get("SReclaimable").copied().unwrap_or(0);
    let available =
        map.get("MemAvailable").copied().unwrap_or_else(|| free.saturating_add(buffers).saturating_add(cached));
    let used = total.saturating_sub(available);
    let swap_total = map.get("SwapTotal").copied().unwrap_or(0);
    let swap_free = map.get("SwapFree").copied().unwrap_or(0);
    MemoryInfo {
        total,
        available,
        used,
        cached: buffers.saturating_add(cached).saturating_add(sreclaim),
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
    }
}

/// Parse aggregate disk read/write bytes from `/proc/diskstats` (whole physical disks, skipping partitions & loop).
#[must_use]
pub fn parse_diskstats(text: &str) -> DiskRaw {
    let mut read_sectors = 0_u64;
    let mut write_sectors = 0_u64;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 10 {
            continue;
        }
        let dev = parts[2];
        if !is_whole_disk(dev) {
            continue;
        }
        read_sectors = read_sectors.saturating_add(parts[5].parse::<u64>().unwrap_or(0));
        write_sectors = write_sectors.saturating_add(parts[9].parse::<u64>().unwrap_or(0));
    }
    DiskRaw {
        read_bytes: read_sectors.saturating_mul(DISK_SECTOR_BYTES),
        write_bytes: write_sectors.saturating_mul(DISK_SECTOR_BYTES),
    }
}

fn is_whole_disk(dev: &str) -> bool {
    if dev.starts_with("loop") || dev.starts_with("ram") || dev.starts_with("dm-") || dev.starts_with("zram") {
        return false;
    }
    if dev.starts_with("nvme") || dev.starts_with("mmcblk") {
        return !dev.contains('p')
            || dev.rsplit_once('p').is_some_and(|(_, tail)| !tail.bytes().all(|b| b.is_ascii_digit()));
    }
    if dev.starts_with("sd") || dev.starts_with("vd") || dev.starts_with("hd") {
        return !dev.bytes().last().is_some_and(|b| b.is_ascii_digit());
    }
    false
}

/// Parse aggregate network RX/TX bytes from `/proc/net/dev` (excluding `lo`).
#[must_use]
pub fn parse_net_dev(text: &str) -> NetRaw {
    let mut rx = 0_u64;
    let mut tx = 0_u64;
    for line in text.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else { continue };
        if iface.trim() == "lo" {
            continue;
        }
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() < 9 {
            continue;
        }
        rx = rx.saturating_add(parts[0].parse::<u64>().unwrap_or(0));
        tx = tx.saturating_add(parts[8].parse::<u64>().unwrap_or(0));
    }
    NetRaw { rx_bytes: rx, tx_bytes: tx }
}

/// Parse integer uptime seconds from `/proc/uptime`.
#[must_use]
pub fn parse_uptime_secs(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    let whole = first.split('.').next()?;
    whole.parse::<u64>().ok()
}

/// Parsed fields of `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PidStat {
    /// Process short name inside `(...)`.
    pub name: String,
    /// Kernel state character.
    pub state: char,
    /// Parent PID.
    pub ppid: i32,
    /// `utime + stime` jiffies.
    pub jiffies: u64,
    /// Nice value.
    pub nice: i32,
    /// Thread count.
    pub threads: u32,
    /// Virtual memory size in bytes.
    pub vsize_bytes: u64,
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// True when kernel `PF_KTHREAD` (`0x0020_0000`) is set in `/proc/<pid>/stat` field 9 (`#168`).
    pub is_kthread: bool,
}

/// Parse `/proc/<pid>/stat` safely even when `comm` contains spaces or parentheses.
#[must_use]
pub fn parse_proc_pid_stat(text: &str, page_bytes: u64) -> Option<PidStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = text[open + 1..close].to_owned();
    let fields: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // fields[0] = state (field 3), [1] = ppid (4), [6] = flags (9), [11] = utime (14),
    // [12] = stime (15), [16] = nice (19), [17] = num_threads (20), [20] = vsize (23), [21] = rss (24)
    if fields.len() < 22 {
        return None;
    }
    let state = fields[0].chars().next().unwrap_or('?');
    let ppid = fields[1].parse::<i32>().ok()?;
    let flags = fields[6].parse::<u64>().unwrap_or(0);
    let utime = fields[11].parse::<u64>().ok()?;
    let stime = fields[12].parse::<u64>().ok()?;
    let nice = fields[16].parse::<i32>().unwrap_or(0);
    let threads = fields[17].parse::<u32>().unwrap_or(1);
    let vsize_bytes = fields[20].parse::<u64>().unwrap_or(0);
    let rss_pages = fields[21].parse::<i64>().unwrap_or(0).max(0).cast_unsigned();
    Some(PidStat {
        name,
        state,
        ppid,
        jiffies: utime.saturating_add(stime),
        nice,
        threads,
        vsize_bytes,
        rss_bytes: rss_pages.saturating_mul(page_bytes),
        is_kthread: (flags & PF_KTHREAD) != 0,
    })
}

/// Parse effective UID from `/proc/<pid>/status`.
#[must_use]
pub fn parse_proc_uid(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

/// Parse `UID -> username` map from `/etc/passwd`.
#[must_use]
pub fn parse_passwd_map(text: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split(':');
        let Some(name) = cols.next() else { continue };
        let _pw = cols.next();
        let Some(uid_str) = cols.next() else { continue };
        if let Ok(uid) = uid_str.parse::<u32>() {
            map.insert(uid, name.to_owned());
        }
    }
    map
}

fn format_cmdline(raw: &[u8]) -> String {
    let parts: Vec<String> =
        raw.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    parts.join(" ")
}

fn read_cpu_freq_mhz(sys_root: &Path) -> u64 {
    let path = sys_root.join("devices/system/cpu/cpu0/cpufreq/scaling_cur_freq");
    fs::read_to_string(path).ok().and_then(|s| s.trim().parse::<u64>().ok()).map_or(0, |khz| khz / 1000)
}

fn read_gpu_info(sys_root: &Path) -> GpuInfo {
    let drm = sys_root.join("class/drm");
    let Ok(entries) = fs::read_dir(drm) else { return GpuInfo::default() };
    let mut cards: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .collect();
    cards.sort();
    for card in cards {
        let dev = card.join("device");
        let busy_path = dev.join("gpu_busy_percent");
        let vram_total_path = dev.join("mem_info_vram_total");
        let vram_used_path = dev.join("mem_info_vram_used");
        let busy = fs::read_to_string(&busy_path).ok().and_then(|s| s.trim().parse::<f64>().ok());
        let vram_total =
            fs::read_to_string(&vram_total_path).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        let vram_used =
            fs::read_to_string(&vram_used_path).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        if busy.is_some() || vram_total > 0 {
            let driver = fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "drm".to_owned());
            let card_name = card.file_name().map_or_else(|| "card0".to_owned(), |n| n.to_string_lossy().into_owned());
            return GpuInfo {
                available: true,
                name: format!("{card_name} \u{00b7} {driver}"),
                busy_pct: busy.unwrap_or(0.0).clamp(0.0, 100.0),
                vram_used,
                vram_total,
            };
        }
    }
    GpuInfo::default()
}

fn aggregate_users(processes: &[ProcessInfo]) -> Vec<UserSummary> {
    let mut map: HashMap<u32, UserSummary> = HashMap::new();
    for p in processes {
        let entry = map.entry(p.uid).or_insert_with(|| UserSummary {
            user: p.user.clone(),
            uid: p.uid,
            processes: 0,
            cpu_pct: 0.0,
            rss_bytes: 0,
        });
        entry.processes += 1;
        entry.cpu_pct += p.cpu_pct;
        entry.rss_bytes = entry.rss_bytes.saturating_add(p.rss_bytes);
    }
    let mut users: Vec<UserSummary> = map.into_values().collect();
    users.sort_by(|a, b| b.rss_bytes.cmp(&a.rss_bytes).then_with(|| a.user.cmp(&b.user)));
    users
}

fn page_size_bytes() -> u64 {
    sysconf(SysconfVar::PAGE_SIZE)
        .ok()
        .flatten()
        .and_then(|v| u64::try_from(v).ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_PAGE_BYTES)
}

/// Clock ticks per second (exposed for documentation/diagnostics).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn clk_tck() -> f64 {
    sysconf(SysconfVar::CLK_TCK).ok().flatten().filter(|v| *v > 0).map_or(DEFAULT_CLK_TCK, |v| v as f64)
}

// Process control -----------------------------------------------------------------------------------------------------

/// Whether `pid` is protected from signals (`pid <= 1` or the current process `self_pid`).
#[must_use]
pub const fn is_protected_pid(pid: i32, self_pid: i32) -> bool {
    pid <= 1 || pid == self_pid
}

/// Send `SIGTERM` or `SIGKILL` to `pid`, refusing PID <= 1, NeoDesk's own warm-shell PID, and core session processes.
///
/// # Errors
/// PID is protected or the OS refused the signal (e.g. `EPERM` or `ESRCH`).
pub fn signal_process(pid: i32, sig: Signal) -> Result<(), String> {
    let self_pid = i32::try_from(std::process::id()).unwrap_or(0);
    if is_protected_pid(pid, self_pid) {
        return Err(format!("refusing to signal protected PID {pid}"));
    }
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let raw_cmd = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let exe_lower = extract_full_process_name_from_raw(comm.trim(), &raw_cmd).to_ascii_lowercase();
    if is_protected_process(pid, self_pid, &exe_lower) {
        return Err(format!("refusing to end protected desktop process '{exe_lower}' (PID {pid})"));
    }
    kill(Pid::from_raw(pid), sig).map_err(|err| format!("could not signal PID {pid}: {err}"))
}

/// Adjust a process's scheduling nice value (`-20..=19`), refusing PID <= 1.
///
/// # Errors
/// PID is protected or `renice` failed (raising priority requires privileges).
pub fn renice_process(pid: i32, nice: i32) -> Result<(), String> {
    if pid <= 1 {
        return Err(format!("refusing to renice protected PID {pid}"));
    }
    let clamped = nice.clamp(-20, 19);
    let out = Command::new(RENICE)
        .args(["-n", &clamped.to_string(), "-p", &pid.to_string()])
        .output()
        .map_err(|err| format!("could not run renice: {err}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if msg.is_empty() { format!("renice exited with {}", out.status) } else { msg })
    }
}

// Startup apps (XDG autostart) ----------------------------------------------------------------------------------------

/// List merged XDG autostart apps from `/etc/xdg/autostart` and `$XDG_CONFIG_HOME/autostart`.
#[must_use]
pub fn list_startup_apps(system_dir: &Path, user_dir: &Path) -> Vec<StartupApp> {
    let mut by_id: HashMap<String, StartupApp> = HashMap::new();
    for dir in [system_dir, user_dir] {
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else { continue };
            let Ok(text) = fs::read_to_string(&path) else { continue };
            if let Some(app) = parse_desktop_autostart(&id, &text, &path) {
                by_id.insert(id, app);
            }
        }
    }
    let mut apps: Vec<StartupApp> = by_id.into_values().collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// Parse one XDG autostart `.desktop` file.
#[must_use]
pub fn parse_desktop_autostart(id: &str, text: &str, source_path: &Path) -> Option<StartupApp> {
    let mut in_entry = false;
    let mut name = String::new();
    let mut command = String::new();
    let mut comment = String::new();
    let mut hidden = false;
    let mut x_enabled = true;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" if name.is_empty() => v.trim().clone_into(&mut name),
            "Exec" => v.trim().clone_into(&mut command),
            "Comment" if comment.is_empty() => v.trim().clone_into(&mut comment),
            "Hidden" => hidden = v.trim().eq_ignore_ascii_case("true"),
            "X-GNOME-Autostart-enabled" => x_enabled = !v.trim().eq_ignore_ascii_case("false"),
            _ => {}
        }
    }
    if name.is_empty() && command.is_empty() {
        return None;
    }
    if name.is_empty() {
        id.trim_end_matches(".desktop").clone_into(&mut name);
    }
    Some(StartupApp {
        id: id.to_owned(),
        name,
        command,
        comment,
        enabled: !hidden && x_enabled,
        source_path: source_path.to_path_buf(),
    })
}

/// Enable or disable an XDG autostart app by writing a per-user override in `user_dir`.
///
/// # Errors
/// The file name is invalid or the override could not be written.
pub fn set_startup_enabled(user_dir: &Path, app: &StartupApp, enabled: bool) -> Result<(), String> {
    if app.id.contains('/') || app.id.contains("..") || !app.id.ends_with(".desktop") {
        return Err(format!("invalid autostart desktop id: {}", app.id));
    }
    fs::create_dir_all(user_dir).map_err(|err| format!("{}: {err}", user_dir.display()))?;
    let target = user_dir.join(&app.id);
    let base = fs::read_to_string(&target)
        .or_else(|_| fs::read_to_string(&app.source_path))
        .unwrap_or_else(|_| format!("[Desktop Entry]\nType=Application\nName={}\nExec={}\n", app.name, app.command));
    let mut out = Vec::new();
    let mut in_entry = false;
    let mut saw_entry = false;
    for line in base.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_entry {
                out.push(format!("Hidden={}", if enabled { "false" } else { "true" }));
                out.push(format!("X-GNOME-Autostart-enabled={}", if enabled { "true" } else { "false" }));
            }
            in_entry = trimmed == "[Desktop Entry]";
            saw_entry |= in_entry;
            out.push(line.to_owned());
            continue;
        }
        if in_entry
            && let Some((k, _)) = trimmed.split_once('=')
            && matches!(k.trim(), "Hidden" | "X-GNOME-Autostart-enabled")
        {
            continue;
        }
        out.push(line.to_owned());
    }
    if !saw_entry {
        out.push("[Desktop Entry]".to_owned());
        in_entry = true;
    }
    if in_entry {
        out.push(format!("Hidden={}", if enabled { "false" } else { "true" }));
        out.push(format!("X-GNOME-Autostart-enabled={}", if enabled { "true" } else { "false" }));
    }
    let body = format!("{}\n", out.join("\n"));
    fs::write(&target, body).map_err(|err| format!("{}: {err}", target.display()))
}

// Systemd services ----------------------------------------------------------------------------------------------------

/// Validate a systemd `.service` unit name before invoking `systemctl` or `neodesk-helper`.
#[must_use]
pub fn valid_service_unit(unit: &str) -> bool {
    if unit.is_empty() || unit.len() > MAX_UNIT_LEN || !unit.ends_with(".service") || unit.contains("..") {
        return false;
    }
    let mut chars = unit.chars();
    let Some(first) = chars.next() else { return false };
    first.is_ascii_alphanumeric() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
}

/// Decode systemd `\xHH` hex escapes in a unit name into UTF-8 text.
#[must_use]
pub fn unescape_systemd_unit(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1] == b'x'
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 2]), hex_nibble(bytes[i + 3]))
        {
            out.push((hi << 4) | lo);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn looks_like_reverse_dns(s: &str) -> bool {
    let mut parts = s.split('.');
    let Some(first) = parts.next() else { return false };
    let Some(second) = parts.next() else { return false };
    let has_third = parts.next().is_some();
    has_third
        && matches!(first, "org" | "com" | "net" | "io" | "dev" | "app" | "me" | "de" | "uk" | "eu" | "xyz")
        && !second.is_empty()
        && !s.contains(char::is_whitespace)
}

fn split_camel_and_separators(raw: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = raw.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if matches!(ch, '-' | '_' | '.' | '/') {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if ch.is_ascii_uppercase() && !cur.is_empty() {
            let prev_lower = chars.get(idx.wrapping_sub(1)).is_some_and(char::is_ascii_lowercase);
            let next_lower = chars.get(idx + 1).is_some_and(char::is_ascii_lowercase);
            if prev_lower || next_lower {
                words.push(std::mem::take(&mut cur));
            }
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
        .into_iter()
        .map(|w| match w.to_ascii_lowercase().as_str() {
            "gnome" => "GNOME".to_owned(),
            "kde" => "KDE".to_owned(),
            "dbus" => "D-Bus".to_owned(),
            "xdg" => "XDG".to_owned(),
            "gvfs" => "GVFS".to_owned(),
            "cups" => "CUPS".to_owned(),
            "ssh" => "SSH".to_owned(),
            "sshd" => "OpenSSH Server".to_owned(),
            "bluetooth" => "Bluetooth".to_owned(),
            "pipewire" => "PipeWire".to_owned(),
            "wireplumber" => "WirePlumber".to_owned(),
            "neodesk" => "NeoDesk".to_owned(),
            "atspi" | "a11y" => "Accessibility".to_owned(),
            "usb" => "USB".to_owned(),
            "ble" => "BLE".to_owned(),
            "vr" => "VR".to_owned(),
            "gpu" => "GPU".to_owned(),
            "cpu" => "CPU".to_owned(),
            "pkcs11" => "PKCS#11".to_owned(),
            "wpa" => "WPA".to_owned(),
            "dhcp" => "DHCP".to_owned(),
            "dns" => "DNS".to_owned(),
            "vpn" => "VPN".to_owned(),
            "avahi" => "Avahi".to_owned(),
            _ => {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) if w.chars().all(|c| !c.is_ascii_uppercase()) => {
                        format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                    }
                    _ => w,
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn humanize_reverse_dns(id: &str) -> String {
    match id {
        "org.a11y.atspi.Registry" => return "Accessibility Registry".to_owned(),
        "org.a11y.Bus" => return "Accessibility Bus".to_owned(),
        "org.freedesktop.portal.Desktop" => return "Desktop Portal".to_owned(),
        "org.freedesktop.portal.Documents" => return "Document Portal".to_owned(),
        "org.freedesktop.secrets" => return "Secret Storage Service".to_owned(),
        "org.freedesktop.Notifications" => return "Desktop Notifications".to_owned(),
        _ => {}
    }
    let last = id.rsplit('.').next().unwrap_or(id);
    let cleaned = split_camel_and_separators(last);
    if cleaned.is_empty() { id.to_owned() } else { cleaned }
}

/// Produce a human-readable service title from a systemd unit name and its `Description=`.
///
/// The raw `unit` remains available as technical detail on the secondary line.
#[must_use]
pub fn humanize_service_unit(unit: &str, description: &str) -> String {
    let desc = description.trim();
    if !desc.is_empty()
        && desc != unit
        && !desc.starts_with("dbus-:")
        && !desc.starts_with('/')
        && !desc.ends_with(".service")
    {
        if looks_like_reverse_dns(desc) {
            return humanize_reverse_dns(desc);
        }
        return desc.to_owned();
    }

    let stem = unit.strip_suffix(".service").unwrap_or(unit);
    let (base_raw, instance_raw) = stem.split_once('@').map_or((stem, None), |(b, i)| (b, Some(i)));
    let base = unescape_systemd_unit(base_raw);

    // Transient D-Bus-activated services: `dbus-:1.1008-org.a11y.atspi.Registry@0.service`
    if let Some(after_dbus) = base.strip_prefix("dbus-:")
        && let Some((_, bus_name)) = after_dbus.split_once('-')
        && !bus_name.is_empty()
    {
        return if looks_like_reverse_dns(bus_name) {
            humanize_reverse_dns(bus_name)
        } else {
            split_camel_and_separators(bus_name)
        };
    }

    // XDG autostart / app-scoped units: `app-gnome\x2dkeyring\x2dsecrets@autostart.service`
    if let Some(app_rest) = base.strip_prefix("app-") {
        let cleaned = if looks_like_reverse_dns(app_rest) {
            humanize_reverse_dns(app_rest)
        } else {
            split_camel_and_separators(app_rest)
        };
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    let title =
        if looks_like_reverse_dns(&base) { humanize_reverse_dns(&base) } else { split_camel_and_separators(&base) };
    if let Some(inst) = instance_raw {
        let inst_clean = unescape_systemd_unit(inst);
        if !inst_clean.is_empty() && inst_clean != "autostart" && !inst_clean.chars().all(|c| c.is_ascii_digit()) {
            return format!("{title} ({inst_clean})");
        }
    }
    if title.is_empty() { unit.to_owned() } else { title }
}

impl ServiceUnit {
    /// Human-readable title for the Services list.
    #[must_use]
    pub fn display_name(&self) -> String {
        humanize_service_unit(&self.unit, &self.description)
    }
}

/// Parse output of `systemctl list-units --type=service --all --no-pager --no-legend --plain`.
#[must_use]
pub fn parse_systemctl_units(stdout: &str, scope: ServiceScope) -> Vec<ServiceUnit> {
    let mut units = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(5, char::is_whitespace);
        let Some(unit) = parts.next() else { continue };
        let rest = trimmed[unit.len()..].trim_start();
        let mut rest_parts = rest.split_whitespace();
        let Some(load) = rest_parts.next() else { continue };
        let Some(active) = rest_parts.next() else { continue };
        let Some(sub) = rest_parts.next() else { continue };
        let desc: Vec<&str> = rest_parts.collect();
        if !unit.ends_with(".service") || load == "not-found" {
            continue;
        }
        // Skip dead leftover transient D-Bus activation units (`dbus-:1.<N>-...@0.service`).
        if unit.starts_with("dbus-:") && active == "inactive" {
            continue;
        }
        units.push(ServiceUnit {
            unit: unit.to_owned(),
            load: load.to_owned(),
            active: active.to_owned(),
            sub: sub.to_owned(),
            description: desc.join(" "),
            scope,
        });
    }
    units.sort_by(|a, b| {
        a.display_name().to_lowercase().cmp(&b.display_name().to_lowercase()).then_with(|| a.unit.cmp(&b.unit))
    });
    units
}

/// Query installed/active systemd `.service` units for `scope`.
#[must_use]
pub fn list_services(scope: ServiceScope) -> Vec<ServiceUnit> {
    let mut argv = vec![SYSTEMCTL.to_owned()];
    if scope == ServiceScope::User {
        argv.push("--user".to_owned());
    }
    argv.extend(
        ["list-units", "--type=service", "--all", "--no-pager", "--no-legend", "--plain"]
            .into_iter()
            .map(str::to_owned),
    );
    let Ok(out) = process::run(&argv, LIST_UNITS_TIMEOUT) else { return Vec::new() };
    parse_systemctl_units(&out.stdout, scope)
}

/// Start, stop, or restart a user or system systemd service.
///
/// User services run `systemctl --user`; system services run exclusively through `neodesk-helper service`.
///
/// # Errors
/// Invalid unit name, polkit cancellation, or `systemctl` failure.
pub fn control_service(scope: ServiceScope, action: ServiceAction, unit: &str) -> Result<String, String> {
    if !valid_service_unit(unit) {
        return Err(format!("invalid service unit: {unit}"));
    }
    match scope {
        ServiceScope::User => {
            let out = Command::new(SYSTEMCTL)
                .args(["--user", action.as_str(), "--", unit])
                .output()
                .map_err(|err| format!("could not run systemctl: {err}"))?;
            if out.status.success() {
                Ok(format!("{} {unit}", action.as_str()))
            } else {
                let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                Err(if msg.is_empty() { format!("systemctl exited with {}", out.status) } else { msg })
            }
        }
        ServiceScope::System => {
            let what = format!("could not {} {unit}", action.as_str());
            helper::ask(&["service", action.as_str(), unit], &what, &helper::run_status)
                .map(|()| format!("{} {unit}", action.as_str()))
                .map_err(|err| err.0)
        }
    }
}

// Human-readable formatting -------------------------------------------------------------------------------------------

/// Format a byte size cleanly (`B`, `KiB`, `MiB`, `GiB`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format a throughput rate in bytes/sec (`B/s`, `KB/s`, `MB/s`).
#[must_use]
pub fn format_rate(bps: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    if bps >= MB {
        format!("{:.1} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.0} KB/s", bps / KB)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

/// Format uptime seconds as `Dd HH:MM:SS` or `HH:MM:SS`.
#[must_use]
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let s = rem % 60;
    if days > 0 { format!("{days}d {hours:02}:{mins:02}:{s:02}") } else { format!("{hours:02}:{mins:02}:{s:02}") }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_and_cpu_deltas_compute_exact_percentages() {
        let s1 = "cpu  100 0 100 800 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\n";
        let s2 = "cpu  150 0 150 900 0 0 0 0\ncpu0 100 0 100 400 0 0 0 0\ncpu1 50 0 50 500 0 0 0 0\n";
        let (t1, c1) = parse_proc_stat(s1);
        let (t2, c2) = parse_proc_stat(s2);
        assert_eq!(c1.len(), 2);
        assert!((t2.pct_since(t1) - 50.0).abs() < 1e-6);
        assert!((c2[0].pct_since(c1[0]) - 100.0).abs() < 1e-6);
        assert!((c2[1].pct_since(c1[1]) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn meminfo_diskstats_netdev_and_pid_stat_parse_cleanly() {
        let mem = parse_meminfo(
            "MemTotal:       16384000 kB\nMemFree:         2000000 kB\nMemAvailable:    8192000 kB\nBuffers:          500000 kB\nCached:          4000000 kB\nSReclaimable:     500000 kB\nSwapTotal:       4096000 kB\nSwapFree:        3096000 kB\n",
        );
        assert_eq!(mem.total, 16_384_000 * 1024);
        assert_eq!(mem.used, 8_192_000 * 1024);
        assert!((mem.used_pct() - 50.0).abs() < 1e-6);
        assert_eq!(mem.swap_used, 1_000_000 * 1024);

        let disk = parse_diskstats(
            " 259 0 nvme0n1 10 0 100 0 20 0 200 0 0 0 0\n 259 1 nvme0n1p1 10 0 100 0 20 0 200 0 0 0 0\n 7 0 loop0 5 0 999 0 0 0 0 0 0 0 0\n",
        );
        assert_eq!(disk.read_bytes, 100 * 512);
        assert_eq!(disk.write_bytes, 200 * 512);

        let net = parse_net_dev(
            "Inter-|   Receive\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets\n    lo: 9999 10 0 0 0 0 0 0 9999 10\n wlan0: 4096 10 0 0 0 0 0 0 2048 8\n",
        );
        assert_eq!((net.rx_bytes, net.tx_bytes), (4096, 2048));

        let stat = parse_proc_pid_stat(
            "1234 (Web Content (1)) S 100 100 100 0 -1 0 0 0 0 0 40 10 0 0 20 -5 8 0 100 1048576 256 0",
            4096,
        )
        .unwrap();
        assert_eq!(stat.name, "Web Content (1)");
        assert_eq!((stat.state, stat.ppid, stat.jiffies, stat.nice, stat.threads), ('S', 100, 50, -5, 8));
        assert_eq!(stat.rss_bytes, 256 * 4096);
        assert!(!stat.is_kthread);

        // Kernel thread detection via PF_KTHREAD (0x00200000 = 2097152) in field 9 (#168).
        let kstat =
            parse_proc_pid_stat("2 (kthreadd) S 0 0 0 0 -1 2129984 0 0 0 0 0 0 0 0 20 0 1 0 1 0 0 0", 4096).unwrap();
        assert!(kstat.is_kthread);
        assert_eq!(friendly_neodesk_process("neodesk-comp").map(|(n, _)| n), Some("NeoDesk Window Manager"));
        assert_eq!(friendly_neodesk_process("neodesk-shell").map(|(n, _)| n), Some("NeoDesk Desktop"));
    }

    #[test]
    fn startup_apps_override_user_dir_without_modifying_system_dir() {
        let dir = tempfile::tempdir().unwrap();
        let sys_dir = dir.path().join("sys");
        let user_dir = dir.path().join("user");
        fs::create_dir_all(&sys_dir).unwrap();
        let sys_file = sys_dir.join("demo.desktop");
        fs::write(&sys_file, "[Desktop Entry]\nType=Application\nName=Demo App\nExec=/usr/bin/demo\nComment=Test\n")
            .unwrap();

        let list = list_startup_apps(&sys_dir, &user_dir);
        assert_eq!(list.len(), 1);
        assert!(list[0].enabled);

        set_startup_enabled(&user_dir, &list[0], false).unwrap();
        assert!(sys_file.read_to_string_lossy().contains("Name=Demo App"));
        assert!(user_dir.join("demo.desktop").read_to_string_lossy().contains("Hidden=true"));
        let list_after = list_startup_apps(&sys_dir, &user_dir);
        assert!(!list_after[0].enabled);

        set_startup_enabled(&user_dir, &list_after[0], true).unwrap();
        assert!(user_dir.join("demo.desktop").read_to_string_lossy().contains("Hidden=false"));
        assert!(list_startup_apps(&sys_dir, &user_dir)[0].enabled);
    }

    trait ReadLossy {
        fn read_to_string_lossy(&self) -> String;
    }
    impl ReadLossy for PathBuf {
        fn read_to_string_lossy(&self) -> String {
            fs::read_to_string(self).unwrap()
        }
    }

    #[test]
    fn systemctl_parser_and_unit_validator_and_pid_guards_work() {
        let out = "bluetooth.service loaded active running Bluetooth service\n\
                   cups.service loaded inactive dead CUPS Scheduler\n\
                   auto-cpufreq.service not-found inactive dead auto-cpufreq.service\n\
                   dbus-:1.1008-org.a11y.atspi.Registry@0.service loaded inactive dead dbus-:1.1008-org.a11y.atspi.Registry@0.service\n\
                   dbus-:1.21-org.a11y.atspi.Registry@0.service loaded active running dbus-:1.21-org.a11y.atspi.Registry@0.service\n\
                   app-gnome\\x2dkeyring\\x2dsecrets@autostart.service loaded inactive dead Secret Storage Service\n\
                   dbus.socket loaded active listening D-Bus Socket\n";
        let units = parse_systemctl_units(out, ServiceScope::System);
        assert_eq!(units.len(), 4);
        assert_eq!(units[0].display_name(), "Accessibility Registry");
        assert_eq!(units[0].unit, "dbus-:1.21-org.a11y.atspi.Registry@0.service");
        assert_eq!(units[1].display_name(), "Bluetooth service");
        assert_eq!(units[1].unit, "bluetooth.service");
        assert_eq!(units[2].display_name(), "CUPS Scheduler");
        assert_eq!(units[3].display_name(), "Secret Storage Service");
        assert_eq!(units[3].unit, r"app-gnome\x2dkeyring\x2dsecrets@autostart.service");

        assert_eq!(unescape_systemd_unit(r"app-gnome\x2dkeyring\x2dsecrets"), "app-gnome-keyring-secrets");
        assert_eq!(
            humanize_service_unit(r"app-gnome\x2dkeyring\x2dsecrets@autostart.service", ""),
            "GNOME Keyring Secrets"
        );
        assert_eq!(
            humanize_service_unit("app-StreamController@autostart.service", "com.core447.StreamController"),
            "Stream Controller"
        );
        assert_eq!(humanize_service_unit("wpa_supplicant@wlan0.service", ""), "WPA Supplicant (wlan0)");

        assert!(valid_service_unit("bluetooth.service"));
        assert!(valid_service_unit("getty@tty1.service"));
        assert!(!valid_service_unit("../evil.service"));
        assert!(!valid_service_unit("foo.socket"));
        assert!(!valid_service_unit("bad;cmd.service"));

        assert!(is_protected_pid(0, 4242));
        assert!(is_protected_pid(1, 4242));
        assert!(is_protected_pid(4242, 4242));
        assert!(!is_protected_pid(4243, 4242));
        assert!(signal_process(1, Signal::SIGTERM).is_err());
        assert!(signal_process(0, Signal::SIGKILL).is_err());
        assert!(signal_process(i32::try_from(std::process::id()).unwrap(), Signal::SIGTERM).is_err());
        assert!(renice_process(1, 5).is_err());
        assert_eq!(format_bytes(1536), "2 KiB");
        assert_eq!(format_rate(2.5 * 1024.0 * 1024.0), "2.5 MB/s");
        assert_eq!(format_uptime(90_061), "1d 01:01:01");
    }

    #[test]
    fn process_classification_extracts_full_names_groups_helpers_and_protects_session() {
        assert_eq!(
            extract_full_process_name("neodesk-explore", "/usr/bin/neodesk-explorer --tab /tmp"),
            "neodesk-explorer"
        );
        assert_eq!(extract_full_process_name("neodesk-termina", "/usr/bin/neodesk-terminal"), "neodesk-terminal");
        assert_eq!(
            extract_full_process_name("DisplayLinkMana", "/usr/libexec/DisplayLinkManager"),
            "DisplayLinkManager"
        );
        assert_eq!(
            extract_full_process_name("notepad++.exe", "wine64 C:\\Program Files\\Notepad++\\notepad++.exe"),
            "notepad++.exe"
        );
        // Real Wine process in /proc/<pid>/cmdline: single NUL-terminated argument containing spaces (#131).
        let real_win_raw =
            b"/home/user/.local/share/neodesk/compat/windows/notepad/pfx/drive_c/Program Files/notepad-notepad/notepad++.exe\0";
        assert_eq!(extract_full_process_name_from_raw("notepad++.exe", real_win_raw), "notepad++.exe");

        // Headless neodesk-compat bridges and windowless resident File Explorer stay in Background Processes (#131).
        assert!(is_compat_background_invocation("neodesk-compat", b"/usr/bin/neodesk-compat\0--vr-bridge\0"));
        assert!(is_compat_background_invocation("neodesk-compat", b"/usr/bin/neodesk-compat\0--ble-bridge\0"));
        assert!(is_compat_background_invocation("neodesk-compat", b"/usr/bin/neodesk-compat\0launch\0wg-notepad\0"));
        assert!(!is_compat_background_invocation("neodesk-compat", b"/usr/bin/neodesk-compat\0"));

        let mut comp_wins = CompositorWindows { has_pids: true, ..CompositorWindows::default() };
        comp_wins.pids.insert(4242);
        assert!(classify_is_app(true, false, false, "notepad++.exe", 4242, &comp_wins));
        assert!(!classify_is_app(true, false, false, "neodesk-explorer", 4300, &comp_wins));
        assert!(!classify_is_app(true, false, false, "neodesk-compat", 4301, &comp_wins));

        assert!(is_windows_helper_exe("wineserver"));
        assert!(is_windows_helper_exe("winedevice.exe"));
        assert!(is_windows_helper_exe("services.exe"));
        assert!(!is_windows_helper_exe("notepad++.exe"));

        assert!(is_protected_process(1, 500, "systemd"));
        assert!(is_protected_process(500, 500, "neodesk-shell"));
        assert!(is_protected_process(200, 500, "neodesk-comp"));
        assert!(is_protected_process(201, 500, "neodesk-shell"));
        assert!(!is_protected_process(999, 500, "firefox"));
    }
}
