// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Which files are photos, videos and music, by the ends of their names: one list for all of NeoDesk.

use std::io::Read;
use std::path::Path;

/// Photos and pictures.
pub const PICTURES: &[&str] =
    &["jpg", "jpeg", "jpe", "jfif", "png", "heic", "heif", "hif", "avif", "webp", "gif", "bmp", "tif", "tiff", "jxl"];
/// Photos as the sensor saw them, in the formats of the camera makers.
pub const RAW_PHOTOS: &[&str] = &[
    "raw", "dng", "cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "rw2", "raf", "orf", "pef", "srw", "x3f",
    "3fr", "fff", "iiq", "rwl", "dcr", "kdc", "mrw", "erf", "mef", "mos", "gpr",
];
/// Videos.
pub const VIDEOS: &[&str] = &[
    "mp4", "m4v", "f4v", "mov", "qt", "avi", "divx", "mkv", "webm", "mpg", "mpeg", "mpe", "vob", "mts", "m2ts", "m2t",
    "ts", "wmv", "asf", "flv", "ogv", "ogm", "3gp", "3g2", "rm", "rmvb", "dv", "mxf", "mk3d",
];
/// Music and other sound.
pub const AUDIO: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "spx", "wav", "m4a", "m4b", "m4r", "aac", "ac3", "dts", "aif", "aiff", "aifc",
    "au", "mp2", "wma", "mka", "amr", "tta", "wv",
];
/// Endings of videos that programs use too, for TypeScript.
const AMBIGUOUS: &[&str] = &["ts", "mts"];
/// An MPEG transport stream, which those videos are, is made of packets that all begin with this byte …
const SYNC: u8 = 0x47;
/// … and are this long; in front of each can be the time that a camera or a Blu-ray Disc has noted.
const PACKET: usize = 188;
const TIME: usize = 4;
/// So many packets are looked at: a program can have that byte, a `G`, in the first two places by chance.
const PACKETS: usize = 5;

/// What a file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// A photo or another picture.
    Picture,
    /// A video.
    Video,
    /// Music or other sound.
    Audio,
}

/// The kind of the file called `name`; `None` for all other files.
#[must_use]
pub fn kind_of(name: &Path) -> Option<MediaKind> {
    let extension = name.extension()?.to_str()?.to_ascii_lowercase();
    let is_in = |list: &[&str]| list.contains(&extension.as_str());
    if is_in(PICTURES) || is_in(RAW_PHOTOS) {
        Some(MediaKind::Picture)
    } else if is_in(VIDEOS) {
        Some(MediaKind::Video)
    } else if is_in(AUDIO) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

/// [`kind_of`] the file at `path`, which is looked into where the end of its name is not enough: `.ts` is a video, or
/// a program in TypeScript.
#[must_use]
pub fn kind_of_file(path: &Path) -> Option<MediaKind> {
    let kind = kind_of(path)?;
    let ambiguous = path.extension().is_some_and(|end| AMBIGUOUS.iter().any(|a| end.eq_ignore_ascii_case(a)));
    if !ambiguous {
        return Some(kind);
    }
    let mut head = Vec::new();
    let length = u64::try_from(PACKETS * (PACKET + TIME)).ok()?;
    std::fs::File::open(path).ok()?.take(length).read_to_end(&mut head).ok()?;
    let packets_after = |time: usize| (0..PACKETS).all(|i| head.get(i * (time + PACKET) + time) == Some(&SYNC));
    (packets_after(0) || packets_after(TIME)).then_some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_is_not_a_video() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let packets = |time: usize| {
            let mut packet = vec![0; time + PACKET];
            packet[time] = SYNC;
            packet.repeat(PACKETS)
        };
        let video = Some(MediaKind::Video);
        assert_eq!(kind_of_file(&write("recording.ts", &packets(0))), video);
        assert_eq!(kind_of_file(&write("00001.MTS", &packets(TIME))), video);
        assert_eq!(kind_of_file(&write("index.ts", b"Greeting = 'G';\n".repeat(40).as_slice())), None);
        assert_eq!(kind_of_file(&write("module.mts", b"export {};\n")), None);
        assert_eq!(kind_of_file(&write("empty.ts", b"")), None);
        // the others are what their names say, and are not read
        assert_eq!(kind_of_file(&folder.path().join("not there.mp4")), video);
        assert_eq!(kind_of_file(&folder.path().join("notes.txt")), None);
    }

    #[test]
    fn the_end_of_the_name_tells_the_kind() {
        assert_eq!(kind_of(Path::new("DCIM/100CANON/IMG_0001.JPG")), Some(MediaKind::Picture));
        assert_eq!(kind_of(Path::new("P1000001.RW2")), Some(MediaKind::Picture));
        assert_eq!(kind_of(Path::new("00001.m2ts")), Some(MediaKind::Video));
        assert_eq!(kind_of(Path::new("song.Mp3")), Some(MediaKind::Audio));
        for other in ["notes.txt", "INDEX.BDM", "jpg", "archive.tar.gz", ""] {
            assert_eq!(kind_of(Path::new(other)), None, "{other}");
        }
    }

    #[test]
    fn no_ending_is_in_two_lists() {
        let all: Vec<&str> = [PICTURES, RAW_PHOTOS, VIDEOS, AUDIO].concat();
        let mut seen = std::collections::HashSet::new();
        for extension in all {
            assert!(seen.insert(extension), "{extension} is listed twice");
            assert_eq!(extension, extension.to_ascii_lowercase());
        }
    }
}
