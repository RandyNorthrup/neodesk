// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/Layout/LayoutPreferencesDatabase.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/Layout/LayoutPreferencesDatabaseItem.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/Layout/LayoutPreferencesManager.cs (MIT)

//! Each folder's own layout and sort (VIEW-09, `LayoutPreferencesManager`): kept in an SQLite database under
//! `$XDG_STATE_HOME/neodesk/explorer/` (Files keeps them in the registry), found by the folder's path or, for a folder
//! moved or renamed since, by its device and inode (Windows' file reference number, `GetFolderFRN`), whose entry then
//! takes the new path. A folder whose preferences are the defaults is not written (`SetLayoutPreferencesToDatabase`),
//! unless it has an entry already.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::columns::ColumnLayout;

/// The database, below `$XDG_STATE_HOME`.
pub const FILE: &str = "neodesk/explorer/layouts.db";

/// A folder's layout (the two File Explorer has: `FolderLayoutModes.DetailsView`, `GridView`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Details.
    Details,
    /// Grid.
    Grid,
}

/// A folder's preferences (`LayoutPreferencesItem`): its layout, sort and Details' columns (`ColumnsViewModel`, COL-03);
/// grouping is not kept (SORT-04 is not built).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    /// `LayoutMode`.
    pub mode: Mode,
    /// `DirectorySortOption`, as `SortOption`'s number.
    pub sort: u8,
    /// `DirectorySortDirection` is descending.
    pub descending: bool,
    /// `SortDirectoriesAlongsideFiles`.
    pub alongside: bool,
    /// `SortFilesFirst`.
    pub files_first: bool,
    /// `ColumnsViewModel`.
    pub columns: ColumnLayout,
}

impl Prefs {
    fn render(self) -> String {
        let mode = if self.mode == Mode::Grid { "grid" } else { "details" };
        format!(
            "layout={mode}\nsort={}\ndescending={}\nalongside={}\nfiles_first={}\n{}",
            self.sort,
            u8::from(self.descending),
            u8::from(self.alongside),
            u8::from(self.files_first),
            self.columns.render()
        )
    }

    /// `text` read over `defaults` (a key not there, or not understood, keeps its default).
    fn parse(text: &str, defaults: Self) -> Self {
        let mut prefs = defaults;
        let (mut columns, mut hidden) = (None, None);
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let flag = value == "1";
            match key {
                "layout" => prefs.mode = if value == "grid" { Mode::Grid } else { Mode::Details },
                "sort" => prefs.sort = value.parse().unwrap_or(defaults.sort),
                "descending" => prefs.descending = flag,
                "alongside" => prefs.alongside = flag,
                "files_first" => prefs.files_first = flag,
                "columns" => columns = Some(value),
                "hidden" => hidden = Some(value),
                _ => {}
            }
        }
        prefs.columns = defaults.columns.parse(columns, hidden);
        prefs
    }
}

/// The folders' preferences.
pub struct Book {
    db: Connection,
}

/// A folder's device and inode (its `FolderFRN`), when it can be read.
fn frn(folder: &Path) -> Option<String> {
    std::fs::metadata(folder).ok().map(|m| format!("{}:{}", m.dev(), m.ino()))
}

impl Book {
    /// The book of `state_home` (made when it is not there).
    ///
    /// # Errors
    /// The database cannot be opened or made.
    pub fn open(state_home: &Path) -> rusqlite::Result<Self> {
        let path: PathBuf = state_home.join(FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent); // opening says what is wrong
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS layouts (path TEXT PRIMARY KEY, frn TEXT, prefs TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS layouts_frn ON layouts (frn);",
        )?;
        Ok(Self { db })
    }

    /// The preferences of `folder` (`GetLayoutPreferencesForPath`), over `defaults`; None when it has none of its own.
    #[must_use]
    pub fn get(&self, folder: &Path, defaults: Prefs) -> Option<Prefs> {
        let path = folder.to_string_lossy();
        let by_path: Option<String> = self
            .db
            .query_row("SELECT prefs FROM layouts WHERE path = ?1", params![path], |row| row.get(0))
            .optional()
            .ok()
            .flatten();
        if let Some(text) = by_path {
            return Some(Prefs::parse(&text, defaults));
        }
        // FindPreferences: a folder moved since is found by its FRN, and its entry takes the new path
        let frn = frn(folder)?;
        let (old, text): (String, String) = self
            .db
            .query_row("SELECT path, prefs FROM layouts WHERE frn = ?1", params![frn], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .ok()
            .flatten()?;
        let _ = self.db.execute("UPDATE layouts SET path = ?1 WHERE path = ?2", params![path, old]); // found anyway
        Some(Prefs::parse(&text, defaults))
    }

    /// Keep `prefs` as `folder`'s (`SetLayoutPreferencesToDatabase`): not written when they are the defaults and the
    /// folder has no entry yet.
    ///
    /// # Errors
    /// The database cannot be written.
    pub fn set(&self, folder: &Path, prefs: Prefs, defaults: Prefs) -> rusqlite::Result<()> {
        if prefs == defaults && self.get(folder, defaults).is_none() {
            return Ok(());
        }
        self.db.execute(
            "INSERT INTO layouts (path, frn, prefs) VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET frn = excluded.frn, prefs = excluded.prefs",
            params![folder.to_string_lossy(), frn(folder), prefs.render()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::columns::ColumnId;

    fn defaults() -> Prefs {
        Prefs {
            mode: Mode::Details,
            sort: 0,
            descending: false,
            alongside: false,
            files_first: false,
            columns: ColumnLayout::default(),
        }
    }

    #[test]
    fn a_folder_keeps_its_own_and_is_found_after_a_move() {
        let state = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let (pictures, moved) = (home.path().join("Pictures"), home.path().join("Photos"));
        std::fs::create_dir(&pictures).unwrap();
        let book = Book::open(state.path()).unwrap();
        assert_eq!(book.get(&pictures, defaults()), None, "none of its own yet");
        book.set(&pictures, defaults(), defaults()).unwrap();
        assert_eq!(book.get(&pictures, defaults()), None, "the defaults are not written");
        let mut columns = ColumnLayout::default();
        columns.set_width(ColumnId::Size, 120);
        columns.set_shown(ColumnId::Type, false);
        columns.move_column(ColumnId::Size, ColumnId::Name, false);
        let grid = Prefs { mode: Mode::Grid, sort: 3, descending: true, columns, ..defaults() };
        book.set(&pictures, grid, defaults()).unwrap();
        assert_eq!(book.get(&pictures, defaults()), Some(grid));
        std::fs::rename(&pictures, &moved).unwrap();
        let reopened = Book::open(state.path()).unwrap();
        assert_eq!(reopened.get(&moved, defaults()), Some(grid), "found by its device and inode");
        assert_eq!(reopened.get(&pictures, defaults()), None, "the entry took the new path");
        reopened.set(&moved, defaults(), defaults()).unwrap();
        assert_eq!(reopened.get(&moved, defaults()), Some(defaults()), "an entry is kept even at the defaults");
    }

    #[test]
    fn a_garbled_entry_keeps_the_defaults() {
        let parsed = Prefs::parse("layout=grid\nsort=x\nnonsense\n", defaults());
        assert_eq!(parsed, Prefs { mode: Mode::Grid, ..defaults() });
    }
}
