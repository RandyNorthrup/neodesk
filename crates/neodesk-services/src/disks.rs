// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Enterprise Disks, SMART health, and Btrfs/Snapper snapshot inspection.
//!
//! Pure on-demand queries with zero background timers or polling: callers invoke [`list_block_devices`],
//! [`read_smart_health`], or [`list_snapshots`] only when a user opens disk diagnostics or runs a check.

use std::path::Path;
use std::process::Command;

use serde::Deserialize;

/// System `lsblk` binary.
pub const LSBLK: &str = "/usr/bin/lsblk";
/// System `smartctl` binary (optional `smartmontools` package).
pub const SMARTCTL: &str = "/usr/bin/smartctl";
/// System `snapper` binary (optional `snapper` package).
pub const SNAPPER: &str = "/usr/bin/snapper";
/// System `btrfs` binary (optional `btrfs-progs` package).
pub const BTRFS: &str = "/usr/bin/btrfs";

/// A block device or partition reported by `lsblk`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDevice {
    /// Kernel device name (`nvme0n1`, `sda1`).
    pub name: String,
    /// Full `/dev/...` path.
    pub path: String,
    /// Hardware model string when available.
    pub model: Option<String>,
    /// Capacity in bytes.
    pub size_bytes: u64,
    /// Filesystem type (`ext4`, `btrfs`, `crypto_LUKS`, `vfat`, `ntfs`, `BitLocker`, `apfs`, ...).
    pub fstype: Option<String>,
    /// Filesystem volume label when available (`Windows`, `Macintosh HD`, `Time Machine`, ...).
    pub label: Option<String>,
    /// Partition table label (`PARTLABEL`) when available.
    pub partlabel: Option<String>,
    /// Active mount point when mounted.
    pub mountpoint: Option<String>,
    /// Whether the media is removable.
    pub removable: bool,
    /// Whether the device is rotational (`true` for HDD, `false` for SSD/`NVMe`).
    pub rotational: bool,
    /// Kernel block device type reported by `lsblk` (`disk`, `part`, `rom`, `loop`, `zram`, ...).
    pub device_type: Option<String>,
    /// Child partitions or mapped devices.
    pub children: Vec<Self>,
}

impl BlockDevice {
    /// Whether this block device is an optical (CD/DVD/Blu-ray) drive.
    #[must_use]
    pub fn is_optical(&self) -> bool {
        self.device_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("rom")) || self.name.starts_with("sr")
    }

    /// Whether this block device is a compressed-RAM (`zram`) device.
    #[must_use]
    pub fn is_zram(&self) -> bool {
        self.device_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("zram")) || self.name.starts_with("zram")
    }

    /// Whether this block device is a loopback image device.
    #[must_use]
    pub fn is_loop(&self) -> bool {
        self.device_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("loop")) || self.name.starts_with("loop")
    }

    /// Human-readable media classification for UI displays.
    #[must_use]
    pub fn media_label(&self) -> &'static str {
        if self.is_optical() {
            "Optical drive"
        } else if self.is_zram() {
            "Compressed RAM"
        } else if self.is_loop() {
            "Loop image"
        } else if self.rotational {
            "HDD"
        } else {
            "SSD / NVMe"
        }
    }
}

/// SMART health summary for a physical disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmartHealth {
    /// Device path queried (`/dev/nvme0n1`, `/dev/sda`).
    pub device: String,
    /// Overall SMART self-assessment (`Some(true)` = PASSED, `Some(false)` = FAILED, `None` = unavailable).
    pub passed: Option<bool>,
    /// Current drive temperature in degrees Celsius, when reported.
    pub temperature_c: Option<i64>,
    /// Cumulative power-on hours, when reported.
    pub power_on_hours: Option<u64>,
    /// `NVMe` percentage endurance used (`0..=100+`), when reported.
    pub percentage_used: Option<u8>,
    /// Hardware model name reported by SMART.
    pub model: Option<String>,
}

/// Which snapshot subsystem reported a [`SnapshotInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotSource {
    /// NeoDesk automatic/manual Btrfs snapshot managed under `/.snapshots`.
    NeoDesk,
    /// `snapper` managed snapshot.
    Snapper,
    /// Raw `btrfs subvolume list -s` read-only snapshot.
    Btrfs,
}

/// One filesystem snapshot entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Snapshot numeric/string identifier.
    pub id: String,
    /// Subsystem that owns this snapshot.
    pub source: SnapshotSource,
    /// Human-readable timestamp string, if present.
    pub timestamp: Option<String>,
    /// Description or subvolume path label.
    pub description: String,
    /// Subvolume or config identifier.
    pub target: String,
}

