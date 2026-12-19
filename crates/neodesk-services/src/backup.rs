// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native incremental personal file backup & restore (`H135`).
//!
//! Creates deduplicated, Space-efficient Time-Machine-style snapshots on any external USB drive, secondary disk,
//! or mounted SMB/NAS share using hardlink incremental copies (`rsync --link-dest` with pure-Rust fallback) and
//! a JSON manifest inside each timestamped backup folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use nix::sys::statvfs::statvfs;
use serde::{Deserialize, Serialize};

const RSYNC: &str = "/usr/bin/rsync";
/// Top-level folder created on backup destinations.
pub const BACKUP_ROOT_DIR: &str = "NeoDesk-Backups";
/// Manifest written inside each completed backup snapshot.
pub const MANIFEST_NAME: &str = ".neodesk-backup-manifest.json";
/// Standard user folders backed up by default (skipping caches, Trash, and build artifacts).
pub const DEFAULT_FOLDERS: &[&str] = &["Documents", "Pictures", "Videos", "Music", "Desktop", "Downloads"];
const EXCLUDE_PATTERNS: &[&str] = &[".cache", "node_modules", "target", ".Trash*", "*.tmp"];

/// A detected writable backup destination (external USB drive, secondary volume, or mounted NAS share).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupDestination {
    /// Mounted directory path.
    pub path: PathBuf,
    /// Human-readable label (mount folder name).
    pub label: String,
    /// Available free bytes on the destination filesystem.
    pub free_bytes: u64,
    /// Total capacity bytes on the destination filesystem.
    pub total_bytes: u64,
}

/// Metadata for one completed incremental backup snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    /// Timestamp identifier (`YYYYMMDD-HHMMSS`).
    pub id: String,
    /// Human-readable creation timestamp (`YYYY-MM-DD HH:MM:SS UTC`).
    pub created_at: String,
    /// Machine hostname that created this backup.
    pub hostname: String,
    /// Number of backed-up regular files in this snapshot.
    pub file_count: u64,
    /// Logical byte size of backed-up files in this snapshot.
    pub total_bytes: u64,
    /// Folders included in this snapshot.
    pub folders: Vec<String>,
    /// Full path to this snapshot directory on disk.
    #[serde(skip)]
    pub path: PathBuf,
    /// Root destination mount path.
    #[serde(skip)]
    pub destination: PathBuf,
}

#[allow(clippy::cast_possible_truncation)]
fn utc_ymdhms(epoch_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let secs_of_day = (epoch_secs % 86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = (epoch_secs / 86_400).cast_signed() + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097).cast_unsigned();
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32, hour, minute, second)
}

fn host_name() -> String {
    let raw = fs::read_to_string("/etc/hostname").unwrap_or_else(|_| "neodesk".to_owned());
    let clean: String =
        raw.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(48).collect();
    if clean.is_empty() { "neodesk".to_owned() } else { clean }
}

fn fs_space(path: &Path) -> (u64, u64) {
    let Ok(st) = statvfs(path) else {
        return (0, 0);
    };
    let frsize = st.fragment_size();
    let free = st.blocks_available().saturating_mul(frsize);
    let total = st.blocks().saturating_mul(frsize);
    (free, total)
}

/// Parse `/proc/self/mountinfo` for mounted writable external/network backup destinations.
#[must_use]
pub fn parse_backup_destinations(mountinfo: &str, runtime_gvfs: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in mountinfo.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let bcols: Vec<&str> = before.split(' ').collect();
        let Some(raw_mp) = bcols.get(4) else { continue };
        let opts = bcols.get(5).copied().unwrap_or_default();
        if opts.split(',').any(|o| o == "ro") {
            continue;
        }
        let fstype = after.split(' ').next().unwrap_or_default();
        if matches!(fstype, "iso9660" | "udf" | "squashfs" | "tmpfs" | "devtmpfs" | "proc" | "sysfs") {
            continue;
        }
        let mp = raw_mp.replace("\\040", " ");
        let is_external = mp.starts_with("/run/media/")
            || mp.starts_with("/media/")
            || mp.starts_with("/mnt/")
            || runtime_gvfs.is_some_and(|g| mp.starts_with(&g.to_string_lossy().into_owned()));
        if is_external {
            let p = PathBuf::from(&mp);
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
    }
    paths
}

