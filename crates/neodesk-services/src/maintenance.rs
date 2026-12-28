// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Intelligent storage maintenance and automatic self-healing OS diagnostics (`H71`):
//! - **Disk Cleanup**: live byte calculation & safe cleanup across Trash, thumbnails, app/browser caches,
//!   pacman package cache, systemd journal logs, and crash reports.
//! - **Intelligent Drive Optimizer**: detects SSD/NVMe (`rotational == 0`, `discard_max_bytes > 0`) vs rotational HDD
//!   (`rotational == 1`) from sysfs so flash drives receive safe `fstrim` (never defragged!) while HDDs receive
//!   filesystem-native online defrag (`e4defrag`, `btrfs filesystem defragment`, `xfs_fsr`), alongside SMART health.
//! - **All-Filesystem Scan & Repair**: plans & executes read-only checks and safe repairs across `ext2/3/4`, `btrfs`,
//!   `xfs`, `f2fs`, `vfat`, `exfat`, `ntfs`/`ntfs3`, `jfs`, `udf`, and `hfsplus`.
//! - **Automatic Self-Healing OS Troubleshooter**: diagnoses Audio, Network/DNS, Bluetooth, Displays, Printers,
//!   Storage/SMART, Package Manager locks, Failed Services, and Desktop Portals, and heals detected issues in 1 click.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use neodesk_core::paths::XdgDirs;

const HELPER_PATH: &str = "/usr/lib/neodesk/neodesk-helper";
const CACHE_SKIP_DIRS: &[&str] = &["fontconfig", "neodesk-tests", "mesa_shader_cache", "mesa_shader_cache_db", "pip"];

/// One reclaimable storage category shown by Disk Cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItem {
    /// Stable identifier (`trash`, `thumbnails`, `user-caches`, `pacman-cache`, `journal`, `coredumps`).
    pub id: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Plain-English description.
    pub detail: &'static str,
    /// Estimated reclaimable bytes right now.
    pub bytes: u64,
    /// Whether cleaning requires `neodesk-helper`.
    pub privileged: bool,
}

/// Complete live Disk Cleanup report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    /// Categories inspected.
    pub items: Vec<CleanupItem>,
    /// Total reclaimable bytes across all categories.
    pub total_bytes: u64,
}

/// Physical storage media class detected from sysfs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaClass {
    /// `NVMe` or SATA/USB SSD supporting TRIM/UNMAP (`rotational == 0 && discard_max_bytes > 0`).
    SsdWithTrim,
    /// Flash/SSD without kernel discard support (`rotational == 0 && discard_max_bytes == 0`).
    SsdNoTrim,
    /// Spinning magnetic hard drive (`rotational == 1`).
    RotationalHdd,
    /// Virtual or unknown media.
    Unknown,
}

impl MediaClass {
    /// Plain-English badge label for Settings and Explorer.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SsdWithTrim => "SSD / NVMe · TRIM Ready",
            Self::SsdNoTrim => "Flash / SSD · No TRIM Needed",
            Self::RotationalHdd => "Hard Drive (HDD) · Online Defrag",
            Self::Unknown => "Storage Volume",
        }
    }
}

/// Recommended optimization strategy chosen automatically for a drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimizeStrategy {
    /// Issue `fstrim` (safe for SSD/NVMe flash).
    Trim,
    /// Run filesystem-native online defrag (`e4defrag`, `btrfs filesystem defragment`, `xfs_fsr`) on HDD.
    Defrag,
    /// Flash storage without TRIM support — never defrag flash!
    SkipFlashNoTrim,
    /// Filesystem does not support online optimization.
    UnsupportedFilesystem,
}

impl OptimizeStrategy {
    /// User-friendly description of what Optimize will do for this drive.
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Trim => "TRIM unused flash blocks (keeps SSD fast & healthy)",
            Self::Defrag => "Defragment files on spinning hard disk",
            Self::SkipFlashNoTrim => "Flash storage — defragging skipped automatically to prevent wear",
            Self::UnsupportedFilesystem => "No online optimization needed for this filesystem",
        }
    }
}

/// SMART overall drive health readout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartStatus {
    /// SMART self-assessment passed (`PASSED`).
    Healthy(String),
    /// SMART reported a warning or failure.
    Warning(String),
    /// SMART not supported or unavailable (e.g. USB bridge or virtual disk).
    Unavailable,
}

impl SmartStatus {
    /// Concise display text for UI subtitles.
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Healthy(detail) if !detail.is_empty() => format!("Healthy ({detail})"),
            Self::Healthy(_) => "Healthy".to_owned(),
            Self::Warning(msg) => format!("Attention: {msg}"),
            Self::Unavailable => "SMART N/A".to_owned(),
        }
    }
}

/// One local filesystem volume inspected for optimization, health, and scan/repair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageVolume {
    /// Block device path (`/dev/nvme0n1p5`, `/dev/sda1`, ...).
    pub device: PathBuf,
    /// Whole underlying physical disk (`/dev/nvme0n1`, `/dev/sda`).
    pub whole_disk: PathBuf,
    /// Mounted folder (`/`, `/run/media/alex/WINSETUP`).
    pub mount_point: PathBuf,
    /// Drive letter if assigned (`C`, `L`, ...).
    pub letter: Option<char>,
    /// Friendly label (`Local Disk`, `WINSETUP`).
    pub label: String,
    /// Kernel filesystem type (`ext4`, `exfat`, `ntfs3`, `btrfs`, `xfs`, `vfat`, `f2fs`, ...).
    pub fstype: String,
    /// Detected media class (SSD vs HDD).
    pub media: MediaClass,
    /// Automatically selected optimization action.
    pub strategy: OptimizeStrategy,
    /// SMART health of `whole_disk`.
    pub smart: SmartStatus,
    /// Total bytes on filesystem.
    pub total_bytes: u64,
    /// Free bytes on filesystem.
    pub free_bytes: u64,
}

