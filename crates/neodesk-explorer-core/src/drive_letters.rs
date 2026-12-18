// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Drive letters, as Windows gives them (NAV-13, decision Q13): the system drive is C:, other drives take D:, E: …
//! in the order they are first seen, and each drive keeps its letter from then on, across re-plugs and restarts.
//! Paths stay real Linux paths underneath; a letter only names a drive's mount point, and `C:\…` typed in the
//! address bar is read back through it.
//!
//! A drive is known by what stays the same about it: a block filesystem by its filesystem UUID (`uuid:…`, as
//! `/dev/disk/by-uuid` names it), anything else by where it is mounted from (`uri:smb://server/share`,
//! `uri:mtp://…`), never by its device node or mount point, which change from one plug to the next
//! (reports/files-spike-drive-letters.md).
//!
//! Windows' mount manager remembers one volume per letter and gives a new volume the first letter nobody holds.
//! When every letter from D: to Z: is held, Windows gives none; File Explorer instead takes over the letter of the
//! drive that is absent and was seen longest ago, so a new stick is never left without a letter.
//!
//! The letters are kept in a small text file (`$XDG_STATE_HOME/neodesk/explorer/drive-letters`), one per line:
//! `LETTER<TAB>ID<TAB>LAST-SEEN`, where LAST-SEEN orders the drives by when each was last present.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// The system drive's letter.
pub const SYSTEM_LETTER: char = 'C';
/// The letters other drives take, in order (A: and B: stay with the floppy drives Windows reserves them for).
const LETTERS: std::ops::RangeInclusive<char> = 'D'..='Z';
const COMMENT: &str = "# File Explorer's drive letters (LETTER<TAB>ID<TAB>LAST-SEEN); written by File Explorer.";
const FIELDS: usize = 3;
const FILESYSTEM: &str = "uuid:";
const LOCATION: &str = "uri:";

/// What stays the same about a drive from one plug to the next.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DriveId(String);

impl DriveId {
    /// A block filesystem, by its UUID as `/dev/disk/by-uuid` names it (None for an empty or unprintable one).
    #[must_use]
    pub fn filesystem(uuid: &str) -> Option<Self> {
        Self::parse(&format!("{FILESYSTEM}{uuid}"))
    }

    /// A drive without a filesystem UUID (network shares, phones, cameras), by the location it is mounted from.
    #[must_use]
    pub fn location(uri: &str) -> Option<Self> {
        Self::parse(&format!("{LOCATION}{uri}"))
    }

    /// An id as the state file holds it: `uuid:…` or `uri:…`, printable and without whitespace.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix(FILESYSTEM).or_else(|| text.strip_prefix(LOCATION))?;
        let printable = !rest.is_empty() && rest.chars().all(|c| !c.is_whitespace() && !c.is_control());
        printable.then(|| Self(text.to_owned()))
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A drive that is present now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    /// What identifies it.
    pub id: DriveId,
    /// Whether it holds the system (the root filesystem): it is C:.
    pub system: bool,
}

/// Why a state file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateError {
    /// The line (from 1).
    pub line: usize,
    /// What is wrong with it.
    pub reason: &'static str,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "drive letters, line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for StateError {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Held {
    id: DriveId,
    seen: u64,
}

/// The letters drives hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Letters {
    held: BTreeMap<char, Held>,
}

impl Letters {
    /// Read a state file's text.
    ///
    /// # Errors
    /// A line that is not `LETTER<TAB>ID<TAB>LAST-SEEN` with a letter from C to Z, a valid id and a number, or a
    /// letter or id given twice.
    pub fn parse(text: &str) -> Result<Self, StateError> {
        let mut letters = Self::default();
        for (index, line) in text.lines().enumerate() {
            let error = |reason| StateError { line: index + 1, reason };
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() != FIELDS {
                return Err(error("not LETTER, ID and LAST-SEEN separated by tabs"));
            }
            let mut chars = fields[0].chars();
            let letter = match (chars.next(), chars.next()) {
                (Some(letter), None) if letter == SYSTEM_LETTER || LETTERS.contains(&letter) => letter,
                _ => return Err(error("not a drive letter from C to Z")),
            };
            let id = DriveId::parse(fields[1]).ok_or_else(|| error("not a drive id (uuid:… or uri:…)"))?;
            let seen = fields[2].parse().map_err(|_| error("LAST-SEEN is not a whole number"))?;
            if letters.held.values().any(|held| held.id == id) {
                return Err(error("the drive holds two letters"));
            }
            if letters.held.insert(letter, Held { id, seen }).is_some() {
                return Err(error("the letter is given twice"));
            }
        }
        Ok(letters)
    }

