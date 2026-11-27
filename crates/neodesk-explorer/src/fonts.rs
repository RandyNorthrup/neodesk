// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's text face (THEME-10, Q5): Selawik, Microsoft's open-licence face with Segoe UI's measurements, in
//! place of Segoe UI Variable (Files' `Constants.Appearance.StandardFont`), whose licence is Windows' alone. Files
//! itself ships no face (Windows has Segoe); File Explorer ships Selawik 1.01 (SIL Open Font License 1.1,
//! `fonts/OFL.txt`, NOTICE.md) and gives it to this process's font map only: no other program sees it, and nothing
//! is put in the user's fonts.
//!
//! Selawik 1.01 has five faces; Semilight is not given, as its weight is Light's (300): with both, the font map would
//! take either for a light text. `WinUI`'s text styles use Regular, `SemiBold` and Bold, and Files' samples Light.

use std::path::Path;

use gtk::{glib, pango};

/// The installed faces, relative to the program's folder (`/usr/bin` → `/usr/share/…`).
pub const INSTALLED: &str = "../share/neodesk/explorer/fonts";
/// The faces given: Regular, `SemiBold`, Bold and Light.
pub const FACES: [&str; 4] = ["selawk.ttf", "selawksb.ttf", "selawkb.ttf", "selawkl.ttf"];
/// The family they make.
pub const FAMILY: &str = "Selawik";

/// Give the faces to `font_map`. A face that is missing or cannot be read is told in the log; text then falls back to
/// the next family of Files' list (`ContentControlThemeFontFamily`).
pub fn register(font_map: &pango::FontMap) {
    let folders = crate::icons::asset_folders(INSTALLED, "fonts");
    let mut given = 0;
    for face in FACES {
        let Some(file) = folders.iter().map(|folder| folder.join(face)).find(|file| file.is_file()) else { continue };
        match add(font_map, &file) {
            Ok(()) => given += 1,
            Err(err) => glib::g_warning!("neodesk-explorer", "{}: {err}", file.display()),
        }
    }
    if given < FACES.len() {
        glib::g_warning!(
            "neodesk-explorer",
            "{given} of {FAMILY}'s {} faces found: text may be drawn in another face",
            FACES.len()
        );
    }
}

fn add(font_map: &pango::FontMap, file: &Path) -> Result<(), glib::Error> {
    pango::prelude::FontMapExt::add_font_file(font_map, file)
}
