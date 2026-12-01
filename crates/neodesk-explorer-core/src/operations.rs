// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Operations/FilesystemHelpers.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/Operations/FilesystemOperations.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/UI/UIFilesystemHelpers.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Strings/en-US/Resources.resw (MIT)

//! File Explorer's file operations: copy, move, Recycle Bin, permanent delete, restore, rename and new items.
//!
//! An operation runs in two steps, as Files runs it. [`plan`] is the "Calculating…" pass: it walks every source,
//! adds up the bytes and items for the progress, and finds the name clashes at the destination up front
//! (`FilesystemHelpers.GetCollisions`: only the items being pasted are compared, a folder pasted into the folder it
//! is in takes a new name by itself). The window asks about the clashes (Replace, Skip, Keep both), then [`execute`]
//! does the work on a worker thread with progress and a cancel.
//!
//! The Linux back end is File Explorer's own (docs/native/files-port.md, OPS-02, and reports/files-spike-copy.md):
//! local files are copied by [`crate::copy`] in chunks to a temporary name and renamed into place, so a cancel lands
//! within a chunk and never leaves half a file; moves on one filesystem are renames; everything that is not a local
//! file (`GVfs`: SFTP, SMB, MTP, `admin://`, the trash) goes through GIO. A full disk, a read-only or vanished
//! destination stop the job with a message; any other failure is recorded against its item and the job goes on.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gio::prelude::*;
use rustix::io::Errno;

use crate::copy::{self, CopyError};
use crate::history::Record;
use crate::location::Location;
use crate::names;
use crate::trash;
use crate::workers::{Copied, Pool, Report, Work};

/// Progress is reported at most this often (and once more at the end).
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
/// From this many items on, a copy has its files copied by several threads ([`crate::workers`]).
const MANY_ITEMS: u64 = 64;
/// The name of a new folder (Files' `NewFolder` string).
pub const NEW_FOLDER: &str = "New folder";
/// How many names a new item tries ("New folder", "New folder (2)" … "New folder (1024)").
const UNIQUE_ATTEMPTS: u32 = 1024;
/// Windows' unique names start counting at 2 (`CreationCollisionOption.GenerateUniqueName`).
const FIRST_UNIQUE: u32 = 2;
/// `errno` values that mean the device itself has gone or failed: a stick pulled out or a disk error (`EIO`, `ENXIO`,
/// `ENODEV`), a FUSE filesystem whose program ended (`ENOTCONN`, `ECONNABORTED`), a lost server (`ESTALE`, `ETIMEDOUT`,
/// `EHOSTDOWN`, `EHOSTUNREACH`).
const GONE_DEVICE: [Errno; 9] = [
    Errno::IO,
    Errno::NXIO,
    Errno::NODEV,
    Errno::NOTCONN,
    Errno::CONNABORTED,
    Errno::STALE,
    Errno::TIMEDOUT,
    Errno::HOSTDOWN,
    Errno::HOSTUNREACH,
];
const ATTRIBUTES: &str = "standard::type,standard::size,standard::display-name,standard::name,time::modified";
const MODIFIED: &str = "time::modified";
const NOFOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;

// Files' messages (Resources.resw), and Windows' where Files has none.
const MSG_SUBFOLDER: &str = "The destination folder is a subfolder of the source folder";
const MSG_EXISTS: &str = "An item with this name already exists in this directory.";
const MSG_NOT_FOUND: &str = "The file you are attempting to access may have been moved or deleted.";
const MSG_RENAME_GONE: &str = "The item you're attempting to rename no longer exists. Please verify the correct location \
                               of the item you need to rename.";
const MSG_RESTRICTED_CHARACTERS: &str = "The name must not contain the following characters: \\ / : * ? \" < > |";
const MSG_RESTRICTED_NAME: &str = "Using this name is not allowed!";
/// The rule of a folder that is not on one of Windows' filesystems: Linux forbids only these.
const MSG_RESTRICTED_LINUX: &str = "The name must not contain the following character: /";
/// Windows' copy engine (`COPYENGINE_E_FILE_TOO_LARGE`), for the status center; the dialog lists them (OPS-14).
const MSG_TOO_LARGE: &str = "The file is too large for the destination file system.";
/// `errno` for a file larger than the filesystem holds.
const EFBIG: i32 = 27;
const MSG_ACCESS_DENIED: &str = "You don't have permission to access this folder.";
const MSG_CREATE_DENIED: &str = "We weren't able to create this item";
const MSG_DELETE_DENIED: &str = "We weren't able to delete this item";
const MSG_PARTLY_MOVED: &str = "some of its items could not be copied, so it was copied and left where it was";
const MSG_CANCELLED: &str = "The operation was cancelled";

/// What kind of failure an [`OpError`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// An item is not there (any more).
    NotFound,
    /// The name is taken.
    Exists,
    /// The destination is full.
    NoSpace,
    /// Not allowed.
    PermissionDenied,
    /// A folder copied or moved into itself.
    IntoItself,
    /// The name is not allowed.
    InvalidName,
    /// The location cannot do this (the Recycle Bin on a system mount).
    NotSupported,
    /// The device has gone, failed, or is read-only.
    Unavailable,
    /// The file is larger than the destination's filesystem holds (FAT's four gibibytes).
    TooLarge,
    /// Stopped by the user.
    Cancelled,
    /// The request itself is not one File Explorer makes (a copy without a destination).
    InvalidRequest,
    /// Anything else (the message says what).
    Other,
}

/// A failure, with the message the window shows and the error it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    /// What kind of failure.
    pub kind: ErrorKind,
    /// The message for the user.
    pub message: String,
    /// The I/O error behind it, if it came from one.
    pub io: Option<io::ErrorKind>,
    /// The GIO error behind it, if it came from one.
    pub gio: Option<gio::IOErrorEnum>,
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OpError {}

impl OpError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), io: None, gio: None }
    }

    fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, MSG_CANCELLED)
    }

    /// An I/O error on `what` (an item's name), in Files' and Windows' words.
    #[must_use]
    pub fn from_io(err: &io::Error, what: &str, drive: &str) -> Self {
        let (kind, message) = match err.kind() {
            io::ErrorKind::NotFound => (ErrorKind::NotFound, format!("{what}: {MSG_NOT_FOUND}")),
            io::ErrorKind::AlreadyExists => (ErrorKind::Exists, MSG_EXISTS.to_owned()),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                (ErrorKind::NoSpace, format!("There is not enough space on {drive}."))
            }
            io::ErrorKind::PermissionDenied => (ErrorKind::PermissionDenied, format!("{what}: {MSG_ACCESS_DENIED}")),
            io::ErrorKind::ReadOnlyFilesystem => {
                (ErrorKind::Unavailable, format!("{drive} is read-only, so {what} can't be written there."))
            }
            io::ErrorKind::Unsupported => (ErrorKind::NotSupported, format!("{what}: {err}")),
            io::ErrorKind::Interrupted => (ErrorKind::Cancelled, MSG_CANCELLED.to_owned()),
            _ if err.raw_os_error() == Some(EFBIG) => (ErrorKind::TooLarge, format!("{what}: {MSG_TOO_LARGE}")),
            _ if Errno::from_io_error(err).is_some_and(|code| GONE_DEVICE.contains(&code)) => {
                (ErrorKind::Unavailable, format!("{drive} is no longer available ({err})."))
            }
            _ => (ErrorKind::Other, format!("{what}: {err}")),
        };
        Self { kind, message, io: Some(err.kind()), gio: None }
    }

    /// A GIO error on `what`, in Files' and Windows' words.
    #[must_use]
    pub fn from_gio(err: &glib::Error, what: &str, drive: &str) -> Self {
        let code = err.kind::<gio::IOErrorEnum>();
        let mut found = match code {
            Some(gio::IOErrorEnum::NotFound) => Self::new(ErrorKind::NotFound, format!("{what}: {MSG_NOT_FOUND}")),
            Some(gio::IOErrorEnum::Exists) => Self::new(ErrorKind::Exists, MSG_EXISTS),
            Some(gio::IOErrorEnum::NoSpace) => {
                Self::new(ErrorKind::NoSpace, format!("There is not enough space on {drive}."))
            }
            Some(gio::IOErrorEnum::PermissionDenied) => {
                Self::new(ErrorKind::PermissionDenied, format!("{what}: {MSG_ACCESS_DENIED}"))
            }
            Some(gio::IOErrorEnum::ReadOnly) => {
                Self::new(ErrorKind::Unavailable, format!("{drive} is read-only, so {what} can't be written there."))
            }
            Some(gio::IOErrorEnum::NotSupported) => Self::new(ErrorKind::NotSupported, format!("{what}: {err}")),
            Some(gio::IOErrorEnum::Cancelled) => Self::cancelled(),
            Some(
                gio::IOErrorEnum::NotMounted
                | gio::IOErrorEnum::HostNotFound
                | gio::IOErrorEnum::HostUnreachable
                | gio::IOErrorEnum::NetworkUnreachable
                | gio::IOErrorEnum::ConnectionRefused
                | gio::IOErrorEnum::BrokenPipe
                | gio::IOErrorEnum::TimedOut
                | gio::IOErrorEnum::NotConnected
                | gio::IOErrorEnum::DbusError,
            ) => Self::new(ErrorKind::Unavailable, format!("{drive} is no longer available ({err}).")),
            _ if err.kind::<gio::DBusError>().is_some() => {
                Self::new(ErrorKind::Unavailable, format!("{drive} is no longer available ({err})."))
            }
            _ => Self::new(ErrorKind::Other, format!("{what}: {err}")),
        };
        found.gio = code;
        found
    }

    /// Whether the whole job stops on it (a full, vanished, failed or read-only destination; a cancel).
    #[must_use]
    pub fn is_fatal(&self) -> bool {
        matches!(self.kind, ErrorKind::NoSpace | ErrorKind::Unavailable | ErrorKind::Cancelled)
    }
}

