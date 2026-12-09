// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust block-device discovery, live-USB exclusion, background Btrfs layout planning,
//! dual-boot EFI preservation, and silent Limine UEFI+BIOS boot config rendering.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// EFI System Partition size (`1 GiB`) for multi-kernel Unified Kernel Images.
pub const ESP_SIZE_MIB: u64 = 1024;
/// Minimum usable target size (`16 GiB`) to guarantee room for the full NeoDesk OS system.
pub const MIN_INSTALL_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Optimal Btrfs mount flags for NVMe/SSD gaming performance and compression.
pub const BTRFS_MOUNT_OPTS: &str = "noatime,compress=zstd:1,space_cache=v2,discard=async";

/// Mountpoints indicating a disk hosts the live installer environment and must never be wiped.
const LIVE_PROTECTED_MOUNTS: &[&str] = &["/", "/boot", "/run/archiso/bootmnt", "/run/archiso/airootfs"];

/// Raw `lsblk --json --bytes` wrapper.
#[derive(Debug, Clone, Deserialize)]
struct LsblkOutput {
    blockdevices: Vec<LsblkDevice>,
}

/// One node from `lsblk --json --bytes`.
#[derive(Debug, Clone, Deserialize)]
pub struct LsblkDevice {
    /// Kernel device name (`nvme0n1`, `sda1`).
    pub name: String,
    /// Full `/dev/...` path.
    pub path: Option<String>,
    /// Size in bytes.
    pub size: Option<u64>,
    /// `"disk"`, `"part"`, `"loop"`, `"rom"`, etc.
    #[serde(rename = "type")]
    pub dev_type: String,
    /// Hardware model string.
    pub model: Option<String>,
    /// Transport (`nvme`, `sata`, `usb`).
    pub tran: Option<String>,
    /// Detected filesystem (`ntfs`, `btrfs`, `ext4`, `vfat`, `BitLocker`, ...).
    pub fstype: Option<String>,
    /// Active mountpoint if mounted.
    pub mountpoint: Option<String>,
    /// All active mountpoints (newer `lsblk` versions).
    #[serde(default)]
    pub mountpoints: Vec<Option<String>>,
    /// Filesystem label.
    pub label: Option<String>,
    /// GPT partition label.
    pub partlabel: Option<String>,
    /// GPT partition type GUID.
    pub parttype: Option<String>,
    /// Child partitions.
    #[serde(default)]
    pub children: Vec<Self>,
}

/// Whether the user chose to wipe an entire disk or replace one existing partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    /// Wipe whole disk and create GPT (1 GiB EFI + Btrfs root/home/snapshots).
    WholeDisk,
    /// Delete one existing partition and reuse the disk's EFI System Partition for dual-boot.
    ReplacePartition,
}

/// Safe, human-readable installation destination presented in the Sand installer UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallTarget {
    /// Device path (`/dev/nvme0n1` or `/dev/nvme0n1p4`).
    pub path: String,
    /// Parent whole-disk path (`/dev/nvme0n1`).
    pub parent_disk: String,
    /// Whole disk or existing partition.
    pub kind: TargetKind,
    /// Friendly display name (`Samsung 990 PRO 2 TB` or `Partition nvme0n1p4 (240 GB)`).
    pub display_name: String,
    /// Device size in bytes.
    pub size_bytes: u64,
    /// Transport (`NVMe`, `SATA`, `USB`, etc.).
    pub transport: String,
    /// Whether existing data or partitions were detected (triggers safety confirmation dialog).
    pub has_data: bool,
    /// Short summary of detected data/OS (`"Windows / NTFS"`, `"Linux (ext4)"`, `"Empty disk"`).
    pub data_summary: String,
    /// True if Windows `BitLocker` encryption was detected on this disk/partition.
    pub has_bitlocker: bool,
    /// Existing EFI System Partition on `parent_disk` (reused for partition installs).
    pub existing_esp: Option<String>,
}

/// Deterministic background partitioning and bootloader plan derived from an [`InstallTarget`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionPlan {
    /// Target device path.
    pub target_path: String,
    /// Parent disk path (where Limine UEFI/BIOS is installed).
    pub parent_disk: String,
    /// Whole disk vs partition replacement.
    pub kind: TargetKind,
    /// Whether the Btrfs root sits inside a CNSA 2.0 LUKS2 container.
    pub encrypt_luks2: bool,
    /// Whether an existing EFI System Partition is preserved (dual-boot).
    pub reuse_esp: Option<String>,
    /// Btrfs subvolumes created automatically in the background.
    pub subvolumes: Vec<String>,
}

