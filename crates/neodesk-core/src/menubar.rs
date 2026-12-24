// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Persistent state and customizable secondary smart-widget & action strip for the Top Bar Slide-Out Menu.
//!
//! - `menubar.state` (`$XDG_STATE_HOME/neodesk/menubar.state`): persists the user's manual
//!   open/closed preference across bar restarts and focus transitions.
//! - `menubar-shift.toml` (`$XDG_CONFIG_HOME/neodesk/menubar-shift.toml`): configures the widgets,
//!   ordering, `Left`/`Center`/`Right` alignment, widget options, global quick-action menus, and custom
//!   shortcuts shown whenever the focused window has no menu bar (default secondary face) or when
//!   hovering an app menu bar while holding `Shift`.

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

/// Horizontal zone / alignment of a widget inside the 30 px slide-out secondary bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetAlign {
    /// Pinned in the left zone.
    #[default]
    Left,
    /// Pinned in the center zone.
    Center,
    /// Pinned in the right zone (left of the Settings gear).
    Right,
}

impl WidgetAlign {
    /// Short single-letter pill label for compact per-widget alignment buttons.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Left => "L",
            Self::Center => "C",
            Self::Right => "R",
        }
    }

    /// Human-readable alignment label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Center => "Center",
            Self::Right => "Right",
        }
    }
}

/// Built-in smart widget kinds available on the slide-out secondary bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetKind {
    /// Global quick-action dropdown menus (`Window`, `Capture`, `Clipboard`, `System`) + custom pills.
    Actions,
    /// Smart MPRIS2 Now Playing track readout and `Prev / Play-Pause / Next` media controls.
    Media,
    /// Live weather condition icon, temperature, and city (Open-Meteo, auto-location or custom city).
    Weather,
    /// Live CPU %, RAM usage, and CPU package temperature (click opens Task Manager).
    SystemMonitor,
    /// Live root disk + mounted drive free space with mini usage meter (click opens File Explorer).
    Storage,
    /// Live network download / upload throughput across active interfaces (click opens Network Settings).
    Network,
    /// Live battery wattage / charge or AC status (click opens Power Settings).
    Power,
    /// Live system uptime and 1-minute load average.
    Uptime,
}

impl WidgetKind {
    /// Canonical list of every built-in widget kind in default presentation order.
    pub const ALL: [Self; 8] = [
        Self::Actions,
        Self::Media,
        Self::Weather,
        Self::SystemMonitor,
        Self::Storage,
        Self::Network,
        Self::Power,
        Self::Uptime,
    ];

    /// Display title shown in the Settings Gear customization popover.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Actions => "Quick Actions",
            Self::Media => "Media Controls",
            Self::Weather => "Weather",
            Self::SystemMonitor => "System Monitor",
            Self::Storage => "Storage",
            Self::Network => "Network Speed",
            Self::Power => "Power & Battery",
            Self::Uptime => "System Uptime",
        }
    }

    /// Concise subtitle describing what the widget displays.
    #[must_use]
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Actions => "Window, Capture, Clipboard & System menus",
            Self::Media => "Now Playing track + play, pause & skip",
            Self::Weather => "Live local temperature & conditions",
            Self::SystemMonitor => "Live CPU %, RAM & package temperature",
            Self::Storage => "SSD free space & usage bar",
            Self::Network => "Live download & upload throughput",
            Self::Power => "Live wattage & battery status",
            Self::Uptime => "Session uptime & load average",
        }
    }

    /// Symbolic icon name representing this widget.
    #[must_use]
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Actions => "open-menu-symbolic",
            Self::Media => "audio-x-generic-symbolic",
            Self::Weather => "weather-few-clouds-symbolic",
            Self::SystemMonitor => "power-profile-performance-symbolic",
            Self::Storage => "drive-harddisk-symbolic",
            Self::Network => "network-transmit-receive-symbolic",
            Self::Power => "battery-good-symbolic",
            Self::Uptime => "preferences-system-time-symbolic",
        }
    }
}

