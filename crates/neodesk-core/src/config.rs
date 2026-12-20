// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NeoDesk's config file: one TOML file with a typed, validated schema and documented defaults.
//!
//! Each table is a struct whose keys carry their documentation and valid range in one definition, so the schema,
//! the validation and the commented default file come from it. Unknown keys and invalid values are rejected with
//! the file, line, key and expected value, and nothing runs on an invalid config. This schema is the only one:
//! every NeoDesk program reads and writes the same file through it.
//!
//! A key whose minimum was raised (`glass_blur`: glass is always frosted) reads a value below it as the minimum,
//! with a warning naming the file, line and key, so a file written before keeps the bar and the desktop running; a
//! strict reading (`neodesk config check`, [`parse_strict`]) rejects it like any value out of range.

use std::fmt::{self, Write};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::{paths, pyrepr};

/// The desktop themes.
pub const THEME_NAMES: &[&str] = &["rose-gold", "slate", "powder-blue", "forest-green", "sand"];
/// How much NeoDesk animates.
pub const ANIMATION_LEVELS: &[&str] = &["full", "reduced", "off"];
/// The Chromium-family browsers whose history the launcher reads.
pub const BROWSERS: &[&str] = &["google-chrome", "chromium", "brave", "vivaldi", "microsoft-edge"];
/// The programs the theme engine themes.
pub const THEMED_SURFACES: &[&str] =
    &["waybar", "gtk", "icons", "hyprland", "mako", "kitty", "hyprlock", "hyprtoolkit", "sddm"];
/// The dock's default pins: role tokens resolved to the user's default apps.
pub const DEFAULT_PINS: &[&str] = &["@file-manager", "@web-browser", "@terminal", "@text-editor"];
/// Keys that can open the dock.
pub const WAKE_KEYS: &[&str] = &["super-tap", "none"];
/// What the wallpaper shows.
pub const WALLPAPER_MODES: &[&str] = &["image", "colour"];
/// How the wallpaper image fits the screen.
pub const WALLPAPER_FITS: &[&str] = &["fill", "fit", "centre", "stretch"];
/// Where mako shows notifications ("" keeps mako's own setting).
pub const NOTIFICATION_POSITIONS: &[&str] =
    &["", "top-right", "top-center", "top-left", "bottom-right", "bottom-center", "bottom-left"];
/// How the bar's thumbnail wallpaper fills a thumbnail (waybar-workspace-preview's "wallpaper-fit").
pub const PREVIEW_FITS: &[&str] = &["fill", "fit", "center", "stretch"];
/// `[screenshots] sound`: what a screen recording hears (`neodesk.config.SCREENSHOT_SOUNDS`).
pub const SCREENSHOT_SOUNDS: &[&str] = &["none", "system", "microphone", "both"];
/// `[explorer] theme`: File Explorer's palette; "default" follows the desktop's colour scheme (`neodesk.config.EXPLORER_THEMES`).
pub const EXPLORER_THEMES: &[&str] = &["default", "light", "dark"];
/// `[explorer] date_format`: how File Explorer says dates (Files' `DateTimeFormats`) (`neodesk.config.EXPLORER_DATE_FORMATS`).
pub const EXPLORER_DATE_FORMATS: &[&str] = &["application", "system", "universal"];
/// `[explorer] startup`: what a File Explorer window opened with nothing given shows (`neodesk.config.EXPLORER_STARTUPS`).
pub const EXPLORER_STARTUPS: &[&str] = &["new-tab", "continue", "pages"];
/// `[explorer] backdrop`: File Explorer's window backdrop (Files' `BackdropMaterialType`) (`neodesk.config.EXPLORER_BACKDROPS`).
pub const EXPLORER_BACKDROPS: &[&str] = &["solid", "acrylic", "thin-acrylic", "mica", "mica-alt"];
/// `[explorer] default_layout`: the layout a folder opens in (`neodesk.config.EXPLORER_LAYOUTS`).
pub const EXPLORER_LAYOUTS: &[&str] = &["details", "grid"];
/// `[explorer] default_sort`: what a folder's items are sorted by (`neodesk.config.EXPLORER_SORTS`).
pub const EXPLORER_SORTS: &[&str] = &["name", "date-modified", "date-created", "size", "type"];
/// `[explorer] default_sort_priority`: where folders go among files (`neodesk.config.EXPLORER_SORT_PRIORITIES`).
pub const EXPLORER_SORT_PRIORITIES: &[&str] = &["folders-first", "files-first", "together"];
/// `[explorer] open_*_with_single_click`: when one click opens (Files' `SingleClickOpenMode`) (`neodesk.config.EXPLORER_SINGLE_CLICKS`).
pub const EXPLORER_SINGLE_CLICKS: &[&str] = &["never", "touch", "mouse", "always"];
/// `[explorer] delete_confirmation`: when deleting asks first (`neodesk.config.EXPLORER_DELETE_CONFIRMATIONS`).
pub const EXPLORER_DELETE_CONFIRMATIONS: &[&str] = &["always", "permanent-only", "never"];
/// `[explorer] size_format`: sizes in binary (KiB) or decimal (kB) units (`neodesk.config.EXPLORER_SIZE_FORMATS`).
pub const EXPLORER_SIZE_FORMATS: &[&str] = &["binary", "decimal"];
/// `[compositor] backend`: which compositor runs the desktop (`neodesk.config.COMPOSITOR_BACKENDS`).
pub const COMPOSITOR_BACKENDS: &[&str] = &["auto", "native", "hyprland"];
/// `[screensaver] style`: visual style for per-monitor empty-screen OLED protection.
pub const SCREENSAVER_STYLES: &[&str] = &["arc-drift", "clock-drift", "blackout"];

const FILE_HEADER: &str = "# NeoDesk configuration. NeoDesk Settings rewrites this file; values you edit are kept.";
/// The lowest glass blur proven to frost (`tests/ui/test_glass.py`, GTK 4.24.1 on Hyprland 0.57.1): 9 px and below
/// show clear glass, 10 px and above frost alike, whatever Hyprland's own blur size. Owner, 2026-11-23: "minimum
/// blur, not 0".
pub const GLASS_BLUR_MIN: i64 = 10;
/// The highest glass blur.
pub const GLASS_BLUR_MAX: i64 = 48;
/// The keys whose minimum was raised: a whole number below it is read as the minimum unless reading strictly.
const SETTLED: &[(&str, &str)] = &[("appearance", "glass_blur")];

