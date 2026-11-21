//! Installed applications, from their desktop entries (the same list every menu and app grid shows).
//!
//! GIO reads them, as it did for the Python implementation: the XDG data folders in order, desktop file ids
//! (`kde-org.kde.foo.desktop` for a subfolder), `Hidden`, `NoDisplay`, `OnlyShowIn`/`NotShowIn` against
//! `XDG_CURRENT_DESKTOP`, `TryExec`, and names in the user's language.

use std::collections::HashMap;
use std::path::{Component, Path};

use gio::prelude::*;
use gio_unix::DesktopAppInfo;

/// A wrapper in Exec= (env, flatpak, hyprctl …) says nothing about the app; matching it gave false hits.
pub const EXEC_WRAPPERS: [&str; 9] =
    ["env", "sh", "bash", "hyprctl", "flatpak", "gtk-launch", "dbus-launch", "gio", "systemd-run"];
/// The All applications filter chips and the freedesktop categories they collect, in chip order.
pub const CATEGORY_GROUPS: [(&str, &[&str]); 7] = [
    ("Internet", &["Network", "WebBrowser", "Email", "Chat", "InstantMessaging"]),
    ("Development", &["Development", "IDE", "TextEditor"]),
    ("Media", &["AudioVideo", "Audio", "Video", "Player"]),
    ("Graphics", &["Graphics", "Photography", "2DGraphics", "RasterGraphics", "VectorGraphics"]),
    ("Office", &["Office", "Calendar", "WordProcessor", "Spreadsheet", "Presentation"]),
    ("Utilities", &["Utility", "Accessories", "Archiving", "Calculator"]),
    ("System", &["System", "Settings", "Monitor", "PackageManager", "FileManager", "TerminalEmulator"]),
];
/// The chip of apps in no group.
pub const OTHER: &str = "Other";
const DESKTOP_SUFFIX: &str = ".desktop";

/// One launchable application.
#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// Desktop file id, e.g. `org.gnome.Calculator.desktop`.
    pub id: String,
    /// Its name in the user's language.
    pub name: String,
    /// Its generic name ("Web Browser").
    pub generic: String,
    /// Its comment.
    pub description: String,
    /// Search keywords.
    pub keywords: Vec<String>,
    /// The program it runs ("" for wrapper commands).
    pub executable: String,
    /// Its freedesktop categories.
    pub categories: Vec<String>,
    /// The desktop file.
    pub filename: String,
    /// Its icon.
    pub icon: Option<gio::Icon>,
}

impl App {
    /// The All applications chip this app belongs to.
    #[must_use]
    pub fn group(&self) -> &'static str {
        CATEGORY_GROUPS
            .iter()
            .find(|(_, members)| self.categories.iter().any(|c| members.contains(&c.as_str())))
            .map_or(OTHER, |(group, _)| group)
    }

    /// (text, weight) pairs a search matches against; the name counts most.
    #[must_use]
    pub fn match_fields(&self) -> Vec<(String, f64)> {
        let mut fields = vec![
            (self.name.clone(), 1.0),
            (self.generic.clone(), 0.75),
            (self.executable.clone(), 0.7),
            (self.id.strip_suffix(DESKTOP_SUFFIX).unwrap_or(&self.id).to_owned(), 0.6),
        ];
        fields.extend(self.keywords.iter().map(|k| (k.clone(), 0.65)));
        fields
    }
}

/// The last part of a path as Python's `Path(text).name` gives it (`..` stays `..`, `/` and "" give "").
fn python_name(text: &Path) -> String {
    match text.components().next_back() {
        Some(Component::Normal(name)) => name.to_string_lossy().into_owned(),
        Some(Component::ParentDir) => "..".to_owned(),
        _ => String::new(),
    }
}

fn text(value: Option<glib::GString>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// An App for a desktop entry, or None for entries that are not shown in menus.
#[must_use]
pub fn from_info(info: &gio::AppInfo) -> Option<App> {
    let desktop = info.downcast_ref::<DesktopAppInfo>()?;
    let filename = desktop.filename().map(|f| f.to_string_lossy().into_owned()).filter(|f| !f.is_empty())?;
    if !info.should_show() {
        return None;
    }
    let executable = info.executable().map(|e| python_name(&e)).unwrap_or_default();
    let id = Some(text(info.id())).filter(|i| !i.is_empty()).unwrap_or_else(|| python_name(Path::new(&filename)));
    let name = [info.name().to_string(), text(info.id())].into_iter().find(|n| !n.is_empty()).unwrap_or_default();
    Some(App {
        id,
        name,
        generic: text(desktop.generic_name()),
        description: text(info.description()),
        keywords: desktop.keywords().iter().map(ToString::to_string).collect(),
        executable: if EXEC_WRAPPERS.contains(&executable.as_str()) { String::new() } else { executable },
        categories: text(desktop.categories()).split(';').filter(|c| !c.is_empty()).map(str::to_owned).collect(),
        filename,
        icon: info.icon(),
    })
}

/// Every app shown in menus, one per desktop file id, sorted by name (case-insensitively, ties in GIO's order).
#[must_use]
pub fn installed() -> Vec<App> {
    let mut seen = std::collections::HashSet::new();
    let mut apps: Vec<App> =
        gio::AppInfo::all().iter().filter_map(from_info).filter(|app| seen.insert(app.id.clone())).collect();
    apps.sort_by_cached_key(|app| app.name.to_lowercase());
    apps
}

/// The app a window belongs to, as its desktop entry names it.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowApp {
    /// Its name.
    pub name: String,
    /// Its icon.
    pub icon: Option<gio::Icon>,
}

/// Every desktop entry (shown in menus or not) under the lowercase keys a window's class can match.
///
/// The keys are the desktop file id without `.desktop`, its last dotted part (org.gnome.Nautilus → nautilus) and
/// its `StartupWMClass`, as the Waybar workspace preview matched them; the first entry with a key keeps it.
#[must_use]
pub fn by_window_class() -> HashMap<String, WindowApp> {
    let mut found = HashMap::new();
    for info in gio::AppInfo::all() {
        let Some(desktop) = info.downcast_ref::<DesktopAppInfo>() else { continue };
        let app = WindowApp { name: info.name().to_string(), icon: info.icon() };
        let id = text(info.id());
        let stem = id.strip_suffix(DESKTOP_SUFFIX).unwrap_or(&id);
        let last = stem.rsplit('.').next().unwrap_or(stem);
        for key in [stem.to_owned(), last.to_owned(), text(desktop.startup_wm_class())] {
            if !key.is_empty() {
                found.entry(key.to_lowercase()).or_insert_with(|| app.clone());
            }
        }
    }
    found
}
