// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows' Hidden attribute where a Windows filesystem keeps it (PROP-03, decision Q12): FAT's and exFAT's
//! directory entry, read and written through the kernel's `FAT_IOCTL_GET_ATTRIBUTES` and `FAT_IOCTL_SET_ATTRIBUTES`
//! (`linux/msdos_fs.h`), and NTFS's attributes, through the `system.ntfs_attrib` extended attribute both ntfs3 and
//! ntfs-3g give (a little-endian 32-bit number of Windows' `FILE_ATTRIBUTE_*` bits).
//!
//! A driver that keeps no attributes (exfat-fuse, a FAT driver without the ioctls) answers "not supported": that is
//! [`None`] here, and the caller keeps the emulated attribute (the folder's `.hidden`) instead.

#![allow(unsafe_code)] // the two FAT attribute ioctls; see the comment at each

use std::io;
use std::path::Path;

use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{self, Getter, Opcode, Setter, opcode};

use crate::filesystems::AttributeStore;

/// `ATTR_HIDDEN` (FAT) and `FILE_ATTRIBUTE_HIDDEN` (NTFS): the same bit.
const HIDDEN: u32 = 0x2;
/// `FAT_IOCTL_GET_ATTRIBUTES`: `_IOR('r', 0x10, __u32)`.
const FAT_GET: Opcode = opcode::read::<u32>(b'r', 0x10);
/// `FAT_IOCTL_SET_ATTRIBUTES`: `_IOW('r', 0x11, __u32)`.
const FAT_SET: Opcode = opcode::write::<u32>(b'r', 0x11);
/// ntfs3's and ntfs-3g's attributes.
const NTFS_ATTRIB: &str = "system.ntfs_attrib";
const NTFS_ATTRIB_BYTES: usize = 4;
/// What a driver answers when it keeps no attributes: no such ioctl, no such extended attribute.
const NOT_KEPT: [Errno; 3] = [Errno::NOTTY, Errno::OPNOTSUPP, Errno::NODATA];

/// Whether `error` says the driver keeps no attributes.
fn not_kept(error: Errno) -> bool {
    NOT_KEPT.contains(&error)
}

fn open(path: &Path) -> io::Result<rustix::fd::OwnedFd> {
    // a FIFO on the drive must not block the open; a symbolic link is not followed to another drive
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    Ok(rustix::fs::open(path, flags, Mode::empty())?)
}

fn fat_attributes(path: &Path) -> io::Result<Option<u32>> {
    let file = open(path)?;
    // SAFETY: FAT_IOCTL_GET_ATTRIBUTES writes one `__u32` to its argument, which is the Getter's output type.
    match unsafe { ioctl::ioctl(&file, Getter::<FAT_GET, u32>::new()) } {
        Ok(attributes) => Ok(Some(attributes)),
        Err(error) if not_kept(error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn set_fat_attributes(path: &Path, attributes: u32) -> io::Result<()> {
    let file = open(path)?;
    // SAFETY: FAT_IOCTL_SET_ATTRIBUTES reads one `__u32` from its argument, which is the Setter's input type.
    unsafe { ioctl::ioctl(&file, Setter::<FAT_SET, u32>::new(attributes)) }?;
    Ok(())
}

fn ntfs_attributes(path: &Path) -> io::Result<Option<u32>> {
    let mut value = [0u8; NTFS_ATTRIB_BYTES];
    match rustix::fs::lgetxattr(path, NTFS_ATTRIB, &mut value) {
        Ok(NTFS_ATTRIB_BYTES) => Ok(Some(u32::from_le_bytes(value))),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "system.ntfs_attrib is not 32 bits")),
        Err(error) if not_kept(error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn set_ntfs_attributes(path: &Path, attributes: u32) -> io::Result<()> {
    rustix::fs::lsetxattr(path, NTFS_ATTRIB, &attributes.to_le_bytes(), rustix::fs::XattrFlags::REPLACE)?;
    Ok(())
}

fn attributes(path: &Path, store: AttributeStore) -> io::Result<Option<u32>> {
    match store {
        AttributeStore::Fat => fat_attributes(path),
        AttributeStore::Ntfs => ntfs_attributes(path),
    }
}

/// `attributes` with Hidden set or cleared.
#[must_use]
pub const fn with_hidden(attributes: u32, hidden: bool) -> u32 {
    if hidden { attributes | HIDDEN } else { attributes & !HIDDEN }
}

/// Whether `attributes` say Hidden.
#[must_use]
pub const fn says_hidden(attributes: u32) -> bool {
    attributes & HIDDEN != 0
}

/// Whether `path` has the real Hidden attribute ([`None`]: its drive's driver keeps no attributes).
///
/// # Errors
/// The item cannot be opened or asked.
pub fn is_hidden(path: &Path, store: AttributeStore) -> io::Result<Option<bool>> {
    Ok(attributes(path, store)?.map(says_hidden))
}

/// Set or clear the real Hidden attribute of `path`, leaving its other attributes as they are; false when its
/// drive's driver keeps no attributes (nothing was changed).
///
/// # Errors
/// The item cannot be opened, or the driver refused the change.
pub fn set_hidden(path: &Path, store: AttributeStore, hidden: bool) -> io::Result<bool> {
    let Some(old) = attributes(path, store)? else { return Ok(false) };
    let new = with_hidden(old, hidden);
    if new != old {
        match store {
            AttributeStore::Fat => set_fat_attributes(path, new)?,
            AttributeStore::Ntfs => set_ntfs_attributes(path, new)?,
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_is_one_bit_and_the_others_stay() {
        const READ_ONLY_ARCHIVE: u32 = 0x21;
        assert!(!says_hidden(READ_ONLY_ARCHIVE));
        assert_eq!(with_hidden(READ_ONLY_ARCHIVE, true), 0x23);
        assert!(says_hidden(with_hidden(READ_ONLY_ARCHIVE, true)));
        assert_eq!(with_hidden(0x23, false), READ_ONLY_ARCHIVE);
        assert_eq!(with_hidden(READ_ONLY_ARCHIVE, false), READ_ONLY_ARCHIVE, "clearing what is clear changes nothing");
    }

    #[test]
    fn the_ioctls_are_the_kernels_numbers() {
        // linux/msdos_fs.h on x86-64: _IOR('r', 0x10, __u32) and _IOW('r', 0x11, __u32)
        assert_eq!(u64::from(FAT_GET), 0x8004_7210);
        assert_eq!(u64::from(FAT_SET), 0x4004_7211);
    }

    #[test]
    fn a_drive_without_attributes_is_told_apart_from_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x");
        std::fs::write(&file, b"").unwrap();
        // a Linux filesystem has no FAT ioctl and no NTFS attribute: "kept nowhere", not an error
        assert_eq!(is_hidden(&file, AttributeStore::Fat).unwrap(), None);
        assert_eq!(is_hidden(&file, AttributeStore::Ntfs).unwrap(), None);
        assert!(!set_hidden(&file, AttributeStore::Fat, true).unwrap());
        assert!(is_hidden(&dir.path().join("gone"), AttributeStore::Fat).is_err(), "a missing item is a failure");
    }
}