/// Health severity for an OS diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagSeverity {
    /// Subsystem is healthy.
    Ok,
    /// Non-critical issue that can be healed automatically.
    Warning,
    /// Broken or stopped subsystem requiring repair.
    Error,
}

/// Result of one automatic OS diagnostic check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagCheck {
    /// Stable ID (`audio`, `network`, `bluetooth`, `displays`, `printers`, `storage`, `packages`, `services`, `portals`).
    pub id: &'static str,
    /// Friendly subsystem title.
    pub title: &'static str,
    /// Current status severity.
    pub severity: DiagSeverity,
    /// Plain-English summary of what was found.
    pub summary: String,
    /// Whether NeoDesk can heal this check automatically in 1 click.
    pub can_autofix: bool,
}

/// Format bytes concisely (`1.4 GiB`, `320 MiB`, `48 KiB`, `0 B`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Recursively sum regular file sizes under `root`, bounded so giant trees never stall the UI.
#[must_use]
pub fn dir_size_bounded(root: &Path, max_entries: usize) -> u64 {
    if !root.exists() {
        return 0;
    }
    let mut total: u64 = 0;
    let mut visited: usize = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            visited += 1;
            if visited > max_entries {
                return total;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() && !meta.file_type().is_symlink() {
                stack.push(entry.path());
            }
        }
    }
    total
}

fn user_cache_reclaimable(cache_home: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(cache_home) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten().take(128) {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if name_str == "thumbnails" || CACHE_SKIP_DIRS.contains(&name_str) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            total = total.saturating_add(dir_size_bounded(&path, 1_500));
        } else if let Ok(m) = entry.metadata()
            && m.is_file()
        {
            total = total.saturating_add(m.len());
        }
    }
    total
}

/// Scan all user and system Disk Cleanup categories and return live reclaimable byte counts.
#[must_use]
pub fn scan_cleanup(dirs: &XdgDirs) -> CleanupReport {
    let trash_dir = dirs.data_home.join("Trash");
    let thumb_dir = dirs.cache_home.join("thumbnails");
    let pacman_dir = Path::new("/var/cache/pacman/pkg");
    let journal_dir = Path::new("/var/log/journal");
    let coredump_dir = Path::new("/var/lib/systemd/coredump");

    let trash_bytes = dir_size_bounded(&trash_dir, 4_000);
    let thumb_bytes = dir_size_bounded(&thumb_dir, 4_000);
    let cache_bytes = user_cache_reclaimable(&dirs.cache_home);
    // Keeping latest 2 versions typically reclaims ~40% of pacman cache, or 0 if tiny.
    let pacman_raw = dir_size_bounded(pacman_dir, 4_000);
    let pacman_bytes = if pacman_raw > 64 * 1024 * 1024 { pacman_raw / 2 } else { 0 };
    let journal_raw = dir_size_bounded(journal_dir, 2_000);
    let journal_bytes = journal_raw.saturating_sub(64 * 1024 * 1024);
    let coredump_bytes = dir_size_bounded(coredump_dir, 1_000);

    let items = vec![
        CleanupItem {
            id: "trash",
            title: "Recycle Bin / Trash",
            detail: "Deleted files waiting to be permanently removed",
            bytes: trash_bytes,
            privileged: false,
        },
        CleanupItem {
            id: "thumbnails",
            title: "Image & Video Thumbnails",
            detail: "Cached File Explorer previews (regenerated automatically)",
            bytes: thumb_bytes,
            privileged: false,
        },
        CleanupItem {
            id: "user-caches",
            title: "App & Browser Caches",
            detail: "Temporary app caches safe to rebuild on next launch",
            bytes: cache_bytes,
            privileged: false,
        },
        CleanupItem {
            id: "pacman-cache",
            title: "Old System Update Packages",
            detail: "Removes outdated cached archives while keeping 2 rollback versions",
            bytes: pacman_bytes,
            privileged: true,
        },
        CleanupItem {
            id: "journal",
            title: "Old System Logs",
            detail: "Vacuums historical systemd journal logs down to 64 MiB",
            bytes: journal_bytes,
            privileged: true,
        },
        CleanupItem {
            id: "coredumps",
            title: "Crash Reports",
            detail: "Old systemd crash dumps no longer needed",
            bytes: coredump_bytes,
            privileged: true,
        },
    ];
    let total_bytes = items.iter().fold(0_u64, |acc, i| acc.saturating_add(i.bytes));
    CleanupReport { items, total_bytes }
}

fn clear_dir_contents(dir: &Path) -> u64 {
    let mut freed = 0_u64;
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && !path.is_symlink() {
            freed = freed.saturating_add(dir_size_bounded(&path, 15_000));
            let _ = fs::remove_dir_all(&path);
        } else {
            if let Ok(m) = entry.metadata() {
                freed = freed.saturating_add(m.len());
            }
            let _ = fs::remove_file(&path);
        }
    }
    freed
}