/// The config file is unreadable, unknown or out of range; the message names file, line and key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

fn error<T>(message: impl Into<String>) -> Result<T, ConfigError> {
    Err(ConfigError(message.into()))
}

/// A limit as Python printed it in the schema (an integer limit prints as `1`, a float one as `1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Limit {
    /// An integer bound.
    Int(i64),
    /// A float bound.
    Float(f64),
}

impl Limit {
    fn value(self) -> f64 {
        match self {
            #[allow(clippy::cast_precision_loss)] // the schema's bounds are small
            Self::Int(i) => i as f64,
            Self::Float(f) => f,
        }
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(i) => write!(f, "{i}"),
            Self::Float(v) => f.write_str(&pyrepr::float(*v)),
        }
    }
}

/// What a key holds, and its valid values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// `true` or `false`.
    Bool,
    /// An integer, optionally between two bounds.
    Int(Option<(Limit, Limit)>),
    /// A number (an integer is accepted and becomes a float), optionally between two bounds.
    Float(Option<(Limit, Limit)>),
    /// A string, optionally one of a list.
    Str(Option<&'static [&'static str]>),
    /// A list of distinct strings, optionally each one of a list.
    List(Option<&'static [&'static str]>),
}

/// One key of a table: its name, documentation and valid values.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    /// The key.
    pub name: &'static str,
    /// What it does (the comment above it in the file).
    pub doc: &'static str,
    /// What it holds.
    pub kind: Kind,
}

/// A value of a key.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `true` or `false`.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A number.
    Float(f64),
    /// A string.
    Str(String),
    /// A list of strings.
    List(Vec<String>),
}

impl Value {
    /// The value as Python's `repr` shows the Python config's value (what `neodesk config show` prints).
    #[must_use]
    pub fn python_repr(&self) -> String {
        match self {
            Self::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => pyrepr::float(*f),
            Self::Str(s) => pyrepr::string(s),
            Self::List(items) => pyrepr::string_tuple(items),
        }
    }

    /// The value as TOML would hold it (for checking it like a value read from the file).
    fn to_toml(&self) -> toml::Value {
        match self {
            Self::Bool(b) => toml::Value::Boolean(*b),
            Self::Int(i) => toml::Value::Integer(*i),
            Self::Float(f) => toml::Value::Float(*f),
            Self::Str(s) => toml::Value::String(s.clone()),
            Self::List(items) => toml::Value::Array(items.iter().cloned().map(toml::Value::String).collect()),
        }
    }

    /// The value as `tomli_w` writes it after `key = `.
    fn render(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => pyrepr::float(*f),
            Self::Str(s) => toml_string(s),
            Self::List(items) if items.is_empty() => "[]".to_owned(),
            Self::List(items) => {
                let mut text = String::from("[\n");
                for item in items {
                    let _ = writeln!(text, "    {},", toml_string(item));
                }
                text.push(']');
                text
            }
        }
    }
}

/// A TOML basic string as `tomli_w` escapes it.
fn toml_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Conversions between a key's Rust type and a [`Value`].
trait Typed: Sized {
    fn to_value(&self) -> Value;
    fn from_value(value: Value) -> Option<Self>;
}

impl Typed for bool {
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }
    fn from_value(value: Value) -> Option<Self> {
        if let Value::Bool(b) = value { Some(b) } else { None }
    }
}

impl Typed for i64 {
    fn to_value(&self) -> Value {
        Value::Int(*self)
    }
    fn from_value(value: Value) -> Option<Self> {
        if let Value::Int(i) = value { Some(i) } else { None }
    }
}

impl Typed for f64 {
    fn to_value(&self) -> Value {
        Value::Float(*self)
    }
    fn from_value(value: Value) -> Option<Self> {
        if let Value::Float(f) = value { Some(f) } else { None }
    }
}

impl Typed for String {
    fn to_value(&self) -> Value {
        Value::Str(self.clone())
    }
    fn from_value(value: Value) -> Option<Self> {
        if let Value::Str(s) = value { Some(s) } else { None }
    }
}

impl Typed for Vec<String> {
    fn to_value(&self) -> Value {
        Value::List(self.clone())
    }
    fn from_value(value: Value) -> Option<Self> {
        if let Value::List(items) = value { Some(items) } else { None }
    }
}

