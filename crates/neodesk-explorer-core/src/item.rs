// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! One file or folder as File Explorer lists it, read from GIO's file information (COL-01, COL-04, VIEW-14).
//!
//! Files reads these from the Windows shell (`ListedItem`); here GIO gives the same facts: the name shown, the kind,
//! size, dates, the content type and its description (Windows' "Type" column), the icon names, and for the Recycle
//! Bin the original location and the date deleted.
//!
//! Hidden items (decision Q12): Windows has a Hidden attribute and Files has a separate "Show dot files" setting.
//! GLib already reports both kinds as hidden (a name starting with a dot, and a name listed in the folder's `.hidden`
//! file), so [`Item::is_dot`] and [`Item::is_hidden`] keep them apart: hidden means "has the emulated attribute".

use std::path::{Path, PathBuf};

use gio::prelude::*;

/// What GIO is asked for when listing a folder: everything a row shows, nothing that needs the file's contents
/// (`fast-content-type` guesses from the name, as a listing must not read every file).
pub const LIST_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::edit-name,standard::type,\
standard::is-hidden,standard::is-symlink,standard::size,\
standard::fast-content-type,standard::content-type,standard::icon,standard::target-uri,\
time::modified,time::modified-usec,time::created,time::created-usec,time::access,time::access-usec,\
trash::orig-path,trash::deletion-date";

/// Files' word for a folder in the Type column (`Strings.Folder`).
pub const FOLDER_TYPE: &str = "Folder";
/// Files' word for a file of no known type (`Strings.File`).
pub const FILE_TYPE: &str = "File";
/// Files' word for a link (`Strings.Shortcut`).
pub const SHORTCUT_TYPE: &str = "Shortcut";
const MICROS_PER_SECOND: i64 = 1_000_000;

/// Recycle Bin facts of an item listed from `trash:///` (COL-04).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashFacts {
    /// Where it was deleted from (`trash::orig-path`).
    pub original_path: String,
    /// When it was deleted, Unix microseconds (`trash::deletion-date`, local time without a zone in the
    /// `.trashinfo`; GIO parses it as local).
    pub deleted: Option<i64>,
}

/// A listed item.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts GIO reports per item, as Files' ListedItem keeps them
pub struct Item {
    /// The name shown (`standard::display-name`).
    pub name: String,
    /// The name as it is on disk, for renaming (`standard::edit-name`, else the display name).
    pub edit_name: String,
    /// Its location, as a URI.
    pub uri: String,
    /// Its local path, when it has one.
    pub path: Option<PathBuf>,
    /// A folder (or something that opens like one: a mount, a shortcut to a folder).
    pub is_dir: bool,
    /// A symbolic link (shown with the shortcut arrow, VIEW-25).
    pub is_symlink: bool,
    /// A `.desktop` application/link launcher (Windows' `.lnk` counterpart, shown as a shortcut without `.desktop`).
    pub is_desktop_shortcut: bool,
    /// A name starting with a dot ("Show dot files").
    pub is_dot: bool,
    /// The emulated Hidden attribute: listed in the folder's `.hidden` ("Show hidden items").
    pub is_hidden: bool,
    /// Size in bytes (0 for folders).
    pub size: u64,
    /// Modified, Unix microseconds.
    pub modified: Option<i64>,
    /// Created (birth time, where the filesystem records it), Unix microseconds.
    pub created: Option<i64>,
    /// Last accessed, Unix microseconds.
    pub accessed: Option<i64>,
    /// The content type (`text/plain`, `inode/directory`).
    pub content_type: String,
    /// What the Type column shows: "Folder", or the content type's description in Windows' capitals.
    pub type_name: String,
    /// The full path as people write it (the Path column; a URI for a location without a path).
    pub location: String,
    /// Icon names from the icon theme, best first.
    pub icon_names: Vec<String>,
    /// Explicit filesystem icon path (for `.desktop` launchers specifying `Icon=/path/to/icon`).
    pub icon_path: Option<PathBuf>,
    /// Where a shortcut, mount or Recycle Bin item really is (`standard::target-uri`).
    pub target_uri: Option<String>,
    /// Recycle Bin facts (only for `trash:///` items).
    pub trash: Option<TrashFacts>,
}

