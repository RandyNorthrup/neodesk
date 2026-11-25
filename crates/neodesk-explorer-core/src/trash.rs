// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Recycle Bin: the shared freedesktop trash, read through GIO's `trash:///` (`GVfs`), as every other program on
//! the desktop sees it (`gio trash --list`). Items keep their original place (`trash::orig-path`) and deletion time
//! (`trash::deletion-date`); restoring one is a move back there ([`crate::operations::Operation::Restore`]),
//! never File Explorer moving files out of `Trash/files` itself (reports/files-spike-trash-restore.md).

use gio::prelude::*;

use crate::location::Location;
use crate::operations::{Cancel, ErrorKind, OpError};

/// The Recycle Bin's root.
pub const ROOT: &str = "trash:///";
/// Its URI scheme.
pub const SCHEME: &str = "trash";
/// What is read about each item.
const ITEM_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::size,standard::type,\
                               standard::target-uri,trash::orig-path,trash::deletion-date";
const ITEM_COUNT: &str = "trash::item-count";
const NOFOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
const BIN: &str = "Recycle Bin";
/// What is said when the Recycle Bin cannot be read.
pub const MSG_UNAVAILABLE: &str = "The Recycle Bin is not available";

/// One item in the Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashItem {
    /// Its `trash:///` location.
    pub location: Location,
    /// Its name, as it was before it was deleted.
    pub name: String,
    /// Where it came from.
    pub original: Location,
    /// When it was deleted, as the `.trashinfo` file says (local time, `2026-11-23T17:15:30`).
    pub deleted: Option<String>,
    /// The same as Unix seconds.
    pub deleted_unix: Option<i64>,
    /// Its size in bytes (a folder's own entry).
    pub size: u64,
    /// Whether it is a folder.
    pub is_dir: bool,
    /// The file that holds it (in `Trash/files` or a drive's `.Trash-UID/files`).
    pub target: Option<Location>,
}

fn unavailable(err: &glib::Error) -> OpError {
    let mut error = OpError::from_gio(err, BIN, BIN);
    if matches!(error.kind, ErrorKind::NotSupported | ErrorKind::NotFound | ErrorKind::Other) {
        error.kind = ErrorKind::Unavailable;
        error.message = format!("{MSG_UNAVAILABLE} ({err})");
    }
    error
}

fn item_of(info: &gio::FileInfo) -> Option<TrashItem> {
    let original = info.attribute_byte_string("trash::orig-path")?;
    let deleted = info.attribute_string("trash::deletion-date").map(|d| d.to_string());
    let deleted_unix = deleted
        .as_deref()
        .and_then(|d| glib::DateTime::from_iso8601(d, Some(&glib::TimeZone::local())).ok().map(|t| t.to_unix()));
    Some(TrashItem {
        location: Location(gio::File::for_uri(ROOT).child(info.name()).uri().to_string()),
        name: info.display_name().to_string(),
        original: Location::from_path(std::path::Path::new(original.as_str())),
        deleted,
        deleted_unix,
        size: info.attribute_uint64("standard::size"),
        is_dir: info.file_type() == gio::FileType::Directory,
        target: info.attribute_string("standard::target-uri").map(|uri| Location(uri.to_string())),
    })
}

/// Every item in the Recycle Bin, from every drive's trash.
///
/// # Errors
/// The Recycle Bin cannot be read (`GVfs` is not running or failed: "The Recycle Bin is not available"), or cancelled.
pub fn list(cancel: &Cancel) -> Result<Vec<TrashItem>, OpError> {
    let root = gio::File::for_uri(ROOT);
    let children =
        root.enumerate_children(ITEM_ATTRIBUTES, NOFOLLOW, Some(cancel.cancellable())).map_err(|e| unavailable(&e))?;
    let mut items = Vec::new();
    while let Some(info) = children.next_file(Some(cancel.cancellable())).map_err(|e| unavailable(&e))? {
        items.extend(item_of(&info));
    }
    Ok(items)
}

/// How many items the Recycle Bin holds.
///
/// # Errors
/// The Recycle Bin cannot be read.
pub fn count(cancel: &Cancel) -> Result<u32, OpError> {
    let info = gio::File::for_uri(ROOT)
        .query_info(ITEM_COUNT, gio::FileQueryInfoFlags::NONE, Some(cancel.cancellable()))
        .map_err(|e| unavailable(&e))?;
    Ok(info.attribute_uint32(ITEM_COUNT))
}

/// Delete everything in the Recycle Bin for good; returns how many items were deleted.
///
/// # Errors
/// The Recycle Bin cannot be read, an item cannot be deleted, or cancelled (items deleted until then stay deleted).
pub fn empty(cancel: &Cancel) -> Result<usize, OpError> {
    let mut deleted = 0;
    for item in list(cancel)? {
        if cancel.is_cancelled() {
            return Err(OpError::from_gio(&glib::Error::new(gio::IOErrorEnum::Cancelled, "cancelled"), BIN, BIN));
        }
        item.location.file().delete(Some(cancel.cancellable())).map_err(|e| OpError::from_gio(&e, &item.name, BIN))?;
        deleted += 1;
    }
    Ok(deleted)
}

/// Where the Recycle Bin item at `location` came from.
///
/// # Errors
/// It is not a Recycle Bin item (any more), or the Recycle Bin cannot be read.
pub fn original_location(location: &Location, cancel: &Cancel) -> Result<Location, OpError> {
    let info = location
        .file()
        .query_info("trash::orig-path", NOFOLLOW, Some(cancel.cancellable()))
        .map_err(|e| OpError::from_gio(&e, &location.name(), BIN))?;
    info.attribute_byte_string("trash::orig-path")
        .map(|path| Location::from_path(std::path::Path::new(path.as_str())))
        .ok_or_else(|| {
            let err = glib::Error::new(gio::IOErrorEnum::NotFound, "not a Recycle Bin item");
            OpError::from_gio(&err, &location.name(), BIN)
        })
}

/// The Recycle Bin item each of `originals` (just deleted) became: the most recently deleted item from that place
/// that no earlier original claimed. Items not found are left out.
///
/// # Errors
/// The Recycle Bin cannot be read.
pub fn find_items(originals: &[Location], cancel: &Cancel) -> Result<Vec<(Location, Location)>, OpError> {
    let mut items = list(cancel)?;
    let mut found = Vec::with_capacity(originals.len());
    for original in originals {
        let best = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.original.file().equal(&original.file()))
            .max_by(|(_, a), (_, b)| a.deleted.cmp(&b.deleted))
            .map(|(index, _)| index);
        if let Some(index) = best {
            found.push((original.clone(), items.swap_remove(index).location));
        }
    }
    Ok(found)
}
