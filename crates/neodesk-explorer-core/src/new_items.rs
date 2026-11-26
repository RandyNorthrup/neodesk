// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The kinds of new file the "New" menu and the "Create a new item" dialog offer (TB-01): Windows' `ShellNew` list,
//! which here is two built-ins (Text Document and Compressed (zipped) Folder) and every file in the XDG templates
//! folder (`~/Templates`), each made from its template. Sorted by name, as `ShellNewMenuHelper` sorts them.

use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::history::Record;
use crate::location::Location;
use crate::operations::{self, ErrorKind, OpError};

/// An empty ZIP archive: its end-of-directory record alone (what Windows' `ShellNew` writes for a zipped folder).
const EMPTY_ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

/// A kind of new file (`ShellNewEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    /// Its name in the menu ("Text Document").
    pub name: String,
    /// Its extension, with the dot (".txt"), or empty.
    pub extension: String,
    /// What a new one is made from: a template file, bytes, or nothing (an empty file).
    pub contents: Contents,
}

/// What a new file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    /// Nothing.
    Empty,
    /// These bytes (`ShellNewEntry.Data`).
    Bytes(&'static [u8]),
    /// A copy of this file (`ShellNewEntry.Template`).
    Template(PathBuf),
}

/// The kinds of new file: the built-ins and the files of `templates` (the XDG templates folder), sorted by name.
#[must_use]
pub fn entries(templates: Option<&Path>) -> Vec<NewEntry> {
    let mut found = vec![
        NewEntry { name: "Text Document".to_owned(), extension: ".txt".to_owned(), contents: Contents::Empty },
        NewEntry {
            name: "Compressed (zipped) Folder".to_owned(),
            extension: ".zip".to_owned(),
            contents: Contents::Bytes(EMPTY_ZIP),
        },
    ];
    let files = templates.and_then(|t| std::fs::read_dir(t).ok()).into_iter().flatten().flatten();
    for file in files {
        let path = file.path();
        if !path.is_file() || file.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let name = file.file_name().to_string_lossy().into_owned();
        let extension = crate::names::extension(&name).to_owned();
        let stem = crate::names::file_name_without_extension(&name).to_owned();
        found.push(NewEntry { name: stem, extension, contents: Contents::Template(path) });
    }
    found.sort_by_cached_key(|entry| entry.name.to_lowercase());
    found
}

/// Make a new file of the kind `entry` called `name` (and the entry's extension) in `parent`, Windows' free form of
/// the name when it is taken (`CreationCollisionOption.GenerateUniqueName`).
///
/// # Errors
/// The name is not allowed, the template cannot be read, or the folder cannot be written to.
pub fn make(parent: &Location, entry: &NewEntry, name: &str) -> Result<(Location, Record), OpError> {
    let full = format!("{name}{}", entry.extension);
    let (made, record) = operations::new_file(parent, &full)?;
    let bytes = match &entry.contents {
        Contents::Empty => return Ok((made, record)),
        Contents::Bytes(bytes) => bytes.to_vec(),
        Contents::Template(path) => match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = made.file().delete(gio::Cancellable::NONE); // ours, made a moment ago
                return Err(OpError::from_io(&err, &entry.name, &parent.name()));
            }
        },
    };
    let written = made.file().replace_contents(&bytes, None, false, gio::FileCreateFlags::NONE, gio::Cancellable::NONE);
    if let Err(err) = written {
        let _ = made.file().delete(gio::Cancellable::NONE);
        let mut error = OpError::from_gio(&err, &full, &parent.name());
        if error.kind == ErrorKind::Other {
            error.kind = ErrorKind::Unavailable;
        }
        return Err(error);
    }
    Ok((made, record))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_ins_and_the_templates_sorted_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Letter.odt"), b"odt").unwrap();
        std::fs::write(dir.path().join(".hidden"), b"").unwrap();
        let names: Vec<(String, String)> =
            entries(Some(dir.path())).into_iter().map(|e| (e.name, e.extension)).collect();
        assert_eq!(
            names,
            [
                ("Compressed (zipped) Folder".to_owned(), ".zip".to_owned()),
                ("Letter".to_owned(), ".odt".to_owned()),
                ("Text Document".to_owned(), ".txt".to_owned()),
            ]
        );
    }

    #[test]
    fn a_new_file_is_its_templates_copy_and_takes_a_free_name() {
        let dir = tempfile::tempdir().unwrap();
        let templates = dir.path().join("Templates");
        std::fs::create_dir(&templates).unwrap();
        std::fs::write(templates.join("Letter.odt"), b"dear").unwrap();
        let entry = entries(Some(&templates)).into_iter().find(|e| e.name == "Letter").unwrap();
        let parent = Location::from_path(dir.path());
        let (made, _) = make(&parent, &entry, "Mine").unwrap();
        assert_eq!(made.path().unwrap(), dir.path().join("Mine.odt"));
        assert_eq!(std::fs::read(dir.path().join("Mine.odt")).unwrap(), b"dear");
        let (again, _) = make(&parent, &entry, "Mine").unwrap();
        assert_eq!(again.path().unwrap(), dir.path().join("Mine (2).odt"));
        let zip = entries(None).into_iter().find(|e| e.extension == ".zip").unwrap();
        make(&parent, &zip, "Empty").unwrap();
        assert_eq!(std::fs::read(dir.path().join("Empty.zip")).unwrap(), EMPTY_ZIP);
    }
}
