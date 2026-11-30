// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Views/Layouts/BaseLayoutPage.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/Layouts/BaseLayoutViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/SidebarViewModel.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/ViewModels/UserControls/NavigationToolbarViewModel.cs (MIT)

//! What dropping dragged items does (OPS-16): Files' rules choosing a move, a copy or a link, and the caption shown
//! while the items are held over the place they would go.
//!
//! The rules are `BaseLayoutPage.Item_DragOver` (a folder, program or script of the list), `BaseLayoutViewModel.
//! DragOverAsync` (the folder shown), `SidebarViewModel.HandleLocationItemDragOverAsync` (a pinned folder, a drive, the
//! Recycle Bin) and `NavigationToolbarViewModel.PathBoxItem_DragOver` (a breadcrumb). Windows' "same drive" (the
//! paths' roots, `AreItemsInSameDrive`) is the same filesystem here (the device a path is on), which is what decides
//! whether a move is a rename or a copy and delete. Files' rule for items inside a zip archive (always a copy) waits
//! for archives to be browsed as folders (ARC).

/// The keys held while dragging (`DragDropModifiers`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // three keys
pub struct Modifiers {
    /// Ctrl.
    pub control: bool,
    /// Shift.
    pub shift: bool,
    /// Alt.
    pub alt: bool,
}

/// What a drop does (`DataPackageOperation`, and an open with the program dropped on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Move the items there (in the Recycle Bin: to the Recycle Bin).
    Move,
    /// Copy them there.
    Copy,
    /// Make a shortcut to each there (Q15: a symbolic link).
    Link,
    /// Run the program dropped on with the items (only items dragged from File Explorer itself).
    OpenWith,
    /// Pin the folders to the sidebar (at a place in Pinned), or move a pin there.
    Pin,
}

/// An item being dragged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dragged {
    /// Its URI.
    pub uri: String,
    /// The filesystem it is on (a local path's device), when known.
    pub device: Option<u64>,
}

/// What the items are held over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A folder (a drive's root too).
    Folder,
    /// A program or script that may run (`IsExecutable || IsScriptFile`).
    Program,
    /// The Recycle Bin, or a folder in it.
    RecycleBin,
}

/// The place the items would go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target<'a> {
    /// Its URI.
    pub uri: &'a str,
    /// Its name, for the caption.
    pub name: &'a str,
    /// The filesystem it is on, when known.
    pub device: Option<u64>,
    /// What it is.
    pub kind: Kind,
}

/// What a drop there would do, and the caption saying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// What it does.
    pub effect: Effect,
    /// "Move to Documents" (`DragUIOverride.Caption`).
    pub caption: String,
}

/// `MoveToFolderCaptionText`, `CopyToFolderCaptionText`, `LinkToFolderCaptionText`, `OpenWith`, `PinFolderToSidebar`,
/// `ReorderSidebarItemsDialogText` (`Resources.resw`).
pub const MOVE_TO: &str = "Move to {0}";
/// See [`MOVE_TO`].
pub const COPY_TO: &str = "Copy to {0}";
/// See [`MOVE_TO`].
pub const LINK_IN: &str = "Create link in {0}";
/// See [`MOVE_TO`].
pub const OPEN_WITH: &str = "Open with";
/// See [`MOVE_TO`].
pub const PIN_TO_SIDEBAR: &str = "Pin to Sidebar";
/// See [`MOVE_TO`].
pub const REORDER: &str = "Reorder sidebar items";

fn trimmed(uri: &str) -> &str {
    let bare = uri.trim_end_matches('/');
    if bare.ends_with(':') { uri } else { bare } // "file:///" keeps its root
}

/// Whether `inner` is `outer` or inside it.
fn within(inner: &str, outer: &str) -> bool {
    let (inner, outer) = (trimmed(inner), trimmed(outer));
    inner == outer || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/') || outer.ends_with('/'))
}

/// The folder `uri` is in.
fn parent(uri: &str) -> &str {
    let bare = trimmed(uri);
    bare.rfind('/').map_or(bare, |at| if bare[..at].ends_with('/') { &bare[..=at] } else { &bare[..at] })
}

/// `ContainsDestinationOrAncestor`: one of the items is `target` or holds it.
#[must_use]
pub fn holds(dragged: &[Dragged], target: &str) -> bool {
    dragged.iter().any(|item| within(target, &item.uri))
}

/// `AreItemsAlreadyInFolder`: every item is in `folder` already.
#[must_use]
pub fn all_in(dragged: &[Dragged], folder: &str) -> bool {
    dragged.iter().all(|item| trimmed(parent(&item.uri)) == trimmed(folder))
}

fn caption(text: &str, name: &str) -> String {
    text.replace("{0}", name)
}

