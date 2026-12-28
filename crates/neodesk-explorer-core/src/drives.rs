// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Drives section and widget (SB-07, HOME-03, DRV-01, DRV-04): the system drive and every drive GIO's volume
//! monitor shows (`udisks2` sticks and disks, `GVfs` phones, cameras and network mounts), each with its Windows letter
//! (NAV-13, [`crate::drive_letters`]) and how full it is.
//!
//! Which mounts are drives follows reports/files-spike-drive-letters.md: the root filesystem is C:; GIO's
//! user-visible mounts and volumes are drives; system mounts (EFI, `/boot`, tmpfs) are not. A block filesystem is
//! known by its UUID, anything else by the location it is mounted from. An unmounted volume takes its letter from
//! its UUID when it is first listed, so it keeps the same letter before and after it is mounted.
//!
//! The volume monitor is a GObject with signals, so [`discover`] runs on the main thread.
//!
//! A drive's block device and what it is made of are read from sysfs ([`BlockTree`]): Format (OPS-38) refuses a drive
//! that holds the running system, and the system drive's label (PROP-04) is its filesystem's, as Windows shows it.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gio::prelude::*;
use neodesk_core::paths::{self, XdgDirs};

use crate::drive_letters::{Drive, DriveId, Letters, StateError};

const MOUNTINFO: &str = "/proc/self/mountinfo";
const BY_UUID: &str = "/dev/disk/by-uuid";
const BY_LABEL: &str = "/dev/disk/by-label";
const SYS_BLOCK: &str = "/sys/dev/block";
const SWAPS: &str = "/proc/swaps";
const DEV: &str = "/dev";
/// The places of the running system: a drive holding one (or the user's home, or swap) holds the system.
const SYSTEM_PATHS: [&str; 11] =
    ["/", "/boot", "/boot/efi", "/efi", "/usr", "/var", "/etc", "/opt", "/srv", "/root", "/home"];
/// sysfs: a partition's own file, a device's parts, and its name in `/dev`.
const PARTITION: &str = "partition";
const SLAVES: &str = "slaves";
const UEVENT: &str = "uevent";
const DEVNAME: &str = "DEVNAME=";
/// udev writes a byte that cannot stand in a link's name as `\xHH`.
const UDEV_ESCAPE: &str = "\\x";
const HEX: u32 = 16;
const ESCAPE_DIGITS: usize = 2;
const MINOR_BITS: u64 = 8; // Linux dev_t: major in bits 8-19 (and above 32), minor in 0-7 (and 20-31)
const STATE: [&str; 3] = ["neodesk", "explorer", "drive-letters"];
/// Windows' name for a fixed disk without a label.
pub const LOCAL_DISK: &str = "Local Disk";
/// A drive more than this full is drawn red (HOME-03: "red above 90 %").
pub const NEARLY_FULL: f64 = 0.9;
/// GIO's identifier of a volume's block device.
const UNIX_DEVICE: &str = "unix-device";
const FILESYSTEM_ATTRIBUTES: &str = "filesystem::size,filesystem::free,filesystem::used,filesystem::type";

/// What sort of drive it is (its icon and whether it can be ejected).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    /// The system drive or another fixed disk.
    Fixed,
    /// A stick, card or other removable medium.
    Removable,
    /// A network share.
    Network,
    /// A phone or camera (`GVfs`' MTP and PTP back ends).
    Device,
}

/// A drive as File Explorer shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct DriveInfo {
    /// What identifies it.
    pub id: Option<DriveId>,
    /// Its letter, when it has one.
    pub letter: Option<char>,
    /// Its own name (the volume label, or "Local Disk").
    pub label: String,
    /// Where it is mounted (`None` only for an offline mapped network share waiting to reconnect).
    pub root: Option<String>,
    /// Its local mount point.
    pub mount_point: Option<PathBuf>,
    /// What sort of drive.
    pub kind: DriveKind,
    /// Whether "Eject" applies.
    pub can_eject: bool,
    /// Icon names from GIO, best first.
    pub icon_names: Vec<String>,
    /// The block device its filesystem is on (`/dev/sdb1`), when it is one (a phone or a share is not).
    pub device: Option<PathBuf>,
    /// Filesystem type detected from the mount table or udev (`ext4`, `ntfs3`, `exfat`, `apfs`, `btrfs`, ...).
    pub fstype: Option<String>,
    /// Raw partition/device size in bytes from sysfs (`/sys/dev/block/<maj>:<min>/size * 512`), used to show
    /// capacity bars even before an external or secondary OS volume is mounted.
    pub block_size_bytes: Option<u64>,
}

impl DriveInfo {
    /// The name Windows shows: "Local Disk (C:)", "USB DISK (E:)", or the label alone without a letter.
    #[must_use]
    pub fn display_name(&self) -> String {
        match self.letter {
            Some(letter) => format!("{} ({letter}:)", self.label),
            None => self.label.clone(),
        }
    }
}

/// How full a drive is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// Bytes in all.
    pub total: u64,
    /// Bytes free.
    pub free: u64,
    /// More than nine tenths used (drawn red).
    pub nearly_full: bool,
}

/// How full the local filesystem mounted at `path` is via POSIX `statvfs(2)` — works across every kernel
/// and FUSE filesystem (`ext4`, `btrfs`, `xfs`, `f2fs`, `ntfs3`, `ntfs-3g`, `exfat`, `vfat`, `apfs`, `hfsplus`,
/// `udf`, `zfs`, `sshfs`, `cifs`, `nfs`).
#[must_use]
pub fn statvfs_usage(path: &Path) -> Option<Usage> {
    let stat = rustix::fs::statvfs(path).ok()?;
    let unit = if stat.f_frsize > 0 { stat.f_frsize } else { stat.f_bsize };
    let total = stat.f_blocks.saturating_mul(unit);
    if total == 0 {
        return None;
    }
    let free = stat.f_bavail.saturating_mul(unit).min(total);
    #[allow(clippy::cast_precision_loss)] // a ratio
    let used = total.saturating_sub(free) as f64 / total as f64;
    Some(Usage { total, free, nearly_full: used > NEARLY_FULL })
}

fn usage_from_info(info: &gio::FileInfo) -> Option<Usage> {
    let total = info.attribute_uint64("filesystem::size");
    if total == 0 {
        return None;
    }
    let free = if info.has_attribute("filesystem::free") {
        info.attribute_uint64("filesystem::free").min(total)
    } else if info.has_attribute("filesystem::used") {
        total.saturating_sub(info.attribute_uint64("filesystem::used"))
    } else {
        0
    };
    #[allow(clippy::cast_precision_loss)] // a ratio
    let used = total.saturating_sub(free) as f64 / total as f64;
    Some(Usage { total, free, nearly_full: used > NEARLY_FULL })
}

/// How full the filesystem holding `root` is (None when it does not say).
///
/// Queries GIO first (handling network shares `smb://`, `sftp://`, `mtp://`, `afc://` as well as local mounts),
/// accepts either `filesystem::free` or `filesystem::size - filesystem::used`, and falls back to POSIX
/// `statvfs(2)` for any local mount whose GIO backend omits capacity attributes.
#[must_use]
pub fn usage(root: &gio::File) -> Option<Usage> {
    if let Ok(info) = root.query_filesystem_info(FILESYSTEM_ATTRIBUTES, gio::Cancellable::NONE)
        && let Some(found) = usage_from_info(&info)
    {
        return Some(found);
    }
    root.path().as_deref().and_then(statvfs_usage)
}

/// Best available live capacity for `drive` across every mounted filesystem type.
#[must_use]
pub fn drive_usage(drive: &DriveInfo) -> Option<Usage> {
    drive
        .root
        .as_deref()
        .and_then(|uri| usage(&gio::File::for_uri(uri)))
        .or_else(|| drive.mount_point.as_deref().and_then(statvfs_usage))
}

fn size_bytes_at(sys_block: &Path, device: (u64, u64)) -> Option<u64> {
    let text = std::fs::read_to_string(sys_block.join(format!("{}:{}", device.0, device.1)).join("size")).ok()?;
    let sectors: u64 = text.trim().parse().ok()?;
    (sectors > 0).then(|| sectors.saturating_mul(512))
}

