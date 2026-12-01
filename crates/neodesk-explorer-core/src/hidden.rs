// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Windows' Hidden attribute (PROP-03, decision Q12): where it is kept, how it is read and written, and how it goes
//! with an item that is renamed, moved, copied, deleted or restored.
//!
//! On Windows, Hidden is an attribute of the file, so it travels with the file by itself: `MoveFile` keeps it,
//! `CopyFile` copies it ("File attributes for the existing file are copied to the new file"), and Files sets it again
//! on a folder it had to copy item by item (`FilesystemOperations.CopyAsync` and `MoveAsync`: "The source folder was
//! hidden, apply hidden attribute to destination"). Here it is the real attribute only where a Windows filesystem's
//! driver keeps one ([`crate::attributes`]: FAT's and exFAT's directory entry, NTFS's `system.ntfs_attrib`); everywhere
//! else it is the item's name in its folder's `.hidden` list, which GTK file dialogs and GLib honour too, and which no
//! rename or copy carries. So every operation that renames, moves, copies, deletes or restores items carries it here,
//! through [`carry_into`] (one write per folder) and [`moved`] for a rename, whose one caller is [`crate::operations`]:
//! the attribute an item had is given to it where it arrives (the real one where that drive keeps it, else its name in
//! that folder's list), and its name leaves the list of the folder it left, so no stale entry hides a later item of
//! that name.
//!
//! A `.hidden` list is the store, not content: a folder's contents are carried item by item, so a list is never
//! copied over another one (which would lose the items the destination folder had hidden).

use std::collections::HashSet;
use std::io;
use std::path::Path;

use crate::filesystems::{self, AttributeStore};

/// A folder's list of its hidden items' names (GLib's, and the emulated Hidden attribute's).
pub const HIDDEN_LIST: &str = ".hidden";

fn hidden_names(folder: &Path) -> io::Result<Vec<String>> {
    match std::fs::read_to_string(folder.join(HIDDEN_LIST)) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Write `folder`'s list as `names`; a list with no names left is removed.
fn write_names(folder: &Path, names: &[String]) -> io::Result<()> {
    let list = folder.join(HIDDEN_LIST);
    if names.iter().all(String::is_empty) {
        return match std::fs::remove_file(&list) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }
    neodesk_core::paths::write_atomic(&list, &(names.join("\n") + "\n"))
}

/// Change `folder`'s list with `edit`, written only when it changed (the rest of it stays as it was).
fn edit_list(folder: &Path, edit: impl FnOnce(&mut Vec<String>) -> io::Result<()>) -> io::Result<()> {
    let mut names = hidden_names(folder)?;
    let before = names.clone();
    edit(&mut names)?;
    if names == before { Ok(()) } else { write_names(folder, &names) }
}

fn name_of(path: &Path) -> Option<String> {
    path.file_name().map(|name| name.to_string_lossy().into_owned())
}

/// What makes the items of one folder hidden, read once for a listing: the names in its `.hidden`, and where its
/// drive keeps the real attribute. Read here, not taken from GIO's `standard::is-hidden`: GLib keeps a folder's
/// `.hidden` for seconds after it changes, and knows nothing of FAT's and NTFS's attribute.
#[derive(Debug, Default)]
pub struct HiddenItems {
    listed: HashSet<String>,
    store: Option<AttributeStore>,
}

impl HiddenItems {
    /// The folder at `folder`; a `.hidden` that cannot be read hides nothing (GLib's rule).
    #[must_use]
    pub fn of(folder: &Path) -> Self {
        Self {
            listed: hidden_names(folder).unwrap_or_default().into_iter().collect(),
            store: filesystems::attribute_store(folder),
        }
    }

    /// The folder at `folder`, for an operation about to carry its items' attribute: a list that cannot be read is
    /// a failure here, not an empty list.
    ///
    /// # Errors
    /// The folder's `.hidden` is there but cannot be read.
    pub fn read(folder: &Path) -> io::Result<Self> {
        Ok(Self { listed: hidden_names(folder)?.into_iter().collect(), store: filesystems::attribute_store(folder) })
    }

    /// Whether the item at `path` in this folder is hidden: its name listed, or its real attribute set (an item
    /// whose attribute cannot be read is not hidden by it).
    #[must_use]
    pub fn hides(&self, path: &Path) -> bool {
        let listed = path.file_name().is_some_and(|name| self.listed.contains(name.to_string_lossy().as_ref()));
        listed
            || self.store.is_some_and(|store| crate::attributes::is_hidden(path, store).ok().flatten().unwrap_or(false))
    }

    /// Whether nothing in this folder can be hidden: no name listed, and no real attribute on its drive.
    #[must_use]
    pub fn hides_nothing(&self) -> bool {
        self.listed.is_empty() && self.store.is_none()
    }
}

/// Whether `path` has the Hidden attribute: the real one where its drive keeps it, or its name in its folder's
/// `.hidden`.
///
/// # Errors
/// The list or the attribute cannot be read.
pub fn is_hidden(path: &Path) -> io::Result<bool> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Ok(false) };
    if let Some(store) = filesystems::attribute_store(folder)
        && crate::attributes::is_hidden(path, store)? == Some(true)
    {
        return Ok(true);
    }
    Ok(hidden_names(folder)?.iter().any(|n| n.as_str() == name.to_string_lossy()))
}

