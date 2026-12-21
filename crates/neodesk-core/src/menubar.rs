// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persistent state and customizable Shift-hold alternate actions for the Top Bar Slide-Out Menu.
//!
//! - `menubar.state` (`$XDG_STATE_HOME/neodesk/menubar.state`): persists the user's manual
//!   open/closed preference across bar restarts and focus transitions.
//! - `menubar-shift.toml` (`$XDG_CONFIG_HOME/neodesk/menubar-shift.toml`): configures the global
//!   and user-customized quick-action menus shown when hovering the slide-out menu bar while
//!   holding `Shift`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::{APP_NAME, XdgDirs};

/// Filename for customizable Shift-hold alternate menu items under `$XDG_CONFIG_HOME/neodesk/`.
pub const SHIFT_CONFIG_FILE: &str = "menubar-shift.toml";
/// Filename for stateful open/closed persistence under `$XDG_STATE_HOME/neodesk/`.
pub const STATE_FILE: &str = "menubar.state";

/// One actionable command inside a Shift-hold menu group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftMenuItem {
    /// Display label shown in the menu bar or dropdown.
    pub label: String,
    /// Argv executed when clicked (spawned cleanly without a shell unless `"sh"` is explicitly given).
    pub argv: Vec<String>,
    /// Optional shortcut badge displayed alongside the label (purely informational).
    #[serde(default)]
    pub shortcut: String,
    /// Whether this item is shown in the Shift menu.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// One top-level group shown in the 30 px Shift-hold alternate menu strip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftMenuGroup {
    /// Top-level button title (`"Window"`, `"Capture"`, `"Clipboard"`, `"System"`, `"Custom"`, ...).
    pub title: String,
    /// Dropdown items under this group (if empty, `argv` on a single direct action is not used).
    #[serde(default)]
    pub items: Vec<ShiftMenuItem>,
}

/// Complete customizable configuration for the Shift-hold alternate slide-out menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftMenuConfig {
    /// Whether hovering the slide-out menu while holding Shift activates the alternate menu.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Ordered top-level dropdown groups shown in the Shift-hold strip.
    #[serde(default = "default_groups")]
    pub groups: Vec<ShiftMenuGroup>,
    /// Optional user-defined quick-action buttons pinned directly to the right of the built-in groups.
    #[serde(default)]
    pub custom: Vec<ShiftMenuItem>,
}

const fn default_true() -> bool {
    true
}

fn item(label: &str, argv: &[&str], shortcut: &str) -> ShiftMenuItem {
    ShiftMenuItem {
        label: label.to_owned(),
        argv: argv.iter().map(|s| (*s).to_owned()).collect(),
        shortcut: shortcut.to_owned(),
        enabled: true,
    }
}

/// Curated global OS-wide quick actions shown by default when hovering the slide-out menu + holding `Shift`.
#[must_use]
pub fn default_groups() -> Vec<ShiftMenuGroup> {
    vec![
        ShiftMenuGroup {
            title: "Window".to_owned(),
            items: vec![
                item("Float / Tile Active Window", &["neodesk", "comp", "float"], ""),
                item("Snap Zones", &["neodesk", "snap", "open"], "Super+Z"),
                item("Window Switcher", &["neodesk", "switcher"], "F3"),
                item("Workspace Overview", &["neodesk", "overview"], "Super+Tab"),
            ],
        },
        ShiftMenuGroup {
            title: "Capture".to_owned(),
            items: vec![
                item("Screenshot Region", &["neodesk", "screenshot", "selection"], "Super+Shift+Alt+4"),
                item("Screenshot Full Screen", &["neodesk", "screenshot", "screen"], "Super+Shift+Alt+3"),
                item("Record Screen & Audio", &["neodesk", "screenshot", "toolbar"], "Print"),
                item("Screen Colour Picker", &["neodesk", "colour-picker"], "Super+Shift+C"),
            ],
        },
        ShiftMenuGroup {
            title: "Clipboard".to_owned(),
            items: vec![
                item("Clipboard History", &["neodesk", "clipboard"], "Super+V"),
                item("Type Clipboard Into Window", &["neodesk", "clipboard", "type"], "Super+Ctrl+V"),
                item("Emoji & Symbol Picker", &["neodesk", "emoji"], "Super+."),
                item("On-Screen Keyboard", &["neodesk", "keyboard", "toggle"], "Super+Ctrl+K"),
            ],
        },
        ShiftMenuGroup {
            title: "System".to_owned(),
            items: vec![
                item("Target Drive Share (Thunderbolt)", &["neodesk", "drive-share"], ""),
                item("Thunderbolt Compute Cluster", &["neodesk", "cluster"], ""),
                item("Task Manager", &["neodesk", "task-manager"], "Ctrl+Alt+Del"),
                item("Keyboard Shortcuts Guide", &["neodesk", "shortcuts", "open"], "Super+H"),
                item("Display & Night Light Settings", &["neodesk", "settings", "display"], ""),
                item("NeoDesk Settings", &["neodesk", "settings"], "Super+,"),
                item("Customize Shift Menu…", &["neodesk", "bar", "menubar", "edit-shift"], ""),
            ],
        },
    ]
}

