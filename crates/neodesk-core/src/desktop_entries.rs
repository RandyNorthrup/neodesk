// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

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
    value.map_or_default(|v| v.to_string())
}

/// An App for a desktop entry, or None for entries that are not shown in menus.
#[must_use]
pub fn from_info(info: &gio::AppInfo) -> Option<App> {
    Entry::of(info)?.app()
}

/// Desktop entry stems (lowercase, without `.desktop`) for Wine/Windows compatibility plumbing,
/// OS-managed console emulator runtimes (launched natively 1-click from File Explorer), and low-level
/// system/hardware/toolkit utilities that belong out of the everyday Applications listing.
const SYSTEM_UTILITY_IDS: &[&str] = &[
    // Windows / Wine compatibility plumbing (NeoDesk runs .exe/.msi/.lnk natively and invisibly).
    "org.neodesk.compat",
    "winetricks",
    "protontricks",
    "q4wine",
    "wine",
    "winecfg",
    "wineboot",
    "winefile",
    "winemine",
    "winebrowser",
    "regedit",
    // Built-in console/retro emulator & Minecraft runtimes (launched natively 1-click via File Explorer / Games Hub).
    "com.libretro.retroarch",
    "retroarch",
    "org.prismlauncher.prismlauncher",
    "prismlauncher",
    "dolphin-emu",
    "ppssppsdl",
    "ppsspp",
    "io.mgba.mgba",
    "mgba",
    "mame",
    "dosbox",
    "org.scummvm.scummvm",
    "scummvm",
    "desmume",
    "desmume-glade",
    "org.desmume.desmume",
    "xenia",
    "xenia_canary",
    "org.ppsspp.ppsspp",
    "org.dolphin_emu.dolphin-emu",
    "org.libretro.retroarch",
    "net.pcsx2.pcsx2",
    "pcsx2",
    "net.rpcs3.rpcs3",
    "rpcs3",
    "app.ryujinx.ryujinx",
    "ryujinx",
    "org.duckstation.duckstation",
    "info.cemu.cemu",
    "org.azahar_emu.azahar",
    "app.xemu.xemu",
    "melonds",
    "flycast",
    "mesen",
    "bsnes",
    "snes9x",
    // Android / Waydroid container plumbing (user-installed Android apps appear natively via neodesk-android-*).
    "waydroid",
    "waydroid.app.install",
    "waydroid.market",
    // macOS runtime plumbing (user-installed macOS apps appear natively via neodesk-macos-*).
    "darling",
    "darling-shell",
    // Printer & scanner web/service plumbing (managed natively inside Settings > Printers & scanners).
    "cups",
    "system-config-printer",
    "hp-uiscan",
    "hplip",
    "xsane",
    // First-run onboarding & low-level system / hardware / dev / toolkit utilities.
    "org.neodesk.setup",
    "neodesk-setup",
    "distccmon-gnome",
    "distccmon",
    "cmake-gui",
    "lstopo",
    "qv4l2",
    "qvidcap",
    "stoken-gui",
    "stoken-gui-small",
    "networkmanager_dmenu",
    "nm-connection-editor",
    "zenmap-root",
    "avahi-discover",
    "bssh",
    "bvnc",
    "qt5ct",
    "qt6ct",
    "kvantummanager",
    "assistant",
    "designer",
    "linguist",
    "qdbusviewer",
    "xgps",
    "xgpsspeed",
    "xterm",
    "uxterm",
    "blueman-adapters",
    "pavucontrol",
    "htop",
    "btop",
    "nvtop",
    "vim",
    "nvim",
    "fish",
    "zsh",
    "nano",
    "micro",
    "ranger",
    "yazi",
    "imv",
    "feh",
];

/// Desktop entry ID prefixes (lowercase) reserved for Wine, Waydroid, JDK consoles, portals, and toolkit probes.
const SYSTEM_UTILITY_PREFIXES: &[&str] = &[
    "wine-",
    "wine_",
    "waydroid.",
    "jconsole-",
    "jshell-",
    "policytool",
    "gcr-",
    "polkit-",
    "xdg-",
    "ibus-",
    "fcitx",
    "org.qt-project.",
    "qt5-",
    "qt6-",
];

