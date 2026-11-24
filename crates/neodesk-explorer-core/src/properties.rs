// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Properties window's General page (PROP-01, PROP-02, PROP-03): what the selected items hold and the two
//! attributes Windows shows there.
//!
//! Files counts a folder's contents on a worker and shows the figures as they grow; [`measure`] does the same and
//! reports as it goes. The attributes are emulated (decision Q12): Read-only is the absence of write permission
//! for the owner; Hidden is the item's name in its folder's `.hidden` list, which GTK file dialogs and GLib honour
//! too.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use gio::prelude::*;

const HIDDEN_LIST: &str = ".hidden";
const MEASURE_ATTRIBUTES: &str =
    "standard::name,standard::type,standard::size,standard::allocated-size,standard::is-symlink";
const WRITE_BITS: u32 = 0o222;
const OWNER_WRITE: u32 = 0o200;
/// Report progress after this many items (and at the end).
pub const PROGRESS_EVERY: u64 = 500;

/// What a selection holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Files counted (the selected ones and those inside selected folders).
    pub files: u64,
    /// Folders inside the selected folders (Windows does not count the selected folders themselves).
    pub folders: u64,
    /// Bytes.
    pub size: u64,
    /// Bytes taken on disk.
    pub on_disk: u64,
}

/// Count everything in `items` and below, telling `progress` as the figures grow; stops when cancelled.
pub fn measure(items: &[gio::File], cancellable: &gio::Cancellable, mut progress: impl FnMut(&Totals)) -> Totals {
    let mut totals = Totals::default();
    let mut pending: Vec<(gio::File, bool)> = items.iter().map(|f| (f.clone(), true)).collect();
    let mut counted = 0u64;
    while let Some((file, selected)) = pending.pop() {
        if cancellable.is_cancelled() {
            break;
        }
        let Ok(info) =
            file.query_info(MEASURE_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(cancellable))
        else {
            continue;
        };
        if info.file_type() == gio::FileType::Directory {
            if !selected {
                totals.folders += 1;
            }
            if let Ok(children) = file.enumerate_children(
                MEASURE_ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            ) {
                while let Ok(Some(child)) = children.next_file(Some(cancellable)) {
                    if child.file_type() == gio::FileType::Directory && !child.is_symlink() {
                        pending.push((file.child(child.name()), false));
                    } else {
                        add_file(&mut totals, &child);
                        counted += 1;
                        if counted.is_multiple_of(PROGRESS_EVERY) {
                            progress(&totals);
                        }
                    }
                }
            }
        } else {
            add_file(&mut totals, &info);
            counted += 1;
        }
    }
    progress(&totals);
    totals
}

fn add_file(totals: &mut Totals, info: &gio::FileInfo) {
    totals.files += 1;
    totals.size += u64::try_from(info.size()).unwrap_or(0);
    totals.on_disk += info.attribute_uint64("standard::allocated-size");
}

/// Whether `path` is read-only (its owner may not write it).
///
/// # Errors
/// It cannot be read.
pub fn is_read_only(path: &Path) -> io::Result<bool> {
    Ok(std::fs::symlink_metadata(path)?.permissions().mode() & OWNER_WRITE == 0)
}

/// Set or clear Read-only: clearing gives the owner write permission back; setting takes write from everyone.
///
/// # Errors
/// The permissions cannot be changed.
pub fn set_read_only(path: &Path, read_only: bool) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    let mode = permissions.mode();
    permissions.set_mode(if read_only { mode & !WRITE_BITS } else { mode | OWNER_WRITE });
    std::fs::set_permissions(path, permissions)
}

fn hidden_names(folder: &Path) -> io::Result<Vec<String>> {
    match std::fs::read_to_string(folder.join(HIDDEN_LIST)) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Whether `path` has the emulated Hidden attribute (its name is in its folder's `.hidden`).
///
/// # Errors
/// The list cannot be read.
pub fn is_hidden(path: &Path) -> io::Result<bool> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Ok(false) };
    Ok(hidden_names(folder)?.iter().any(|n| n.as_str() == name.to_string_lossy()))
}

/// Set or clear the Hidden attribute; the rest of the folder's list stays as it was.
///
/// # Errors
/// The list cannot be read or written, or `path` has no folder.
pub fn set_hidden(path: &Path, hidden: bool) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the top folder has no Hidden attribute"));
    };
    let name = name.to_string_lossy().into_owned();
    let mut names = hidden_names(folder)?;
    let had = names.contains(&name);
    if had == hidden {
        return Ok(());
    }
    if hidden {
        names.push(name);
    } else {
        names.retain(|n| *n != name);
    }
    let list = folder.join(HIDDEN_LIST);
    if names.iter().all(String::is_empty) {
        return match std::fs::remove_file(&list) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }
    neodesk_core::paths::write_atomic(&list, &(names.join("\n") + "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_counted_as_windows_counts_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/one.txt"), b"12345").unwrap();
        std::fs::write(dir.path().join("a/b/two.txt"), b"123").unwrap();
        std::fs::write(dir.path().join("top.txt"), b"1").unwrap();
        let mut reports = 0;
        let totals = measure(
            &[gio::File::for_path(dir.path().join("a")), gio::File::for_path(dir.path().join("top.txt"))],
            &gio::Cancellable::new(),
            |_| reports += 1,
        );
        assert_eq!((totals.files, totals.folders, totals.size), (3, 1, 9));
        assert!(totals.on_disk >= totals.size || totals.on_disk == 0);
        assert!(reports >= 1);
    }

    #[test]
    fn read_only_and_hidden_are_emulated() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        std::fs::write(&file, b"").unwrap();
        std::fs::write(dir.path().join(".hidden"), "keep\n").unwrap();
        assert!(!is_read_only(&file).unwrap());
        set_read_only(&file, true).unwrap();
        assert!(is_read_only(&file).unwrap());
        set_read_only(&file, false).unwrap();
        assert!(!is_read_only(&file).unwrap());
        set_hidden(&file, true).unwrap();
        assert!(is_hidden(&file).unwrap());
        assert_eq!(std::fs::read_to_string(dir.path().join(".hidden")).unwrap(), "keep\nx.txt\n");
        set_hidden(&file, false).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join(".hidden")).unwrap(), "keep\n");
        assert!(set_hidden(Path::new("/"), true).is_err());
    }
}
