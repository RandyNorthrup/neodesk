// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Recycle Bin: the shared freedesktop trash, read through GIO's `trash:///` (`GVfs`), as every other program on
//! the desktop sees it (`gio trash --list`). Items keep their original place (`trash::orig-path`) and deletion time
//! (`trash::deletion-date`); restoring one is a move back there ([`crate::operations::Operation::Restore`]),
//! never File Explorer moving files out of `Trash/files` itself (reports/files-spike-trash-restore.md).
//!
//! An item with the Hidden attribute comes back hidden ([`mark_hidden`], [`was_hidden`]). Windows' Recycle Bin moves
//! the file itself into `$Recycle.Bin` on its own drive, attributes and all, and puts it back the same way. Where the
//! attribute is the real one (FAT, exFAT, NTFS) it stays on the file in that drive's `.Trash-UID` the same way; where
//! it is the folder's `.hidden` list, the item's name leaves that list when it is deleted ([`crate::hidden::forget`])
//! and its `.trashinfo` carries it instead, as [`HIDDEN_KEY`]. The trash specification allows that: "The
//! implementation MUST ignore any other lines in this file, except the first line (must be [Trash Info]) and these
//! two key/value pairs" (Path and `DeletionDate`; "This provides for future extension"), and an `X-` key is the
//! Desktop Entry format's extension key. Other programs ignore it, and restore the item without it.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::copy;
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
/// The `.trashinfo` key of an item deleted with the Hidden attribute (decision Q12).
pub const HIDDEN_KEY: &str = "X-NeoDesk-Hidden";
/// Its value.
const HIDDEN_VALUE: &str = "true";
/// A `.trashinfo` file's first line.
const INFO_HEADER: &str = "[Trash Info]";
/// The folder of a trash directory that holds the `.trashinfo` files, beside `files`.
const INFO_FOLDER: &str = "info";
const INFO_SUFFIX: &str = ".trashinfo";
const TARGET_URI: &str = "standard::target-uri";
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
        original: Location::from_path(Path::new(original.as_str())),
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
    info.attribute_byte_string("trash::orig-path").map(|path| Location::from_path(Path::new(path.as_str()))).ok_or_else(
        || {
            let err = glib::Error::new(gio::IOErrorEnum::NotFound, "not a Recycle Bin item");
            OpError::from_gio(&err, &location.name(), BIN)
        },
    )
}

/// The `.trashinfo` file of the item held at `held` (a trash directory's `files/NAME`): `info/NAME.trashinfo`.
fn info_path_of(held: &Path) -> Option<PathBuf> {
    let (Some(files), Some(name)) = (held.parent(), held.file_name()) else { return None };
    let mut info_name = OsString::from(name);
    info_name.push(INFO_SUFFIX);
    Some(files.parent()?.join(INFO_FOLDER).join(info_name))
}

/// The `.trashinfo` file of the Recycle Bin item at `item`, from where the bin says it holds the item.
fn info_file(item: &Location, cancel: &Cancel) -> io::Result<PathBuf> {
    let info = item.file().query_info(TARGET_URI, NOFOLLOW, Some(cancel.cancellable())).map_err(|e| copy::to_io(&e))?;
    info.attribute_string(TARGET_URI)
        .and_then(|uri| gio::File::for_uri(&uri).path())
        .and_then(|held| info_path_of(&held))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the Recycle Bin does not say where it holds the item"))
}

/// Whether the text of a `.trashinfo` file says its item had the Hidden attribute.
fn says_hidden(text: &str) -> bool {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .any(|(key, value)| key.trim() == HIDDEN_KEY && value.trim() == HIDDEN_VALUE)
}

/// What to add to the text of a `.trashinfo` file to say its item had the Hidden attribute; nothing when it says so.
///
/// # Errors
/// It is not a `.trashinfo` file (its first line is not `[Trash Info]`).
fn hidden_line(text: &str) -> io::Result<Option<String>> {
    if text.lines().next().map(str::trim_end) != Some(INFO_HEADER) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a .trashinfo file"));
    }
    if says_hidden(text) {
        return Ok(None);
    }
    let start = if text.ends_with('\n') { "" } else { "\n" };
    Ok(Some(format!("{start}{HIDDEN_KEY}={HIDDEN_VALUE}\n")))
}

/// Add the mark to the `.trashinfo` file at `path` (appended: the bin's back end sees the file change in place, not
/// go and come back).
fn mark_info(path: &Path) -> io::Result<()> {
    let Some(line) = hidden_line(&std::fs::read_to_string(path)?)? else { return Ok(()) };
    std::fs::OpenOptions::new().append(true).open(path)?.write_all(line.as_bytes())
}

