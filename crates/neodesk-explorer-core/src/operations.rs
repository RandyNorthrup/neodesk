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
//!
//! Every rename, move, copy, delete and restore carries the items' Hidden attribute here, as Windows keeps it with
//! the file ([`crate::hidden`], decision Q12): [`execute`] reads each item's before it is touched and gives it to the
//! item where it went (and each folder's contents theirs), and [`rename`] takes it to the new name.

use std::cell::OnceCell;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gio::prelude::*;
use rustix::io::Errno;

use crate::copy::{self, CopyError};
use crate::hidden::{self, Carried, HiddenItems};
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
/// Next sequence number for temporary names used during two-step case-only renames.
static RENAME_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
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
/// How the URI of a local item starts (GIO writes every local path so).
const LOCAL_URI: &str = "file:///";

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
const MSG_CANCELLED: &str = "The operation was canceled";
/// The emulated Hidden attribute (decision Q12) could not go with an item: Windows has no such message (its attribute
/// cannot be parted from the file).
const MSG_HIDDEN_NOT_KEPT: &str = "its Hidden attribute could not be kept";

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
        name: name.to_owned(),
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
    let what = file.basename().map_or_default(|b| b.to_string_lossy().into_owned());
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

fn target_of(
    request: &Request,
    index: usize,
    source: &Location,
    name: &str,
    cancel: &Cancel,
) -> Result<Location, OpError> {
    if let Some(target) = request.targets.get(index) {
        return Ok(target.clone());
    }
    if request.operation == Operation::Restore {
        return trash::original_location(source, cancel);
    }
    match &request.destination {
        Some(folder) => Ok(folder.child(name)),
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
    let empty_local_dest = request.operation == Operation::Copy
        && request.targets.is_empty()
        && request
            .destination
            .as_ref()
            .and_then(Location::path)
            .is_some_and(|p| fs::read_dir(&p).is_ok_and(|mut it| it.next().is_none()));
    let mut entries = Vec::with_capacity(request.sources.len());
    let mut conflicts = Vec::new();
    let (mut total_bytes, mut total_items) = (0, 0);
    for (index, source) in request.sources.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(OpError::cancelled());
        }
        let what = source.name();
        let (source_info, kind) = facts(source, &what, cancel)?;
        let target = if transfers { Some(target_of(&request, index, source, &what, cancel)?) } else { None };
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
            let same_place = !empty_local_dest && source.is_same(target);
            if !same_place && source_info.is_dir && target.is_within(source) {
                return Err(OpError::new(ErrorKind::IntoItself, MSG_SUBFOLDER));
            }
            if same_place && request.operation != Operation::Copy {
                continue; // moved to where it is: nothing to do
            }
            entry.same_place = same_place;
            if !empty_local_dest
                && !same_place
                && let Ok((target_info, _)) = facts(target, &target.name(), cancel)
            {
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
    /// Destination/source location queried lazily for its mount display name only if a failure occurs
    /// (avoiding cold GLib/GIO/GVfs mount-table initialization on fast local copies).
    drive_location: Option<&'a Location>,
    /// Pre-captured folder name in case a removable drive disappears before `drive()` is resolved.
    drive_fallback: String,
    drive_cache: OnceCell<String>,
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
    /// Folders whose contents are all handed over, in the order they end, whether each was made by the copy, and the
    /// items copied into it with their Hidden attribute: they take the attribute, and the folder its times and
    /// permissions, once the contents are there.
    folders: Vec<(PathBuf, PathBuf, bool, Vec<Carried>)>,
}

impl Job<'_> {
    /// `location` failed, and the job goes on.
    fn fail(&mut self, location: Location, err: OpError) {
        if err.kind == ErrorKind::TooLarge {
            self.too_large.push(location.clone());
        }
        self.failures.push((location, err.message));
    }

    fn drive(&self) -> &str {
        self.drive_cache.get_or_init(|| {
            let Some(location) = self.drive_location else {
                return String::new();
            };
            if let Ok(mount) = location.file().find_enclosing_mount(gio::Cancellable::NONE) {
                return mount.name().to_string();
            }
            if !self.drive_fallback.is_empty() {
                return self.drive_fallback.clone();
            }
            drive_name(location)
        })
    }

    fn fault_io(&self, err: &io::Error, path: &Path) -> Fault {
        let error = OpError::from_io(err, &name_of(path), self.drive());
        if error.is_fatal() || self.destination_gone() {
            return Fault::Stop(if error.is_fatal() { error } else { self.gone() });
        }
        Fault::Item(error)
    }

    fn fault_gio(&self, err: &glib::Error, file: &gio::File) -> Fault {
        let what = file.basename().map_or_default(|b| b.to_string_lossy().into_owned());
        let error = OpError::from_gio(err, &what, self.drive());
        if error.is_fatal() || self.destination_gone() { Fault::Stop(error) } else { Fault::Item(error) }
    }

    fn destination_gone(&self) -> bool {
        self.into.as_deref().is_some_and(|folder| !folder.exists())
    }

    fn gone(&self) -> OpError {
        OpError::new(ErrorKind::Unavailable, format!("{} is no longer available.", self.drive()))
    }

    fn stop_if_cancelled(&self) -> Result<(), Fault> {
        if self.cancel.is_cancelled() { Err(Fault::Stop(OpError::cancelled())) } else { Ok(()) }
    }

    /// Hand a file to the workers.
    fn submit(&mut self, work: Work) -> Result<(), Fault> {
        let said = self.pool.as_mut().map_or_default(|pool| pool.submit(work));
        self.hear(said);
        if self.stopped.is_some() { self.settle() } else { Ok(()) }
    }

    /// Wait for everything handed to the workers.
    fn settle(&mut self) -> Result<(), Fault> {
        let said = self.pool.as_mut().map_or_default(Pool::flush);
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
        for (source, target, made, carried) in folders {
            // before the folder takes its times and permissions: its list may be written
            self.carry_contents(&target, carried);
            copy::finish_folder(&source, &target, made).map_err(|e| self.fault_io(&e, &target))?;
        }
        Ok(())
    }

    /// Give the items copied or moved into `folder` the Hidden attribute they had (those that are there: an item that
    /// failed is not); a failure is recorded against the folder.
    fn carry_contents(&mut self, folder: &Path, carried: Vec<Carried>) {
        if !carried.iter().any(|c| c.hidden) && fs::symlink_metadata(folder.join(hidden::HIDDEN_LIST)).is_err() {
            return; // nothing to give, no list to correct
        }
        let arrived: Vec<Carried> =
            carried.into_iter().filter(|c| fs::symlink_metadata(folder.join(&c.name)).is_ok()).collect();
        if let Err(err) = hidden::carry_into(folder, &arrived, &[]) {
            self.fail(Location::from_path(folder), hidden_not_kept(&name_of(folder), &err));
        }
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
            let here = HiddenItems::of(source);
            let mut carried = Vec::new();
            for child in children {
                let child = child.map_err(|e| self.fault_io(&e, source))?;
                let from = child.path();
                let name = child.file_name();
                if name == hidden::HIDDEN_LIST {
                    // The list is the attribute's store, carried item by item (never copied over the destination's
                    // own); counted as done, as it was counted in the plan.
                    self.reporter.bytes(child.metadata().map_or(0, |m| m.len()));
                    self.reporter.item();
                    continue;
                }
                let child_kind = child.file_type().map_err(|e| self.fault_io(&e, &from))?;
                let to = target.join(&name);
                let keeps_own = child_kind.is_dir()
                    && inside == Depth::Inside
                    && fs::symlink_metadata(&to).is_ok_and(|m| m.is_dir());
                let hidden = !here.hides_nothing() && here.hides(&from);
                match self.copy_kind(&from, &to, child_kind, merge, inside) {
                    Ok(()) => carried.push(Carried { name: name.to_string_lossy().into_owned(), hidden, keeps_own }),
                    Err(Fault::Item(err)) => self.fail(Location::from_path(&from), err),
                    Err(stop) => return Err(stop),
                }
            }
            self.folders.push((source.to_owned(), target.to_owned(), existing.is_none(), carried));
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
            // Owned read-only directories (e.g., Go module / Cargo / Wine caches with 0555 permissions)
            // prevent unlinking children until owner write+exec is restored; non-owned dirs remain untouched
            // and fail cleanly with PermissionDenied (`H239`).
            if metadata.permissions().readonly() {
                use std::os::unix::fs::PermissionsExt;
                let mode = metadata.permissions().mode();
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700));
            }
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
    let drive_location =
        plan.request.destination.as_ref().or(plan.request.targets.first()).or(plan.request.sources.first());
    let drive_fallback = drive_location
        .filter(|loc| loc.path().is_some_and(|p| p.exists()))
        .map(Location::name)
        .filter(|name| !name.is_empty() && name != "/")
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
        drive_location,
        drive_fallback,
        drive_cache: OnceCell::new(),
        into: None,
        counting_deletes: true,
        pool: (copies && total_items >= MANY_ITEMS).then(|| Pool::new(cancel)),
        stopped: None,
        copied: Vec::with_capacity(if copies { plan.entries.len() } else { 0 }),
        folders: Vec::new(),
    };
    let mut done: Vec<(usize, Location, Location)> = Vec::with_capacity(plan.entries.len());
    let mut not_trashable = Vec::new();
    let mut status = Status::Finished;
    // Each item's Hidden attribute as it was before it was touched, and whether it is a folder merged into one that
    // was there: it goes where the item goes (decision Q12, crate::hidden).
    let mut carried = vec![(false, false); plan.entries.len()];
    let mut lists = None;
    for (index, entry) in plan.entries.iter().enumerate() {
        let answer = resolution(entry);
        if answer == Some(Resolution::Skip) {
            continue;
        }
        if cancel.is_cancelled() {
            status = Status::Cancelled;
            break;
        }
        let keeps_own = entry.kind == Kind::Folder && answer == Some(Resolution::Replace);
        carried[index] = (hidden_before(&mut job, plan.request.operation, entry, &mut lists), keeps_own);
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
    let each: Vec<(&Location, &Location, bool, bool)> =
        done.iter().map(|(index, source, target)| (source, target, carried[*index].0, carried[*index].1)).collect();
    carry_hidden(&mut job, plan.request.operation, &each);
    let was_hidden: Vec<bool> = done.iter().map(|(index, _, _)| carried[*index].0).collect();
    let mut done: Vec<(Location, Location)> = done.into_iter().map(|(_, source, target)| (source, target)).collect();
    let undo = record_of(plan.request.operation, &mut done, cancel);
    if plan.request.operation == Operation::Trash {
        // found in the bin only now: each hidden item's .trashinfo says so, for its restore
        for ((_, place), _) in done.iter().zip(&was_hidden).filter(|(_, hidden)| **hidden) {
            if place.scheme() == trash::SCHEME
                && let Err(err) = trash::mark_hidden(place, cancel)
            {
                job.fail(place.clone(), hidden_not_kept(&place.name(), &err));
            }
        }
    }
    Outcome { status, done, failures: job.failures, not_trashable, too_large: job.too_large, undo }
}