/// List all mounted external drives and network shares available as backup destinations.
#[must_use]
pub fn list_destinations() -> Vec<BackupDestination> {
    let gvfs = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("gvfs"));
    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return Vec::new();
    };
    parse_backup_destinations(&mountinfo, gvfs.as_deref())
        .into_iter()
        .filter(|p| p.is_dir())
        .map(|path| {
            let label = path.file_name().and_then(|n| n.to_str()).unwrap_or("Backup Drive").to_owned();
            let (free_bytes, total_bytes) = fs_space(&path);
            BackupDestination { path, label, free_bytes, total_bytes }
        })
        .collect()
}

fn walk_stats(root: &Path) -> (u64, u64) {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == MANIFEST_NAME {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    (files, bytes)
}

fn copy_tree_fallback(src: &Path, dst: &Path, prev: Option<&Path>) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    let entries = fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if EXCLUDE_PATTERNS.iter().any(|p| p == &name_s.as_ref()) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let prev_path = prev.map(|p| p.join(&name));
        let meta = fs::symlink_metadata(&src_path).map_err(|e| format!("stat {}: {e}", src_path.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_tree_fallback(&src_path, &dst_path, prev_path.as_deref())?;
        } else if meta.is_file() {
            let can_hardlink = prev_path.as_ref().is_some_and(|pp| {
                fs::metadata(pp).is_ok_and(|pm| {
                    pm.is_file() && pm.len() == meta.len() && pm.modified().ok() == meta.modified().ok()
                })
            });
            if can_hardlink
                && let Some(pp) = prev_path.as_ref()
                && fs::hard_link(pp, &dst_path).is_ok()
            {
                continue;
            }
            fs::copy(&src_path, &dst_path).map_err(|e| format!("copy {}: {e}", src_path.display()))?;
            if let Ok(mtime) = meta.modified()
                && let Ok(dst_file) = fs::File::open(&dst_path)
            {
                let _ = dst_file.set_modified(mtime);
            }
        }
    }
    Ok(())
}

