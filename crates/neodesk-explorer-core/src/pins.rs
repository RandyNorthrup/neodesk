// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pinned folders and Favorites (SB-04, SB-17, OPS-42; decision Q9).
//!
//! Pinned folders are GTK's bookmarks (`$XDG_CONFIG_HOME/gtk-3.0/bookmarks`, which GTK 3 and GTK 4 both read), so
//! every other app's file dialog shows them, as Quick access shows in Windows' dialogs. Pinned files (Favorites)
//! are File Explorer's own list (`$XDG_DATA_HOME/neodesk/explorer/favorites`, one URI per line): a file in GTK's
//! bookmarks breaks other apps' dialogs, which try to open it as a folder.
//!
//! The bookmarks file is shared, so it is changed line by line: a pin appends one line, an unpin removes the lines
//! naming that location, and everything else in the file (other apps' bookmarks, their labels, the order) stays.

use std::io;
use std::path::{Path, PathBuf};

use gio::prelude::*;
use neodesk_core::paths::{self, XdgDirs};

const BOOKMARKS: [&str; 2] = ["gtk-3.0", "bookmarks"];
const FAVORITES: [&str; 3] = ["neodesk", "explorer", "favorites"];
const BIN_UNPINNED: [&str; 3] = ["neodesk", "explorer", "recycle-bin-unpinned"];
const FIRST_RUN: [&str; 3] = ["neodesk", "explorer", "first-run-done"];

/// A pinned folder: its URI and the label the bookmark gives it (None: its own name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    /// The location.
    pub uri: String,
    /// A label set in the bookmark.
    pub label: Option<String>,
}

/// Where the two lists live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pins {
    /// GTK's bookmarks file.
    pub bookmarks: PathBuf,
    /// File Explorer's favorites file.
    pub favorites: PathBuf,
    /// There when the Recycle Bin was unpinned from the sidebar (SB-05): it is pinned unless the user unpins it.
    pub recycle_bin_unpinned: PathBuf,
    /// There once File Explorer has run: its first run pins the default folders (FIRST-01).
    pub first_run_done: PathBuf,
}

fn read_lines(path: &Path) -> io::Result<Vec<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

fn write_lines(path: &Path, lines: &[String]) -> io::Result<()> {
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    paths::write_atomic(path, &text)
}

fn parse_bookmark(line: &str) -> Option<Pin> {
    let line = line.trim_end_matches('\r');
    if line.trim().is_empty() {
        return None;
    }
    let (uri, label) = line.split_once(' ').map_or((line, None), |(u, l)| (u, Some(l.to_owned())));
    Some(Pin { uri: uri.to_owned(), label: label.filter(|l| !l.is_empty()) })
}

/// The same location written two ways (`file:///a/` and `file:///a`) is one location.
fn same(a: &str, b: &str) -> bool {
    gio::File::for_uri(a).equal(&gio::File::for_uri(b))
}

impl Pins {
    /// The user's lists.
    #[must_use]
    pub fn of(dirs: &XdgDirs) -> Self {
        Self {
            bookmarks: BOOKMARKS.iter().fold(dirs.config_home.clone(), |p, part| p.join(part)),
            favorites: FAVORITES.iter().fold(dirs.data_home.clone(), |p, part| p.join(part)),
            recycle_bin_unpinned: BIN_UNPINNED.iter().fold(dirs.data_home.clone(), |p, part| p.join(part)),
            first_run_done: FIRST_RUN.iter().fold(dirs.data_home.clone(), |p, part| p.join(part)),
        }
    }

    /// The pinned folders, in the bookmarks' order.
    ///
    /// # Errors
    /// The bookmarks file exists but cannot be read.
    pub fn folders(&self) -> io::Result<Vec<Pin>> {
        Ok(read_lines(&self.bookmarks)?.iter().filter_map(|l| parse_bookmark(l)).collect())
    }

    /// Whether `uri` is pinned.
    ///
    /// # Errors
    /// As [`Self::folders`].
    pub fn is_pinned(&self, uri: &str) -> io::Result<bool> {
        Ok(self.folders()?.iter().any(|p| same(&p.uri, uri)))
    }

    /// Pin a folder ("Pin to Sidebar"): appended, unless it is pinned already.
    ///
    /// # Errors
    /// The file cannot be read or written.
    pub fn pin(&self, uri: &str) -> io::Result<()> {
        let mut lines = read_lines(&self.bookmarks)?;
        if lines.iter().filter_map(|l| parse_bookmark(l)).any(|p| same(&p.uri, uri)) {
            return Ok(());
        }
        lines.push(uri.to_owned());
        write_lines(&self.bookmarks, &lines)
    }

