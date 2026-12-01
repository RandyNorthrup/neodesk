// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Listing a folder: GIO's enumeration read in chunks, so the first screen shows before a large folder is complete
//! (AC-FILES-1-2; reports/files-spike-columnview.md). It runs on whatever thread calls it (File Explorer calls it on
//! a worker) and stops at the next chunk once cancelled.
//!
//! An item of a local folder is hidden by what [`HiddenItems`] reads at that moment (the folder's `.hidden` and, on
//! Windows' filesystems, the real attribute: decision Q12); elsewhere by what GIO's back end says.

use gio::prelude::*;

use std::time::{Duration, Instant};

use crate::item::{Item, LIST_ATTRIBUTES};
use crate::properties::HiddenItems;
use crate::trash;

/// After the first chunk, what has been read is handed over this often: each chunk is sorted in with what is there and
/// laid out, so a folder read in well under a second is handed over in one or two, and a slow one keeps growing.
const LATER: Duration = Duration::from_millis(400);

/// Why a folder could not be listed, in the words File Explorer shows (VIEW-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// It does not exist (any more).
    NotFound(String),
    /// Not allowed (`AccessDeniedToFolder`).
    Denied(String),
    /// It is not a folder.
    NotAFolder(String),
    /// The Recycle Bin cannot be read (its back end, `GVfs`, is not running or went away): GIO's message names a D-Bus
    /// service, which says nothing to the person reading it.
    RecycleBin,
    /// Anything else, with GIO's message: an unreachable location, a back end that went away.
    Unavailable(String),
    /// The listing was cancelled.
    Cancelled,
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(what) => write!(f, "{what} is no longer there."),
            Self::Denied(_) => f.write_str("You don't have permission to access this folder."),
            Self::NotAFolder(what) => write!(f, "{what} is not a folder."),
            Self::RecycleBin => f.write_str(trash::MSG_UNAVAILABLE),
            Self::Unavailable(why) => write!(f, "This location is unavailable: {why}"),
            Self::Cancelled => f.write_str("Cancelled"),
        }
    }
}

impl std::error::Error for ListError {}

/// `item` with the Hidden attribute `hidden` reads (a local folder's), as the item list shows it.
fn hidden_by(mut item: Item, hidden: Option<&HiddenItems>) -> Item {
    if let (Some(hidden), Some(path)) = (hidden, item.path.as_deref()) {
        item.is_hidden = !item.is_dot && hidden.hides(path);
    }
    item
}

fn list_error(folder: &gio::File, err: &glib::Error) -> ListError {
    let what = folder.parse_name().to_string();
    match err.kind::<gio::IOErrorEnum>() {
        Some(gio::IOErrorEnum::NotFound) => ListError::NotFound(what),
        Some(gio::IOErrorEnum::PermissionDenied) => ListError::Denied(what),
        Some(gio::IOErrorEnum::NotDirectory) => ListError::NotAFolder(what),
        Some(gio::IOErrorEnum::Cancelled) => ListError::Cancelled,
        _ if folder.has_uri_scheme(trash::SCHEME) => ListError::RecycleBin,
        _ => ListError::Unavailable(err.message().to_owned()),
    }
}

/// List `folder`, handing each chunk of items to `chunk` as it is read; returns how many were listed.
///
/// # Errors
/// The folder could not be opened or read ([`ListError`]); items already handed over stay handed over.
pub fn list(
    folder: &gio::File,
    cancellable: &gio::Cancellable,
    first: usize,
    mut chunk: impl FnMut(Vec<Item>),
) -> Result<usize, ListError> {
    let enumerator = folder
        .enumerate_children(LIST_ATTRIBUTES, gio::FileQueryInfoFlags::NONE, Some(cancellable))
        .map_err(|err| list_error(folder, &err))?;
    let mut total = 0;
    let first = first.max(1);
    let mut batch = Vec::with_capacity(first);
    let mut sent = Instant::now();
    let hidden = folder.path().map(|path| HiddenItems::of(&path));
    while let Some(info) = enumerator.next_file(Some(cancellable)).map_err(|err| list_error(folder, &err))? {
        batch.push(hidden_by(Item::from_info(&enumerator.child(&info), &info), hidden.as_ref()));
        if if total == 0 { batch.len() == first } else { sent.elapsed() >= LATER } {
            total += batch.len();
            chunk(std::mem::take(&mut batch));
            sent = Instant::now();
        }
    }
    if !batch.is_empty() {
        total += batch.len();
        chunk(batch);
    }
    let _ = enumerator.close(gio::Cancellable::NONE); // closing a finished enumeration has nothing to report
    Ok(total)
}

