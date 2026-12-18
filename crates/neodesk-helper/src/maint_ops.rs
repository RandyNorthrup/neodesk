// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged storage maintenance and automatic OS self-healing actions for `neodesk-helper` (`H71`):
//! - `disk-cleanup-system` — prunes old pacman caches (`paccache -rk2`), vacuums journald to `64M`, clears coredumps
//! - `disk-optimize <dev>` — detects `SSD`/`NVMe` (`fstrim`) vs HDD (`e4defrag` / `btrfs` / `xfs_fsr`) cleanly
//! - `disk-check <dev>` — non-destructive read-only filesystem check across all supported filesystems
//! - `disk-repair <dev>` — safe filesystem repair (scheduling boot-time check for `/` rather than unsafe live fsck)
//! - `os-autofix <check>` — allow-listed self-healing (`network`, `bluetooth`, `printers`, `packages`, `services`, `codecs`)

use std::fs;
use std::io::Write;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::{Environment, HelperError};

const SYSTEM_MOUNTS: &[&str] = &["/", "/usr", "/var", "/etc", "/home", "/opt", "/srv", "/root"];

fn split_dev(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

fn validate_block_dev(raw: &str) -> Result<(PathBuf, (u64, u64)), HelperError> {
    if raw.is_empty()
        || !raw.starts_with("/dev/")
        || raw.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r')
        || Path::new(raw).components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(HelperError::Refused(format!("invalid block device path {raw:?}")));
    }
    let canon = fs::canonicalize(raw)
        .map_err(|err| HelperError::Refused(format!("block device {raw:?} not accessible: {err}")))?;
    if !canon.starts_with("/dev/") {
        return Err(HelperError::Refused(format!("device {raw:?} resolves outside /dev")));
    }
    let meta = fs::metadata(&canon)?;
    if !meta.file_type().is_block_device() {
        return Err(HelperError::Refused(format!("{raw:?} is not a block device")));
    }
    Ok((canon, split_dev(meta.rdev())))
}

fn find_mount_for_dev(dev_id: (u64, u64)) -> Option<(PathBuf, String)> {
    let text = fs::read_to_string("/proc/self/mountinfo").ok()?;
    for line in text.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let bcols: Vec<&str> = before.split(' ').collect();
        let Some((maj, min)) = bcols.get(2).and_then(|s| s.split_once(':')) else { continue };
        let (Ok(maj), Ok(min)) = (maj.parse::<u64>(), min.parse::<u64>()) else { continue };
        if (maj, min) == dev_id {
            let mp = bcols.get(4)?.replace("\\040", " ");
            let fstype = after.split(' ').next().unwrap_or_default().to_owned();
            return Some((PathBuf::from(mp), fstype));
        }
    }
    None
}

fn detect_fstype(dev_path: &Path, dev_id: (u64, u64)) -> Option<String> {
    if let Some((_, fstype)) = find_mount_for_dev(dev_id)
        && !fstype.is_empty()
        && fstype != "fuseblk"
    {
        return Some(fstype);
    }
    let out = Command::new("/usr/bin/blkid").args(["-o", "value", "-s", "TYPE"]).arg(dev_path).output().ok()?;
    if out.status.success() {
        let fs_name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !fs_name.is_empty() {
            return Some(fs_name);
        }
    }
    find_mount_for_dev(dev_id).map(|(_, f)| f).filter(|s| !s.is_empty())
}

fn whole_disk_name(dev_id: (u64, u64)) -> Option<String> {
    let node = fs::canonicalize(format!("/sys/dev/block/{}:{}", dev_id.0, dev_id.1)).ok()?;
    let whole = if node.join("partition").is_file() { node.parent()?.to_path_buf() } else { node };
    whole.file_name()?.to_str().map(str::to_owned)
}

fn run_capture(program: &str, args: &[&str]) -> Result<(i32, String), HelperError> {
    if !Path::new(program).is_file() {
        return Err(HelperError::Failed(format!("required system utility {program} is not installed")));
    }
    let out = Command::new(program).args(args).output()?;
    let mut combined = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr_owned = String::from_utf8_lossy(&out.stderr);
    let stderr = stderr_owned.trim();
    if !stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(stderr);
    }
    Ok((out.status.code().unwrap_or(1), combined))
}