/// Format bytes concisely (`512 GB`, `2.0 TB`).
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1_073_741_824.0;
    const TIB: f64 = 1_099_511_627_776.0;
    #[expect(clippy::cast_precision_loss, reason = "display-only human disk capacity formatting")]
    let b = bytes as f64;
    if b >= TIB { format!("{:.1} TB", b / TIB) } else { format!("{:.0} GB", b / GIB) }
}

fn device_path(dev: &LsblkDevice) -> String {
    dev.path.clone().unwrap_or_else(|| format!("/dev/{}", dev.name))
}

fn is_live_protected(dev: &LsblkDevice) -> bool {
    let direct_hit = dev.mountpoint.as_deref().is_some_and(|m| LIVE_PROTECTED_MOUNTS.contains(&m))
        || dev.mountpoints.iter().flatten().any(|m| LIVE_PROTECTED_MOUNTS.contains(&m.as_str()));
    direct_hit || dev.children.iter().any(is_live_protected)
}

fn is_efi_system_partition(part: &LsblkDevice) -> bool {
    let guid_match =
        part.parttype.as_deref().is_some_and(|g| g.eq_ignore_ascii_case("c12a7328-f81f-11d2-ba4b-00a0c93ec93b"));
    let label_match = part.partlabel.as_deref().is_some_and(|l| l.to_ascii_lowercase().contains("efi"));
    (guid_match || label_match) && part.fstype.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("vfat"))
}

fn describe_fs(fstype: Option<&str>, label: Option<&str>) -> String {
    let base = match fstype.map(str::to_ascii_lowercase).as_deref() {
        Some("ntfs") => "Windows / NTFS",
        Some("bitlocker") => "Windows BitLocker",
        Some("ext4" | "ext3" | "xfs" | "btrfs") => "Linux data",
        Some("vfat" | "fat32" | "exfat") => "FAT / EFI",
        Some("crypto_luks") => "Encrypted Linux (LUKS)",
        Some(other) if !other.is_empty() => return other.to_owned(),
        _ => "Unformatted",
    };
    match label.filter(|l| !l.trim().is_empty()) {
        Some(lbl) => format!("{base} ({lbl})"),
        None => base.to_owned(),
    }
}

/// Parse `lsblk --json --bytes` and return every safe installation target (whole disks + usable partitions),
/// automatically excluding the live installer USB, loop/ROM devices, and volumes smaller than 16 GiB.
///
/// # Errors
/// Returns an error if the JSON output cannot be parsed.
pub fn parse_lsblk_targets(json_text: &str) -> Result<Vec<InstallTarget>, String> {
    let parsed: LsblkOutput = serde_json::from_str(json_text).map_err(|err| format!("parse lsblk JSON: {err}"))?;
    let mut targets = Vec::new();

    for disk in &parsed.blockdevices {
        if disk.dev_type != "disk" || is_live_protected(disk) {
            continue;
        }
        let disk_size = disk.size.unwrap_or(0);
        if disk_size < MIN_INSTALL_BYTES {
            continue;
        }
        let disk_path = device_path(disk);
        let transport = disk.tran.as_deref().map_or_else(|| "Disk".to_owned(), str::to_ascii_uppercase);
        let model = disk.model.as_deref().map(str::trim).filter(|m| !m.is_empty()).unwrap_or(&disk.name);
        let existing_esp = disk.children.iter().find(|c| is_efi_system_partition(c)).map(device_path);
        let has_bitlocker = disk.fstype.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("bitlocker"))
            || disk.children.iter().any(|c| c.fstype.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("bitlocker")));
        let has_data = !disk.children.is_empty() || disk.fstype.is_some();
        let data_summary = if !has_data {
            "Empty disk".to_owned()
        } else if has_bitlocker {
            "Windows BitLocker detected".to_owned()
        } else if disk.children.iter().any(|c| c.fstype.as_deref() == Some("ntfs")) {
            format!("Windows / NTFS detected ({} partitions)", disk.children.len())
        } else if !disk.children.is_empty() {
            format!("Existing data ({} partitions)", disk.children.len())
        } else {
            describe_fs(disk.fstype.as_deref(), disk.label.as_deref())
        };

        targets.push(InstallTarget {
            path: disk_path.clone(),
            parent_disk: disk_path.clone(),
            kind: TargetKind::WholeDisk,
            display_name: format!("{model} · {}", format_bytes(disk_size)),
            size_bytes: disk_size,
            transport: transport.clone(),
            has_data,
            data_summary,
            has_bitlocker,
            existing_esp: existing_esp.clone(),
        });

        for part in &disk.children {
            if part.dev_type != "part" || is_efi_system_partition(part) {
                continue;
            }
            let p_size = part.size.unwrap_or(0);
            if p_size < MIN_INSTALL_BYTES {
                continue;
            }
            let p_path = device_path(part);
            let p_bitlocker = part.fstype.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("bitlocker"));
            targets.push(InstallTarget {
                path: p_path,
                parent_disk: disk_path.clone(),
                kind: TargetKind::ReplacePartition,
                display_name: format!("Partition {} · {}", part.name, format_bytes(p_size)),
                size_bytes: p_size,
                transport: transport.clone(),
                has_data: true,
                data_summary: describe_fs(part.fstype.as_deref(), part.label.as_deref()),
                has_bitlocker: p_bitlocker,
                existing_esp: existing_esp.clone(),
            });
        }
    }

    Ok(targets)
}

