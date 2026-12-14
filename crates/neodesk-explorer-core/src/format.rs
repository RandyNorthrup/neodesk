// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Format a drive (OPS-38, the part PROP-04's "Format drive" opens): Windows' Format dialog's choices (file system,
//! allocation unit size, volume label, Quick Format), when a drive must not be formatted at all, and the udisks2
//! `org.freedesktop.UDisks2.Block.Format` call that does it (polkit asks for the password; nothing here runs as root).
//!
//! udisks2 makes each file system with its own program: exFAT with exfatprogs, FAT32 with dosfstools, NTFS with
//! ntfs-3g's mkntfs, ext4 with e2fsprogs; `Manager.CanFormat` says which are installed. The allocation unit goes to
//! the program through udisks2's `mkfs-args` (udisks 2.10 and later).

use std::collections::BTreeMap;
use std::path::Path;

use glib::prelude::*;

use crate::drives::{DriveInfo, DriveKind};

/// The D-Bus names of the call.
pub const UDISKS_NAME: &str = "org.freedesktop.UDisks2";
/// The manager's object.
pub const MANAGER_PATH: &str = "/org/freedesktop/UDisks2/Manager";
/// The manager's interface (`ResolveDevice`, `CanFormat`).
pub const MANAGER_INTERFACE: &str = "org.freedesktop.UDisks2.Manager";
/// A block device's interface (`Format`).
pub const BLOCK_INTERFACE: &str = "org.freedesktop.UDisks2.Block";
/// A filesystem's interface (`Unmount`, `SetLabel`).
pub const FILESYSTEM_INTERFACE: &str = "org.freedesktop.UDisks2.Filesystem";
/// The method that formats.
pub const FORMAT_METHOD: &str = "Format";

const KIB: u32 = 1024;
/// Windows offers FAT32 up to this capacity (32 GB); above it exFAT is the default and FAT32 is not offered.
const FAT32_LARGEST: u64 = 32 * 1024 * 1024 * 1024;
/// Windows' allocation unit sizes for each file system (bytes).
const NTFS_UNITS: [u32; 8] = [512, 1024, 2048, 4096, 8192, 16 * KIB, 32 * KIB, 64 * KIB];
const FAT32_UNITS: [u32; 8] = [512, 1024, 2048, 4096, 8192, 16 * KIB, 32 * KIB, 64 * KIB];
const EXFAT_UNITS: [u32; 17] = [
    512,
    1024,
    2048,
    4096,
    8192,
    16 * KIB,
    32 * KIB,
    64 * KIB,
    128 * KIB,
    256 * KIB,
    512 * KIB,
    1024 * KIB,
    2048 * KIB,
    4096 * KIB,
    8192 * KIB,
    16384 * KIB,
    32768 * KIB,
];
/// ext4's block sizes (`mke2fs -b`).
const EXT4_UNITS: [u32; 3] = [1024, 2048, 4096];
/// The longest label each file system keeps: FAT's 11 characters, exFAT's 15, NTFS's 32, ext4's 16 bytes.
const FAT32_LABEL: usize = 11;
const EXFAT_LABEL: usize = 15;
const NTFS_LABEL: usize = 32;
const EXT4_LABEL: usize = 16;

/// A file system Format makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSystem {
    /// exFAT.
    ExFat,
    /// FAT32.
    Fat32,
    /// NTFS.
    Ntfs,
    /// ext4 (Linux's own; Windows cannot read it).
    Ext4,
}

impl FileSystem {
    /// Every one, in the dialog's order (OPS-38).
    pub const ALL: [Self; 4] = [Self::ExFat, Self::Fat32, Self::Ntfs, Self::Ext4];