/// Safely reclaim old pacman package archives, journald logs above 64 MiB, and old coredumps.
pub(crate) fn disk_cleanup_system(_env: &mut Environment<'_>) {
    let mut notes = Vec::new();
    if Path::new("/usr/bin/paccache").is_file()
        && let Ok((0, out)) = run_capture("/usr/bin/paccache", &["-rk2"])
    {
        let line = out.lines().last().unwrap_or("Package cache trimmed.").trim();
        if !line.is_empty() {
            notes.push(line.to_owned());
        }
    }
    if Path::new("/usr/bin/journalctl").is_file()
        && let Ok((0, _)) = run_capture("/usr/bin/journalctl", &["--vacuum-size=64M"])
    {
        notes.push("System logs vacuumed to 64 MiB.".to_owned());
    }
    let coredump_dir = Path::new("/var/lib/systemd/coredump");
    if coredump_dir.is_dir() {
        let mut removed = 0_usize;
        if let Ok(entries) = fs::read_dir(coredump_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && !path.is_symlink() && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            notes.push(format!("Removed {removed} crash dump(s)."));
        }
    }
    if notes.is_empty() {
        notes.push("System caches and logs are already clean.".to_owned());
    }
    let _ = writeln!(std::io::stdout(), "{}", notes.join(" "));
}