/// A cancel for a running plan or job: cheap to clone, asked between chunks and items, and passed to GIO.
#[derive(Debug, Clone, Default)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
    cancellable: gio::Cancellable,
}

impl Cancel {
    /// A fresh cancel, not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stop the job (from any thread).
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.cancellable.cancel();
    }

    /// Whether the job was asked to stop.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// The GIO cancellable that goes with it.
    #[must_use]
    pub fn cancellable(&self) -> &gio::Cancellable {
        &self.cancellable
    }
}

/// What to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation {
    /// Copy the sources into the destination folder.
    Copy,
    /// Move the sources into the destination folder.
    Move,
    /// Move the sources to the Recycle Bin.
    Trash,
    /// Delete the sources for good.
    DeletePermanently,
    /// Put Recycle Bin items (`trash:///…`) back where they came from.
    Restore,
}

/// One operation on some items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// What to do.
    pub operation: Operation,
    /// The items.
    pub sources: Vec<Location>,
    /// The folder they go into (copy and move).
    pub destination: Option<Location>,
    /// Exactly where each source goes, in the same order (undo and redo put items back at their paths; a restore to
    /// somewhere else); empty: into `destination`, or for a restore to each item's original place.
    pub targets: Vec<Location>,
}

impl Request {
    /// `operation` on `sources`, into `destination` for a copy or move.
    #[must_use]
    pub fn new(operation: Operation, sources: Vec<Location>, destination: Option<Location>) -> Self {
        Self { operation, sources, destination, targets: Vec::new() }
    }

    /// `operation` taking each source to its own target.
    #[must_use]
    pub fn to_targets(operation: Operation, pairs: Vec<(Location, Location)>) -> Self {
        let (sources, targets) = pairs.into_iter().unzip();
        Self { operation, sources, destination: None, targets }
    }
}

/// What the clash dialog shows about one side of a clash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemInfo {
    /// Its name.
    pub name: String,
    /// Its size in bytes (a folder's own entry, not its contents).
    pub size: u64,
    /// When it was last changed (Unix seconds), if known.
    pub modified: Option<i64>,
    /// Whether it is a folder.
    pub is_dir: bool,
}

/// An item whose name is taken where it is going.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The item being pasted or restored.
    pub source: Location,
    /// The item already there.
    pub target: Location,
    /// About the source.
    pub source_info: ItemInfo,
    /// About the item already there.
    pub target_info: ItemInfo,
}

/// The answer to a clash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resolution {
    /// Replace the item there (folders are merged, their files replaced).
    Replace,
    /// Leave this item out.
    Skip,
    /// Keep both: the item takes a free name ("a (1).txt").
    KeepBoth,
}

/// What a source is, for how it is copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    /// A local regular file.
    File,
    /// A link, a device, or a file somewhere else.
    Other,
}

/// One source, planned.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Planned {
    source: Location,
    target: Option<Location>,
    kind: Kind,
    bytes: u64,
    items: u64,
    conflict: Option<usize>,
    /// Pasted where it already is: it takes a new name without asking (Files' "same source and destination").
    same_place: bool,
    /// A move on one filesystem: a rename.
    rename: bool,
}

/// An operation once its sources have been walked: totals, clashes, and what will be lost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// What was asked.
    pub request: Request,
    /// Bytes to copy (0 for renames, trashing and deleting).
    pub total_bytes: u64,
    /// Items (files, folders, links) to handle.
    pub total_items: u64,
    /// Names already taken where the items go, in source order: [`execute`] takes one answer per clash.
    pub conflicts: Vec<Conflict>,
    /// The destination keeps no user extended attributes (FAT, exFAT) and some source has them: tags will be lost
    /// (FIRST-04's warning).
    pub loses_attributes: bool,
    entries: Vec<Planned>,
}

/// How far a job has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Bytes copied so far.
    pub done_bytes: u64,
    /// Bytes to copy in all.
    pub total_bytes: u64,
    /// Items done so far.
    pub done_items: u64,
    /// Items in all.
    pub total_items: u64,
    /// The name of the item being worked on.
    pub current: Option<String>,
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Everything was attempted (see the failures).
    Finished,
    /// Stopped by the user.
    Cancelled,
    /// Stopped by a failure that ends the job.
    Failed(OpError),
}

impl Status {
    /// How a job ended that `err` stopped.
    fn stopped_by(err: OpError) -> Self {
        if err.kind == ErrorKind::Cancelled { Self::Cancelled } else { Self::Failed(err) }
    }
}

/// What a job did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// How it ended.
    pub status: Status,
    /// Each source done, and where it went (the Recycle Bin item for a trash; the source for a delete).
    pub done: Vec<(Location, Location)>,
    /// Items that failed, with why; the job went on past them.
    pub failures: Vec<(Location, String)>,
    /// Items the Recycle Bin refused (system mounts): the window offers to delete them permanently.
    pub not_trashable: Vec<Location>,
    /// Files too large for the destination's filesystem: the window lists them (`FileTooLargeDialog`).
    pub too_large: Vec<Location>,
    /// The history record of what was done, for Ctrl+Z.
    pub undo: Option<Record>,
}

/// What an operation changed beyond the items it names: the folders an item was put into or taken out of, whose own
/// Date modified changed, and the items it made by copying, moving or restoring, which (with every folder inside
/// them) were written into after they appeared.
///
/// Files sees those changes in an open folder's listing because Windows tells it: `ShellViewModel` watches the folder
/// with `ReadDirectoryChangesW` and `FILE_NOTIFY_CHANGE_LAST_WRITE` (`ShellViewModel.cs` 2948, 2967-2972), which
/// reports a subfolder whose last write changed. Linux's inotify, under GIO's directory monitor, tells a folder
/// nothing when an item is added to or removed from one of its subfolders, so a listed subfolder kept its old date
/// after a paste into it (seen live, 2026-12-01). File Explorer made those changes itself, so it knows them: each
/// operation's `Touched` goes to every open folder, which reads again each listed item it [`covers`](Self::covers).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Touched {
    /// Folders whose entries changed.
    pub folders: Vec<Location>,
    /// Items made, each written into (with everything in it) after it was made.
    pub made: Vec<Location>,
}

impl Touched {
    fn folder_of(&mut self, item: &Location) {
        if let Some(parent) = item.parent()
            && !self.folders.contains(&parent)
        {
            self.folders.push(parent);
        }
    }

    fn made(&mut self, item: &Location) {
        if !self.made.contains(item) {
            self.made.push(item.clone());
        }
    }