fn s(text: &str) -> String {
    text.to_owned()
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// A table of the config file: its keys, and reading and writing them by name.
pub trait Section: Default + Clone + PartialEq + fmt::Debug {
    /// The table's name in the file.
    const TABLE: &'static str;
    /// The keys, in file order.
    fn fields() -> &'static [Field];
    /// A key's value (None for an unknown key).
    fn get(&self, key: &str) -> Option<Value>;
    /// Set a key to an already checked value (false for an unknown key or a value of the wrong kind).
    fn set(&mut self, key: &str, value: Value) -> bool;
}

macro_rules! section {
    (
        $(#[$meta:meta])* $name:ident = $table:literal {
            $( $(#[$field_meta:meta])* $field:ident : $ty:ty = $default:expr, $kind:expr, $doc:literal; )*
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $( $(#[$field_meta])* #[doc = $doc] pub $field: $ty, )*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $( $field: $default, )* }
            }
        }

        impl Section for $name {
            const TABLE: &'static str = $table;

            fn fields() -> &'static [Field] {
                const FIELDS: &[Field] = &[ $( Field { name: stringify!($field), doc: $doc, kind: $kind }, )* ];
                FIELDS
            }

            fn get(&self, key: &str) -> Option<Value> {
                match key {
                    $( stringify!($field) => Some(Typed::to_value(&self.$field)), )*
                    _ => None,
                }
            }

            fn set(&mut self, key: &str, value: Value) -> bool {
                match key {
                    $( stringify!($field) => match <$ty as Typed>::from_value(value) {
                        Some(typed) => { self.$field = typed; true }
                        None => false,
                    }, )*
                    _ => false,
                }
            }
        }
    };
}

section! {
    /// `[appearance]`: how the desktop looks.
    AppearanceConfig = "appearance" {
        theme: String = s("slate"), Kind::Str(Some(THEME_NAMES)), "Desktop theme";
        animations: String = s("full"), Kind::Str(Some(ANIMATION_LEVELS)),
            "Animation level; 'reduced' and 'off' turn NeoDesk's animations off";
        glass_opacity: f64 = 0.88, Kind::Float(Some((Limit::Float(0.88), Limit::Float(1.0)))),
            "Glass opacity (the minimum keeps text readable over a white wallpaper)";
        glass_blur: i64 = 22, Kind::Int(Some((Limit::Int(GLASS_BLUR_MIN), Limit::Int(GLASS_BLUR_MAX)))),
            "Blur behind glass panels in pixels; glass is always frosted";
        corner_radius: i64 = 24, Kind::Int(Some((Limit::Int(6), Limit::Int(36)))),
            "Corner radius of NeoDesk panels in pixels";
        themed_surfaces: Vec<String> = list(THEMED_SURFACES), Kind::List(Some(THEMED_SURFACES)),
            "Programs NeoDesk themes ('sddm' asks for the administrator password)";
    }
}

section! {
    /// `[search]`: what the launcher searches and what leaves the machine.
    SearchConfig = "search" {
        indexed_folders: Vec<String> = list(&["~"]), Kind::List(None),
            "Folders the file index covers (~ is your home folder)";
        excluded_folders: Vec<String> = Vec::new(), Kind::List(None),
            "Folders the file index leaves out, with everything inside";
        web_suggestions: bool = true, Kind::Bool, "Live search suggestions; what you type is sent to Google";
        browser_history: bool = true, Kind::Bool,
            "Show websites from Chromium-family browsers' history and bookmarks";
        browsers: Vec<String> = list(BROWSERS), Kind::List(Some(BROWSERS)),
            "Browsers whose history and bookmarks are read";
    }
}

section! {
    /// `[dock]`: the Arc Burst dock.
    DockConfig = "dock" {
        pinned: Vec<String> = list(DEFAULT_PINS), Kind::List(None),
            "Pinned apps, left to right: desktop file ids, or @file-manager @web-browser @terminal @text-editor";
        wake_key: String = s("super-tap"), Kind::Str(Some(WAKE_KEYS)), "Key that opens the dock (tap Super)";
        wake_on_approach: bool = true, Kind::Bool, "Wake the orb when the pointer comes near";
        wake_distance: i64 = 90, Kind::Int(Some((Limit::Int(40), Limit::Int(400)))),
            "How near (logical pixels) the pointer must come to the resting orb to wake it";
        orb_size: i64 = 72, Kind::Int(Some((Limit::Int(48), Limit::Int(128)))),
            "Diameter of the awake orb in logical pixels";
        tile_size: i64 = 56, Kind::Int(Some((Limit::Int(40), Limit::Int(72)))),
            "Size of a dock tile in logical pixels: its glass, icon and badge scale together";
        arc_spacing: f64 = 1.0, Kind::Float(Some((Limit::Float(0.6), Limit::Float(1.6)))),
            "Gap between the tiles on the arc (1 = the dock's own spacing, 1.5 = half as wide again)";
        magnify: bool = true, Kind::Bool,
            "Magnify the tiles under the pointer while the dock is open, as the macOS dock";
        magnification: f64 = 1.5, Kind::Float(Some((Limit::Float(1.0), Limit::Float(2.0)))),
            "How much the tile under the pointer grows when magnify is on (none with reduced animations)";
        animation_speed: f64 = 1.0, Kind::Float(Some((Limit::Float(0.25), Limit::Float(4.0)))),
            "Burst animation speed (2 = twice as fast)";
        monitor: String = String::new(), Kind::Str(None),
            "Output that shows the dock, e.g. eDP-1 (empty: the compositor chooses)";
        monitors: Vec<String> = Vec::new(), Kind::List(None),
            "Displays showing the dock (empty: primary; [\"all\"]: every display; or connector names)";
    }
}

impl DockConfig {
    /// Resolve which connected outputs should display a Dock instance (never empty if at least one display is connected).
    ///
    /// Supports:
    /// - `monitors = ["all"]` or `["*"]` (or legacy `monitor = "all"`) -> every connected display
    /// - `monitors = ["eDP-1", "DVI-I-1"]` -> any arbitrary subset of connected displays
    /// - legacy `monitor = "DVI-I-1"` (when `monitors` is empty) -> that display
    /// - empty -> primary display (falling back to built-in `eDP-*` or first connected display)
    #[must_use]
    pub fn target_monitors(&self, connected: &[String], primary: Option<&str>) -> Vec<String> {
        let mut unique: Vec<String> = Vec::new();
        for c in connected {
            if !c.is_empty() && !unique.contains(c) {
                unique.push(c.clone());
            }
        }
        if unique.is_empty() {
            return Vec::new();
        }
        let fallback_primary = || -> String {
            if let Some(p) = primary
                && unique.iter().any(|c| c == p)
            {
                return p.to_owned();
            }
            unique.iter().find(|c| c.starts_with("eDP")).cloned().unwrap_or_else(|| unique[0].clone())
        };
        let all_requested = self.monitors.iter().any(|m| m.eq_ignore_ascii_case("all") || m == "*")
            || (self.monitors.is_empty() && (self.monitor.eq_ignore_ascii_case("all") || self.monitor == "*"));
        if all_requested {
            return unique;
        }
        if !self.monitors.is_empty() {
            let mut chosen = Vec::new();
            for want in &self.monitors {
                if unique.iter().any(|c| c == want) && !chosen.contains(want) {
                    chosen.push(want.clone());
                }
            }
            if !chosen.is_empty() {
                return chosen;
            }
        } else if !self.monitor.is_empty() && unique.iter().any(|c| c == &self.monitor) {
            return vec![self.monitor.clone()];
        }
        vec![fallback_primary()]
    }
}

section! {
    /// `[wallpaper]`: the desktop background, drawn by NeoDesk.
    WallpaperConfig = "wallpaper" {
        mode: String = s("image"), Kind::Str(Some(WALLPAPER_MODES)), "Show an image or a plain colour";
        image: String = String::new(), Kind::Str(None), "Image file for every monitor (absolute path or ~/...)";
        colour: String = s("#0d0809"), Kind::Str(None), "Background colour (#rrggbb)";
        fit: String = s("fill"), Kind::Str(Some(WALLPAPER_FITS)), "How the image fits the screen";
        per_monitor: Vec<String> = Vec::new(), Kind::List(None),
            "Different images per monitor, as OUTPUT=path (e.g. HDMI-A-1=~/b.png)";
        slideshow_folder: String = String::new(), Kind::Str(None),
            "Folder to cycle through instead of one image (empty: off)";
        slideshow_minutes: i64 = 30, Kind::Int(Some((Limit::Int(1), Limit::Int(1440)))),
            "Minutes each slideshow image stays";
        live_playing: bool = true, Kind::Bool, "Play live wallpapers (video, GIF, Wallpaper Engine, Lively)";
        live_muted: bool = true, Kind::Bool, "Mute live wallpaper audio";
        live_volume: f64 = 0.25, Kind::Float(Some((Limit::Float(0.0), Limit::Float(1.0)))),
            "Live wallpaper audio volume";
        live_pause_fullscreen: bool = true, Kind::Bool,
            "Auto-pause live wallpapers during Game Mode or fullscreen apps";
        live_pause_battery: bool = false, Kind::Bool,
            "Auto-pause live wallpapers while running on battery power";
    }
}

section! {
    /// `[network]`: behaviour NeoDesk adds to NetworkManager.
    NetworkConfig = "network" {
        open_login_pages: bool = true, Kind::Bool,
            "Open a network's sign-in page when it needs one (hotel, cafe Wi-Fi)";
        default_wifi_interface: String = String::new(), Kind::Str(None),
            "Default Wi-Fi interface when more than one is present (empty: automatic)";
    }
}

section! {
    /// `[notifications]`: how mako shows notifications (empty or -1: keep mako's own setting).
    NotificationsConfig = "notifications" {
        position: String = String::new(), Kind::Str(Some(NOTIFICATION_POSITIONS)), "Where notifications appear";
        timeout_seconds: i64 = -1, Kind::Int(Some((Limit::Int(-1), Limit::Int(600)))),
            "Seconds before a notification goes away (0: stays)";
        history: i64 = -1, Kind::Int(Some((Limit::Int(-1), Limit::Int(500)))), "Notifications kept in the history";
        muted: Vec<String> = Vec::new(), Kind::List(None), "Apps whose notifications are not shown (their app name)";
    }
}

section! {
    /// `[bar]`: NeoDesk's bar, the owner's Waybar recreated (off until enabled here).
    ///
    /// The click commands run through `sh -c`, like Waybar's `on-click`; left empty, the clock, volume, battery,
    /// Bluetooth and network items open their built-in flyouts.
    BarConfig = "bar" {
        enabled: bool = true, Kind::Bool, "Show NeoDesk's bar (in place of Waybar)";
        clock_click: String = String::new(), Kind::Str(None), "Command run when the clock is clicked";
        bluetooth_click: String = String::new(), Kind::Str(None), "Command run when the Bluetooth item is clicked";
        bluetooth_right_click: String = String::new(), Kind::Str(None),
            "Command run when the Bluetooth item is right-clicked";
        network_click: String = String::new(), Kind::Str(None), "Command run when the network item is clicked";
        network_right_click: String = String::new(), Kind::Str(None),
            "Command run when the network item is right-clicked";
        volume_click: String = String::new(), Kind::Str(None), "Command run when the volume item is clicked";
        battery_click: String = String::new(), Kind::Str(None), "Command run when the battery item is clicked";
        preview_width: i64 = 320, Kind::Int(Some((Limit::Int(80), Limit::Int(1280)))),
            "Width of a workspace's hover thumbnail in logical pixels";
        preview_wallpaper: String = String::new(), Kind::Str(None),
            "Image drawn behind the windows in thumbnails (empty: none)";
        preview_wallpaper_fit: String = s("fill"), Kind::Str(Some(PREVIEW_FITS)), "How that image fills a thumbnail";
        preview_background: String = s("#00000000"), Kind::Str(None),
            "Colour behind the windows in thumbnails (#rrggbb or #rrggbbaa)";
    }
}

section! {
    /// `[screenshots]`: screenshots and screen recording (the toolbar remembers its choices here).
    ScreenshotsConfig = "screenshots" {
        sound: String = s("none"), Kind::Str(Some(SCREENSHOT_SOUNDS)), "Sound a screen recording takes";
    }
}

/// `[explorer] status_bar_item_count` (Files' `StatusBarItemCountFormat`).
pub const ITEM_COUNT_FORMATS: &[&str] = &["total", "files_and_folders"];
/// `[explorer] details_view_size`: Files' `DetailsViewSizeKind`, smallest first (`neodesk.config.EXPLORER_DETAILS_SIZES`).
pub const EXPLORER_DETAILS_SIZES: &[&str] = &["compact", "small", "medium", "large", "extra-large"];
/// `[explorer] status_center_visibility`: Files' `StatusCenterVisibility` (`neodesk.config.EXPLORER_STATUS_CENTER_VISIBILITIES`).
pub const EXPLORER_STATUS_CENTER_VISIBILITIES: &[&str] = &["always", "during-operations"];
/// `[explorer] grid_view_size`: Files' `GridViewSizeKind`, smallest first (`neodesk.config.EXPLORER_GRID_SIZES`).
pub const EXPLORER_GRID_SIZES: &[&str] =
    &["small", "medium", "three", "four", "five", "six", "seven", "large", "nine", "ten", "eleven", "extra-large"];

/// `[explorer] column_order`: Details' columns (`neodesk.config.EXPLORER_COLUMNS`), in Files' default order.
pub const EXPLORER_COLUMNS: &[&str] =
    &["name", "path", "original_path", "date_deleted", "date_modified", "type", "size"];

section! {
    /// `[explorer]`: File Explorer (it remembers the choices made in it here).
    ExplorerConfig = "explorer" {
        theme: String = s("dark"), Kind::Str(Some(EXPLORER_THEMES)),
            "File Explorer's palette (default: the desktop's colour scheme)";
        show_hidden_items: bool = false, Kind::Bool, "Show items with the Hidden attribute in File Explorer";
        show_dot_files: bool = false, Kind::Bool, "Show files whose name starts with a dot in File Explorer";
        date_format: String = s("application"), Kind::Str(Some(EXPLORER_DATE_FORMATS)), "How File Explorer says dates";
        startup: String = s("continue"), Kind::Str(Some(EXPLORER_STARTUPS)),
            "What a File Explorer window opened with nothing given shows";
        startup_pages: Vec<String> = Vec::new(), Kind::List(None),
            "The pages it shows then, when startup is 'pages' (folders, or Home)";
        show_quick_access_widget: bool = true, Kind::Bool, "Show Quick access on File Explorer's Home";
        show_drives_widget: bool = true, Kind::Bool, "Show Drives on File Explorer's Home";
        show_favorites_widget: bool = true, Kind::Bool, "Show Favorites on File Explorer's Home";
        backdrop: String = s("mica-alt"), Kind::Str(Some(EXPLORER_BACKDROPS)), "File Explorer's window backdrop";
        show_status_bar: bool = true, Kind::Bool, "Show File Explorer's status bar";
        default_layout: String = s("details"), Kind::Str(Some(EXPLORER_LAYOUTS)),
            "The layout File Explorer opens folders in";
        default_sort: String = s("name"), Kind::Str(Some(EXPLORER_SORTS)), "What File Explorer sorts items by";
        default_sort_descending: bool = false, Kind::Bool, "Sort in descending order";
        default_sort_priority: String = s("folders-first"), Kind::Str(Some(EXPLORER_SORT_PRIORITIES)),
            "Where folders go among files";
        details_auto_size_columns: bool = false, Kind::Bool, "Fit Details' columns to their content";
        show_size_column: bool = true, Kind::Bool, "Show Details' Size column";
        show_type_column: bool = true, Kind::Bool, "Show Details' Type column";
        show_date_column: bool = true, Kind::Bool, "Show Details' Date modified column";
        show_date_deleted_column: bool = true, Kind::Bool, "Show Details' Date deleted column (the Recycle Bin)";
        show_original_path_column: bool = true, Kind::Bool, "Show Details' Original path column (the Recycle Bin)";
        show_path_column: bool = true, Kind::Bool, "Show Details' Path column (search results)";
        name_column_width: i64 = 240, Kind::Int(Some((Limit::Int(50), Limit::Int(1000)))),
            "Width of Details' Name column";
        date_modified_column_width: i64 = 200, Kind::Int(Some((Limit::Int(50), Limit::Int(800)))),
            "Width of Details' Date modified column";
        type_column_width: i64 = 140, Kind::Int(Some((Limit::Int(50), Limit::Int(800)))),
            "Width of Details' Type column";
        size_column_width: i64 = 100, Kind::Int(Some((Limit::Int(50), Limit::Int(800)))),
            "Width of Details' Size column";
        date_deleted_column_width: i64 = 200, Kind::Int(Some((Limit::Int(50), Limit::Int(800)))),
            "Width of Details' Date deleted column";
        original_path_column_width: i64 = 200, Kind::Int(Some((Limit::Int(50), Limit::Int(500)))),
            "Width of Details' Original path column";
        path_column_width: i64 = 200, Kind::Int(Some((Limit::Int(50), Limit::Int(500)))),
            "Width of Details' Path column";
        column_order: Vec<String> = Vec::new(), Kind::List(Some(EXPLORER_COLUMNS)),
            "The order of Details' columns (empty: Files' order)";
        show_file_extensions: bool = true, Kind::Bool, "Show extensions for known file types";
        show_thumbnails: bool = true, Kind::Bool, "Show thumbnails in File Explorer";
        open_files_with_single_click: String = s("touch"), Kind::Str(Some(EXPLORER_SINGLE_CLICKS)),
            "When one click opens a file";
        open_folders_with_single_click: String = s("touch"), Kind::Str(Some(EXPLORER_SINGLE_CLICKS)),
            "When one click opens a folder";
        delete_confirmation: String = s("always"), Kind::Str(Some(EXPLORER_DELETE_CONFIRMATIONS)),
            "When deleting asks first";
        show_file_extension_warning: bool = true, Kind::Bool, "Warn before a file's extension is changed";
        size_format: String = s("binary"), Kind::Str(Some(EXPLORER_SIZE_FORMATS)), "Sizes in binary or decimal units";
        show_pinned_section: bool = true, Kind::Bool, "Show the Pinned section in File Explorer's sidebar";
        show_favorites_section: bool = true, Kind::Bool, "Show the Favorites section in File Explorer's sidebar";
        show_drives_section: bool = true, Kind::Bool, "Show the Drives section in File Explorer's sidebar";
        pinned_section_expanded: bool = true, Kind::Bool, "The Pinned section is open in File Explorer's sidebar";
        favorites_section_expanded: bool = true, Kind::Bool, "The Favorites section is open in File Explorer's sidebar";
        drives_section_expanded: bool = true, Kind::Bool, "The Drives section is open in File Explorer's sidebar";
        sidebar_expanded: bool = true, Kind::Bool,
            "File Explorer's sidebar shows names; false: only icons (Files' compact sidebar)";
        status_bar_item_count: String = s("total"), Kind::Str(Some(ITEM_COUNT_FORMATS)),
            "What File Explorer's status bar counts: all items, or files and folders";
        status_center_visibility: String = s("always"), Kind::Str(Some(EXPLORER_STATUS_CENTER_VISIBILITIES)),
            "When File Explorer shows its status center button: always, or while the status center lists operations";
        open_tab_in_existing_window: bool = true, Kind::Bool,
            "A folder opened from elsewhere is a new tab in File Explorer's window, not a new window";
        details_view_size: String = s("small"), Kind::Str(Some(EXPLORER_DETAILS_SIZES)),
            "The size of File Explorer's Details layout";
        grid_view_size: String = s("large"), Kind::Str(Some(EXPLORER_GRID_SIZES)),
            "The size of File Explorer's Grid layout";
        sync_folder_preferences: bool = false, Kind::Bool,
            "Every folder has the same layout and sort in File Explorer, not its own";
        quick_access_widget_expanded: bool = true, Kind::Bool, "Quick access is open on File Explorer's Home";
        drives_widget_expanded: bool = true, Kind::Bool, "Drives is open on File Explorer's Home";
        favorites_widget_expanded: bool = true, Kind::Bool, "Favorites is open on File Explorer's Home";
    }
}

section! {
    /// `[compositor]`: the tiling compositor and its windows.
    CompositorConfig = "compositor" {
        backend: String = s("auto"), Kind::Str(Some(COMPOSITOR_BACKENDS)),
            "Compositor that runs the desktop: 'auto' uses the native compositor when its socket is live, else Hyprland";
        gaps_in: i64 = 2, Kind::Int(Some((Limit::Int(0), Limit::Int(16)))),
            "Gap between neighbouring windows in logical pixels; 0 lets windows touch";
        gaps_out: i64 = 4, Kind::Int(Some((Limit::Int(0), Limit::Int(32)))),
            "Gap between the windows and the screen edges in logical pixels";
        cursor_theme: String = String::new(), Kind::Str(None),
            "Mouse cursor theme (empty: the system cursor theme)";
        cursor_size: i64 = 24, Kind::Int(Some((Limit::Int(12), Limit::Int(128)))),
            "Mouse cursor size in pixels";
        game_mode: bool = false, Kind::Bool,
            "Game Mode: variable refresh and direct scanout for the focused game";
    }
}

section! {
    /// `[screensaver]`: per-monitor empty-screen burn-in protection that pauses animations during gaming.
    ScreensaverConfig = "screensaver" {
        enabled: bool = true, Kind::Bool,
            "Run an independent screensaver on any idle monitor with no open windows";
        idle_seconds: i64 = 180, Kind::Int(Some((Limit::Int(30), Limit::Int(3600)))),
            "Seconds an untouched empty monitor waits before starting its screensaver";
        style: String = s("arc-drift"), Kind::Str(Some(SCREENSAVER_STYLES)),
            "Screensaver visual style: 'arc-drift', 'clock-drift', or 'blackout'";
        game_mode_blackout: bool = true, Kind::Bool,
            "Switch idle empty monitors to zero-CPU pure black while Game Mode or a fullscreen game is active";
    }
}

/// The whole config file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    /// `[appearance]`.
    pub appearance: AppearanceConfig,
    /// `[search]`.
    pub search: SearchConfig,
    /// `[dock]`.
    pub dock: DockConfig,
    /// `[wallpaper]`.
    pub wallpaper: WallpaperConfig,
    /// `[network]`.
    pub network: NetworkConfig,
    /// `[notifications]`.
    pub notifications: NotificationsConfig,
    /// `[bar]`.
    pub bar: BarConfig,
    /// `[screenshots]`.
    pub screenshots: ScreenshotsConfig,
    /// `[explorer]`.
    pub explorer: ExplorerConfig,
    /// `[compositor]`.
    pub compositor: CompositorConfig,
    /// `[screensaver]`.
    pub screensaver: ScreensaverConfig,
}

/// The tables in file order.
pub const SECTIONS: &[&str] = &[
    "appearance",
    "search",
    "dock",
    "wallpaper",
    "network",
    "notifications",
    "bar",
    "screenshots",
    "explorer",
    "compositor",
    "screensaver",
];

impl Config {
    pub(crate) fn fields_of(section: &str) -> Option<&'static [Field]> {
        Some(match section {
            "appearance" => AppearanceConfig::fields(),
            "search" => SearchConfig::fields(),
            "dock" => DockConfig::fields(),
            "wallpaper" => WallpaperConfig::fields(),
            "network" => NetworkConfig::fields(),
            "notifications" => NotificationsConfig::fields(),
            "bar" => BarConfig::fields(),
            "screenshots" => ScreenshotsConfig::fields(),
            "explorer" => ExplorerConfig::fields(),
            "compositor" => CompositorConfig::fields(),
            "screensaver" => ScreensaverConfig::fields(),
            _ => return None,
        })
    }

    /// A key's value (None for an unknown section or key).
    #[must_use]
    pub fn get(&self, section: &str, key: &str) -> Option<Value> {
        match section {
            "appearance" => self.appearance.get(key),
            "search" => self.search.get(key),
            "dock" => self.dock.get(key),
            "wallpaper" => self.wallpaper.get(key),
            "network" => self.network.get(key),
            "notifications" => self.notifications.get(key),
            "bar" => self.bar.get(key),
            "screenshots" => self.screenshots.get(key),
            "explorer" => self.explorer.get(key),
            "compositor" => self.compositor.get(key),
            "screensaver" => self.screensaver.get(key),
            _ => None,
        }
    }

    fn set_checked(&mut self, section: &str, key: &str, value: Value) -> bool {
        match section {
            "appearance" => self.appearance.set(key, value),
            "search" => self.search.set(key, value),
            "dock" => self.dock.set(key, value),
            "wallpaper" => self.wallpaper.set(key, value),
            "network" => self.network.set(key, value),
            "notifications" => self.notifications.set(key, value),
            "bar" => self.bar.set(key, value),
            "screenshots" => self.screenshots.set(key, value),
            "explorer" => self.explorer.set(key, value),
            "compositor" => self.compositor.set(key, value),
            "screensaver" => self.screensaver.set(key, value),
            _ => false,
        }
    }

    /// Every (section, key, value), in file order.
    #[must_use]
    pub fn entries(&self) -> Vec<(&'static str, &'static str, Value)> {
        SECTIONS
            .iter()
            .flat_map(|section| {
                Self::fields_of(section)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(move |field| self.get(section, field.name).map(|value| (*section, field.name, value)))
            })
            .collect()
    }

    /// A copy with one value changed, validated like the file.
    ///
    /// # Errors
    /// The section or key is unknown, or the value is not valid for the key.
    pub fn with_value(&self, section: &str, key: &str, value: &Value) -> Result<Self, ConfigError> {
        let Some(fields) = Self::fields_of(section) else {
            return error(format!("unknown section {}", pyrepr::string(section)));
        };
        let Some(field) = fields.iter().find(|f| f.name == key) else {
            return error(format!("unknown key {section}.{key}"));
        };
        let checked = check(&value.to_toml(), field.kind)?;
        let mut changed = self.clone();
        changed.set_checked(section, key, checked);
        Ok(changed)
    }
}

/// A configured folder: `~` and `~/…` are relative to `home`; other values must be absolute.
///
/// # Errors
/// The value is neither `~`-based nor absolute.
pub fn expand_home(value: &str, home: &Path) -> Result<PathBuf, ConfigError> {
    if value == "~" {
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = value.strip_prefix("~/") {
        return Ok(home.join(rest));
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(path)
    } else {
        error(format!("folder {} must be absolute or start with ~", pyrepr::string(value)))
    }
}

/// 1-based line of `key` in `[section]` (or of the section header when `key` is None), as the user sees the file.
fn line_of(text: &str, section: &str, key: Option<&str>) -> Option<usize> {
    let mut current: Option<String> = None;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let name = line.trim_matches(|c| c == '[' || c == ']').trim().to_owned();
            if key.is_none() && name == section {
                return Some(index + 1);
            }
            current = Some(name);
        } else if let Some(key) = key
            && current.as_deref() == Some(section)
            && line.split('=').next().map(str::trim) == Some(key)
        {
            return Some(index + 1);
        }
    }
    None
}