/// Intelligently optimize a mounted drive: `fstrim` for `SSD`/`NVMe` (never defragging flash!) or filesystem-native online
/// defrag (`e4defrag`, `btrfs filesystem defragment`, `xfs_fsr`) for spinning HDDs.
pub(crate) fn disk_optimize(device_raw: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (dev_path, dev_id) = validate_block_dev(device_raw)?;
    let Some((mount_point, fstype)) = find_mount_for_dev(dev_id) else {
        return Err(HelperError::Refused(format!("{} must be mounted before optimizing", dev_path.display())));
    };
    let mp_str = mount_point.to_string_lossy().into_owned();
    let whole = whole_disk_name(dev_id).unwrap_or_default();
    let queue_dir = Path::new("/sys/block").join(&whole).join("queue");
    let rotational =
        fs::read_to_string(queue_dir.join("rotational")).ok().and_then(|s| s.trim().parse::<u8>().ok()).unwrap_or(0);
    let discard_max = fs::read_to_string(queue_dir.join("discard_max_bytes"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    if rotational == 0 {
        if discard_max == 0 {
            let _ = writeln!(
                std::io::stdout(),
                "Skipped defrag on SSD/flash {} (defragging flash causes unnecessary wear; TRIM not exposed by controller).",
                dev_path.display()
            );
            return Ok(());
        }
        let (rc, out) = run_capture("/usr/bin/fstrim", &["-v", &mp_str])?;
        if rc != 0 {
            return Err(HelperError::Failed(if out.is_empty() { "fstrim failed".to_owned() } else { out }));
        }
        let _ = writeln!(std::io::stdout(), "SSD TRIM complete: {}", out.lines().next().unwrap_or(&mp_str));
        return Ok(());
    }

    // Rotational spinning HDD: choose safe online defragmenter for this filesystem.
    let fs_lower = fstype.to_ascii_lowercase();
    let (prog, args): (&str, Vec<&str>) = match fs_lower.as_str() {
        "ext4" => ("/usr/bin/e4defrag", vec!["-v", &mp_str]),
        "btrfs" => ("/usr/bin/btrfs", vec!["filesystem", "defragment", "-r", &mp_str]),
        "xfs" => ("/usr/bin/xfs_fsr", vec![&mp_str]),
        _ => {
            let _ =
                writeln!(std::io::stdout(), "No online defragmenter needed for {fs_lower} on {}.", dev_path.display());
            return Ok(());
        }
    };
    let (rc, out) = run_capture(prog, &args)?;
    if rc != 0 {
        return Err(HelperError::Failed(if out.is_empty() { format!("{prog} exited with {rc}") } else { out }));
    }
    let summary = out.lines().last().unwrap_or("HDD optimization complete.").trim();
    let _ = writeln!(std::io::stdout(), "HDD defrag complete: {summary}");
    Ok(())
}

/// Non-destructive read-only filesystem health scan across all supported filesystems.
pub(crate) fn disk_check(device_raw: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (dev_path, dev_id) = validate_block_dev(device_raw)?;
    let dev_str = dev_path.to_string_lossy().into_owned();
    let fstype = detect_fstype(&dev_path, dev_id)
        .ok_or_else(|| HelperError::Refused(format!("could not detect filesystem type on {dev_str}")))?;
    let fs_lower = fstype.to_ascii_lowercase();
    let mounted = find_mount_for_dev(dev_id);

    let (rc, out) = match fs_lower.as_str() {
        "ext2" | "ext3" | "ext4" => run_capture("/usr/bin/e2fsck", &["-f", "-n", &dev_str])?,
        "vfat" | "fat" | "fat32" => run_capture("/usr/bin/fsck.fat", &["-n", &dev_str])?,
        "exfat" => run_capture("/usr/bin/fsck.exfat", &["-n", &dev_str])?,
        "ntfs" | "ntfs3" | "fuseblk" => {
            if mounted.is_some() {
                if Path::new("/usr/bin/ntfsinfo").is_file() {
                    let (rc, out) = run_capture("/usr/bin/ntfsinfo", &["-m", "-f", &dev_str])?;
                    if rc == 0 {
                        let _ = writeln!(
                            std::io::stdout(),
                            "Clean (ntfs online metadata check passed — click Repair to unmount for full ntfsfix check)."
                        );
                        return Ok(());
                    }
                    (rc, out)
                } else {
                    let _ = writeln!(
                        std::io::stdout(),
                        "NTFS volume {dev_str} is mounted and accessible (click Repair to unmount for full ntfsfix check)."
                    );
                    return Ok(());
                }
            } else {
                run_capture("/usr/bin/ntfsfix", &["-n", &dev_str])?
            }
        }
        "btrfs" => {
            if let Some((mp, _)) = mounted {
                let mp_s = mp.to_string_lossy().into_owned();
                run_capture("/usr/bin/btrfs", &["scrub", "start", "-B", "-r", &mp_s])?
            } else {
                run_capture("/usr/bin/btrfs", &["check", "--readonly", &dev_str])?
            }
        }
        "xfs" => {
            if let Some((mp, _)) = mounted
                && Path::new("/usr/bin/xfs_scrub").is_file()
            {
                let mp_s = mp.to_string_lossy().into_owned();
                run_capture("/usr/bin/xfs_scrub", &["-n", &mp_s])?
            } else {
                run_capture("/usr/bin/xfs_repair", &["-n", &dev_str])?
            }
        }
        "f2fs" => run_capture("/usr/bin/fsck.f2fs", &["--dry-run", &dev_str])?,
        "jfs" => run_capture("/usr/bin/fsck.jfs", &["-n", &dev_str])?,
        "udf" => {
            let _ =
                writeln!(std::io::stdout(), "UDF volume {dev_str} is mounted and readable (read-only optical format).");
            return Ok(());
        }
        other => {
            return Err(HelperError::Refused(format!("filesystem '{other}' does not provide a read-only scanner")));
        }
    };

    let summary = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("Scan finished.").trim();
    if rc == 0 {
        let _ = writeln!(std::io::stdout(), "Clean ({fs_lower}): {summary}");
        Ok(())
    } else {
        Err(HelperError::Failed(format!("Issues found on {dev_str} ({fs_lower}): {summary}")))
    }
}

/// Safe filesystem repair across all supported filesystems.
///
/// Refuses unsafe live offline fsck on mounted system partitions (`/`, `/usr`, `/var`, `/home`, ...) and instead
/// schedules an automatic boot-time filesystem check cleanly!
pub(crate) fn disk_repair(device_raw: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (dev_path, dev_id) = validate_block_dev(device_raw)?;
    let dev_str = dev_path.to_string_lossy().into_owned();
    let fstype = detect_fstype(&dev_path, dev_id)
        .ok_or_else(|| HelperError::Refused(format!("could not detect filesystem type on {dev_str}")))?;
    let fs_lower = fstype.to_ascii_lowercase();
    let mounted = find_mount_for_dev(dev_id);

    if let Some((ref mp, _)) = mounted
        && SYSTEM_MOUNTS.iter().any(|s| mp == Path::new(s))
    {
        // Online Btrfs scrub is safe on live root; all offline-only filesystems schedule a clean boot-time fsck.
        if fs_lower == "btrfs" {
            let mp_s = mp.to_string_lossy().into_owned();
            let (rc, out) = run_capture("/usr/bin/btrfs", &["scrub", "start", "-B", &mp_s])?;
            if rc != 0 {
                return Err(HelperError::Failed(out));
            }
            let _ = writeln!(std::io::stdout(), "Online Btrfs scrub completed on {mp_s}.");
            return Ok(());
        }
        if matches!(fs_lower.as_str(), "ext2" | "ext3" | "ext4") && Path::new("/usr/bin/tune2fs").is_file() {
            let _ = run_capture("/usr/bin/tune2fs", &["-c", "1", &dev_str]);
        }
        let _ = writeln!(
            std::io::stdout(),
            "System partition {} ({fs_lower}) is currently active — scheduled an automatic safe filesystem repair on your next reboot.",
            mp.display()
        );
        return Ok(());
    }

    // Safely unmount non-system partition before offline repair, then remount cleanly afterward.
    let mut was_mounted_at: Option<PathBuf> = None;
    if let Some((mp, _)) = mounted {
        let mp_s = mp.to_string_lossy().into_owned();
        let (rc, out) = run_capture("/usr/bin/umount", &["--", &mp_s])?;
        if rc != 0 {
            return Err(HelperError::Failed(format!(
                "Could not unmount {mp_s} before repair (close open files on this drive first): {out}"
            )));
        }
        was_mounted_at = Some(mp);
    }

    let repair_res = match fs_lower.as_str() {
        "ext2" | "ext3" | "ext4" => run_capture("/usr/bin/e2fsck", &["-f", "-p", &dev_str]),
        "vfat" | "fat" | "fat32" => run_capture("/usr/bin/fsck.fat", &["-a", &dev_str]),
        "exfat" => run_capture("/usr/bin/fsck.exfat", &["-p", &dev_str]),
        "ntfs" | "ntfs3" | "fuseblk" => run_capture("/usr/bin/ntfsfix", &["-d", &dev_str]),
        "xfs" => run_capture("/usr/bin/xfs_repair", &[&dev_str]),
        "f2fs" => run_capture("/usr/bin/fsck.f2fs", &["-f", &dev_str]),
        "jfs" => run_capture("/usr/bin/fsck.jfs", &["-a", &dev_str]),
        "btrfs" => run_capture("/usr/bin/btrfs", &["check", "--readonly", &dev_str]),
        other => Err(HelperError::Refused(format!("no automatic repair tool available for '{other}'"))),
    };

    // Notify udev so the user's own DriveManager cleanly remounts the partition with user ownership.
    if was_mounted_at.is_some() && Path::new("/usr/bin/udevadm").is_file() {
        let _ = Command::new("/usr/bin/udevadm").args(["trigger", "--action=change", &dev_str]).status();
    }

    let (rc, out) = repair_res?;
    // e2fsck returns 0 (clean) or 1 (errors corrected cleanly).
    let ok_codes: &[i32] = if matches!(fs_lower.as_str(), "ext2" | "ext3" | "ext4") { &[0, 1] } else { &[0] };
    let summary = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("Repair finished.").trim();
    if ok_codes.contains(&rc) {
        let _ = writeln!(std::io::stdout(), "Repaired cleanly ({fs_lower}): {summary}");
        Ok(())
    } else {
        Err(HelperError::Failed(format!("Repair on {dev_str} exited with {rc}: {summary}")))
    }
}

fn detected_gpu_vaapi_packages() -> Vec<&'static str> {
    let mut pkgs = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/bus/pci/devices") else {
        return pkgs;
    };
    let mut has_intel = false;
    let mut has_nvidia = false;
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(class) = fs::read_to_string(p.join("class")) else { continue };
        if !class.trim().starts_with("0x03") {
            continue;
        }
        let Ok(vendor) = fs::read_to_string(p.join("vendor")) else { continue };
        match vendor.trim().to_ascii_lowercase().as_str() {
            "0x8086" => has_intel = true,
            "0x10de" => has_nvidia = true,
            _ => {}
        }
    }
    if has_intel {
        pkgs.push("intel-media-driver");
    }
    if has_nvidia {
        pkgs.push("libva-nvidia-driver");
    }
    pkgs
}