/// Whether `app` is OS/compatibility/emulator/system-utility plumbing that should stay out of the
/// user-facing Applications launcher and grid (while remaining available to MIME handlers and window
/// icon matching via [`Catalogue::by_window_class`]).
#[must_use]
pub fn is_system_utility(app: &App) -> bool {
    let stem = app.id.strip_suffix(DESKTOP_SUFFIX).unwrap_or(&app.id).to_ascii_lowercase();
    if SYSTEM_UTILITY_IDS.contains(&stem.as_str())
        || SYSTEM_UTILITY_PREFIXES.iter().any(|prefix| stem.starts_with(prefix))
    {
        return true;
    }
    let exe = app.executable.to_ascii_lowercase();
    if matches!(
        exe.as_str(),
        "winetricks"
            | "protontricks"
            | "wine"
            | "wine64"
            | "winecfg"
            | "waydroid"
            | "neodesk-setup"
            | "lstopo"
            | "prismlauncher"
    ) {
        return true;
    }
    let file_lower = app.filename.to_ascii_lowercase();
    file_lower.contains("/applications/wine/") || file_lower.contains("/wine/programs/")
}

/// Every user-facing application shown in NeoDesk's Applications grid, Launcher, and Dock picker
/// (excluding Wine/Windows compatibility plumbing, raw emulator backends, and system utilities).
#[must_use]
pub fn user_applications() -> Vec<App> {
    Catalogue::read().user_applications()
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
            filename: desktop.filename().map_or_default(|f| f.to_string_lossy().into_owned()),
            shown: info.should_show(),
            executable: info.executable().map_or_default(|e| python_name(&e)),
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

    /// User-facing applications only: [`Self::installed`] minus system utilities, Wine/Windows
    /// compatibility plumbing, and OS-managed console emulator runtimes.
    #[must_use]
    pub fn user_applications(&self) -> Vec<App> {
        self.installed().into_iter().filter(|app| !is_system_utility(app)).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_app(id: &str, executable: &str, filename: &str) -> App {
        App {
            id: id.to_owned(),
            name: id.to_owned(),
            generic: String::new(),
            description: String::new(),
            keywords: Vec::new(),
            executable: executable.to_owned(),
            categories: Vec::new(),
            filename: filename.to_owned(),
            icon: None,
        }
    }

    #[test]
    fn hides_wine_emulators_and_system_utilities_while_keeping_real_apps() {
        for hidden in [
            fake_app("winetricks.desktop", "winetricks", "/usr/share/applications/winetricks.desktop"),
            fake_app(
                "org.neodesk.Compat.desktop",
                "neodesk-compat",
                "/usr/share/applications/org.neodesk.Compat.desktop",
            ),
            fake_app("org.neodesk.Setup.desktop", "neodesk", "/usr/share/applications/org.neodesk.Setup.desktop"),
            fake_app("wine-extension-txt.desktop", "wine", "/home/u/.local/share/applications/wine/notepad.desktop"),
            fake_app(
                "com.libretro.RetroArch.desktop",
                "retroarch",
                "/usr/share/applications/com.libretro.RetroArch.desktop",
            ),
            fake_app("dolphin-emu.desktop", "dolphin-emu", "/usr/share/applications/dolphin-emu.desktop"),
            fake_app(
                "org.prismlauncher.PrismLauncher.desktop",
                "prismlauncher",
                "/usr/share/applications/org.prismlauncher.PrismLauncher.desktop",
            ),
            fake_app(
                "app.ryujinx.Ryujinx.desktop",
                "flatpak",
                "/var/lib/flatpak/exports/share/applications/app.ryujinx.Ryujinx.desktop",
            ),
            fake_app("lstopo.desktop", "lstopo", "/usr/share/applications/lstopo.desktop"),
            fake_app("cmake-gui.desktop", "cmake-gui", "/usr/share/applications/cmake-gui.desktop"),
            fake_app(
                "jconsole-java-openjdk.desktop",
                "jconsole",
                "/usr/share/applications/jconsole-java-openjdk.desktop",
            ),
            fake_app("jshell-java-openjdk.desktop", "jshell", "/usr/share/applications/jshell-java-openjdk.desktop"),
            fake_app("qv4l2.desktop", "qv4l2", "/usr/share/applications/qv4l2.desktop"),
            fake_app("stoken-gui.desktop", "stoken-gui", "/usr/share/applications/stoken-gui.desktop"),
            fake_app(
                "networkmanager_dmenu.desktop",
                "networkmanager_dmenu",
                "/usr/share/applications/networkmanager_dmenu.desktop",
            ),
        ] {
            assert!(is_system_utility(&hidden), "expected {} to be classified as a system utility", hidden.id);
        }

        for shown in [
            fake_app("google-chrome.desktop", "google-chrome-stable", "/usr/share/applications/google-chrome.desktop"),
            fake_app("vscode.desktop", "code", "/home/u/.local/share/applications/vscode.desktop"),
            fake_app("org.neodesk.Camera.desktop", "neodesk", "/usr/share/applications/org.neodesk.Camera.desktop"),
            fake_app(
                "org.neodesk.Games.desktop",
                "neodesk-compat",
                "/usr/share/applications/org.neodesk.Games.desktop",
            ),
            fake_app(
                "neodesk-win-battle-net.desktop",
                "neodesk-compat",
                "/home/u/.local/share/applications/neodesk-win-battle-net.desktop",
            ),
            fake_app(
                "org.neodesk.FileExplorer.desktop",
                "neodesk",
                "/usr/share/applications/org.neodesk.FileExplorer.desktop",
            ),
            fake_app("steam.desktop", "steam", "/usr/share/applications/steam.desktop"),
            fake_app("gimp.desktop", "gimp-3.2", "/usr/share/applications/gimp.desktop"),
            fake_app("vlc.desktop", "vlc", "/usr/share/applications/vlc.desktop"),
        ] {
            assert!(!is_system_utility(&shown), "expected real user app {} to remain visible", shown.id);
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn app_groups_match_fields_python_name_and_catalogue_operations() {
        assert_eq!(python_name(Path::new("/usr/bin/firefox")), "firefox");
        assert_eq!(python_name(Path::new("..")), "..");
        assert_eq!(python_name(Path::new("/")), "");
        assert_eq!(python_name(Path::new("")), "");

        let mut app = fake_app("org.example.Browser.desktop", "firefox", "/usr/share/applications/browser.desktop");
        app.name = "Web Browser".to_owned();
        app.generic = "Browser".to_owned();
        app.keywords = vec!["www".to_owned(), "internet".to_owned()];
        app.categories = vec!["Network".to_owned(), "WebBrowser".to_owned()];
        assert_eq!(app.group(), "Internet");
        let fields = app.match_fields();
        assert_eq!(fields[0], ("Web Browser".to_owned(), 1.0));
        assert_eq!(fields[3], ("org.example.Browser".to_owned(), 0.6));
        assert_eq!(fields[4], ("www".to_owned(), 0.65));

        app.categories = vec!["UnknownCategory".to_owned()];
        assert_eq!(app.group(), OTHER);

        // Build synthetic Catalogue covering wrappers, hidden entries, duplicate ids, fallback id/name,
        // and window-class lookup (stem, last dotted segment, StartupWMClass, first-wins).
        let catalogue = Catalogue {
            entries: vec![
                Entry {
                    gio_id: String::new(),
                    gio_name: String::new(),
                    filename: "/tmp/no-show.desktop".to_owned(),
                    shown: false,
                    executable: "foo".to_owned(),
                    generic: String::new(),
                    description: String::new(),
                    keywords: Vec::new(),
                    categories: String::new(),
                    startup_wm_class: "HiddenClass".to_owned(),
                    icon: None,
                },
                Entry {
                    gio_id: "org.example.Zebra.desktop".to_owned(),
                    gio_name: "Zebra".to_owned(),
                    filename: "/tmp/zebra.desktop".to_owned(),
                    shown: true,
                    executable: "flatpak".to_owned(),
                    generic: "Tool".to_owned(),
                    description: "A tool".to_owned(),
                    keywords: vec!["z".to_owned()],
                    categories: "Development;IDE;".to_owned(),
                    startup_wm_class: "ZebraWM".to_owned(),
                    icon: Some("utilities-terminal".to_owned()),
                },
                // Duplicate ID must be deduplicated in installed().
                Entry {
                    gio_id: "org.example.Zebra.desktop".to_owned(),
                    gio_name: "Zebra Duplicate".to_owned(),
                    filename: "/tmp/zebra2.desktop".to_owned(),
                    shown: true,
                    executable: "zebra".to_owned(),
                    generic: String::new(),
                    description: String::new(),
                    keywords: Vec::new(),
                    categories: String::new(),
                    startup_wm_class: String::new(),
                    icon: None,
                },
                Entry {
                    gio_id: "winetricks.desktop".to_owned(),
                    gio_name: "A Winetricks".to_owned(),
                    filename: "/usr/share/applications/winetricks.desktop".to_owned(),
                    shown: true,
                    executable: "winetricks".to_owned(),
                    generic: String::new(),
                    description: String::new(),
                    keywords: Vec::new(),
                    categories: "Utility;".to_owned(),
                    startup_wm_class: String::new(),
                    icon: None,
                },
                Entry {
                    gio_id: String::new(),
                    gio_name: "Alpha".to_owned(),
                    filename: "/tmp/alpha.desktop".to_owned(),
                    shown: true,
                    executable: "alpha-bin".to_owned(),
                    generic: String::new(),
                    description: String::new(),
                    keywords: Vec::new(),
                    categories: "Office;".to_owned(),
                    startup_wm_class: String::new(),
                    icon: None,
                },
            ],
        };

        let all = catalogue.installed();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].name, "A Winetricks");
        assert_eq!(all[1].id, "alpha.desktop");
        assert_eq!(all[2].id, "org.example.Zebra.desktop");
        assert_eq!(all[2].executable, "", "wrapper executable should be stripped");
        assert_eq!(all[2].group(), "Development");
        assert!(all[2].icon.is_some());

        let user = catalogue.user_applications();
        assert_eq!(user.len(), 2);
        assert!(!user.iter().any(|a| a.id == "winetricks.desktop"));

        let classes = catalogue.by_window_class();
        assert_eq!(classes["org.example.zebra"].name, "Zebra");
        assert_eq!(classes["zebra"].name, "Zebra");
        assert_eq!(classes["zebrawm"].name, "Zebra");
        assert!(classes.contains_key("hiddenclass"));
    }

    #[test]
    fn from_info_reads_real_desktop_entry_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let desktop_path = dir.path().join("neodesk-test-app.desktop");
        std::fs::write(
            &desktop_path,
            "[Desktop Entry]\nType=Application\nName=NeoDesk Test App\nGenericName=Demo\nComment=Testing\nExec=/bin/true\nIcon=utilities-terminal\nCategories=Utility;Development;\nKeywords=sample;probe;\nStartupWMClass=NeoTest\n",
        )
        .unwrap();
        let desktop = DesktopAppInfo::from_filename(&desktop_path).expect("parse desktop file");
        let info: gio::AppInfo = desktop.upcast();
        let app = from_info(&info).expect("visible desktop entry");
        assert_eq!(app.name, "NeoDesk Test App");
        assert_eq!(app.generic, "Demo");
        assert_eq!(app.description, "Testing");
        assert_eq!(app.executable, "true");
        assert_eq!(app.group(), "Development");
        assert_eq!(app.keywords, vec!["sample", "probe"]);
        let mut desmume = app.clone();
        desmume.id = "org.desmume.DeSmuME.desktop".to_owned();
        assert!(is_system_utility(&desmume));
        let mut distcc = app;
        distcc.id = "distccmon-gnome.desktop".to_owned();
        assert!(is_system_utility(&distcc));
    }
}
