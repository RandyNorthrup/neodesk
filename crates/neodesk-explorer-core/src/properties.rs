// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Properties window's General page (PROP-01, PROP-02, PROP-03, PROP-04): what the selected items hold, the two
//! attributes Windows shows there, the rule by which Save writes them, a new name, and how full a drive is.
//!
//! Files counts a folder's contents on a worker and shows the figures as they grow; [`measure`] does the same and
//! reports as it goes. The attributes (decision Q12): Read-only is the absence of write permission for the owner;
//! Hidden is the real attribute on Windows' filesystems whose driver keeps one, and elsewhere the item's name in its
//! folder's `.hidden` list ([`crate::hidden`], which also carries it when an item is renamed, moved or copied).

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use gio::prelude::*;

use crate::history::Record;
use crate::location::Location;
use crate::operations::{self, OpError};

const MEASURE_ATTRIBUTES: &str =
    "standard::name,standard::type,standard::size,standard::allocated-size,standard::is-symlink";
const WRITE_BITS: u32 = 0o222;
const OWNER_WRITE: u32 = 0o200;
const PERCENT: f64 = 100.0;
/// Report progress after this many items (and at the end).
pub const PROGRESS_EVERY: u64 = 500;

/// What a selection holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// Files counted (the selected ones and those inside selected folders).
    pub files: u64,
    /// Folders inside the selected folders (Windows does not count the selected folders themselves).
    pub folders: u64,
    /// Bytes.
    pub size: u64,
    /// Bytes taken on disk.
    pub on_disk: u64,
}

/// Count everything in `items` and below, telling `progress` as the figures grow; stops when cancelled.
pub fn measure(items: &[gio::File], cancellable: &gio::Cancellable, mut progress: impl FnMut(&Totals)) -> Totals {
    let mut totals = Totals::default();
    let mut pending: Vec<(gio::File, bool)> = items.iter().map(|f| (f.clone(), true)).collect();
    let mut counted = 0u64;
    while let Some((file, selected)) = pending.pop() {
        if cancellable.is_cancelled() {
            break;
        }
        let Ok(info) =
            file.query_info(MEASURE_ATTRIBUTES, gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(cancellable))
        else {
            continue;
        };
        if info.file_type() == gio::FileType::Directory {
            if !selected {
                totals.folders += 1;
            }
            if let Ok(children) = file.enumerate_children(
                MEASURE_ATTRIBUTES,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(cancellable),
            ) {
                while let Ok(Some(child)) = children.next_file(Some(cancellable)) {
                    if child.file_type() == gio::FileType::Directory && !child.is_symlink() {
                        pending.push((file.child(child.name()), false));
                    } else {
                        add_file(&mut totals, &child);
                        counted += 1;
                        if counted.is_multiple_of(PROGRESS_EVERY) {
                            progress(&totals);
                        }
                    }
                }
            }
        } else {
            add_file(&mut totals, &info);
            counted += 1;
        }
    }
    progress(&totals);
    totals
}

fn add_file(totals: &mut Totals, info: &gio::FileInfo) {
    totals.files += 1;
    totals.size += u64::try_from(info.size()).unwrap_or(0);
    totals.on_disk += info.attribute_uint64("standard::allocated-size");
}

/// Whether `path` is read-only (its owner may not write it).
///
/// # Errors
/// It cannot be read.
pub fn is_read_only(path: &Path) -> io::Result<bool> {
    Ok(std::fs::symlink_metadata(path)?.permissions().mode() & OWNER_WRITE == 0)
}

/// Set or clear Read-only: clearing gives the owner write permission back; setting takes write from everyone.
///
/// # Errors
/// The permissions cannot be changed.
pub fn set_read_only(path: &Path, read_only: bool) -> io::Result<()> {
    let mut permissions = std::fs::metadata(path)?.permissions();
    let mode = permissions.mode();
    permissions.set_mode(if read_only { mode & !WRITE_BITS } else { mode | OWNER_WRITE });
    std::fs::set_permissions(path, permissions)
}

/// A check box of the General page as Files' `bool?`: ticked, clear, or indeterminate (`None`: some of the selected
/// items have the attribute and some do not).
pub type Tristate = Option<bool>;