    /// The state file's text.
    #[must_use]
    pub fn render(&self) -> String {
        let lines = self.held.iter().map(|(letter, held)| format!("{letter}\t{}\t{}\n", held.id.as_str(), held.seen));
        std::iter::once(format!("{COMMENT}\n")).chain(lines).collect()
    }

    /// The letter `id` holds, if any.
    #[must_use]
    pub fn letter_of(&self, id: &DriveId) -> Option<char> {
        self.held.iter().find(|(_, held)| &held.id == id).map(|(letter, _)| *letter)
    }

    /// The drive holding `letter`, if any.
    #[must_use]
    pub fn drive_at(&self, letter: char) -> Option<&DriveId> {
        self.held.get(&letter.to_ascii_uppercase()).map(|held| &held.id)
    }

    /// Explicitly pin `id` to `letter` (e.g. a user-mapped network drive `Z:` from `network-drives.toml`).
    /// Never overwrites the system letter `C:`.
    pub fn pin_letter(&mut self, letter: char, id: DriveId) {
        let up = letter.to_ascii_uppercase();
        if !LETTERS.contains(&up) {
            return;
        }
        let now = self.held.values().map(|held| held.seen).max().map_or(1, |seen| seen + 1);
        self.held.retain(|l, held| *l == SYSTEM_LETTER || held.id != id);
        self.held.insert(up, Held { id, seen: now });
    }

    /// Give every present drive its letter, remembering new ones; the letters, in the order of `present`.
    ///
    /// The system drive is C:. A drive that holds a letter keeps it. A new drive takes the first letter from D:
    /// that nobody holds, or else the letter of the absent drive seen longest ago; it gets none only when every
    /// letter is held by a present drive.
    pub fn assign(&mut self, present: &[Drive]) -> Vec<Option<char>> {
        let now = self.held.values().map(|held| held.seen).max().map_or(0, |seen| seen + 1);
        if let Some(system) = present.iter().find(|drive| drive.system) {
            self.held.retain(|letter, held| *letter == SYSTEM_LETTER || held.id != system.id);
            self.held.insert(SYSTEM_LETTER, Held { id: system.id.clone(), seen: now });
        }
        for drive in present.iter().filter(|drive| !drive.system) {
            if let Some(letter) = self.letter_of(&drive.id).filter(|letter| *letter != SYSTEM_LETTER) {
                self.held.insert(letter, Held { id: drive.id.clone(), seen: now });
            } else if let Some(letter) = self.free_letter(present) {
                self.held.insert(letter, Held { id: drive.id.clone(), seen: now });
            }
        }
        present.iter().map(|drive| self.letter_of(&drive.id)).collect()
    }

    fn free_letter(&self, present: &[Drive]) -> Option<char> {
        let unheld = LETTERS.clone().find(|letter| !self.held.contains_key(letter));
        unheld.or_else(|| {
            self.held
                .iter()
                .filter(|(letter, held)| LETTERS.contains(*letter) && !present.iter().any(|d| d.id == held.id))
                .min_by_key(|(_, held)| held.seen)
                .map(|(letter, _)| *letter)
        })
    }
}

/// What a Windows-style location typed in the address bar means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    /// A real path: `E:\Photos\2026` read through E:'s mount point.
    Path(PathBuf),
    /// A network share, `\\server\share\rest`: SMB on Linux (the caller makes the `smb://` URI with GLib's escaping).
    Network {
        /// The computer.
        server: String,
        /// The share and the folders below it.
        segments: Vec<String>,
    },
}

