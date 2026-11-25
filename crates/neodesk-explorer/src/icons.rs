// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's icons. Its own (THEME-05, THEME-06): Files' `ThemedIcon` path data and the Fluent caption glyphs as
//! symbolic SVGs (`crates/neodesk-explorer/icons`, made by `tests/conformance/make_files_icons.py`), found through
//! the icon theme; installed they live in `/usr/share/neodesk/explorer/icons`, and a development build also looks in
//! the crate's own folder. Files' and folders' (Q6, THEME-07): a Windows 11-style icon theme, a package of its own,
//! which this process uses and no other: the desktop's setting is not touched.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use gtk::prelude::*;
use gtk::{gio, glib};

/// The icon theme for files and folders, and what its variant for dark windows adds to its name.
pub const FILE_ICONS: &str = "Win11";
const ON_DARK: &str = "-dark";

/// The installed icons, relative to the program's folder (`/usr/bin` → `/usr/share/…`).
const INSTALLED: &str = "../share/neodesk/explorer/icons";

/// The theme name of Files' icon `key` (`App.ThemedIcons.<key>`, dots as dashes, lower case).
#[must_use]
pub fn name(key: &str) -> String {
    format!("explorer-{}-symbolic", key.replace('.', "-").to_lowercase())
}

/// The theme name of Files' icon `key` in its layers (how a `ThemedIcon` is drawn unless it is asked for an outline).
#[must_use]
pub fn layered(key: &str) -> String {
    format!("explorer-{}-layered-symbolic", key.replace('.', "-").to_lowercase())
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

/// A theme in one of `folders`.
fn installed(folders: &[PathBuf], theme: &str) -> bool {
    folders.iter().any(|folder| folder.join(theme).join("index.theme").is_file())
}

/// The file icon theme's variant for a light or dark window, if it is installed.
fn file_icons(folders: &[PathBuf], light: bool) -> Option<String> {
    let name = if light { FILE_ICONS.to_owned() } else { format!("{FILE_ICONS}{ON_DARK}") };
    installed(folders, &name).then_some(name)
}

thread_local! {
    /// The desktop's icon theme, for the icons of apps.
    static DESKTOP: RefCell<Option<gtk::IconTheme>> = const { RefCell::new(None) };
}

/// Show files and folders in the Windows 11-style theme, for a light or dark window (File Explorer's palette is its own
/// choice), in this process only. Without it they are the desktop's, and the log says so.
pub fn follow_palette(display: &gtk::gdk::Display, light: bool) {
    let settings = gtk::Settings::for_display(display);
    settings.reset_property("gtk-icon-theme-name"); // the desktop's own choice
    let shown = gtk::IconTheme::for_display(display);
    let folders = shown.search_path();
    let desktop = gtk::IconTheme::new();
    desktop.set_search_path(&folders.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    desktop.set_theme_name(settings.gtk_icon_theme_name().as_deref());
    DESKTOP.set(Some(desktop));
    match file_icons(&folders, light) {
        Some(name) => settings.set_gtk_icon_theme_name(Some(&name)),
        None => glib::g_message!(
            "neodesk-explorer",
            "the icon theme {FILE_ICONS} is not installed: files and folders have the desktop's icons ({})",
            settings.gtk_icon_theme_name().unwrap_or_default()
        ),
    }
}

/// An app's icon as the rest of the desktop shows it (the file icon theme has some apps' icons in its own style).
#[must_use]
pub fn of_app(icon: &gio::Icon) -> gio::Icon {
    let file = DESKTOP.with_borrow(|desktop| {
        let desktop = desktop.as_ref().filter(|theme| theme.has_gicon(icon))?;
        let found = desktop.lookup_by_gicon(
            icon,
            APP_ICON,
            APP_ICON_SCALE,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        );
        found.file()
    });
    file.map_or_else(|| icon.clone(), |file| gio::FileIcon::new(&file).upcast())
}

/// An app's icon in a menu: 16, at up to twice the size.
const APP_ICON: i32 = 16;
const APP_ICON_SCALE: i32 = 2;

/// The icon of the folder at `uri`: Documents, Downloads and the other folders of a user's own have their own, as in
/// Windows.
#[must_use]
pub fn of_folder(uri: &str) -> gio::Icon {
    use glib::UserDirectory as Dir;
    let path = gio::File::for_uri(uri).path();
    let special = [
        (Dir::Desktop, "user-desktop"),
        (Dir::Documents, "folder-documents"),
        (Dir::Downloads, "folder-download"),
        (Dir::Music, "folder-music"),
        (Dir::Pictures, "folder-pictures"),
        (Dir::PublicShare, "folder-publicshare"),
        (Dir::Templates, "folder-templates"),
        (Dir::Videos, "folder-videos"),
    ];
    let home = glib::home_dir();
    let name = path.filter(|path| *path != home).and_then(|path| {
        // a folder of these that is not set up is the home folder
        special.into_iter().find(|(dir, _)| glib::user_special_dir(*dir).as_ref() == Some(&path)).map(|(_, name)| name)
    });
    let names: Vec<&str> = name.into_iter().chain(["folder"]).collect();
    gio::ThemedIcon::from_names(&names).upcast()
}

/// Files' Home picture (`SidebarSectionIcons.For(SectionType.Home)`).
pub const HOME: &str = "explorer-section-home";
/// Its picture of the Pinned section.
pub const PINNED: &str = "explorer-section-pinned";
/// Its picture of the Drives section.
pub const DRIVES: &str = "explorer-section-drives";

/// Remove the light copy of the desktop's theme that a version of 2026-11-25 made in `cache`.
pub fn remove_made(cache: &Path) {
    let _ = std::fs::remove_dir_all(cache.join("explorer/icons")); // usually not there
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_theme_has_a_variant_for_each_palette() {
        let folder = std::env::temp_dir().join(format!("nd-icons-{}", std::process::id()));
        let has = |light| super::file_icons(std::slice::from_ref(&folder), light);
        assert_eq!((has(true), has(false)), (None, None), "not installed");
        for theme in ["Win11", "Win11-dark"] {
            std::fs::create_dir_all(folder.join(theme)).unwrap();
            assert_eq!(has(theme == "Win11"), None, "a folder that is no theme");
            std::fs::write(folder.join(theme).join("index.theme"), "").unwrap();
        }
        assert_eq!(has(true).as_deref(), Some("Win11"));
        assert_eq!(has(false).as_deref(), Some("Win11-dark"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }
}