    /// Its name in the dialog.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::ExFat => "exFAT",
            Self::Fat32 => "FAT32",
            Self::Ntfs => "NTFS",
            Self::Ext4 => "ext4",
        }
    }

    /// udisks2's name of it (`Block.Format`'s `type`).
    #[must_use]
    pub const fn udisks_type(self) -> &'static str {
        match self {
            Self::ExFat => "exfat",
            Self::Fat32 => "vfat",
            Self::Ntfs => "ntfs",
            Self::Ext4 => "ext4",
        }
    }

    /// The longest label it keeps (characters; ext4's bytes).
    #[must_use]
    pub const fn label_limit(self) -> usize {
        match self {
            Self::ExFat => EXFAT_LABEL,
            Self::Fat32 => FAT32_LABEL,
            Self::Ntfs => NTFS_LABEL,
            Self::Ext4 => EXT4_LABEL,
        }
    }

    /// Whether `label` fits.
    #[must_use]
    pub fn label_fits(self, label: &str) -> bool {
        match self {
            Self::Ext4 => label.len() <= self.label_limit(),
            _ => label.chars().count() <= self.label_limit(),
        }
    }

    /// The allocation unit sizes offered (bytes) on a device of `sector` bytes per sector: none smaller than a sector.
    #[must_use]
    pub fn allocation_units(self, sector: u32) -> Vec<u32> {
        let all: &[u32] = match self {
            Self::ExFat => &EXFAT_UNITS,
            Self::Fat32 => &FAT32_UNITS,
            Self::Ntfs => &NTFS_UNITS,
            Self::Ext4 => &EXT4_UNITS,
        };
        all.iter().copied().filter(|unit| *unit >= sector).collect()
    }

    /// The arguments that make its program use allocation units of `unit` bytes on a device of `sector` bytes per
    /// sector (mkfs.fat counts sectors per cluster; mkfs.exfat, mkntfs and mke2fs take bytes).
    #[must_use]
    pub fn unit_arguments(self, unit: u32, sector: u32) -> Vec<String> {
        match self {
            Self::Fat32 => vec!["-s".to_owned(), (unit / sector.max(1)).max(1).to_string()],
            Self::ExFat | Self::Ntfs => vec!["-c".to_owned(), unit.to_string()],
            Self::Ext4 => vec!["-b".to_owned(), unit.to_string()],
        }
    }

    /// The file systems Windows offers for a drive of `capacity` bytes, and its default among them: NTFS for a
    /// fixed disk, FAT32 for a removable one up to 32 GB, exFAT above.
    #[must_use]
    pub fn offered(kind: DriveKind, capacity: u64) -> (Vec<Self>, Self) {
        let large = capacity > FAT32_LARGEST;
        let offered: Vec<Self> = Self::ALL.into_iter().filter(|fs| !(large && *fs == Self::Fat32)).collect();
        let default = match (kind, large) {
            (DriveKind::Fixed, _) => Self::Ntfs,
            (_, true) => Self::ExFat,
            (_, false) => Self::Fat32,
        };
        (offered, default)
    }
}

/// What the dialog asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choices {
    /// The file system.
    pub file_system: FileSystem,
    /// The allocation unit size in bytes (None: the default allocation size).
    pub unit: Option<u32>,
    /// The new label.
    pub label: String,
    /// Quick Format (unticked: every sector is written with zeros first, as Windows' full format does).
    pub quick: bool,
}

/// Why a drive is not formatted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// It is the system drive (C:).
    SystemDrive,
    /// It holds the running system: one of the system's places, the user's home or swap is on it.
    HoldsSystem,
    /// It is on the physical disk the running system is on (the owner's rule, 2026-11-30: a Mac's macOS partition,
    /// whose firmware updates macOS installs, is shown and never formatted).
    SystemDisk,
    /// It is not a block device (a share, a phone, a cloud folder): there is nothing to format.
    NotABlockDevice,
}

/// Whether "Format drive" is shown for `drive` (`BasePropertiesPage`'s `FormatVisibility`: not for a network or
/// cloud drive, nor the system drive), and not for a drive on the system's disk (`system_disk`, the owner's rule).
#[must_use]
pub fn offered_for(drive: &DriveInfo, system: bool, system_disk: bool) -> bool {
    !system && !system_disk && drive.kind != DriveKind::Network
}