    /// What a job changed: for each item planned, the folder it left (move, trash, delete, restore) and the folder it
    /// went into, whether or not it got there (a failed copy may have written part of it); and each item it made.
    #[must_use]
    pub fn of_job(plan: &Plan, outcome: &Outcome) -> Self {
        let operation = plan.request.operation;
        let removes = !matches!(operation, Operation::Copy);
        let makes = matches!(operation, Operation::Copy | Operation::Move | Operation::Restore);
        let mut touched = Self::default();
        for entry in &plan.entries {
            if removes {
                touched.folder_of(&entry.source);
            }
            if let Some(target) = &entry.target {
                touched.folder_of(target);
            }
        }
        for (source, target) in &outcome.done {
            if removes {
                touched.folder_of(source);
            }
            if makes {
                touched.folder_of(target); // a name taken at once ("Keep both") is a new name in the same folder
                touched.made(target);
            }
        }
        touched
    }

    /// What an operation done at once changed (a rename, a new item), from its history record.
    #[must_use]
    pub fn of_record(record: &Record) -> Self {
        let mut touched = Self::default();
        match record {
            Record::Create(made) => made.iter().for_each(|item| touched.folder_of(item)),
            Record::Delete(gone) => gone.iter().for_each(|item| touched.folder_of(item)),
            Record::Rename { from, to } => {
                touched.folder_of(from);
                touched.folder_of(to);
            }
            Record::Copy(pairs) | Record::Move(pairs) | Record::Trash(pairs) | Record::Restore(pairs) => {
                for (from, to) in pairs {
                    touched.folder_of(from);
                    touched.folder_of(to);
                    if !matches!(record, Record::Trash(_)) {
                        touched.made(to);
                    }
                }
            }
        }
        touched
    }

    /// What making items in `folder` changed (shortcuts, a folder's hidden list): the folder itself.
    #[must_use]
    pub fn in_folder(folder: &Location) -> Self {
        Self { folders: vec![folder.clone()], made: Vec::new() }
    }

    /// Whether `item`, listed in an open folder, may show something old now: it is a folder whose entries changed, or
    /// an item made (or inside one made) by the operation.
    #[must_use]
    pub fn covers(&self, item: &Location) -> bool {
        self.folders.iter().any(|folder| folder.is_same(item)) || self.made.iter().any(|made| item.is_within(made))
    }

    /// Whether it changed nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.made.is_empty()
    }
}

fn info_of(file: &gio::File, cancel: &Cancel) -> Result<gio::FileInfo, glib::Error> {
    file.query_info(ATTRIBUTES, NOFOLLOW, Some(cancel.cancellable()))
}

fn item_info(info: &gio::FileInfo, fallback_name: &str) -> ItemInfo {
    let name = info.attribute_string("standard::display-name").map_or_else(|| fallback_name.to_owned(), Into::into);
    ItemInfo {
        name,
        size: u64::try_from(info.size()).unwrap_or(0),
        modified: info
            .has_attribute(MODIFIED)
            .then(|| i64::try_from(info.attribute_uint64(MODIFIED)).unwrap_or(i64::MAX)),
        is_dir: info.file_type() == gio::FileType::Directory,
    }
}

/// What the clash dialog shows about the item at `location` (called `name`), and what it is.
fn facts(location: &Location, name: &str, cancel: &Cancel) -> Result<(ItemInfo, Kind), OpError> {
    let Some(path) = location.path() else {
        let info = info_of(&location.file(), cancel).map_err(|e| OpError::from_gio(&e, name, name))?;
        let info = item_info(&info, name);
        let kind = if info.is_dir { Kind::Folder } else { Kind::Other };
        return Ok((info, kind));
    };
    let metadata = fs::symlink_metadata(&path).map_err(|e| OpError::from_io(&e, name, name))?;
    let info = ItemInfo {
        name: name_of(&path),
        size: metadata.len(),
        modified: Some(metadata.mtime()),
        is_dir: metadata.is_dir(),
    };
    let kind = match metadata.file_type() {
        kind if kind.is_dir() => Kind::Folder,
        kind if kind.is_file() => Kind::File,
        _ => Kind::Other,
    };
    Ok((info, kind))
}

/// The name a failure message gives a destination's drive: its mount's name, else the destination folder's.
fn drive_name(location: &Location) -> String {
    let file = location.file();
    if let Ok(mount) = file.find_enclosing_mount(gio::Cancellable::NONE) {
        return mount.name().to_string();
    }
    let mut folder = location.clone();
    while let Some(path) = folder.path() {
        if path.exists() {
            break;
        }
        match folder.parent() {
            Some(parent) => folder = parent,
            None => break,
        }
    }
    let name = folder.name();
    if name.is_empty() || name == "/" { location.to_string() } else { name }
}

/// Bytes and items in the tree at `location` (a file counts once; a folder counts itself and its contents).
fn measure(location: &Location, cancel: &Cancel) -> Result<(u64, u64), OpError> {
    match location.path() {
        Some(path) => measure_local(&path, cancel),
        None => measure_gio(&location.file(), cancel),
    }
}

fn measure_local(path: &Path, cancel: &Cancel) -> Result<(u64, u64), OpError> {
    if cancel.is_cancelled() {
        return Err(OpError::cancelled());
    }
    let what = name_of(path);
    let metadata = fs::symlink_metadata(path).map_err(|e| OpError::from_io(&e, &what, &what))?;
    if !metadata.is_dir() {
        return Ok((if metadata.is_file() { metadata.len() } else { 0 }, 1));
    }
    let (mut bytes, mut items) = (0, 1);
    for entry in fs::read_dir(path).map_err(|e| OpError::from_io(&e, &what, &what))? {
        let entry = entry.map_err(|e| OpError::from_io(&e, &what, &what))?;
        let (b, i) = measure_local(&entry.path(), cancel)?;
        bytes += b;
        items += i;
    }
    Ok((bytes, items))
}

