// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's own icons (THEME-05, THEME-06): Files' `ThemedIcon` path data and the Fluent caption glyphs as
//! symbolic SVGs (`crates/neodesk-explorer/icons`, made by `tests/conformance/make_files_icons.py`), found through
//! the icon theme. Installed they live in `/usr/share/neodesk/explorer/icons`; a development build also looks in
//! the crate's own folder.

use std::path::PathBuf;

/// The installed icons, relative to the program's folder (`/usr/bin` → `/usr/share/…`).
const INSTALLED: &str = "../share/neodesk/explorer/icons";

/// The theme name of Files' icon `key` (`App.ThemedIcons.<key>`, dots as dashes, lower case).
#[must_use]
pub fn name(key: &str) -> String {
    format!("explorer-{}-symbolic", key.replace('.', "-").to_lowercase())
}

/// Make the icons findable on `display`.
pub fn register(display: &gtk::gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        folders.push(bin.join(INSTALLED));
    }
    if cfg!(debug_assertions) {
        folders.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons"));
    }
    for folder in folders.into_iter().filter(|f| f.is_dir()) {
        theme.add_search_path(folder);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }
}
