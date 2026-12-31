// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's own: importing the photos and videos of a memory card, a phone or a USB drive.
//!
//! People clear the card after an import, so what is not in the result must be said. A file counts as imported when
//! its copy is complete ([`copy_file`]: a temporary name until then, and the date goes with it) and the disk has it.
//! Cameras start their numbering again in every folder and on every card: a name that is taken is compared by its
//! contents, and a different photo gets a new name.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use neodesk_core::media::{self, MediaKind};

use crate::copy::{CopyError, copy_file};

/// Formats that only cameras write; the import takes them, although Media Player cannot play them.
const CAMERA_VIDEOS: &[&str] = &["360", "insv", "crm", "braw", "r3d"];
/// The same for photos (Insta360).
const CAMERA_PHOTOS: &[&str] = &["insp"];
/// Folders that Windows keeps on every drive: what was deleted there, and its own data.
const SYSTEM_FOLDERS: &[&str] = &["$recycle.bin", "recycler", "system volume information"];
/// How much two files are read at a time when they are compared.
const COMPARE_BYTES: usize = 64 << 10;

/// A photo or a video on the card.
#[derive(Debug)]
struct Found {
    path: PathBuf,
    is_video: bool,
    bytes: u64,
}

/// What is on a card.
#[derive(Debug, Default)]
pub struct Contents {
    found: Vec<Found>,
    others: usize,
    unread: Vec<io::Error>,
}

impl Contents {
    /// The size of all photos and videos together.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.found.iter().map(|f| f.bytes).sum()
    }
}

/// What an import did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Photos that were copied.
    pub photos: usize,
    /// Videos that were copied.
    pub videos: usize,
    /// Photos and videos that were there already.
    pub already: usize,
    /// Files on the card that are neither photos nor videos.
    pub others: usize,
    /// Photos, videos and folders that could not be read or copied.
    pub failed: usize,
    /// The first reason for that.
    pub reason: Option<io::Error>,
    /// The user canceled it.
    pub canceled: bool,
}

impl Outcome {
    fn fail(&mut self, count: usize, reason: io::Error) {
        self.failed += count;
        self.reason.get_or_insert(reason);
    }
}

fn is_video(path: &Path) -> Option<bool> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if CAMERA_VIDEOS.contains(&extension.as_str()) {
        return Some(true);
    }
    if CAMERA_PHOTOS.contains(&extension.as_str()) {
        return Some(false);
    }
    match media::kind_of(path)? {
        MediaKind::Video => Some(true),
        MediaKind::Picture => Some(false),
        MediaKind::Audio => None,
    }
}

