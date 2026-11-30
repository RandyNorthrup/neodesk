// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Clean up a drive (OPS-39, the part PROP-04's "Cleanup your drive contents" opens): Windows' Disk Cleanup for one
//! drive, listing what can be freed on it and how much: the drive's Recycle Bin, the thumbnail cache, temporary files
//! not changed for a week, and on the drive holding the user's cache that cache.
//!
//! Only the user's own files are counted or deleted: an entry another user owns is left, and so is everything below
//! it. Nothing here needs privileges (the system's package cache is not offered).

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use neodesk_core::paths::XdgDirs;

/// Windows' Disk Cleanup deletes temporary files not changed in this long ("over a week").
pub const TEMPORARY_AGE: Duration = Duration::from_hours(7 * 24);
/// `st_blocks` counts 512-byte blocks.
const BLOCK: u64 = 512;
const TRASH: &str = "Trash";
const TRASH_PARTS: [&str; 3] = ["files", "info", "expunged"];
const SHARED_TRASH: &str = ".Trash";
const THUMBNAILS: &str = "thumbnails";
const VAR_TMP: &str = "/var/tmp";
/// The process's own folder in `/proc`: owned by the user the process runs as.
const PROC_SELF: &str = "/proc/self";

/// What can be cleaned up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The drive's Recycle Bin.
    RecycleBin,
    /// Pictures of files made for the item list (the freedesktop thumbnail cache).
    Thumbnails,
    /// Temporary files not changed for a week.
    TemporaryFiles,
    /// What programs keep in the user's cache folder.
    Cache,
}

/// Which entries below a place go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// Everything the user owns.
    Everything,
    /// Files and links the user owns not changed since this moment (folders stay).
    ChangedBefore(SystemTime),
}

/// One thing Disk Cleanup lists: the folders whose contents it deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// What it is.
    pub kind: Kind,
    /// The folders whose contents go.
    pub folders: Vec<PathBuf>,
    /// Folders below them that stay (the thumbnails, listed apart from the rest of the cache).
    skip: Vec<PathBuf>,
    rule: Rule,
    owner: u32,
}

/// The user this process runs as.
///
/// # Errors
/// `/proc` cannot be read.
pub fn user() -> io::Result<u32> {
    Ok(std::fs::metadata(PROC_SELF)?.uid())
}

/// Whether `path` is on the filesystem `device` (and is there at all).
fn on(path: &Path, device: u64) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.dev() == device)
}

/// The places on the drive mounted at `mount_point` for user `owner` with folders `dirs`, at `now`; `temporary` are
/// the temporary folders (`$TMPDIR` or `/tmp`, and `/var/tmp`).
///
/// # Errors
/// The drive's mount point cannot be read.
pub fn places(
    mount_point: &Path,
    dirs: &XdgDirs,
    temporary: &[PathBuf],
    owner: u32,
    now: SystemTime,
) -> io::Result<Vec<Place>> {
    let device = std::fs::metadata(mount_point)?.dev();
    let place = |kind, folders: Vec<PathBuf>, skip, rule| {
        let folders: Vec<PathBuf> = folders.into_iter().filter(|f| on(f, device)).collect();
        (!folders.is_empty()).then_some(Place { kind, folders, skip, rule, owner })
    };
    let home_trash = dirs.data_home.join(TRASH);
    let trashes = [
        home_trash,
        mount_point.join(format!("{SHARED_TRASH}-{owner}")),
        mount_point.join(SHARED_TRASH).join(owner.to_string()),
    ];
    let bins = trashes.iter().flat_map(|trash| TRASH_PARTS.iter().map(move |part| trash.join(part))).collect();
    let thumbnails = dirs.cache_home.join(THUMBNAILS);
    let mut temporary_folders: Vec<PathBuf> = Vec::new();
    for folder in temporary {
        if !temporary_folders.contains(folder) {
            temporary_folders.push(folder.clone());
        }
    }
    let week_ago = now.checked_sub(TEMPORARY_AGE).unwrap_or(SystemTime::UNIX_EPOCH);
    Ok([
        place(Kind::RecycleBin, bins, Vec::new(), Rule::Everything),
        place(Kind::Thumbnails, vec![thumbnails.clone()], Vec::new(), Rule::Everything),
        place(Kind::TemporaryFiles, temporary_folders, Vec::new(), Rule::ChangedBefore(week_ago)),
        place(Kind::Cache, vec![dirs.cache_home.clone()], vec![thumbnails], Rule::Everything),
    ]
    .into_iter()
    .flatten()
    .collect())
}