/// Read the raw size in bytes of block device `device` (`/dev/nvme0n1p2`) from sysfs (`size` sectors × 512).
#[must_use]
pub fn block_device_size_bytes(device: &Path) -> Option<u64> {
    let meta = std::fs::metadata(device).ok()?;
    if meta.rdev() == 0 {
        return None;
    }
    size_bytes_at(Path::new(SYS_BLOCK), split(meta.rdev()))
}

fn parse_udev_fstype(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("E:ID_FS_TYPE="))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Read the udev-probed filesystem type (`ID_FS_TYPE`) for block device `device` without spawning `blkid`.
#[must_use]
pub fn block_device_fstype(device: &Path) -> Option<String> {
    let meta = std::fs::metadata(device).ok()?;
    if meta.rdev() == 0 {
        return None;
    }
    let (maj, min) = split(meta.rdev());
    let text = std::fs::read_to_string(format!("/run/udev/data/b{maj}:{min}")).ok()?;
    parse_udev_fstype(&text)
}

/// One line of the mount table: device numbers, mount point, and filesystem type.
struct Mounted {
    device: (u64, u64),
    point: PathBuf,
    fstype: String,
}

fn unescape(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn mount_table(text: &str) -> Vec<Mounted> {
    text.lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let fields: Vec<&str> = before.split(' ').collect();
            let (major, minor) = fields.get(2)?.split_once(':')?;
            let fstype = after.split(' ').next().unwrap_or_default().to_owned();
            Some(Mounted {
                device: (major.parse().ok()?, minor.parse().ok()?),
                point: PathBuf::from(unescape(fields.get(4)?)),
                fstype,
            })
        })
        .collect()
}

fn split(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> MINOR_BITS) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

/// Each block device's filesystem UUID, by device numbers.
fn uuids() -> BTreeMap<(u64, u64), String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(BY_UUID).into_iter().flatten().flatten() {
        if let Ok(meta) = std::fs::metadata(entry.path()) {
            found.insert(split(meta.rdev()), entry.file_name().to_string_lossy().into_owned());
        }
    }
    found
}

/// The filesystem UUIDs of the mount points in the mount table.
fn mount_uuids() -> BTreeMap<PathBuf, String> {
    let by_device = uuids();
    mounted().into_iter().filter_map(|m| by_device.get(&m.device).map(|u| (m.point, u.clone()))).collect()
}

/// udev's link name `name` as the label it stands for (`USB\x20DISK` → `USB DISK`).
fn unescape_udev(name: &str) -> String {
    let mut bytes = Vec::with_capacity(name.len());
    let mut rest = name;
    while let Some(at) = rest.find(UDEV_ESCAPE) {
        bytes.extend_from_slice(&rest.as_bytes()[..at]);
        let digits = rest.get(at + UDEV_ESCAPE.len()..at + UDEV_ESCAPE.len() + ESCAPE_DIGITS);
        if let Some(byte) = digits.and_then(|d| u8::from_str_radix(d, HEX).ok()) {
            bytes.push(byte);
            rest = &rest[at + UDEV_ESCAPE.len() + ESCAPE_DIGITS..];
        } else {
            bytes.extend_from_slice(UDEV_ESCAPE.as_bytes());
            rest = &rest[at + UDEV_ESCAPE.len()..];
        }
    }
    bytes.extend_from_slice(rest.as_bytes());
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Each block device's filesystem label, by device numbers.
fn labels() -> BTreeMap<(u64, u64), String> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(BY_LABEL).into_iter().flatten().flatten() {
        if let Ok(meta) = std::fs::metadata(entry.path()) {
            found.insert(split(meta.rdev()), unescape_udev(&entry.file_name().to_string_lossy()));
        }
    }
    found
}

fn mounted() -> Vec<Mounted> {
    std::fs::read_to_string(MOUNTINFO).map_or_default(|t| mount_table(&t))
}

/// The device numbers of the filesystem mounted at `point`.
fn device_at(table: &[Mounted], point: &Path) -> Option<(u64, u64)> {
    table.iter().rev().find(|m| m.point == point).map(|m| m.device)
}

/// The block devices as sysfs shows them: what each is made of (a partition's disk, a mapped device's parts).
#[derive(Debug, Clone)]
pub struct BlockTree {
    /// `/sys/dev/block`: one link per device, named by its numbers.
    root: PathBuf,
}

impl BlockTree {
    /// The machine's.
    #[must_use]
    pub fn system() -> Self {
        Self { root: PathBuf::from(SYS_BLOCK) }
    }

    /// A tree laid out at `root` as `/sys/dev/block` is.
    #[must_use]
    pub fn at(root: PathBuf) -> Self {
        Self { root }
    }

    /// The device's own folder in sysfs (None: not a block device, as a FUSE or network filesystem is not).
    fn node(&self, device: (u64, u64)) -> Option<PathBuf> {
        self.root.join(format!("{}:{}", device.0, device.1)).canonicalize().ok()
    }

    /// The device's name in `/dev`.
    #[must_use]
    pub fn device_path(&self, device: (u64, u64)) -> Option<PathBuf> {
        let uevent = std::fs::read_to_string(self.node(device)?.join(UEVENT)).ok()?;
        let name = uevent.lines().find_map(|line| line.strip_prefix(DEVNAME))?;
        Some(Path::new(DEV).join(name))
    }

    /// The device and everything it is made of, as sysfs folders: a partition's disk, a mapped or RAID device's
    /// parts, and theirs.
    fn below(&self, device: (u64, u64)) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        let mut pending: Vec<PathBuf> = self.node(device).into_iter().collect();
        while let Some(node) = pending.pop() {
            if !found.insert(node.clone()) {
                continue;
            }
            if node.join(PARTITION).is_file()
                && let Some(disk) = node.parent()
            {
                pending.push(disk.to_path_buf());
            }
            for part in std::fs::read_dir(node.join(SLAVES)).into_iter().flatten().flatten() {
                if let Ok(part) = part.path().canonicalize() {
                    pending.push(part);
                }
            }
        }
        found
    }

    /// Whether `device` is, or is part of, any of `system` (the devices the running system is on).
    #[must_use]
    pub fn holds_any(&self, device: (u64, u64), system: &[(u64, u64)]) -> bool {
        let Some(node) = self.node(device) else { return false };
        system.iter().any(|held| self.below(*held).contains(&node))
    }

    /// The whole disks `device` is on: of the device and what it is made of, those that are neither a partition nor
    /// made of other devices.
    fn disks(&self, device: (u64, u64)) -> BTreeSet<PathBuf> {
        self.below(device)
            .into_iter()
            .filter(|node| {
                !node.join(PARTITION).is_file()
                    && std::fs::read_dir(node.join(SLAVES)).map_or(true, |mut parts| parts.next().is_none())
            })
            .collect()
    }

    /// Whether `device` is on a physical disk that any of `system` is on (the owner's rule, 2026-11-30: a partition
    /// beside the running system's, such as a Mac's macOS partition whose firmware updates macOS installs, is shown
    /// but never formatted nor relabelled).
    #[must_use]
    pub fn shares_disk_with_any(&self, device: (u64, u64), system: &[(u64, u64)]) -> bool {
        let disks = self.disks(device);
        !disks.is_empty() && system.iter().any(|held| !self.disks(*held).is_disjoint(&disks))
    }
}

fn swap_devices(swaps: &str) -> Vec<(u64, u64)> {
    let mut found = Vec::new();
    for name in swaps.lines().skip(1).filter_map(|line| line.split_whitespace().next()) {
        // a swap partition is the device itself; a swap file is on its filesystem's device
        if let Ok(meta) = std::fs::metadata(unescape(name)) {
            found.push(if meta.rdev() == 0 { split(meta.dev()) } else { split(meta.rdev()) });
        }
    }
    found
}

