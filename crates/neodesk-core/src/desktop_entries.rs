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
    Entry::of(info)?.app()
}

/// Every app shown in menus, one per desktop file id, sorted by name (case-insensitively, ties in GIO's order).
#[must_use]
pub fn installed() -> Vec<App> {
    Catalogue::read().installed()
}

/// The app a window belongs to, as its desktop entry names it.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowApp {
    /// Its desktop file id (`org.gnome.Nautilus.desktop`); "" when no desktop entry names the window.
    pub id: String,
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
    Catalogue::read().by_window_class()
}

/// One desktop entry as GIO gives it, in plain values (its icon by its serialised name), so that it can be read
/// on another thread: reading every entry costs 15 to 35 ms on the owner's machine.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    /// GIO's id ("" when it has none).
    gio_id: String,
    /// GIO's name.
    gio_name: String,
    filename: String,
    shown: bool,
    executable: String,
    generic: String,
    description: String,
    keywords: Vec<String>,
    categories: String,
    startup_wm_class: String,
    /// The icon, as `g_icon_to_string` writes it.
    icon: Option<String>,
}

impl Entry {
    fn of(info: &gio::AppInfo) -> Option<Self> {
        let desktop = info.downcast_ref::<DesktopAppInfo>()?;
        Some(Self {
            gio_id: text(info.id()),
            gio_name: info.name().to_string(),
            filename: desktop.filename().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
            shown: info.should_show(),
            executable: info.executable().map(|e| python_name(&e)).unwrap_or_default(),
            generic: text(desktop.generic_name()),
            description: text(info.description()),
            keywords: desktop.keywords().iter().map(ToString::to_string).collect(),
            categories: text(desktop.categories()),
            startup_wm_class: text(desktop.startup_wm_class()),
            icon: info.icon().and_then(|icon| IconExt::to_string(&icon)).map(|name| name.to_string()),
        })
    }

    fn icon(&self) -> Option<gio::Icon> {
        self.icon.as_deref().and_then(|name| gio::Icon::for_string(name).ok())
    }

    /// The App it is, or None when it is not shown in menus.
    fn app(&self) -> Option<App> {
        if self.filename.is_empty() || !self.shown {
            return None;
        }
        let id = Some(self.gio_id.clone())
            .filter(|i| !i.is_empty())
            .unwrap_or_else(|| python_name(Path::new(&self.filename)));
        let name = [&self.gio_name, &self.gio_id].into_iter().find(|n| !n.is_empty()).cloned().unwrap_or_default();
        let executable =
            if EXEC_WRAPPERS.contains(&self.executable.as_str()) { String::new() } else { self.executable.clone() };
        Some(App {
            id,
            name,
            generic: self.generic.clone(),
            description: self.description.clone(),
            keywords: self.keywords.clone(),
            executable,
            categories: self.categories.split(';').filter(|c| !c.is_empty()).map(str::to_owned).collect(),
            filename: self.filename.clone(),
            icon: self.icon(),
        })
    }
}

/// Every desktop entry, read once ([`Catalogue::read`], on any thread): the installed apps and the window classes
/// both come from it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Catalogue {
    entries: Vec<Entry>,
}

impl Catalogue {
    /// Read every desktop entry (GIO's list, in GIO's order). Safe on any thread: only plain values are kept.
    #[must_use]
    pub fn read() -> Self {
        Self { entries: gio::AppInfo::all().iter().filter_map(Entry::of).collect() }
    }

    /// Every app shown in menus, one per desktop file id, sorted by name (case-insensitively, ties in GIO's
    /// order). It makes the icons: call it on the thread that uses them.
    #[must_use]
    pub fn installed(&self) -> Vec<App> {
        let mut seen = std::collections::HashSet::new();
        let mut apps: Vec<App> =
            self.entries.iter().filter_map(Entry::app).filter(|app| seen.insert(app.id.clone())).collect();
        apps.sort_by_cached_key(|app| app.name.to_lowercase());
        apps
    }

    /// Every entry under the keys a window's class can match (see [`by_window_class`]). It makes the icons: call
    /// it on the thread that uses them.
    #[must_use]
    pub fn by_window_class(&self) -> HashMap<String, WindowApp> {
        let mut found = HashMap::new();
        for entry in &self.entries {
            let app = WindowApp { id: entry.gio_id.clone(), name: entry.gio_name.clone(), icon: entry.icon() };
            let stem = entry.gio_id.strip_suffix(DESKTOP_SUFFIX).unwrap_or(&entry.gio_id);
            let last = stem.rsplit('.').next().unwrap_or(stem);
            for key in [stem.to_owned(), last.to_owned(), entry.startup_wm_class.clone()] {
                if !key.is_empty() {
                    found.entry(key.to_lowercase()).or_insert_with(|| app.clone());
                }
            }
        }
        found
    }
}