/// Safely clean user-owned categories (Trash, thumbnails, safe caches) and invoke `neodesk-helper disk-cleanup-system`
/// for system caches/logs/coredumps. Returns a human-readable summary of space reclaimed.
///
/// # Errors
/// Returns an error if the privileged system cleanup helper fails.
pub fn run_disk_cleanup(dirs: &XdgDirs, include_system: bool) -> Result<String, String> {
    let mut freed = 0_u64;
    freed = freed.saturating_add(clear_dir_contents(&dirs.data_home.join("Trash/files")));
    freed = freed.saturating_add(clear_dir_contents(&dirs.data_home.join("Trash/info")));
    freed = freed.saturating_add(clear_dir_contents(&dirs.cache_home.join("thumbnails")));

    if let Ok(entries) = fs::read_dir(&dirs.cache_home) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else { continue };
            if name_str == "thumbnails" || CACHE_SKIP_DIRS.contains(&name_str) {
                continue;
            }
            let path = entry.path();
            if path.is_dir() && !path.is_symlink() {
                freed = freed.saturating_add(dir_size_bounded(&path, 8_000));
                let _ = fs::remove_dir_all(&path);
            }
        }
    }

    let mut note = format!("Freed {} from Trash, thumbnails, and app caches.", format_bytes(freed));
    if include_system {
        let sys_out = run_helper(&["disk-cleanup-system"])?;
        if !sys_out.trim().is_empty() {
            note.push(' ');
            note.push_str(sys_out.trim());
        }
    }
    Ok(note)
}

/// Classify a block device's physical storage media from sysfs (`rotational` & `discard_max_bytes`).
#[must_use]
pub fn classify_media_from_sysfs(rotational: Option<u8>, discard_max_bytes: u64) -> MediaClass {
    match rotational {
        Some(0) if discard_max_bytes > 0 => MediaClass::SsdWithTrim,
        Some(0) => MediaClass::SsdNoTrim,
        Some(1) => MediaClass::RotationalHdd,
        _ => MediaClass::Unknown,
    }
}

/// Choose the exact safe optimization strategy for a given media class and filesystem type.
///
/// SSD/NVMe drives are NEVER defragmented (always TRIM if supported, otherwise skipped).
/// Spinning HDDs use filesystem-native online defragmentation (`ext4`, `btrfs`, `xfs`).
#[must_use]
pub fn plan_optimization(media: MediaClass, fstype: &str) -> OptimizeStrategy {
    let fs_lower = fstype.trim().to_ascii_lowercase();
    match media {
        MediaClass::SsdWithTrim => match fs_lower.as_str() {
            "ext4" | "btrfs" | "xfs" | "f2fs" | "vfat" | "exfat" | "ntfs3" | "ntfs" => OptimizeStrategy::Trim,
            _ => OptimizeStrategy::UnsupportedFilesystem,
        },
        MediaClass::SsdNoTrim => OptimizeStrategy::SkipFlashNoTrim,
        MediaClass::RotationalHdd => match fs_lower.as_str() {
            "ext4" | "btrfs" | "xfs" => OptimizeStrategy::Defrag,
            _ => OptimizeStrategy::UnsupportedFilesystem,
        },
        MediaClass::Unknown => OptimizeStrategy::UnsupportedFilesystem,
    }
}

/// Detect the physical media class of a whole-disk sysfs name (e.g. `nvme0n1`, `sda`).
#[must_use]
pub fn detect_media_class(whole_disk_name: &str) -> MediaClass {
    let sys = Path::new("/sys/block").join(whole_disk_name).join("queue");
    let rotational = fs::read_to_string(sys.join("rotational")).ok().and_then(|s| s.trim().parse::<u8>().ok());
    let discard =
        fs::read_to_string(sys.join("discard_max_bytes")).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    classify_media_from_sysfs(rotational, discard)
}

/// Whether `fstype` is supported by NeoDesk's all-filesystem Scan & Repair engine.
#[must_use]
pub fn is_repairable_filesystem(fstype: &str) -> bool {
    matches!(
        fstype.trim().to_ascii_lowercase().as_str(),
        "ext2"
            | "ext3"
            | "ext4"
            | "btrfs"
            | "xfs"
            | "f2fs"
            | "vfat"
            | "fat"
            | "fat32"
            | "exfat"
            | "ntfs"
            | "ntfs3"
            | "fuseblk"
            | "jfs"
            | "hfsplus"
            | "udf"
    )
}

/// Query SMART health for a whole physical disk via `smartctl -H -j` (non-blocking, returns `Unavailable` cleanly if
/// unprivileged or unsupported by USB enclosure).
#[must_use]
pub fn read_smart_status(whole_disk: &Path) -> SmartStatus {
    let Ok(out) = Command::new("/usr/bin/smartctl").args(["-H", "-A", "-j"]).arg(whole_disk).output() else {
        return SmartStatus::Unavailable;
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return SmartStatus::Unavailable;
    };
    let Some(passed) = val.pointer("/smart_status/passed").and_then(serde_json::Value::as_bool) else {
        return SmartStatus::Unavailable;
    };
    let temp = val.pointer("/temperature/current").and_then(serde_json::Value::as_i64);
    let wear = val.pointer("/nvme_smart_health_information_log/percentage_used").and_then(serde_json::Value::as_u64);
    let mut bits = Vec::new();
    if let Some(t) = temp {
        bits.push(format!("{t}°C"));
    }
    if let Some(w) = wear {
        bits.push(format!("{}% life remaining", 100_u64.saturating_sub(w)));
    }
    let detail = bits.join(" · ");
    if passed {
        SmartStatus::Healthy(detail)
    } else {
        SmartStatus::Warning(if detail.is_empty() {
            "SMART health check failed — back up data soon".to_owned()
        } else {
            format!("SMART failed ({detail}) — back up data soon")
        })
    }
}

