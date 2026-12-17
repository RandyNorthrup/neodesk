// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Copying one local file the way File Explorer does it (reports/files-spike-copy.md): in bounded
//! `copy_file_range` chunks (the kernel copies, and reflinks where it can; `read`/`write` where it cannot), into a
//! hidden temporary name in the destination folder, renamed into place once complete. A cancel takes effect within
//! one chunk, and the temporary file is removed on cancel or error, so no other program ever sees half a file and a
//! file being replaced survives until its replacement is complete. The permissions, times and user extended
//! attributes (tags) go with it.
//!
//! Each file costs the system calls it needs and no more (5 000 small files are 5 000 times whatever one costs): its
//! facts come from the open file, its attributes are asked of the open file and go through GIO only when it has some,
//! and one rename that replaces nothing (`RENAME_NOREPLACE`) both looks and moves.

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use gio::prelude::*;
use rustix::fs::{CWD, OFlags, RenameFlags, XattrFlags};
use rustix::io::Errno;

/// How much is copied between two looks at the cancel flag (8 MiB: a cancel lands in ~10 ms at disk speed).
pub const CHUNK_BYTES: u64 = 8 << 20;
/// The start of a temporary file's name: hidden, and recognisable as File Explorer's.
pub const TEMPORARY_PREFIX: &str = ".explorer-part-";
/// The extended-attribute namespace GIO gives user attributes (`user.x` on disk is `xattr::x`).
pub const XATTRS: &str = "xattr::*";
/// The attribute written to find out whether a filesystem keeps user extended attributes.
pub const PROBE_ATTRIBUTE: &str = "xattr::neodesk.probe";
/// The on-disk Linux xattr name corresponding to [`PROBE_ATTRIBUTE`].
const PROBE_USER_XATTR: &str = "user.neodesk.probe";
const PROBE_VALUE: &str = "1";
/// How a user extended attribute's name starts on disk.
const USER_ATTRIBUTE: &[u8] = b"user.";
/// Room for the names of a file's extended attributes (a security label and a few tags).
const ATTRIBUTE_NAMES: usize = 512;
/// Bits of a mode that are permissions (with set-uid, set-gid and sticky).
const PERMISSION_BITS: u32 = 0o7777;
/// Mode for the temporary file until it is complete (only the owner may read a half copy).
const TEMPORARY_MODE: u32 = 0o600;
/// Mode for a folder until its contents are copied.
const FOLDER_MODE: u32 = 0o700;
/// A source that became a link since it was listed is not followed.
const NOFOLLOW: i32 = OFlags::NOFOLLOW.bits().cast_signed();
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

/// `errno` for a file larger than the filesystem holds.
const EFBIG: i32 = 27;