/// One item's information, as a listing would give it (a monitor's "created" event).
///
/// # Errors
/// It could not be read ([`ListError`]).
pub fn item_at(file: &gio::File) -> Result<Item, ListError> {
    let info = file
        .query_info(LIST_ATTRIBUTES, gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE)
        .map_err(|err| list_error(file, &err))?;
    let hidden = file.parent().and_then(|folder| folder.path()).map(|folder| HiddenItems::of(&folder));
    Ok(hidden_by(Item::from_info(file, &info), hidden.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_folder_arrives_in_chunks_and_completely() {
        const FIRST: usize = 40;
        let dir = tempfile::tempdir().unwrap();
        let count = 4007;
        for i in 0..count {
            std::fs::write(dir.path().join(format!("f{i}.txt")), b"").unwrap();
        }
        let mut chunks = Vec::new();
        let listed =
            list(&gio::File::for_path(dir.path()), &gio::Cancellable::new(), FIRST, |c| chunks.push(c.len())).unwrap();
        assert_eq!(listed, count);
        assert_eq!(chunks.iter().sum::<usize>(), count);
        assert_eq!(chunks[0], FIRST, "the first chunk is the size asked for (a screenful)");
        assert!(chunks.len() <= 4, "a folder read at once is not handed over bit by bit: {chunks:?}");
    }

    #[test]
    fn a_recycle_bin_without_its_back_end_is_told_in_the_recycle_bins_words() {
        let gone = glib::Error::new(gio::DBusError::ServiceUnknown, "The name org.gtk.vfs.Daemon was not provided");
        let told = list_error(&gio::File::for_uri(trash::ROOT), &gone).to_string();
        assert_eq!(told, "The Recycle Bin is not available");
        assert!(matches!(list_error(&gio::File::for_path("/somewhere"), &gone), ListError::Unavailable(_)));
    }

    #[test]
    fn failures_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let missing = gio::File::for_path(dir.path().join("gone"));
        assert!(matches!(list(&missing, &gio::Cancellable::new(), 1, |_| {}), Err(ListError::NotFound(_))));
        std::fs::write(dir.path().join("a.txt"), b"").unwrap();
        let file = gio::File::for_path(dir.path().join("a.txt"));
        assert!(matches!(list(&file, &gio::Cancellable::new(), 1, |_| {}), Err(ListError::NotAFolder(_))));
        let cancelled = gio::Cancellable::new();
        cancelled.cancel();
        assert_eq!(list(&gio::File::for_path(dir.path()), &cancelled, 1, |_| {}), Err(ListError::Cancelled));
        assert_eq!(
            ListError::Denied(String::new()).to_string(),
            "You don't have permission to access this folder.",
            "Files' AccessDeniedToFolder"
        );
    }

    #[test]
    fn one_item_is_read_as_a_listing_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("new.txt"), b"abc").unwrap();
        let item = item_at(&gio::File::for_path(dir.path().join("new.txt"))).unwrap();
        assert_eq!((item.name.as_str(), item.size), ("new.txt", 3));
    }

    #[test]
    fn a_name_listed_a_moment_ago_is_hidden_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"").unwrap();
        std::fs::write(dir.path().join(".b"), b"").unwrap();
        assert!(!item_at(&gio::File::for_path(&file)).unwrap().is_hidden);
        crate::properties::set_hidden(&file, true).unwrap();
        // GLib's own answer would still be "not hidden" for seconds; the list reads the folder's list itself
        assert!(item_at(&gio::File::for_path(&file)).unwrap().is_hidden);
        let mut listed = Vec::new();
        list(&gio::File::for_path(dir.path()), &gio::Cancellable::new(), 1, |c| listed.extend(c)).unwrap();
        let hidden: Vec<(&str, bool, bool)> =
            listed.iter().map(|i| (i.name.as_str(), i.is_hidden, i.is_dot)).filter(|i| i.0 != ".hidden").collect();
        assert!(hidden.contains(&("a.txt", true, false)), "{hidden:?}");
        assert!(hidden.contains(&(".b", false, true)), "a dot file is a dot file, not hidden: {hidden:?}");
    }
}