/// Create a deduplicated incremental backup of the user's personal folders onto `destination`.
///
/// # Errors
/// Returns an error if `destination` is invalid, points inside `home`, or copying fails.
pub fn create_backup(home: &Path, destination: &Path) -> Result<BackupRecord, String> {
    if !destination.is_dir() {
        return Err(format!("Backup destination '{}' is not mounted or accessible", destination.display()));
    }
    let canon_home = fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let canon_dest = fs::canonicalize(destination).unwrap_or_else(|_| destination.to_path_buf());
    if canon_dest == canon_home || canon_dest.starts_with(&canon_home) {
        return Err("Backup destination must be outside your Home folder".to_owned());
    }

    let hostname = host_name();
    let host_dir = destination.join(BACKUP_ROOT_DIR).join(&hostname);
    fs::create_dir_all(&host_dir).map_err(|e| format!("could not create backup folder on drive: {e}"))?;

    let existing = list_backups(destination);
    let previous_snap = existing.first().map(|r| r.path.clone());

    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, mo, d, h, mi, s) = utc_ymdhms(secs);
    let base_id = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}");
    let created_at = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC");

    let mut id = base_id.clone();
    let mut snap_dir = host_dir.join(&id);
    if snap_dir.exists() {
        for n in 2_u32..=99 {
            let cand = format!("{base_id}-{n}");
            let cand_path = host_dir.join(&cand);
            if !cand_path.exists() {
                id = cand;
                snap_dir = cand_path;
                break;
            }
        }
    }
    fs::create_dir_all(&snap_dir).map_err(|e| format!("could not create snapshot folder: {e}"))?;

    let folders: Vec<String> =
        DEFAULT_FOLDERS.iter().filter(|f| home.join(f).is_dir()).map(|f| (*f).to_owned()).collect();

    let has_rsync = Path::new(RSYNC).is_file();
    for folder in &folders {
        let src = home.join(folder);
        let dst = snap_dir.join(folder);
        let prev_sub = previous_snap.as_ref().map(|p| p.join(folder)).filter(|p| p.is_dir());
        if has_rsync {
            let mut cmd = Command::new(RSYNC);
            cmd.arg("-a");
            for pat in EXCLUDE_PATTERNS {
                cmd.arg(format!("--exclude={pat}"));
            }
            if let Some(prev) = &prev_sub {
                cmd.arg(format!("--link-dest={}", prev.display()));
            }
            // Trailing slash copies folder contents cleanly into dst.
            fs::create_dir_all(&dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
            let mut src_slash = src.as_os_str().to_owned();
            src_slash.push("/");
            cmd.arg(src_slash).arg(&dst);
            let out = cmd.output().map_err(|e| format!("failed to run rsync: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(format!("Backup of {folder} failed: {err}"));
            }
        } else {
            copy_tree_fallback(&src, &dst, prev_sub.as_deref())?;
        }
    }

    let (file_count, total_bytes) = walk_stats(&snap_dir);
    let record = BackupRecord {
        id,
        created_at,
        hostname,
        file_count,
        total_bytes,
        folders,
        path: snap_dir.clone(),
        destination: destination.to_path_buf(),
    };
    let manifest_json = serde_json::to_string_pretty(&record).map_err(|e| format!("serialize backup manifest: {e}"))?;
    fs::write(snap_dir.join(MANIFEST_NAME), manifest_json).map_err(|e| format!("write backup manifest: {e}"))?;
    Ok(record)
}

/// List all completed NeoDesk backups found on `destination`, newest first.
#[must_use]
pub fn list_backups(destination: &Path) -> Vec<BackupRecord> {
    let root = destination.join(BACKUP_ROOT_DIR);
    let Ok(hosts) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    for host_entry in hosts.flatten() {
        let host_path = host_entry.path();
        if !host_path.is_dir() {
            continue;
        }
        let Ok(snaps) = fs::read_dir(&host_path) else { continue };
        for snap_entry in snaps.flatten() {
            let snap_path = snap_entry.path();
            let manifest_path = snap_path.join(MANIFEST_NAME);
            let Ok(text) = fs::read_to_string(&manifest_path) else { continue };
            if let Ok(mut rec) = serde_json::from_str::<BackupRecord>(&text) {
                rec.path = snap_path;
                rec.destination = destination.to_path_buf();
                records.push(rec);
            }
        }
    }
    records.sort_by(|a, b| b.id.cmp(&a.id));
    records
}

/// List all completed backups across every currently mounted backup destination, newest first.
#[must_use]
pub fn list_all_mounted_backups() -> Vec<BackupRecord> {
    let mut all = Vec::new();
    for dest in list_destinations() {
        all.extend(list_backups(&dest.path));
    }
    all.sort_by(|a, b| b.id.cmp(&a.id));
    all
}

/// Safely restore a completed backup into `<home>/Restored-Backup-<id>` without overwriting live files.
///
/// # Errors
/// Returns an error if `backup_dir` is missing its manifest or file copying fails.
pub fn restore_backup(backup_dir: &Path, home: &Path) -> Result<PathBuf, String> {
    let manifest_text = fs::read_to_string(backup_dir.join(MANIFEST_NAME))
        .map_err(|_| format!("'{}' is not a valid NeoDesk backup snapshot", backup_dir.display()))?;
    let record: BackupRecord =
        serde_json::from_str(&manifest_text).map_err(|e| format!("invalid backup manifest: {e}"))?;
    let safe_id: String = record.id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    if safe_id.is_empty() {
        return Err("backup manifest has empty ID".to_owned());
    }
    let restore_root = home.join(format!("Restored-Backup-{safe_id}"));
    fs::create_dir_all(&restore_root).map_err(|e| format!("create restore folder: {e}"))?;

    for folder in &record.folders {
        let src = backup_dir.join(folder);
        if !src.is_dir() {
            continue;
        }
        let dst = restore_root.join(folder);
        if Path::new(RSYNC).is_file() {
            fs::create_dir_all(&dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
            let mut src_slash = src.as_os_str().to_owned();
            src_slash.push("/");
            let out = Command::new(RSYNC)
                .args(["-a"])
                .arg(src_slash)
                .arg(&dst)
                .output()
                .map_err(|e| format!("run rsync restore: {e}"))?;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(format!("Restore of {folder} failed: {err}"));
            }
        } else {
            copy_tree_fallback(&src, &dst, None)?;
        }
    }
    Ok(restore_root)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn creates_incremental_hardlink_backups_lists_and_restores_safely() {
        let home = tempfile::tempdir().expect("home");
        let drive = tempfile::tempdir().expect("drive");
        fs::create_dir_all(home.path().join("Documents")).expect("docs");
        fs::create_dir_all(home.path().join("Pictures")).expect("pics");
        fs::write(home.path().join("Documents/report.txt"), "quarterly report v1").expect("doc");
        fs::write(home.path().join("Pictures/photo.jpg"), [0xff_u8, 0xd8, 0xff, 0x00]).expect("pic");

        // Refuses backing up into a subfolder of Home.
        let inside_home = home.path().join("BackupInside");
        fs::create_dir_all(&inside_home).expect("inside");
        assert!(create_backup(home.path(), &inside_home).is_err());

        // First backup creates snapshot + manifest.
        let first = create_backup(home.path(), drive.path()).expect("first backup");
        assert_eq!(first.file_count, 2);
        assert!(first.path.join(MANIFEST_NAME).is_file());
        assert_eq!(
            fs::read_to_string(first.path.join("Documents/report.txt")).expect("read first"),
            "quarterly report v1"
        );

        // Second backup hardlinks unchanged files to save space!
        let second = create_backup(home.path(), drive.path()).expect("second backup");
        assert_ne!(first.path, second.path);
        assert_eq!(second.file_count, 2);
        let ino1 = fs::metadata(first.path.join("Documents/report.txt")).expect("m1").ino();
        let ino2 = fs::metadata(second.path.join("Documents/report.txt")).expect("m2").ino();
        assert_eq!(ino1, ino2, "unchanged files must be deduplicated via hardlinks");

        // Listing returns newest first.
        let listed = list_backups(drive.path());
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, second.id);

        // Safe restore creates ~/Restored-Backup-<id> without touching live Documents.
        let restored = restore_backup(&second.path, home.path()).expect("restore");
        assert!(restored.starts_with(home.path()));
        assert_eq!(
            fs::read_to_string(restored.join("Documents/report.txt")).expect("restored doc"),
            "quarterly report v1"
        );
    }

    #[test]
    fn copy_tree_fallback_preserves_mtime_and_deduplicates_via_hardlinks() {
        let src = tempfile::tempdir().expect("src");
        let snap1 = tempfile::tempdir().expect("snap1");
        let snap2 = tempfile::tempdir().expect("snap2");
        let file = src.path().join("notes.txt");
        fs::write(&file, "unchanged backup payload").expect("write");
        let past = SystemTime::now().checked_sub(std::time::Duration::from_secs(120)).expect("past timestamp");
        fs::File::open(&file).expect("open").set_modified(past).expect("set past mtime");

        copy_tree_fallback(src.path(), snap1.path(), None).expect("snap1");
        copy_tree_fallback(src.path(), snap2.path(), Some(snap1.path())).expect("snap2");

        let ino1 = fs::metadata(snap1.path().join("notes.txt")).expect("m1").ino();
        let ino2 = fs::metadata(snap2.path().join("notes.txt")).expect("m2").ino();
        assert_eq!(ino1, ino2, "fallback backup must preserve mtime and hardlink unchanged files");
    }

    #[test]
    fn parses_writable_external_mountinfo_destinations() {
        let sample = "\
29 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw
88 29 8:1 / /run/media/randy/BackupUSB rw,nosuid,nodev - ext4 /dev/sdb1 rw
89 29 8:2 / /run/media/randy/ReadOnlyISO ro,nosuid,nodev - iso9660 /dev/sdc1 ro
90 29 0:55 / /mnt/NAS\\040Backup rw,relatime - cifs //nas/backup rw
";
        let found = parse_backup_destinations(sample, None);
        assert_eq!(found, vec![PathBuf::from("/run/media/randy/BackupUSB"), PathBuf::from("/mnt/NAS Backup")]);
    }
}