/// The attribute of a selection (`CombinedProperties.GetSpecialPropertiesAsync`): ticked when every item has it,
/// clear when none has, indeterminate when some have.
#[must_use]
pub fn combined(values: impl IntoIterator<Item = bool>) -> Tristate {
    let (mut all, mut none) = (true, true);
    for value in values {
        all &= value;
        none &= !value;
    }
    match (all, none) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

/// What Save writes for an attribute shown as `original` and left as `edited`: the edited value when it is decided
/// and differs from what was shown, to every selected item; nothing when it is unchanged or indeterminate (Files'
/// `IsReadOnly = IsReadOnlyEditedValue` raises its change, and so writes, only for a new value that is not null).
#[must_use]
pub fn to_write(original: Tristate, edited: Tristate) -> Option<bool> {
    edited.filter(|value| original != Some(*value))
}

/// The name Save gives an item (`GeneralPage.GetNewName`): what is typed, when it is not blank and not the name it
/// had.
#[must_use]
pub fn new_name<'a>(original: &str, typed: &'a str) -> Option<&'a str> {
    (!typed.trim().is_empty() && typed != original).then_some(typed)
}

/// Why Save did not rename an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// The name is not allowed on the item's drive (Files: "This action cannot be done", "The specified item name is
    /// invalid").
    Invalid,
    /// The rename itself failed (the message says why).
    Failed(OpError),
}

/// Rename the item at `location`, shown as `original`, to what was typed (`SaveBaseAsync`): nothing when the name is
/// blank or unchanged, the name checked by the drive's rules (OPS-12) before anything is tried.
///
/// # Errors
/// The name is not allowed there, or the rename failed.
pub fn rename(location: &Location, original: &str, typed: &str) -> Result<Option<(Location, Record)>, RenameError> {
    let Some(name) = new_name(original, typed) else { return Ok(None) };
    operations::check_name(name, location.parent().and_then(|folder| folder.path()).as_deref())
        .map_err(|_| RenameError::Invalid)?;
    operations::rename(location, name).map(Some).map_err(RenameError::Failed)
}

/// Rename a `.desktop` shortcut at `location` from its shown name `original` to `typed`: updates `Name=` in place
/// while preserving `.desktop` and permissions, or keeps the `.desktop` suffix when falling back to a filename rename.
///
/// # Errors
/// The name is invalid or the rename failed.
pub fn rename_desktop_shortcut(
    location: &Location,
    original: &str,
    typed: &str,
) -> Result<Option<(Location, Option<Record>)>, RenameError> {
    let Some(name) = new_name(original, typed) else { return Ok(None) };
    if name.contains(['\0', '\r', '\n']) {
        return Err(RenameError::Invalid);
    }
    operations::rename_desktop_shortcut(location, name).map(Some).map_err(RenameError::Failed)
}

/// How much of a drive is used, in percent (`DrivePercentageValue`: 0 for a drive that says no capacity).
#[must_use]
pub fn used_percent(used: u64, capacity: u64) -> f64 {
    if capacity == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)] // a ratio, as Files' (double) casts
    let ratio = used as f64 / capacity as f64;
    ratio * PERCENT
}

