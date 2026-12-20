// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The theme engine: the five themes' tokens and colour maths ([`model`]), turning a user's colour literals into
//! references ([`literals`]), the renderers ([`render`], [`templates`]) and applying a theme to the desktop with
//! one-time backups and byte-identical restore ([`apply`]).

use std::env;
use std::path::{Path, PathBuf};

use crate::{config, paths};

pub mod apply;
pub mod literals;
pub mod model;
mod pattern;
pub mod recolour;
pub mod render;
pub mod templates;

/// System directory where NeoDesk installs its built-in per-theme wallpapers (`neodesk-<theme>.png`).
pub const SYSTEM_WALLPAPERS_DIR: &str = "/usr/share/backgrounds/neodesk";
/// Optional environment override for the built-in wallpapers directory (used in tests and dev sessions).
pub const WALLPAPERS_ENV_VAR: &str = "NEODESK_WALLPAPERS_DIR";
/// Outer backdrop colour behind NeoDesk's built-in Arc Burst Eclipse wallpapers (pure black for seamless Fit/Cover
/// across every aspect ratio from 32:9 ultrawide to portrait screens).
pub const BUILTIN_WALLPAPER_BACKDROP: &str = "#000000";

/// Expected filename (`neodesk-<theme>.png`) for a built-in NeoDesk theme, or `None` for unknown theme keys.
#[must_use]
pub fn builtin_wallpaper_filename(theme: &str) -> Option<String> {
    let trimmed = theme.trim();
    config::THEME_NAMES.contains(&trimmed).then(|| format!("neodesk-{trimmed}.png"))
}

/// Whether `path` points to one of NeoDesk's built-in per-theme wallpapers (`neodesk-<theme>.png`).
#[must_use]
pub fn is_builtin_theme_wallpaper(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    config::THEME_NAMES.iter().any(|theme| name == format!("neodesk-{theme}.png"))
}

/// Resolve the built-in NeoDesk wallpaper for `theme` inside an explicit ordered list of `dirs`.
#[must_use]
pub fn builtin_wallpaper_in(theme: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let filename = builtin_wallpaper_filename(theme)?;
    for dir in dirs {
        let candidate = dir.join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Ordered search directories for NeoDesk's built-in per-theme wallpapers (`$NEODESK_WALLPAPERS_DIR`,
/// `$XDG_DATA_HOME/neodesk/wallpapers`, `$XDG_DATA_DIRS/*/backgrounds/neodesk`, and [`SYSTEM_WALLPAPERS_DIR`]).
#[must_use]
pub fn builtin_wallpaper_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(override_dir) = env::var(WALLPAPERS_ENV_VAR) {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            dirs.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(xdg) = paths::resolve() {
        dirs.push(xdg.data_home.join(paths::APP_NAME).join("wallpapers"));
    }
    if let Ok(data_dirs) = env::var("XDG_DATA_DIRS") {
        for raw in data_dirs.split(':').filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(raw).join("backgrounds").join(paths::APP_NAME));
        }
    }
    let system_dir = PathBuf::from(SYSTEM_WALLPAPERS_DIR);
    if !dirs.contains(&system_dir) {
        dirs.push(system_dir);
    }
    dirs
}

/// Resolve the installed built-in NeoDesk wallpaper for `theme` (`rose-gold`, `slate`, `powder-blue`,
/// `forest-green`, `sand`), searching [`builtin_wallpaper_dirs`].
#[must_use]
pub fn builtin_wallpaper_path(theme: &str) -> Option<PathBuf> {
    builtin_wallpaper_in(theme, &builtin_wallpaper_dirs())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn builtin_wallpaper_lookup_matches_every_builtin_theme_and_distinguishes_custom() {
        let primary = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        for theme in config::THEME_NAMES {
            let file = builtin_wallpaper_filename(theme).expect("known theme");
            assert_eq!(file, format!("neodesk-{theme}.png"));
            let path = fallback.path().join(&file);
            fs::write(&path, b"png").unwrap();
            assert!(is_builtin_theme_wallpaper(&path));
        }
        assert!(builtin_wallpaper_filename("nonexistent").is_none());
        assert!(!is_builtin_theme_wallpaper(Path::new("/home/user/Pictures/custom.png")));

        // Earlier search directory wins over fallback.
        let override_rose = primary.path().join("neodesk-rose-gold.png");
        fs::write(&override_rose, b"override").unwrap();
        let dirs = vec![primary.path().to_path_buf(), fallback.path().to_path_buf()];
        assert_eq!(builtin_wallpaper_in("rose-gold", &dirs), Some(override_rose));
        assert_eq!(builtin_wallpaper_in("slate", &dirs), Some(fallback.path().join("neodesk-slate.png")));
        assert_eq!(builtin_wallpaper_in("unknown", &dirs), None);
    }
}