fn whole_disk_name_of(dev_path: &Path) -> Option<String> {
    let meta = fs::metadata(dev_path).ok()?;
    let rdev = meta.rdev();
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    let node = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    let whole = if node.join("partition").is_file() { node.parent()?.to_path_buf() } else { node };
    whole.file_name()?.to_str().map(str::to_owned)
}

/// Enumerate all mounted local block-backed storage volumes for Optimization, SMART Health, and Scan & Repair.
#[must_use]
pub fn inspect_storage_volumes(dirs: &XdgDirs) -> Vec<StorageVolume> {
    let drive_map = neodesk_core::drives::active_drive_map(dirs);
    let mut mount_to_letter = std::collections::BTreeMap::new();
    for (letter, mp) in drive_map {
        mount_to_letter.insert(mp, letter);
    }

    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    let mut seen_devs = BTreeSet::new();
    let mut out = Vec::new();
    for line in mountinfo.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let before_cols: Vec<&str> = before.split(' ').collect();
        let after_cols: Vec<&str> = after.split(' ').collect();
        let Some(mp_raw) = before_cols.get(4) else { continue };
        let Some(fstype) = after_cols.first() else { continue };
        let Some(source) = after_cols.get(1) else { continue };
        if !source.starts_with("/dev/") || source.starts_with("/dev/loop") {
            continue;
        }
        let mp = PathBuf::from(mp_raw.replace("\\040", " "));
        if matches!(mp.to_str(), Some("/boot" | "/boot/efi" | "/efi")) {
            continue;
        }
        let dev = PathBuf::from(source);
        if !seen_devs.insert(dev.clone()) {
            continue;
        }
        let whole_name = whole_disk_name_of(&dev).unwrap_or_default();
        let whole_disk = if whole_name.is_empty() { dev.clone() } else { Path::new("/dev").join(&whole_name) };
        let media = if whole_name.is_empty() { MediaClass::Unknown } else { detect_media_class(&whole_name) };
        let strategy = plan_optimization(media, fstype);
        let smart = read_smart_status(&whole_disk);
        let letter = mount_to_letter.get(&mp).copied();
        let label = if mp == Path::new("/") {
            "Local Disk".to_owned()
        } else {
            mp.file_name().map_or_else(|| dev.display().to_string(), |n| n.to_string_lossy().into_owned())
        };
        let (total_bytes, free_bytes) = nix::sys::statvfs::statvfs(&mp).map_or((0, 0), |st| {
            let unit = if st.fragment_size() > 0 { st.fragment_size() } else { st.block_size() };
            (st.blocks().saturating_mul(unit), st.blocks_available().saturating_mul(unit))
        });
        out.push(StorageVolume {
            device: dev,
            whole_disk,
            mount_point: mp,
            letter,
            label,
            fstype: (*fstype).to_owned(),
            media,
            strategy,
            smart,
            total_bytes,
            free_bytes,
        });
    }
    out.sort_by_key(|v| (v.mount_point != Path::new("/"), v.letter.unwrap_or('Z'), v.label.clone()));
    out
}

/// Optimize a drive (`fstrim` on SSD/NVMe, native online defrag on HDD) via `neodesk-helper disk-optimize`.
///
/// # Errors
/// Returns an error if the helper fails or refuses the device.
pub fn optimize_volume(device: &Path) -> Result<String, String> {
    let dev_str = device.to_string_lossy();
    run_helper(&["disk-optimize", &dev_str])
}

/// Run a non-destructive read-only filesystem health scan on `device` via `neodesk-helper disk-check`.
///
/// # Errors
/// Returns an error if the scan fails or detects errors requiring repair.
pub fn check_volume(device: &Path) -> Result<String, String> {
    let dev_str = device.to_string_lossy();
    run_helper(&["disk-check", &dev_str])
}

/// Run safe filesystem repair on `device` via `neodesk-helper disk-repair` (scheduling boot-time check for `/`).
///
/// # Errors
/// Returns an error if repair fails or authorization is cancelled.
pub fn repair_volume(device: &Path) -> Result<String, String> {
    let dev_str = device.to_string_lossy();
    run_helper(&["disk-repair", &dev_str])
}

fn systemctl_active(unit: &str, user: bool) -> bool {
    let mut cmd = Command::new("/usr/bin/systemctl");
    if user {
        cmd.arg("--user");
    }
    cmd.args(["is-active", "--quiet", unit]).status().is_ok_and(|s| s.success())
}