/// The ring's text (`{0:0}%`: whole percent, rounded half away from zero as .NET rounds).
#[must_use]
pub fn percent_text(percent: f64) -> String {
    format!("{}%", crate::dotnet_format::whole(percent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_counted_as_windows_counts_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/one.txt"), b"12345").unwrap();
        std::fs::write(dir.path().join("a/b/two.txt"), b"123").unwrap();
        std::fs::write(dir.path().join("top.txt"), b"1").unwrap();
        let mut reports = 0;
        let totals = measure(
            &[gio::File::for_path(dir.path().join("a")), gio::File::for_path(dir.path().join("top.txt"))],
            &gio::Cancellable::new(),
            |_| reports += 1,
        );
        assert_eq!((totals.files, totals.folders, totals.size), (3, 1, 9));
        assert!(totals.on_disk >= totals.size || totals.on_disk == 0);
        assert!(reports >= 1);
    }

    #[test]
    fn read_only_is_the_owners_write_permission() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x.txt");
        std::fs::write(&file, b"").unwrap();
        assert!(!is_read_only(&file).unwrap());
        set_read_only(&file, true).unwrap();
        assert!(is_read_only(&file).unwrap());
        set_read_only(&file, false).unwrap();
        assert!(!is_read_only(&file).unwrap());
    }

    #[test]
    fn a_selection_is_ticked_clear_or_indeterminate() {
        assert_eq!(combined([true, true]), Some(true));
        assert_eq!(combined([false, false]), Some(false));
        assert_eq!(combined([true, false, true]), None);
        assert_eq!(combined([false]), Some(false));
    }

    #[test]
    fn save_writes_only_a_decided_change() {
        // left as shown: nothing written, whatever it shows
        for shown in [Some(true), Some(false), None] {
            assert_eq!(to_write(shown, shown), None, "{shown:?} left alone");
        }
        // a mixed selection left indeterminate keeps every item's own value (the old OK cleared them all)
        assert_eq!(to_write(None, None), None);
        // a change is written, to every item
        assert_eq!(to_write(None, Some(true)), Some(true));
        assert_eq!(to_write(None, Some(false)), Some(false));
        assert_eq!(to_write(Some(false), Some(true)), Some(true));
        assert_eq!(to_write(Some(true), Some(false)), Some(false));
    }

    #[test]
    fn save_with_hidden_ticked_and_a_new_name_hides_the_new_name() {
        // Save writes Hidden, then renames (SaveBaseAsync's order): the rename takes the attribute with it
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("readme.md");
        std::fs::write(&file, b"x").unwrap();
        crate::hidden::set_hidden(&file, true).unwrap();
        let (renamed, _) = rename(&Location::from_path(&file), "readme.md", "readme2.md").unwrap().unwrap();
        let renamed = renamed.path().unwrap();
        assert!(crate::hidden::is_hidden(&renamed).unwrap(), "the renamed item is hidden");
        assert_eq!(std::fs::read_to_string(dir.path().join(".hidden")).unwrap(), "readme2.md\n", "not the old name");
        std::fs::write(&file, b"later").unwrap();
        assert!(!crate::hidden::is_hidden(&file).unwrap(), "a later readme.md is not hidden");
    }

    #[test]
    fn save_renames_only_to_a_new_allowed_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let at = Location::from_path(&file);
        assert_eq!(rename(&at, "a.txt", "a.txt"), Ok(None), "unchanged");
        assert_eq!(rename(&at, "a.txt", "   "), Ok(None), "blank: the name stays");
        assert_eq!(rename(&at, "a.txt", "b/c.txt"), Err(RenameError::Invalid), "not a name on any drive");
        assert!(file.exists(), "nothing tried");
        std::fs::write(dir.path().join("taken.txt"), b"").unwrap();
        assert!(matches!(rename(&at, "a.txt", "taken.txt"), Err(RenameError::Failed(_))), "a taken name is refused");
        let (renamed, _) = rename(&at, "a.txt", "b.txt").unwrap().unwrap();
        assert_eq!(renamed.path(), Some(dir.path().join("b.txt")));
        assert!(!file.exists() && dir.path().join("b.txt").exists());
    }

    #[test]
    fn the_ring_says_whole_percent_of_the_capacity_used() {
        assert!((used_percent(5, 8) - 62.5).abs() < f64::EPSILON);
        assert_eq!(percent_text(used_percent(5, 8)), "63%", ".NET rounds half away from zero");
        assert_eq!(percent_text(used_percent(0, 8)), "0%");
        assert_eq!(percent_text(used_percent(8, 8)), "100%");
        assert_eq!(percent_text(used_percent(1, 3)), "33%");
        assert_eq!(used_percent(1, 0), 0.0, "no capacity: 0, as Files says");
    }

    #[test]
    fn desktop_shortcut_rename_updates_name_and_keeps_working_launcher() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let desktop = dir.path().join("steam.desktop");
        std::fs::write(&desktop, "[Desktop Entry]\nType=Application\nName=Steam\nExec=/usr/bin/steam %U\nIcon=steam\n")
            .unwrap();
        std::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o755)).unwrap();
        let loc = Location::from_path(&desktop);

        let result = rename_desktop_shortcut(&loc, "Steam", "My Steam").unwrap().unwrap();
        assert_eq!(result.0.path(), Some(desktop.clone()), "keeps .desktop path intact");
        let item = crate::listing::item_at(&gio::File::for_path(&desktop)).unwrap();
        assert_eq!(item.name, "My Steam");
        assert_eq!(item.type_name, "Shortcut");
        assert_eq!(item.icon_names.first().map(String::as_str), Some("steam"));
        let mode = std::fs::metadata(&desktop).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode & 0o100, 0o100, "preserves executable bit");
        let app = gio_unix::DesktopAppInfo::from_filename(&desktop).expect("still valid launcher");
        assert_eq!(app.name(), "My Steam");
        assert_eq!(app.commandline().unwrap().to_string_lossy(), "/usr/bin/steam %U");
    }
}
