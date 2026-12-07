// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Media file classification, natural-sorted sibling playlists, and duration formatting for `neodesk-player`.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "m4v", "ogv"];
const AUDIO_EXTS: &[&str] = &["mp3", "flac", "ogg", "opus", "wav", "m4a", "aac"];

/// High-level media category for UI presentation (video canvas vs. audio Now Playing card).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// Video container rendered via hardware-accelerated `gtk::Video`.
    Video,
    /// Audio-only track displayed with a frosted-glass Now Playing card.
    Audio,
}

/// Classify `path` as video or audio by extension, or `None` if unsupported.
#[must_use]
pub fn classify(path: &Path) -> Option<MediaKind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Video)
    } else if AUDIO_EXTS.contains(&ext.as_str()) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Text(String),
    Num(u128),
}

impl Ord for Part {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Num(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for Part {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn natural_key(name: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_ascii_digit() {
            let mut n = 0_u128;
            while let Some(&d) = chars.peek() {
                if let Some(v) = d.to_digit(10) {
                    n = n.saturating_mul(10).saturating_add(u128::from(v));
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push(Part::Num(n));
        } else {
            let mut text = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_ascii_digit() {
                    break;
                }
                for lower in ch.to_lowercase() {
                    text.push(lower);
                }
                chars.next();
            }
            parts.push(Part::Text(text));
        }
    }
    parts
}

/// Discover visible sibling media files in `path`'s directory in natural name order, always including `path`.
#[must_use]
pub fn sibling_playlist(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return vec![path.to_path_buf()];
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return vec![path.to_path_buf()];
    };
    let mut items: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let hidden = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
            !hidden && classify(p).is_some()
        })
        .collect();
    if !items.iter().any(|p| p == path) {
        items.push(path.to_path_buf());
    }
    items.sort_by_cached_key(|p| {
        let name = p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        natural_key(&name)
    });
    items
}

/// Format microseconds as `M:SS` or `H:MM:SS` (negative/zero clamped to `0:00`).
#[must_use]
pub fn format_time_us(micros: i64) -> String {
    let secs = u64::try_from(micros.max(0) / 1_000_000).unwrap_or(0);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_video_and_audio_extensions() {
        assert_eq!(classify(Path::new("clip.mp4")), Some(MediaKind::Video));
        assert_eq!(classify(Path::new("MOVIE.MKV")), Some(MediaKind::Video));
        assert_eq!(classify(Path::new("track.flac")), Some(MediaKind::Audio));
        assert_eq!(classify(Path::new("voice.opus")), Some(MediaKind::Audio));
        assert_eq!(classify(Path::new("photo.png")), None);
    }

    #[test]
    fn sibling_playlist_orders_naturally_and_skips_hidden() {
        let dir = tempfile::tempdir().ok();
        let Some(dir) = dir else { return };
        for name in ["clip 10.mp4", "clip 2.mp4", "clip 1.mp4", ".hidden.mp4", "notes.txt"] {
            let _ = std::fs::write(dir.path().join(name), b"");
        }
        let opened = dir.path().join("clip 2.mp4");
        let list = sibling_playlist(&opened);
        let names: Vec<String> =
            list.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        assert_eq!(names, ["clip 1.mp4", "clip 2.mp4", "clip 10.mp4"]);
    }

    #[test]
    fn formats_media_durations() {
        assert_eq!(format_time_us(-500), "0:00");
        assert_eq!(format_time_us(0), "0:00");
        assert_eq!(format_time_us(65_000_000), "1:05");
        assert_eq!(format_time_us(3_661_000_000), "1:01:01");
    }
}