/// The chain the list, the folder shown and the sidebar share: the keys first, then the filesystem.
fn chosen(dragged: &[Dragged], target: &Target<'_>, keys: Modifiers) -> Decision {
    let (effect, text) = if keys.alt || (keys.control && keys.shift) {
        (Effect::Link, LINK_IN)
    } else if keys.control {
        (Effect::Copy, COPY_TO)
    } else if keys.shift || dragged.iter().any(|item| item.device.is_some() && item.device == target.device) {
        (Effect::Move, MOVE_TO)
    } else {
        (Effect::Copy, COPY_TO)
    };
    Decision { effect, caption: caption(text, target.name) }
}

/// Items held over a folder, program or script of the list (`Item_DragOver`); `inside` tells whether they come from
/// File Explorer itself (only then does a program run with them; from another app a program is no place to drop).
#[must_use]
pub fn on_item(dragged: &[Dragged], target: &Target<'_>, keys: Modifiers, inside: bool) -> Option<Decision> {
    if dragged.is_empty() {
        return None;
    }
    match target.kind {
        Kind::Program if !inside => None,
        Kind::Program if dragged.iter().any(|item| trimmed(&item.uri) == trimmed(target.uri)) => None,
        Kind::Program => {
            Some(Decision { effect: Effect::OpenWith, caption: format!("{OPEN_WITH} {}", target.name) })
        }
        _ if holds(dragged, target.uri) => None,
        Kind::RecycleBin => Some(Decision { effect: Effect::Move, caption: caption(MOVE_TO, target.name) }),
        Kind::Folder => Some(chosen(dragged, target, keys)),
    }
}

/// Items held over the folder shown (`DragOverAsync`): refused when every item is in it already, when it is one of them
/// or inside one; in the Recycle Bin they go to the Recycle Bin.
#[must_use]
pub fn on_folder(dragged: &[Dragged], target: &Target<'_>, keys: Modifiers) -> Option<Decision> {
    if dragged.is_empty() || all_in(dragged, target.uri) || holds(dragged, target.uri) {
        return None;
    }
    if target.kind == Kind::RecycleBin {
        return Some(Decision { effect: Effect::Move, caption: caption(MOVE_TO, target.name) });
    }
    Some(chosen(dragged, target, keys))
}

/// Items held over a breadcrumb (`PathBoxItem_DragOver`): refused when one of them is the crumb or holds it, or when
/// every item is in that folder already; otherwise a move, whatever keys are held, as Files has it.
#[must_use]
pub fn on_breadcrumb(dragged: &[Dragged], target: &Target<'_>) -> Option<Decision> {
    if dragged.is_empty() || holds(dragged, target.uri) || all_in(dragged, target.uri) {
        return None;
    }
    Some(Decision { effect: Effect::Move, caption: caption(MOVE_TO, target.name) })
}

/// Folders held over the edge of a pinned folder, or over Pinned's header (`SidebarViewModel`'s edge drop): a pin
/// dragged moves there ("Reorder sidebar items"); folders not pinned are pinned there ("Pin to Sidebar").
#[must_use]
pub fn on_pins(dragged_pin: bool, unpinned_folders: bool) -> Option<Decision> {
    if dragged_pin {
        Some(Decision { effect: Effect::Pin, caption: REORDER.to_owned() })
    } else if unpinned_folders {
        Some(Decision { effect: Effect::Pin, caption: PIN_TO_SIDEBAR.to_owned() })
    } else {
        None
    }
}