fn failed_units(user: bool) -> Vec<String> {
    let mut cmd = Command::new("/usr/bin/systemctl");
    if user {
        cmd.arg("--user");
    }
    let Ok(out) = cmd.args(["--failed", "--no-legend", "--plain", "--no-pager"]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

fn check_audio() -> DiagCheck {
    let pw = systemctl_active("pipewire.service", true);
    let wp = systemctl_active("wireplumber.service", true);
    if pw && wp {
        DiagCheck {
            id: "audio",
            title: "Audio & Sound Engine",
            severity: DiagSeverity::Ok,
            summary: "PipeWire and WirePlumber are running normally.".to_owned(),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "audio",
            title: "Audio & Sound Engine",
            severity: DiagSeverity::Error,
            summary: "Sound daemon (PipeWire / WirePlumber) is stopped — click Fix to restart audio.".to_owned(),
            can_autofix: true,
        }
    }
}

fn check_network() -> DiagCheck {
    if !systemctl_active("NetworkManager.service", false) {
        return DiagCheck {
            id: "network",
            title: "Network & Internet",
            severity: DiagSeverity::Error,
            summary: "NetworkManager is stopped — click Fix to restore connectivity.".to_owned(),
            can_autofix: true,
        };
    }
    let state = Command::new("/usr/bin/nmcli")
        .args(["-t", "-f", "STATE", "general"])
        .output()
        .ok()
        .map_or_default(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
    if state.starts_with("connected") {
        DiagCheck {
            id: "network",
            title: "Network & Internet",
            severity: DiagSeverity::Ok,
            summary: format!("Connected ({state})."),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "network",
            title: "Network & Internet",
            severity: DiagSeverity::Warning,
            summary: format!(
                "Network status is '{}' — check Wi-Fi/Ethernet or click Fix to refresh.",
                if state.is_empty() { "disconnected" } else { state.as_str() }
            ),
            can_autofix: true,
        }
    }
}

fn check_bluetooth() -> DiagCheck {
    let svc_ok = systemctl_active("bluetooth.service", false);
    let rfkill_blocked = Command::new("/usr/bin/rfkill")
        .args(["list", "bluetooth"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("Soft blocked: yes"));
    if svc_ok && !rfkill_blocked {
        DiagCheck {
            id: "bluetooth",
            title: "Bluetooth Wireless",
            severity: DiagSeverity::Ok,
            summary: "Bluetooth service is active and radio is unblocked.".to_owned(),
            can_autofix: false,
        }
    } else if rfkill_blocked {
        DiagCheck {
            id: "bluetooth",
            title: "Bluetooth Wireless",
            severity: DiagSeverity::Warning,
            summary: "Bluetooth radio is soft-blocked — click Fix to unblock automatically.".to_owned(),
            can_autofix: true,
        }
    } else {
        DiagCheck {
            id: "bluetooth",
            title: "Bluetooth Wireless",
            severity: DiagSeverity::Warning,
            summary: "Bluetooth service is inactive — click Fix to start it.".to_owned(),
            can_autofix: true,
        }
    }
}

fn check_displays() -> DiagCheck {
    let drm_cards = fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("card"))
        .count();
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    if drm_cards > 0 && wayland {
        DiagCheck {
            id: "displays",
            title: "Displays & Graphics Pipeline",
            severity: DiagSeverity::Ok,
            summary: format!("Active Wayland graphics session ({drm_cards} DRM device(s) online)."),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "displays",
            title: "Displays & Graphics Pipeline",
            severity: DiagSeverity::Warning,
            summary: format!("Detected {drm_cards} DRM card(s); Wayland display session not detected in env."),
            can_autofix: false,
        }
    }
}

fn check_printers() -> DiagCheck {
    let cups = systemctl_active("cups.service", false) || systemctl_active("cups.socket", false);
    let avahi = systemctl_active("avahi-daemon.service", false);
    if cups && avahi {
        DiagCheck {
            id: "printers",
            title: "Printers & Auto-Discovery",
            severity: DiagSeverity::Ok,
            summary: "CUPS printing and Avahi driverless printer discovery are active.".to_owned(),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "printers",
            title: "Printers & Auto-Discovery",
            severity: DiagSeverity::Warning,
            summary: "Printing or network printer discovery is stopped — click Fix to enable.".to_owned(),
            can_autofix: true,
        }
    }
}

fn check_storage() -> DiagCheck {
    let (total, free) = nix::sys::statvfs::statvfs("/").map_or((0, 0), |st| {
        let unit = if st.fragment_size() > 0 { st.fragment_size() } else { st.block_size() };
        (st.blocks().saturating_mul(unit), st.blocks_available().saturating_mul(unit))
    });
    #[allow(clippy::cast_precision_loss)]
    let free_pct = if total > 0 { (free as f64 / total as f64) * 100.0 } else { 100.0 };
    if free_pct < 8.0 {
        DiagCheck {
            id: "storage",
            title: "System Storage & Free Space",
            severity: DiagSeverity::Warning,
            summary: format!(
                "System drive C: is low on space ({} free, {free_pct:.0}%) — click Fix to run Disk Cleanup.",
                format_bytes(free)
            ),
            can_autofix: true,
        }
    } else {
        DiagCheck {
            id: "storage",
            title: "System Storage & Free Space",
            severity: DiagSeverity::Ok,
            summary: format!("System drive C: has {} free ({free_pct:.0}% available).", format_bytes(free)),
            can_autofix: false,
        }
    }
}

fn check_packages() -> DiagCheck {
    check_package_lock(Path::new("/var/lib/pacman/db.lck"), || {
        Command::new("/usr/bin/pgrep").args(["-x", "pacman"]).status().is_ok_and(|s| s.success())
    })
}

/// The state of the package database, from its `lock` file and whether an update is running.
fn check_package_lock(lock: &Path, update_running: impl FnOnce() -> bool) -> DiagCheck {
    if !lock.exists() {
        return DiagCheck {
            id: "packages",
            title: "Software Updates & Package Database",
            severity: DiagSeverity::Ok,
            summary: "Package database is unlocked and ready for updates.".to_owned(),
            can_autofix: false,
        };
    }
    if update_running() {
        DiagCheck {
            id: "packages",
            title: "Software Updates & Package Database",
            severity: DiagSeverity::Ok,
            summary: "A package update is currently in progress.".to_owned(),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "packages",
            title: "Software Updates & Package Database",
            severity: DiagSeverity::Error,
            summary: "An interrupted update left the package database locked — click Fix to unlock it.".to_owned(),
            can_autofix: true,
        }
    }
}

fn check_services() -> DiagCheck {
    let sys_failed = failed_units(false);
    let user_failed = failed_units(true);
    let total = sys_failed.len() + user_failed.len();
    if total == 0 {
        DiagCheck {
            id: "services",
            title: "System & Desktop Services",
            severity: DiagSeverity::Ok,
            summary: "Zero failed system or desktop services.".to_owned(),
            can_autofix: false,
        }
    } else {
        let mut names = sys_failed;
        names.extend(user_failed);
        DiagCheck {
            id: "services",
            title: "System & Desktop Services",
            severity: DiagSeverity::Warning,
            summary: format!("{total} failed unit(s): {} — click Fix to restart & clear.", names.join(", ")),
            can_autofix: true,
        }
    }
}

fn check_portals() -> DiagCheck {
    let portal = systemctl_active("xdg-desktop-portal.service", true);
    let explorer = systemctl_active("neodesk-explorer.service", true);
    let warm = systemctl_active("neodesk-warm.service", true);
    if portal && explorer && warm {
        DiagCheck {
            id: "portals",
            title: "Desktop Integration & Portals",
            severity: DiagSeverity::Ok,
            summary: "File dialogs, desktop shell, and portals are all running smoothly.".to_owned(),
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "portals",
            title: "Desktop Integration & Portals",
            severity: DiagSeverity::Warning,
            summary: "One or more desktop portal/shell daemons are inactive — click Fix to restart.".to_owned(),
            can_autofix: true,
        }
    }
}

/// Result of inspecting installed multimedia codecs, hardware VA-API drivers, and `winegstreamer` (`H89`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecReport {
    /// True when the full audio/video/image/HW-decode codec suite is installed.
    pub complete: bool,
    /// Official Arch packages missing from the local codec stack (empty when `complete`).
    pub missing_packages: Vec<&'static str>,
    /// Detected VA-API hardware acceleration drivers (e.g. `Intel iHD`, `AMD RadeonSI`, `NVIDIA`).
    pub hw_vaapi_drivers: Vec<String>,
    /// Whether Wine's `winegstreamer` codec bridge is available for Windows app video/audio playback.
    pub winegstreamer_ready: bool,
    /// Concise human-readable status summary for Settings & troubleshooter.
    pub summary: String,
}

/// Evaluate codec & hardware VA-API readiness from discovered filesystem paths (pure & unit-testable).
#[must_use]
pub fn evaluate_codecs(
    ffmpeg_ok: bool,
    gst_plugins: &[&str],
    image_libs: &[&str],
    libdvdcss_ok: bool,
    vaapi_files: &[String],
    winegstreamer_ok: bool,
) -> CodecReport {
    let mut missing: Vec<&'static str> = Vec::new();
    if !ffmpeg_ok {
        missing.push("ffmpeg");
    }
    let has_gst = |needle: &str| gst_plugins.contains(&needle);
    if !has_gst("libgstplayback.so") {
        missing.push("gst-plugins-base");
    }
    if !has_gst("libgstflac.so") && !has_gst("libgstlame.so") {
        missing.push("gst-plugins-good");
    }
    if !has_gst("libgstfaad.so") && !has_gst("libgstaom.so") {
        missing.push("gst-plugins-bad");
    }
    if !has_gst("libgstx264.so") && !has_gst("libgstasf.so") {
        missing.push("gst-plugins-ugly");
    }
    if !has_gst("libgstlibav.so") {
        missing.push("gst-libav");
    }
    if !has_gst("libgstva.so") {
        missing.push("gst-plugin-va");
    }
    let has_lib = |needle: &str| image_libs.contains(&needle);
    if !has_lib("libheif.so") {
        missing.push("libheif");
    }
    if !has_lib("libavif.so") {
        missing.push("libavif");
    }
    if !has_lib("libjxl.so") {
        missing.push("libjxl");
    }
    if !libdvdcss_ok {
        missing.push("libdvdcss");
    }

    let mut hw_vaapi_drivers = Vec::new();
    for file in vaapi_files {
        let label = match file.as_str() {
            "iHD_drv_video.so" => Some("Intel iHD"),
            "i965_drv_video.so" => Some("Intel i965"),
            "radeonsi_drv_video.so" => Some("AMD RadeonSI"),
            "nvidia_drv_video.so" => Some("NVIDIA NVDEC"),
            _ => None,
        };
        if let Some(name) = label {
            let owned = name.to_owned();
            if !hw_vaapi_drivers.contains(&owned) {
                hw_vaapi_drivers.push(owned);
            }
        }
    }
    if hw_vaapi_drivers.is_empty() && !vaapi_files.is_empty() {
        hw_vaapi_drivers.push("Mesa VA-API".to_owned());
    }
    hw_vaapi_drivers.sort();

    let complete = missing.is_empty();
    let hw_text = if hw_vaapi_drivers.is_empty() {
        "Software decode".to_owned()
    } else {
        format!("HW VA-API ({})", hw_vaapi_drivers.join(", "))
    };
    let wine_text = if winegstreamer_ok { " · Windows media playback active" } else { "" };
    let summary = if complete {
        format!("Ready: H.264, HEVC, AV1, AAC, FLAC, MP3, HEIF/AVIF/JXL, DVD · {hw_text}{wine_text}")
    } else {
        format!(
            "Missing {} codec package(s): {} — click Fix to install automatically.",
            missing.len(),
            missing.join(", ")
        )
    };
    CodecReport {
        complete,
        missing_packages: missing,
        hw_vaapi_drivers,
        winegstreamer_ready: winegstreamer_ok,
        summary,
    }
}

/// Inspect installed system multimedia codecs, `GStreamer` plugins, VA-API drivers, and `winegstreamer` (`H89`).
#[must_use]
pub fn inspect_codecs() -> CodecReport {
    let ffmpeg_ok = Path::new("/usr/bin/ffmpeg").is_file();
    let gst_dir = Path::new("/usr/lib/gstreamer-1.0");
    let gst_candidates = [
        "libgstplayback.so",
        "libgstflac.so",
        "libgstlame.so",
        "libgstfaad.so",
        "libgstaom.so",
        "libgstx264.so",
        "libgstasf.so",
        "libgstlibav.so",
        "libgstva.so",
    ];
    let gst_present: Vec<&str> = gst_candidates.into_iter().filter(|f| gst_dir.join(f).is_file()).collect();
    let img_candidates = ["libheif.so", "libavif.so", "libjxl.so"];
    let img_present: Vec<&str> =
        img_candidates.into_iter().filter(|f| Path::new("/usr/lib").join(f).exists()).collect();
    let libdvdcss_ok = Path::new("/usr/lib/libdvdcss.so").exists();

    let mut vaapi_files = Vec::new();
    if let Ok(entries) = fs::read_dir("/usr/lib/dri") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with("_drv_video.so") {
                vaapi_files.push(name);
            }
        }
    }
    let winegstreamer_ok = Path::new("/usr/lib/wine/x86_64-unix/winegstreamer.so").is_file();
    evaluate_codecs(ffmpeg_ok, &gst_present, &img_present, libdvdcss_ok, &vaapi_files, winegstreamer_ok)
}