    /// Unpin a folder ("Unpin from Sidebar"): every line naming it goes, nothing else changes.
    ///
    /// # Errors
    /// The file cannot be read or written.
    pub fn unpin(&self, uri: &str) -> io::Result<()> {
        let lines = read_lines(&self.bookmarks)?;
        let kept: Vec<String> =
            lines.iter().filter(|l| parse_bookmark(l).is_none_or(|p| !same(&p.uri, uri))).cloned().collect();
        if kept.len() == lines.len() {
            return Ok(());
        }
        write_lines(&self.bookmarks, &kept)
    }

    /// Move the pin of `uri` to just before the pin now at `before` (or to the end), keeping the other lines.
    ///
    /// # Errors
    /// The file cannot be read or written, or `uri` is not pinned.
    pub fn move_pin(&self, uri: &str, before: Option<&str>) -> io::Result<()> {
        let mut lines = read_lines(&self.bookmarks)?;
        let from = lines
            .iter()
            .position(|l| parse_bookmark(l).is_some_and(|p| same(&p.uri, uri)))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{uri} is not pinned")))?;
        let line = lines.remove(from);
        let to = before
            .and_then(|b| lines.iter().position(|l| parse_bookmark(l).is_some_and(|p| same(&p.uri, b))))
            .unwrap_or(lines.len());
        lines.insert(to, line);
        write_lines(&self.bookmarks, &lines)
    }

    /// The Favorites (pinned files), in the order they were added.
    ///
    /// # Errors
    /// The favorites file exists but cannot be read.
    pub fn favorites(&self) -> io::Result<Vec<String>> {
        Ok(read_lines(&self.favorites)?.into_iter().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect())
    }

    /// Whether `uri` is a Favorite.
    ///
    /// # Errors
    /// As [`Self::favorites`].
    pub fn is_favorite(&self, uri: &str) -> io::Result<bool> {
        Ok(self.favorites()?.iter().any(|f| same(f, uri)))
    }

    /// "Add to Favorites".
    ///
    /// # Errors
    /// The file cannot be read or written.
    pub fn add_favorite(&self, uri: &str) -> io::Result<()> {
        let mut list = self.favorites()?;
        if list.iter().any(|f| same(f, uri)) {
            return Ok(());
        }
        list.push(uri.to_owned());
        write_lines(&self.favorites, &list)
    }

    /// The first run (FIRST-01): pin `folders` (Windows' Quick access defaults that exist here), after the bookmarks
    /// already there and each once; the Recycle Bin is pinned already (`QuickAccessManager`). Whether it was the first.
    ///
    /// # Errors
    /// The bookmarks or the mark cannot be written.
    pub fn pin_defaults_once(&self, folders: &[PathBuf]) -> io::Result<bool> {
        self.pin_defaults_with_marker(&self.first_run_done, folders)
    }

    /// Pin any missing standard user folders once per `marker_name` (used when upgrading an existing user home
    /// that did not yet have `Desktop`, `Documents`, `Music`, `Videos`, or `Saved Games` on its original first run).
    ///
    /// # Errors
    /// The bookmarks or the marker file cannot be written.
    pub fn pin_defaults_for_version(&self, marker_name: &str, folders: &[PathBuf]) -> io::Result<bool> {
        let marker = self.first_run_done.with_file_name(marker_name);
        self.pin_defaults_with_marker(&marker, folders)
    }

    fn pin_defaults_with_marker(&self, marker: &Path, folders: &[PathBuf]) -> io::Result<bool> {
        if marker.exists() {
            return Ok(false);
        }
        for folder in folders.iter().filter(|f| f.is_dir()) {
            let uri = gio::File::for_path(folder).uri().to_string();
            if !self.is_pinned(&uri)? {
                self.pin(&uri)?;
            }
        }
        write_lines(marker, &[])?;
        Ok(true)
    }

    /// Whether the Recycle Bin is pinned to the sidebar (Files pins it on first run).
    #[must_use]
    pub fn recycle_bin_pinned(&self) -> bool {
        !self.recycle_bin_unpinned.exists()
    }