/// The devices the running system is on: those of the system's places, of the mount holding `home`, and of swap.
fn system_devices(table: &[Mounted], home: &Path) -> Vec<(u64, u64)> {
    let home_mount = table.iter().filter(|m| home.starts_with(&m.point)).max_by_key(|m| m.point.components().count());
    let mut found: Vec<(u64, u64)> = table
        .iter()
        .filter(|m| SYSTEM_PATHS.iter().any(|p| m.point == Path::new(p)))
        .chain(home_mount)
        .map(|m| m.device)
        .collect();
    let swaps = std::fs::read_to_string(SWAPS).unwrap_or_default();
    found.extend(swap_devices(&swaps));
    found
}

/// The block device of the filesystem mounted at `mount_point` (`/dev/sdb1`), when it is on one.
#[must_use]
pub fn block_device(mount_point: &Path) -> Option<PathBuf> {
    BlockTree::system().device_path(device_at(&mounted(), mount_point)?)
}

/// Whether the filesystem mounted at `mount_point` holds the running system: it, or a device it is made of, holds one
/// of the system's places, the user's `home` or swap.
#[must_use]
pub fn holds_system(mount_point: &Path, home: &Path) -> bool {
    let table = mounted();
    let Some(device) = device_at(&table, mount_point) else { return false };
    BlockTree::system().holds_any(device, &system_devices(&table, home))
}

/// Whether the block device at `device` (`/dev/nvme0n1p2`) is on a physical disk the running system is on: one that
/// holds one of the system's places, the user's `home` or swap. A partition there is shown and never formatted nor
/// relabelled, whether it is mounted or not.
///
/// # Errors
/// `device` cannot be read as a block device (then nothing is known of its disk, and the caller refuses).
pub fn on_system_disk(device: &Path, home: &Path) -> io::Result<bool> {
    let meta = std::fs::metadata(device)?;
    if meta.rdev() == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not a device", device.display())));
    }
    Ok(BlockTree::system().shares_disk_with_any(split(meta.rdev()), &system_devices(&mounted(), home)))
}

/// The letters' state file, read and kept.
#[derive(Debug)]
pub struct LetterBook {
    path: PathBuf,
    /// The letters drives hold.
    pub letters: Letters,
    /// Why the file on disk could not be read (it is replaced at the next save, never half read).
    pub problem: Option<StateError>,
}

impl LetterBook {
    /// Read `$XDG_STATE_HOME/neodesk/explorer/drive-letters`; a garbled file is reported and started afresh.
    ///
    /// # Errors
    /// The file exists but cannot be read at all.
    pub fn open(dirs: &XdgDirs) -> io::Result<Self> {
        Self::at(STATE.iter().fold(dirs.state_home.clone(), |p, part| p.join(part)))
    }

    /// The same, at `path`.
    ///
    /// # Errors
    /// The file exists but cannot be read at all.
    pub fn at(path: PathBuf) -> io::Result<Self> {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(err) if err.kind() == io::ErrorKind::InvalidData => String::from("\0"), // not text: garbled
            Err(err) => return Err(err),
        };
        match Letters::parse(&text) {
            Ok(letters) => Ok(Self { path, letters, problem: None }),
            Err(problem) => Ok(Self { path, letters: Letters::default(), problem: Some(problem) }),
        }
    }

    /// No letters yet, kept at `path` (used when the state file could not be read at all).
    #[must_use]
    pub fn empty(path: PathBuf) -> Self {
        Self { path, letters: Letters::default(), problem: None }
    }

    /// Write the letters back.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn save(&mut self) -> io::Result<()> {
        paths::write_atomic(&self.path, &self.letters.render())?;
        self.problem = None;
        Ok(())
    }
}

fn classify_kind(removable: bool, root: Option<&gio::File>) -> DriveKind {
    if let Some(root) = root {
        let scheme = root.uri_scheme().map_or_default(|s| s.to_string());
        match scheme.as_str() {
            "smb" | "sftp" | "ftp" | "ftps" | "dav" | "davs" | "afp" | "nfs" | "network" => return DriveKind::Network,
            "mtp" | "gphoto2" | "afc" => return DriveKind::Device,
            _ => {}
        }
    }
    if removable { DriveKind::Removable } else { DriveKind::Fixed }
}

fn kind_of(drive: Option<&gio::Drive>, root: Option<&gio::File>) -> DriveKind {
    classify_kind(drive.is_some_and(|d| d.is_removable() || d.is_media_removable()), root)
}

/// The system drive's id: its filesystem's UUID or, for a root that has none (an overlay as in a container, NFS, ZFS,
/// a live system), where it is mounted from, as for any other drive without one. Without an id it took no letter: it
/// was "Local Disk", not "Local Disk (C:)", and `C:\` typed in the address bar led nowhere.
fn system_id(uuid: Option<&str>, root_uri: &str) -> Option<DriveId> {
    uuid.and_then(DriveId::filesystem).or_else(|| DriveId::location(root_uri))
}

struct MountSnapshot {
    shadowed: bool,
    root: gio::File,
    name: String,
    volume_uuid: Option<String>,
    volume_device: Option<PathBuf>,
    kind_hint: DriveKind,
    can_eject: bool,
    icon_names: Vec<String>,
}

fn drive_from_mount(
    snap: MountSnapshot,
    uuid_at: &BTreeMap<PathBuf, String>,
    table: &[Mounted],
    tree: &BlockTree,
    seen_roots: &mut Vec<PathBuf>,
) -> Option<DriveInfo> {
    if snap.shadowed {
        return None;
    }
    let path = snap.root.path();
    if path.as_ref().is_some_and(|p| seen_roots.contains(p)) {
        return None;
    }
    let id = path
        .as_ref()
        .and_then(|p| uuid_at.get(p))
        .and_then(|u| DriveId::filesystem(u))
        .or_else(|| snap.volume_uuid.as_deref().and_then(DriveId::filesystem))
        .or_else(|| DriveId::location(&snap.root.uri()));
    if let Some(p) = &path {
        seen_roots.push(p.clone());
    }
    let device = snap
        .volume_device
        .or_else(|| path.as_deref().and_then(|p| device_at(table, p)).and_then(|d| tree.device_path(d)));
    let fstype = path
        .as_deref()
        .and_then(|p| table.iter().rev().find(|m| m.point == p).map(|m| m.fstype.clone()))
        .filter(|s| !s.is_empty())
        .or_else(|| device.as_deref().and_then(block_device_fstype))
        .or_else(|| snap.root.uri_scheme().map(|s| s.to_string()).filter(|s| s != "file"));
    let block_size_bytes = device.as_deref().and_then(block_device_size_bytes);
    let is_loop = device.as_deref().is_some_and(neodesk_core::drives::is_loop_device);
    let mut icon_names = snap.icon_names;
    if is_loop && (icon_names.is_empty() || icon_names.iter().all(|n| n.contains("harddisk"))) {
        icon_names.insert(0, "media-optical".to_owned());
    }
    let root_uri = snap.root.uri().to_string();
    Some(DriveInfo {
        id,
        letter: None,
        label: snap.name,
        kind: if is_loop { DriveKind::Removable } else { snap.kind_hint },
        root: Some(root_uri),
        mount_point: path,
        can_eject: is_loop || snap.can_eject,
        icon_names,
        device,
        fstype,
        block_size_bytes,
    })
}

