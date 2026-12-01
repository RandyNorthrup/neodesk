// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a folder's filesystem allows: Windows' naming rules on Windows' own filesystems (FAT, exFAT, NTFS: OPS-12),
//! and FAT's largest file (OPS-14). Elsewhere a name may hold anything but `/` and NUL. Also a drive's filesystem as
//! Windows names it (PROP-04's "File system").

use std::path::Path;

/// `statfs`' type numbers (linux/magic.h, fs/ntfs3).
const MSDOS: u64 = 0x4d44;
const EXFAT: u64 = 0x2011_bab0;
const NTFS3: u64 = 0x7366_746e;
const NTFS: u64 = 0x5346_544e;
const FUSE: u64 = 0x6573_5546;
/// FAT's largest file: four gibibytes less a byte.
pub const FAT_LARGEST: u64 = u32::MAX as u64;
/// The mount table's names of Windows' filesystems, also as a FUSE subtype (`fuse.exfat`). `fuseblk` is a FUSE
/// filesystem on a block device: on Linux that is ntfs-3g or exfat-fuse.
const WINDOWS_TYPES: [&str; 6] = ["vfat", "msdos", "exfat", "ntfs", "ntfs3", "fuseblk"];
const FAT_TYPES: [&str; 2] = ["vfat", "msdos"];
/// The mount table's names of NTFS drivers: the kernel's (`ntfs3`, `ntfs`) and ntfs-3g's (`fuseblk`, `fuse.ntfs`).
const NTFS_TYPES: [&str; 3] = ["ntfs", "ntfs3", "fuseblk"];

/// Where a Windows filesystem keeps an item's attributes (Hidden: decision Q12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttributeStore {
    /// In FAT's and exFAT's directory entry, through the kernel's `FAT_IOCTL_GET_ATTRIBUTES`.
    Fat,
    /// In NTFS's `$STANDARD_INFORMATION`, through the `system.ntfs_attrib` extended attribute (ntfs3, ntfs-3g).
    Ntfs,
}

/// The filesystem of the folder at `path`: (statfs' type, the mount table's name when it is a FUSE one).
fn kind_of(path: &Path) -> Option<(u64, Option<String>)> {
    let found = rustix::fs::statfs(path).ok()?;
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)] // a 32-bit number, signed on some targets
    let magic = u64::from(found.f_type as u32);
    let name = (magic == FUSE).then(|| fuse_name(path)).flatten();
    Some((magic, name))
}

/// The mount table's type of the mount holding `path` ("fuse.vfat", "fuseblk"): the deepest mount point it is in.
fn fuse_name(path: &Path) -> Option<String> {
    let table = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let path = path.canonicalize().ok()?;
    table
        .lines()
        .filter_map(|line| {
            // "id parent major:minor root point options [optional fields] - type source super-options"
            let (before, after) = line.split_once(" - ")?;
            let point = before.split(' ').nth(4)?.replace("\\040", " ");
            let kind = after.split(' ').next()?;
            path.starts_with(&point).then(|| (point.len(), kind.to_owned()))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, kind)| kind)
}

fn named(name: &str, types: &[&str]) -> bool {
    let plain = name.strip_prefix("fuse.").unwrap_or(name);
    types.contains(&plain) || types.contains(&name)
}

/// Whether names in the folder at `path` follow Windows' rules (its reserved characters and device names).
#[must_use]
pub fn windows_names(path: &Path) -> bool {
    match kind_of(path) {
        Some((MSDOS | EXFAT | NTFS3 | NTFS, _)) => true,
        Some((_, Some(name))) => named(&name, &WINDOWS_TYPES),
        _ => false,
    }
}

/// Whether the execute bit of a file in the folder at `path` was set by someone: false on Windows' filesystems,
/// where the mount's `fmask` gives every file the same bits (usually all executable).
#[must_use]
pub fn keeps_execute_bits(path: &Path) -> bool {
    !windows_names(path)
}

/// Where the filesystem holding `path` keeps Windows' attributes, when it is one of Windows' filesystems.
#[must_use]
pub fn attribute_store(path: &Path) -> Option<AttributeStore> {
    match kind_of(path)? {
        (MSDOS | EXFAT, _) => Some(AttributeStore::Fat),
        (NTFS3 | NTFS, _) => Some(AttributeStore::Ntfs),
        (_, Some(name)) if named(&name, &NTFS_TYPES) => Some(AttributeStore::Ntfs),
        _ => None,
    }
}

/// The largest file the folder at `path` holds, when its filesystem has a limit a file may reach (FAT's).
#[must_use]
pub fn largest_file(path: &Path) -> Option<u64> {
    match kind_of(path)? {
        (MSDOS, _) => Some(FAT_LARGEST),
        (_, Some(name)) if named(&name, &FAT_TYPES) => Some(FAT_LARGEST),
        _ => None,
    }
}

/// The mount holding `path` in a `/proc/self/mountinfo` table: its device (`major:minor`) and its type, the deepest
/// mount point the path is in.
fn mount_of(table: &str, path: &Path) -> Option<(String, String)> {
    table
        .lines()
        .filter_map(|line| {
            // "id parent major:minor root point options [optional fields] - type source super-options"
            let (before, after) = line.split_once(" - ")?;
            let mut fields = before.split(' ');
            let device = fields.nth(2)?.to_owned();
            let point = fields.nth(1)?.replace("\\040", " ");
            let kind = after.split(' ').next()?.to_owned();
            path.starts_with(&point).then_some((point.len(), device, kind))
        })
        .max_by_key(|(depth, ..)| *depth)
        .map(|(_, device, kind)| (device, kind))
}