/// Read `text` as a Windows location (`X:\…`, `X:/…`, `X:` or `\\server\share\…`), with `mount_point` giving a
/// letter's mount point; None when it is not one, or names a letter no present drive holds.
pub fn parse_windows_location(text: &str, mount_point: impl Fn(char) -> Option<PathBuf>) -> Option<Typed> {
    if let Some(rest) = text.strip_prefix("\\\\") {
        let mut segments = rest.split(['\\', '/']).filter(|s| !s.is_empty()).map(str::to_owned);
        let server = segments.next()?;
        return Some(Typed::Network { server, segments: segments.collect() });
    }
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?.to_ascii_uppercase();
    let rest = chars.as_str().strip_prefix(':')?;
    if !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
        return None; // `C:folder` is relative to a drive's current folder: no meaning here
    }
    let mut path = mount_point(letter)?;
    for part in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
        if part == ".." {
            if !path.pop() {
                return None;
            }
        } else if part != "." {
            path.push(part);
        }
    }
    Some(Typed::Path(path))
}

/// The letter-prefixed form of `path` on the drive mounted at `mount_point` with `letter` (`/media/stick/a` on E:
/// at `/media/stick` is `E:\a`); None when the path is not on that drive.
#[must_use]
pub fn windows_form(path: &Path, letter: char, mount_point: &Path) -> Option<String> {
    let rest = path.strip_prefix(mount_point).ok()?;
    let parts: Vec<String> = rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    Some(format!("{}:\\{}", letter.to_ascii_uppercase(), parts.join("\\")))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Drive, DriveId, Letters, StateError, Typed, parse_windows_location, windows_form};

    fn id(uuid: &str) -> DriveId {
        DriveId::filesystem(uuid).unwrap_or_else(|| DriveId(String::new()))
    }

    fn drive(uuid: &str) -> Drive {
        Drive { id: id(uuid), system: false }
    }

    fn system(uuid: &str) -> Drive {
        Drive { id: id(uuid), system: true }
    }

    #[test]
    fn the_system_drive_is_c_and_others_follow_in_order_of_first_sight() {
        let mut letters = Letters::default();
        assert_eq!(
            letters.assign(&[drive("usb-1"), system("root"), drive("usb-2")]),
            [Some('D'), Some('C'), Some('E')]
        );
        assert_eq!(letters.assign(&[system("root"), drive("usb-3")]), [Some('C'), Some('F')]);
    }

    #[test]
    fn a_replugged_drive_keeps_its_letter() {
        let mut letters = Letters::default();
        letters.assign(&[system("root"), drive("a"), drive("b")]);
        assert_eq!(letters.assign(&[system("root"), drive("b")]), [Some('C'), Some('E')]);
        assert_eq!(letters.assign(&[system("root"), drive("c")]), [Some('C'), Some('F')], "D: stays a's");
        assert_eq!(letters.assign(&[system("root"), drive("a"), drive("c")]), [Some('C'), Some('D'), Some('F')]);
    }

    #[test]
    fn letters_survive_a_restart_through_the_state_file() {
        let mut letters = Letters::default();
        letters.assign(&[system("root"), drive("a"), drive("b")]);
        let text = letters.render();
        let mut again = Letters::parse(&text).unwrap_or_default();
        assert_eq!(again, letters);
        assert_eq!(again.assign(&[drive("b"), system("root")]), [Some('E'), Some('C')]);
        assert_eq!(again.drive_at('e'), Some(&id("b")));
    }

    #[test]
    fn a_new_system_drive_takes_c_and_the_old_one_becomes_an_ordinary_drive() {
        let mut letters = Letters::default();
        letters.assign(&[system("old")]);
        assert_eq!(letters.assign(&[system("new"), drive("old")]), [Some('C'), Some('D')]);
        assert_eq!(letters.letter_of(&id("new")), Some('C'));
    }

    #[test]
    fn when_every_letter_is_held_the_absent_drive_seen_longest_ago_gives_up_its_letter() {
        let mut letters = Letters::default();
        letters.assign(&[system("root")]);
        for n in 0..23 {
            letters.assign(&[system("root"), drive(&format!("stick-{n}"))]);
        }
        assert_eq!(letters.drive_at('Z'), Some(&id("stick-22")));
        letters.assign(&[system("root"), drive("stick-0")]); // D:'s stick seen again: E:'s is now the oldest
        assert_eq!(letters.assign(&[system("root"), drive("new")]), [Some('C'), Some('E')]);
        assert_eq!(letters.letter_of(&id("stick-1")), None);
        assert_eq!(letters.letter_of(&id("stick-0")), Some('D'));
    }

    #[test]
    fn a_drive_gets_no_letter_only_when_every_letter_is_held_by_a_present_drive() {
        let mut letters = Letters::default();
        let mut present = vec![system("root")];
        present.extend((0..23).map(|n| drive(&format!("d{n}"))));
        letters.assign(&present);
        present.push(drive("one-too-many"));
        assert_eq!(letters.assign(&present).last(), Some(&None));
    }

    #[test]
    fn ids_name_filesystems_or_locations_and_nothing_else() {
        assert_eq!(DriveId::filesystem("A1B2-C3D4").map(|i| i.as_str().to_owned()), Some("uuid:A1B2-C3D4".into()));
        assert_eq!(
            DriveId::location("smb://nas/photos").map(|i| i.as_str().to_owned()),
            Some("uri:smb://nas/photos".into())
        );
        assert_eq!(DriveId::filesystem(""), None);
        assert_eq!(DriveId::filesystem("has space"), None);
        assert_eq!(DriveId::filesystem("tab\there"), None);
        assert_eq!(DriveId::parse("/dev/sdb1"), None);
    }

    #[test]
    fn garbled_state_files_are_rejected_with_the_line() {
        let cases = [
            ("D\tuuid:a\n", 1, "not LETTER, ID and LAST-SEEN separated by tabs"),
            ("# c\nB\tuuid:a\t1\n", 2, "not a drive letter from C to Z"),
            ("DE\tuuid:a\t1\n", 1, "not a drive letter from C to Z"),
            ("D\t/dev/sdb1\t1\n", 1, "not a drive id (uuid:… or uri:…)"),
            ("D\tuuid:a\tsoon\n", 1, "LAST-SEEN is not a whole number"),
            ("D\tuuid:a\t1\nE\tuuid:a\t2\n", 2, "the drive holds two letters"),
            ("D\tuuid:a\t1\nD\tuuid:b\t2\n", 2, "the letter is given twice"),
        ];
        for (text, line, reason) in cases {
            assert_eq!(Letters::parse(text), Err(StateError { line, reason }), "{text:?}");
        }
        assert_eq!(Letters::parse("").map(|l| l.render()), Ok(Letters::default().render()));
    }

    #[test]
    fn typed_windows_locations_become_real_paths_or_shares() {
        let mounts = |letter: char| match letter {
            'C' => Some(PathBuf::from("/")),
            'E' => Some(PathBuf::from("/run/media/me/STICK")),
            _ => None,
        };
        let path = |p: &str| Some(Typed::Path(PathBuf::from(p)));
        assert_eq!(parse_windows_location("C:\\home\\me\\Documents", mounts), path("/home/me/Documents"));
        assert_eq!(parse_windows_location("e:/Photos/2026", mounts), path("/run/media/me/STICK/Photos/2026"));
        assert_eq!(parse_windows_location("E:", mounts), path("/run/media/me/STICK"));
        assert_eq!(parse_windows_location("E:\\a\\..\\b\\.", mounts), path("/run/media/me/STICK/b"));
        assert_eq!(parse_windows_location("C:\\..", mounts), None, "nothing above the root");
        assert_eq!(parse_windows_location("F:\\x", mounts), None, "no drive holds F:");
        assert_eq!(parse_windows_location("C:folder", mounts), None);
        assert_eq!(parse_windows_location("/home/me", mounts), None);
        assert_eq!(
            parse_windows_location("\\\\nas\\photos\\2026", mounts),
            Some(Typed::Network { server: "nas".into(), segments: vec!["photos".into(), "2026".into()] })
        );
        assert_eq!(parse_windows_location("\\\\", mounts), None);
    }

    #[test]
    fn real_paths_are_shown_with_their_drive_letter() {
        let stick = PathBuf::from("/run/media/me/STICK");
        assert_eq!(windows_form(&stick.join("Photos/a.jpg"), 'e', &stick), Some("E:\\Photos\\a.jpg".into()));
        assert_eq!(windows_form(&stick, 'E', &stick), Some("E:\\".into()));
        assert_eq!(windows_form(&PathBuf::from("/home"), 'E', &stick), None);
    }
}