fn measure_gio(file: &gio::File, cancel: &Cancel) -> Result<(u64, u64), OpError> {
    let what = file.basename().map(|b| b.to_string_lossy().into_owned()).unwrap_or_default();
    let info = info_of(file, cancel).map_err(|e| OpError::from_gio(&e, &what, &what))?;
    if info.file_type() != gio::FileType::Directory {
        return Ok((u64::try_from(info.size()).unwrap_or(0), 1));
    }
    let (mut bytes, mut items) = (0, 1);
    let children = file
        .enumerate_children(ATTRIBUTES, NOFOLLOW, Some(cancel.cancellable()))
        .map_err(|e| OpError::from_gio(&e, &what, &what))?;
    while let Some(child) =
        children.next_file(Some(cancel.cancellable())).map_err(|e| OpError::from_gio(&e, &what, &what))?
    {
        let (b, i) = measure_gio(&file.child(child.name()), cancel)?;
        bytes += b;
        items += i;
    }
    Ok((bytes, items))
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Whether moving `source` to `target` is a rename (both local, on one filesystem).
fn same_filesystem(source: &Location, target: &Location) -> bool {
    let (Some(from), Some(to)) = (source.path(), target.parent().and_then(|p| p.path())) else { return false };
    match (fs::symlink_metadata(from), fs::metadata(to)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

/// Whether any file in the tree at `location` carries user extended attributes.
fn has_user_xattrs(location: &Location, cancel: &Cancel) -> bool {
    let file = location.file();
    let Ok(info) = file.query_info(copy::XATTRS, NOFOLLOW, Some(cancel.cancellable())) else { return false };
    if !info.list_attributes(Some("xattr")).is_empty() {
        return true;
    }
    let Ok(children) = file.enumerate_children("standard::name", NOFOLLOW, Some(cancel.cancellable())) else {
        return false;
    };
    while let Ok(Some(child)) = children.next_file(Some(cancel.cancellable())) {
        if has_user_xattrs(&location.child(&child.name().to_string_lossy()), cancel) {
            return true;
        }
    }
    false
}

fn target_of(request: &Request, index: usize, source: &Location, cancel: &Cancel) -> Result<Location, OpError> {
    if let Some(target) = request.targets.get(index) {
        return Ok(target.clone());
    }
    if request.operation == Operation::Restore {
        return trash::original_location(source, cancel);
    }
    match &request.destination {
        Some(folder) => Ok(folder.child(&source.name())),
        None => Err(OpError::new(ErrorKind::InvalidRequest, "a copy or move needs a destination folder")),
    }
}

/// Walk the sources and find the clashes: the "Calculating…" pass. Asked to cancel, it stops with
/// [`ErrorKind::Cancelled`].
///
/// # Errors
/// A source that is not there ("may have been moved or deleted"), a folder pasted into itself, a request without a
/// destination, a cancel.
pub fn plan(request: Request, cancel: &Cancel) -> Result<Plan, OpError> {
    if !request.targets.is_empty() && request.targets.len() != request.sources.len() {
        return Err(OpError::new(ErrorKind::InvalidRequest, "each source needs one target"));
    }
    let transfers = matches!(request.operation, Operation::Copy | Operation::Move | Operation::Restore);
    let mut entries = Vec::with_capacity(request.sources.len());
    let mut conflicts = Vec::new();
    let (mut total_bytes, mut total_items) = (0, 0);
    for (index, source) in request.sources.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(OpError::cancelled());
        }
        let what = source.name();
        let (source_info, kind) = facts(source, &what, cancel)?;
        let target = if transfers { Some(target_of(&request, index, source, cancel)?) } else { None };
        let mut entry = Planned {
            source: source.clone(),
            target: target.clone(),
            kind,
            bytes: 0,
            items: 1,
            conflict: None,
            same_place: false,
            rename: false,
        };
        if let Some(target) = &target {
            let same_place = source.is_same(target);
            if !same_place && source_info.is_dir && target.is_within(source) {
                return Err(OpError::new(ErrorKind::IntoItself, MSG_SUBFOLDER));
            }
            if same_place && request.operation != Operation::Copy {
                continue; // moved to where it is: nothing to do
            }
            entry.same_place = same_place;
            if !same_place && let Ok((target_info, _)) = facts(target, &target.name(), cancel) {
                entry.conflict = Some(conflicts.len());
                conflicts.push(Conflict {
                    source: source.clone(),
                    target: target.clone(),
                    source_info: source_info.clone(),
                    target_info,
                });
            }
            entry.rename = request.operation == Operation::Restore
                || (request.operation == Operation::Move && same_filesystem(source, target));
        }
        match request.operation {
            Operation::Copy if kind == Kind::File => entry.bytes = source_info.size,
            Operation::Copy => (entry.bytes, entry.items) = measure(source, cancel)?,
            Operation::Move if !entry.rename => (entry.bytes, entry.items) = measure(source, cancel)?,
            Operation::DeletePermanently if source.is_local() => (_, entry.items) = measure(source, cancel)?,
            _ => {}
        }
        total_bytes += entry.bytes;
        total_items += entry.items;
        entries.push(entry);
    }
    let loses_attributes = transfers && request.operation != Operation::Restore && loses_attributes(&entries, cancel);
    Ok(Plan { request, total_bytes, total_items, conflicts, loses_attributes, entries })
}

fn loses_attributes(entries: &[Planned], cancel: &Cancel) -> bool {
    let Some(folder) = entries.iter().find_map(|e| e.target.as_ref()?.parent()?.path()) else { return false };
    if copy::keeps_user_xattrs(&folder) {
        return false;
    }
    entries.iter().filter(|e| !e.rename).any(|e| has_user_xattrs(&e.source, cancel))
}

/// Reports progress, at most every [`PROGRESS_INTERVAL`].
struct Reporter<'a> {
    progress: Progress,
    last: Option<Instant>,
    callback: &'a (dyn Fn(&Progress) + Send + Sync),
}

impl Reporter<'_> {
    fn bytes(&mut self, n: u64) {
        self.progress.done_bytes += n;
        self.maybe();
    }

    fn item(&mut self) {
        self.progress.done_items += 1;
        self.maybe();
    }

    fn current(&mut self, name: String) {
        self.progress.current = Some(name);
        self.maybe();
    }

    fn maybe(&mut self) {
        if self.last.is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL) {
            self.last = Some(Instant::now());
            (self.callback)(&self.progress);
        }
    }

    fn last_word(&self) {
        (self.callback)(&self.progress);
    }
}

/// A failure while working on one tree: the job stops, or only this item fails.
enum Fault {
    Stop(OpError),
    Item(OpError),
}

/// Where in a tree an item being copied is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// It is what was asked to be copied.
    Top,
    /// In a folder that was there before (being merged into).
    Inside,
    /// In a folder the copy made.
    Fresh,
}

/// The job's state while it runs.
struct Job<'a> {
    cancel: &'a Cancel,
    reporter: Reporter<'a>,
    failures: Vec<(Location, String)>,
    too_large: Vec<Location>,
    drive: String,
    /// The folder the current item goes into: when it is gone, the drive was pulled.
    into: Option<PathBuf>,
    /// Whether deletions count as items done (not while a moved tree's source is removed: it was counted copied).
    counting_deletes: bool,
    /// Copies files on other threads, in a job with many.
    pool: Option<Pool>,
    /// What stopped the job, told by a worker.
    stopped: Option<OpError>,
    /// Entries a worker copied whole: which, and where each went.
    copied: Vec<(usize, Location, Location)>,
    /// Folders whose contents are all handed over, in the order they end, and whether each was made by the copy: they
    /// take their times and permissions once the contents are there.
    folders: Vec<(PathBuf, PathBuf, bool)>,
}