/// Say in the `.trashinfo` of the Recycle Bin item at `item` that it had the Hidden attribute, so a restore brings it
/// back hidden.
///
/// # Errors
/// The bin does not say where it holds the item, or its `.trashinfo` cannot be read or written.
pub fn mark_hidden(item: &Location, cancel: &Cancel) -> io::Result<()> {
    mark_info(&info_file(item, cancel)?)
}

/// Whether the Recycle Bin item at `item` had the Hidden attribute when it was deleted ([`mark_hidden`]).
///
/// # Errors
/// The bin does not say where it holds the item, or its `.trashinfo` cannot be read.
pub fn was_hidden(item: &Location, cancel: &Cancel) -> io::Result<bool> {
    Ok(says_hidden(&std::fs::read_to_string(info_file(item, cancel)?)?))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_items_trashinfo_is_beside_its_files_folder() {
        assert_eq!(
            info_path_of(Path::new("/home/u/.local/share/Trash/files/notes.md")),
            Some(PathBuf::from("/home/u/.local/share/Trash/info/notes.md.trashinfo"))
        );
        assert_eq!(
            info_path_of(Path::new("/run/media/u/STICK/.Trash-1000/files/a.2")),
            Some(PathBuf::from("/run/media/u/STICK/.Trash-1000/info/a.2.trashinfo"))
        );
        assert_eq!(info_path_of(Path::new("/")), None);
    }

    #[test]
    fn the_hidden_mark_is_one_extension_line_added_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readme.md.trashinfo");
        let text = "[Trash Info]\nPath=/home/u/readme.md\nDeletionDate=2026-12-01T10:00:00\n";
        std::fs::write(&path, text).unwrap();
        assert!(!says_hidden(text));
        mark_info(&path).unwrap();
        mark_info(&path).unwrap();
        let marked = std::fs::read_to_string(&path).unwrap();
        assert_eq!(marked, format!("{text}X-NeoDesk-Hidden=true\n"), "Path and DeletionDate as they were; once");
        assert!(says_hidden(&marked));
        // a file without its last newline gets one first
        let short = "[Trash Info]\nPath=/a\nDeletionDate=2026-12-01T10:00:00";
        assert_eq!(hidden_line(short).unwrap().as_deref(), Some("\nX-NeoDesk-Hidden=true\n"));
        assert!(!says_hidden("[Trash Info]\nX-NeoDesk-Hidden=false\n"));
        assert!(!says_hidden("[Trash Info]\nPath=/X-NeoDesk-Hidden=true\n"), "a key, not a path that says it");
        std::fs::write(&path, "Path=/a\n").unwrap();
        assert!(mark_info(&path).is_err(), "not a .trashinfo file: left alone");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Path=/a\n");
        assert!(mark_info(&dir.path().join("gone.trashinfo")).is_err());
    }

    #[test]
    fn parses_trash_file_info_and_maps_unavailable_and_cancelled_errors() {
        let info = gio::FileInfo::new();
        assert!(item_of(&info).is_none());

        info.set_name("report.txt");
        info.set_display_name("report.txt");
        info.set_file_type(gio::FileType::Regular);
        info.set_attribute_uint64("standard::size", 4096);
        info.set_attribute_byte_string("trash::orig-path", "/home/u/Documents/report.txt");
        info.set_attribute_string("trash::deletion-date", "2026-12-20T14:30:00");
        info.set_attribute_string("standard::target-uri", "file:///home/u/.local/share/Trash/files/report.txt");

        let item = item_of(&info).expect("valid trash item");
        assert_eq!(item.name, "report.txt");
        assert_eq!(item.original, Location::from_path(Path::new("/home/u/Documents/report.txt")));
        assert_eq!(item.deleted.as_deref(), Some("2026-12-20T14:30:00"));
        assert!(item.deleted_unix.is_some());
        assert_eq!(item.size, 4096);
        assert!(!item.is_dir);
        assert!(item.target.is_some());

        let err = unavailable(&glib::Error::new(gio::IOErrorEnum::NotSupported, "no gvfs"));
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert!(err.message.contains(MSG_UNAVAILABLE));

        let cancel = Cancel::new();
        cancel.cancel();
        assert!(list(&cancel).is_err());
        assert!(count(&cancel).is_err());
        assert!(empty(&cancel).is_err());
        assert!(find_items(&[item.original], &cancel).is_err());

        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.txt");
        std::fs::write(&plain, b"x").unwrap();
        let active = Cancel::new();
        assert!(original_location(&Location::from_path(&plain), &active).is_err());
        assert!(mark_hidden(&Location::from_path(&plain), &active).is_err());
        assert!(was_hidden(&Location::from_path(&plain), &active).is_err());
    }
}