/// Why `drive` must not be formatted, if it must not: `system` says it is the system drive, `holds_system` that the
/// running system is on it, `system_disk` that it is on the disk the running system is on.
#[must_use]
pub fn refusal(drive: &DriveInfo, system: bool, holds_system: bool, system_disk: bool) -> Option<Refusal> {
    if system {
        Some(Refusal::SystemDrive)
    } else if holds_system {
        Some(Refusal::HoldsSystem)
    } else if system_disk {
        Some(Refusal::SystemDisk)
    } else if drive.device.is_none() || matches!(drive.kind, DriveKind::Network | DriveKind::Device) {
        Some(Refusal::NotABlockDevice)
    } else {
        None
    }
}

/// `Block.Format`'s arguments for `choices` on a device of `sector` bytes per sector: `(type, options)`, the label
/// (Windows' "Volume label"), the partition's type set to match (`update-partition-type`), a full format's zeros
/// (`erase`), the user made the owner of a Linux file system (`take-ownership`: Windows' drives have no owner) and
/// the allocation unit (`mkfs-args`).
#[must_use]
pub fn format_arguments(choices: &Choices, sector: u32) -> glib::Variant {
    let mut options: BTreeMap<String, glib::Variant> = BTreeMap::new();
    options.insert("label".to_owned(), choices.label.to_variant());
    options.insert("update-partition-type".to_owned(), true.to_variant());
    if !choices.quick {
        options.insert("erase".to_owned(), "zero".to_variant());
    }
    if choices.file_system == FileSystem::Ext4 {
        options.insert("take-ownership".to_owned(), true.to_variant());
    }
    if let Some(unit) = choices.unit {
        options.insert("mkfs-args".to_owned(), choices.file_system.unit_arguments(unit, sector).to_variant());
    }
    (choices.file_system.udisks_type(), options).to_variant()
}

/// `Manager.ResolveDevice`'s arguments for the block device at `device`.
#[must_use]
pub fn resolve_arguments(device: &Path) -> glib::Variant {
    let spec: BTreeMap<String, glib::Variant> =
        BTreeMap::from([("path".to_owned(), device.to_string_lossy().into_owned().to_variant())]);
    (spec, BTreeMap::<String, glib::Variant>::new()).to_variant()
}

/// A sector's size when the device does not say (and a drive with no device).
pub const SECTOR: u32 = 512;