/// Build the invisible background partitioning plan for `target`.
///
/// # Errors
/// Returns an error if `target` is smaller than 16 GiB or a partition install has no EFI System Partition.
pub fn build_partition_plan(target: &InstallTarget, encrypt_luks2: bool) -> Result<PartitionPlan, String> {
    if target.size_bytes < MIN_INSTALL_BYTES {
        return Err(format!("{} is smaller than the minimum 16 GB required for NeoDesk OS", target.display_name));
    }
    let reuse_esp = match target.kind {
        TargetKind::WholeDisk => None,
        TargetKind::ReplacePartition => {
            let esp = target.existing_esp.clone().ok_or_else(|| {
                format!(
                    "Partition {} has no EFI System Partition on {} — choose Whole Disk instead",
                    target.path, target.parent_disk
                )
            })?;
            Some(esp)
        }
    };
    Ok(PartitionPlan {
        target_path: target.path.clone(),
        parent_disk: target.parent_disk.clone(),
        kind: target.kind,
        encrypt_luks2,
        reuse_esp,
        subvolumes: vec!["@".to_owned(), "@home".to_owned(), "@var-log".to_owned(), "@snapshots".to_owned()],
    })
}

/// Render `/etc/fstab` for the installed Btrfs subvolume + EFI layout.
#[must_use]
pub fn render_fstab(esp_uuid: &str, root_uuid: &str) -> String {
    format!(
        "# Generated by NeoDesk OS Installer\n\
         UUID={root_uuid}  /           btrfs  subvol=@,{BTRFS_MOUNT_OPTS}  0 0\n\
         UUID={root_uuid}  /home       btrfs  subvol=@home,{BTRFS_MOUNT_OPTS}  0 0\n\
         UUID={root_uuid}  /var/log    btrfs  subvol=@var-log,{BTRFS_MOUNT_OPTS}  0 0\n\
         UUID={root_uuid}  /.snapshots btrfs  subvol=@snapshots,{BTRFS_MOUNT_OPTS}  0 0\n\
         UUID={esp_uuid}   /boot       vfat   umask=0077  0 2\n"
    )
}

/// Render the installed system's unified UEFI + Legacy BIOS `limine.conf` (`timeout: 0`, zero GRUB, zero text,
/// Sand Plymouth splash, `linux-zen` default + hidden `linux-lts` rescue entry).
#[must_use]
pub fn render_installed_limine_conf(root_uuid: &str, luks_uuid: Option<&str>, has_nvidia: bool) -> String {
    let crypt_arg =
        luks_uuid.map_or_else(String::new, |u| format!("rd.luks.name={u}=neodesk_root root=/dev/mapper/neodesk_root "));
    let root_arg = if luks_uuid.is_some() { String::new() } else { format!("root=UUID={root_uuid} ") };
    let nvidia_arg = if has_nvidia { " nvidia_drm.modeset=1 nvidia_drm.fbdev=1" } else { "" };
    let base_cmd = format!(
        "{crypt_arg}{root_arg}rootflags=subvol=@ rw quiet loglevel=0 rd.systemd.show_status=false rd.udev.log_level=0 vt.global_cursor_default=0 splash plymouth.enable=1{nvidia_arg}"
    );
    format!(
        "timeout: 0\n\
         quiet: yes\n\
         verbose: no\n\
         interface_branding: NeoDesk OS\n\
         term_background: 110e0a\n\
         term_foreground: ecdcc3\n\
         \n\
         /NeoDesk OS\n\
             protocol: linux\n\
             kernel_path: boot():/vmlinuz-linux-zen\n\
             module_path: boot():/initramfs-linux-zen.img\n\
             cmdline: {base_cmd}\n\
         \n\
         /NeoDesk OS (Fallback Kernel)\n\
             protocol: linux\n\
             kernel_path: boot():/vmlinuz-linux-lts\n\
             module_path: boot():/initramfs-linux-lts.img\n\
             cmdline: {base_cmd}\n"
    )
}