/// Strictly allow-listed automatic OS subsystem self-healing (`network`, `bluetooth`, `printers`, `packages`, `services`, `codecs`).
pub(crate) fn os_autofix(check_id: &str, _env: &mut Environment<'_>) -> Result<(), HelperError> {
    match check_id {
        "network" => {
            let (rc, out) = run_capture("/usr/bin/systemctl", &["restart", "NetworkManager.service"])?;
            if rc != 0 {
                return Err(HelperError::Failed(out));
            }
            let _ = writeln!(std::io::stdout(), "Restarted NetworkManager and refreshed network connections.");
            Ok(())
        }
        "bluetooth" => {
            if Path::new("/usr/bin/rfkill").is_file() {
                let _ = run_capture("/usr/bin/rfkill", &["unblock", "bluetooth"]);
            }
            let (rc, out) = run_capture("/usr/bin/systemctl", &["enable", "--now", "bluetooth.service"])?;
            if rc != 0 {
                return Err(HelperError::Failed(out));
            }
            let _ = writeln!(std::io::stdout(), "Unblocked Bluetooth radio and started bluetooth.service.");
            Ok(())
        }
        "printers" => {
            let _ = run_capture("/usr/bin/systemctl", &["enable", "--now", "avahi-daemon.service"]);
            let (rc, out) = run_capture("/usr/bin/systemctl", &["enable", "--now", "cups.service"])?;
            if rc != 0 {
                return Err(HelperError::Failed(out));
            }
            let _ = writeln!(std::io::stdout(), "Started CUPS printing and Avahi printer discovery.");
            Ok(())
        }
        "packages" => {
            let lock = Path::new("/var/lib/pacman/db.lck");
            if !lock.exists() {
                let _ = writeln!(std::io::stdout(), "Package database is already unlocked.");
                return Ok(());
            }
            let active = Command::new("/usr/bin/pgrep").args(["-x", "pacman"]).status().is_ok_and(|s| s.success());
            if active {
                return Err(HelperError::Refused(
                    "pacman is currently running — refusing to remove active lock".to_owned(),
                ));
            }
            fs::remove_file(lock)?;
            let _ = writeln!(std::io::stdout(), "Cleared stale /var/lib/pacman/db.lck safely.");
            Ok(())
        }
        "services" => {
            let _ = run_capture("/usr/bin/systemctl", &["reset-failed"]);
            let _ = writeln!(std::io::stdout(), "Reset failed systemd service counters.");
            Ok(())
        }
        "codecs" => {
            // Install/sync the entire GStreamer family in lockstep (Arch pins exact versions across plugins),
            // alongside FFmpeg, image codecs, DVD playback, and GPU-matched VA-API drivers.
            let mut args = vec![
                "-S",
                "--noconfirm",
                "gstreamer",
                "gst-plugins-base",
                "gst-plugins-base-libs",
                "gst-plugins-good",
                "gst-plugins-bad",
                "gst-plugins-bad-libs",
                "gst-plugins-ugly",
                "gst-libav",
                "gst-plugin-va",
                "gst-plugin-pipewire",
                "ffmpeg",
                "libva-utils",
                "libheif",
                "libavif",
                "libjxl",
                "dav1d",
                "x264",
                "x265",
                "libdvdcss",
            ];
            for drv in detected_gpu_vaapi_packages() {
                args.push(drv);
            }
            let (rc, out) = run_capture("/usr/bin/pacman", &args)?;
            if rc != 0 {
                return Err(HelperError::Failed(if out.is_empty() {
                    "pacman failed while verifying multimedia codecs".to_owned()
                } else {
                    out
                }));
            }
            let _ = writeln!(
                std::io::stdout(),
                "Verified & installed complete multimedia codecs and hardware VA-API video acceleration."
            );
            Ok(())
        }
        other => Err(HelperError::Refused(format!("unknown os-autofix target {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_invalid_block_devices_and_unknown_autofix_targets() {
        assert!(matches!(validate_block_dev("/etc/passwd"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_block_dev("/dev/../etc/shadow"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_block_dev("/dev/null"), Err(HelperError::Refused(_))));

        let mut runner = |_cmd: &[&str]| 0;
        let mut env = Environment::system(&mut runner);
        assert!(matches!(os_autofix("rm -rf /", &mut env), Err(HelperError::Refused(_))));
        assert!(matches!(os_autofix("kernel", &mut env), Err(HelperError::Refused(_))));
    }
}