/// The temporary folders: `$TMPDIR` (or `/tmp`) and `/var/tmp`.
#[must_use]
pub fn temporary_folders() -> Vec<PathBuf> {
    vec![std::env::temp_dir(), PathBuf::from(VAR_TMP)]
}

impl Place {
    /// Whether the entry with `meta` goes (the user's own, and old enough where age counts).
    fn goes(&self, meta: &std::fs::Metadata) -> bool {
        if meta.uid() != self.owner {
            return false;
        }
        match self.rule {
            Rule::Everything => true,
            Rule::ChangedBefore(moment) => {
                (meta.is_file() || meta.is_symlink()) && meta.modified().is_ok_and(|changed| changed < moment)
            }
        }
    }

    /// Every entry below the place's folders, deepest first, with its metadata; stops early when `stop` says so.
    fn walk(&self, stop: &dyn Fn() -> bool, mut each: impl FnMut(&Path, &std::fs::Metadata)) {
        for folder in &self.folders {
            let mut pending: Vec<(PathBuf, bool)> = Vec::new();
            let children = |folder: &Path| -> Vec<(PathBuf, bool)> {
                std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| (e.path(), false)).collect()
            };
            pending.extend(children(folder));
            while let Some((path, seen)) = pending.pop() {
                if stop() {
                    return;
                }
                if self.skip.contains(&path) {
                    continue;
                }
                let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
                if meta.uid() != self.owner {
                    continue; // another user's, and everything below it
                }
                if meta.is_dir() && !seen {
                    pending.push((path.clone(), true));
                    pending.extend(children(&path));
                    continue;
                }
                each(&path, &meta);
            }
        }
    }

    /// The space deleting it frees, in bytes (what its entries take on the disk).
    #[must_use]
    pub fn size(&self, stop: &dyn Fn() -> bool) -> u64 {
        let mut total = 0;
        self.walk(stop, |_, meta| {
            if self.goes(meta) && !meta.is_dir() {
                total += meta.blocks() * BLOCK;
            }
        });
        total
    }

    /// Delete it; what could not be deleted, with why. A folder emptied of everything is removed with it (not the
    /// place's own folders).
    #[must_use]
    pub fn delete(&self, stop: &dyn Fn() -> bool) -> Vec<(PathBuf, io::Error)> {
        let mut failed = Vec::new();
        self.walk(stop, |path, meta| {
            if !self.goes(meta) {
                return;
            }
            let removed = if meta.is_dir() { std::fs::remove_dir(path) } else { std::fs::remove_file(path) };
            match removed {
                Err(err) if meta.is_dir() && err.kind() == io::ErrorKind::DirectoryNotEmpty => {} // something stayed
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}                           // gone already
                Err(err) => failed.push((path.to_path_buf(), err)),
                Ok(()) => {}
            }
        });
        failed
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.join("home"),
            config_home: root.join("home/.config"),
            cache_home: root.join("home/.cache"),
            state_home: root.join("home/.local/state"),
            data_home: root.join("home/.local/share"),
            runtime_dir: None,
        }
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1u8; bytes]).unwrap();
    }

    fn age(path: &Path, days: u64) {
        let then = SystemTime::now() - Duration::from_hours(days * 24);
        fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
    }

    #[test]
    fn each_place_is_listed_with_what_deleting_it_frees() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        let tmp = root.path().join("tmp");
        write(&dirs.data_home.join("Trash/files/old.txt"), 5000);
        write(&dirs.data_home.join("Trash/info/old.txt.trashinfo"), 10);
        write(&dirs.cache_home.join("thumbnails/normal/a.png"), 3000);
        write(&dirs.cache_home.join("app/blob"), 9000);
        write(&tmp.join("new.tmp"), 100);
        write(&tmp.join("old.tmp"), 200);
        age(&tmp.join("old.tmp"), 8);
        let user = user().unwrap();
        let found = places(root.path(), &dirs, &[tmp.clone(), tmp.clone()], user, SystemTime::now()).unwrap();
        let kinds: Vec<Kind> = found.iter().map(|p| p.kind).collect();
        assert_eq!(kinds, [Kind::RecycleBin, Kind::Thumbnails, Kind::TemporaryFiles, Kind::Cache]);
        let size = |kind| found.iter().find(|p| p.kind == kind).unwrap().size(&|| false);
        let on_disk = |path: &Path| fs::symlink_metadata(path).unwrap().blocks() * BLOCK;
        assert_eq!(
            size(Kind::RecycleBin),
            on_disk(&dirs.data_home.join("Trash/files/old.txt"))
                + on_disk(&dirs.data_home.join("Trash/info/old.txt.trashinfo"))
        );
        assert_eq!(size(Kind::Thumbnails), on_disk(&dirs.cache_home.join("thumbnails/normal/a.png")));
        assert_eq!(size(Kind::Cache), on_disk(&dirs.cache_home.join("app/blob")), "the thumbnails are counted apart");
        assert_eq!(size(Kind::TemporaryFiles), on_disk(&tmp.join("old.tmp")), "only what is a week old");
        assert_eq!(found[2].folders, std::slice::from_ref(&tmp), "a folder named twice is one");
    }

    #[test]
    fn deleting_empties_a_place_and_leaves_the_rest() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        let tmp = root.path().join("tmp");
        write(&dirs.cache_home.join("thumbnails/normal/a.png"), 30);
        write(&dirs.cache_home.join("app/deep/blob"), 90);
        write(&tmp.join("keep/new.tmp"), 1);
        write(&tmp.join("old.tmp"), 1);
        age(&tmp.join("old.tmp"), 8);
        let found = places(root.path(), &dirs, std::slice::from_ref(&tmp), user().unwrap(), SystemTime::now()).unwrap();
        let place = |kind| found.iter().find(|p| p.kind == kind).unwrap();
        assert!(place(Kind::Cache).delete(&|| false).is_empty());
        assert!(!dirs.cache_home.join("app").exists(), "emptied folders go");
        assert!(dirs.cache_home.join("thumbnails/normal/a.png").exists(), "the thumbnails are not the cache");
        assert!(dirs.cache_home.exists(), "the place's own folder stays");
        assert!(place(Kind::Thumbnails).delete(&|| false).is_empty());
        assert!(!dirs.cache_home.join("thumbnails/normal").exists());
        assert!(place(Kind::TemporaryFiles).delete(&|| false).is_empty());
        assert!(!tmp.join("old.tmp").exists());
        assert!(tmp.join("keep/new.tmp").exists(), "a new temporary file and its folder stay");
    }

    #[test]
    fn another_users_files_and_another_drive_are_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let dirs = dirs(root.path());
        write(&dirs.cache_home.join("app/blob"), 10);
        let stranger = user().unwrap() + 1;
        let found = places(root.path(), &dirs, &[], stranger, SystemTime::now()).unwrap();
        let cache = found.iter().find(|p| p.kind == Kind::Cache).unwrap();
        assert_eq!(cache.size(&|| false), 0, "not the user's own: not counted");
        assert!(cache.delete(&|| false).is_empty());
        assert!(dirs.cache_home.join("app/blob").exists(), "nor deleted");
        // /proc is another filesystem: nothing of the temporary folder there is on this drive
        let elsewhere = places(root.path(), &dirs, &[PathBuf::from(PROC_SELF)], user().unwrap(), SystemTime::now());
        assert!(elsewhere.unwrap().iter().all(|p| p.kind != Kind::TemporaryFiles));
        assert!(places(&root.path().join("gone"), &dirs, &[], 0, SystemTime::now()).is_err());
    }
}