impl Job<'_> {
    /// `location` failed, and the job goes on.
    fn fail(&mut self, location: Location, err: OpError) {
        if err.kind == ErrorKind::TooLarge {
            self.too_large.push(location.clone());
        }
        self.failures.push((location, err.message));
    }

    fn fault_io(&self, err: &io::Error, path: &Path) -> Fault {
        let error = OpError::from_io(err, &name_of(path), &self.drive);
        if error.is_fatal() || self.destination_gone() {
            return Fault::Stop(if error.is_fatal() { error } else { self.gone() });
        }
        Fault::Item(error)
    }

    fn fault_gio(&self, err: &glib::Error, file: &gio::File) -> Fault {
        let what = file.basename().map(|b| b.to_string_lossy().into_owned()).unwrap_or_default();
        let error = OpError::from_gio(err, &what, &self.drive);
        if error.is_fatal() || self.destination_gone() { Fault::Stop(error) } else { Fault::Item(error) }
    }

    fn destination_gone(&self) -> bool {
        self.into.as_deref().is_some_and(|folder| !folder.exists())
    }

    fn gone(&self) -> OpError {
        OpError::new(ErrorKind::Unavailable, format!("{} is no longer available.", self.drive))
    }

    fn stop_if_cancelled(&self) -> Result<(), Fault> {
        if self.cancel.is_cancelled() { Err(Fault::Stop(OpError::cancelled())) } else { Ok(()) }
    }

    /// Hand a file to the workers.
    fn submit(&mut self, work: Work) -> Result<(), Fault> {
        let said = self.pool.as_mut().map(|pool| pool.submit(work)).unwrap_or_default();
        self.hear(said);
        if self.stopped.is_some() { self.settle() } else { Ok(()) }
    }

    /// Wait for everything handed to the workers.
    fn settle(&mut self) -> Result<(), Fault> {
        let said = self.pool.as_mut().map(Pool::flush).unwrap_or_default();
        self.hear(said);
        while let Some(report) = self.pool.as_mut().and_then(Pool::wait) {
            self.hear(vec![report]);
        }
        match self.stopped.take() {
            Some(err) => Err(Fault::Stop(err)),
            None => Ok(()),
        }
    }

    /// Take in what the workers said.
    fn hear(&mut self, said: Vec<Report>) {
        for report in said {
            match report {
                Report::Bytes(n) => self.reporter.bytes(n),
                Report::Batch(batch) => batch.into_iter().for_each(|copied| self.heard(copied)),
            }
        }
    }

    fn heard(&mut self, copied: Copied) {
        let Copied { work, bytes, result } = copied;
        let fault = match result {
            Ok(()) => {
                self.reporter.progress.done_bytes += bytes;
                self.reporter.progress.current = Some(name_of(&work.source));
                self.reporter.item();
                if let Some(entry) = work.entry {
                    let (source, target) = (Location::from_path(&work.source), Location::from_path(&work.target));
                    self.copied.push((entry, source, target));
                }
                return;
            }
            Err(CopyError::Cancelled) if self.cancel.is_cancelled() => Fault::Stop(OpError::cancelled()),
            Err(CopyError::Cancelled) => return, // not started, after the failure that stopped the job
            Err(CopyError::Io(err)) => self.fault_io(&err, &work.target),
        };
        match fault {
            Fault::Item(err) => self.fail(Location::from_path(&work.source), err),
            Fault::Stop(err) => {
                if let Some(pool) = &self.pool {
                    pool.stop();
                }
                self.stopped.get_or_insert(err);
            }
        }
    }

    /// Copy a local tree; `merge` lets folders already there take the contents and files there be replaced.
    fn copy_local(&mut self, source: &Path, target: &Path, merge: bool) -> Result<(), Fault> {
        let kind = fs::symlink_metadata(source).map_err(|e| self.fault_io(&e, source))?.file_type();
        let copied = self.copy_kind(source, target, kind, merge, Depth::Top);
        let settled = self.settle();
        let folders = std::mem::take(&mut self.folders);
        copied.and(settled)?;
        for (source, target, made) in folders {
            copy::finish_folder(&source, &target, made).map_err(|e| self.fault_io(&e, &target))?;
        }
        Ok(())
    }

    /// [`Self::copy_local`] of an item known to be a `kind`; into a folder just made ([`Depth::Fresh`]) nothing can be
    /// in the way, so it is not looked for (a file that turns up there since is never replaced without `merge`).
    fn copy_kind(
        &mut self,
        source: &Path,
        target: &Path,
        kind: fs::FileType,
        merge: bool,
        depth: Depth,
    ) -> Result<(), Fault> {
        self.stop_if_cancelled()?;
        let existing = if depth == Depth::Fresh { None } else { fs::symlink_metadata(target).ok() };
        if let Some(existing) = &existing
            && (existing.is_dir() != kind.is_dir() || !merge)
        {
            return Err(Fault::Item(OpError::new(ErrorKind::Exists, MSG_EXISTS)));
        }
        self.reporter.current(name_of(source));
        if kind.is_symlink() {
            copy::copy_symlink(source, target, merge).map_err(|e| self.fault_io(&e, target))?;
        } else if kind.is_dir() {
            if existing.is_none() {
                copy::make_folder(target).map_err(|e| self.fault_io(&e, target))?;
            }
            copy::copy_xattrs(source, target).map_err(|e| self.fault_io(&e, target))?;
            let children = fs::read_dir(source).map_err(|e| self.fault_io(&e, source))?;
            let inside = if existing.is_none() { Depth::Fresh } else { Depth::Inside };
            for child in children {
                let child = child.map_err(|e| self.fault_io(&e, source))?;
                let from = child.path();
                let child_kind = child.file_type().map_err(|e| self.fault_io(&e, &from))?;
                match self.copy_kind(&from, &target.join(child.file_name()), child_kind, merge, inside) {
                    Ok(()) => {}
                    Err(Fault::Item(err)) => self.fail(Location::from_path(&from), err),
                    Err(stop) => return Err(stop),
                }
            }
            self.folders.push((source.to_owned(), target.to_owned(), existing.is_none()));
        } else if kind.is_file() && self.pool.is_some() && depth != Depth::Top {
            return self.submit(Work {
                source: source.to_owned(),
                target: target.to_owned(),
                replace: merge,
                entry: None,
            }); // counted when it is copied
        } else if kind.is_file() {
            let cancel = self.cancel;
            let reporter = &mut self.reporter;
            let result = copy::copy_file(source, target, merge, &|| cancel.is_cancelled(), &mut |n| reporter.bytes(n));
            match result {
                Ok(()) => {}
                Err(CopyError::Cancelled) => return Err(Fault::Stop(OpError::cancelled())),
                Err(CopyError::Io(err)) => return Err(self.fault_io(&err, target)),
            }
        } else {
            let message = format!("{}: devices, sockets and pipes are not copied", name_of(source));
            return Err(Fault::Item(OpError::new(ErrorKind::NotSupported, message)));
        }
        self.reporter.item();
        Ok(())
    }

    /// Copy a tree through GIO (a location that is not a local file), each file through a temporary name.
    fn copy_gio(&mut self, source: &gio::File, target: &gio::File, merge: bool) -> Result<(), Fault> {
        self.stop_if_cancelled()?;
        let info = info_of(source, self.cancel).map_err(|e| self.fault_gio(&e, source))?;
        let existing = info_of(target, self.cancel).ok();
        let is_dir = info.file_type() == gio::FileType::Directory;
        if let Some(existing) = &existing
            && ((existing.file_type() == gio::FileType::Directory) != is_dir || !merge)
        {
            return Err(Fault::Item(OpError::new(ErrorKind::Exists, MSG_EXISTS)));
        }
        self.reporter.current(info.display_name().to_string());
        if is_dir {
            if existing.is_none() {
                target.make_directory(Some(self.cancel.cancellable())).map_err(|e| self.fault_gio(&e, target))?;
            }
            let children = source
                .enumerate_children(ATTRIBUTES, NOFOLLOW, Some(self.cancel.cancellable()))
                .map_err(|e| self.fault_gio(&e, source))?;
            loop {
                let next =
                    children.next_file(Some(self.cancel.cancellable())).map_err(|e| self.fault_gio(&e, source))?;
                let Some(child) = next else { break };
                let (from, to) = (source.child(child.name()), target.child(child.name()));
                match self.copy_gio(&from, &to, merge) {
                    Ok(()) => {}
                    Err(Fault::Item(err)) => self.fail(Location(from.uri().to_string()), err),
                    Err(stop) => return Err(stop),
                }
            }
        } else {
            self.copy_gio_file(source, target, merge)?;
        }
        self.reporter.item();
        Ok(())
    }

    fn copy_gio_file(&mut self, source: &gio::File, target: &gio::File, replace: bool) -> Result<(), Fault> {
        let Some(folder) = target.parent() else {
            return Err(Fault::Item(OpError::new(ErrorKind::InvalidRequest, "no folder to copy into")));
        };
        let temporary = folder.child(format!("{}{}-{}", copy::TEMPORARY_PREFIX, std::process::id(), unique_stamp()));
        let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
        let mut copied = 0_u64;
        let reporter = &mut self.reporter;
        let result = source.copy(
            &temporary,
            flags,
            Some(self.cancel.cancellable()),
            Some(&mut |done: i64, _total: i64| {
                let done = u64::try_from(done).unwrap_or(0);
                reporter.bytes(done.saturating_sub(copied));
                copied = done;
            }),
        );
        let result = result.and_then(|()| {
            let overwrite = if replace { gio::FileCopyFlags::OVERWRITE } else { gio::FileCopyFlags::NONE };
            temporary.move_(target, overwrite | flags, Some(self.cancel.cancellable()), None)
        });
        if let Err(err) = result {
            let _ = temporary.delete(gio::Cancellable::NONE); // ours; may be gone with the location
            if self.cancel.is_cancelled() {
                return Err(Fault::Stop(OpError::cancelled()));
            }
            return Err(self.fault_gio(&err, target));
        }
        Ok(())
    }

    fn copy_tree(&mut self, source: &Location, target: &Location, merge: bool) -> Result<(), Fault> {
        match (source.path(), target.path()) {
            (Some(from), Some(to)) => self.copy_local(&from, &to, merge),
            _ => self.copy_gio(&source.file(), &target.file(), merge),
        }
    }

    fn delete_tree(&mut self, location: &Location) -> Result<(), Fault> {
        match location.path() {
            Some(path) => self.delete_local(&path),
            None => self.delete_gio(&location.file()),
        }
    }

    fn delete_local(&mut self, path: &Path) -> Result<(), Fault> {
        self.stop_if_cancelled()?;
        let metadata = fs::symlink_metadata(path).map_err(|e| self.fault_io(&e, path))?;
        self.reporter.current(name_of(path));
        if metadata.is_dir() {
            for child in fs::read_dir(path).map_err(|e| self.fault_io(&e, path))? {
                let child = child.map_err(|e| self.fault_io(&e, path))?;
                self.delete_local(&child.path())?;
            }
            fs::remove_dir(path).map_err(|e| self.fault_io(&e, path))?;
        } else {
            fs::remove_file(path).map_err(|e| self.fault_io(&e, path))?;
        }
        if self.counting_deletes {
            self.reporter.item();
        }
        Ok(())
    }

    fn delete_gio(&mut self, file: &gio::File) -> Result<(), Fault> {
        self.stop_if_cancelled()?;
        // A Recycle Bin item is deleted whole by the trash back end; other folders are emptied first.
        let is_trash = file.uri_scheme().is_some_and(|s| s == "trash");
        if !is_trash
            && info_of(file, self.cancel).is_ok_and(|info| info.file_type() == gio::FileType::Directory)
            && let Ok(children) = file.enumerate_children("standard::name", NOFOLLOW, Some(self.cancel.cancellable()))
        {
            while let Some(child) =
                children.next_file(Some(self.cancel.cancellable())).map_err(|e| self.fault_gio(&e, file))?
            {
                self.delete_gio(&file.child(child.name()))?;
            }
        }
        file.delete(Some(self.cancel.cancellable())).map_err(|e| self.fault_gio(&e, file))?;
        if self.counting_deletes {
            self.reporter.item();
        }
        Ok(())
    }
}