/// The sector size of the block device at `device` (`/sys/class/block/<name>/queue/logical_block_size`; a partition
/// has its disk's), [`SECTOR`] when it does not say.
#[must_use]
pub fn sector_size(device: &Path) -> u32 {
    let Some(name) = device.file_name() else { return SECTOR };
    let class = Path::new("/sys/class/block").join(name);
    let queue = |folder: &Path| std::fs::read_to_string(folder.join("queue/logical_block_size")).ok();
    queue(&class)
        .or_else(|| class.canonicalize().ok().and_then(|node| node.parent().and_then(queue)))
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(SECTOR)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn drive(kind: DriveKind, device: Option<&str>) -> DriveInfo {
        DriveInfo {
            id: None,
            letter: Some('E'),
            label: "USB DISK".to_owned(),
            root: None,
            mount_point: Some(PathBuf::from("/run/media/u/USB DISK")),
            kind,
            can_eject: true,
            icon_names: Vec::new(),
            device: device.map(PathBuf::from),
            fstype: None,
            block_size_bytes: None,
        }
    }

    #[test]
    fn the_system_and_what_holds_it_are_never_formatted() {
        let stick = drive(DriveKind::Removable, Some("/dev/sdb1"));
        assert_eq!(refusal(&stick, false, false, false), None, "a stick is formatted");
        assert_eq!(refusal(&stick, true, false, false), Some(Refusal::SystemDrive));
        assert_eq!(refusal(&stick, false, true, false), Some(Refusal::HoldsSystem));
        assert_eq!(refusal(&stick, true, true, true), Some(Refusal::SystemDrive));
        assert_eq!(refusal(&stick, false, true, true), Some(Refusal::HoldsSystem));
        let none = Some(Refusal::NotABlockDevice);
        assert_eq!(refusal(&drive(DriveKind::Removable, None), false, false, false), none);
        assert_eq!(refusal(&drive(DriveKind::Network, Some("/dev/x")), false, false, false), none);
        assert_eq!(refusal(&drive(DriveKind::Device, Some("/dev/x")), false, false, false), none);
        // Files shows "Format drive" for every drive but a network one and the system drive
        assert!(offered_for(&stick, false, false));
        assert!(!offered_for(&stick, true, false));
        assert!(!offered_for(&drive(DriveKind::Network, None), false, false));
    }

    #[test]
    fn a_partition_beside_the_system_is_shown_and_never_formatted() {
        // the owner's rule: "35 GB Volume (D:)", macOS's partition on the Mac's own disk, not mounted
        let macos = DriveInfo { mount_point: None, ..drive(DriveKind::Fixed, Some("/dev/nvme0n1p2")) };
        assert!(!offered_for(&macos, false, true), "no Format drive card");
        assert_eq!(refusal(&macos, false, false, true), Some(Refusal::SystemDisk), "refused if asked anyway");
        let stick = drive(DriveKind::Removable, Some("/dev/sdb1"));
        assert!(offered_for(&stick, false, false), "a stick is still offered");
        assert_eq!(refusal(&stick, false, false, false), None);
    }

    #[test]
    fn a_quick_format_asks_udisks_for_the_file_system_and_label() {
        let choices = Choices { file_system: FileSystem::ExFat, unit: None, label: "PHOTOS".to_owned(), quick: true };
        assert_eq!(
            format_arguments(&choices, 512).print(true).as_str(),
            "('exfat', {'label': <'PHOTOS'>, 'update-partition-type': <true>})"
        );
    }

    #[test]
    fn a_full_format_writes_zeros_and_the_unit_goes_to_the_program() {
        let fat = Choices { file_system: FileSystem::Fat32, unit: Some(32 * KIB), label: String::new(), quick: false };
        assert_eq!(
            format_arguments(&fat, 512).print(true).as_str(),
            "('vfat', {'erase': <'zero'>, 'label': <''>, 'mkfs-args': <['-s', '64']>, 'update-partition-type': <true>})"
        );
        let ext4 = Choices { file_system: FileSystem::Ext4, unit: Some(4096), label: "data".to_owned(), quick: true };
        assert_eq!(
            format_arguments(&ext4, 4096).print(true).as_str(),
            "('ext4', {'label': <'data'>, 'mkfs-args': <['-b', '4096']>, 'take-ownership': <true>, \
             'update-partition-type': <true>})"
        );
        let ntfs = Choices { file_system: FileSystem::Ntfs, unit: Some(4096), label: "x".to_owned(), quick: true };
        assert!(format_arguments(&ntfs, 512).print(true).contains("'mkfs-args': <['-c', '4096']>"));
        assert_eq!(
            resolve_arguments(Path::new("/dev/sdb1")).print(true).as_str(),
            "({'path': <'/dev/sdb1'>}, @a{sv} {})"
        );
    }

    #[test]
    fn windows_offers_what_fits_the_drive() {
        let (offered, default) = FileSystem::offered(DriveKind::Removable, 16 * 1024 * 1024 * 1024);
        assert_eq!(offered, FileSystem::ALL.to_vec());
        assert_eq!(default, FileSystem::Fat32);
        let (offered, default) = FileSystem::offered(DriveKind::Removable, 64 * 1024 * 1024 * 1024);
        assert!(!offered.contains(&FileSystem::Fat32), "FAT32 only up to 32 GB");
        assert_eq!(default, FileSystem::ExFat);
        assert_eq!(FileSystem::offered(DriveKind::Fixed, 1).1, FileSystem::Ntfs);
        assert_eq!(FileSystem::Fat32.allocation_units(4096).first(), Some(&4096), "no unit below a sector");
        assert_eq!(FileSystem::Fat32.allocation_units(512).len(), 8);
        assert!(FileSystem::Fat32.label_fits("ABCDEFGHIJK") && !FileSystem::Fat32.label_fits("ABCDEFGHIJKL"));
        assert!(FileSystem::Ext4.label_fits("sixteen bytes ok") && !FileSystem::Ext4.label_fits("ééééééééé"));
    }
}
