// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic pre-update & manual Btrfs recovery snapshots with Limine boot-menu rollback sync (`H131`).
//!
//! - `snapshot-create <reason>` — creates a copy-on-write bootable Btrfs snapshot at `/.snapshots/neodesk-YYYYMMDD-HHMMSS-<reason>`,
//!   prunes older `pre-update` snapshots keeping the 5 newest (never pruning `manual` snapshots), and syncs Limine's
//!   `/System Snapshots (Rollback)` submenu so holding Shift at boot recovers in one click.
//!   On non-Btrfs root filesystems (e.g. ext4), exits `0` cleanly so pacman upgrades are never blocked.
//! - `snapshot-delete <name>` — strictly validates `neodesk-YYYYMMDD-HHMMSS-<reason>`, removes the Btrfs subvolume,
//!   and refreshes `limine.conf`.
//! - `snapshot-sync-limine` — idempotently regenerates the `# BEGIN NEODESK SNAPSHOTS` … `# END NEODESK SNAPSHOTS`
//!   section inside `limine.conf`.

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Environment, HelperError};

const MAX_AUTO_PRE_UPDATE_SNAPSHOTS: usize = 5;
const MAX_LIMINE_SNAPSHOT_ENTRIES: usize = 10;
const MAX_REASON_LEN: usize = 32;
const BEGIN_MARKER: &str = "# BEGIN NEODESK SNAPSHOTS";
const END_MARKER: &str = "# END NEODESK SNAPSHOTS";

const SYSTEM_LIMINE_CANDIDATES: &[&str] =
    &["/boot/limine/limine.conf", "/boot/EFI/limine/limine.conf", "/boot/limine.conf"];

/// Validate a snapshot reason label (`1..=32` lowercase ASCII alphanumeric, `-`, `_`).
pub(crate) fn valid_reason(reason: &str) -> bool {
    !reason.is_empty()
        && reason.len() <= MAX_REASON_LEN
        && reason.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Validate a NeoDesk snapshot directory name (`neodesk-YYYYMMDD-HHMMSS-<reason>`).
pub(crate) fn valid_snapshot_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("neodesk-") else {
        return false;
    };
    let bytes = rest.as_bytes();
    if bytes.len() < 17 || bytes[8] != b'-' || bytes[15] != b'-' {
        return false;
    }
    let date_ok = bytes[0..8].iter().all(u8::is_ascii_digit);
    let time_ok = bytes[9..15].iter().all(u8::is_ascii_digit);
    let reason = &rest[16..];
    date_ok && time_ok && valid_reason(reason)
}

/// Parse `/proc/self/mountinfo` to determine whether `/` is mounted on Btrfs.
pub(crate) fn root_is_btrfs(proc_mounts: &Path) -> bool {
    let Ok(text) = fs::read_to_string(proc_mounts) else {
        return false;
    };
    for line in text.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let bcols: Vec<&str> = before.split(' ').collect();
        if bcols.get(4).copied() == Some("/") {
            let fstype = after.split(' ').next().unwrap_or_default();
            if fstype.eq_ignore_ascii_case("btrfs") {
                return true;
            }
        }
    }
    false
}

/// Convert UNIX epoch seconds to UTC `(year, month, day, hour, minute, second)` using Howard Hinnant's civil calendar.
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