fn unique_stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// Take a free name for `name` in `folder` the way a pasted copy does ("a (1).txt": Files' `CopyAsync` loop, with the
/// name created there to hold it), as a file or a folder. Returns where it is.
fn reserve_copy_name(folder: &Location, name: &str, is_dir: bool, cancel: &Cancel) -> Result<Location, OpError> {
    let (made, _tries) = names::unique_copy_name(name, |candidate| reserve(&folder.child(candidate), is_dir, cancel));
    made.map(|name| folder.child(&name)).ok_or_else(|| OpError::new(ErrorKind::Exists, MSG_CREATE_DENIED))
}

/// Create `location` (empty) if nothing is there; false when the name is taken or cannot be made.
fn reserve(location: &Location, is_dir: bool, cancel: &Cancel) -> bool {
    match (location.path(), is_dir) {
        (Some(path), true) => fs::create_dir(path).is_ok(),
        (Some(path), false) => OpenOptions::new().write(true).create_new(true).open(path).is_ok(),
        (None, true) => location.file().make_directory(Some(cancel.cancellable())).is_ok(),
        (None, false) => location.file().create(gio::FileCreateFlags::NONE, Some(cancel.cancellable())).is_ok(),
    }
}

/// Remove an empty placeholder made by [`reserve`] when the item did not arrive.
fn unreserve(location: &Location) {
    match location.path() {
        Some(path) if path.is_dir() => {
            let _ = fs::remove_dir(path); // only while still empty
        }
        Some(path) => {
            if fs::metadata(&path).is_ok_and(|m| m.len() == 0) {
                let _ = fs::remove_file(path);
            }
        }
        None => {
            let _ = location.file().delete(gio::Cancellable::NONE);
        }
    }
}

/// Do a planned operation. `resolutions` answers [`Plan::conflicts`] in order (a missing answer skips the item, as
/// Files does). Runs on the caller's thread; `progress` is called from it.
#[must_use]
pub fn execute(
    plan: &Plan,
    resolutions: &[Resolution],
    cancel: &Cancel,
    progress: &(dyn Fn(&Progress) + Send + Sync),
) -> Outcome {
    // None: nothing was in the way when planned (an item that turns up there since is not replaced).
    let resolution = |entry: &Planned| match entry.conflict {
        Some(index) => Some(resolutions.get(index).copied().unwrap_or(Resolution::Skip)),
        None if entry.same_place => Some(Resolution::KeepBoth),
        None => None,
    };
    let skipped: Vec<&Planned> = plan.entries.iter().filter(|e| resolution(e) == Some(Resolution::Skip)).collect();
    let total_bytes = plan.total_bytes - skipped.iter().map(|e| e.bytes).sum::<u64>();
    let total_items = plan.total_items - skipped.iter().map(|e| e.items).sum::<u64>();
    let copies = matches!(plan.request.operation, Operation::Copy | Operation::Move);
    let drive = plan
        .request
        .destination
        .as_ref()
        .or(plan.request.targets.first())
        .or(plan.request.sources.first())
        .map(drive_name)
        .unwrap_or_default();
    let mut job = Job {
        cancel,
        reporter: Reporter {
            progress: Progress { done_bytes: 0, total_bytes, done_items: 0, total_items, current: None },
            last: None,
            callback: progress,
        },
        failures: Vec::new(),
        too_large: Vec::new(),
        drive,
        into: None,
        counting_deletes: true,
        pool: (copies && total_items >= MANY_ITEMS).then(|| Pool::new(cancel)),
        stopped: None,
        copied: Vec::new(),
        folders: Vec::new(),
    };
    let mut done: Vec<(usize, Location, Location)> = Vec::new();
    let mut not_trashable = Vec::new();
    let mut status = Status::Finished;
    for (index, entry) in plan.entries.iter().enumerate() {
        let answer = resolution(entry);
        if answer == Some(Resolution::Skip) {
            continue;
        }
        if cancel.is_cancelled() {
            status = Status::Cancelled;
            break;
        }
        let result = match plan.request.operation {
            Operation::Copy if answer.is_none() && entry.kind == Kind::File && job.pool.is_some() => {
                hand_over(&mut job, entry, index)
            }
            Operation::Copy => transfer(&mut job, entry, answer, false),
            Operation::Move => transfer(&mut job, entry, answer, true),
            Operation::Restore => restore(&mut job, entry, answer),
            Operation::Trash => trash_one(&mut job, entry, &mut not_trashable),
            Operation::DeletePermanently => job.delete_tree(&entry.source).map(|()| Some(entry.source.clone())),
        };
        match result {
            Ok(Some(target)) => done.push((index, entry.source.clone(), target)),
            Ok(None) => {}
            Err(Fault::Item(err)) => job.fail(entry.source.clone(), err),
            Err(Fault::Stop(err)) => {
                status = Status::stopped_by(err);
                break;
            }
        }
    }
    if let Err(Fault::Stop(err)) = job.settle()
        && status == Status::Finished
    {
        status = Status::stopped_by(err);
    }
    job.reporter.last_word();
    done.append(&mut job.copied);
    done.sort_by_key(|(index, _, _)| *index); // as they were planned, whichever was copied first
    let mut done: Vec<(Location, Location)> = done.into_iter().map(|(_, source, target)| (source, target)).collect();
    let undo = record_of(plan.request.operation, &mut done, cancel);
    Outcome { status, done, failures: job.failures, not_trashable, too_large: job.too_large, undo }
}

/// Hand a file that nothing is in the way of to the workers (it is recorded once it is copied).
fn hand_over(job: &mut Job, entry: &Planned, index: usize) -> Result<Option<Location>, Fault> {
    let (Some(source), Some(target)) = (entry.source.path(), entry.target.as_ref().and_then(Location::path)) else {
        return transfer(job, entry, None, false);
    };
    job.into = target.parent().map(Path::to_owned);
    job.submit(Work { source, target, replace: false, entry: Some(index) }).map(|()| None)
}

/// Copy or move one planned source.
fn transfer(
    job: &mut Job,
    entry: &Planned,
    answer: Option<Resolution>,
    moving: bool,
) -> Result<Option<Location>, Fault> {
    let Some(target) = &entry.target else { return Ok(None) };
    job.settle()?; // what stops here is this entry's own
    job.into = target.parent().and_then(|p| p.path());
    let folder = target.parent().ok_or_else(|| Fault::Item(OpError::new(ErrorKind::InvalidRequest, "no folder")))?;
    let (target, reserved) = if answer == Some(Resolution::KeepBoth) {
        let made = reserve_copy_name(&folder, &entry.source.name(), entry.kind == Kind::Folder, job.cancel)
            .map_err(Fault::Item)?;
        (made.clone(), Some(made))
    } else {
        (target.clone(), None)
    };
    let merge = answer == Some(Resolution::Replace) || reserved.is_some();
    let result = if moving && entry.rename {
        rename_into_place(job, &entry.source, &target, merge)
    } else {
        let failed_before = job.failures.len();
        job.copy_tree(&entry.source, &target, merge).and_then(|()| {
            if !moving {
                return Ok(());
            }
            // The source goes only once all of it is safely at the destination.
            if job.failures.len() > failed_before {
                let message = format!("{}: {MSG_PARTLY_MOVED}", entry.source.name());
                return Err(Fault::Item(OpError::new(ErrorKind::Other, message)));
            }
            job.counting_deletes = false;
            let deleted = job.delete_tree(&entry.source);
            job.counting_deletes = true;
            deleted
        })
    };
    if result.is_err()
        && let Some(reserved) = &reserved
    {
        unreserve(reserved);
    }
    result.map(|()| Some(target))
}