impl Item {
    /// The item at `file` that `info` describes. (Its location is given, not made from the folder and the name: a
    /// Recycle Bin item's name is a path of its own, which GIO will not take as a child's name.)
    #[must_use]
    pub fn from_info(file: &gio::File, info: &gio::FileInfo) -> Self {
        let display = info.display_name().to_string();
        let edit = attribute_string(info, "standard::edit-name").unwrap_or_else(|| display.clone());
        let raw_name = info.name().to_string_lossy().into_owned();
        let is_dir = info.file_type() == gio::FileType::Directory
            || info.file_type() == gio::FileType::Mountable
            || (info.file_type() == gio::FileType::Shortcut && target_is_dir(info));
        let content_type = info
            .attribute_string("standard::fast-content-type")
            .or_else(|| info.content_type())
            .map_or_else(String::new, |t| t.to_string());
        let trash = info.attribute_byte_string("trash::orig-path").map(|original| TrashFacts {
            original_path: original.to_string(),
            deleted: info.deletion_date().map(|date| date.to_unix() * MICROS_PER_SECOND),
        });
        // asked as attributes: a location that does not have one (the Recycle Bin itself) has no such item
        let gio_hidden = info.boolean("standard::is-hidden");
        let is_symlink = info.boolean("standard::is-symlink");
        let is_dot = raw_name.starts_with('.');
        let path = file.path();
        let is_desktop_shortcut = is_desktop_entry(is_dir, &content_type, &raw_name);
        let mut icon_names = icon_names(info.icon().as_ref());
        let mut icon_path = None;
        let name = if is_desktop_shortcut {
            if let Some(meta) = path.as_deref().and_then(desktop_shortcut_metadata) {
                if meta.icon_path.is_some() {
                    icon_path = meta.icon_path;
                } else if !meta.icon_names.is_empty() {
                    icon_names = meta.icon_names;
                }
                if meta.name.is_empty() { strip_desktop_suffix(&display).to_owned() } else { meta.name }
            } else {
                strip_desktop_suffix(&display).to_owned()
            }
        } else {
            display
        };
        Self {
            name,
            edit_name: edit,
            uri: file.uri().to_string(),
            path,
            is_dir,
            is_symlink,
            is_desktop_shortcut,
            is_dot,
            is_hidden: gio_hidden && !is_dot,
            size: info.attribute_uint64("standard::size"),
            modified: time(info, "time::modified", "time::modified-usec"),
            created: time(info, "time::created", "time::created-usec"),
            accessed: time(info, "time::access", "time::access-usec"),
            type_name: type_name(is_dir, is_symlink, &content_type, &raw_name),
            location: file.parse_name().to_string(),
            content_type,
            icon_names,
            icon_path,
            target_uri: attribute_string(info, "standard::target-uri"),
            trash,
        }
    }

    /// The extension, without the dot ("" for folders and names without one; a leading dot is not one).
    #[must_use]
    pub fn extension(&self) -> &str {
        if self.is_dir {
            return "";
        }
        match self.edit_name.rfind('.') {
            Some(at) if at > 0 => &self.edit_name[at + 1..],
            _ => "",
        }
    }

    /// Whether File Explorer shows it with the settings' choices for hidden items and dot files.
    #[must_use]
    pub fn visible(&self, show_hidden: bool, show_dot_files: bool) -> bool {
        (show_hidden || !self.is_hidden) && (show_dot_files || !self.is_dot)
    }
}

impl crate::sorting::Sortable for Item {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_file_like(&self) -> bool {
        // Files: a file, a shortcut or an archive. A link to a folder opens as the folder and sorts with them.
        !self.is_dir
    }

    fn date_modified(&self) -> i64 {
        self.modified.unwrap_or(0)
    }

    fn date_created(&self) -> i64 {
        self.created.unwrap_or(0)
    }

    fn item_type(&self) -> &str {
        &self.type_name
    }

    fn size(&self) -> i64 {
        if self.is_dir { 0 } else { i64::try_from(self.size).unwrap_or(i64::MAX) }
    }

    fn path(&self) -> &str {
        &self.location
    }

    fn original_folder(&self) -> Option<&str> {
        self.trash.as_ref().map(|t| t.original_path.rsplit_once('/').map_or("", |(folder, _)| folder))
    }

    fn date_deleted(&self) -> Option<i64> {
        self.trash.as_ref().map(|t| t.deleted.unwrap_or(0))
    }

    fn first_tag(&self) -> Option<&str> {
        None // tags are Phase 3 (TAG-03)
    }
}