fn format_timestamp_now() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, mo, d, h, mi, s) = utc_ymdhms(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

fn format_limine_label(name: &str) -> String {
    let Some(rest) = name.strip_prefix("neodesk-") else {
        return name.to_owned();
    };
    if rest.len() < 17 {
        return name.to_owned();
    }
    let y = &rest[0..4];
    let mo = &rest[4..6];
    let d = &rest[6..8];
    let h = &rest[9..11];
    let mi = &rest[11..13];
    let s = &rest[13..15];
    let reason = &rest[16..];
    let pretty_reason = match reason {
        "pre-update" => "Before update",
        "manual" => "Manual snapshot",
        other => other,
    };
    format!("{y}-{mo}-{d} {h}:{mi}:{s} ({pretty_reason})")
}

fn list_neodesk_snapshots(snapshots_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(snapshots_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if !ft.is_dir() || ft.is_symlink() {
                return None;
            }
            let name = e.file_name().to_str()?.to_owned();
            valid_snapshot_name(&name).then_some(name)
        })
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    names
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LimineKernelEntry {
    kernel_path: String,
    module_path: String,
    cmdline: String,
}

fn parse_primary_limine_entry(text: &str) -> Option<LimineKernelEntry> {
    let mut best: Option<LimineKernelEntry> = None;
    let mut current_title = String::new();
    let mut kernel_path = String::new();
    let mut module_path = String::new();
    let mut cmdline = String::new();
    let mut is_linux = false;

    let flush =
        |title: &str, is_linux: bool, kernel: &str, module: &str, cmd: &str, best: &mut Option<LimineKernelEntry>| {
            if !is_linux || kernel.is_empty() || cmd.is_empty() {
                return;
            }
            let candidate = LimineKernelEntry {
                kernel_path: kernel.to_owned(),
                module_path: module.to_owned(),
                cmdline: cmd.to_owned(),
            };
            if title == "/NeoDesk OS" || (best.is_none() && !title.starts_with("//")) {
                *best = Some(candidate);
            }
        };

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('/') && !trimmed.starts_with("//") {
            flush(&current_title, is_linux, &kernel_path, &module_path, &cmdline, &mut best);
            trimmed.clone_into(&mut current_title);
            kernel_path.clear();
            module_path.clear();
            cmdline.clear();
            is_linux = false;
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "protocol" => is_linux = val.eq_ignore_ascii_case("linux"),
                "kernel_path" => val.clone_into(&mut kernel_path),
                "module_path" => val.clone_into(&mut module_path),
                "cmdline" => val.clone_into(&mut cmdline),
                _ => {}
            }
        }
    }
    flush(&current_title, is_linux, &kernel_path, &module_path, &cmdline, &mut best);
    best
}

fn rewrite_cmdline_for_snapshot(cmdline: &str, snapshot_name: &str) -> String {
    let subvol_target = format!("subvol=@snapshots/{snapshot_name}");
    let mut replaced = false;
    let tokens: Vec<String> = cmdline
        .split_whitespace()
        .map(|tok| {
            if let Some(flags) = tok.strip_prefix("rootflags=") {
                replaced = true;
                let parts: Vec<String> = flags
                    .split(',')
                    .map(|p| if p.starts_with("subvol=") { subvol_target.clone() } else { p.to_owned() })
                    .collect();
                let joined = if parts.iter().any(|p| p.starts_with("subvol=")) {
                    parts.join(",")
                } else if flags.is_empty() {
                    subvol_target.clone()
                } else {
                    format!("{subvol_target},{flags}")
                };
                format!("rootflags={joined}")
            } else {
                tok.to_owned()
            }
        })
        .collect();
    if replaced { tokens.join(" ") } else { format!("rootflags={subvol_target} {cmdline}") }
}