/// Placement and visibility of one widget on the slide-out secondary bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetEntry {
    /// Which smart widget to render.
    pub kind: WidgetKind,
    /// Whether this widget is currently enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Horizontal zone (`Left`, `Center`, or `Right`) where this widget sits.
    #[serde(default)]
    pub align: WidgetAlign,
}

/// Smart per-widget options persisted alongside the widget layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetSettings {
    /// Custom weather city (e.g. `"Seattle"` or `"Tokyo"`). Empty = auto-detect via IP / timezone.
    #[serde(default)]
    pub weather_location: String,
    /// Display weather temperature in Fahrenheit (`true`) or Celsius (`false`).
    #[serde(default = "default_true")]
    pub weather_fahrenheit: bool,
    /// Automatically hide the Media widget pill when no media player is active.
    #[serde(default = "default_true")]
    pub media_hide_when_idle: bool,
    /// Include CPU package temperature inside the System Monitor widget when available.
    #[serde(default = "default_true")]
    pub sysmon_show_temp: bool,
}

impl Default for WidgetSettings {
    fn default() -> Self {
        Self {
            weather_location: String::new(),
            weather_fahrenheit: true,
            media_hide_when_idle: true,
            sysmon_show_temp: true,
        }
    }
}

/// Curated smart-split default widget layout for the 30 px secondary slide-out bar.
#[must_use]
pub fn default_widgets() -> Vec<WidgetEntry> {
    vec![
        WidgetEntry { kind: WidgetKind::Actions, enabled: true, align: WidgetAlign::Left },
        WidgetEntry { kind: WidgetKind::Media, enabled: true, align: WidgetAlign::Center },
        WidgetEntry { kind: WidgetKind::Weather, enabled: true, align: WidgetAlign::Center },
        WidgetEntry { kind: WidgetKind::SystemMonitor, enabled: true, align: WidgetAlign::Right },
        WidgetEntry { kind: WidgetKind::Storage, enabled: true, align: WidgetAlign::Right },
        WidgetEntry { kind: WidgetKind::Network, enabled: false, align: WidgetAlign::Right },
        WidgetEntry { kind: WidgetKind::Power, enabled: false, align: WidgetAlign::Right },
        WidgetEntry { kind: WidgetKind::Uptime, enabled: false, align: WidgetAlign::Left },
    ]
}

/// Complete customizable configuration for the secondary slide-out widget & quick-action bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShiftMenuConfig {
    /// Whether hovering an app menu bar while holding Shift flips to the secondary strip.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Ordered smart widgets with per-widget visibility and `Left`/`Center`/`Right` alignment.
    #[serde(default = "default_widgets")]
    pub widgets: Vec<WidgetEntry>,
    /// Smart per-widget options (weather city/unit, media auto-hide, CPU temp).
    #[serde(default)]
    pub widget_settings: WidgetSettings,
    /// Ordered top-level dropdown groups shown inside the `Quick Actions` widget.
    #[serde(default = "default_groups")]
    pub groups: Vec<ShiftMenuGroup>,
    /// Optional user-defined quick-action buttons pinned alongside `Quick Actions`.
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
        Self {
            enabled: true,
            widgets: default_widgets(),
            widget_settings: WidgetSettings::default(),
            groups: default_groups(),
            custom: Vec::new(),
        }
    }
}

impl ShiftMenuConfig {
    /// Return every built-in widget in the user's configured order, deduplicating any repeated kinds
    /// and appending any newly introduced built-in widgets with their default placement.
    #[must_use]
    pub fn normalized_widgets(&self) -> Vec<WidgetEntry> {
        if self.widgets.is_empty() {
            return default_widgets();
        }
        let mut out = Vec::with_capacity(WidgetKind::ALL.len());
        for entry in &self.widgets {
            if !out.iter().any(|existing: &WidgetEntry| existing.kind == entry.kind) {
                out.push(entry.clone());
            }
        }
        for mut fallback in default_widgets() {
            if !out.iter().any(|existing| existing.kind == fallback.kind) {
                fallback.enabled = false;
                out.push(fallback);
            }
        }
        out
    }

