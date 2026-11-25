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

/// The desktop's icon theme in the shades for a light or dark window: the folders, drives and files of a theme made
/// for dark windows (`Papirus-Dark`) are nearly white, and cannot be seen on a light one. The sibling theme made for
/// the other shade is used when there is one; `exists` says which are installed.
fn in_shade(theme: &str, light: bool, exists: impl Fn(&str) -> bool) -> Option<String> {
    let (of, wanted) = if light { ("-Dark", "-Light") } else { ("-Light", "-Dark") };
    let stem = theme.strip_suffix(of).or_else(|| theme.strip_suffix(&of.to_lowercase()))?;
    let lower = format!("{stem}{}", wanted.to_lowercase());
    [format!("{stem}{wanted}"), lower, stem.to_owned()].into_iter().find(|name| exists(name))
}

/// Show the desktop's icons in the shades for a light or dark window (File Explorer's palette is its own choice).
pub fn follow_palette(display: &gtk::gdk::Display, light: bool) {
    let settings = gtk::Settings::for_display(display);
    settings.reset_property("gtk-icon-theme-name"); // the desktop's own choice again
    let Some(desktop) = settings.gtk_icon_theme_name() else { return };
    let folders = gtk::IconTheme::for_display(display).search_path();
    let exists = |name: &str| folders.iter().any(|folder| folder.join(name).join("index.theme").is_file());
    if let Some(shade) = in_shade(&desktop, light, exists) {
        settings.set_gtk_icon_theme_name(Some(&shade));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_theme_made_for_the_other_shade_gives_way_to_its_sibling() {
        let installed = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
        let papirus = installed(&["Papirus", "Papirus-Dark", "Papirus-Light"]);
        assert_eq!(super::in_shade("Papirus-Dark", true, papirus).as_deref(), Some("Papirus-Light"));
        assert_eq!(super::in_shade("Papirus-Light", false, papirus).as_deref(), Some("Papirus-Dark"));
        assert_eq!(super::in_shade("Papirus-Dark", false, papirus), None);
        assert_eq!(super::in_shade("Adwaita", true, papirus), None);
        assert_eq!(super::in_shade("breeze-dark", true, installed(&["breeze"])).as_deref(), Some("breeze"));
        assert_eq!(super::in_shade("Only-Dark", true, installed(&["Only-Dark"])), None);
    }

    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }
}