#[derive(Debug, Deserialize)]
struct LsblkRoot {
    #[serde(default)]
    blockdevices: Vec<LsblkNode>,
}

#[derive(Debug, Deserialize)]
struct LsblkNode {
    name: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    fstype: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    partlabel: Option<String>,
    #[serde(default)]
    mountpoint: Option<String>,
    #[serde(default)]
    rm: bool,
    #[serde(default)]
    rota: bool,
    #[serde(default, rename = "type")]
    device_type: Option<String>,
    #[serde(default)]
    children: Vec<Self>,
}

impl LsblkNode {
    fn into_device(self) -> BlockDevice {
        let path = self.path.unwrap_or_else(|| format!("/dev/{}", self.name));
        let model = self.model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        BlockDevice {
            name: self.name,
            path,
            model,
            size_bytes: self.size.unwrap_or(0),
            fstype: self.fstype.filter(|s| !s.is_empty()),
            label: self.label.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            partlabel: self.partlabel.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            mountpoint: self.mountpoint.filter(|s| !s.is_empty()),
            removable: self.rm,
            rotational: self.rota,
            device_type: self.device_type.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            children: self.children.into_iter().map(Self::into_device).collect(),
        }
    }
}

/// Parse `lsblk --json --bytes -o NAME,PATH,MODEL,SIZE,FSTYPE,MOUNTPOINT,RM,ROTA` output.
///
/// # Errors
/// Returns an error if the JSON payload is malformed.
pub fn parse_lsblk_json(json: &str) -> Result<Vec<BlockDevice>, String> {
    let root: LsblkRoot = serde_json::from_str(json).map_err(|err| format!("invalid lsblk JSON: {err}"))?;
    Ok(root.blockdevices.into_iter().map(LsblkNode::into_device).collect())
}

/// Validate a block device path before passing it to `smartctl`.
///
/// # Errors
/// Rejects paths outside `/dev/` or containing path traversal / unexpected characters.
pub fn validate_device_path(device: &str) -> Result<(), String> {
    let Some(rest) = device.strip_prefix("/dev/") else {
        return Err(format!("device path must start with /dev/: {device}"));
    };
    if rest.is_empty()
        || rest.contains("..")
        || !rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))
    {
        return Err(format!("invalid block device path: {device}"));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct SmartctlRoot {
    #[serde(default)]
    model_name: Option<String>,
    #[serde(default)]
    smart_status: Option<SmartStatus>,
    #[serde(default)]
    temperature: Option<SmartTemp>,
    #[serde(default)]
    power_on_time: Option<SmartPowerOn>,
    #[serde(default)]
    nvme_smart_health_information_log: Option<NvmeHealthLog>,
}

#[derive(Debug, Deserialize)]
struct SmartStatus {
    passed: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SmartTemp {
    current: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SmartPowerOn {
    hours: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct NvmeHealthLog {
    temperature: Option<i64>,
    percentage_used: Option<u8>,
    power_on_hours: Option<u64>,
}

/// Parse `smartctl --json -H -A -i <device>` output into a [`SmartHealth`] summary.
///
/// # Errors
/// Returns an error if `json` cannot be decoded.
pub fn parse_smartctl_json(device: &str, json: &str) -> Result<SmartHealth, String> {
    let root: SmartctlRoot = serde_json::from_str(json).map_err(|err| format!("invalid smartctl JSON: {err}"))?;
    let nvme = root.nvme_smart_health_information_log;
    let temperature_c = root.temperature.and_then(|t| t.current).or_else(|| nvme.as_ref().and_then(|n| n.temperature));
    let power_on_hours =
        root.power_on_time.and_then(|p| p.hours).or_else(|| nvme.as_ref().and_then(|n| n.power_on_hours));
    let percentage_used = nvme.and_then(|n| n.percentage_used);
    Ok(SmartHealth {
        device: device.to_owned(),
        passed: root.smart_status.and_then(|s| s.passed),
        temperature_c,
        power_on_hours,
        percentage_used,
        model: root.model_name.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()),
    })
}

/// Parse `snapper --jsonout list` output into [`SnapshotInfo`] records.
///
/// # Errors
/// Returns an error if the JSON object is malformed.
pub fn parse_snapper_json(json: &str) -> Result<Vec<SnapshotInfo>, String> {
    let val: serde_json::Value = serde_json::from_str(json).map_err(|err| format!("invalid snapper JSON: {err}"))?;
    let Some(map) = val.as_object() else {
        return Err("snapper JSON root must be an object".to_owned());
    };
    let mut out = Vec::new();
    for (config_name, entries) in map {
        let Some(arr) = entries.as_array() else { continue };
        for item in arr {
            let id = item
                .get("number")
                .and_then(|v| v.as_u64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_owned)))
                .unwrap_or_default();
            if id.is_empty() || id == "0" {
                continue;
            }
            let timestamp = item.get("date").and_then(serde_json::Value::as_str).map(str::to_owned);
            let description = item
                .get("description")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| format!("Snapshot #{id}"), str::to_owned);
            out.push(SnapshotInfo {
                id,
                source: SnapshotSource::Snapper,
                timestamp: timestamp.filter(|s| !s.is_empty()),
                description,
                target: config_name.clone(),
            });
        }
    }
    Ok(out)
}

