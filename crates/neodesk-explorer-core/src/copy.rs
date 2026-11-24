// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Copying one local file the way File Explorer does it (reports/files-spike-copy.md): in bounded
//! `copy_file_range` chunks (`std::io::copy` of a `Take<&File>`, so the kernel still copies and reflinks), into a
//! hidden temporary name in the destination folder, renamed into place once complete. A cancel takes effect within
//! one chunk, and the temporary file is removed on cancel or error, so no other program ever sees half a file and a
//! file being replaced survives until its replacement is complete. The permissions, times and user extended
//! attributes (tags) go with it.

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gio::prelude::*;

/// How much is copied between two looks at the cancel flag (8 MiB: a cancel lands in ~10 ms at disk speed).
pub const CHUNK_BYTES: u64 = 8 << 20;
/// The start of a temporary file's name: hidden, and recognisable as File Explorer's.
pub const TEMPORARY_PREFIX: &str = ".explorer-part-";
/// The extended-attribute namespace GIO gives user attributes (`user.x` on disk is `xattr::x`).
pub const XATTRS: &str = "xattr::*";
/// The attribute written to find out whether a filesystem keeps user extended attributes.
pub const PROBE_ATTRIBUTE: &str = "xattr::neodesk.probe";
const PROBE_VALUE: &str = "1";
/// Bits of a mode that are permissions (with set-uid, set-gid and sticky).
const PERMISSION_BITS: u32 = 0o7777;
/// Mode for the temporary file until it is complete (only the owner may read a half copy).
const TEMPORARY_MODE: u32 = 0o600;
/// How many names a temporary file tries before giving up (each one is taken only by another copy running).
const TEMPORARY_ATTEMPTS: u32 = 1000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Why a copy did not complete.
#[derive(Debug)]
pub enum CopyError {
    /// Cancel was asked for; nothing is left behind.
    Cancelled,
    /// The filesystem refused (the temporary file is gone).
    Io(io::Error),
}

impl From<io::Error> for CopyError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// A new, unused temporary path in `folder`, created empty (only the owner can open it), and its file.
///
/// # Errors
/// The folder cannot be written to.
pub fn temporary_in(folder: &Path) -> io::Result<(PathBuf, File)> {
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..TEMPORARY_ATTEMPTS {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!("{TEMPORARY_PREFIX}{}-{n}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).mode(TEMPORARY_MODE).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => last = err,
            Err(err) => return Err(err),
        }
    }
    Err(last)
}

/// Whether `name` is one of File Explorer's temporary files.
#[must_use]
pub fn is_temporary(name: &str) -> bool {
    name.starts_with(TEMPORARY_PREFIX)
}

/// Copy the local file `source` to `target`, chunk by chunk, calling `copied` with each chunk's size.
///
/// With `replace`, a file already at `target` is replaced (only once the copy is complete); without it, a file
/// there is an error (`AlreadyExists`) and nothing is changed. `cancelled` is asked before every chunk.
///
/// # Errors
/// [`CopyError::Cancelled`] when cancelled, otherwise the filesystem's error; either way the temporary file is
/// removed and `target` is as it was.
pub fn copy_file(
    source: &Path,
    target: &Path,
    replace: bool,
    cancelled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<(), CopyError> {
    let from = File::open(source)?;
    let metadata = from.metadata()?;
    let folder = target.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (temporary, mut to) = temporary_in(folder)?;
    let result = fill(&from, &mut to, cancelled, copied).and_then(|()| {
        finish(&to, &metadata)?;
        drop(to);
        copy_xattrs(source, &temporary)?;
        if !replace && fs::symlink_metadata(target).is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        fs::rename(&temporary, target)?;
        Ok(())
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary); // it is ours; it may already be gone with a pulled drive
    }
    result
}

fn fill(
    from: &File,
    to: &mut File,
    cancelled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<(), CopyError> {
    loop {
        if cancelled() {
            return Err(CopyError::Cancelled);
        }
        let n = io::copy(&mut from.take(CHUNK_BYTES), to)?;
        if n == 0 {
            return Ok(());
        }
        copied(n);
    }
}

/// The source's permissions and times on the copy.
fn finish(to: &File, metadata: &fs::Metadata) -> io::Result<()> {
    to.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & PERMISSION_BITS))?;
    to.set_times(FileTimes::new().set_modified(metadata.modified()?).set_accessed(metadata.accessed()?))
}

/// Give the folder `target` the times of `source` (after its contents are copied: adding them changed its time).
///
/// # Errors
/// The filesystem refused.
pub fn copy_folder_times(source: &Path, target: &Path) -> io::Result<()> {
    let metadata = fs::metadata(source)?;
    let folder = File::open(target)?;
    folder.set_times(FileTimes::new().set_modified(metadata.modified()?).set_accessed(metadata.accessed()?))
}

/// Make `target` a symbolic link with `source`'s target (links are copied as links, never followed).
///
/// # Errors
/// The link cannot be read or made.
pub fn copy_symlink(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    let points_to = fs::read_link(source)?;
    if replace && fs::symlink_metadata(target).is_ok_and(|m| !m.is_dir()) {
        fs::remove_file(target)?;
    }
    std::os::unix::fs::symlink(points_to, target)
}