/// A move on one filesystem: a rename; a folder replacing a folder is merged into it, item by item.
fn rename_into_place(job: &mut Job, source: &Location, target: &Location, merge: bool) -> Result<(), Fault> {
    let (Some(from), Some(to)) = (source.path(), target.path()) else {
        return Err(Fault::Item(OpError::new(ErrorKind::InvalidRequest, "a rename needs local paths")));
    };
    job.stop_if_cancelled()?;
    let there = fs::symlink_metadata(&to).ok();
    let from_meta = fs::symlink_metadata(&from).map_err(|e| job.fault_io(&e, &from))?;
    match there {
        Some(existing) if existing.is_dir() && from_meta.is_dir() && merge => {
            if fs::rename(&from, &to).is_ok() {
                job.reporter.item(); // the folder there was empty (a kept-both name)
                return Ok(());
            }
            for child in fs::read_dir(&from).map_err(|e| job.fault_io(&e, &from))? {
                let child = child.map_err(|e| job.fault_io(&e, &from))?;
                let (a, b) = (Location::from_path(&child.path()), Location::from_path(&to.join(child.file_name())));
                match rename_into_place(job, &a, &b, true) {
                    Ok(()) => {}
                    Err(Fault::Item(err)) => job.fail(a, err),
                    Err(stop) => return Err(stop),
                }
            }
            fs::remove_dir(&from).map_err(|e| job.fault_io(&e, &from))?;
        }
        Some(existing) if existing.is_dir() != from_meta.is_dir() || !merge => {
            return Err(Fault::Item(OpError::new(ErrorKind::Exists, MSG_EXISTS)));
        }
        _ => fs::rename(&from, &to).map_err(|e| job.fault_io(&e, &from))?,
    }
    job.reporter.item();
    Ok(())
}

fn restore(job: &mut Job, entry: &Planned, answer: Option<Resolution>) -> Result<Option<Location>, Fault> {
    let Some(target) = &entry.target else { return Ok(None) };
    let folder = target.parent().ok_or_else(|| Fault::Item(OpError::new(ErrorKind::InvalidRequest, "no folder")))?;
    // Windows puts an item back even when its folder has gone: the folder is made again.
    match folder.file().make_directory_with_parents(Some(job.cancel.cancellable())) {
        Err(err) if !err.matches(gio::IOErrorEnum::Exists) => return Err(job.fault_gio(&err, &folder.file())),
        _ => {}
    }
    let (target, flags) = match answer {
        Some(Resolution::KeepBoth) => {
            let name = target.name();
            let made =
                reserve_copy_name(&folder, &name, entry.kind == Kind::Folder, job.cancel).map_err(Fault::Item)?;
            (made, gio::FileCopyFlags::OVERWRITE)
        }
        Some(Resolution::Replace) => (target.clone(), gio::FileCopyFlags::OVERWRITE),
        _ => (target.clone(), gio::FileCopyFlags::NONE),
    };
    job.reporter.current(entry.source.name());
    let moved = entry.source.file().move_(
        &target.file(),
        flags | gio::FileCopyFlags::NOFOLLOW_SYMLINKS,
        Some(job.cancel.cancellable()),
        None,
    );
    if let Err(err) = moved {
        if answer == Some(Resolution::KeepBoth) {
            unreserve(&target);
        }
        return Err(job.fault_gio(&err, &entry.source.file()));
    }
    job.reporter.item();
    Ok(Some(target))
}

fn trash_one(job: &mut Job, entry: &Planned, not_trashable: &mut Vec<Location>) -> Result<Option<Location>, Fault> {
    job.reporter.current(entry.source.name());
    match entry.source.file().trash(Some(job.cancel.cancellable())) {
        Ok(()) => {
            job.reporter.item();
            Ok(Some(entry.source.clone())) // the Recycle Bin item is found once all are in
        }
        Err(err) if err.matches(gio::IOErrorEnum::NotSupported) => {
            not_trashable.push(entry.source.clone());
            Ok(None)
        }
        Err(err) => {
            let fault = job.fault_gio(&err, &entry.source.file());
            Err(match fault {
                Fault::Item(e) if e.kind == ErrorKind::PermissionDenied => {
                    Fault::Item(OpError { message: format!("{MSG_DELETE_DENIED}: {}", entry.source.name()), ..e })
                }
                other => other,
            })
        }
    }
}

/// The history record of a job; for a trash, `done` is completed with each item's place in the Recycle Bin.
fn record_of(operation: Operation, done: &mut [(Location, Location)], cancel: &Cancel) -> Option<Record> {
    if done.is_empty() {
        return None;
    }
    let pairs = done.to_vec();
    Some(match operation {
        Operation::Copy => Record::Copy(pairs),
        Operation::Move => Record::Move(pairs),
        Operation::Restore => Record::Restore(pairs),
        Operation::DeletePermanently => Record::Delete(pairs.into_iter().map(|(source, _)| source).collect()),
        Operation::Trash => {
            // Each item's place in the bin, where the bin can say (an item it cannot find keeps its own location
            // in `done` and has no undo).
            let originals: Vec<Location> = pairs.into_iter().map(|(source, _)| source).collect();
            let found = trash::find_items(&originals, cancel).unwrap_or_default();
            for (original, place) in done.iter_mut() {
                if let Some((_, item)) = found.iter().find(|(o, _)| o == original) {
                    place.clone_from(item);
                }
            }
            if found.is_empty() {
                return None;
            }
            Record::Trash(found)
        }
    })
}

/// Whether `name` may be given to an item in `folder` (`FilesystemHelpers.IsValidForFilename`): Windows' rules where
/// its filesystem is one of Windows' (OPS-12), elsewhere Linux's; the message says why not.
///
/// # Errors
/// The name is blank, or has a character its filesystem forbids, or is one of Windows' device names there.
pub fn check_name(name: &str, folder: Option<&Path>) -> Result<(), OpError> {
    if !folder.is_some_and(crate::filesystems::windows_names) {
        if name.trim().is_empty() || name == "." || name == ".." {
            return Err(OpError::new(ErrorKind::InvalidName, MSG_RESTRICTED_NAME));
        }
        if name.contains('/') || name.contains('\0') {
            return Err(OpError::new(ErrorKind::InvalidName, MSG_RESTRICTED_LINUX));
        }
        return Ok(());
    }
    if names::contains_restricted_characters(name, false) || name.contains('\0') {
        return Err(OpError::new(ErrorKind::InvalidName, MSG_RESTRICTED_CHARACTERS));
    }
    if !names::is_valid_for_filename(name, false) {
        return Err(OpError::new(ErrorKind::InvalidName, MSG_RESTRICTED_NAME));
    }
    Ok(())
}

/// Rename `location` to `new_name` in its folder (F2). A taken name is refused, as Files refuses it.
///
/// # Errors
/// The name is not allowed or taken, the item is gone, or the filesystem refused.
pub fn rename(location: &Location, new_name: &str) -> Result<(Location, Record), OpError> {
    check_name(new_name, location.parent().and_then(|folder| folder.path()).as_deref())?;
    let what = location.name();
    let renamed = location.file().set_display_name(new_name, gio::Cancellable::NONE).map_err(|err| {
        if err.matches(gio::IOErrorEnum::NotFound) {
            OpError { gio: Some(gio::IOErrorEnum::NotFound), ..OpError::new(ErrorKind::NotFound, MSG_RENAME_GONE) }
        } else {
            OpError::from_gio(&err, &what, &what)
        }
    })?;
    let to = Location(renamed.uri().to_string());
    Ok((to.clone(), Record::Rename { from: location.clone(), to }))
}