/// `ShortcutCreateNewSuffix`: the name of a shortcut to an item called `name`.
#[must_use]
pub fn shortcut_name(name: &str) -> String {
    "{0} - shortcut".replace("{0}", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(uri: &str, device: u64) -> Dragged {
        Dragged { uri: uri.to_owned(), device: Some(device) }
    }

    fn folder(uri: &'static str, device: u64) -> Target<'static> {
        let name = uri.rsplit('/').next().unwrap_or(uri);
        Target { uri, name, device: Some(device), kind: Kind::Folder }
    }

    const NONE: Modifiers = Modifiers { control: false, shift: false, alt: false };
    const CTRL: Modifiers = Modifiers { control: true, shift: false, alt: false };
    const SHIFT: Modifiers = Modifiers { control: false, shift: true, alt: false };
    const ALT: Modifiers = Modifiers { control: false, shift: false, alt: true };
    const CTRL_SHIFT: Modifiers = Modifiers { control: true, shift: true, alt: false };

    fn effect(decision: Option<Decision>) -> Option<Effect> {
        decision.map(|d| d.effect)
    }

    #[test]
    fn the_same_filesystem_moves_another_copies() {
        let report = [item("file:///home/u/a/report.txt", 1)];
        let docs = folder("file:///home/u/Documents", 1);
        let usb = folder("file:///run/media/u/USB", 2);
        assert_eq!(
            on_item(&report, &docs, NONE, true),
            Some(Decision { effect: Effect::Move, caption: "Move to Documents".to_owned() })
        );
        assert_eq!(
            on_item(&report, &usb, NONE, true),
            Some(Decision { effect: Effect::Copy, caption: "Copy to USB".to_owned() })
        );
        // AreItemsInSameDrive: any item on the target's filesystem
        let mixed = [item("file:///run/media/u/USB/x", 2), item("file:///home/u/y", 1)];
        assert_eq!(effect(on_item(&mixed, &docs, NONE, true)), Some(Effect::Move));
        // an unknown filesystem is not the same as an unknown one
        let remote = [Dragged { uri: "sftp://h/x".to_owned(), device: None }];
        let unknown = Target { device: None, ..docs };
        assert_eq!(effect(on_item(&remote, &unknown, NONE, false)), Some(Effect::Copy));
    }

    #[test]
    fn keys_choose_before_the_filesystem() {
        let report = [item("file:///home/u/a/report.txt", 1)];
        let docs = folder("file:///home/u/Documents", 1);
        let usb = folder("file:///run/media/u/USB", 2);
        assert_eq!(effect(on_item(&report, &docs, CTRL, true)), Some(Effect::Copy));
        assert_eq!(effect(on_item(&report, &usb, SHIFT, true)), Some(Effect::Move));
        assert_eq!(on_item(&report, &docs, ALT, true).unwrap().caption, "Create link in Documents");
        assert_eq!(effect(on_item(&report, &usb, CTRL_SHIFT, true)), Some(Effect::Link));
        assert_eq!(effect(on_folder(&report, &usb, ALT)), Some(Effect::Link));
    }

    #[test]
    fn a_folder_is_no_place_for_itself_or_what_holds_it() {
        let projects = [item("file:///home/u/Documents/Projects", 1)];
        assert_eq!(on_item(&projects, &folder("file:///home/u/Documents/Projects", 1), NONE, true), None);
        assert_eq!(on_item(&projects, &folder("file:///home/u/Documents/Projects/deep", 1), NONE, true), None);
        // a sibling whose name begins the same is another folder
        assert!(on_item(&projects, &folder("file:///home/u/Documents/Projects2", 1), NONE, true).is_some());
        assert_eq!(on_item(&[], &folder("file:///x", 1), NONE, true), None, "nothing dragged");
    }

    #[test]
    fn the_folder_shown_refuses_what_is_in_it_already() {
        let docs = folder("file:///home/u/Documents", 1);
        let both_here = [item("file:///home/u/Documents/a", 1), item("file:///home/u/Documents/b", 1)];
        assert_eq!(on_folder(&both_here, &docs, NONE), None);
        let one_elsewhere = [item("file:///home/u/Documents/a", 1), item("file:///home/u/Music/b", 1)];
        assert_eq!(effect(on_folder(&one_elsewhere, &docs, NONE)), Some(Effect::Move), "one is not in it yet");
        let root = folder("file:///", 1);
        assert_eq!(on_folder(&[item("file:///etc", 1)], &root, NONE), None, "in the root already");
        assert_eq!(on_folder(&[item("file:///home", 1)], &folder("file:///home/u", 1), NONE), None, "inside one");
    }

    #[test]
    fn the_recycle_bin_takes_them_whatever_the_keys() {
        let bin = Target { uri: "trash:///", name: "Recycle Bin", device: None, kind: Kind::RecycleBin };
        let report = [item("file:///home/u/report.txt", 1)];
        assert_eq!(
            on_folder(&report, &bin, CTRL),
            Some(Decision { effect: Effect::Move, caption: "Move to Recycle Bin".to_owned() })
        );
        assert_eq!(effect(on_item(&report, &bin, ALT, false)), Some(Effect::Move));
    }

    #[test]
    fn a_program_runs_with_items_only_from_file_explorer() {
        let tool = Target { uri: "file:///home/u/bin/tool", name: "tool", device: Some(1), kind: Kind::Program };
        let report = [item("file:///home/u/report.txt", 1)];
        assert_eq!(
            on_item(&report, &tool, NONE, true),
            Some(Decision { effect: Effect::OpenWith, caption: "Open with tool".to_owned() })
        );
        assert_eq!(on_item(&report, &tool, NONE, false), None, "dropped from another app: never run");
        assert_eq!(on_item(&[item("file:///home/u/bin/tool", 1)], &tool, NONE, true), None, "on itself");
    }

    #[test]
    fn a_breadcrumb_moves_unless_it_would_change_nothing() {
        let home = folder("file:///home/u", 1);
        assert_eq!(
            on_breadcrumb(&[item("file:///home/u/Documents/a", 1)], &home),
            Some(Decision { effect: Effect::Move, caption: "Move to u".to_owned() })
        );
        assert_eq!(on_breadcrumb(&[item("file:///home/u/a", 1)], &home), None, "already there");
        assert_eq!(on_breadcrumb(&[item("file:///home", 1)], &home), None, "holds it");
    }

    #[test]
    fn pins_move_or_are_made_and_shortcuts_are_named() {
        assert_eq!(on_pins(true, false).unwrap().caption, "Reorder sidebar items");
        assert_eq!(on_pins(false, true).unwrap().caption, "Pin to Sidebar");
        assert_eq!(on_pins(false, false), None, "no folder to pin");
        assert_eq!(shortcut_name("report.txt"), "report.txt - shortcut");
    }
}