fn integrate_mapped_network_and_assign(
    found: &mut Vec<DriveInfo>,
    mapped_network: &[neodesk_core::drives::MappedNetworkDrive],
    book: &mut LetterBook,
) {
    for mapped in mapped_network {
        if let Some(existing) = found
            .iter_mut()
            .find(|d| d.root.as_deref().is_some_and(|u| neodesk_core::drives::smb_uris_match(u, &mapped.uri)))
        {
            existing.label.clone_from(&mapped.label);
            existing.kind = DriveKind::Network;
            existing.can_eject = true;
            if let Some(ref id) = existing.id {
                book.letters.pin_letter(mapped.letter, id.clone());
            }
        } else if let Some(id) = DriveId::location(&mapped.uri) {
            book.letters.pin_letter(mapped.letter, id.clone());
            found.push(DriveInfo {
                id: Some(id),
                letter: Some(mapped.letter),
                label: mapped.label.clone(),
                root: None,
                mount_point: None,
                kind: DriveKind::Network,
                can_eject: true,
                icon_names: vec!["folder-remote".to_owned(), "network-server".to_owned()],
                device: None,
                fstype: Some("smb".to_owned()),
                block_size_bytes: None,
            });
        }
    }
    let present: Vec<Drive> =
        found.iter().enumerate().filter_map(|(i, d)| d.id.clone().map(|id| Drive { id, system: i == 0 })).collect();
    let letters = book.letters.assign(&present);
    let mut given = present.iter().zip(letters);
    for drive in found.iter_mut() {
        if drive.id.is_some() {
            drive.letter = given.next().and_then(|(_, letter)| letter);
        }
    }
    if found.len() > 1 {
        found[1..].sort_by_key(|d| (d.letter.is_none(), d.letter));
    }
}

/// Every drive present now, in Files' order (C: first, then by letter), each given its letter (the book is
/// updated; save it after).
#[must_use]
pub fn discover(monitor: &gio::VolumeMonitor, book: &mut LetterBook) -> Vec<DriveInfo> {
    let uuid_at = mount_uuids();
    let table = mounted();
    let tree = BlockTree::system();
    let mut found: Vec<DriveInfo> = Vec::new();
    let root = gio::File::for_path("/");
    let root_device = device_at(&table, Path::new("/"));
    let root_dev_path = root_device.and_then(|d| tree.device_path(d));
    let root_fstype = table
        .iter()
        .rev()
        .find(|m| m.point == Path::new("/"))
        .map(|m| m.fstype.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| root_dev_path.as_deref().and_then(block_device_fstype));
    let root_block_size = root_dev_path.as_deref().and_then(block_device_size_bytes);
    found.push(DriveInfo {
        id: system_id(uuid_at.get(Path::new("/")).map(String::as_str), &root.uri()),
        letter: None,
        // its filesystem's label, as Windows shows C:'s; "Local Disk" when it has none
        label: root_device.and_then(|d| labels().remove(&d)).unwrap_or_else(|| LOCAL_DISK.to_owned()),
        root: Some(root.uri().to_string()),
        mount_point: Some(PathBuf::from("/")),
        kind: DriveKind::Fixed,
        can_eject: false,
        icon_names: vec!["drive-harddisk".to_owned()],
        device: root_dev_path,
        fstype: root_fstype,
        block_size_bytes: root_block_size,
    });
    let mut seen_roots: Vec<PathBuf> = vec![PathBuf::from("/")];
    for mount in monitor.mounts() {
        let mount_root = mount.root();
        let drive = mount.drive();
        let volume = mount.volume();
        let snap = MountSnapshot {
            shadowed: mount.is_shadowed(),
            name: mount.name().to_string(),
            volume_uuid: volume.as_ref().and_then(|v| v.identifier("uuid")).map(|u| u.to_string()),
            volume_device: volume.as_ref().and_then(|v| v.identifier(UNIX_DEVICE)).map(|d| PathBuf::from(d.as_str())),
            kind_hint: kind_of(drive.as_ref(), Some(&mount_root)),
            can_eject: mount.can_eject() || mount.can_unmount(),
            icon_names: crate::item::icon_names(Some(&mount.icon())),
            root: mount_root,
        };
        if let Some(info) = drive_from_mount(snap, &uuid_at, &table, &tree, &mut seen_roots) {
            found.push(info);
        }
    }
    // Unmounted local block volumes are never exposed as "click to mount" cards (`H210`): NeoDesk's resident
    // `DriveManager` (and Explorer's volume watcher) automounts every mountable non-hidden disk as soon as it is
    // connected, while hidden/encrypted OS partitions (EFI, WinRE, swap, FileVault APFS, BitLocker) stay cleanly
    // hidden instead of cluttering the Drives grid.

    // Integrate persistent user-mapped network drives from `~/.config/neodesk/network-drives.toml` (`H88`):
    // - Pin their chosen drive letter (`M:`-`Z:`) and friendly label on live GVFS mounts.
    // - Include currently unmounted mapped drives so clicking them reconnects seamlessly just like Windows 11.
    let mapped_network = paths::resolve().map_or_default(|d| neodesk_core::drives::load_network_drives(&d));
    integrate_mapped_network_and_assign(&mut found, &mapped_network, book);
    if let Ok(dirs) = paths::resolve() {
        let links: Vec<(char, PathBuf)> =
            found.iter().filter_map(|d| Some((d.letter?, d.mount_point.clone()?))).collect();
        let _ = neodesk_core::drives::sync_drive_links(&dirs, &links);
    }
    found
}

/// The drive a local `path` is on (the one with the longest mount point holding it).
#[must_use]
pub fn drive_of<'a>(drives: &'a [DriveInfo], path: &Path) -> Option<&'a DriveInfo> {
    drives
        .iter()
        .filter(|d| d.mount_point.as_ref().is_some_and(|m| path.starts_with(m)))
        .max_by_key(|d| d.mount_point.as_ref().map_or(0, |m| m.components().count()))
}

/// A non-system writable block device suitable as a target for **Write Image to Disk** or **Clone Drive**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDisk {
    /// Device path (`/dev/sda`, `/dev/mmcblk0`, ...).
    pub device: PathBuf,
    /// Human-readable model/vendor label (`SanDisk Ultra`, `USB Drive`, `Virtual Disk`).
    pub model: String,
    /// Raw disk capacity in bytes.
    pub size_bytes: u64,
    /// Whether the kernel marks the disk as removable.
    pub removable: bool,
}

fn whole_disk_in(tree: &BlockTree, device: (u64, u64)) -> Option<PathBuf> {
    let node = tree.node(device)?;
    let whole_node = if node.join(PARTITION).is_file() { node.parent()?.to_path_buf() } else { node };
    let uevent = std::fs::read_to_string(whole_node.join(UEVENT)).ok()?;
    let devname = uevent.lines().find_map(|l| l.strip_prefix(DEVNAME))?;
    Some(Path::new(DEV).join(devname))
}

/// Resolve the whole-disk device for a partition (e.g. `/dev/sda1` → `/dev/sda`, `/dev/nvme0n1p2` → `/dev/nvme0n1`).
#[must_use]
pub fn whole_disk_of(device: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(device).ok()?;
    whole_disk_in(&BlockTree::system(), split(meta.rdev()))
}