fn strip_snapshot_block(text: &str) -> String {
    let mut kept = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == BEGIN_MARKER {
            inside = true;
            continue;
        }
        if trimmed == END_MARKER {
            inside = false;
            continue;
        }
        if !inside {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() { String::new() } else { format!("{}\n", kept.join("\n")) }
}

fn resolve_limine_conf(env: &Environment<'_>) -> Option<PathBuf> {
    if env.limine_conf.is_file() {
        return Some(env.limine_conf.clone());
    }
    if env.limine_conf == Path::new(SYSTEM_LIMINE_CANDIDATES[0]) {
        for cand in &SYSTEM_LIMINE_CANDIDATES[1..] {
            let p = Path::new(cand);
            if p.is_file() {
                return Some(p.to_path_buf());
            }
        }
    }
    None
}

/// Regenerate the Limine `/System Snapshots (Rollback)` submenu from `/.snapshots/neodesk-*`.
pub(crate) fn snapshot_sync_limine(env: &Environment<'_>) -> Result<(), HelperError> {
    let Some(conf_path) = resolve_limine_conf(env) else {
        return Ok(());
    };
    let existing = fs::read_to_string(&conf_path)?;
    let base = strip_snapshot_block(&existing);
    let snapshots = list_neodesk_snapshots(&env.snapshots_dir);

    let mut rendered = base.clone();
    if !snapshots.is_empty()
        && let Some(primary) = parse_primary_limine_entry(&base)
    {
        rendered.push('\n');
        let _ = writeln!(rendered, "{BEGIN_MARKER}");
        let _ = writeln!(rendered, "/System Snapshots (Rollback)");
        for snap in snapshots.iter().take(MAX_LIMINE_SNAPSHOT_ENTRIES) {
            let label = format_limine_label(snap);
            let snap_cmd = rewrite_cmdline_for_snapshot(&primary.cmdline, snap);
            let _ = writeln!(rendered, "    //{label}");
            let _ = writeln!(rendered, "        protocol: linux");
            let _ = writeln!(rendered, "        kernel_path: {}", primary.kernel_path);
            if !primary.module_path.is_empty() {
                let _ = writeln!(rendered, "        module_path: {}", primary.module_path);
            }
            let _ = writeln!(rendered, "        cmdline: {snap_cmd}");
        }
        let _ = writeln!(rendered, "{END_MARKER}");
    }

    if rendered != existing {
        let tmp = conf_path.with_extension("conf.neodesk-tmp");
        fs::write(&tmp, rendered.as_bytes())?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644));
        fs::rename(&tmp, &conf_path)?;
    }
    Ok(())
}

/// Create a bootable copy-on-write Btrfs snapshot of `/` at `/.snapshots/neodesk-YYYYMMDD-HHMMSS-<reason>`,
/// prune old `pre-update` snapshots (keeping the 5 newest), and update Limine's boot menu.
pub(crate) fn snapshot_create(reason: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !valid_reason(reason) {
        return Err(HelperError::Refused(format!(
            "invalid snapshot reason {reason:?} (use 1..=32 lowercase letters, digits, '-' or '_')"
        )));
    }
    if !root_is_btrfs(&env.proc_mounts) {
        let _ = writeln!(std::io::stdout(), "Root filesystem is not Btrfs — skipping snapshot.");
        return Ok(());
    }
    if !env.use_mock_stdin_exec && !env.btrfs_bin.is_file() {
        return Err(HelperError::Failed("btrfs-progs (/usr/bin/btrfs) is not installed".to_owned()));
    }

    fs::create_dir_all(&env.snapshots_dir)?;
    let _ = fs::set_permissions(&env.snapshots_dir, fs::Permissions::from_mode(0o755));

    let stamp = format_timestamp_now();
    let mut name = format!("neodesk-{stamp}-{reason}");
    let mut target = env.snapshots_dir.join(&name);
    if target.exists() {
        for suffix in 2_u32..=99 {
            let candidate_reason = format!("{reason}-{suffix}");
            if valid_reason(&candidate_reason) {
                let candidate_name = format!("neodesk-{stamp}-{candidate_reason}");
                let candidate_path = env.snapshots_dir.join(&candidate_name);
                if !candidate_path.exists() {
                    name = candidate_name;
                    target = candidate_path;
                    break;
                }
            }
        }
    }

    let btrfs_str = env.btrfs_bin.to_string_lossy().into_owned();
    let target_str = target.to_string_lossy().into_owned();
    let code = (env.run)(&[&btrfs_str, "subvolume", "snapshot", "/", &target_str]);
    if code != 0 {
        return Err(HelperError::Failed(format!("btrfs subvolume snapshot failed with exit status {code}")));
    }
    if env.use_mock_stdin_exec && !target.exists() {
        fs::create_dir_all(&target)?;
    }

    // Prune automatic pre-update snapshots beyond retention limit while always keeping manual snapshots.
    if reason == "pre-update" {
        let auto_snaps: Vec<String> =
            list_neodesk_snapshots(&env.snapshots_dir).into_iter().filter(|s| s.ends_with("-pre-update")).collect();
        for old in auto_snaps.iter().skip(MAX_AUTO_PRE_UPDATE_SNAPSHOTS) {
            let old_path = env.snapshots_dir.join(old);
            let old_str = old_path.to_string_lossy().into_owned();
            let del_rc = (env.run)(&[&btrfs_str, "subvolume", "delete", &old_str]);
            if del_rc == 0 && env.use_mock_stdin_exec && old_path.exists() {
                let _ = fs::remove_dir_all(&old_path);
            }
        }
    }

    snapshot_sync_limine(env)?;
    let _ = writeln!(std::io::stdout(), "Created recovery snapshot {name} (hold Shift at boot to roll back).");
    Ok(())
}