fn location(path: &Path, text: &str, section: &str, key: Option<&str>) -> String {
    let name = key.map_or_else(|| format!("[{section}]"), |key| format!("{section}.{key}"));
    match line_of(text, section, key) {
        Some(line) => format!("{}:{line}: {name}", path.display()),
        None => format!("{}: {name}", path.display()),
    }
}

fn quoted_choices(choices: &[&str]) -> String {
    choices.iter().map(|c| pyrepr::string(c)).collect::<Vec<_>>().join(", ")
}

/// `value` converted to the key's kind, or a message saying what was expected.
fn check(value: &toml::Value, kind: Kind) -> Result<Value, ConfigError> {
    let shown = || pyrepr::toml_value(value);
    match kind {
        Kind::Bool => match value {
            toml::Value::Boolean(b) => Ok(Value::Bool(*b)),
            _ => error(format!("expected true or false, got {}", shown())),
        },
        Kind::Int(limits) | Kind::Float(limits) => {
            let integer = matches!(kind, Kind::Int(_));
            let number = match value {
                #[allow(clippy::cast_precision_loss)]
                toml::Value::Integer(i) => *i as f64,
                toml::Value::Float(f) if !integer => *f,
                _ => {
                    let expected = if integer { "an integer" } else { "a number" };
                    return error(format!("expected {expected}, got {}", shown()));
                }
            };
            if let Some((low, high)) = limits
                && (number < low.value() || number > high.value())
            {
                return error(format!("expected a value from {low} to {high}, got {}", shown()));
            }
            Ok(match value {
                toml::Value::Integer(i) if integer => Value::Int(*i),
                _ => Value::Float(number),
            })
        }
        Kind::Str(choices) => {
            let toml::Value::String(text) = value else {
                return error(format!("expected a string, got {}", shown()));
            };
            if let Some(choices) = choices
                && !choices.contains(&text.as_str())
            {
                return error(format!("expected one of {}, got {}", quoted_choices(choices), shown()));
            }
            Ok(Value::Str(text.clone()))
        }
        Kind::List(choices) => {
            let items: Option<Vec<String>> = match value {
                toml::Value::Array(items) => items.iter().map(|item| item.as_str().map(str::to_owned)).collect(),
                _ => None,
            };
            let Some(items) = items else {
                return error(format!("expected a list of strings, got {}", shown()));
            };
            if let Some(choices) = choices {
                let unknown: Vec<String> =
                    items.iter().filter(|item| !choices.contains(&item.as_str())).cloned().collect();
                if !unknown.is_empty() {
                    return error(format!(
                        "unknown values {}; expected any of {}",
                        pyrepr::string_list(&unknown),
                        quoted_choices(choices)
                    ));
                }
            }
            let mut seen = std::collections::HashSet::new();
            if !items.iter().all(|item| seen.insert(item)) {
                return error(format!("duplicate values in {}", pyrepr::string_list(&items)));
            }
            Ok(Value::List(items))
        }
    }
}

