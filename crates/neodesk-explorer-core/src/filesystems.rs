// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a folder's filesystem allows: Windows' naming rules on Windows' own filesystems (FAT, exFAT, NTFS: OPS-12),
//! and FAT's largest file (OPS-14). Elsewhere a name may hold anything but `/` and NUL.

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

#[cfg(test)]
mod tests {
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