/// Parse `btrfs subvolume list -s <mount>` lines into [`SnapshotInfo`] records.
#[must_use]
pub fn parse_btrfs_snapshots(stdout: &str) -> Vec<SnapshotInfo> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        let id = tokens.windows(2).find(|w| w[0] == "ID").map_or_else(String::new, |w| w[1].to_owned());
        let path = trimmed.split_once(" path ").map_or_else(String::new, |(_, p)| p.trim().to_owned());
        if id.is_empty() || path.is_empty() {
            continue;
        }
        let timestamp = tokens.windows(3).find(|w| w[0] == "otime").map(|w| format!("{} {}", w[1], w[2]));
        out.push(SnapshotInfo {
            id,
            source: SnapshotSource::Btrfs,
            timestamp,
            description: path.clone(),
            target: path,
        });
    }
    out
}

/// Query all system block devices on demand via `lsblk`.
///
/// # Errors
/// `lsblk` could not be executed, exited non-zero, or produced invalid JSON.
pub fn list_block_devices() -> Result<Vec<BlockDevice>, String> {
    let out = Command::new(LSBLK)
        .args(["--json", "--bytes", "-o", "NAME,PATH,MODEL,SIZE,FSTYPE,LABEL,PARTLABEL,MOUNTPOINT,RM,ROTA,TYPE"])
        .output()
        .map_err(|err| format!("could not run lsblk: {err}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "lsblk failed".to_owned() } else { msg });
    }
    parse_lsblk_json(&String::from_utf8_lossy(&out.stdout))
}

/// Query SMART health for a validated `/dev/...` block device on demand.
///
/// Note that `smartctl` uses a bitmask exit code where non-zero bits may still accompany valid JSON.
///
/// # Errors
/// Invalid device path, `smartctl` missing/failed to launch, or unparseable JSON output.
pub fn read_smart_health(device: &str) -> Result<SmartHealth, String> {
    validate_device_path(device)?;
    if !Path::new(SMARTCTL).is_file() {
        return Err("smartctl is not installed".to_owned());
    }
    let out = Command::new(SMARTCTL)
        .args(["--json=c", "-H", "-A", "-i", "--", device])
        .output()
        .map_err(|err| format!("could not run smartctl: {err}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().is_empty() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "smartctl returned no data".to_owned() } else { msg });
    }
    parse_smartctl_json(device, &stdout)
}

/// Parse `/proc/self/mountinfo` text to identify the filesystem mounted at `/`.
#[must_use]
pub fn parse_root_fstype(mountinfo: &str) -> Option<String> {
    for line in mountinfo.lines() {
        let Some((before, after)) = line.split_once(" - ") else { continue };
        let bcols: Vec<&str> = before.split(' ').collect();
        if bcols.get(4).copied() == Some("/") {
            let fstype = after.split(' ').next().unwrap_or_default().trim();
            if !fstype.is_empty() {
                return Some(fstype.to_owned());
            }
        }
    }
    None
}

/// Detect the active root (`/`) filesystem type (e.g. `"btrfs"`, `"ext4"`).
#[must_use]
pub fn root_filesystem_type() -> Option<String> {
    std::fs::read_to_string("/proc/self/mountinfo").ok().and_then(|s| parse_root_fstype(&s))
}

/// Parse a `neodesk-YYYYMMDD-HHMMSS-<reason>` directory name into a [`SnapshotInfo`].
#[must_use]
pub fn parse_neodesk_snapshot_name(name: &str) -> Option<SnapshotInfo> {
    let rest = name.strip_prefix("neodesk-")?;
    let bytes = rest.as_bytes();
    if bytes.len() < 17 || bytes[8] != b'-' || bytes[15] != b'-' {
        return None;
    }
    if !bytes[0..8].iter().all(u8::is_ascii_digit) || !bytes[9..15].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let reason = &rest[16..];
    if reason.is_empty() {
        return None;
    }
    let timestamp =
        format!("{}-{}-{} {}:{}:{}", &rest[0..4], &rest[4..6], &rest[6..8], &rest[9..11], &rest[11..13], &rest[13..15]);
    let description = match reason {
        "pre-update" => "Automatic snapshot before system update".to_owned(),
        "manual" => "Manual recovery snapshot".to_owned(),
        other => format!("Recovery snapshot ({other})"),
    };
    Some(SnapshotInfo {
        id: name.to_owned(),
        source: SnapshotSource::NeoDesk,
        timestamp: Some(timestamp),
        description,
        target: format!("@snapshots/{name}"),
    })
}

/// List NeoDesk Btrfs snapshots from `dir` (default `/.snapshots`) without requiring root privileges.
#[must_use]
pub fn list_neodesk_snapshots_in(dir: &Path) -> Vec<SnapshotInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut snaps: Vec<SnapshotInfo> = entries
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if !ft.is_dir() || ft.is_symlink() {
                return None;
            }
            let name = e.file_name().to_str()?.to_owned();
            parse_neodesk_snapshot_name(&name)
        })
        .collect();
    snaps.sort_by(|a, b| b.id.cmp(&a.id));
    snaps
}