/// A config file as read: the settings, and the values read as their minimum (one warning each).
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// The settings.
    pub config: Config,
    /// What was read as a key's minimum, and where (`file:line: section.key: …`).
    pub warnings: Vec<String>,
}

/// The minimum, for a whole number below the raised minimum of `section.key` (None: checked as it is).
fn settled(section: &str, key: &str, kind: Kind, value: &toml::Value) -> Option<i64> {
    let (Kind::Int(Some((Limit::Int(low), _))), toml::Value::Integer(number)) = (kind, value) else { return None };
    (SETTLED.contains(&(section, key)) && *number < low).then_some(low)
}

/// Write each warning to standard error, as the Python implementation logged them.
fn report(parsed: Parsed) -> Config {
    let mut err = io::stderr().lock();
    for warning in &parsed.warnings {
        let _ = writeln!(err, "{warning}");
    }
    parsed.config
}

/// Build a Config from TOML `text` read from `path`; a value below a raised minimum is read as the minimum (the
/// warning goes to standard error).
///
/// # Errors
/// The text is not TOML, or has an unknown table or key, or a value that is not valid for its key; the message
/// names the file, line and key.
pub fn parse(text: &str, path: &Path) -> Result<Config, ConfigError> {
    read(text, path, false).map(report)
}