    /// Normalize `self.widgets` in place so mutations operate on a complete, deduplicated list.
    pub fn ensure_normalized_widgets(&mut self) {
        self.widgets = self.normalized_widgets();
    }

    /// Align every widget to `align` (`Left`, `Center`, or `Right`).
    pub fn set_all_alignment(&mut self, align: WidgetAlign) {
        self.ensure_normalized_widgets();
        for entry in &mut self.widgets {
            entry.align = align;
        }
    }

    /// Restore the curated balanced `Left / Center / Right` Smart Split alignment while preserving
    /// enabled toggles and order.
    pub fn apply_smart_split(&mut self) {
        self.ensure_normalized_widgets();
        let defaults = default_widgets();
        for entry in &mut self.widgets {
            if let Some(def) = defaults.iter().find(|d| d.kind == entry.kind) {
                entry.align = def.align;
            }
        }
    }

    /// If every enabled widget currently shares one alignment, return it (used to highlight the active
    /// global alignment pill in the Settings Gear customizer).
    #[must_use]
    pub fn uniform_alignment(&self) -> Option<WidgetAlign> {
        let widgets = self.normalized_widgets();
        let mut iter = widgets.iter().filter(|w| w.enabled).map(|w| w.align);
        let first = iter.next()?;
        iter.all(|a| a == first).then_some(first)
    }

    /// Enable or disable a single widget by `kind`.
    pub fn set_widget_enabled(&mut self, kind: WidgetKind, enabled: bool) {
        self.ensure_normalized_widgets();
        if let Some(entry) = self.widgets.iter_mut().find(|w| w.kind == kind) {
            entry.enabled = enabled;
        }
    }

    /// Set the horizontal zone (`Left`, `Center`, or `Right`) of a single widget by `kind`.
    pub fn set_widget_align(&mut self, kind: WidgetKind, align: WidgetAlign) {
        self.ensure_normalized_widgets();
        if let Some(entry) = self.widgets.iter_mut().find(|w| w.kind == kind) {
            entry.align = align;
        }
    }