/// List snapshots on demand via `/.snapshots` (NeoDesk native), `snapper`, or `btrfs subvolume list -s /`.
///
/// # Errors
/// Neither NeoDesk snapshots nor external snapshot tooling could be read.
pub fn list_snapshots() -> Result<Vec<SnapshotInfo>, String> {
    let mut found = list_neodesk_snapshots_in(Path::new("/.snapshots"));
    if Path::new(SNAPPER).is_file()
        && let Ok(out) = Command::new(SNAPPER).args(["--jsonout", "list"]).output()
        && out.status.success()
        && let Ok(snapper_list) = parse_snapper_json(&String::from_utf8_lossy(&out.stdout))
    {
        found.extend(snapper_list);
        return Ok(found);
    }
    if !found.is_empty() {
        return Ok(found);
    }
    if Path::new(BTRFS).is_file() {
        let out = Command::new(BTRFS)
            .args(["subvolume", "list", "-s", "/"])
            .output()
            .map_err(|err| format!("could not run btrfs: {err}"))?;
        if out.status.success() {
            return Ok(parse_btrfs_snapshots(&String::from_utf8_lossy(&out.stdout)));
        }
        if root_filesystem_type().as_deref() == Some("btrfs") {
            return Ok(Vec::new());
        }
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() { "btrfs subvolume list failed".to_owned() } else { msg });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lsblk_json_with_nested_partitions() {
        let sample = r#"{
            "blockdevices": [
                {
                    "name": "nvme0n1",
                    "path": "/dev/nvme0n1",
                    "model": "APPLE SSD AP0256N   ",
                    "size": 251000193024,
                    "fstype": null,
                    "mountpoint": null,
                    "rm": false,
                    "rota": false,
                    "children": [
                        {
                            "name": "nvme0n1p1",
                            "path": "/dev/nvme0n1p1",
                            "model": null,
                            "size": 536870912,
                            "fstype": "vfat",
                            "mountpoint": "/boot",
                            "rm": false,
                            "rota": false
                        },
                        {
                            "name": "nvme0n1p2",
                            "path": "/dev/nvme0n1p2",
                            "size": 250463322112,
                            "fstype": "crypto_LUKS",
                            "mountpoint": null,
                            "rm": false,
                            "rota": false
                        }
                    ]
                }
            ]
        }"#;
        let devs = parse_lsblk_json(sample).expect("parse lsblk");
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].name, "nvme0n1");
        assert_eq!(devs[0].model.as_deref(), Some("APPLE SSD AP0256N"));
        assert!(!devs[0].rotational);
        assert_eq!(devs[0].children.len(), 2);
        assert_eq!(devs[0].children[0].mountpoint.as_deref(), Some("/boot"));
        assert_eq!(devs[0].children[1].fstype.as_deref(), Some("crypto_LUKS"));
        assert_eq!(devs[0].media_label(), "SSD / NVMe");
    }

    #[test]
    fn classifies_optical_hdd_ssd_loop_and_zram_media_accurately() {
        let sample = r#"{
            "blockdevices": [
                {"name": "sr0", "path": "/dev/sr0", "model": "QEMU DVD-ROM", "size": 1073741312, "rm": true, "rota": true, "type": "rom"},
                {"name": "sda", "path": "/dev/sda", "model": "WDC WD20EZBX", "size": 2000398934016, "rm": false, "rota": true, "type": "disk"},
                {"name": "nvme0n1", "path": "/dev/nvme0n1", "model": "Samsung 990 PRO", "size": 1000204886016, "rm": false, "rota": false, "type": "disk"},
                {"name": "loop0", "path": "/dev/loop0", "size": 1048576, "rm": false, "rota": false, "type": "loop"},
                {"name": "zram0", "path": "/dev/zram0", "size": 8589934592, "rm": false, "rota": false, "type": "disk"}
            ]
        }"#;
        let devs = parse_lsblk_json(sample).expect("parse lsblk");
        assert!(devs[0].is_optical());
        assert_eq!(devs[0].media_label(), "Optical drive");
        assert!(!devs[1].is_optical());
        assert_eq!(devs[1].media_label(), "HDD");
        assert_eq!(devs[2].media_label(), "SSD / NVMe");
        assert!(devs[3].is_loop());
        assert_eq!(devs[3].media_label(), "Loop image");
        assert!(devs[4].is_zram());
        assert_eq!(devs[4].media_label(), "Compressed RAM");
    }

    #[test]
    fn parses_nvme_and_sata_smartctl_json() {
        let nvme_sample = r#"{
            "model_name": "Samsung SSD 990 PRO 2TB",
            "smart_status": { "passed": true },
            "nvme_smart_health_information_log": {
                "temperature": 39,
                "percentage_used": 4,
                "power_on_hours": 1420
            }
        }"#;
        let health = parse_smartctl_json("/dev/nvme0n1", nvme_sample).expect("parse nvme");
        assert_eq!(health.passed, Some(true));
        assert_eq!(health.temperature_c, Some(39));
        assert_eq!(health.percentage_used, Some(4));
        assert_eq!(health.power_on_hours, Some(1420));
        assert_eq!(health.model.as_deref(), Some("Samsung SSD 990 PRO 2TB"));

        let sata_sample = r#"{
            "model_name": "WDC WD40EFAX",
            "smart_status": { "passed": false },
            "temperature": { "current": 44 },
            "power_on_time": { "hours": 12000 }
        }"#;
        let sata = parse_smartctl_json("/dev/sda", sata_sample).expect("parse sata");
        assert_eq!(sata.passed, Some(false));
        assert_eq!(sata.temperature_c, Some(44));
        assert_eq!(sata.power_on_hours, Some(12000));
        assert_eq!(sata.percentage_used, None);
    }

    #[test]
    fn validates_device_paths_strictly() {
        assert_eq!(validate_device_path("/dev/nvme0n1"), Ok(()));
        assert_eq!(validate_device_path("/dev/mapper/cryptroot"), Ok(()));
        assert!(validate_device_path("/etc/passwd").is_err());
        assert!(validate_device_path("/dev/../etc/shadow").is_err());
        assert!(validate_device_path("/dev/sda;rm -rf /").is_err());
        assert!(validate_device_path("/dev/").is_err());
    }

    #[test]
    fn parses_snapper_and_btrfs_snapshots() {
        let snapper = r#"{
            "root": [
                { "number": 0, "date": "", "description": "current" },
                { "number": 42, "date": "2026-12-06 10:00:00", "description": "pre pacman -Syu" }
            ]
        }"#;
        let list = parse_snapper_json(snapper).expect("snapper");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "42");
        assert_eq!(list[0].source, SnapshotSource::Snapper);
        assert_eq!(list[0].description, "pre pacman -Syu");

        let btrfs = "ID 259 gen 400 cgen 398 top level 5 otime 2026-12-06 11:20:00 path @snapshots/42/snapshot\n";
        let btrfs_list = parse_btrfs_snapshots(btrfs);
        assert_eq!(btrfs_list.len(), 1);
        assert_eq!(btrfs_list[0].id, "259");
        assert_eq!(btrfs_list[0].source, SnapshotSource::Btrfs);
        assert_eq!(btrfs_list[0].timestamp.as_deref(), Some("2026-12-06 11:20:00"));
        assert_eq!(btrfs_list[0].target, "@snapshots/42/snapshot");

        let neo = parse_neodesk_snapshot_name("neodesk-20261218-034512-pre-update").expect("neodesk snap");
        assert_eq!(neo.source, SnapshotSource::NeoDesk);
        assert_eq!(neo.timestamp.as_deref(), Some("2026-12-18 03:45:12"));
        assert!(neo.description.contains("before system update"));
        assert_eq!(parse_root_fstype("29 1 0:26 /@ / rw - btrfs /dev/nvme0n1p2 rw\n").as_deref(), Some("btrfs"));
    }
}