impl Default for ShiftMenuConfig {
    fn default() -> Self {
        Self { enabled: true, groups: default_groups(), custom: Vec::new() }
    }
}

impl ShiftMenuConfig {
    /// Canonical path to `menubar-shift.toml`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join(APP_NAME).join(SHIFT_CONFIG_FILE)
    }

    /// Load `menubar-shift.toml`, returning curated defaults when absent or unreadable.
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    /// Atomically write `menubar-shift.toml`.
    ///
    /// # Errors
    /// Returns an error if the config cannot be serialized or written.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        let body = toml::to_string_pretty(self).map_err(|err| format!("serialize shift menu: {err}"))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, format!("# NeoDesk Shift-hold slide-out menu configuration.\n{body}"))
            .map_err(|err| format!("write {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("replace {}: {err}", path.display())
        })
    }
}

/// Stateful open/closed persistence for the Top Bar Slide-Out Menu Bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MenuBarSavedState {
    /// Whether the user last left the slide-out menu bar open.
    #[serde(default)]
    pub manual_open: bool,
}

impl MenuBarSavedState {
    /// Canonical path to `menubar.state`.
    #[must_use]
    pub fn path(dirs: &XdgDirs) -> PathBuf {
        dirs.state_home.join(APP_NAME).join(STATE_FILE)
    }

    /// Load saved open/closed state (defaults to closed when absent).
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        fs::read_to_string(path).ok().and_then(|raw| toml::from_str(&raw).ok()).unwrap_or_default()
    }

    /// Persist open/closed state atomically.
    ///
    /// # Errors
    /// Returns an error if the state file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
        }
        let tmp = path.with_extension("state.tmp");
        fs::write(&tmp, format!("manual_open = {}\n", self.manual_open))
            .map_err(|err| format!("write {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("replace {}: {err}", path.display())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_menu_config_round_trips_custom_items_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHIFT_CONFIG_FILE);
        assert_eq!(ShiftMenuConfig::load_or_default(&path), ShiftMenuConfig::default());

        let mut cfg = ShiftMenuConfig::default();
        cfg.custom.push(ShiftMenuItem {
            label: "Terminal".to_owned(),
            argv: vec!["neodesk".to_owned(), "terminal".to_owned()],
            shortcut: "Super+Enter".to_owned(),
            enabled: true,
        });
        cfg.save(&path).unwrap();
        let loaded = ShiftMenuConfig::load_or_default(&path);
        assert_eq!(loaded, cfg);
        assert!(loaded.groups.iter().any(|g| g.title == "Window"));
        assert!(loaded.groups.iter().any(|g| g.title == "System"));
    }

    #[test]
    fn menubar_saved_state_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        assert!(!MenuBarSavedState::load_or_default(&path).manual_open);
        MenuBarSavedState { manual_open: true }.save(&path).unwrap();
        assert!(MenuBarSavedState::load_or_default(&path).manual_open);
    }
}