/// What a failure to carry the Hidden attribute of `name` says.
fn hidden_not_kept(name: &str, err: &io::Error) -> OpError {
    OpError { io: Some(err.kind()), ..OpError::new(ErrorKind::Other, format!("{name}: {MSG_HIDDEN_NOT_KEPT} ({err})")) }
}

/// The URI of the folder a local item is in (`file:///a/b` for `file:///a/b/c.txt`), taken from its own URI without
/// decoding it: items are grouped by folder at the cost of a comparison of two strings each. None for an item that
/// is not a local file (it has no Hidden attribute) or a root.
fn folder_uri(location: &Location) -> Option<&str> {
    let uri = location.uri();
    let path = uri.strip_prefix(LOCAL_URI)?;
    match path.rsplit_once('/') {
        Some(_) => uri.rsplit_once('/').map(|(folder, _)| folder),
        None if path.is_empty() => None, // the root
        None => Some(LOCAL_URI),         // an item of the root
    }
}

/// The folder an operation's items come from, read once while they share it: its URI, and what hides its items.
type SourceFolder = Option<(String, Result<HiddenItems, String>)>;

/// Whether the source of `entry` has the Hidden attribute, read before the operation touches it: a Recycle Bin item
/// by its `.trashinfo`, a local item where its drive or its folder's list keeps it (each folder read once, kept in
/// `folder` while the items share it); anything else has none. A list or a mark that cannot be read is recorded as a
/// failure, and the item is handled as not hidden.
fn hidden_before(job: &mut Job, operation: Operation, entry: &Planned, folder: &mut SourceFolder) -> bool {
    let read = if operation == Operation::Restore {
        trash::was_hidden(&entry.source, job.cancel).map_err(|err| err.to_string())
    } else if let Some(parent) = folder_uri(&entry.source) {
        if folder.as_ref().is_none_or(|(read, _)| read != parent) {
            let items = match Location(parent.to_owned()).path() {
                Some(path) => HiddenItems::read(&path).map_err(|err| err.to_string()),
                None => Ok(HiddenItems::default()),
            };
            *folder = Some((parent.to_owned(), items));
        }
        match folder.as_ref().map(|(_, items)| items) {
            Some(Ok(items)) if items.hides_nothing() => Ok(false), // nothing to ask of each item
            Some(Ok(items)) => Ok(entry.source.path().is_some_and(|path| items.hides(&path))),
            Some(Err(err)) => Err(err.clone()),
            None => Ok(false),
        }
    } else {
        Ok(false)
    };
    read.unwrap_or_else(|err| {
        let message = format!("{}: {MSG_HIDDEN_NOT_KEPT} ({err})", entry.source.name());
        job.fail(entry.source.clone(), OpError::new(ErrorKind::Other, message));
        false
    })
}

