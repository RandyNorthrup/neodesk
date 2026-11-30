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

/// The theme name of Files' icon `key` filled (a `ThemedIcon` with `IsFilled`: the page shown in Settings' sidebar).
#[must_use]
pub fn filled(key: &str) -> String {
    format!("explorer-{}-filled-symbolic", key.replace('.', "-").to_lowercase())
}

/// The theme name of Files' icon `key` in its layers (how a `ThemedIcon` is drawn unless it is asked for an outline).
#[must_use]
pub fn layered(key: &str) -> String {
    format!("explorer-{}-layered-symbolic", key.replace('.', "-").to_lowercase())
}

/// Where File Explorer's own files of a kind are: `installed` relative to the program's folder, and in a development
/// build the crate's own folder `in_crate` too. Only folders that are there.
#[must_use]
pub fn asset_folders(installed: &str, in_crate: &str) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        folders.push(bin.join(installed));
    }
    if cfg!(debug_assertions) {
        folders.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(in_crate));
    }
    folders.retain(|folder| folder.is_dir());
    folders
}

/// Make the icons findable on `display`.
pub fn register(display: &gtk::gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    for folder in asset_folders(INSTALLED, "icons") {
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
    /// The largest drawing found for each icon (by its names), in the file icon theme shown.
    static LARGEST: RefCell<std::collections::HashMap<String, gio::Icon>> = RefCell::default();
}

/// The size the largest drawing of a file or folder icon is looked up at: Windows' largest shell icon (`SHIL_JUMBO`).
const LARGEST_SIZE: i32 = 256;

/// The file icon theme's largest drawing of `icon`, to be drawn at any size: Windows draws its files' and folders'
/// large icons scaled down, never simplified small ones (the owner, 2026-11-29), where an icon theme has hand-made
/// 16, 22 and 24 px ones that GTK would choose for a row. An icon the theme does not have stays as it is.
#[must_use]
pub fn largest(icon: &gio::Icon) -> gio::Icon {
    let Some(key) = IconExt::to_string(icon).map(|k| k.to_string()) else { return icon.clone() };
    if let Some(found) = LARGEST.with_borrow(|known| known.get(&key).cloned()) {
        return found;
    }
    let Some(display) = gtk::gdk::Display::default() else { return icon.clone() };
    let theme = gtk::IconTheme::for_display(&display);
    if !theme.has_gicon(icon) {
        return icon.clone();
    }
    let drawing = theme.lookup_by_gicon(icon, LARGEST_SIZE, 1, gtk::TextDirection::None, gtk::IconLookupFlags::empty());
    let found = drawing.file().map_or_else(|| icon.clone(), |file| gio::FileIcon::new(&file).upcast());
    LARGEST.with_borrow_mut(|known| known.insert(key, found.clone()));
    found
}

/// Show files and folders in the Windows 11-style theme, for a light or dark window (File Explorer's palette is its own
/// choice), in this process only. Without it they are the desktop's, and the log says so.
pub fn follow_palette(display: &gtk::gdk::Display, light: bool) {
    let settings = gtk::Settings::for_display(display);
    LARGEST.with_borrow_mut(std::collections::HashMap::clear); // the other palette's theme draws them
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

/// A user's own folders: each with its icon and its name in a home that has not named them (xdg-user-dirs'
/// `user-dirs.defaults`, which are also the names of Windows' known folders in a profile).
const SPECIAL_FOLDERS: [(glib::UserDirectory, &str, &str); 8] = [
    (glib::UserDirectory::Desktop, "user-desktop", "Desktop"),
    (glib::UserDirectory::Documents, "folder-documents", "Documents"),
    (glib::UserDirectory::Downloads, "folder-download", "Downloads"),
    (glib::UserDirectory::Music, "folder-music", "Music"),
    (glib::UserDirectory::Pictures, "folder-pictures", "Pictures"),
    (glib::UserDirectory::PublicShare, "folder-publicshare", "Public"),
    (glib::UserDirectory::Templates, "folder-templates", "Templates"),
    (glib::UserDirectory::Videos, "folder-videos", "Videos"),
];

/// The file in which a user names their own folders (`$XDG_CONFIG_HOME/user-dirs.dirs`).
const USER_DIRS: &str = "user-dirs.dirs";

/// Where a user's own folder of `kind` is. Named in `user-dirs.dirs`, it is there (or nowhere: a folder named as the
/// home folder itself is not set up); in a home without that file (xdg-user-dirs never ran, as on the owner's), it
/// is the one of the default name in the home, as every Windows profile has Documents and Downloads.
fn special_folder(kind: glib::UserDirectory, default_name: &str, home: &Path, config_home: &Path) -> Option<PathBuf> {
    if config_home.join(USER_DIRS).is_file() {
        glib::user_special_dir(kind).filter(|path| path != home)
    } else {
        Some(home.join(default_name))
    }
}

/// The icon of the folder at `uri`: Documents, Downloads and the other folders of a user's own have their own, as in
/// Windows.
#[must_use]
pub fn of_folder(uri: &str) -> gio::Icon {
    let names: Vec<&str> = special_folder_icon(uri).into_iter().chain(["folder"]).collect();
    gio::ThemedIcon::from_names(&names).upcast()
}

/// The icon of the user's own folder at `uri` (Documents, Downloads …), when it is one.
#[must_use]
pub fn special_folder_icon(uri: &str) -> Option<&'static str> {
    let path = gio::File::for_uri(uri).path();
    let (home, config_home) = (glib::home_dir(), glib::user_config_dir());
    path.filter(|path| *path != home).and_then(|path| {
        SPECIAL_FOLDERS
            .into_iter()
            .find(|(kind, _, default)| special_folder(*kind, default, &home, &config_home).as_ref() == Some(&path))
            .map(|(_, icon, _)| icon)
    })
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
    fn a_home_without_user_dirs_has_the_default_folders() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        for (kind, _, default) in super::SPECIAL_FOLDERS {
            let found = super::special_folder(kind, default, home.path(), &config);
            assert_eq!(found, Some(home.path().join(default)), "{kind:?}");
        }
        assert_eq!(
            super::SPECIAL_FOLDERS.map(|(_, _, name)| name),
            ["Desktop", "Documents", "Downloads", "Music", "Pictures", "Public", "Templates", "Videos"],
            "xdg-user-dirs' default names"
        );
    }

    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }
}