/// [`parse`], rejecting a value below a raised minimum like any value out of range (`neodesk config check`).
///
/// # Errors
/// As [`parse`], and a value below its key's minimum.
pub fn parse_strict(text: &str, path: &Path) -> Result<Config, ConfigError> {
    read(text, path, true).map(|parsed| parsed.config)
}

/// [`parse`] (or with `strict`, [`parse_strict`]), with the warnings returned instead of written.
///
/// # Errors
/// As [`parse`].
pub fn read(text: &str, path: &Path, strict: bool) -> Result<Parsed, ConfigError> {
    let raw: toml::Table = match toml::from_str(text) {
        Ok(table) => table,
        Err(err) => {
            return error(format!("{}: not valid TOML: {}", path.display(), err.message()));
        }
    };
    let mut unknown_sections: Vec<&String> = raw.keys().filter(|k| !SECTIONS.contains(&k.as_str())).collect();
    unknown_sections.sort();
    if let Some(first) = unknown_sections.first() {
        return error(format!(
            "{}: unknown section (known: {})",
            location(path, text, first, None),
            SECTIONS.join(", ")
        ));
    }
    let mut config = Config::default();
    let mut warnings = Vec::new();
    for section in SECTIONS {
        let fields = Config::fields_of(section).unwrap_or_default();
        let empty = toml::Table::new();
        let table = match raw.get(*section) {
            None => &empty,
            Some(toml::Value::Table(table)) => table,
            Some(_) => return error(format!("{}: [{section}] must be a table", path.display())),
        };
        let mut unknown: Vec<&String> = table.keys().filter(|k| !fields.iter().any(|f| f.name == k.as_str())).collect();
        unknown.sort();
        if let Some(first) = unknown.first() {
            let known: Vec<&str> = fields.iter().map(|f| f.name).collect();
            return error(format!(
                "{}: unknown key (known: {})",
                location(path, text, section, Some(first)),
                known.join(", ")
            ));
        }
        for (key, value) in table {
            let Some(field) = fields.iter().find(|f| f.name == key.as_str()) else {
                continue;
            };
            let low = if strict { None } else { settled(section, key, field.kind, value) };
            if let Some(low) = low {
                let shown = pyrepr::toml_value(value);
                warnings.push(format!(
                    "{}: {shown} is below the minimum; {low} is used",
                    location(path, text, section, Some(key))
                ));
            }
            let value = low.map_or_else(|| value.clone(), toml::Value::Integer);
            match check(&value, field.kind) {
                Ok(checked) => {
                    config.set_checked(section, key, checked);
                }
                Err(err) => {
                    return error(format!("{}: {err}", location(path, text, section, Some(key))));
                }
            }
        }
    }
    Ok(Parsed { config, warnings })
}