/// The items of one folder an operation touched: those that arrived in it (where, with their attribute and whether
/// they keep their own), and those that left it.
#[derive(Default)]
struct FolderDone<'a> {
    arrived: Vec<(&'a Location, bool, bool)>,
    left: Vec<&'a Location>,
}

/// The items done in the folder at `uri` (a selection's items share their folders: the last one is looked at first).
fn group<'a, 'b>(folders: &'b mut Vec<(&'a str, FolderDone<'a>)>, uri: &'a str) -> &'b mut FolderDone<'a> {
    let index = folders.iter().rposition(|(known, _)| *known == uri).unwrap_or_else(|| {
        folders.push((uri, FolderDone::default()));
        folders.len() - 1
    });
    &mut folders[index].1
}

/// Carry the Hidden attribute of each item done, `(source, where it went, hidden, keeps_own)` (decision Q12; Windows
/// keeps it with the file): a move takes it from the folder it left to where it went, a copy or a restore gives it to
/// the new item, a delete leaves no entry behind. Only local items have the attribute. Each folder's list is read and
/// written once, whatever the number of items; a folder with no list that receives nothing hidden is not touched.
fn carry_hidden(job: &mut Job, operation: Operation, done: &[(&Location, &Location, bool, bool)]) {
    let arrives = matches!(operation, Operation::Copy | Operation::Move | Operation::Restore);
    let leaves = matches!(operation, Operation::Move | Operation::Trash | Operation::DeletePermanently);
    let mut folders: Vec<(&str, FolderDone)> = Vec::new();
    for &(source, target, hidden, keeps_own) in done {
        if leaves && let Some(uri) = folder_uri(source) {
            group(&mut folders, uri).left.push(source);
        }
        if arrives && let Some(uri) = folder_uri(target) {
            group(&mut folders, uri).arrived.push((target, hidden, keeps_own));
        }
    }
    for (uri, items) in folders {
        let Some(folder) = Location(uri.to_owned()).path() else { continue };
        let brings_hidden = items.arrived.iter().any(|(_, hidden, _)| *hidden);
        if !brings_hidden && fs::symlink_metadata(folder.join(hidden::HIDDEN_LIST)).is_err() {
            continue; // nothing to give, no list to correct
        }
        let carried: Vec<Carried> = items
            .arrived
            .iter()
            .map(|(target, hidden, keeps_own)| Carried { name: target.name(), hidden: *hidden, keeps_own: *keeps_own })
            .collect();
        let gone: Vec<String> = items.left.iter().map(|source| source.name()).collect();
        if let Err(err) = hidden::carry_into(&folder, &carried, &gone) {
            job.fail(Location::from_path(&folder), hidden_not_kept(&name_of(&folder), &err));
        }
    }
}

