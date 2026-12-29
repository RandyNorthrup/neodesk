// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Which files are photos, videos and music, by the ends of their names: one list for all of NeoDesk.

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
    "ts", "wmv", "asf", "flv", "ogv", "ogm", "3gp", "3g2", "rm", "rmvb", "dv", "mxf",
];
/// Music and other sound.
pub const AUDIO: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "spx", "wav", "m4a", "m4b", "aac", "ac3", "dts", "aif", "aiff", "au", "mp2",
    "wma", "mka", "amr", "tta", "wv",
];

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

#[cfg(test)]
mod tests {
    use super::*;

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