impl<T: crate::sorting::Sortable> crate::sorting::Sortable for std::rc::Rc<T> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn is_file_like(&self) -> bool {
        (**self).is_file_like()
    }

    fn date_modified(&self) -> i64 {
        (**self).date_modified()
    }

    fn date_created(&self) -> i64 {
        (**self).date_created()
    }

    fn item_type(&self) -> &str {
        (**self).item_type()
    }

    fn size(&self) -> i64 {
        (**self).size()
    }

    fn path(&self) -> &str {
        (**self).path()
    }

    fn original_folder(&self) -> Option<&str> {
        (**self).original_folder()
    }

    fn date_deleted(&self) -> Option<i64> {
        (**self).date_deleted()
    }

    fn first_tag(&self) -> Option<&str> {
        (**self).first_tag()
    }
}

/// Whether an item is a `.desktop` launcher entry (Linux's counterpart to Windows `.lnk` shortcuts).
#[must_use]
pub fn is_desktop_entry(is_dir: bool, content_type: &str, name: &str) -> bool {
    !is_dir
        && (gio::content_type_is_a(content_type, "application/x-desktop")
            || name.to_ascii_lowercase().ends_with(".desktop"))
}

/// Strip a trailing `.desktop` extension (case-insensitive) when falling back to the filename.
#[must_use]
pub fn strip_desktop_suffix(name: &str) -> &str {
    const SUFFIX_LEN: usize = ".desktop".len();
    if name.len() > SUFFIX_LEN && name[name.len() - SUFFIX_LEN..].eq_ignore_ascii_case(".desktop") {
        &name[..name.len() - SUFFIX_LEN]
    } else {
        name
    }
}

struct DesktopShortcutMeta {
    name: String,
    icon_names: Vec<String>,
    icon_path: Option<PathBuf>,
}

fn parse_icon_spec(raw: &str) -> (Vec<String>, Option<PathBuf>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (Vec::new(), None);
    }
    if let Some(rest) = trimmed.strip_prefix("file://") {
        return (Vec::new(), Some(PathBuf::from(rest)));
    }
    if trimmed.starts_with('/') {
        return (Vec::new(), Some(PathBuf::from(trimmed)));
    }
    (vec![trimmed.to_owned()], None)
}

fn desktop_shortcut_metadata(path: &Path) -> Option<DesktopShortcutMeta> {
    if let Some(app) = gio_unix::DesktopAppInfo::from_filename(path) {
        // GLib returns a synthetic "Unnamed" placeholder when `Name=` is missing; fall back to
        // the filename without `.desktop` instead whenever no `Name` key is present.
        let name = if app.has_key("Name") { app.name().trim().to_owned() } else { String::new() };
        let (mut names, mut icon_path) = match app.icon() {
            Some(icon) => {
                if let Some(file_icon) = icon.downcast_ref::<gio::FileIcon>() {
                    (Vec::new(), file_icon.file().path())
                } else {
                    (icon_names(Some(&icon)), None)
                }
            }
            None => (Vec::new(), None),
        };
        if names.is_empty()
            && icon_path.is_none()
            && let Some(raw) = app.string("Icon")
        {
            let (parsed_names, parsed_path) = parse_icon_spec(&raw);
            names = parsed_names;
            icon_path = parsed_path;
        }
        return Some(DesktopShortcutMeta { name, icon_names: names, icon_path });
    }
    // Fallback for Type=Link or launchers without Exec= where DesktopAppInfo::from_filename returns None.
    let kf = glib::KeyFile::new();
    kf.load_from_file(path, glib::KeyFileFlags::NONE).ok()?;
    let name = kf
        .locale_string("Desktop Entry", "Name", None)
        .or_else(|_| kf.string("Desktop Entry", "Name"))
        .map_or_else(|_| String::new(), |s| s.trim().to_owned());
    let (names, icon_path) =
        kf.string("Desktop Entry", "Icon").map_or_else(|_| (Vec::new(), None), |raw| parse_icon_spec(&raw));
    Some(DesktopShortcutMeta { name, icon_names: names, icon_path })
}

