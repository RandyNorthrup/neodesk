// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Slide-out App Menu registration for `neodesk-edit` using canonical [`neodesk_core::appmenu`].

use std::rc::Rc;

use neodesk_core::appmenu::{AppMenuRegistration, MenuEntry, MenuSection};

const MENU_PATH: &str = "/org/neodesk/TextEditor/Menu";
const APP_ID: &str = "org.neodesk.TextEditor";

/// Menu item IDs dispatched when the user clicks an entry in NeoDesk's slide-out menu bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    NewTab,
    Open,
    Save,
    SaveAs,
    CloseTab,
    FindReplace,
    ToggleWrap,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

impl MenuAction {
    #[must_use]
    pub const fn from_id(id: i32) -> Option<Self> {
        match id {
            101 => Some(Self::NewTab),
            102 => Some(Self::Open),
            103 => Some(Self::Save),
            104 => Some(Self::SaveAs),
            106 => Some(Self::CloseTab),
            201 => Some(Self::FindReplace),
            202 => Some(Self::ToggleWrap),
            301 => Some(Self::ZoomIn),
            302 => Some(Self::ZoomOut),
            303 => Some(Self::ZoomReset),
            _ => None,
        }
    }
}

const SECTIONS: &[MenuSection] = &[
    MenuSection {
        id: 10,
        label: "_File",
        items: &[
            MenuEntry::Action { id: 101, label: "New Tab", shortcut: Some(&["Control", "t"]) },
            MenuEntry::Action { id: 102, label: "Open\u{2026}", shortcut: Some(&["Control", "o"]) },
            MenuEntry::Action { id: 103, label: "Save", shortcut: Some(&["Control", "s"]) },
            MenuEntry::Action { id: 104, label: "Save As\u{2026}", shortcut: Some(&["Control", "Shift", "s"]) },
            MenuEntry::Separator { id: 105 },
            MenuEntry::Action { id: 106, label: "Close Tab", shortcut: Some(&["Control", "w"]) },
        ],
    },
    MenuSection {
        id: 20,
        label: "_Edit",
        items: &[
            MenuEntry::Action { id: 201, label: "Find & Replace", shortcut: Some(&["Control", "f"]) },
            MenuEntry::Action { id: 202, label: "Toggle Word Wrap", shortcut: None },
        ],
    },
    MenuSection {
        id: 30,
        label: "_View",
        items: &[
            MenuEntry::Action { id: 301, label: "Zoom In", shortcut: Some(&["Control", "plus"]) },
            MenuEntry::Action { id: 302, label: "Zoom Out", shortcut: Some(&["Control", "minus"]) },
            MenuEntry::Action { id: 303, label: "Reset Zoom", shortcut: Some(&["Control", "0"]) },
        ],
    },
];

/// Active D-Bus menu registration kept alive for the lifetime of the editor window.
pub struct MenuRegistration {
    _reg: AppMenuRegistration,
}

impl MenuRegistration {
    /// Export `/org/neodesk/TextEditor/Menu` on the session bus and register with `org.neodesk.Bar.MenuBar`.
    #[must_use]
    pub fn register(on_action: Rc<dyn Fn(MenuAction)>) -> Option<Self> {
        let reg = AppMenuRegistration::register(
            APP_ID,
            MENU_PATH,
            SECTIONS,
            Rc::new(move |id| {
                if let Some(action) = MenuAction::from_id(id) {
                    on_action(action);
                }
            }),
        )?;
        Some(Self { _reg: reg })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_layout_matches_canonical_dbusmenu_signature() {
        let layout = neodesk_core::appmenu::build_layout(SECTIONS);
        assert_eq!(layout.type_().as_str(), "(ia{sv}av)");
        assert_eq!(MenuAction::from_id(101), Some(MenuAction::NewTab));
        assert_eq!(MenuAction::from_id(303), Some(MenuAction::ZoomReset));
        assert_eq!(MenuAction::from_id(999), None);
    }
}