/// Copy the local file `source` to `target`, chunk by chunk, calling `copied` with each chunk's size.
///
/// With `replace`, a file already at `target` is replaced (only once the copy is complete); without it, a file
/// there is an error (`AlreadyExists`) and nothing is changed. `cancelled` is asked before every chunk.
///
/// # Errors
/// [`CopyError::Cancelled`] when cancelled, `EFBIG` for a file its filesystem cannot hold, otherwise the filesystem's
/// error; either way the temporary file is
/// removed and `target` is as it was.
pub fn copy_file(
    source: &Path,
    target: &Path,
    replace: bool,
    cancelled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<(), CopyError> {
    let from = OpenOptions::new().read(true).custom_flags(NOFOLLOW).open(source)?;
    let metadata = from.metadata()?;
    let folder = target.parent().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    // as Windows' copy engine, refused before it starts: FAT holds no file of four gibibytes (OPS-14).
    // Fast-path files <= FAT_LARGEST so copying thousands of small files avoids redundant statfs() syscalls.
    if metadata.len() > crate::filesystems::FAT_LARGEST
        && crate::filesystems::largest_file(folder).is_some_and(|largest| metadata.len() > largest)
    {
        return Err(CopyError::Io(io::Error::from_raw_os_error(EFBIG)));
    }
    let (temporary, mut to) = temporary_in(folder)?;
    let result = fill(&from, &mut to, metadata.len(), cancelled, copied).and_then(|()| {
        let tagged = has_user_attributes(&from);
        finish(&to, &metadata)?;
        drop(to);
        if tagged {
            copy_xattrs(source, &temporary)?;
        }
        if replace {
            fs::rename(&temporary, target)?;
        } else {
            rename_new(&temporary, target)?;
        }
        Ok(())
    });
    if result.is_err() {
        let _ = fs::remove_file(&temporary); // it is ours; it may already be gone with a pulled drive
    }
    result
}

/// Fill `to` from `from` (`length` bytes when it was opened) in chunks.
fn fill(
    from: &File,
    to: &mut File,
    length: u64,
    cancelled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<(), CopyError> {
    let mut done = 0;
    let mut in_kernel = true;
    loop {
        if cancelled() {
            return Err(CopyError::Cancelled);
        }
        let n = match in_kernel.then(|| kernel_chunk(from, to)) {
            Some(Ok(n)) if n > 0 || done > 0 => n,
            // nothing at first: an empty file, or one the kernel reads as empty (/proc): reading it tells
            Some(Ok(_)) => {
                in_kernel = false;
                io::copy(&mut from.take(CHUNK_BYTES), to)?
            }
            Some(Err(Errno::XDEV | Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP | Errno::PERM | Errno::BADF)) => {
                in_kernel = false;
                continue; // not between these filesystems: read and write
            }
            Some(Err(Errno::INTR)) => continue,
            Some(Err(err)) => return Err(CopyError::Io(err.into())),
            None => io::copy(&mut from.take(CHUNK_BYTES), to)?,
        };
        if n == 0 {
            return Ok(());
        }
        done += n;
        copied(n);
        if in_kernel && done == length {
            return Ok(()); // all that was there when it was opened
        }
    }
}

/// One chunk copied in the kernel, from where the two files are (both are advanced); at most [`CHUNK_BYTES`].
fn kernel_chunk(from: &File, to: &File) -> Result<u64, Errno> {
    let most = usize::try_from(CHUNK_BYTES).unwrap_or(usize::MAX);
    rustix::fs::copy_file_range(from, None, to, None, most).map(|n| n as u64)
}

/// Whether `file` has user extended attributes (tags), asked of the open file; true when it cannot be told.
fn has_user_attributes(file: &File) -> bool {
    let mut names = [0_u8; ATTRIBUTE_NAMES];
    match rustix::fs::flistxattr(file, &mut names) {
        Ok(n) => names[..n].split(|b| *b == 0).any(|name| name.starts_with(USER_ATTRIBUTE)),
        Err(Errno::OPNOTSUPP) => false,
        Err(_) => true, // more names than fit, or it cannot be told: GIO finds out
    }
}

/// Rename `from` to `to`, which must not be there.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        // a filesystem (or kernel) without such a rename: look, then move
        Err(Errno::INVAL | Errno::NOSYS) => {
            if fs::symlink_metadata(to).is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            fs::rename(from, to)
        }
        Err(err) => Err(err.into()),
    }
}

/// The source's permissions and times on the copy.
fn finish(to: &File, metadata: &fs::Metadata) -> io::Result<()> {
    to.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & PERMISSION_BITS))?;
    to.set_times(FileTimes::new().set_modified(metadata.modified()?).set_accessed(metadata.accessed()?))
}

/// Make the folder `target` for a copy: only the owner can look in until [`finish_folder`] gives it its mode.
///
/// # Errors
/// The filesystem refused.
pub fn make_folder(target: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(FOLDER_MODE).create(target)
}

/// Give the folder `target` the times of `source` (after its contents are copied: adding them changed its time),
/// and its permissions when it was `made` for the copy.
///
/// # Errors
/// The filesystem refused.
pub fn finish_folder(source: &Path, target: &Path, made: bool) -> io::Result<()> {
    let metadata = fs::metadata(source)?;
    let folder = File::open(target)?;
    if made {
        folder.set_permissions(fs::Permissions::from_mode(metadata.permissions().mode() & PERMISSION_BITS))?;
    }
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
    let kept = rustix::fs::fsetxattr(&file, PROBE_USER_XATTR, PROBE_VALUE.as_bytes(), XattrFlags::empty()).is_ok();
    drop(file);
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
