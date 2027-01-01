// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The UI kit every surface is built from: the stylesheet, accessible names, layer surfaces, the glass widgets,
//! the full-screen overlay, the flip card, the GPU-drawn orb and the prompt.

pub mod a11y;
pub mod flip;
pub mod gl;
pub mod glass;
pub mod layer;
pub mod orb;
pub mod overlay;
pub mod pictures;
pub mod pointing;
pub mod prompt;
pub mod rehearse;
pub mod style;
pub mod warmup;

use std::path::Path;

/// Load a GTK 4 [`gtk::Image`] at `pixel_size` from either an absolute filesystem path
/// (or `file://` URI, as emitted by Windows/Android `.desktop` launchers) or a Freedesktop
/// icon theme name, preferring full-color regular artwork for non-symbolic names (`#168`).
#[must_use]
pub fn image_from_icon(spec: &str, pixel_size: i32) -> Option<gtk::Image> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_str = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    if path_str.starts_with('/') {
        let path = Path::new(path_str);
        if path.is_file() {
            let image = gtk::Image::from_file(path);
            image.set_pixel_size(pixel_size);
            return Some(image);
        }
        return None;
    }
    if !trimmed.ends_with("-symbolic")
        && let Some(display) = gtk::gdk::Display::default()
    {
        let theme = gtk::IconTheme::for_display(&display);
        if theme.has_icon(trimmed) {
            let paintable = theme.lookup_icon(
                trimmed,
                &[],
                pixel_size.max(64),
                1,
                gtk::TextDirection::None,
                gtk::IconLookupFlags::FORCE_REGULAR,
            );
            let image = gtk::Image::from_paintable(Some(&paintable));
            image.set_pixel_size(pixel_size);
            return Some(image);
        }
    }
    let image = gtk::Image::from_icon_name(trimmed);
    image.set_pixel_size(pixel_size);
    Some(image)
}
