// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unsaved text is kept in files of its own until it is saved or given up. It comes back when the editor is opened
//! again: after its window was closed, the session ended, or the PC lost power.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::document::{Encoding, LineEnding, Stamp};

const EXTENSION: &str = "json";
const LOCK_NAME: &str = "lock";
const ONLY_THE_OWNER_DIR: u32 = 0o700;
const ONLY_THE_OWNER: u32 = 0o600;

/// Unsaved text and what is needed to go on with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The file it belongs to (`None`: it was never saved).
    pub path: Option<OsString>,
    /// The text.
    pub text: String,
    /// How to save it.
    pub encoding: Encoding,
    /// How to end its lines.
    pub line_ending: LineEnding,
    /// The file as it was when the editor last read or wrote it.
    pub stamp: Option<Stamp>,
    /// Where the text cursor is, in characters.
    pub cursor: i32,
}

/// The folder with the unsaved texts.
#[derive(Debug)]
pub struct Drafts {
    folder: PathBuf,
    /// Held while this editor runs, so that a second one does not take its texts.
    lock: Option<File>,
}

impl Drafts {
    /// Use `folder`, which only the user can read.
    #[must_use]
    pub fn new(folder: PathBuf) -> Self {
        let lock = DirBuilder::new()
            .recursive(true)
            .mode(ONLY_THE_OWNER_DIR)
            .create(&folder)
            .and_then(|()| {
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(ONLY_THE_OWNER)
                    .open(folder.join(LOCK_NAME))
            })
            .ok()
            .filter(|file| file.try_lock().is_ok());
        Self { folder, lock }
    }

    /// The texts from the last time, oldest first, with the files they are in. None if another editor has them.
    #[must_use]
    pub fn left_over(&self) -> Vec<(PathBuf, Draft)> {
        if self.lock.is_none() {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&self.folder) else { return Vec::new() };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == EXTENSION))
            .collect();
        files.sort();
        files
            .into_iter()
            .filter_map(|file| {
                let draft = serde_json::from_slice(&fs::read(&file).ok()?).ok()?;
                Some((file, draft))
            })
            .collect()
    }

    /// A file for a new unsaved text.
    #[must_use]
    pub fn new_file(&self) -> PathBuf {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        self.folder.join(format!("{now:020}-{}.{EXTENSION}", std::process::id()))
    }

    /// Keep `draft` in `file`. The one before it stays until the new one is complete.
    ///
    /// # Errors
    /// It could not be written.
    pub fn keep(file: &Path, draft: &Draft) -> io::Result<()> {
        let part = file.with_extension("part");
        let json = serde_json::to_vec(draft)?;
        let mut out = OpenOptions::new().write(true).create(true).truncate(true).mode(ONLY_THE_OWNER).open(&part)?;
        let written = out.write_all(&json).and_then(|()| fs::rename(&part, file));
        if written.is_err() {
            let _ = fs::remove_file(&part);
        }
        written
    }

    /// Forget the text in `file`: it is saved now, or not wanted any more.
    pub fn forget(file: &Path) {
        let _ = fs::remove_file(file);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn draft(text: &str) -> Draft {
        Draft {
            path: Some(OsString::from_vec(b"/home/me/caf\xe9.txt".to_vec())),
            text: text.to_owned(),
            encoding: Encoding::Utf16 { big_endian: false, bom: true },
            line_ending: LineEnding::CrLf,
            stamp: Stamp::of(Path::new("/")),
            cursor: 3,
        }
    }

    #[test]
    fn unsaved_text_comes_back_in_order_until_it_is_forgotten() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let folder = dir.path().join("text-editor");
        let (first, second);
        {
            let drafts = Drafts::new(folder.clone());
            first = drafts.new_file();
            Drafts::keep(&first, &draft("one")).expect("kept");
            second = drafts.new_file();
            Drafts::keep(&second, &draft("two")).expect("kept");
            Drafts::keep(&first, &draft("one, longer")).expect("kept again");
        }
        let drafts = Drafts::new(folder.clone());
        assert_eq!(drafts.left_over(), [(first.clone(), draft("one, longer")), (second.clone(), draft("two"))]);
        assert!(Drafts::new(folder.clone()).left_over().is_empty(), "the running editor has them");
        for (path, mode) in [(&folder, ONLY_THE_OWNER_DIR), (&first, ONLY_THE_OWNER)] {
            assert_eq!(fs::metadata(path).expect("there").permissions().mode() & 0o777, mode, "nobody else reads it");
        }
        Drafts::forget(&first);
        assert_eq!(drafts.left_over(), [(second, draft("two"))]);
    }

    #[test]
    fn a_damaged_file_does_not_hide_the_others() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let drafts = Drafts::new(dir.path().to_path_buf());
        fs::write(dir.path().join("0.json"), "{").expect("written");
        let file = drafts.new_file();
        Drafts::keep(&file, &draft("text")).expect("kept");
        assert_eq!(drafts.left_over().len(), 1);
    }
}