fn title_case_type_description(description: &str) -> String {
    description
        .split(' ')
        .map(|word| {
            // Preserve intentional mixed-case product names like "macOS", "iOS", or "ePub".
            if word.chars().skip(1).any(char::is_uppercase) {
                return word.to_owned();
            }
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Type column's text, as Files' `Win32StorageEnumerator` makes it: "Folder" for folders, "Shortcut" for links
/// and `.desktop` launchers; for a file with a dot in its name the type's own name (Windows' registry there, the
/// content type's description in Windows' capitals here: "Plain Text Document"), or else the extension and "File"
/// ("xyz File"); without a dot, "File".
#[must_use]
pub fn type_name(is_dir: bool, is_symlink: bool, content_type: &str, name: &str) -> String {
    if is_dir {
        return FOLDER_TYPE.to_owned();
    }
    if is_symlink || is_desktop_entry(is_dir, content_type, name) {
        return SHORTCUT_TYPE.to_owned();
    }
    let Some(dot) = name.rfind('.') else { return FILE_TYPE.to_owned() };
    if gio::content_type_is_unknown(content_type) {
        return format!("{} {FILE_TYPE}", &name[dot + 1..]);
    }
    title_case_type_description(&gio::content_type_get_description(content_type))
}

fn target_is_dir(info: &gio::FileInfo) -> bool {
    info.content_type().is_some_and(|t| t == "inode/directory")
}

fn attribute_string(info: &gio::FileInfo, attribute: &str) -> Option<String> {
    info.has_attribute(attribute).then(|| info.attribute_as_string(attribute)).flatten().map(|s| s.to_string())
}

fn time(info: &gio::FileInfo, seconds: &str, micros: &str) -> Option<i64> {
    if !info.has_attribute(seconds) {
        return None;
    }
    let whole = i64::try_from(info.attribute_uint64(seconds)).ok()?;
    let fraction = i64::from(info.attribute_uint32(micros));
    whole.checked_mul(MICROS_PER_SECOND)?.checked_add(fraction)
}

/// The theme icon names of a GIO icon (a themed icon's names; nothing for other kinds).
#[must_use]
pub fn icon_names(icon: Option<&gio::Icon>) -> Vec<String> {
    icon.and_then(|i| i.downcast_ref::<gio::ThemedIcon>())
        .map_or_default(|themed| themed.names().iter().map(ToString::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(dir: &Path, name: &str) -> Item {
        let file = gio::File::for_path(dir).child(name);
        let info = file
            .query_info(LIST_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, gio::Cancellable::NONE)
            .unwrap();
        Item::from_info(&file, &info)
    }

    #[test]
    fn a_file_has_its_name_size_dates_and_type() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"hello").unwrap();
        let item = listed(dir.path(), "notes.txt");
        assert_eq!(item.name, "notes.txt");
        assert_eq!(item.edit_name, "notes.txt");
        assert!(!item.is_dir);
        assert_eq!(item.size, 5);
        assert_eq!(item.extension(), "txt");
        assert_eq!(item.content_type, "text/plain");
        assert_eq!(item.type_name, "Plain Text Document");
        assert_eq!(item.location, dir.path().join("notes.txt").display().to_string());
        assert!(item.modified.is_some_and(|m| m > 0));
        assert_eq!(item.path.as_deref(), Some(dir.path().join("notes.txt").as_path()));
        assert!(item.uri.starts_with("file:///"));
    }

    #[test]
    fn dot_files_and_hidden_listed_names_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".bashrc"), b"").unwrap();
        std::fs::write(dir.path().join("secret.txt"), b"").unwrap();
        std::fs::write(dir.path().join("plain.txt"), b"").unwrap();
        std::fs::write(dir.path().join(".hidden"), b"secret.txt\n").unwrap();
        let dot = listed(dir.path(), ".bashrc");
        let hidden = listed(dir.path(), "secret.txt");
        let plain = listed(dir.path(), "plain.txt");
        assert!(dot.is_dot && !dot.is_hidden);
        assert!(hidden.is_hidden && !hidden.is_dot);
        assert!(!plain.is_hidden && !plain.is_dot);
        assert!(!dot.visible(true, false) && dot.visible(false, true));
        assert!(!hidden.visible(false, true) && hidden.visible(true, false));
        assert!(plain.visible(false, false));
        assert_eq!(dot.extension(), "", "a leading dot is not an extension");
    }

    #[test]
    fn folders_and_links_are_marked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Photos")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("Photos"), dir.path().join("link")).unwrap();
        let folder = listed(dir.path(), "Photos");
        assert!(folder.is_dir);
        assert_eq!(folder.extension(), "");
        assert_eq!(folder.content_type, "inode/directory");
        assert_eq!(folder.type_name, "Folder");
        let link = crate::listing::item_at(&gio::File::for_path(dir.path().join("link"))).unwrap();
        assert_eq!(
            link.type_name, "Folder",
            "a link to a folder, listed as File Explorer lists it, opens as the folder"
        );
        assert_eq!(type_name(false, true, "text/plain", "a.txt"), "Shortcut");
        assert_eq!(type_name(false, false, "application/octet-stream", "data.xyz"), "xyz File");
        assert_eq!(type_name(false, false, "application/octet-stream", "README"), "File");
        assert!(listed(dir.path(), "link").is_symlink);
    }

    #[test]
    fn sortable_impl_for_item_and_rc_covers_trash_dates_and_sizes() {
        use std::rc::Rc;

        use crate::sorting::Sortable;

        let info = gio::FileInfo::new();
        info.set_name("budget.csv");
        info.set_display_name("budget.csv");
        info.set_file_type(gio::FileType::Regular);
        info.set_content_type("text/csv");
        info.set_attribute_uint64("standard::size", 2048);
        info.set_attribute_uint64("time::modified", 1_700_000_000);
        info.set_attribute_uint32("time::modified-usec", 250);
        info.set_attribute_uint64("time::created", 1_699_000_000);
        info.set_attribute_uint32("time::created-usec", 100);
        info.set_attribute_byte_string("trash::orig-path", "/home/u/Finance/budget.csv");
        info.set_attribute_string("trash::deletion-date", "2026-12-20T10:00:00");
        info.set_icon(&gio::ThemedIcon::new("text-csv"));

        let file = gio::File::for_uri("trash:///budget.csv");
        let item = Rc::new(Item::from_info(&file, &info));
        assert_eq!(item.name(), "budget.csv");
        assert!(item.is_file_like());
        assert_eq!(item.date_modified(), 1_700_000_000_000_250);
        assert_eq!(item.date_created(), 1_699_000_000_000_100);
        assert_ne!(item.item_type(), "");
        assert_eq!(item.size(), 2048);
        assert_ne!(item.path(), "");
        assert_eq!(item.original_folder(), Some("/home/u/Finance"));
        assert!(item.date_deleted().is_some());
        assert_eq!(item.first_tag(), None);
        assert_ne!(item.icon_names.len(), 0);
    }

    #[test]
    fn desktop_shortcuts_show_localized_name_icon_and_shortcut_type() {
        let dir = tempfile::tempdir().unwrap();
        let icon_file = dir.path().join("custom.png");
        std::fs::write(&icon_file, b"png").unwrap();

        std::fs::write(
            dir.path().join("steam.desktop"),
            "[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam\nIcon=steam\n",
        )
        .unwrap();
        let steam = listed(dir.path(), "steam.desktop");
        assert!(steam.is_desktop_shortcut);
        assert_eq!(steam.name, "Steam");
        assert_eq!(steam.edit_name, "steam.desktop");
        assert_eq!(steam.type_name, "Shortcut");
        assert_eq!(steam.icon_names.first().map(String::as_str), Some("steam"));
        assert_eq!(steam.icon_path, None);

        std::fs::write(
            dir.path().join("custom-app.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Custom App\nExec=/bin/true\nIcon={}\n",
                icon_file.display()
            ),
        )
        .unwrap();
        let custom = listed(dir.path(), "custom-app.desktop");
        assert!(custom.is_desktop_shortcut);
        assert_eq!(custom.name, "Custom App");
        assert_eq!(custom.type_name, "Shortcut");
        assert_eq!(custom.icon_path.as_deref(), Some(icon_file.as_path()));

        std::fs::write(dir.path().join("unnamed.desktop"), "[Desktop Entry]\nType=Application\nExec=/bin/true\n")
            .unwrap();
        let unnamed = listed(dir.path(), "unnamed.desktop");
        assert!(unnamed.is_desktop_shortcut);
        assert_eq!(title_case_type_description("macOS application disk image"), "macOS Application Disk Image");
        assert_eq!(title_case_type_description("plain text document"), "Plain Text Document");
        assert_eq!(title_case_type_description("iOS backup"), "iOS Backup");
        assert_eq!(unnamed.name, "unnamed");
        assert_eq!(unnamed.type_name, "Shortcut");
    }
}