/// Hand a file that nothing is in the way of to the workers (it is recorded once it is copied).
fn hand_over(job: &mut Job, entry: &Planned, index: usize) -> Result<Option<Location>, Fault> {
    let (Some(source), Some(target)) = (entry.source.path(), entry.target.as_ref().and_then(Location::path)) else {
        return transfer(job, entry, None, false);
    };
    if job.into.as_deref() != target.parent() {
        job.into = target.parent().map(Path::to_owned);
    }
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
            let here = HiddenItems::of(&from);
            let mut carried = Vec::new();
            let failed_before = job.failures.len();
            for child in fs::read_dir(&from).map_err(|e| job.fault_io(&e, &from))? {
                let child = child.map_err(|e| job.fault_io(&e, &from))?;
                let name = child.file_name();
                if name == hidden::HIDDEN_LIST {
                    continue; // the attribute's store: carried item by item, never moved over the destination's own
                }
                let into = to.join(&name);
                let keeps_own = child.file_type().is_ok_and(|t| t.is_dir())
                    && fs::symlink_metadata(&into).is_ok_and(|m| m.is_dir());
                let hidden = !here.hides_nothing() && here.hides(&child.path());
                let (a, b) = (Location::from_path(&child.path()), Location::from_path(&into));
                match rename_into_place(job, &a, &b, true) {
                    Ok(()) => carried.push(Carried { name: name.to_string_lossy().into_owned(), hidden, keeps_own }),
                    Err(Fault::Item(err)) => job.fail(a, err),
                    Err(stop) => return Err(stop),
                }
            }
            job.carry_contents(&to, carried);
            if job.failures.len() == failed_before {
                // every item is across, and its attribute with it: the emptied folder's list goes with the folder
                match fs::remove_file(from.join(hidden::HIDDEN_LIST)) {
                    Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(job.fault_io(&err, &from)),
                    _ => {}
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
        Err(err) if err.matches(gio::IOErrorEnum::NotSupported) || err.matches(gio::IOErrorEnum::NoSpace) => {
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

/// Whether the filenames of `a` and `b` match when lowercased (Unicode case-folding).
fn differ_only_in_case(a: &Path, b: &Path) -> bool {
    let lower = |path: &Path| path.file_name().and_then(OsStr::to_str).map(str::to_lowercase);
    lower(a).is_some_and(|la| lower(b) == Some(la))
}

/// Whether `src` and `dst` in the same parent folder refer to the exact same directory entry via
/// case-insensitive lookup (e.g. `a.txt` and `A.TXT` on FAT32/exFAT/casefold ext4, or non-ASCII
/// FAT UTF-8 renames like `Äpfel.txt` → `äpfel.txt` where `lstat` returns `NotFound` yet `rename`
/// fails with `EEXIST` due to the entry's own short 8.3 name), rather than two distinct directory
/// entries (including two hard links in the same folder on a case-sensitive filesystem).
fn is_same_local_entry(src: &Path, dst: &Path) -> bool {
    let (Some(src_parent), Some(dst_parent), Some(dst_name)) = (src.parent(), dst.parent(), dst.file_name()) else {
        return false;
    };
    if src_parent != dst_parent || src.file_name() == Some(dst_name) {
        return false;
    }
    let Ok(s) = fs::symlink_metadata(src) else {
        return false;
    };
    match fs::symlink_metadata(dst) {
        Ok(d) if s.dev() == d.dev() && s.ino() == d.ino() => {}
        // With UTF-8 names Linux vfat ignores case for ASCII only (`äpfel.txt` is not found via
        // `lstat` when `Äpfel.txt` exists), yet refuses the rename with `EEXIST` because the
        // entry's own 8.3 short name collides. If a different file owns that short name, step 2 of
        // the two-step rename fails with `Exists` and rolls back cleanly.
        Err(err) if err.kind() == io::ErrorKind::NotFound && differ_only_in_case(src, dst) => {}
        _ => return false,
    }
    // If `dst_name` literally exists in `src_parent`, it is a separate directory entry (for
    // example, a second hard link on a case-sensitive filesystem) and must not be replaced.
    match fs::read_dir(src_parent) {
        Ok(entries) => {
            for entry in entries {
                let Ok(entry) = entry else {
                    return false;
                };
                if entry.file_name() == dst_name {
                    return false;
                }
            }
            true
        }
        // Parent is searchable (+x) but not readable (+r): fall back to refusing multi-link
        // non-directories so hard links cannot be conflated.
        Err(_) => s.is_dir() || s.nlink() == 1,
    }
}

fn is_same_entry_for_rename(src: &Location, dst: &Location) -> bool {
    let (Some(src_path), Some(dst_path)) = (src.path(), dst.path()) else {
        return false;
    };
    is_same_local_entry(&src_path, &dst_path)
}

fn pick_temp_rename_name(parent: &Path) -> Option<String> {
    let pid = std::process::id();
    for _ in 0..UNIQUE_ATTEMPTS {
        let seq = RENAME_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = format!(".nd-ren-{pid}-{seq}");
        if let Err(err) = fs::symlink_metadata(parent.join(&candidate))
            && err.kind() == io::ErrorKind::NotFound
        {
            return Some(candidate);
        }
    }
    None
}

/// Rename `file` to `new_name`, falling back to a two-step rename through a temporary name when
/// the filesystem is case-insensitive and `new_name` resolves to the exact same directory entry
/// (e.g. `a.txt` → `A.TXT` on FAT32/exFAT, where `g_local_file_set_display_name` sees the target
/// path as existing and fails with `G_IO_ERROR_EXISTS`).
fn set_display_name_case_aware(file: &gio::File, new_name: &str) -> Result<gio::File, glib::Error> {
    match file.set_display_name(new_name, gio::Cancellable::NONE) {
        Ok(renamed) => Ok(renamed),
        Err(err) if err.matches(gio::IOErrorEnum::Exists) => {
            let Some(src_path) = file.path() else {
                return Err(err);
            };
            let Some(parent) = src_path.parent() else {
                return Err(err);
            };
            let dst_path = parent.join(new_name);
            if !is_same_local_entry(&src_path, &dst_path) {
                return Err(err);
            }
            let Some(temp_name) = pick_temp_rename_name(parent) else {
                return Err(err);
            };
            let mid_file = file.set_display_name(&temp_name, gio::Cancellable::NONE)?;
            match mid_file.set_display_name(new_name, gio::Cancellable::NONE) {
                Ok(renamed) => Ok(renamed),
                Err(step2_err) => {
                    let mid_path = mid_file.path().unwrap_or_else(|| parent.join(&temp_name));
                    if fs::symlink_metadata(&src_path).is_err() {
                        let _ = fs::rename(&mid_path, &src_path);
                    }
                    Err(step2_err)
                }
            }
        }
        Err(err) => Err(err),
    }
}

/// Rename `location` to `new_name` in its folder (F2). A taken name is refused, as Files refuses it.
///
/// # Errors
/// The name is not allowed or taken, the item is gone, or the filesystem refused.
pub fn rename(location: &Location, new_name: &str) -> Result<(Location, Record), OpError> {
    check_name(new_name, location.parent().and_then(|folder| folder.path()).as_deref())?;
    let what = location.name();
    // The Hidden attribute goes with the name (decision Q12): read before, carried after.
    let hidden = match location.path() {
        Some(path) if fs::symlink_metadata(&path).is_ok() => {
            Some(hidden::is_hidden(&path).map_err(|err| hidden_not_kept(&what, &err))?)
        }
        _ => None, // not local, or gone: the rename says so
    };
    let renamed = set_display_name_case_aware(&location.file(), new_name).map_err(|err| {
        if err.matches(gio::IOErrorEnum::NotFound) {
            OpError { gio: Some(gio::IOErrorEnum::NotFound), ..OpError::new(ErrorKind::NotFound, MSG_RENAME_GONE) }
        } else {
            OpError::from_gio(&err, &what, &what)
        }
    })?;
    let to = Location(renamed.uri().to_string());
    if let (Some(hidden), Some(from), Some(path)) = (hidden, location.path(), to.path())
        && let Err(err) = hidden::moved(&from, &path, hidden, false)
    {
        // The name and its attribute stay together: the item takes its old name back.
        let mut error = hidden_not_kept(&what, &err);
        let old = from.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        if let Err(back) = set_display_name_case_aware(&renamed, &old) {
            error.message = format!("{}; it keeps the name {new_name} ({back})", error.message);
        }
        return Err(error);
    }
    Ok((to.clone(), Record::Rename { from: location.clone(), to }))
}

/// Rename a `.desktop` app/link shortcut by updating its `[Desktop Entry]` `Name=` value in place (and any active
/// locale's `Name[lang]=` key), preserving its `.desktop` extension, `Exec=`, `Icon=`, and executable permissions so
/// the launcher still works afterward (`#169`). If the file is a symlink to a read-only system `.desktop` entry, it is
/// atomically materialized into a writable local copy with the new `Name=`. Falls back to a regular filename rename
/// keeping the `.desktop` suffix when the file has no `[Desktop Entry]` group.
///
/// # Errors
/// The new name is blank/invalid, the item is gone, or the filesystem refused the write.
pub fn rename_desktop_shortcut(
    location: &Location,
    new_display_name: &str,
) -> Result<(Location, Option<Record>), OpError> {
    let trimmed = new_display_name.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\r', '\n']) {
        return Err(OpError::new(ErrorKind::InvalidName, "The specified shortcut name is invalid."));
    }
    let Some(path) = location.path() else {
        let target = ensure_desktop_suffix(trimmed);
        return rename(location, &target).map(|(loc, rec)| (loc, Some(rec)));
    };
    let what = location.name();
    let kf = glib::KeyFile::new();
    let flags = glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS;
    if kf.load_from_file(&path, flags).is_ok() && kf.has_group("Desktop Entry") {
        kf.set_string("Desktop Entry", "Name", trimmed);
        for lang in glib::language_names() {
            let lang_str = lang.as_str();
            let loc_key = format!("Name[{lang_str}]");
            if kf.has_key("Desktop Entry", &loc_key).unwrap_or(false) {
                kf.set_locale_string("Desktop Entry", "Name", lang_str, trimmed);
            }
        }
        let data = kf.to_data();
        let mode = fs::metadata(&path).map_or(0o755, |m| m.permissions().mode() | 0o600);
        let parent =
            path.parent().ok_or_else(|| OpError::new(ErrorKind::InvalidRequest, "Shortcut has no parent folder"))?;
        let base = path.file_name().map_or_else(|| "shortcut.desktop".to_owned(), |n| n.to_string_lossy().into_owned());
        let tmp = parent.join(format!(".{base}.neodesk-rename-{}", std::process::id()));
        fs::write(&tmp, data.as_bytes()).map_err(|err| OpError::from_io(&err, &what, &what))?;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(mode));
        if let Err(err) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(OpError::from_io(&err, &what, &what));
        }
        return Ok((location.clone(), None));
    }
    let target = ensure_desktop_suffix(trimmed);
    rename(location, &target).map(|(loc, rec)| (loc, Some(rec)))
}

fn ensure_desktop_suffix(name: &str) -> String {
    if name.to_ascii_lowercase().ends_with(".desktop") { name.to_owned() } else { format!("{name}.desktop") }
}

/// Rename `location` to `name`, or to Windows' free form of it ("name (2)") when taken (undo and redo of a rename
/// use this: `NameCollisionOption.GenerateUniqueName`).
///
/// # Errors
/// The item is gone, or the filesystem refused.
pub fn rename_unique(location: &Location, name: &str) -> Result<(Location, Record), OpError> {
    let folder = location.parent().ok_or_else(|| OpError::new(ErrorKind::InvalidRequest, "no folder"))?;
    let is_dir = location.path().is_some_and(|p| p.is_dir());
    let taken = |candidate: &str| {
        let target = folder.child(candidate);
        target.file().query_exists(gio::Cancellable::NONE) && !is_same_entry_for_rename(location, &target)
    };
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
        assert_eq!(windows_unique_name("v1.2.3", true, |n| n != "v1.2.3").as_deref(), Some("v1.2.3 (2)"));
        let archives = ["logs.tar.zst", "logs.tar (2).zst"];
        assert_eq!(
            windows_unique_name("logs.tar.zst", false, |n| !archives.contains(&n)).as_deref(),
            Some("logs.tar (3).zst")
        );
        assert_eq!(
            windows_unique_name("naïve 日本.md", false, |n| n != "naïve 日本.md").as_deref(),
            Some("naïve 日本 (2).md")
        );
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
    fn a_move_copied_to_another_drive_takes_the_hidden_attribute_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
        let docs = src.join("docs");
        fs::create_dir_all(&docs).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(docs.join("a.txt"), b"a").unwrap();
        fs::write(docs.join("secret.txt"), b"s").unwrap();
        fs::write(docs.join(hidden::HIDDEN_LIST), "secret.txt\n").unwrap();
        fs::write(src.join(hidden::HIDDEN_LIST), "docs\nother\n").unwrap();
        let cancel = Cancel::new();
        let request = Request::new(Operation::Move, vec![Location::from_path(&docs)], Some(Location::from_path(&dst)));
        let mut plan = plan(request, &cancel).unwrap();
        // as if `dst` were on another drive: the tree is copied, then the source deleted
        let entry = &mut plan.entries[0];
        entry.rename = false;
        (entry.bytes, entry.items) = measure(&entry.source, &cancel).unwrap();
        (plan.total_bytes, plan.total_items) = (entry.bytes, entry.items);
        let outcome = execute(&plan, &[], &cancel, &|_| {});
        assert_eq!(outcome.status, Status::Finished);
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!docs.exists(), "copied, then deleted");
        assert_eq!(fs::read_to_string(dst.join(hidden::HIDDEN_LIST)).unwrap(), "docs\n", "hidden where it went");
        assert_eq!(fs::read_to_string(dst.join("docs").join(hidden::HIDDEN_LIST)).unwrap(), "secret.txt\n");
        assert_eq!(fs::read_to_string(src.join(hidden::HIDDEN_LIST)).unwrap(), "other\n", "no stale entry");
    }

    #[test]
    fn a_cancel_is_seen_by_gio_too() {
        let cancel = Cancel::new();
        let other = cancel.clone();
        other.cancel();
        assert!(cancel.is_cancelled());
        assert!(cancel.cancellable().is_cancelled());
    }

    #[test]
    fn shortcuts_rename_unique_new_folder_named_and_gio_helpers_work() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Location::from_path(dir.path());

        let (made_dir, _rec) = new_folder_named(&folder, "Projects").expect("new folder named");
        assert!(made_dir.path().unwrap().is_dir());
        let (made_dir2, _) = new_folder_named(&folder, "Projects").expect("unique duplicate folder");
        assert_eq!(made_dir2.name(), "Projects (2)");

        let file_path = dir.path().join("notes.txt");
        fs::write(&file_path, b"hello").unwrap();
        let file_loc = Location::from_path(&file_path);

        // make_shortcuts creates symlinks with Windows' unique naming on collision.
        let links1 = make_shortcuts(std::slice::from_ref(&file_loc), &folder).expect("shortcut 1");
        let links2 = make_shortcuts(std::slice::from_ref(&file_loc), &folder).expect("shortcut 2");
        assert_eq!(links1.len(), 1);
        assert_ne!(links1[0], links2[0]);
        assert!(fs::symlink_metadata(links1[0].path().unwrap()).unwrap().file_type().is_symlink());

        // rename_unique handles same-name no-op and collision suffixing.
        let (same, _) = rename_unique(&file_loc, "notes.txt").expect("same name");
        assert_eq!(same, file_loc);
        let taken = dir.path().join("doc.txt");
        fs::write(&taken, b"taken").unwrap();
        let (renamed, _) = rename_unique(&file_loc, "doc.txt").expect("rename unique");
        assert_eq!(renamed.name(), "doc (2).txt");

        // reserve & unreserve placeholder files and directories.
        let cancel = Cancel::new();
        let placeholder_file = reserve_copy_name(&folder, "doc.txt", false, &cancel).expect("reserve file");
        assert!(placeholder_file.path().unwrap().is_file());
        unreserve(&placeholder_file);
        assert!(!placeholder_file.path().unwrap().exists());

        let placeholder_dir = reserve_copy_name(&folder, "Projects", true, &cancel).expect("reserve dir");
        assert!(placeholder_dir.path().unwrap().is_dir());
        unreserve(&placeholder_dir);
        assert!(!placeholder_dir.path().unwrap().exists());

        // Exercise copy_gio & delete_gio directly on GIO files.
        let gio_src = dir.path().join("gio_src");
        fs::create_dir_all(gio_src.join("sub")).unwrap();
        fs::write(gio_src.join("sub/a.txt"), b"gio payload").unwrap();
        let gio_dst = dir.path().join("gio_dst");
        let mut job = Job {
            cancel: &cancel,
            reporter: Reporter {
                progress: Progress { done_bytes: 0, total_bytes: 11, done_items: 0, total_items: 1, current: None },
                last: None,
                callback: &|_| {},
            },
            failures: Vec::new(),
            too_large: Vec::new(),
            drive_location: None,
            drive_fallback: String::new(),
            drive_cache: OnceCell::new(),
            into: None,
            counting_deletes: true,
            pool: None,
            stopped: None,
            copied: Vec::new(),
            folders: Vec::new(),
        };
        assert!(job.copy_gio(&gio::File::for_path(&gio_src), &gio::File::for_path(&gio_dst), false).is_ok());
        assert_eq!(fs::read(gio_dst.join("sub/a.txt")).unwrap(), b"gio payload");
        let (gio_bytes, gio_items) = measure_gio(&gio::File::for_path(&gio_dst), &cancel).expect("measure_gio");
        assert_eq!((gio_bytes, gio_items), (11, 3));
        assert!(!has_user_xattrs(&Location::from_path(&gio_dst), &cancel));
        let info = info_of(&gio::File::for_path(gio_dst.join("sub/a.txt")), &cancel).expect("info_of");
        assert_eq!(item_info(&info, "fallback").size, 11);
        assert_ne!(drive_name(&Location::from_path(&gio_dst)), "");
        assert_ne!(drive_name(&Location::from_path(&dir.path().join("nonexistent/sub"))), "");
        assert!(job.delete_gio(&gio::File::for_path(&gio_dst)).is_ok());
        assert!(!gio_dst.exists());

        let touched = Touched::default();
        assert!(touched.is_empty());
        assert!(!touched.covers(&folder));
        let in_f = Touched::in_folder(&folder);
        assert!(in_f.covers(&folder));
        assert!(same_filesystem(&renamed, &folder.child("other.txt")));

        // Exercise restore() across None, Replace, and KeepBoth plus record_of() variants.
        let src_a = dir.path().join("bin_a.txt");
        let dst_dir = dir.path().join("restored_dir");
        fs::write(&src_a, b"first").unwrap();
        let entry_a = Planned {
            source: Location::from_path(&src_a),
            target: Some(Location::from_path(&dst_dir.join("restored.txt"))),
            kind: Kind::File,
            bytes: 5,
            items: 1,
            conflict: None,
            same_place: false,
            rename: false,
        };
        let out_a = restore(&mut job, &entry_a, None).ok().flatten().expect("restore None");
        assert_eq!(fs::read(out_a.path().unwrap()).unwrap(), b"first");

        let src_b = dir.path().join("bin_b.txt");
        fs::write(&src_b, b"second").unwrap();
        let entry_b = Planned { source: Location::from_path(&src_b), ..entry_a.clone() };
        let out_b = restore(&mut job, &entry_b, Some(Resolution::KeepBoth)).ok().flatten().expect("restore KeepBoth");
        assert_eq!(fs::read(out_b.path().unwrap()).unwrap(), b"second");

        let src_c = dir.path().join("bin_c.txt");
        fs::write(&src_c, b"third").unwrap();
        let entry_c = Planned { source: Location::from_path(&src_c), ..entry_a };
        let out_c = restore(&mut job, &entry_c, Some(Resolution::Replace)).ok().flatten().expect("restore Replace");
        assert_eq!(fs::read(out_c.path().unwrap()).unwrap(), b"third");

        let mut pairs = vec![(folder.child("a"), folder.child("b"))];
        assert!(matches!(record_of(Operation::Copy, &mut pairs, &cancel), Some(Record::Copy(_))));
        assert!(matches!(record_of(Operation::Move, &mut pairs, &cancel), Some(Record::Move(_))));
        assert!(matches!(record_of(Operation::Restore, &mut pairs, &cancel), Some(Record::Restore(_))));
        assert!(matches!(record_of(Operation::DeletePermanently, &mut pairs, &cancel), Some(Record::Delete(_))));
        assert!(record_of(Operation::Copy, &mut [], &cancel).is_none());
    }

    #[test]
    fn windows_unique_name_preserves_dotted_folders_archives_unicode_and_long_names() {
        let mut taken: std::collections::HashSet<String> = [
            "release.v2.0.final",
            "release.v2.0.final (2)",
            "snapshot.tar.zst",
            "snapshot.tar (2).zst",
            "café_档案.tar.xz",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        // Dotted folder keeps its entire dotted name as stem (never splits `.final` as extension).
        assert_eq!(
            windows_unique_name("release.v2.0.final", true, |c| !taken.contains(c)),
            Some("release.v2.0.final (3)".to_owned())
        );
        // Multi-extension archive keeps `.zst` suffix and increments cleanly from (2) -> (3).
        assert_eq!(
            windows_unique_name("snapshot.tar.zst", false, |c| !taken.contains(c)),
            Some("snapshot.tar (3).zst".to_owned())
        );
        // Unicode archive filename collision.
        assert_eq!(
            windows_unique_name("café_档案.tar.xz", false, |c| !taken.contains(c)),
            Some("café_档案.tar (2).xz".to_owned())
        );
        // Long filename collision-safe duplicate naming.
        let long_name = format!("{}.tar.zst", "x".repeat(200));
        taken.insert(long_name.clone());
        assert_eq!(
            windows_unique_name(&long_name, false, |c| !taken.contains(c)),
            Some(format!("{}.tar (2).zst", "x".repeat(200)))
        );
    }

    #[test]
    fn op_error_maps_all_io_and_gio_variants_and_gio_tree_copy_delete_round_trip() {
        // Exercise every OpError::from_io branch and fatal classification.
        let io_cases = [
            (io::Error::from(io::ErrorKind::NotFound), ErrorKind::NotFound, false),
            (io::Error::from(io::ErrorKind::AlreadyExists), ErrorKind::Exists, false),
            (io::Error::from(io::ErrorKind::StorageFull), ErrorKind::NoSpace, true),
            (io::Error::from(io::ErrorKind::QuotaExceeded), ErrorKind::NoSpace, true),
            (io::Error::from(io::ErrorKind::PermissionDenied), ErrorKind::PermissionDenied, false),
            (io::Error::from(io::ErrorKind::ReadOnlyFilesystem), ErrorKind::Unavailable, true),
            (io::Error::from(io::ErrorKind::Unsupported), ErrorKind::NotSupported, false),
            (io::Error::from(io::ErrorKind::Interrupted), ErrorKind::Cancelled, true),
            (io::Error::from_raw_os_error(EFBIG), ErrorKind::TooLarge, false),
            (io::Error::from_raw_os_error(Errno::NODEV.raw_os_error()), ErrorKind::Unavailable, true),
            (io::Error::other("custom"), ErrorKind::Other, false),
        ];
        for (err, expected_kind, fatal) in io_cases {
            let mapped = OpError::from_io(&err, "doc.txt", "USB");
            assert_eq!(mapped.kind, expected_kind);
            assert_eq!(mapped.is_fatal(), fatal);
            assert_ne!(mapped.to_string(), "");
        }

        // Exercise every OpError::from_gio branch including DBusError and transport loss.
        let gio_cases = [
            (glib::Error::new(gio::IOErrorEnum::NotFound, "nf"), ErrorKind::NotFound, false),
            (glib::Error::new(gio::IOErrorEnum::Exists, "ex"), ErrorKind::Exists, false),
            (glib::Error::new(gio::IOErrorEnum::NoSpace, "ns"), ErrorKind::NoSpace, true),
            (glib::Error::new(gio::IOErrorEnum::PermissionDenied, "pd"), ErrorKind::PermissionDenied, false),
            (glib::Error::new(gio::IOErrorEnum::ReadOnly, "ro"), ErrorKind::Unavailable, true),
            (glib::Error::new(gio::IOErrorEnum::NotSupported, "nsup"), ErrorKind::NotSupported, false),
            (glib::Error::new(gio::IOErrorEnum::Cancelled, "can"), ErrorKind::Cancelled, true),
            (glib::Error::new(gio::IOErrorEnum::NotMounted, "nm"), ErrorKind::Unavailable, true),
            (glib::Error::new(gio::IOErrorEnum::TimedOut, "to"), ErrorKind::Unavailable, true),
            (glib::Error::new(gio::IOErrorEnum::DbusError, "db"), ErrorKind::Unavailable, true),
            (glib::Error::new(gio::DBusError::Failed, "dbus"), ErrorKind::Unavailable, true),
            (glib::Error::new(gio::IOErrorEnum::Failed, "other"), ErrorKind::Other, false),
        ];
        for (err, expected_kind, fatal) in gio_cases {
            let mapped = OpError::from_gio(&err, "doc.txt", "Share");
            assert_eq!(mapped.kind, expected_kind);
            assert_eq!(mapped.is_fatal(), fatal);
        }

        // Exercise copy_gio conflict/merge, delete_local on a 0o555 read-only dir (H239), and cancel path.
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("gio_src");
        let sub = src_dir.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("hello.txt"), b"gio payload").unwrap();
        let dst_dir = dir.path().join("gio_dst");

        let cancel = Cancel::new();
        let mut job = Job {
            cancel: &cancel,
            reporter: Reporter {
                progress: Progress { done_bytes: 0, total_bytes: 11, done_items: 0, total_items: 2, current: None },
                last: None,
                callback: &|_| {},
            },
            failures: Vec::new(),
            too_large: Vec::new(),
            drive_location: None,
            drive_fallback: "Disk".to_owned(),
            drive_cache: OnceCell::new(),
            into: Some(dst_dir.clone()),
            counting_deletes: true,
            pool: None,
            stopped: None,
            copied: Vec::new(),
            folders: Vec::new(),
        };
        let g_src = gio::File::for_path(&src_dir);
        let g_dst = gio::File::for_path(&dst_dir);
        assert!(job.copy_gio(&g_src, &g_dst, false).is_ok());
        assert_eq!(fs::read(dst_dir.join("nested/hello.txt")).unwrap(), b"gio payload");
        // Copying again without merge returns Exists error.
        assert!(matches!(job.copy_gio(&g_src, &g_dst, false), Err(Fault::Item(e)) if e.kind == ErrorKind::Exists));
        // Copying with merge replaces existing files cleanly.
        assert!(job.copy_gio(&g_src, &g_dst, true).is_ok());
        assert!(job.delete_gio(&g_dst).is_ok());
        assert!(!dst_dir.exists());

        // Owned read-only 0o555 directory is deleted cleanly by delete_local (H239).
        let ro_dir = dir.path().join("readonly_cache");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::write(ro_dir.join("item.bin"), b"ro").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        assert!(job.delete_local(&ro_dir).is_ok());
        assert!(!ro_dir.exists());

        cancel.cancel();
        assert!(matches!(job.copy_gio(&g_src, &g_dst, false), Err(Fault::Stop(e)) if e.kind == ErrorKind::Cancelled));
    }

    #[test]
    fn case_only_rename_guards_refuse_hard_links_and_distinct_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let a_upper = dir.path().join("A.TXT");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"alpha").unwrap();
        fs::write(&b, b"beta").unwrap();

        // Identical path and distinct files are never treated as a case-folded alias.
        assert!(!is_same_local_entry(&a, &a));
        assert!(!is_same_local_entry(&a, &b));

        // Two hard links in the same folder share (dev, ino) but are separate directory entries:
        // renaming `a.txt` to `A.TXT` MUST fail with `Exists`, and `rename_unique` MUST pick a
        // suffixed name rather than clobbering the sibling link.
        fs::hard_link(&a, &a_upper).unwrap();
        assert!(!is_same_local_entry(&a, &a_upper));
        let a_loc = Location::from_path(&a);
        assert_eq!(rename(&a_loc, "A.TXT").unwrap_err().kind, ErrorKind::Exists);
        assert!(a.exists() && a_upper.exists());

        let (unique, _) = rename_unique(&a_loc, "A.TXT").unwrap();
        assert_eq!(unique.name(), "A (2).TXT");
        assert!(a_upper.exists(), "sibling hard link must stay intact");

        // Temporary name selection skips collisions and returns a FAT/exFAT-safe name.
        let temp1 = pick_temp_rename_name(dir.path()).expect("temp name 1");
        assert!(temp1.starts_with(".nd-ren-"));
        assert!(!names::contains_restricted_characters(&temp1, false));
        fs::write(dir.path().join(&temp1), b"").unwrap();
        let temp2 = pick_temp_rename_name(dir.path()).expect("temp name 2");
        assert_ne!(temp1, temp2);
    }

    #[test]
    fn case_only_rename_round_trips_on_case_insensitive_mount() {
        // When `NEODESK_CASE_INSENSITIVE_TEST_DIR` points to a real FAT32/exFAT/casefold mount
        // (e.g., loopback verification on bare metal), exercise file rename, folder rename,
        // hidden-attribute preservation, collision refusal, and Undo/Redo `rename_unique`.
        let Ok(root) = std::env::var("NEODESK_CASE_INSENSITIVE_TEST_DIR") else {
            return;
        };
        let work = PathBuf::from(root).join(format!("nd-ci-rename-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();

        let file = work.join("a.txt");
        let other = work.join("b.txt");
        fs::write(&file, b"hello-case").unwrap();
        fs::write(&other, b"other-file").unwrap();

        // File case-only rename `a.txt` -> `A.TXT` succeeds and updates directory entry case.
        let (renamed, _rec) = rename(&Location::from_path(&file), "A.TXT").expect("file case-only rename");
        assert_eq!(renamed.name(), "A.TXT");
        let listing = || -> Vec<String> {
            let mut names: Vec<String> =
                fs::read_dir(&work).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        assert!(listing().contains(&"A.TXT".to_owned()), "listing={:?}", listing());
        assert!(!listing().contains(&"a.txt".to_owned()), "listing={:?}", listing());
        assert_eq!(fs::read(work.join("A.TXT")).unwrap(), b"hello-case");

        // Renaming onto a distinct existing file (differing only in case from `b.txt`) still fails.
        assert_eq!(rename(&renamed, "B.TXT").unwrap_err().kind, ErrorKind::Exists);

        // Undo (`rename_unique`) restores exact `a.txt` (not `a (2).txt`) and Redo restores `A.TXT`.
        let (undone, _) = rename_unique(&renamed, "a.txt").expect("undo case-only rename");
        assert_eq!(undone.name(), "a.txt");
        assert!(listing().contains(&"a.txt".to_owned()), "listing={:?}", listing());
        let (redone, _) = rename_unique(&undone, "A.TXT").expect("redo case-only rename");
        assert_eq!(redone.name(), "A.TXT");
        assert!(listing().contains(&"A.TXT".to_owned()), "listing={:?}", listing());

        // `rename_unique` onto a distinct existing file still suffixes to `B (2).TXT`.
        let (suffixed, _) = rename_unique(&redone, "B.TXT").expect("rename_unique onto distinct B.TXT");
        assert_eq!(suffixed.name(), "B (2).TXT");

        // Hidden attribute survives a case-only rename.
        let secret = work.join("secret.txt");
        fs::write(&secret, b"top-secret").unwrap();
        hidden::set_hidden(&secret, true).expect("set hidden");
        assert!(hidden::is_hidden(&secret).unwrap());
        let (secret_upper, _) = rename(&Location::from_path(&secret), "SECRET.TXT").expect("hidden case-only rename");
        assert_eq!(secret_upper.name(), "SECRET.TXT");
        assert!(listing().contains(&"SECRET.TXT".to_owned()), "listing={:?}", listing());
        assert!(hidden::is_hidden(&work.join("SECRET.TXT")).unwrap(), "Hidden attribute preserved");

        // Folder case-only rename preserves children.
        let folder = work.join("sub");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside.txt"), b"nested").unwrap();
        let (folder_upper, _) = rename(&Location::from_path(&folder), "SUB").expect("folder case-only rename");
        assert_eq!(folder_upper.name(), "SUB");
        assert!(listing().contains(&"SUB".to_owned()), "listing={:?}", listing());
        assert_eq!(fs::read(work.join("SUB").join("inside.txt")).unwrap(), b"nested");

        // Non-ASCII case-only rename, Undo, and Redo on both FAT UTF-8 (short-name collision) and exFAT.
        for (lower_name, upper_name) in [("äpfel.txt", "Äpfel.txt"), ("öl und käse lang.txt", "Öl und Käse lang.txt")]
        {
            let lower_path = work.join(lower_name);
            fs::write(&lower_path, b"umlaut").unwrap();
            let (up, _) = rename(&Location::from_path(&lower_path), upper_name).expect("non-ASCII rename up");
            assert_eq!(up.name(), upper_name);
            assert!(listing().contains(&upper_name.to_owned()), "listing={:?}", listing());
            let (back, _) = rename_unique(&up, lower_name).expect("non-ASCII undo");
            assert_eq!(back.name(), lower_name);
            assert!(listing().contains(&lower_name.to_owned()), "listing={:?}", listing());
            let (again, _) = rename_unique(&back, upper_name).expect("non-ASCII redo");
            assert_eq!(again.name(), upper_name);
            assert!(listing().contains(&upper_name.to_owned()), "listing={:?}", listing());
            // Direct F2 rename starting from upper-case non-ASCII name -> lower-case.
            let (direct_down, _) = rename(&again, lower_name).expect("non-ASCII direct rename down");
            assert_eq!(direct_down.name(), lower_name);
            assert!(listing().contains(&lower_name.to_owned()), "listing={:?}", listing());
        }

        let _ = fs::remove_dir_all(&work);
    }
}
