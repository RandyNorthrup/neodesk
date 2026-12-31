// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The address bar (NAV-04, NAV-05, NAV-13): where File Explorer is, as breadcrumb steps and as the text typed in
//! the bar, and what typed text means.
//!
//! A local path is shown from its drive, as Files shows it: "Local Disk (C:)" › "home" › "u" › "Documents", and as
//! text `C:\home\u\Documents`; the path underneath stays the real Linux path. Typed text may be a Windows path
//! (`C:\…`, `e:/Photos`, `\\server\share`), a Linux path (`/etc`, `~/Music`), a URI (`smb://`, `sftp://`,
//! `trash:///`), a folder in the current one, or the name of a page ("Home", "Recycle Bin").

use std::path::{Path, PathBuf};

use gio::prelude::*;

use crate::drive_letters::{self, Typed};
use crate::drives::{DriveInfo, drive_of};

/// The Recycle Bin's location.
pub const TRASH_URI: &str = "trash:///";
/// Files' name for the Home page (`Strings.Home`).
pub const HOME_NAME: &str = "Home";
/// Native Network neighborhood page name (`H87`).
pub const NETWORK_NAME: &str = "Network";
/// Settings' name in the address bar and its tab (Files' `Settings` path).
pub const SETTINGS_NAME: &str = "Settings";
/// Files' breadcrumb for search results (`Strings.SearchResultsFor`).
pub const SEARCH_RESULTS_FOR: &str = "Search results for `{0}`";
/// Files' name for the Recycle Bin (`Strings.RecycleBin`).
pub const RECYCLE_BIN_NAME: &str = "Recycle Bin";

/// A place a tab can show.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Place {
    /// The Home page (HOME).
    Home,
    /// Native Network neighborhood (`None` = LAN devices, `Some(host)` = SMB shares on `host`, `H87`).
    Network(Option<String>),
    /// Settings (SET-00: Files navigates a tab to its "Settings" path).
    Settings,
    /// A folder (any GIO location, the Recycle Bin included).
    Folder(String),
    /// Search results: what was typed, in a folder and everything below it (SRCH-01).
    Search {
        /// The folder searched.
        root: String,
        /// What was typed.
        query: String,
    },
}

impl Place {
    /// The place for a local path.
    #[must_use]
    pub fn path(path: &Path) -> Self {
        Self::Folder(gio::File::for_path(path).uri().to_string())
    }

    /// The folder's GIO file (None for Home).
    #[must_use]
    pub fn file(&self) -> Option<gio::File> {
        match self {
            Self::Home | Self::Network(_) | Self::Settings | Self::Search { .. } => None,
            Self::Folder(uri) => Some(gio::File::for_uri(uri)),
        }
    }

    /// The folder's URI (the searched folder's for search results; "" for Home).
    #[must_use]
    pub fn uri(&self) -> String {
        match self {
            Self::Home | Self::Network(_) | Self::Settings => String::new(),
            Self::Folder(uri) | Self::Search { root: uri, .. } => uri.clone(),
        }
    }

    /// Whether the item at `uri` is listed here: directly in this folder (search results find it by themselves).
    #[must_use]
    pub fn lists(&self, uri: &str) -> bool {
        self.file().is_some_and(|folder| gio::File::for_uri(uri).has_parent(Some(&folder)))
    }

    /// Whether it is the Recycle Bin.
    #[must_use]
    pub fn is_trash(&self) -> bool {
        matches!(self, Self::Folder(uri) if gio::File::for_uri(uri).uri_scheme().is_some_and(|s| s == "trash"))
    }
}

/// One step of the breadcrumb bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// What it shows.
    pub name: String,
    /// Where clicking it goes.
    pub place: Place,
}