/// Set or clear the Hidden attribute: the real one where the item's drive keeps it (clearing also takes the name
/// out of the folder's `.hidden`, so nothing still hides it), else the name in the `.hidden` list, the rest of which
/// stays as it was.
///
/// # Errors
/// The attribute or the list cannot be read or written, or `path` has no folder.
pub fn set_hidden(path: &Path, hidden: bool) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), name_of(path)) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the top folder has no Hidden attribute"));
    };
    let real = match filesystems::attribute_store(folder) {
        Some(store) => crate::attributes::set_hidden(path, store, hidden)?,
        None => false,
    };
    if real && hidden {
        return Ok(());
    }
    edit_list(folder, |names| {
        if !hidden {
            names.retain(|n| *n != name);
        } else if !names.contains(&name) {
            names.push(name);
        }
        Ok(())
    })
}

/// An item that arrived in a folder (copied, moved, renamed or restored there), with the Hidden attribute it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// Its name in the folder.
    pub name: String,
    /// Whether it had the Hidden attribute where it came from.
    pub hidden: bool,
    /// It is a folder merged into one that was there already: that folder keeps its own attribute unless this one
    /// brings Hidden (Files sets Hidden on the destination folder when the source has it, and never clears it). A
    /// file that replaces one takes the attribute of the file that replaces it, as `CopyFile` gives it.
    pub keeps_own: bool,
}

/// Give the items that arrived in `folder` the Hidden attribute they had, and take the names in `gone` (items that
/// left it) out of its list: a hidden item gets the real attribute where the folder's drive keeps one, else its name
/// in the folder's `.hidden`; an item that was not hidden is unlisted there (a list's stale entry would hide it).
/// The real attribute of an item that was not hidden is left alone: a renamed item kept its own, and a copy is made
/// without one. The list is written once, and only when it changes.
///
/// # Errors
/// The list cannot be read or written, or the drive refused the real attribute.
pub fn carry_into(folder: &Path, items: &[Carried], gone: &[String]) -> io::Result<()> {
    let store = if items.iter().any(|item| item.hidden) { filesystems::attribute_store(folder) } else { None };
    edit_list(folder, |names| {
        names.retain(|n| !gone.contains(n));
        for item in items.iter().filter(|item| item.name != HIDDEN_LIST) {
            if item.hidden {
                let real = match store {
                    Some(store) => crate::attributes::set_hidden(&folder.join(&item.name), store, true)?,
                    None => false,
                };
                if real {
                    names.retain(|n| *n != item.name);
                } else if !names.contains(&item.name) {
                    names.push(item.name.clone());
                }
            } else if !item.keeps_own {
                names.retain(|n| *n != item.name);
            }
        }
        Ok(())
    })
}

/// The item at `from` is now at `to` (a rename or a move), and had the Hidden attribute `hidden`: its name leaves
/// the list of the folder it left and it takes the attribute where it is. A rename in one folder changes that
/// folder's list once.
///
/// # Errors
/// As [`carry_into`]; a path has no folder.
pub fn moved(from: &Path, to: &Path, hidden: bool, keeps_own: bool) -> io::Result<()> {
    let (Some(old_folder), Some(old)) = (from.parent(), name_of(from)) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the top folder has no Hidden attribute"));
    };
    let (Some(folder), Some(name)) = (to.parent(), name_of(to)) else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the top folder has no Hidden attribute"));
    };
    let item = [Carried { name, hidden, keeps_own }];
    if old_folder == folder {
        return carry_into(folder, &item, &[old]);
    }
    forget(from)?;
    carry_into(folder, &item, &[])
}