/// Rename `location` to `name`, or to Windows' free form of it ("name (2)") when taken (undo and redo of a rename
/// use this: `NameCollisionOption.GenerateUniqueName`).
///
/// # Errors
/// The item is gone, or the filesystem refused.
pub fn rename_unique(location: &Location, name: &str) -> Result<(Location, Record), OpError> {
    let folder = location.parent().ok_or_else(|| OpError::new(ErrorKind::InvalidRequest, "no folder"))?;
    let is_dir = location.path().is_some_and(|p| p.is_dir());
    let taken = |candidate: &str| folder.child(candidate).file().query_exists(gio::Cancellable::NONE);
    let free = windows_unique_name(name, is_dir, |candidate| candidate == location.name() || !taken(candidate))
        .ok_or_else(|| OpError::new(ErrorKind::Exists, MSG_EXISTS))?;
    if free == location.name() {
        return Ok((location.clone(), Record::Rename { from: location.clone(), to: location.clone() }));
    }
    rename(location, &free)
}

/// Windows' free name (`CreationCollisionOption.GenerateUniqueName`): `name`, then "stem (2).ext", "stem (3).ext" …
/// (a folder's whole name is the stem), the first that `free` accepts.
pub fn windows_unique_name(name: &str, is_dir: bool, mut free: impl FnMut(&str) -> bool) -> Option<String> {
    if free(name) {
        return Some(name.to_owned());
    }
    let (stem, extension) =
        if is_dir { (name, "") } else { (names::file_name_without_extension(name), names::extension(name)) };
    (FIRST_UNIQUE..=UNIQUE_ATTEMPTS).map(|n| format!("{stem} ({n}){extension}")).find(|candidate| free(candidate))
}

/// Make a shortcut in `folder` to each of `sources` (an Alt drop, OPS-16: `CreateShortcutFromClipboard`; Q15: a
/// symbolic link), called "report.txt - shortcut" (`ShortcutCreateNewSuffix`), or Windows' free form of that name.
///
/// # Errors
/// An item without a local path (nothing to link to), or a folder that cannot be written to; the shortcuts made
/// before it stay.
pub fn make_shortcuts(sources: &[Location], folder: &Location) -> Result<Vec<Location>, OpError> {
    let drive = folder.name();
    let folder_path = folder.path().ok_or_else(|| {
        OpError::from_io(&io::Error::new(io::ErrorKind::Unsupported, "not a local folder"), &drive, &drive)
    })?;
    let mut made = Vec::new();
    for source in sources {
        let what = source.name();
        let path = source.path().ok_or_else(|| {
            OpError::from_io(&io::Error::new(io::ErrorKind::Unsupported, "not a local item"), &what, &drive)
        })?;
        let wanted = crate::drop::shortcut_name(&what);
        let name =
            windows_unique_name(&wanted, false, |candidate| fs::symlink_metadata(folder_path.join(candidate)).is_err())
                .ok_or_else(|| OpError::from_io(&io::Error::from(io::ErrorKind::AlreadyExists), &wanted, &drive))?;
        let link = folder_path.join(&name);
        std::os::unix::fs::symlink(&path, &link).map_err(|err| OpError::from_io(&err, &what, &drive))?;
        made.push(Location::from_path(&link));
    }
    Ok(made)
}

/// Make a new folder in `parent` ("New folder", "New folder (2)" …), as Ctrl+Shift+N does.
///
/// # Errors
/// The folder cannot be written to.
pub fn new_folder(parent: &Location) -> Result<(Location, Record), OpError> {
    new_item(parent, NEW_FOLDER, true)
}

/// Make a new folder called `name` in `parent` (Windows' free form of it when taken): "Create a new item" (TB-01).
///
/// # Errors
/// The name is not allowed, or the folder cannot be written to.
pub fn new_folder_named(parent: &Location, name: &str) -> Result<(Location, Record), OpError> {
    check_name(name, parent.path().as_deref())?;
    new_item(parent, name, true)
}

/// Make a new empty file called `name` in `parent` (Windows' free form of it when taken).
///
/// # Errors
/// The name is not allowed, or the folder cannot be written to.
pub fn new_file(parent: &Location, name: &str) -> Result<(Location, Record), OpError> {
    check_name(name, parent.path().as_deref())?;
    new_item(parent, name, false)
}

fn new_item(parent: &Location, name: &str, is_dir: bool) -> Result<(Location, Record), OpError> {
    let cancel = Cancel::new();
    let mut failure = None;
    let made = windows_unique_name(name, is_dir, |candidate| {
        let here = parent.child(candidate);
        let file = here.file();
        let result = if is_dir {
            file.make_directory(gio::Cancellable::NONE)
        } else {
            file.create(gio::FileCreateFlags::NONE, Some(cancel.cancellable())).map(|_| ())
        };
        match result {
            Ok(()) => true,
            Err(err) if err.matches(gio::IOErrorEnum::Exists) => false,
            Err(err) => {
                failure.get_or_insert(err);
                true // stop trying: the folder refuses every name
            }
        }
    });
    if let Some(err) = failure {
        let mut error = OpError::from_gio(&err, name, &parent.name());
        if error.kind == ErrorKind::PermissionDenied {
            MSG_CREATE_DENIED.clone_into(&mut error.message);
        }
        return Err(error);
    }
    let made = made.ok_or_else(|| OpError::new(ErrorKind::Exists, MSG_CREATE_DENIED))?;
    let location = parent.child(&made);
    Ok((location.clone(), Record::Create(vec![location])))
}

/// Run a whole request on this thread: plan it, answer every clash with `answer`, execute it (for tests, drivers,
/// and undo steps whose clashes are answered alike).
///
/// # Errors
/// As [`plan`].
pub fn run(
    request: Request,
    answer: Resolution,
    cancel: &Cancel,
    progress: &(dyn Fn(&Progress) + Send + Sync),
) -> Result<Outcome, OpError> {
    let plan = plan(request, cancel)?;
    let resolutions = vec![answer; plan.conflicts.len()];
    Ok(execute(&plan, &resolutions, cancel, progress))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_free_names_count_from_two() {
        let taken = ["New folder", "New folder (2)"];
        assert_eq!(windows_unique_name("New folder", true, |n| !taken.contains(&n)).as_deref(), Some("New folder (3)"));
        let files = ["a.txt"];
        assert_eq!(windows_unique_name("a.txt", false, |n| !files.contains(&n)).as_deref(), Some("a (2).txt"));
        assert_eq!(windows_unique_name("x.y", true, |n| n != "x.y").as_deref(), Some("x.y (2)"));
        assert_eq!(windows_unique_name("z", false, |_| false), None);
    }

    #[test]
    fn names_are_checked_with_files_messages() {
        // Windows' rules are a FAT, exFAT or NTFS folder's (filesystems.rs); a Linux folder's are Linux's
        let linux = std::env::temp_dir();
        assert_eq!(check_name("a:b", Some(&linux)), Ok(()));
        assert_eq!(check_name("CON", Some(&linux)), Ok(()));
        assert_eq!(check_name("a/b", Some(&linux)).unwrap_err().message, MSG_RESTRICTED_LINUX);
        assert_eq!(check_name("  ", Some(&linux)).unwrap_err().kind, ErrorKind::InvalidName);
        assert_eq!(check_name("..", None).unwrap_err().kind, ErrorKind::InvalidName);
        assert!(check_name("report.txt", None).is_ok());
    }

    #[test]
    fn errors_say_what_windows_says() {
        let full = OpError::from_io(&io::Error::from(io::ErrorKind::StorageFull), "a", "USB Drive");
        assert_eq!(full.message, "There is not enough space on USB Drive.");
        assert!(full.is_fatal());
        // a pulled stick, a FUSE program that ended, a lost server
        for code in [Errno::IO, Errno::NODEV, Errno::NOTCONN, Errno::CONNABORTED, Errno::STALE, Errno::HOSTDOWN] {
            let pulled = OpError::from_io(&code.into(), "a", "USB Drive");
            assert_eq!(pulled.kind, ErrorKind::Unavailable, "{code:?}");
        }
        let gone = OpError::from_io(&io::Error::from(io::ErrorKind::NotFound), "a", "d");
        assert!(!gone.is_fatal());
    }

    #[test]
    fn a_cancel_is_seen_by_gio_too() {
        let cancel = Cancel::new();
        let other = cancel.clone();
        other.cancel();
        assert!(cancel.is_cancelled());
        assert!(cancel.cancellable().is_cancelled());
    }
}
