// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Sibling image discovery and natural sorting for `neodesk-view`.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use gtk::gio;

const IMAGE_MIME_PREFIX: &str = "image/";
const HIDDEN_PREFIX: char = '.';

/// One segment of a natural sort key: either case-folded text or an unsigned decimal integer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyPart {
    /// Non-digit text folded to lowercase.
    Text(String),
    /// Numeric value parsed from consecutive ASCII digits.
    Number(u128),
}

impl Ord for KeyPart {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Number(a), Self::Number(b)) => a.cmp(b),
            // Digits sort before letters when compared at the same position (matches Python's split parity).
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for KeyPart {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Natural sort key ordering `"img2"` before `"img10"` and ignoring case (`"B"` after `"a"`).
#[must_use]
pub fn natural_key(name: &str) -> Vec<KeyPart> {
    let mut parts = Vec::new();
    let mut chars = name.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            let mut value: u128 = 0;
            while let Some(&d) = chars.peek() {
                if let Some(digit) = d.to_digit(10) {
                    value = value.saturating_mul(10).saturating_add(u128::from(digit));
                    chars.next();
                } else {
                    break;
                }
            }
            parts.push(KeyPart::Number(value));
        } else {
            let mut text = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit() {
                    break;
                }
                for lower in c.to_lowercase() {
                    text.push(lower);
                }
                chars.next();
            }
            parts.push(KeyPart::Text(text));
        }
    }
    parts
}

/// Whether `name` is a non-hidden file whose GIO content type is an `image/*` MIME type.
#[must_use]
pub fn is_image_name(name: &str) -> bool {
    if name.starts_with(HIDDEN_PREFIX) {
        return false;
    }
    let (content_type, _uncertain) = gio::content_type_guess(Some(name), None);
    gio::content_type_get_mime_type(&content_type).is_some_and(|mime| mime.starts_with(IMAGE_MIME_PREFIX))
}

/// All visible images inside directory `dir`, in natural name order.
#[must_use]
pub fn images_in_dir(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut images: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|entry| entry.is_file() && entry.file_name().and_then(|n| n.to_str()).is_some_and(is_image_name))
        .collect();
    images.sort_by_cached_key(|p| {
        let name = p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        natural_key(&name)
    });
    images
}

/// All visible images beside `path` (absolute), always including `path` itself, in natural name order.
///
/// If the parent directory cannot be read, returns `[path]` so the requested image is still shown.
#[must_use]
pub fn folder_images(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return vec![path.to_path_buf()];
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return vec![path.to_path_buf()];
    };
    let mut images: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|entry| entry.file_name().and_then(|n| n.to_str()).is_some_and(is_image_name))
        .collect();
    if !images.iter().any(|existing| existing == path) {
        images.push(path.to_path_buf());
    }
    images.sort_by_cached_key(|p| {
        let name = p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        natural_key(&name)
    });
    images
}

/// Position `delta` images on from `index`, clamped at the first and last image (no wrapping).
#[must_use]
pub fn stepped(index: usize, delta: isize, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let last = count - 1;
    let moved = index.saturating_add_signed(delta);
    moved.min(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_counts_numbers_and_ignores_case() {
        let mut names = vec!["img10.png", "IMG2.png", "img1.png", "b.png", "A.png", "img2b.png"];
        names.sort_by_cached_key(|name| natural_key(name));
        assert_eq!(names, ["A.png", "b.png", "img1.png", "IMG2.png", "img2b.png", "img10.png"]);
    }

    #[test]
    fn images_recognised_and_hidden_or_other_types_excluded() {
        for name in ["photo.png", "photo.JPG", "photo.jpeg", "anim.gif", "pic.webp", "logo.svg", "scan.tiff"] {
            assert!(is_image_name(name), "{name} should be an image");
        }
        for name in ["notes.txt", "paper.pdf", "clip.mp4", "song.mp3", "README", ".hidden.png", "."] {
            assert!(!is_image_name(name), "{name} should not be an image");
        }
    }

    #[test]
    fn folder_images_lists_visible_images_and_keeps_opened_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["shot 10.png", "shot 2.jpg", "Shot 1.webp", ".secret.png", "notes.txt", "a.svg"] {
            std::fs::write(dir.path().join(name), b"").expect("write");
        }
        let opened = dir.path().join("shot 2.jpg");
        assert_eq!(
            folder_images(&opened),
            vec![
                dir.path().join("a.svg"),
                dir.path().join("Shot 1.webp"),
                dir.path().join("shot 2.jpg"),
                dir.path().join("shot 10.png"),
            ]
        );
        let hidden = dir.path().join(".secret.png");
        assert!(folder_images(&hidden).contains(&hidden));
        assert_eq!(images_in_dir(dir.path()).len(), 4);
    }

    #[test]
    fn stepped_clamps_at_bounds_without_wrapping() {
        assert_eq!(stepped(0, 1, 3), 1);
        assert_eq!(stepped(2, 1, 3), 2);
        assert_eq!(stepped(0, -1, 3), 0);
        assert_eq!(stepped(1, -1, 3), 0);
        assert_eq!(stepped(1, 99, 5), 4);
        assert_eq!(stepped(0, 1, 0), 0);
    }
}