fn check_codecs() -> DiagCheck {
    let report = inspect_codecs();
    if report.complete {
        DiagCheck {
            id: "codecs",
            title: "Multimedia Codecs & HW Video",
            severity: DiagSeverity::Ok,
            summary: report.summary,
            can_autofix: false,
        }
    } else {
        DiagCheck {
            id: "codecs",
            title: "Multimedia Codecs & HW Video",
            severity: DiagSeverity::Warning,
            summary: report.summary,
            can_autofix: true,
        }
    }
}

/// Run all 10 automatic OS health checks immediately.
#[must_use]
pub fn run_diagnostics() -> Vec<DiagCheck> {
    vec![
        check_audio(),
        check_network(),
        check_bluetooth(),
        check_displays(),
        check_codecs(),
        check_printers(),
        check_storage(),
        check_packages(),
        check_services(),
        check_portals(),
    ]
}

/// Automatically heal a single diagnostic check by ID (`audio`, `network`, `bluetooth`, `printers`, `storage`,
/// `packages`, `services`, `portals`).
///
/// # Errors
/// Returns a human-readable message if remediation failed.
pub fn autofix_check(id: &str, dirs: &XdgDirs) -> Result<String, String> {
    match id {
        "audio" => {
            let status = Command::new("/usr/bin/systemctl")
                .args(["--user", "restart", "pipewire.service", "pipewire-pulse.service", "wireplumber.service"])
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok("Restarted PipeWire and WirePlumber audio services.".to_owned())
            } else {
                Err("Could not restart user audio services.".to_owned())
            }
        }
        "portals" => {
            let status = Command::new("/usr/bin/systemctl")
                .args(["--user", "restart", "xdg-desktop-portal.service", "neodesk-explorer.service"])
                .status()
                .map_err(|e| e.to_string())?;
            if status.success() {
                Ok("Restarted desktop portals and File Explorer service.".to_owned())
            } else {
                Err("Could not restart desktop portal services.".to_owned())
            }
        }
        "storage" => run_disk_cleanup(dirs, true),
        "network" | "bluetooth" | "printers" | "packages" | "codecs" => run_helper(&["os-autofix", id]),
        "services" => {
            let _ = Command::new("/usr/bin/systemctl").args(["--user", "reset-failed"]).status();
            let sys_failed = failed_units(false);
            if sys_failed.is_empty() {
                Ok("Cleared failed user desktop service state.".to_owned())
            } else {
                run_helper(&["os-autofix", "services"])
            }
        }
        other => Err(format!("No automatic repair available for '{other}'.")),
    }
}