    /// Pin or unpin the Recycle Bin.
    ///
    /// # Errors
    /// The mark cannot be written or removed.
    pub fn set_recycle_bin_pinned(&self, pinned: bool) -> io::Result<()> {
        if pinned {
            match std::fs::remove_file(&self.recycle_bin_unpinned) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            }
        } else {
            write_lines(&self.recycle_bin_unpinned, &[])
        }
    }

    /// "Remove from Favorites".
    ///
    /// # Errors
    /// The file cannot be read or written.
    pub fn remove_favorite(&self, uri: &str) -> io::Result<()> {
        let list = self.favorites()?;
        let kept: Vec<String> = list.iter().filter(|f| !same(f, uri)).cloned().collect();
        if kept.len() == list.len() {
            return Ok(());
        }
        write_lines(&self.favorites, &kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pins(dir: &Path) -> Pins {
        Pins {
            bookmarks: dir.join("gtk-3.0/bookmarks"),
            favorites: dir.join("neodesk/explorer/favorites"),
            recycle_bin_unpinned: dir.join("neodesk/explorer/recycle-bin-unpinned"),
            first_run_done: dir.join("neodesk/explorer/first-run-done"),
        }
    }

    #[test]
    fn the_first_run_pins_the_defaults_after_the_bookmarks_once() {
        let dir = tempfile::tempdir().unwrap();
        let pins = pins(dir.path());
        let (music, pictures) = (dir.path().join("Music"), dir.path().join("Pictures"));
        std::fs::create_dir(&music).unwrap();
        std::fs::create_dir(&pictures).unwrap();
        pins.pin(&gio::File::for_path(&music).uri()).unwrap();
        let missing = dir.path().join("Videos");
        assert!(pins.pin_defaults_once(&[pictures.clone(), music.clone(), missing]).unwrap());
        let uris: Vec<String> = pins.folders().unwrap().into_iter().map(|p| p.uri).collect();
        let uri = |p: &Path| gio::File::for_path(p).uri().to_string();
        assert_eq!(uris, [uri(&music), uri(&pictures)]);
        pins.unpin(&uri(&pictures)).unwrap();
        assert!(!pins.pin_defaults_once(&[pictures]).unwrap(), "once");
        assert_eq!(pins.folders().unwrap().len(), 1);
    }

    #[test]
    fn the_recycle_bin_is_pinned_until_unpinned() {
        let dir = tempfile::tempdir().unwrap();
        let pins = pins(dir.path());
        assert!(pins.recycle_bin_pinned());
        pins.set_recycle_bin_pinned(false).unwrap();
        assert!(!pins.recycle_bin_pinned());
        pins.set_recycle_bin_pinned(true).unwrap();
        assert!(pins.recycle_bin_pinned());
    }

    #[test]
    fn pins_keep_other_apps_bookmarks_and_labels() {
        let dir = tempfile::tempdir().unwrap();
        let pins = pins(dir.path());
        std::fs::create_dir_all(dir.path().join("gtk-3.0")).unwrap();
        std::fs::write(&pins.bookmarks, "file:///srv/music Music%20box\nsftp://nas/share\n").unwrap();
        pins.pin("file:///home/u/Projects").unwrap();
        pins.pin("file:///home/u/Projects/").unwrap(); // the same folder
        assert_eq!(
            std::fs::read_to_string(&pins.bookmarks).unwrap(),
            "file:///srv/music Music%20box\nsftp://nas/share\nfile:///home/u/Projects\n"
        );
        assert_eq!(pins.folders().unwrap()[0].label.as_deref(), Some("Music%20box"));
        assert!(pins.is_pinned("file:///home/u/Projects").unwrap());
        pins.move_pin("file:///home/u/Projects", Some("file:///srv/music")).unwrap();
        assert_eq!(pins.folders().unwrap()[0].uri, "file:///home/u/Projects");
        pins.unpin("file:///srv/music").unwrap();
        assert_eq!(std::fs::read_to_string(&pins.bookmarks).unwrap(), "file:///home/u/Projects\nsftp://nas/share\n");
        assert!(pins.move_pin("file:///nowhere", None).is_err());
    }

    #[test]
    fn favorites_are_files_own_list_not_bookmarks() {
        let dir = tempfile::tempdir().unwrap();
        let pins = pins(dir.path());
        assert_eq!(pins.favorites().unwrap(), Vec::<String>::new());
        pins.add_favorite("file:///home/u/notes.txt").unwrap();
        pins.add_favorite("file:///home/u/notes.txt").unwrap();
        assert!(pins.is_favorite("file:///home/u/notes.txt").unwrap());
        assert!(!pins.bookmarks.exists(), "a favorite never goes into GTK's bookmarks");
        assert_eq!(std::fs::read_to_string(&pins.favorites).unwrap(), "file:///home/u/notes.txt\n");
        pins.remove_favorite("file:///home/u/notes.txt").unwrap();
        assert_eq!(std::fs::read_to_string(&pins.favorites).unwrap(), "");
    }

    #[test]
    fn the_lists_live_where_the_plan_says() {
        let dirs = paths::resolve_from(
            &[("HOME".to_owned(), "/home/u".to_owned())].into_iter().collect::<std::collections::HashMap<_, _>>(),
        )
        .unwrap();
        let pins = Pins::of(&dirs);
        assert_eq!(pins.bookmarks, PathBuf::from("/home/u/.config/gtk-3.0/bookmarks"));
        assert_eq!(pins.favorites, PathBuf::from("/home/u/.local/share/neodesk/explorer/favorites"));
    }
}