/// A value of udev's record of a block device (`/run/udev/data/b<major>:<minor>`: lines `E:KEY=value`).
fn udev_value<'a>(record: &'a str, key: &str) -> Option<&'a str> {
    record.lines().find_map(|line| line.strip_prefix("E:")?.strip_prefix(key)?.strip_prefix('='))
}

/// Windows' name of a filesystem (what `GetVolumeInformation` gives Files' `System.Volume.FileSystem`: "FAT", "FAT32",
/// "exFAT", "NTFS", "UDF", "CDFS"), from blkid's type and version (udev's `ID_FS_TYPE`, `ID_FS_VERSION`) or the mount
/// table's type; a filesystem Windows has no name for keeps the kernel's ("ext4", "btrfs").
fn windows_format_name(kind: &str, version: Option<&str>) -> String {
    match kind {
        "vfat" | "msdos" if version == Some("FAT32") => "FAT32".to_owned(),
        "vfat" | "msdos" => "FAT".to_owned(), // FAT12 and FAT16: Windows says "FAT"
        "exfat" => "exFAT".to_owned(),
        "ntfs" | "ntfs3" | "ntfs-3g" => "NTFS".to_owned(),
        "udf" => "UDF".to_owned(),
        "iso9660" => "CDFS".to_owned(),
        other => other.strip_prefix("fuse.").unwrap_or(other).to_owned(),
    }
}

/// The file system of the drive holding `path` as Windows names it (Properties' "File system"): GIO's
/// `filesystem::type` comes from statfs' number, which cannot tell ext2, ext3 and ext4 apart ("ext3/ext4") nor FAT16
/// from FAT32 ("msdos"); the mount table and udev's blkid record can.
#[must_use]
pub fn format_name(path: &Path) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let (device, mount_kind) = mount_of(&std::fs::read_to_string("/proc/self/mountinfo").ok()?, &path)?;
    let record = std::fs::read_to_string(format!("/run/udev/data/b{device}")).unwrap_or_default();
    let kind = udev_value(&record, "ID_FS_TYPE").unwrap_or(&mount_kind);
    Some(windows_format_name(kind, udev_value(&record, "ID_FS_VERSION")))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn the_mount_holding_a_path_is_the_deepest_one() {
        let table = "22 1 259:5 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p5 rw\n\
                     40 22 8:17 / /run/media/u/My\\040Stick rw,nosuid shared:9 - vfat /dev/sdb1 rw,fmask=0022\n\
                     41 22 0:52 / /run/media/u/Disk rw shared:10 - fuseblk /dev/sdc1 rw,user_id=0";
        let at = |p: &str| super::mount_of(table, Path::new(p));
        assert_eq!(at("/home/u"), Some(("259:5".to_owned(), "ext4".to_owned())));
        assert_eq!(at("/run/media/u/My Stick/a"), Some(("8:17".to_owned(), "vfat".to_owned())));
        assert_eq!(at("/run/media/u/Disk"), Some(("0:52".to_owned(), "fuseblk".to_owned())));
    }

    #[test]
    fn udev_records_give_blkid_type_and_version() {
        let record = "S:disk/by-uuid/1234-ABCD\nE:ID_FS_TYPE=vfat\nE:ID_FS_VERSION=FAT32\nE:ID_FS_TYPE_EXTRA=x\n";
        assert_eq!(super::udev_value(record, "ID_FS_TYPE"), Some("vfat"));
        assert_eq!(super::udev_value(record, "ID_FS_VERSION"), Some("FAT32"));
        assert_eq!(super::udev_value(record, "ID_FS_LABEL"), None);
    }

    #[test]
    fn filesystems_have_windows_names_and_others_keep_the_kernels() {
        let name = |kind, version| super::windows_format_name(kind, version);
        assert_eq!(name("vfat", Some("FAT32")), "FAT32");
        assert_eq!(name("vfat", Some("FAT16")), "FAT");
        assert_eq!(name("exfat", Some("1.0")), "exFAT");
        assert_eq!(name("ntfs", None), "NTFS");
        assert_eq!(name("ntfs3", None), "NTFS");
        assert_eq!(name("iso9660", Some("Joliet Extension")), "CDFS");
        assert_eq!(name("udf", Some("2.01")), "UDF");
        assert_eq!(name("ext4", Some("1.0")), "ext4", "not GIO's \"ext3/ext4\"");
        assert_eq!(name("btrfs", None), "btrfs");
        assert_eq!(name("fuse.sshfs", None), "sshfs");
    }

    #[test]
    fn windows_filesystems_are_known_by_name_also_through_fuse() {
        let windows = |name| super::named(name, &super::WINDOWS_TYPES);
        assert!(windows("fuseblk") && windows("fuse.exfat") && windows("ntfs3") && windows("vfat"));
        assert!(!windows("ext4") && !windows("fuse.sshfs") && !windows("btrfs"));
        assert!(super::named("fuse.vfat", &super::FAT_TYPES) && !super::named("exfat", &super::FAT_TYPES));
    }

    #[test]
    fn a_linux_folder_takes_any_name_and_any_size() {
        let here = std::env::temp_dir();
        assert!(!super::windows_names(&here));
        assert_eq!(super::largest_file(&here), None);
        assert_eq!(super::attribute_store(&here), None, "a Linux folder keeps no Windows attributes");
    }

    #[test]
    fn ntfs_drivers_are_known_by_name_also_through_fuse() {
        let ntfs = |name| super::named(name, &super::NTFS_TYPES);
        assert!(ntfs("ntfs3") && ntfs("fuseblk") && ntfs("fuse.ntfs") && ntfs("ntfs"));
        assert!(!ntfs("vfat") && !ntfs("fuse.exfat") && !ntfs("ext4"));
    }
}