/// Delete a validated NeoDesk Btrfs recovery snapshot and refresh Limine's boot menu.
pub(crate) fn snapshot_delete(name: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !valid_snapshot_name(name) {
        return Err(HelperError::Refused(format!("invalid snapshot name {name:?}")));
    }
    let target = env.snapshots_dir.join(name);
    let meta =
        fs::symlink_metadata(&target).map_err(|_| HelperError::Refused(format!("snapshot '{name}' does not exist")))?;
    if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
        return Err(HelperError::Refused(format!("'{name}' is not a valid snapshot directory")));
    }

    let btrfs_str = env.btrfs_bin.to_string_lossy().into_owned();
    let target_str = target.to_string_lossy().into_owned();
    let code = (env.run)(&[&btrfs_str, "subvolume", "delete", &target_str]);
    if code != 0 {
        return Err(HelperError::Failed(format!("btrfs subvolume delete failed with exit status {code}")));
    }
    if env.use_mock_stdin_exec && target.exists() {
        fs::remove_dir_all(&target)?;
    }

    snapshot_sync_limine(env)?;
    let _ = writeln!(std::io::stdout(), "Deleted recovery snapshot {name}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_reasons_names_and_civil_dates() {
        assert!(valid_reason("pre-update"));
        assert!(valid_reason("manual"));
        assert!(!valid_reason(""));
        assert!(!valid_reason("../evil"));
        assert!(!valid_reason("PreUpdate"));
        assert!(!valid_reason("a b"));

        assert!(valid_snapshot_name("neodesk-20261218-034512-pre-update"));
        assert!(valid_snapshot_name("neodesk-20261218-034512-manual"));
        assert!(!valid_snapshot_name("../neodesk-20261218-034512-manual"));
        assert!(!valid_snapshot_name("neodesk-20261218-034512-"));
        assert!(!valid_snapshot_name("other-20261218-034512-manual"));

        assert_eq!(utc_ymdhms(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_ymdhms(1_766_016_000), (2025, 12, 18, 0, 0, 0));
    }

    #[test]
    fn rewrites_limine_cmdline_and_parses_primary_entry() {
        let sample = "\
timeout: 0
quiet: yes

/NeoDesk OS
    protocol: linux
    kernel_path: boot():/vmlinuz-linux-zen
    module_path: boot():/initramfs-linux-zen.img
    cmdline: root=UUID=ABC-123 rootflags=subvol=@,compress=zstd rw quiet splash

/NeoDesk OS (Fallback Kernel)
    protocol: linux
    kernel_path: boot():/vmlinuz-linux-lts
    module_path: boot():/initramfs-linux-lts.img
    cmdline: root=UUID=ABC-123 rootflags=subvol=@ rw quiet splash
";
        let primary = parse_primary_limine_entry(sample).expect("primary");
        assert_eq!(primary.kernel_path, "boot():/vmlinuz-linux-zen");
        assert_eq!(primary.module_path, "boot():/initramfs-linux-zen.img");

        let rewritten = rewrite_cmdline_for_snapshot(&primary.cmdline, "neodesk-20261218-034512-pre-update");
        assert!(rewritten.contains("rootflags=subvol=@snapshots/neodesk-20261218-034512-pre-update,compress=zstd"));
        assert!(rewritten.contains("root=UUID=ABC-123"));
        assert!(rewritten.contains("rw quiet splash"));
    }

    #[test]
    fn snapshot_create_prunes_pre_update_keeps_manual_and_syncs_limine() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mounts = dir.path().join("mountinfo");
        let snaps = dir.path().join("snapshots");
        let limine = dir.path().join("limine.conf");
        fs::create_dir_all(&snaps).expect("snaps");
        fs::write(
            &limine,
            "timeout: 0\n\n/NeoDesk OS\n    protocol: linux\n    kernel_path: boot():/vmlinuz-linux-zen\n    module_path: boot():/initramfs-linux-zen.img\n    cmdline: root=UUID=1111 rootflags=subvol=@ rw quiet splash\n",
        )
        .expect("limine");

        // Non-Btrfs root exits cleanly without invoking btrfs.
        fs::write(&mounts, "29 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw\n").expect("ext4 mountinfo");
        let calls = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = crate::tests::test_env_with_snapshots(dir.path(), &mounts, &snaps, &limine, &mut run);
        assert_eq!(crate::run_with(&["snapshot-create".into(), "pre-update".into()], &mut env), crate::EXIT_OK);
        assert!(calls.borrow().is_empty());

        // Switch to Btrfs root and pre-populate 5 older pre-update + 1 manual snapshot.
        fs::write(&mounts, "29 1 0:26 /@ / rw,relatime - btrfs /dev/nvme0n1p2 rw,subvol=/@\n").expect("btrfs");
        for old in [
            "neodesk-20260101-010000-pre-update",
            "neodesk-20260102-010000-pre-update",
            "neodesk-20260103-010000-pre-update",
            "neodesk-20260104-010000-pre-update",
            "neodesk-20260105-010000-pre-update",
            "neodesk-20251201-010000-manual",
        ] {
            fs::create_dir_all(snaps.join(old)).expect("seed snap");
        }

        assert_eq!(crate::run_with(&["snapshot-create".into(), "pre-update".into()], &mut env), crate::EXIT_OK);
        // Oldest pre-update pruned (now 5 pre-update remain), manual snapshot untouched!
        assert!(!snaps.join("neodesk-20260101-010000-pre-update").exists());
        assert!(snaps.join("neodesk-20251201-010000-manual").exists());

        let updated_limine = fs::read_to_string(&limine).expect("limine updated");
        assert!(updated_limine.contains(BEGIN_MARKER));
        assert!(updated_limine.contains("/System Snapshots (Rollback)"));
        assert!(updated_limine.contains("rootflags=subvol=@snapshots/neodesk-20251201-010000-manual"));
        assert!(updated_limine.contains("2025-12-01 01:00:00 (Manual snapshot)"));
        assert!(updated_limine.contains(END_MARKER));

        // Reject hostile delete names and allow valid delete (which updates limine.conf too).
        assert_eq!(crate::run_with(&["snapshot-delete".into(), "../root".into()], &mut env), crate::EXIT_REFUSED);
        assert_eq!(
            crate::run_with(&["snapshot-delete".into(), "neodesk-20251201-010000-manual".into()], &mut env),
            crate::EXIT_OK
        );
        assert!(!snaps.join("neodesk-20251201-010000-manual").exists());
        let after_del = fs::read_to_string(&limine).expect("limine after del");
        assert!(!after_del.contains("neodesk-20251201-010000-manual"));
    }
}