/// 1-click **"Scan & Fix Automatically"** — diagnoses all 10 subsystems and heals every fixable issue in sequence.
///
/// # Errors
/// Returns an error only if every attempted remediation failed.
pub fn scan_and_autofix_all(dirs: &XdgDirs) -> Result<String, String> {
    let checks = run_diagnostics();
    let fixable: Vec<&DiagCheck> = checks.iter().filter(|c| c.severity != DiagSeverity::Ok && c.can_autofix).collect();
    if fixable.is_empty() {
        return Ok("All 10 OS subsystems are healthy — no automatic repairs were needed.".to_owned());
    }
    let mut fixed = Vec::new();
    let mut errors = Vec::new();
    for check in fixable {
        match autofix_check(check.id, dirs) {
            Ok(msg) => fixed.push(format!("{}: {msg}", check.title)),
            Err(err) => errors.push(format!("{}: {err}", check.title)),
        }
    }
    if fixed.is_empty() && !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let mut summary = format!("Automatically healed {} issue(s):\n• {}", fixed.len(), fixed.join("\n• "));
    if !errors.is_empty() {
        let _ = write!(summary, "\nRemaining:\n• {}", errors.join("\n• "));
    }
    Ok(summary)
}

fn run_helper(args: &[&str]) -> Result<String, String> {
    let out = Command::new("/usr/bin/pkexec")
        .arg(HELPER_PATH)
        .args(args)
        .output()
        .map_err(|err| format!("Could not launch neodesk-helper: {err}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let msg = if !stderr.is_empty() {
            stderr.strip_prefix("neodesk-helper: ").unwrap_or(&stderr).to_owned()
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("Action failed or was canceled (exit {}).", out.status.code().unwrap_or(1))
        };
        Err(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leftover_package_lock_is_explained_without_file_paths_or_tool_names() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("db.lck");
        assert_eq!(check_package_lock(&lock, || false).severity, DiagSeverity::Ok, "no lock");
        fs::write(&lock, "").unwrap();
        assert_eq!(check_package_lock(&lock, || true).severity, DiagSeverity::Ok, "an update is running");
        let stale = check_package_lock(&lock, || false);
        assert_eq!(stale.severity, DiagSeverity::Error);
        assert!(stale.can_autofix);
        for term in ["pacman", "db.lck", "/var/"] {
            assert!(!stale.summary.contains(term), "{term} in: {}", stale.summary);
        }
    }

    #[test]
    fn intelligently_selects_trim_for_ssds_and_defrag_only_for_hdds() {
        assert_eq!(classify_media_from_sysfs(Some(0), 4_096_000), MediaClass::SsdWithTrim);
        assert_eq!(classify_media_from_sysfs(Some(0), 0), MediaClass::SsdNoTrim);
        assert_eq!(classify_media_from_sysfs(Some(1), 0), MediaClass::RotationalHdd);
        assert_eq!(classify_media_from_sysfs(None, 0), MediaClass::Unknown);

        // SSD with TRIM -> always Trim, NEVER Defrag!
        assert_eq!(plan_optimization(MediaClass::SsdWithTrim, "ext4"), OptimizeStrategy::Trim);
        assert_eq!(plan_optimization(MediaClass::SsdWithTrim, "btrfs"), OptimizeStrategy::Trim);
        assert_eq!(plan_optimization(MediaClass::SsdWithTrim, "ntfs3"), OptimizeStrategy::Trim);

        // Flash without TRIM -> skip cleanly (never defrag flash!)
        assert_eq!(plan_optimization(MediaClass::SsdNoTrim, "ext4"), OptimizeStrategy::SkipFlashNoTrim);

        // Spinning HDD -> native online defrag for ext4/btrfs/xfs
        assert_eq!(plan_optimization(MediaClass::RotationalHdd, "ext4"), OptimizeStrategy::Defrag);
        assert_eq!(plan_optimization(MediaClass::RotationalHdd, "btrfs"), OptimizeStrategy::Defrag);
        assert_eq!(plan_optimization(MediaClass::RotationalHdd, "xfs"), OptimizeStrategy::Defrag);
        assert_eq!(plan_optimization(MediaClass::RotationalHdd, "exfat"), OptimizeStrategy::UnsupportedFilesystem);
    }

    #[test]
    fn recognizes_all_supported_repairable_filesystems() {
        for fs in ["ext2", "ext3", "ext4", "btrfs", "xfs", "f2fs", "vfat", "exfat", "ntfs3", "ntfs", "jfs", "udf"] {
            assert!(is_repairable_filesystem(fs), "{fs} should be repairable");
        }
        assert!(!is_repairable_filesystem("tmpfs"));
        assert!(!is_repairable_filesystem("proc"));
    }

    #[test]
    fn scans_and_cleans_user_trash_and_thumbnails_safely() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: None,
        };
        let trash = dirs.data_home.join("Trash/files");
        let thumbs = dirs.cache_home.join("thumbnails/normal");
        let fontconfig = dirs.cache_home.join("fontconfig");
        fs::create_dir_all(&trash).unwrap();
        fs::create_dir_all(&thumbs).unwrap();
        fs::create_dir_all(&fontconfig).unwrap();
        fs::write(trash.join("old.bin"), vec![1_u8; 4096]).unwrap();
        fs::write(thumbs.join("thumb.png"), vec![2_u8; 2048]).unwrap();
        fs::write(fontconfig.join("keep.cache"), vec![3_u8; 1024]).unwrap();

        let report = scan_cleanup(&dirs);
        assert_eq!(report.items[0].bytes, 4096);
        assert_eq!(report.items[1].bytes, 2048);

        let msg = run_disk_cleanup(&dirs, false).expect("cleanup");
        assert!(msg.contains("Freed"));
        assert!(!trash.join("old.bin").exists());
        assert!(!thumbs.join("thumb.png").exists());
        // Protected fontconfig cache must remain untouched!
        assert!(fontconfig.join("keep.cache").exists());
    }

    #[test]
    fn evaluates_complete_and_partial_multimedia_codec_suites() {
        let full = evaluate_codecs(
            true,
            &["libgstplayback.so", "libgstflac.so", "libgstfaad.so", "libgstx264.so", "libgstlibav.so", "libgstva.so"],
            &["libheif.so", "libavif.so", "libjxl.so"],
            true,
            &["iHD_drv_video.so".to_owned(), "radeonsi_drv_video.so".to_owned()],
            true,
        );
        assert!(full.complete);
        assert_eq!(full.missing_packages, [] as [&str; 0]);
        assert_eq!(full.hw_vaapi_drivers, vec!["AMD RadeonSI", "Intel iHD"]);
        assert!(full.summary.contains("HW VA-API (AMD RadeonSI, Intel iHD)"));
        assert!(full.summary.contains("Windows media playback active"));

        let partial = evaluate_codecs(
            true,
            &["libgstplayback.so", "libgstflac.so", "libgstfaad.so", "libgstlibav.so"],
            &["libheif.so", "libavif.so", "libjxl.so"],
            false,
            &[],
            false,
        );
        assert!(!partial.complete);
        assert_eq!(partial.missing_packages, vec!["gst-plugins-ugly", "gst-plugin-va", "libdvdcss"]);
        assert!(partial.summary.contains("gst-plugin-va"));
    }
}