/// Safe synthetic targets used by `--demo` and UI tests (never touches real host block devices).
#[must_use]
pub fn demo_targets() -> Vec<InstallTarget> {
    vec![
        InstallTarget {
            path: "/dev/nvme0n1".to_owned(),
            parent_disk: "/dev/nvme0n1".to_owned(),
            kind: TargetKind::WholeDisk,
            display_name: "Samsung 990 PRO · 1.8 TB".to_owned(),
            size_bytes: 2_000_000_000_000,
            transport: "NVME".to_owned(),
            has_data: true,
            data_summary: "Windows / NTFS detected (3 partitions)".to_owned(),
            has_bitlocker: false,
            existing_esp: Some("/dev/nvme0n1p1".to_owned()),
        },
        InstallTarget {
            path: "/dev/nvme0n1p3".to_owned(),
            parent_disk: "/dev/nvme0n1".to_owned(),
            kind: TargetKind::ReplacePartition,
            display_name: "Partition nvme0n1p3 · 256 GB".to_owned(),
            size_bytes: 274_877_906_944,
            transport: "NVME".to_owned(),
            has_data: true,
            data_summary: "Linux data (Games)".to_owned(),
            has_bitlocker: false,
            existing_esp: Some("/dev/nvme0n1p1".to_owned()),
        },
        InstallTarget {
            path: "/dev/nvme1n1".to_owned(),
            parent_disk: "/dev/nvme1n1".to_owned(),
            kind: TargetKind::WholeDisk,
            display_name: "WD Black SN850X · 1.0 TB".to_owned(),
            size_bytes: 1_000_204_886_016,
            transport: "NVME".to_owned(),
            has_data: false,
            data_summary: "Empty disk".to_owned(),
            has_bitlocker: false,
            existing_esp: None,
        },
    ]
}

/// Check host laptop battery percentage; returns `Some(pct)` if discharging below 20%.
#[must_use]
pub fn low_battery_warning(power_supply_dir: &Path) -> Option<u8> {
    let entries = std::fs::read_dir(power_supply_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("BAT") {
            continue;
        }
        let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
        let cap: u8 = std::fs::read_to_string(entry.path().join("capacity")).ok()?.trim().parse().ok()?;
        if status.trim().eq_ignore_ascii_case("Discharging") && cap < 20 {
            return Some(cap);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_live_usb_and_preserves_esp_for_partition_targets() {
        let sample = r#"{
            "blockdevices": [
                {
                    "name": "sda",
                    "path": "/dev/sda",
                    "size": 32000000000,
                    "type": "disk",
                    "model": "SanDisk Installer USB",
                    "tran": "usb",
                    "children": [
                        {"name": "sda1", "path": "/dev/sda1", "size": 31000000000, "type": "part", "mountpoint": "/run/archiso/bootmnt"}
                    ]
                },
                {
                    "name": "nvme0n1",
                    "path": "/dev/nvme0n1",
                    "size": 1000000000000,
                    "type": "disk",
                    "model": "Samsung 990 PRO",
                    "tran": "nvme",
                    "children": [
                        {"name": "nvme0n1p1", "path": "/dev/nvme0n1p1", "size": 536870912, "type": "part", "fstype": "vfat", "parttype": "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"},
                        {"name": "nvme0n1p2", "path": "/dev/nvme0n1p2", "size": 500000000000, "type": "part", "fstype": "ntfs", "label": "Windows"}
                    ]
                }
            ]
        }"#;
        let targets = parse_lsblk_targets(sample).expect("parse");
        // Live USB sda must NEVER appear as a destination.
        assert!(!targets.iter().any(|t| t.parent_disk == "/dev/sda"));
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].kind, TargetKind::WholeDisk);
        assert!(targets[0].has_data);
        assert_eq!(targets[1].kind, TargetKind::ReplacePartition);
        assert_eq!(targets[1].existing_esp.as_deref(), Some("/dev/nvme0n1p1"));

        let plan = build_partition_plan(&targets[1], true).expect("plan");
        assert_eq!(plan.reuse_esp.as_deref(), Some("/dev/nvme0n1p1"));
        assert!(plan.encrypt_luks2);
    }

    #[test]
    fn renders_silent_limine_config_for_encrypted_and_nvidia_systems() {
        let conf = render_installed_limine_conf("ROOT-1234", Some("LUKS-9999"), true);
        assert!(conf.contains("timeout: 0"));
        assert!(conf.contains("quiet: yes"));
        assert!(conf.contains("vmlinuz-linux-zen"));
        assert!(conf.contains("vmlinuz-linux-lts"));
        assert!(conf.contains("rd.luks.name=LUKS-9999=neodesk_root"));
        assert!(conf.contains("nvidia_drm.modeset=1"));
        assert!(conf.contains("term_background: 110e0a"));
    }
}