fn list_target_disks_from(
    sys_block: &Path,
    dev_dir: &Path,
    is_system_disk: impl Fn(&Path) -> io::Result<bool>,
) -> Vec<TargetDisk> {
    let mut targets = Vec::new();
    let Ok(entries) = std::fs::read_dir(sys_block) else {
        return targets;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if name_str.starts_with("ram")
            || name_str.starts_with("zram")
            || name_str.starts_with("dm-")
            || name_str.starts_with("sr")
        {
            continue;
        }
        let sys_dir = entry.path();
        if std::fs::read_to_string(sys_dir.join("ro")).is_ok_and(|s| s.trim() == "1") {
            continue;
        }
        let size_bytes = std::fs::read_to_string(sys_dir.join("size"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map_or(0, |sectors| sectors.saturating_mul(512));
        if size_bytes == 0 {
            continue;
        }
        let dev_path = dev_dir.join(name_str);
        if !dev_path.exists() {
            continue;
        }
        // Skip unattached loop slots (size == 0 already filtered, also skip read-only image loops).
        if matches!(is_system_disk(&dev_path), Ok(true) | Err(_)) {
            continue;
        }
        let removable = std::fs::read_to_string(sys_dir.join("removable")).is_ok_and(|s| s.trim() == "1");
        let vendor =
            std::fs::read_to_string(sys_dir.join("device/vendor")).ok().map_or_default(|s| s.trim().to_owned());
        let model_raw =
            std::fs::read_to_string(sys_dir.join("device/model")).ok().map_or_default(|s| s.trim().to_owned());
        let combined =
            [vendor.as_str(), model_raw.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        let model = if !combined.is_empty() {
            combined
        } else if name_str.starts_with("loop") {
            format!("Virtual Disk ({name_str})")
        } else if removable {
            format!("Removable Disk ({name_str})")
        } else {
            format!("Disk ({name_str})")
        };
        targets.push(TargetDisk { device: dev_path, model, size_bytes, removable });
    }
    targets.sort_by(|a, b| b.removable.cmp(&a.removable).then_with(|| a.device.cmp(&b.device)));
    targets
}

/// Enumerate all attached, writable, non-system whole disks suitable for flashing an image or cloning a drive.
///
/// The running OS system disk (hosting `/`, `/boot`, `/home`, or swap) is strictly excluded.
#[must_use]
pub fn list_target_disks(home: &Path) -> Vec<TargetDisk> {
    list_target_disks_from(Path::new("/sys/block"), Path::new(DEV), |dev| on_system_disk(dev, home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mount_table_is_read_with_its_escapes() {
        let text = "36 25 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw\n\
                    90 36 8:17 / /run/media/u/USB\\040DISK rw - vfat /dev/sdb1 rw\nbroken line\n";
        let table = mount_table(text);
        assert_eq!(table.len(), 2);
        assert_eq!(table[0].device, (8, 2));
        assert_eq!(table[1].point, PathBuf::from("/run/media/u/USB DISK"));
        assert_eq!(split(0x811), (8, 17));
    }

    #[test]
    fn the_system_drive_is_local_disk_c_and_comes_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut book = LetterBook::at(dir.path().join("letters")).unwrap();
        let drives = discover(&gio::VolumeMonitor::get(), &mut book);
        assert_eq!(drives[0].mount_point.as_deref(), Some(Path::new("/")));
        assert_eq!(drives[0].label, "Local Disk");
        assert_eq!(drives[0].display_name(), "Local Disk (C:)", "the system drive is C:, whatever its filesystem");
        book.save().unwrap();
        let again = LetterBook::at(dir.path().join("letters")).unwrap();
        assert_eq!(again.letters, book.letters, "letters survive the state file");
        assert!(usage(&gio::File::for_path("/")).is_some_and(|u| u.total > 0 && u.free <= u.total));
        assert_eq!(drive_of(&drives, Path::new("/etc/hosts")).map(|d| d.label.as_str()), Some("Local Disk"));
    }

    #[test]
    fn a_root_without_a_filesystem_uuid_is_known_by_where_it_is_mounted_from() {
        assert_eq!(system_id(Some("1234-ABCD"), "file:///"), DriveId::filesystem("1234-ABCD"));
        assert_eq!(system_id(None, "file:///"), DriveId::location("file:///"), "an overlay root (a container)");
        assert!(system_id(None, "file:///").is_some());
    }

    #[test]
    fn a_garbled_state_file_is_reported_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("letters");
        std::fs::write(&path, "C\tnot-an-id\tseven\n").unwrap();
        let mut book = LetterBook::at(path.clone()).unwrap();
        assert!(book.problem.is_some());
        assert_eq!(book.letters, Letters::default());
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(LetterBook::at(path.clone()).unwrap().problem.is_some(), "binary garbage is garbled too");
        book.save().unwrap();
        assert!(LetterBook::at(path).unwrap().problem.is_none());
    }

    #[test]
    fn udev_link_names_are_read_back_as_labels() {
        assert_eq!(unescape_udev("USB\\x20DISK"), "USB DISK");
        assert_eq!(unescape_udev("a\\x2fb"), "a/b");
        assert_eq!(unescape_udev("EFI"), "EFI");
        assert_eq!(unescape_udev("odd\\xZZ"), "odd\\xZZ", "not an escape: kept");
    }

    /// A sysfs tree: disk sda with partitions sda1 (8:1) and sda2 (8:2), LUKS dm-0 (254:0) on sda2, disk sdb with
    /// sdb1 (8:17); each device's numbers linked to its folder, as `/sys/dev/block` is.
    fn tree() -> (tempfile::TempDir, BlockTree) {
        let dir = tempfile::tempdir().unwrap();
        let devices = dir.path().join("devices");
        let block = dir.path().join("block");
        std::fs::create_dir_all(&block).unwrap();
        for (numbers, folder, name) in [
            ("8:0", "sda", "sda"),
            ("8:1", "sda/sda1", "sda1"),
            ("8:2", "sda/sda2", "sda2"),
            ("254:0", "virtual/dm-0", "dm-0"),
            ("8:16", "sdb", "sdb"),
            ("8:17", "sdb/sdb1", "sdb1"),
        ] {
            let node = devices.join(folder);
            std::fs::create_dir_all(&node).unwrap();
            std::fs::write(node.join(UEVENT), format!("MAJOR=8\n{DEVNAME}{name}\n")).unwrap();
            if folder.contains('/') && !folder.starts_with("virtual") {
                std::fs::write(node.join(PARTITION), "1\n").unwrap();
            }
            std::os::unix::fs::symlink(&node, block.join(numbers)).unwrap();
        }
        std::fs::create_dir_all(devices.join("virtual/dm-0/slaves")).unwrap();
        std::os::unix::fs::symlink(devices.join("sda/sda2"), devices.join("virtual/dm-0/slaves/sda2")).unwrap();
        (dir, BlockTree::at(block))
    }

    #[test]
    fn a_device_holds_the_system_when_the_system_is_on_it_or_on_what_it_is_made_of() {
        let (_dir, tree) = tree();
        let system = [(254, 0)]; // the root filesystem is on the LUKS device
        assert!(tree.holds_any((254, 0), &system), "the root's own device");
        assert!(tree.holds_any((8, 2), &system), "the partition under it");
        assert!(tree.holds_any((8, 0), &system), "the disk under that");
        assert!(!tree.holds_any((8, 1), &system), "the disk's other partition is a drive of its own");
        assert!(!tree.holds_any((8, 17), &system), "another disk");
        assert!(!tree.holds_any((0, 42), &system), "a FUSE filesystem is no block device");
        assert_eq!(tree.device_path((8, 17)), Some(PathBuf::from("/dev/sdb1")));
        assert_eq!(tree.device_path((254, 0)), Some(PathBuf::from("/dev/dm-0")));
        assert_eq!(tree.device_path((0, 42)), None);
    }

    #[test]
    fn a_partition_on_the_system_disk_shares_it_and_a_stick_does_not() {
        let (_dir, tree) = tree();
        let system = [(254, 0)]; // the root filesystem on the LUKS device over sda2
        assert!(tree.shares_disk_with_any((8, 1), &system), "the system disk's other partition (macOS's, unmounted)");
        assert!(tree.shares_disk_with_any((8, 2), &system), "the partition under the system");
        assert!(tree.shares_disk_with_any((8, 0), &system), "the system disk itself");
        assert!(tree.shares_disk_with_any((254, 0), &system), "the system's own device");
        assert!(!tree.shares_disk_with_any((8, 17), &system), "a USB stick is another disk");
        assert!(!tree.shares_disk_with_any((8, 16), &system), "and so is the stick's whole disk");
        assert!(!tree.shares_disk_with_any((0, 42), &system), "a FUSE filesystem is on no disk");
        assert!(!tree.shares_disk_with_any((8, 1), &[]), "no system device known: no disk shared");
    }

    #[test]
    fn a_path_that_is_no_device_is_not_known_to_be_off_the_system_disk() {
        assert!(on_system_disk(Path::new("/nonexistent-device"), Path::new("/nowhere")).is_err());
        assert!(on_system_disk(Path::new("/"), Path::new("/nowhere")).is_err(), "a folder is no device");
    }

    #[test]
    fn the_root_filesystem_holds_the_system() {
        let table = mounted();
        let root = device_at(&table, Path::new("/")).unwrap();
        assert!(system_devices(&table, Path::new("/nowhere")).contains(&root));
        if BlockTree::system().node(root).is_some() {
            assert!(holds_system(Path::new("/"), Path::new("/nowhere")));
        }
    }

    #[test]
    fn names_carry_the_letter_as_windows_writes_it() {
        let drive = DriveInfo {
            id: None,
            letter: Some('E'),
            label: "USB DISK".to_owned(),
            root: None,
            mount_point: None,
            kind: DriveKind::Removable,
            can_eject: true,
            icon_names: Vec::new(),
            device: None,
            fstype: Some("exfat".to_owned()),
            block_size_bytes: Some(32_000_000_000),
        };
        assert_eq!(drive.display_name(), "USB DISK (E:)");
        assert_eq!(DriveInfo { letter: None, ..drive }.display_name(), "USB DISK");
        assert!(statvfs_usage(Path::new("/")).is_some_and(|u| u.total > 0 && u.free <= u.total));
    }

    #[test]
    fn classifies_uri_schemes_and_queries_target_disks_safely() {
        assert_eq!(kind_of(None, Some(&gio::File::for_uri("smb://nas/share"))), DriveKind::Network);
        assert_eq!(kind_of(None, Some(&gio::File::for_uri("sftp://box/data"))), DriveKind::Network);
        assert_eq!(kind_of(None, Some(&gio::File::for_uri("mtp://phone/"))), DriveKind::Device);
        assert_eq!(kind_of(None, Some(&gio::File::for_uri("afc://iphone/"))), DriveKind::Device);
        assert_eq!(kind_of(None, Some(&gio::File::for_path("/"))), DriveKind::Fixed);

        // Safe non-destructive sysfs inspection of whole_disk_of and list_target_disks.
        assert_eq!(whole_disk_of(Path::new("/nonexistent-block-dev")), None);
        let _disks = list_target_disks(Path::new("/nonexistent-home"));
    }

    fn sample_drive(letter: Option<char>, label: &str, root: Option<&str>, mount_point: Option<&str>) -> DriveInfo {
        DriveInfo {
            id: None,
            letter,
            label: label.to_owned(),
            root: root.map(str::to_owned),
            mount_point: mount_point.map(PathBuf::from),
            kind: DriveKind::Fixed,
            can_eject: false,
            icon_names: Vec::new(),
            device: None,
            fstype: None,
            block_size_bytes: None,
        }
    }

    #[test]
    fn usage_and_statvfs_cover_info_attributes_and_fallbacks() {
        assert_eq!(statvfs_usage(Path::new("/nonexistent-neodesk-fs-path")), None);
        assert_eq!(statvfs_usage(Path::new("/proc")), None);

        let empty = gio::FileInfo::new();
        assert_eq!(usage_from_info(&empty), None);

        let with_free = gio::FileInfo::new();
        with_free.set_attribute_uint64("filesystem::size", 1000);
        with_free.set_attribute_uint64("filesystem::free", 400);
        assert_eq!(usage_from_info(&with_free), Some(Usage { total: 1000, free: 400, nearly_full: false }));

        let clamped = gio::FileInfo::new();
        clamped.set_attribute_uint64("filesystem::size", 1000);
        clamped.set_attribute_uint64("filesystem::free", 5000);
        assert_eq!(usage_from_info(&clamped), Some(Usage { total: 1000, free: 1000, nearly_full: false }));

        let with_used = gio::FileInfo::new();
        with_used.set_attribute_uint64("filesystem::size", 1000);
        with_used.set_attribute_uint64("filesystem::used", 950);
        assert_eq!(usage_from_info(&with_used), Some(Usage { total: 1000, free: 50, nearly_full: true }));

        let only_size = gio::FileInfo::new();
        only_size.set_attribute_uint64("filesystem::size", 1000);
        assert_eq!(usage_from_info(&only_size), Some(Usage { total: 1000, free: 0, nearly_full: true }));

        assert_eq!(usage(&gio::File::for_path("/proc")), None);
        assert_eq!(usage(&gio::File::for_path("/nonexistent-neodesk-fs-path")), None);
        assert_eq!(usage(&gio::File::for_uri("smb://unreachable-neodesk-host/share")), None);
    }

    #[test]
    fn drive_usage_prefers_uri_then_falls_back_to_mount_point() {
        let uri_only = sample_drive(Some('C'), LOCAL_DISK, Some("file:///"), None);
        assert!(drive_usage(&uri_only).is_some_and(|u| u.total > 0 && u.free <= u.total));

        let mount_only = sample_drive(Some('C'), LOCAL_DISK, None, Some("/"));
        assert!(drive_usage(&mount_only).is_some_and(|u| u.total > 0 && u.free <= u.total));

        let fallback = sample_drive(Some('Z'), "NAS", Some("smb://unreachable-neodesk-host/share"), Some("/"));
        assert!(drive_usage(&fallback).is_some_and(|u| u.total > 0));

        let offline = sample_drive(Some('Z'), "NAS", None, None);
        assert_eq!(drive_usage(&offline), None);
    }

    #[test]
    fn block_device_metadata_and_udev_parsers_handle_valid_and_missing_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let entry_ok = dir.path().join("8:1");
        let entry_zero = dir.path().join("8:2");
        let entry_bad = dir.path().join("8:3");
        std::fs::create_dir_all(&entry_ok).unwrap();
        std::fs::create_dir_all(&entry_zero).unwrap();
        std::fs::create_dir_all(&entry_bad).unwrap();
        std::fs::write(entry_ok.join("size"), "2048\n").unwrap();
        std::fs::write(entry_zero.join("size"), "0\n").unwrap();
        std::fs::write(entry_bad.join("size"), "not-a-number\n").unwrap();

        assert_eq!(size_bytes_at(dir.path(), (8, 1)), Some(2048 * 512));
        assert_eq!(size_bytes_at(dir.path(), (8, 2)), None);
        assert_eq!(size_bytes_at(dir.path(), (8, 3)), None);
        assert_eq!(size_bytes_at(dir.path(), (8, 99)), None);

        assert_eq!(parse_udev_fstype("S:disk/by-label/DATA\nE:ID_FS_TYPE=ntfs3\n"), Some("ntfs3".to_owned()));
        assert_eq!(parse_udev_fstype("E:ID_FS_TYPE=   \n"), None);
        assert_eq!(parse_udev_fstype("E:ID_MODEL=Drive\n"), None);

        assert_eq!(block_device_size_bytes(Path::new("/nonexistent-block-dev")), None);
        assert_eq!(block_device_size_bytes(Path::new("/")), None);
        assert_eq!(block_device_size_bytes(Path::new("/dev/null")), None);
        assert_eq!(block_device_fstype(Path::new("/nonexistent-block-dev")), None);
        assert_eq!(block_device_fstype(Path::new("/")), None);
        assert_eq!(block_device_fstype(Path::new("/dev/null")), None);
        assert_eq!(block_device(Path::new("/nonexistent-neodesk-mount")), None);
        assert!(!holds_system(Path::new("/nonexistent-neodesk-mount"), Path::new("/nowhere")));

        if let Some(root_dev) = block_device(Path::new("/")) {
            assert!(block_device_size_bytes(&root_dev).is_some_and(|sz| sz > 0));
            let _ = block_device_fstype(&root_dev);
            if let Some(disk) = whole_disk_of(&root_dev) {
                assert_eq!(whole_disk_of(&disk), Some(disk));
            }
            assert!(on_system_disk(&root_dev, Path::new("/")).unwrap());
        }
        assert!(!on_system_disk(Path::new("/dev/null"), Path::new("/")).unwrap());
    }

    #[test]
    fn whole_disk_and_block_tree_handle_diamonds_and_missing_uevent() {
        let (dir, tree) = tree();
        assert_eq!(whole_disk_in(&tree, (8, 1)), Some(PathBuf::from("/dev/sda")));
        assert_eq!(whole_disk_in(&tree, (8, 0)), Some(PathBuf::from("/dev/sda")));
        assert_eq!(whole_disk_in(&tree, (0, 99)), None);

        // Diamond slave graph: md0 depends on both sda1 and sda2, which share parent disk sda.
        let devices = dir.path().join("devices");
        let block = dir.path().join("block");
        let raid = devices.join("virtual/md0");
        std::fs::create_dir_all(raid.join(SLAVES)).unwrap();
        std::fs::write(raid.join(UEVENT), "MAJOR=9\nDEVNAME=md0\n").unwrap();
        std::os::unix::fs::symlink(devices.join("sda/sda1"), raid.join(SLAVES).join("sda1")).unwrap();
        std::os::unix::fs::symlink(devices.join("sda/sda2"), raid.join(SLAVES).join("sda2")).unwrap();
        std::os::unix::fs::symlink(&raid, block.join("9:0")).unwrap();
        assert!(tree.holds_any((8, 0), &[(9, 0)]));
        assert!(tree.shares_disk_with_any((8, 1), &[(9, 0)]));

        // Node whose uevent omits DEVNAME returns None from device_path and whole_disk_in.
        let bare = devices.join("virtual/bare0");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join(UEVENT), "MAJOR=7\n").unwrap();
        std::os::unix::fs::symlink(&bare, block.join("7:99")).unwrap();
        assert_eq!(tree.device_path((7, 99)), None);
        assert_eq!(whole_disk_in(&tree, (7, 99)), None);
    }

    #[test]
    fn swap_devices_mount_escapes_and_system_devices_handle_files_and_custom_home() {
        let dir = tempfile::tempdir().unwrap();
        let swap_file = dir.path().join("swap file");
        std::fs::write(&swap_file, b"swap").unwrap();
        let escaped_swap = swap_file.to_string_lossy().replace(' ', "\\040");
        let swaps_text = format!(
            "Filename\tType\tSize\tUsed\tPriority\n\
             {escaped_swap}\tfile\t1024\t0\t-2\n\
             /dev/null\tpartition\t1024\t0\t-1\n\
             /nonexistent-neodesk-swap\tfile\t1024\t0\t-3\n"
        );
        let found_swaps = swap_devices(&swaps_text);
        let file_dev = split(std::fs::metadata(&swap_file).unwrap().dev());
        let null_rdev = split(std::fs::metadata("/dev/null").unwrap().rdev());
        assert!(found_swaps.contains(&file_dev));
        assert!(found_swaps.contains(&null_rdev));

        let table = mount_table(
            "36 25 8:2 / / rw - ext4 /dev/sda2 rw\n\
             40 36 259:5 / /mnt/users\\011tab\\012nl\\134slash rw - btrfs /dev/nvme0n1p5 rw\n\
             41 36 8:17 / /mnt/users rw - xfs /dev/sdb1 rw\n\
             short line - ext4\n\
             1 2 bad:dev / /bad rw - ext4 /dev/bad rw\n",
        );
        assert_eq!(table.len(), 3);
        assert_eq!(table[1].point, PathBuf::from("/mnt/users\ttab\nnl\\slash"));
        assert_eq!(table[1].device, (259, 5));
        assert_eq!(split((259_u64 << 8) | 5), (259, 5));
        assert_eq!(unescape_udev("trailing\\x"), "trailing\\x");
        assert_eq!(unescape_udev("bad\\xffutf8"), "bad\u{fffd}utf8");

        let sys = system_devices(&table, Path::new("/mnt/users/alice"));
        assert!(sys.contains(&(8, 2)));
        assert!(sys.contains(&(8, 17)));
    }

    #[test]
    fn letter_book_open_empty_and_non_missing_errors() {
        let dir = tempfile::tempdir().unwrap();
        let xdg = XdgDirs {
            home: dir.path().to_path_buf(),
            config_home: dir.path().join("config"),
            cache_home: dir.path().join("cache"),
            state_home: dir.path().join("state"),
            data_home: dir.path().join("data"),
            runtime_dir: None,
        };
        let mut opened = LetterBook::open(&xdg).unwrap();
        assert!(opened.problem.is_none());
        opened.save().unwrap();
        assert!(LetterBook::open(&xdg).unwrap().problem.is_none());

        let mut empty = LetterBook::empty(dir.path().join("empty-letters"));
        assert_eq!(empty.letters, Letters::default());
        empty.save().unwrap();

        assert!(LetterBook::at(dir.path().to_path_buf()).is_err(), "reading a directory fails");
    }

    #[test]
    fn classify_kind_covers_all_schemes_and_removable_flag() {
        for uri in [
            "smb://nas/a",
            "sftp://nas/a",
            "ftp://nas/a",
            "ftps://nas/a",
            "dav://nas/a",
            "davs://nas/a",
            "afp://nas/a",
            "nfs://nas/a",
            "network://nas/a",
        ] {
            assert_eq!(classify_kind(true, Some(&gio::File::for_uri(uri))), DriveKind::Network);
        }
        for uri in ["mtp://phone/", "gphoto2://cam/", "afc://pad/"] {
            assert_eq!(classify_kind(false, Some(&gio::File::for_uri(uri))), DriveKind::Device);
        }
        assert_eq!(classify_kind(true, Some(&gio::File::for_path("/"))), DriveKind::Removable);
        assert_eq!(classify_kind(false, Some(&gio::File::for_path("/"))), DriveKind::Fixed);
        assert_eq!(classify_kind(true, None), DriveKind::Removable);
        assert_eq!(kind_of(None, None), DriveKind::Fixed);
    }

    #[test]
    fn drive_from_mount_handles_shadowed_duplicates_uuid_loop_and_network() {
        let (_dir, tree) = tree();
        let table = mount_table("90 36 8:17 / /mnt/usb rw - exfat /dev/sdb1 rw\n");
        let mut uuid_at = BTreeMap::new();
        uuid_at.insert(PathBuf::from("/mnt/usb"), "USB-UUID-1".to_owned());
        let mut seen = vec![PathBuf::from("/")];

        let shadowed = MountSnapshot {
            shadowed: true,
            root: gio::File::for_path("/mnt/usb"),
            name: "Hidden".to_owned(),
            volume_uuid: None,
            volume_device: None,
            kind_hint: DriveKind::Removable,
            can_eject: true,
            icon_names: Vec::new(),
        };
        assert_eq!(drive_from_mount(shadowed, &uuid_at, &table, &tree, &mut seen), None);

        let dup_root = MountSnapshot {
            shadowed: false,
            root: gio::File::for_path("/"),
            name: "RootDup".to_owned(),
            volume_uuid: None,
            volume_device: None,
            kind_hint: DriveKind::Fixed,
            can_eject: false,
            icon_names: Vec::new(),
        };
        assert_eq!(drive_from_mount(dup_root, &uuid_at, &table, &tree, &mut seen), None);

        let usb = MountSnapshot {
            shadowed: false,
            root: gio::File::for_path("/mnt/usb"),
            name: "USB Stick".to_owned(),
            volume_uuid: None,
            volume_device: None,
            kind_hint: DriveKind::Removable,
            can_eject: true,
            icon_names: vec!["drive-removable-media".to_owned()],
        };
        let usb_info = drive_from_mount(usb, &uuid_at, &table, &tree, &mut seen).unwrap();
        assert_eq!(usb_info.id, DriveId::filesystem("USB-UUID-1"));
        assert_eq!(usb_info.device, Some(PathBuf::from("/dev/sdb1")));
        assert_eq!(usb_info.fstype.as_deref(), Some("exfat"));
        assert_eq!(usb_info.kind, DriveKind::Removable);
        assert!(seen.contains(&PathBuf::from("/mnt/usb")));

        let loop_mount = MountSnapshot {
            shadowed: false,
            root: gio::File::for_path("/mnt/iso"),
            name: "Arch ISO".to_owned(),
            volume_uuid: Some("ISO-UUID-2".to_owned()),
            volume_device: Some(PathBuf::from("/dev/loop3")),
            kind_hint: DriveKind::Fixed,
            can_eject: false,
            icon_names: vec!["drive-harddisk".to_owned()],
        };
        let loop_info = drive_from_mount(loop_mount, &uuid_at, &table, &tree, &mut seen).unwrap();
        assert_eq!(loop_info.id, DriveId::filesystem("ISO-UUID-2"));
        assert_eq!(loop_info.kind, DriveKind::Removable);
        assert!(loop_info.can_eject);
        assert_eq!(loop_info.icon_names.first().map(String::as_str), Some("media-optical"));

        let optical_loop = MountSnapshot {
            shadowed: false,
            root: gio::File::for_path("/mnt/iso2"),
            name: "DVD ISO".to_owned(),
            volume_uuid: None,
            volume_device: Some(PathBuf::from("/dev/loop4")),
            kind_hint: DriveKind::Fixed,
            can_eject: false,
            icon_names: vec!["drive-optical".to_owned()],
        };
        let optical_info = drive_from_mount(optical_loop, &uuid_at, &table, &tree, &mut seen).unwrap();
        assert_eq!(optical_info.icon_names, vec!["drive-optical".to_owned()]);

        let smb = MountSnapshot {
            shadowed: false,
            root: gio::File::for_uri("smb://fileserver/media"),
            name: "Media".to_owned(),
            volume_uuid: None,
            volume_device: None,
            kind_hint: DriveKind::Network,
            can_eject: true,
            icon_names: vec!["folder-remote".to_owned()],
        };
        let smb_uri = smb.root.uri().to_string();
        let smb_info = drive_from_mount(smb, &uuid_at, &table, &tree, &mut seen).unwrap();
        assert_eq!(smb_info.id, DriveId::location(&smb_uri));
        assert_eq!(smb_info.fstype.as_deref(), Some("smb"));
        assert_eq!(smb_info.kind, DriveKind::Network);
    }

    #[test]
    fn integrate_mapped_network_and_assign_pins_live_and_offline_shares_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let mut book = LetterBook::empty(dir.path().join("letters"));
        let mut found = vec![
            DriveInfo {
                id: DriveId::filesystem("ROOT-UUID"),
                ..sample_drive(None, LOCAL_DISK, Some("file:///"), Some("/"))
            },
            DriveInfo {
                id: DriveId::location("smb://nas/photos/"),
                ..sample_drive(None, "raw-mount", Some("smb://nas/photos/"), None)
            },
            DriveInfo {
                id: DriveId::filesystem("USB-UUID"),
                ..sample_drive(None, "USB", Some("file:///mnt/usb"), Some("/mnt/usb"))
            },
            sample_drive(None, "NoId", None, None),
        ];
        let mapped = vec![
            neodesk_core::drives::MappedNetworkDrive {
                letter: 'Z',
                uri: "smb://NAS/photos".to_owned(),
                host: "NAS".to_owned(),
                share: "photos".to_owned(),
                label: "Photos on NAS".to_owned(),
                username: None,
                domain: None,
                auto_mount: true,
            },
            neodesk_core::drives::MappedNetworkDrive {
                letter: 'M',
                uri: "smb://nas/backups".to_owned(),
                host: "nas".to_owned(),
                share: "backups".to_owned(),
                label: "Backups on NAS".to_owned(),
                username: None,
                domain: None,
                auto_mount: true,
            },
        ];

        integrate_mapped_network_and_assign(&mut found, &mapped, &mut book);

        assert_eq!(found.len(), 5);
        assert_eq!(found[0].letter, Some('C'));
        assert_eq!(found[1].letter, Some('D'));
        assert_eq!(found[1].label, "USB");
        assert_eq!(found[2].letter, Some('M'));
        assert_eq!(found[2].label, "Backups on NAS");
        assert_eq!(found[2].root, None);
        assert_eq!(found[2].fstype.as_deref(), Some("smb"));
        assert_eq!(found[3].letter, Some('Z'));
        assert_eq!(found[3].label, "Photos on NAS");
        assert_eq!(found[3].kind, DriveKind::Network);
        assert!(found[3].can_eject);
        assert_eq!(found[4].letter, None);
        assert_eq!(found[4].label, "NoId");
    }

    #[test]
    fn drive_of_picks_longest_matching_mount_point() {
        let drives = vec![
            sample_drive(Some('C'), LOCAL_DISK, Some("file:///"), Some("/")),
            sample_drive(Some('D'), "Data", Some("file:///mnt/data"), Some("/mnt/data")),
            sample_drive(Some('E'), "Sub", Some("file:///mnt/data/sub"), Some("/mnt/data/sub")),
            sample_drive(Some('Z'), "Offline", None, None),
        ];
        assert_eq!(drive_of(&drives, Path::new("/mnt/data/sub/a.txt")).map(|d| d.label.as_str()), Some("Sub"));
        assert_eq!(drive_of(&drives, Path::new("/mnt/data/b.txt")).map(|d| d.label.as_str()), Some("Data"));
        assert_eq!(drive_of(&drives, Path::new("/etc/hosts")).map(|d| d.label.as_str()), Some(LOCAL_DISK));
        assert_eq!(drive_of(&[], Path::new("/")), None);
    }

    #[test]
    fn list_target_disks_from_filters_labels_and_sorts_sysfs_entries() {
        let dir = tempfile::tempdir().unwrap();
        let sys_block = dir.path().join("sys-block");
        let dev_dir = dir.path().join("dev");
        std::fs::create_dir_all(&sys_block).unwrap();
        std::fs::create_dir_all(&dev_dir).unwrap();

        let make_block =
            |name: &str, ro: &str, size: &str, rem: &str, make_dev: bool, vendor: Option<&str>, model: Option<&str>| {
                let entry = sys_block.join(name);
                std::fs::create_dir_all(&entry).unwrap();
                std::fs::write(entry.join("ro"), format!("{ro}\n")).unwrap();
                std::fs::write(entry.join("size"), format!("{size}\n")).unwrap();
                std::fs::write(entry.join("removable"), format!("{rem}\n")).unwrap();
                if vendor.is_some() || model.is_some() {
                    std::fs::create_dir_all(entry.join("device")).unwrap();
                    if let Some(v) = vendor {
                        std::fs::write(entry.join("device/vendor"), v).unwrap();
                    }
                    if let Some(m) = model {
                        std::fs::write(entry.join("device/model"), m).unwrap();
                    }
                }
                if make_dev {
                    std::fs::write(dev_dir.join(name), b"").unwrap();
                }
            };

        make_block("ram0", "0", "1000", "0", true, None, None);
        make_block("zram0", "0", "1000", "0", true, None, None);
        make_block("dm-0", "0", "1000", "0", true, None, None);
        make_block("sr0", "0", "1000", "1", true, None, None);
        make_block("sdd", "1", "1000", "1", true, None, None);
        make_block("sde", "0", "0", "1", true, None, None);
        make_block("sdf", "0", "1000", "1", false, None, None);
        make_block("sda", "0", "1000", "0", true, None, None);
        make_block("sdg", "0", "1000", "0", true, None, None);
        make_block("sdb", "0", "2048", "1", true, Some("SanDisk \n"), Some("Ultra\n"));
        make_block("sdc", "0", "4096", "1", true, None, None);
        make_block("loop2", "0", "1024", "0", true, None, None);
        make_block("nvme1n1", "0", "8192", "0", true, None, None);

        let disks = list_target_disks_from(&sys_block, &dev_dir, |dev| {
            let name = dev.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            match name {
                "sda" => Ok(true),
                "sdg" => Err(io::Error::other("probe error")),
                _ => Ok(false),
            }
        });

        assert_eq!(
            disks,
            vec![
                TargetDisk {
                    device: dev_dir.join("sdb"),
                    model: "SanDisk Ultra".to_owned(),
                    size_bytes: 2048 * 512,
                    removable: true,
                },
                TargetDisk {
                    device: dev_dir.join("sdc"),
                    model: "Removable Disk (sdc)".to_owned(),
                    size_bytes: 4096 * 512,
                    removable: true,
                },
                TargetDisk {
                    device: dev_dir.join("loop2"),
                    model: "Virtual Disk (loop2)".to_owned(),
                    size_bytes: 1024 * 512,
                    removable: false,
                },
                TargetDisk {
                    device: dev_dir.join("nvme1n1"),
                    model: "Disk (nvme1n1)".to_owned(),
                    size_bytes: 8192 * 512,
                    removable: false,
                },
            ]
        );
        assert_eq!(list_target_disks_from(&dir.path().join("missing-sys"), &dev_dir, |_| Ok(false)), Vec::new());
    }
}