/// Look through the card at `root`, all of it. Hidden files are left out: macOS puts a `._IMG_0001.JPG` beside every
/// photo, and phones keep their thumbnails and deleted photos in such folders.
#[must_use]
pub fn look_through(root: &Path, canceled: &dyn Fn() -> bool) -> Contents {
    let mut contents = Contents::default();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if canceled() {
            break;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(err) => {
                contents.unread.push(err);
                continue;
            }
        };
        for entry in entries {
            let looked = entry.and_then(|e| e.metadata().map(|m| (e, m))); // a link is not followed
            let (entry, metadata) = match looked {
                Ok(found) => found,
                Err(err) => {
                    contents.unread.push(err);
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if metadata.is_dir() {
                if !SYSTEM_FOLDERS.contains(&name.as_str()) {
                    folders.push(path);
                }
            } else if let Some(is_video) = is_video(&path).filter(|_| metadata.is_file()) {
                contents.found.push(Found { path, is_video, bytes: metadata.len() });
            } else {
                contents.others += 1;
            }
        }
    }
    contents.found.sort_by(|a, b| a.path.cmp(&b.path)); // the first of two equal names keeps its name
    contents
}

/// Copy the photos of `contents` into the folder `photos` and its videos into `videos`; both are made when needed.
/// `copied` is called with the size of each piece that is done.
#[must_use]
pub fn import(
    contents: &Contents,
    photos: &Path,
    videos: &Path,
    canceled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Outcome {
    let mut outcome = Outcome { others: contents.others, canceled: canceled(), ..Outcome::default() };
    for err in &contents.unread {
        outcome.fail(1, copy_of(err));
    }
    // the two folders may be on different disks: one that takes no more files does not end the import into the other
    let (mut no_photos, mut no_videos) = (None, None);
    for found in &contents.found {
        let (folder, full) = if found.is_video { (videos, &mut no_videos) } else { (photos, &mut no_photos) };
        let made = if full.is_none() { fs::create_dir_all(folder) } else { Ok(()) };
        match made.map_err(CopyError::Io).and_then(|()| place(found, folder, full.as_ref(), canceled, copied)) {
            Ok(false) => outcome.already += 1,
            Ok(true) if found.is_video => outcome.videos += 1,
            Ok(true) => outcome.photos += 1,
            Err(CopyError::Cancelled) => {
                outcome.canceled = true;
                break;
            }
            Err(CopyError::Io(err)) => {
                if takes_no_more(&err) {
                    full.get_or_insert(copy_of(&err));
                }
                outcome.fail(1, err);
            }
        }
    }
    // the card may be cleared as soon as the message appears: the disk must have the files by then
    for (folder, count) in [(photos, outcome.photos), (videos, outcome.videos)] {
        if count > 0
            && let Err(err) = File::open(folder).and_then(|f| Ok(rustix::fs::syncfs(f)?))
        {
            outcome.fail(count, err);
        }
    }
    outcome
}

/// Whether no other file can be copied to the same place after `err` either.
fn takes_no_more(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::ReadOnlyFilesystem)
}

fn copy_of(err: &io::Error) -> io::Error {
    err.raw_os_error().map_or_else(|| io::Error::from(err.kind()), io::Error::from_raw_os_error)
}

/// Copy `found` into `folder` under the first name that is free; `false` when the same file is there already. When
/// `folder` takes no more files, `full` says why, and a file that is not there already fails with it.
fn place(
    found: &Found,
    folder: &Path,
    full: Option<&io::Error>,
    canceled: &dyn Fn() -> bool,
    copied: &mut dyn FnMut(u64),
) -> Result<bool, CopyError> {
    let name = found.path.file_name().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut number = 1_u32;
    loop {
        if canceled() {
            return Err(CopyError::Cancelled);
        }
        let target = if number == 1 { folder.join(name) } else { folder.join(numbered(Path::new(name), number)) };
        if target.symlink_metadata().is_err() {
            if let Some(err) = full {
                return Err(CopyError::Io(copy_of(err)));
            }
            match copy_file(&found.path, &target, false, canceled, copied) {
                Ok(()) => return Ok(true),
                Err(CopyError::Io(err)) if err.kind() == io::ErrorKind::AlreadyExists => {} // came in the meantime
                Err(err) => return Err(err),
            }
        }
        if is_same(&found.path, &target, canceled)? {
            copied(found.bytes);
            return Ok(false);
        }
        number += 1;
    }
}

/// `IMG_0001.JPG` as `IMG_0001 (2).JPG`.
fn numbered(name: &Path, number: u32) -> std::ffi::OsString {
    let mut out = name.file_stem().unwrap_or_default().to_os_string();
    out.push(format!(" ({number})"));
    if let Some(extension) = name.extension() {
        out.push(".");
        out.push(extension);
    }
    out
}

/// Whether `other` is a file with the same contents as `one`. All of both is read, whatever their dates say: people
/// clear the card after "Nothing new to import", and cards with FAT32 count their dates in steps of two seconds.
fn is_same(one: &Path, other: &Path, canceled: &dyn Fn() -> bool) -> Result<bool, CopyError> {
    let of_other = fs::symlink_metadata(other)?; // a link is not the photo, whether it leads anywhere or not
    if !of_other.is_file() || of_other.len() != fs::metadata(one)?.len() {
        return Ok(false);
    }
    let (mut one, mut other) = (File::open(one)?, File::open(other)?);
    loop {
        if canceled() {
            return Err(CopyError::Cancelled);
        }
        let block = read_block(&mut one)?;
        if block != read_block(&mut other)? {
            return Ok(false);
        }
        if block.is_empty() {
            return Ok(true);
        }
    }
}

fn read_block(file: &mut File) -> io::Result<Vec<u8>> {
    let mut block = Vec::with_capacity(COMPARE_BYTES);
    file.take(COMPARE_BYTES as u64).read_to_end(&mut block)?;
    Ok(block)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::{Duration, SystemTime};

    use super::*;

    /// A card, and the folders for its photos and videos.
    struct Case {
        _all: tempfile::TempDir,
        card: PathBuf,
        photos: PathBuf,
        videos: PathBuf,
    }

    impl Case {
        fn new() -> Self {
            let all = tempfile::tempdir().unwrap();
            let (card, home) = (all.path().join("card"), all.path().join("home"));
            fs::create_dir_all(&card).unwrap();
            let (photos, videos) = (home.join("Pictures/Imports/CARD"), home.join("Videos/Imports/CARD"));
            Self { _all: all, card, photos, videos }
        }

        fn put(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.card.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }

        fn import(&self) -> Outcome {
            import(&look_through(&self.card, &|| false), &self.photos, &self.videos, &|| false, &mut |_| {})
        }
    }

    /// The files of `folder` with their contents, in the order of their names.
    fn listed(folder: &Path) -> Vec<(String, String)> {
        let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
        let mut all: Vec<_> = entries
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), fs::read_to_string(e.path()).unwrap_or_default()))
            .collect();
        all.sort();
        all
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn photos_with_the_same_name_all_arrive() {
        let case = Case::new();
        case.put("DCIM/100CANON/IMG_0001.JPG", "a red one");
        case.put("DCIM/101CANON/IMG_0001.JPG", "a blue one");
        case.put("DCIM/102CANON/IMG_0001.JPG", "a green one");
        let outcome = case.import();
        assert_eq!((outcome.photos, outcome.already, outcome.failed), (3, 0, 0));
        assert_eq!(
            listed(&case.photos),
            pairs(&[
                ("IMG_0001 (2).JPG", "a blue one"),
                ("IMG_0001 (3).JPG", "a green one"),
                ("IMG_0001.JPG", "a red one"),
            ])
        );
    }

    #[test]
    fn a_second_import_copies_only_what_is_new() {
        let case = Case::new();
        case.put("DCIM/100CANON/IMG_0001.JPG", "one");
        case.put("DCIM/101CANON/IMG_0001.JPG", "two");
        assert_eq!(case.import().photos, 2);
        case.put("DCIM/101CANON/IMG_0002.JPG", "three");
        let outcome = case.import();
        assert_eq!((outcome.photos, outcome.already, outcome.failed), (1, 2, 0));
        assert_eq!(listed(&case.photos).len(), 3);
    }

    #[test]
    fn another_card_of_the_same_camera_loses_nothing() {
        let case = Case::new();
        // the same size and the same date: only the contents tell them apart
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let photo = case.put("DCIM/100CANON/IMG_0001.ARW", "first card ");
        File::open(&photo).unwrap().set_modified(when).unwrap();
        assert_eq!(case.import().photos, 1);
        let photo = case.put("DCIM/100CANON/IMG_0001.ARW", "second card");
        File::open(&photo).unwrap().set_modified(when).unwrap();
        assert_eq!(case.import().photos, 1);
        assert_eq!(
            listed(&case.photos),
            pairs(&[("IMG_0001 (2).ARW", "second card"), ("IMG_0001.ARW", "first card ")])
        );
    }

    #[test]
    fn a_cut_off_copy_of_an_earlier_import_is_not_taken_for_the_photo() {
        let case = Case::new();
        case.put("DCIM/IMG_0001.JPG", "the whole photo");
        fs::create_dir_all(&case.photos).unwrap();
        fs::write(case.photos.join("IMG_0001.JPG"), "the who").unwrap();
        assert_eq!(case.import().photos, 1);
        assert_eq!(listed(&case.photos)[0], ("IMG_0001 (2).JPG".to_owned(), "the whole photo".to_owned()));
    }

    #[test]
    fn a_difference_anywhere_is_found_although_size_and_date_are_the_same() {
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        for at in [0, 1, COMPARE_BYTES + 5, COMPARE_BYTES * 3 - 1, COMPARE_BYTES * 5 - 1] {
            let case = Case::new();
            let mut contents = vec![b'7'; COMPARE_BYTES * 5];
            let photo = case.card.join("1.DNG");
            fs::write(&photo, &contents).unwrap();
            File::open(&photo).unwrap().set_modified(when).unwrap();
            assert_eq!(case.import().photos, 1);
            assert_eq!(case.import().already, 1);
            contents[at] = b'8';
            fs::write(&photo, &contents).unwrap();
            File::open(&photo).unwrap().set_modified(when).unwrap();
            assert_eq!(case.import().photos, 1, "a difference at {at}");
        }
    }

    #[test]
    fn a_link_with_the_name_of_a_photo_is_left_alone() {
        let case = Case::new();
        let photo = case.put("1.JPG", "one");
        case.put("2.JPG", "two");
        fs::create_dir_all(&case.photos).unwrap();
        std::os::unix::fs::symlink(&photo, case.photos.join("1.JPG")).unwrap(); // to the card, soon cleared
        std::os::unix::fs::symlink("nowhere", case.photos.join("2.JPG")).unwrap();
        let outcome = case.import();
        assert_eq!((outcome.photos, outcome.already, outcome.failed), (2, 0, 0));
        assert!(case.photos.join("1 (2).JPG").symlink_metadata().unwrap().is_file());
        assert!(case.photos.join("2 (2).JPG").symlink_metadata().unwrap().is_file());
    }

    #[test]
    fn a_full_disk_fails_only_what_is_not_there_yet() {
        let case = Case::new();
        case.put("1.JPG", "one");
        assert_eq!(case.import().photos, 1);
        case.put("2.JPG", "two");
        let full = io::Error::from(io::ErrorKind::StorageFull);
        let tried = look_through(&case.card, &|| false).found.into_iter().map(|found| {
            match place(&found, &case.photos, Some(&full), &|| false, &mut |_| {}) {
                Ok(copied) => Ok(copied),
                Err(CopyError::Io(err)) => Err(err.kind()),
                Err(CopyError::Cancelled) => unreachable!(),
            }
        });
        assert_eq!(tried.collect::<Vec<_>>(), [Ok(false), Err(io::ErrorKind::StorageFull)]);
        assert_eq!(listed(&case.photos), pairs(&[("1.JPG", "one")]));
    }

    #[test]
    fn every_photo_format_of_a_camera_is_taken_and_the_rest_is_counted() {
        let case = Case::new();
        let photos =
            ["a.JPG", "b.HEIC", "c.CR3", "d.NEF", "e.ARW", "f.RW2", "g.ORF", "h.RAF", "i.DNG", "j.TIF", "k.HIF"];
        let videos = ["a.MP4", "b.MOV", "c.m4v", "d.3gp", "e.MTS", "f.m2ts", "g.mpg", "h.AVI", "i.insv"];
        for name in photos.iter().chain(&videos) {
            case.put(&format!("DCIM/{name}"), name);
        }
        for name in ["DCIM/IMG_0001.THM", "PRIVATE/AVCHD/BDMV/INDEX.BDM", "MISC/notes.txt"] {
            case.put(name, name);
        }
        for left_out in ["DCIM/._a.JPG", ".Trashes/old.JPG", "$RECYCLE.BIN/$R1.JPG", "DCIM/.thumbnails/1.jpg"] {
            case.put(left_out, "not a photo of the user");
        }
        let outcome = case.import();
        assert_eq!((outcome.photos, outcome.videos, outcome.others), (photos.len(), videos.len(), 3));
        assert_eq!(listed(&case.photos).len(), photos.len());
        assert_eq!(listed(&case.videos).len(), videos.len());
    }

    #[test]
    fn a_large_card_arrives_completely() {
        const MANY: usize = 6_000;
        let case = Case::new();
        for n in 0..MANY {
            case.put(&format!("DCIM/{:03}/IMG_{n:05}.JPG", 100 + n / 1000), "x");
        }
        assert_eq!(case.import().photos, MANY);
        assert_eq!(listed(&case.photos).len(), MANY);
    }

    #[test]
    fn a_photo_that_cannot_be_copied_is_reported_and_the_others_arrive() {
        let case = Case::new();
        for name in ["1.JPG", "2.JPG", "3.JPG"] {
            case.put(name, name);
        }
        let contents = look_through(&case.card, &|| false);
        fs::remove_file(case.card.join("2.JPG")).unwrap();
        let outcome = import(&contents, &case.photos, &case.videos, &|| false, &mut |_| {});
        assert_eq!((outcome.photos, outcome.failed), (2, 1));
        assert_eq!(outcome.reason.map(|e| e.kind()), Some(io::ErrorKind::NotFound));
    }

    #[test]
    fn nothing_counts_as_imported_when_there_is_no_place_for_it() {
        let case = Case::new();
        case.put("1.JPG", "1");
        case.put("2.MP4", "2");
        fs::create_dir_all(case.photos.parent().unwrap()).unwrap();
        fs::write(&case.photos, "a file where the folder should be").unwrap();
        let outcome = case.import();
        assert_eq!((outcome.photos, outcome.videos, outcome.failed), (0, 1, 1));
        assert!(outcome.reason.is_some());
    }

    #[test]
    fn cancel_leaves_only_complete_files_and_the_dates_are_kept() {
        let case = Case::new();
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        for name in ["1.JPG", "2.JPG", "3.JPG"] {
            File::open(case.put(name, name)).unwrap().set_modified(when).unwrap();
        }
        let done = Cell::new(0_u64);
        let contents = look_through(&case.card, &|| false);
        assert_eq!(contents.bytes(), 15);
        let outcome = import(&contents, &case.photos, &case.videos, &|| done.get() > 0, &mut |bytes| {
            done.set(done.get() + bytes);
        });
        assert!(outcome.canceled);
        assert_eq!((outcome.photos, outcome.failed), (1, 0));
        assert_eq!(listed(&case.photos), pairs(&[("1.JPG", "1.JPG")]));
        assert_eq!(fs::metadata(case.photos.join("1.JPG")).unwrap().modified().unwrap(), when);
    }

    #[test]
    fn the_progress_reaches_the_whole_also_for_files_that_are_there() {
        let case = Case::new();
        case.put("1.JPG", "one");
        case.put("2.JPG", "three");
        for _ in 0..2 {
            let contents = look_through(&case.card, &|| false);
            let mut done = 0;
            let _ = import(&contents, &case.photos, &case.videos, &|| false, &mut |bytes| done += bytes);
            assert_eq!(done, contents.bytes());
        }
    }
}