/// Copy `source`'s user extended attributes to `target` (files and folders), as GIO's `xattr::` attributes.
///
/// A target filesystem without user attributes (FAT, exFAT) is not an error: the plan said they would be lost.
///
/// # Errors
/// The attributes could not be read, or the target refused them for another reason.
pub fn copy_xattrs(source: &Path, target: &Path) -> io::Result<()> {
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    let info = gio::File::for_path(source).query_info(XATTRS, flags, gio::Cancellable::NONE).map_err(|e| to_io(&e))?;
    if info.list_attributes(Some("xattr")).is_empty() {
        return Ok(());
    }
    match gio::File::for_path(target).set_attributes_from_info(&info, flags, gio::Cancellable::NONE) {
        Ok(()) => Ok(()),
        Err(err) if err.matches(gio::IOErrorEnum::NotSupported) => Ok(()),
        Err(err) => Err(to_io(&err)),
    }
}

/// Whether files in `folder` keep user extended attributes: one is written to a temporary file there, which is
/// then removed (exact for any filesystem, mount option or network share; a list of filesystem types is not).
#[must_use]
pub fn keeps_user_xattrs(folder: &Path) -> bool {
    let Ok((path, file)) = temporary_in(folder) else { return true }; // cannot tell: nothing to warn about
    drop(file);
    let kept = gio::File::for_path(&path)
        .set_attribute_string(
            PROBE_ATTRIBUTE,
            PROBE_VALUE,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            gio::Cancellable::NONE,
        )
        .is_ok();
    let _ = fs::remove_file(&path);
    kept
}

/// A GIO error as an I/O error of the same kind.
#[must_use]
pub fn to_io(err: &glib::Error) -> io::Error {
    let kind = match err.kind::<gio::IOErrorEnum>() {
        Some(gio::IOErrorEnum::NotFound) => io::ErrorKind::NotFound,
        Some(gio::IOErrorEnum::Exists) => io::ErrorKind::AlreadyExists,
        Some(gio::IOErrorEnum::PermissionDenied) => io::ErrorKind::PermissionDenied,
        Some(gio::IOErrorEnum::NoSpace) => io::ErrorKind::StorageFull,
        Some(gio::IOErrorEnum::NotSupported) => io::ErrorKind::Unsupported,
        Some(gio::IOErrorEnum::Cancelled) => io::ErrorKind::Interrupted,
        Some(gio::IOErrorEnum::IsDirectory) => io::ErrorKind::IsADirectory,
        Some(gio::IOErrorEnum::NotEmpty) => io::ErrorKind::DirectoryNotEmpty,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, err.message().to_owned())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn leftovers(folder: &Path) -> Vec<String> {
        fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| is_temporary(n))
            .collect()
    }

    #[test]
    fn a_copy_is_complete_and_keeps_mode_and_times() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a.bin"), dir.path().join("b.bin"));
        let data: Vec<u8> = (0..(3 * CHUNK_BYTES / 2)).map(|i| u8::try_from(i % 251).unwrap()).collect();
        fs::write(&src, &data).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        File::options().write(true).open(&src).unwrap().set_times(FileTimes::new().set_modified(old)).unwrap();
        let mut chunks = Vec::new();
        copy_file(&src, &dst, false, &|| false, &mut |n| chunks.push(n)).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), data);
        assert_eq!(chunks, vec![CHUNK_BYTES, CHUNK_BYTES / 2]);
        let meta = fs::metadata(&dst).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(meta.modified().unwrap(), old);
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_cancelled_copy_leaves_nothing_and_keeps_the_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a.bin"), dir.path().join("b.bin"));
        fs::write(&src, vec![7_u8; usize::try_from(3 * CHUNK_BYTES).unwrap()]).unwrap();
        fs::write(&dst, b"old").unwrap();
        let chunks = Cell::new(0);
        let result = copy_file(&src, &dst, true, &|| chunks.get() >= 1, &mut |_| chunks.set(chunks.get() + 1));
        assert!(matches!(result, Err(CopyError::Cancelled)));
        assert_eq!(chunks.get(), 1, "the cancel took effect after the chunk in progress");
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn without_replace_an_existing_target_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        let err = copy_file(&src, &dst, false, &|| false, &mut |_| {}).unwrap_err();
        assert!(matches!(err, CopyError::Io(e) if e.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert_eq!(leftovers(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn user_attributes_go_with_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        if !keeps_user_xattrs(dir.path()) {
            return; // the test folder's filesystem has none to keep (checked separately on one that has them)
        }
        let (src, dst) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&src, b"x").unwrap();
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        gio::File::for_path(&src)
            .set_attribute_string("xattr::neodesk.tags", "1,4", flags, gio::Cancellable::NONE)
            .unwrap();
        copy_file(&src, &dst, false, &|| false, &mut |_| {}).unwrap();
        let info = gio::File::for_path(&dst).query_info(XATTRS, flags, gio::Cancellable::NONE).unwrap();
        assert_eq!(info.attribute_string("xattr::neodesk.tags").as_deref(), Some("1,4"));
        assert_eq!(leftovers(dir.path()), Vec::<String>::new(), "the probe file is removed");
    }

    #[test]
    fn links_are_copied_as_links() {
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("elsewhere", dir.path().join("l")).unwrap();
        copy_symlink(&dir.path().join("l"), &dir.path().join("m"), false).unwrap();
        assert_eq!(fs::read_link(dir.path().join("m")).unwrap(), PathBuf::from("elsewhere"));
    }
}