/// The item at `path` has left its folder (moved away, deleted, sent to the Recycle Bin): its name leaves the
/// folder's list, so the list does not hide a later item of that name. Its real attribute went with it.
///
/// # Errors
/// The list cannot be read or written.
pub fn forget(path: &Path) -> io::Result<()> {
    let (Some(folder), Some(name)) = (path.parent(), name_of(path)) else { return Ok(()) };
    if name == HIDDEN_LIST {
        return Ok(()); // the list itself left: nothing lists it
    }
    edit_list(folder, |names| {
        names.retain(|n| *n != name);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(folder: &Path) -> Option<String> {
        std::fs::read_to_string(folder.join(HIDDEN_LIST)).ok()
    }

    fn carried(name: &str, hidden: bool) -> Carried {
        Carried { name: name.to_owned(), hidden, keeps_own: false }
    }

    #[test]
    fn hidden_is_the_name_in_the_folders_list() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        std::fs::write(&file, b"").unwrap();
        std::fs::write(dir.path().join(".hidden"), "keep\n").unwrap();
        set_hidden(&file, true).unwrap();
        assert!(is_hidden(&file).unwrap());
        assert_eq!(list(dir.path()).as_deref(), Some("keep\nx.txt\n"));
        set_hidden(&file, false).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("keep\n"));
        assert!(set_hidden(Path::new("/"), true).is_err());
    }

    #[test]
    fn a_folder_hides_what_its_list_names_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "secret.txt\nold\n").unwrap();
        let hidden = HiddenItems::of(dir.path());
        assert!(hidden.hides(&dir.path().join("secret.txt")));
        assert!(hidden.hides(&dir.path().join("old")));
        assert!(!hidden.hides(&dir.path().join("secret")), "a whole name, not a prefix");
        assert!(!hidden.hides(&dir.path().join("public.txt")));
        assert!(!hidden.hides_nothing());
        assert!(HiddenItems::of(&dir.path().join("none")).hides_nothing(), "no list: none hidden");
        // a change is seen at once (GLib keeps a folder's list for seconds)
        let file = dir.path().join("public.txt");
        std::fs::write(&file, b"").unwrap();
        set_hidden(&file, true).unwrap();
        assert!(HiddenItems::of(dir.path()).hides(&file));
        set_hidden(&file, false).unwrap();
        assert!(!HiddenItems::of(dir.path()).hides(&file));
        assert!(HiddenItems::of(dir.path()).hides(&dir.path().join("secret.txt")), "the others stay listed");
    }

    #[test]
    fn a_rename_in_a_folder_takes_the_attribute_to_the_new_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "other\nreadme.md\n").unwrap();
        moved(&dir.path().join("readme.md"), &dir.path().join("readme2.md"), true, false).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("other\nreadme2.md\n"), "the old name leaves, the new one is in");
        // an item that was not hidden, renamed to a name a stale entry lists, is not hidden by it
        std::fs::write(dir.path().join(".hidden"), "stale\n").unwrap();
        moved(&dir.path().join("plain"), &dir.path().join("stale"), false, false).unwrap();
        assert_eq!(list(dir.path()), None, "a list with no names left is removed");
    }

    #[test]
    fn a_move_leaves_the_old_folders_list_and_joins_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join(".hidden"), "x\ny\n").unwrap();
        std::fs::write(b.join(".hidden"), "mine\n").unwrap();
        moved(&a.join("x"), &b.join("x"), true, false).unwrap();
        assert_eq!(list(&a).as_deref(), Some("y\n"));
        assert_eq!(list(&b).as_deref(), Some("mine\nx\n"), "the destination keeps what it hid");
        moved(&a.join("y"), &b.join("y"), true, false).unwrap();
        assert_eq!(list(&a), None, "the source's list goes with its last name");
    }

    #[test]
    fn a_copy_arrives_with_the_attribute_and_a_replaced_file_takes_the_sources() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "replaced.txt\nmerged\n").unwrap();
        let items = [
            carried("copy.txt", true),
            carried("replaced.txt", false), // a file: CopyFile gives the source's
            Carried { name: "merged".to_owned(), hidden: false, keeps_own: true }, // a merged folder keeps its own
        ];
        carry_into(dir.path(), &items, &[]).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("merged\ncopy.txt\n"));
    }

    #[test]
    fn a_folder_read_for_an_operation_fails_on_a_list_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "a\n").unwrap();
        assert!(HiddenItems::read(dir.path()).unwrap().hides(&dir.path().join("a")));
        assert!(HiddenItems::read(&dir.path().join("none")).unwrap().hides_nothing(), "no list: nothing hidden");
        std::fs::remove_file(dir.path().join(".hidden")).unwrap();
        std::fs::create_dir(dir.path().join(".hidden")).unwrap();
        assert!(HiddenItems::read(dir.path()).is_err());
        assert!(!HiddenItems::of(dir.path()).hides(&dir.path().join("a")), "a listing: GLib's rule, nothing hidden");
    }

    #[test]
    fn a_folders_contents_are_carried_in_one_write_and_the_list_is_never_an_item() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "a\nleft\nkept\n").unwrap();
        let items = [carried("a", false), carried("b", true), carried(HIDDEN_LIST, true), carried("c", true)];
        carry_into(dir.path(), &items, &["left".to_owned()]).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("kept\nb\nc\n"));
        // nothing hidden and no list: nothing is written
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        carry_into(&empty, &[carried("x", false)], &[]).unwrap();
        assert_eq!(list(&empty), None);
    }

    #[test]
    fn a_deleted_item_leaves_no_stale_entry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".hidden"), "gone.txt\nstays\n").unwrap();
        forget(&dir.path().join("gone.txt")).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("stays\n"));
        forget(&dir.path().join(HIDDEN_LIST)).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("stays\n"), "the list itself is never listed");
        forget(&dir.path().join("never-listed")).unwrap();
        assert_eq!(list(dir.path()).as_deref(), Some("stays\n"));
    }

    #[test]
    fn a_list_that_cannot_be_read_is_a_failure_not_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(HIDDEN_LIST)).unwrap(); // a folder where the list would be
        assert!(forget(&dir.path().join("x")).is_err());
        assert!(carry_into(dir.path(), &[carried("x", true)], &[]).is_err());
        assert!(moved(&dir.path().join("x"), &dir.path().join("y"), true, false).is_err());
    }
}
