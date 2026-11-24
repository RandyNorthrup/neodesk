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

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gio::prelude::*;
use neodesk_core::paths::{self, XdgDirs};

use crate::drive_letters::{Drive, DriveId, Letters, StateError};

const MOUNTINFO: &str = "/proc/self/mountinfo";
const BY_UUID: &str = "/dev/disk/by-uuid";
const MINOR_BITS: u64 = 8; // Linux dev_t: major in bits 8-19 (and above 32), minor in 0-7 (and 20-31)
const STATE: [&str; 3] = ["neodesk", "explorer", "drive-letters"];
/// Windows' name for a fixed disk without a label.
pub const LOCAL_DISK: &str = "Local Disk";
/// A drive more than this full is drawn red (HOME-03: "red above 90 %").
pub const NEARLY_FULL: f64 = 0.9;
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
    /// Where it is mounted (None for a volume not mounted yet: a click mounts it, DRV-02).
    pub root: Option<String>,
    /// Its local mount point.
    pub mount_point: Option<PathBuf>,
    /// What sort of drive.
    pub kind: DriveKind,
    /// Whether "Eject" applies.
    pub can_eject: bool,
    /// Icon names from GIO, best first.
    pub icon_names: Vec<String>,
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

/// How full the filesystem holding `root` is (None when it does not say).
#[must_use]
pub fn usage(root: &gio::File) -> Option<Usage> {
    let info = root.query_filesystem_info(FILESYSTEM_ATTRIBUTES, gio::Cancellable::NONE).ok()?;
    let total = info.attribute_uint64("filesystem::size");
    if total == 0 {
        return None;
    }
    let free = info.attribute_uint64("filesystem::free").min(total);
    #[allow(clippy::cast_precision_loss)] // a ratio
    let used = (total - free) as f64 / total as f64;
    Some(Usage { total, free, nearly_full: used > NEARLY_FULL })
}

/// One line of the mount table: device numbers and mount point.
struct Mounted {
    device: (u64, u64),
    point: PathBuf,
}

fn unescape(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn mount_table(text: &str) -> Vec<Mounted> {
    text.lines()
        .filter_map(|line| {
            let (before, _) = line.split_once(" - ")?;
            let fields: Vec<&str> = before.split(' ').collect();
            let (major, minor) = fields.get(2)?.split_once(':')?;
            Some(Mounted {
                device: (major.parse().ok()?, minor.parse().ok()?),
                point: PathBuf::from(unescape(fields.get(4)?)),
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
    let table = std::fs::read_to_string(MOUNTINFO).map(|t| mount_table(&t)).unwrap_or_default();
    table.into_iter().filter_map(|m| by_device.get(&m.device).map(|u| (m.point, u.clone()))).collect()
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

fn kind_of(drive: Option<&gio::Drive>, root: Option<&gio::File>) -> DriveKind {
    if let Some(root) = root {
        let scheme = root.uri_scheme().map(|s| s.to_string()).unwrap_or_default();
        match scheme.as_str() {
            "smb" | "sftp" | "ftp" | "ftps" | "dav" | "davs" | "afp" | "nfs" | "network" => return DriveKind::Network,
            "mtp" | "gphoto2" | "afc" => return DriveKind::Device,
            _ => {}
        }
    }
    if drive.is_some_and(|d| d.is_removable() || d.is_media_removable()) {
        DriveKind::Removable
    } else {
        DriveKind::Fixed
    }
}

/// Every drive present now, in Files' order (C: first, then by letter), each given its letter (the book is
/// updated; save it after).
#[must_use]
pub fn discover(monitor: &gio::VolumeMonitor, book: &mut LetterBook) -> Vec<DriveInfo> {
    let uuid_at = mount_uuids();
    let mut found: Vec<DriveInfo> = Vec::new();
    let root = gio::File::for_path("/");
    found.push(DriveInfo {
        id: uuid_at.get(Path::new("/")).and_then(|u| DriveId::filesystem(u)),
        letter: None,
        label: LOCAL_DISK.to_owned(),
        root: Some(root.uri().to_string()),
        mount_point: Some(PathBuf::from("/")),
        kind: DriveKind::Fixed,
        can_eject: false,
        icon_names: vec!["drive-harddisk".to_owned()],
    });
    let mut seen_roots: Vec<PathBuf> = vec![PathBuf::from("/")];
    for mount in monitor.mounts() {
        if mount.is_shadowed() {
            continue;
        }
        let root = mount.root();
        let path = root.path();
        if path.as_ref().is_some_and(|p| seen_roots.contains(p)) {
            continue;
        }
        let id = path
            .as_ref()
            .and_then(|p| uuid_at.get(p))
            .and_then(|u| DriveId::filesystem(u))
            .or_else(|| mount.volume().and_then(|v| v.identifier("uuid")).and_then(|u| DriveId::filesystem(&u)))
            .or_else(|| DriveId::location(&root.uri()));
        let drive = mount.drive();
        if let Some(p) = &path {
            seen_roots.push(p.clone());
        }
        found.push(DriveInfo {
            id,
            letter: None,
            label: mount.name().to_string(),
            kind: kind_of(drive.as_ref(), Some(&root)),
            root: Some(root.uri().to_string()),
            mount_point: path,
            can_eject: mount.can_eject() || mount.can_unmount(),
            icon_names: crate::item::icon_names(Some(&mount.icon())),
        });
    }
    for volume in monitor.volumes() {
        if volume.get_mount().is_some() {
            continue; // listed with its mount
        }
        let id = volume.identifier("uuid").and_then(|u| DriveId::filesystem(&u));
        found.push(DriveInfo {
            id,
            letter: None,
            label: volume.name().to_string(),
            kind: kind_of(volume.drive().as_ref(), None),
            root: None,
            mount_point: None,
            can_eject: volume.can_eject(),
            icon_names: crate::item::icon_names(Some(&volume.icon())),
        });
    }
    let present: Vec<Drive> =
        found.iter().enumerate().filter_map(|(i, d)| d.id.clone().map(|id| Drive { id, system: i == 0 })).collect();
    let letters = book.letters.assign(&present);
    let mut given = present.iter().zip(letters);
    for drive in &mut found {
        if drive.id.is_some() {
            drive.letter = given.next().and_then(|(_, letter)| letter);
        }
    }
    found[1..].sort_by_key(|d| (d.letter.is_none(), d.letter));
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
        if drives[0].id.is_some() {
            assert_eq!(drives[0].display_name(), "Local Disk (C:)");
        }
        book.save().unwrap();
        let again = LetterBook::at(dir.path().join("letters")).unwrap();
        assert_eq!(again.letters, book.letters, "letters survive the state file");
        assert!(usage(&gio::File::for_path("/")).is_some_and(|u| u.total > 0 && u.free <= u.total));
        assert_eq!(drive_of(&drives, Path::new("/etc/hosts")).map(|d| d.label.as_str()), Some("Local Disk"));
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
        };
        assert_eq!(drive.display_name(), "USB DISK (E:)");
        assert_eq!(DriveInfo { letter: None, ..drive }.display_name(), "USB DISK");
    }
}