fn describe(kind: Kind) -> String {
    match kind {
        Kind::Str(Some(choices)) | Kind::List(Some(choices)) => {
            format!(" ({})", choices.join(" | "))
        }
        Kind::Int(Some((low, high))) | Kind::Float(Some((low, high))) => {
            format!(" ({low} to {high})")
        }
        _ => String::new(),
    }
}

/// The config as TOML with each key's documentation and valid values as comments.
#[must_use]
pub fn render(config: &Config) -> String {
    let mut lines = vec![FILE_HEADER.to_owned(), String::new()];
    for section in SECTIONS {
        lines.push(format!("[{section}]"));
        for field in Config::fields_of(section).unwrap_or_default() {
            lines.push(format!("# {}{}", field.doc, describe(field.kind)));
            if let Some(value) = config.get(section, field.name) {
                lines.push(format!("{} = {}", field.name, value.render()));
            }
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

/// Atomically replace `path` with the rendered config (parent folders created as needed).
///
/// # Errors
/// Any I/O error writing the file.
pub fn write(config: &Config, path: &Path) -> io::Result<()> {
    paths::write_atomic(path, &render(config))
}

/// The OS's own description of an I/O error, without Rust's " (os error N)".
#[must_use]
pub fn strerror(err: &io::Error) -> String {
    let text = err.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_owned()
}

/// The config at `path`; a missing file is created with the documented defaults.
///
/// # Errors
/// The file cannot be read or written, or it is not valid (see [`parse`]).
pub fn load(path: &Path) -> Result<Config, ConfigError> {
    load_reading(path, false).map(report)
}

/// [`load`], rejecting a value below a raised minimum (see [`parse_strict`]).
///
/// # Errors
/// As [`load`], and a value below its key's minimum.
pub fn load_strict(path: &Path) -> Result<Config, ConfigError> {
    load_reading(path, true).map(|parsed| parsed.config)
}

fn load_reading(path: &Path, strict: bool) -> Result<Parsed, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => read(&text, path, strict),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let config = Config::default();
            match paths::write_if_missing(path, &render(&config)) {
                Ok(true) => Ok(Parsed { config, warnings: Vec::new() }),
                Ok(false) => {
                    // Another writer created `path` concurrently: read their config instead of clobbering it.
                    let text = fs::read_to_string(path).map_err(|e| {
                        ConfigError(format!("{}: cannot read config: {}", path.display(), strerror(&e)))
                    })?;
                    read(&text, path, strict)
                }
                Err(err) => error(format!("{}: cannot write config: {}", path.display(), strerror(&err))),
            }
        }
        Err(err) => error(format!("{}: cannot read config: {}", path.display(), strerror(&err))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn dock_target_monitors_primary_all_subsets_and_fallback() {
        let connected = vec_s(&["HDMI-A-1", "eDP-1", "DVI-I-1"]);

        // Default empty config targets explicit primary (or eDP-* fallback).
        let cfg = DockConfig::default();
        assert_eq!(cfg.target_monitors(&connected, Some("HDMI-A-1")), vec_s(&["HDMI-A-1"]));
        assert_eq!(cfg.target_monitors(&connected, None), vec_s(&["eDP-1"]));

        // "all" or "*" places dock on every connected display.
        let all_cfg = DockConfig { monitors: vec_s(&["all"]), ..DockConfig::default() };
        assert_eq!(all_cfg.target_monitors(&connected, Some("eDP-1")), connected);
        let star_cfg = DockConfig { monitors: vec_s(&["*"]), ..DockConfig::default() };
        assert_eq!(star_cfg.target_monitors(&connected, Some("eDP-1")), connected);

        // Arbitrary combination of displays preserves requested order & deduplicates.
        let combo_cfg =
            DockConfig { monitors: vec_s(&["DVI-I-1", "eDP-1", "DVI-I-1", "DP-9"]), ..DockConfig::default() };
        assert_eq!(combo_cfg.target_monitors(&connected, Some("eDP-1")), vec_s(&["DVI-I-1", "eDP-1"]));

        // Disconnected subset safely falls back to primary so the dock is never lost.
        let stale_cfg = DockConfig { monitors: vec_s(&["DP-9"]), ..DockConfig::default() };
        assert_eq!(stale_cfg.target_monitors(&connected, Some("eDP-1")), vec_s(&["eDP-1"]));

        // Legacy single `monitor` field still works when `monitors` is empty.
        let legacy_cfg = DockConfig { monitor: "DVI-I-1".to_owned(), ..DockConfig::default() };
        assert_eq!(legacy_cfg.target_monitors(&connected, Some("eDP-1")), vec_s(&["DVI-I-1"]));

        // No connected outputs -> empty list.
        assert_eq!(cfg.target_monitors(&[], None), Vec::<String>::new());
    }
}