    /// Move `kind` up (`delta < 0`) or down (`delta > 0`) in display order; returns `true` if moved.
    pub fn move_widget(&mut self, kind: WidgetKind, delta: isize) -> bool {
        self.ensure_normalized_widgets();
        let Some(pos) = self.widgets.iter().position(|w| w.kind == kind) else {
            return false;
        };
        let target = pos.checked_add_signed(delta);
        let Some(next) = target.filter(|&i| i < self.widgets.len()) else {
            return false;
        };
        if next == pos {
            return false;
        }
        let item = self.widgets.remove(pos);
        self.widgets.insert(next, item);
        true
    }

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
    fn widget_arrangement_alignment_and_backwards_compat_toml_work() {
        // Older TOML without `widgets` or `widget_settings` still loads cleanly with smart defaults.
        let legacy: ShiftMenuConfig = toml::from_str("enabled = true\n").unwrap();
        let widgets = legacy.normalized_widgets();
        assert_eq!(widgets.len(), WidgetKind::ALL.len());
        assert_eq!(widgets[0].kind, WidgetKind::Actions);
        assert_eq!(widgets[0].align, WidgetAlign::Left);
        assert!(legacy.uniform_alignment().is_none(), "default smart split spans Left, Center and Right");

        let mut cfg = ShiftMenuConfig::default();
        cfg.set_all_alignment(WidgetAlign::Center);
        assert_eq!(cfg.uniform_alignment(), Some(WidgetAlign::Center));

        cfg.set_all_alignment(WidgetAlign::Right);
        assert_eq!(cfg.uniform_alignment(), Some(WidgetAlign::Right));

        cfg.set_all_alignment(WidgetAlign::Left);
        assert_eq!(cfg.uniform_alignment(), Some(WidgetAlign::Left));

        cfg.apply_smart_split();
        assert!(cfg.uniform_alignment().is_none());

        // Move Weather up above Media and pin it to Right.
        assert!(cfg.move_widget(WidgetKind::Weather, -1));
        assert_eq!(cfg.widgets[1].kind, WidgetKind::Weather);
        assert!(!cfg.move_widget(WidgetKind::Actions, -1), "first item cannot move above index 0");

        cfg.set_widget_align(WidgetKind::Weather, WidgetAlign::Right);
        cfg.set_widget_enabled(WidgetKind::Network, true);
        cfg.widget_settings.weather_location = "Seattle".to_owned();
        cfg.widget_settings.weather_fahrenheit = false;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHIFT_CONFIG_FILE);
        cfg.save(&path).unwrap();
        let reloaded = ShiftMenuConfig::load_or_default(&path);
        assert_eq!(reloaded, cfg);
    }

    #[test]
    fn menubar_saved_state_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);
        assert!(!MenuBarSavedState::load_or_default(&path).manual_open);
        MenuBarSavedState { manual_open: true }.save(&path).unwrap();
        assert!(MenuBarSavedState::load_or_default(&path).manual_open);
    }

    #[test]
    fn widget_metadata_normalization_edge_cases_and_paths_are_complete() {
        // Alignment labels & short labels.
        assert_eq!((WidgetAlign::Left.short_label(), WidgetAlign::Left.label()), ("L", "Left"));
        assert_eq!((WidgetAlign::Center.short_label(), WidgetAlign::Center.label()), ("C", "Center"));
        assert_eq!((WidgetAlign::Right.short_label(), WidgetAlign::Right.label()), ("R", "Right"));

        // Every built-in widget exposes non-empty title, subtitle, and symbolic icon name.
        for kind in WidgetKind::ALL {
            assert_ne!(kind.title(), "");
            assert_ne!(kind.subtitle(), "");
            assert!(kind.icon_name().ends_with("-symbolic"), "{kind:?} icon must be symbolic");
        }

        // Empty widget list restores full curated defaults.
        let mut empty = ShiftMenuConfig { widgets: Vec::new(), ..ShiftMenuConfig::default() };
        assert_eq!(empty.normalized_widgets(), default_widgets());

        // Partial + duplicated widget list deduplicates and appends missing kinds disabled.
        let partial = ShiftMenuConfig {
            widgets: vec![
                WidgetEntry { kind: WidgetKind::Weather, enabled: true, align: WidgetAlign::Center },
                WidgetEntry { kind: WidgetKind::Weather, enabled: false, align: WidgetAlign::Left },
            ],
            ..ShiftMenuConfig::default()
        };
        let norm = partial.normalized_widgets();
        assert_eq!(norm.len(), WidgetKind::ALL.len());
        assert_eq!(norm[0].kind, WidgetKind::Weather);
        assert!(norm[0].enabled);
        assert!(norm[1..].iter().all(|w| !w.enabled));

        // Moving with delta 0, moving down, and moving past end behave cleanly.
        empty.ensure_normalized_widgets();
        let last = empty.widgets.last().unwrap().kind;
        assert!(!empty.move_widget(last, 0));
        assert!(!empty.move_widget(last, 1));
        assert!(empty.move_widget(WidgetKind::Actions, 1));
        assert_eq!(empty.widgets[1].kind, WidgetKind::Actions);

        // Disabling every widget yields uniform_alignment() == None.
        for kind in WidgetKind::ALL {
            empty.set_widget_enabled(kind, false);
        }
        assert_eq!(empty.uniform_alignment(), None);

        // XDG path helpers and corrupt-TOML fallback.
        let dir = tempfile::tempdir().unwrap();
        let dirs = XdgDirs {
            home: dir.path().to_path_buf(),
            config_home: dir.path().join("cfg"),
            data_home: dir.path().join("data"),
            state_home: dir.path().join("state"),
            cache_home: dir.path().join("cache"),
            runtime_dir: Some(dir.path().join("run")),
        };
        assert!(ShiftMenuConfig::path(&dirs).ends_with("neodesk/menubar-shift.toml"));
        assert!(MenuBarSavedState::path(&dirs).ends_with("neodesk/menubar.state"));

        let corrupt = dir.path().join("corrupt.toml");
        fs::write(&corrupt, "not = [valid toml").unwrap();
        assert_eq!(ShiftMenuConfig::load_or_default(&corrupt), ShiftMenuConfig::default());
    }
}