fn last_name(file: &gio::File) -> String {
    let base = file.basename().map_or_default(|b| b.to_string_lossy().into_owned());
    if !base.is_empty() && base != "/" {
        return base;
    }
    if let Ok(info) = file.query_info("standard::display-name", gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE) {
        let disp = info.display_name();
        if !disp.is_empty() && disp.as_str() != "/" {
            return disp.to_string();
        }
    }
    if let Ok(mount) = file.find_enclosing_mount(gio::Cancellable::NONE) {
        let name = mount.name();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    file.parse_name().to_string()
}

/// The breadcrumb steps for `place`, outermost first.
#[must_use]
pub fn steps(place: &Place, drives: &[DriveInfo]) -> Vec<Step> {
    let uri = match place {
        Place::Home => return vec![Step { name: HOME_NAME.to_owned(), place: Place::Home }],
        Place::Network(None) => return vec![Step { name: NETWORK_NAME.to_owned(), place: Place::Network(None) }],
        Place::Network(Some(host)) => {
            return vec![
                Step { name: NETWORK_NAME.to_owned(), place: Place::Network(None) },
                Step { name: host.clone(), place: Place::Network(Some(host.clone())) },
            ];
        }
        Place::Settings => return vec![Step { name: SETTINGS_NAME.to_owned(), place: Place::Settings }],
        Place::Search { root, query } => {
            let mut found = steps(&Place::Folder(root.clone()), drives);
            found.push(Step { name: SEARCH_RESULTS_FOR.replace("{0}", query), place: place.clone() });
            return found;
        }
        Place::Folder(uri) => uri,
    };
    if place.is_trash() {
        return vec![Step { name: RECYCLE_BIN_NAME.to_owned(), place: Place::Folder(TRASH_URI.to_owned()) }];
    }
    let file = gio::File::for_uri(uri);
    if let Some(path) = file.path() {
        let drive = drive_of(drives, &path);
        let root = drive.and_then(|d| d.mount_point.clone()).unwrap_or_else(|| PathBuf::from("/"));
        let mut found = vec![Step {
            name: drive.map_or_else(|| "/".to_owned(), DriveInfo::display_name),
            place: Place::path(&root),
        }];
        let mut at = root.clone();
        for part in path.strip_prefix(&root).unwrap_or(&path).components() {
            at.push(part);
            found.push(Step { name: part.as_os_str().to_string_lossy().into_owned(), place: Place::path(&at) });
        }
        return found;
    }
    // A remote location: from the top of its mount (or its host), then each folder.
    let mut chain = vec![file.clone()];
    let top = file.find_enclosing_mount(gio::Cancellable::NONE).ok().map(|m| m.root());
    let mut at = file;
    while let Some(parent) = at.parent() {
        if top.as_ref().is_some_and(|t| t.equal(&at)) {
            break;
        }
        chain.push(parent.clone());
        at = parent;
    }
    chain.into_iter().rev().map(|f| Step { name: last_name(&f), place: Place::Folder(f.uri().to_string()) }).collect()
}

/// The text the address bar shows for `place` when edited: the Windows form on a lettered drive, else the
/// location as GIO writes it for people (`sftp://host/folder`).
#[must_use]
pub fn text(place: &Place, drives: &[DriveInfo]) -> String {
    match place {
        Place::Home => HOME_NAME.to_owned(),
        Place::Network(None) => NETWORK_NAME.to_owned(),
        Place::Network(Some(host)) => format!("\\\\{host}"),
        Place::Settings => SETTINGS_NAME.to_owned(),
        Place::Search { root, .. } => text(&Place::Folder(root.clone()), drives),
        Place::Folder(_) if place.is_trash() => RECYCLE_BIN_NAME.to_owned(),
        Place::Folder(uri) => {
            let file = gio::File::for_uri(uri);
            file.path()
                .and_then(|path| {
                    let drive = drive_of(drives, &path)?;
                    drive_letters::windows_form(&path, drive.letter?, drive.mount_point.as_deref()?)
                })
                .unwrap_or_else(|| file.parse_name().to_string())
        }
    }
}

/// What typed text means, seen from `current` (a folder, for relative names), with `home` for `~`.
#[must_use]
pub fn resolve(typed: &str, current: &Place, drives: &[DriveInfo], home: &Path) -> Option<Place> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    if typed.eq_ignore_ascii_case(HOME_NAME) {
        return Some(Place::Home);
    }
    if typed.eq_ignore_ascii_case(NETWORK_NAME) || typed.eq_ignore_ascii_case("network:///") {
        return Some(Place::Network(None));
    }
    if typed.eq_ignore_ascii_case(RECYCLE_BIN_NAME) {
        return Some(Place::Folder(TRASH_URI.to_owned()));
    }
    let mount_point =
        |letter: char| drives.iter().find(|d| d.letter == Some(letter)).and_then(|d| d.mount_point.clone());
    match drive_letters::parse_windows_location(typed, mount_point) {
        Some(Typed::Path(path)) => return Some(Place::path(&path)),
        Some(Typed::Network { server, segments }) => {
            if segments.is_empty() {
                return Some(Place::Network(Some(server)));
            }
            let escaped: Vec<String> = std::iter::once(server)
                .chain(segments)
                .map(|s| glib::uri_escape_string(s.as_str(), None::<&str>, false).to_string())
                .collect();
            return Some(Place::Folder(format!("smb://{}", escaped.join("/"))));
        }
        None => {}
    }
    let mut chars = typed.chars();
    if chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':') {
        return None; // a drive letter no present drive holds ("Invalid location")
    }
    if typed == "~" {
        return Some(Place::path(home));
    }
    if let Some(rest) = typed.strip_prefix("~/") {
        return Some(Place::path(&home.join(rest)));
    }
    if typed.starts_with('/') || glib::uri_parse_scheme(typed).is_some() {
        return Some(Place::Folder(gio::File::for_commandline_arg(typed).uri().to_string()));
    }
    // A name in the current folder.
    let base = current.file()?;
    Some(Place::Folder(base.resolve_relative_path(typed).uri().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::DriveKind;

    fn drive(letter: char, label: &str, mount: &str) -> DriveInfo {
        DriveInfo {
            id: None,
            letter: Some(letter),
            label: label.to_owned(),
            root: Some(gio::File::for_path(mount).uri().to_string()),
            mount_point: Some(PathBuf::from(mount)),
            kind: DriveKind::Fixed,
            can_eject: false,
            icon_names: Vec::new(),
            device: None,
            fstype: None,
            block_size_bytes: None,
        }
    }

    fn drives() -> Vec<DriveInfo> {
        vec![drive('C', "Local Disk", "/"), drive('E', "USB DISK", "/run/media/u/USB")]
    }

    #[test]
    fn an_item_is_listed_only_in_the_folder_it_is_in() {
        let downloads = Place::path(Path::new("/home/u/Downloads"));
        assert!(downloads.lists("file:///home/u/Downloads/photos"));
        assert!(downloads.lists("file:///home/u/Downloads/G%C3%A4rten%20100%25"));
        assert!(!downloads.lists("file:///home/u/Downloads/photos/one.jpg"), "deeper");
        assert!(!downloads.lists("file:///home/u/Downloads"), "the folder itself");
        assert!(!downloads.lists("file:///home/u/Downloads2/photos"));
        assert!(Place::path(Path::new("/")).lists("file:///etc"));
        let search = Place::Search { root: "file:///home/u/Downloads".to_owned(), query: "x".to_owned() };
        for place in [Place::Home, Place::Settings, Place::Network(None), search] {
            assert!(!place.lists("file:///home/u/Downloads/photos"), "{place:?}");
        }
    }

    #[test]
    fn a_path_is_shown_from_its_drive() {
        let names: Vec<String> =
            steps(&Place::path(Path::new("/home/u/Documents")), &drives()).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Local Disk (C:)", "home", "u", "Documents"]);
        let stick = steps(&Place::path(Path::new("/run/media/u/USB/Photos")), &drives());
        assert_eq!(stick[0].name, "USB DISK (E:)");
        assert_eq!(stick[1].place, Place::path(Path::new("/run/media/u/USB/Photos")));
        assert_eq!(steps(&Place::Home, &drives())[0].name, "Home");
        assert_eq!(steps(&Place::Folder(TRASH_URI.to_owned()), &drives())[0].name, "Recycle Bin");
        let search = Place::Search { root: Place::path(Path::new("/home")).uri(), query: "cat".to_owned() };
        let names: Vec<String> = steps(&search, &drives()).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["Local Disk (C:)", "home", "Search results for `cat`"]);
    }

    #[test]
    fn the_bar_text_is_the_windows_form() {
        assert_eq!(text(&Place::path(Path::new("/home/u/Documents")), &drives()), "C:\\home\\u\\Documents");
        assert_eq!(text(&Place::path(Path::new("/")), &drives()), "C:\\");
        assert_eq!(text(&Place::path(Path::new("/run/media/u/USB/a b")), &drives()), "E:\\a b");
        assert_eq!(text(&Place::Home, &drives()), "Home");
    }

    #[test]
    fn typed_text_is_understood_in_every_form() {
        let home = Path::new("/home/u");
        let here = Place::path(Path::new("/home/u"));
        let go = |t: &str| resolve(t, &here, &drives(), home);
        assert_eq!(go("C:\\etc"), Some(Place::path(Path::new("/etc"))));
        assert_eq!(go("e:/Photos/2026"), Some(Place::path(Path::new("/run/media/u/USB/Photos/2026"))));
        assert_eq!(go("~/Music"), Some(Place::path(Path::new("/home/u/Music"))));
        assert_eq!(go("~"), Some(Place::path(home)));
        assert_eq!(go("/usr/share"), Some(Place::path(Path::new("/usr/share"))));
        assert_eq!(go("Documents"), Some(Place::path(Path::new("/home/u/Documents"))));
        assert_eq!(go("home"), Some(Place::Home));
        assert_eq!(go("recycle bin"), Some(Place::Folder(TRASH_URI.to_owned())));
        assert_eq!(go("trash:///"), Some(Place::Folder(TRASH_URI.to_owned())));
        assert_eq!(go("\\\\nas\\my photos\\2026"), Some(Place::Folder("smb://nas/my%20photos/2026".to_owned())));
        assert_eq!(go("sftp://host/srv"), Some(Place::Folder("sftp://host/srv".to_owned())));
        assert_eq!(go("Z:\\nothing"), None, "a letter no drive holds is an invalid location");
        assert_eq!(go("   "), None);
        assert_eq!(resolve("x", &Place::Home, &drives(), home), None, "no folder to be relative to");
    }

    #[test]
    fn covers_network_settings_remote_breadcrumbs_and_place_accessors() {
        let home = Path::new("/home/u");
        let here = Place::Home;
        assert_eq!(Place::Home.uri(), "");
        assert_eq!(Place::Network(None).uri(), "");
        assert_eq!(Place::Settings.uri(), "");
        assert!(Place::Settings.file().is_none());

        assert_eq!(steps(&Place::Network(None), &drives())[0].name, NETWORK_NAME);
        let host_steps = steps(&Place::Network(Some("FILESERVER".into())), &drives());
        assert_eq!(host_steps.len(), 2);
        assert_eq!(host_steps[1].name, "FILESERVER");
        assert_eq!(steps(&Place::Settings, &drives())[0].name, SETTINGS_NAME);

        assert_eq!(text(&Place::Network(None), &drives()), NETWORK_NAME);
        assert_eq!(text(&Place::Network(Some("FILESERVER".into())), &drives()), "\\\\FILESERVER");
        assert_eq!(text(&Place::Settings, &drives()), SETTINGS_NAME);
        assert_eq!(text(&Place::Folder(TRASH_URI.to_owned()), &drives()), RECYCLE_BIN_NAME);
        let search = Place::Search { root: Place::path(Path::new("/home")).uri(), query: "q".into() };
        assert_eq!(text(&search, &drives()), "C:\\home");

        assert_eq!(resolve("network", &here, &drives(), home), Some(Place::Network(None)));
        assert_eq!(resolve("network:///", &here, &drives(), home), Some(Place::Network(None)));
        assert_eq!(resolve("\\\\FILESERVER", &here, &drives(), home), Some(Place::Network(Some("FILESERVER".into()))));

        let remote_steps = steps(&Place::Folder("sftp://host.local/srv/data".into()), &drives());
        assert_eq!(remote_steps.last().map(|s| s.name.as_str()), Some("data"));
    }
}
