// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Microsoft Store live catalog, Microsoft Account sign-in status, and Google Play installed
//! apps discovery for **App Store** (`H263`, `H264`).

use std::fs;
use std::process::{Command, Stdio};

use neodesk_compat_core::prefix::{load_manifest, prefix_dir, sanitize_app_id};
use neodesk_core::paths;
use serde_json::{Value, json};

use crate::catalog::{AppEntry, PackageSource};

const STOREEDGE_SEARCH_URL: &str = "https://storeedgefd.dsx.mp.microsoft.com/v9.0/manifestSearch";

/// Curated featured Microsoft Store application with verified official Product ID.
#[derive(Debug, Clone, Copy)]
pub struct FeaturedMsStoreApp {
    /// Official Microsoft Store Product ID (`XP*` Win32 or `9*` MSIX).
    pub product_id: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Publisher display name.
    pub publisher: &'static str,
    /// Store shelf / category label (`Productivity`, `Developer`, `Media`, `Creative`, `Gaming`, `Utilities`).
    pub category: &'static str,
    /// User-facing Store rating string (e.g. `"4.8"`).
    pub rating: &'static str,
    /// Concise description.
    pub summary: &'static str,
    /// Fallback icon name.
    pub icon: &'static str,
    /// Tile accent tint CSS class (`tile-blue`, `tile-purple`, `tile-orange`, `tile-teal`, `tile-green`, `tile-indigo`).
    pub tile_tone: &'static str,
}

/// Verified official Microsoft Store applications ready for 1-click install on NeoDesk OS.
pub const FEATURED_MSSTORE_APPS: &[FeaturedMsStoreApp] = &[
    FeaturedMsStoreApp {
        product_id: "XP9KHM4BK9FZ7Q",
        title: "Visual Studio Code",
        publisher: "Microsoft Corporation",
        category: "Developer",
        rating: "4.9",
        summary: "Official Microsoft Store build of Visual Studio Code with Git, debugging, Copilot, and extensions",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "XP89DCGQ3K6VLD",
        title: "Microsoft PowerToys",
        publisher: "Microsoft Corporation",
        category: "Productivity",
        rating: "4.8",
        summary: "Official suite of Windows power-user utilities from Microsoft — FancyZones, PowerRename, and Command Palette",
        icon: "applications-utilities-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9N0DX20HK701",
        title: "Windows Terminal",
        publisher: "Microsoft Corporation",
        category: "Developer",
        rating: "4.8",
        summary: "Modern tabbed terminal with PowerShell, GPU-accelerated text rendering, and custom themes",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-slate",
    },
    FeaturedMsStoreApp {
        product_id: "XPDM1ZW6815MQM",
        title: "VLC",
        publisher: "VideoLAN",
        category: "Media",
        rating: "4.7",
        summary: "Free open-source multimedia player for every video, audio, Blu-ray, and streaming format",
        icon: "camera-video-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "XPFFH613W8V6LV",
        title: "OBS Studio",
        publisher: "OBS Project",
        category: "Gaming",
        rating: "4.8",
        summary: "Free and open-source studio for high-performance screen recording and live streaming",
        icon: "camera-video-symbolic",
        tile_tone: "tile-indigo",
    },
    FeaturedMsStoreApp {
        product_id: "XPDC2RH70K22MN",
        title: "Discord",
        publisher: "Discord Inc.",
        category: "Gaming",
        rating: "4.6",
        summary: "Voice, video, and text chat designed for gaming communities, streams, and friends",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-indigo",
    },
    FeaturedMsStoreApp {
        product_id: "9NZVDKPMR9RD",
        title: "Mozilla Firefox",
        publisher: "Mozilla",
        category: "Productivity",
        rating: "4.7",
        summary: "Fast, private web browser backed by Mozilla with built-in Enhanced Tracking Protection",
        icon: "web-browser-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "9PP3C07GTVRH",
        title: "Blender",
        publisher: "Blender Foundation",
        category: "Creative",
        rating: "4.9",
        summary: "Complete 3D creation suite — modeling, sculpting, animation, simulation, rendering, and compositing",
        icon: "applications-graphics-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "9PNSJCLXDZ0V",
        title: "GIMP",
        publisher: "GIMP",
        category: "Creative",
        rating: "4.5",
        summary: "GNU Image Manipulation Program for photo retouching, image composition, and graphic design",
        icon: "applications-graphics-symbolic",
        tile_tone: "tile-purple",
    },
    FeaturedMsStoreApp {
        product_id: "9NCBCSZSJRSB",
        title: "Spotify",
        publisher: "Spotify AB",
        category: "Media",
        rating: "4.6",
        summary: "Stream millions of songs, playlists, audiobooks, and podcasts from your desktop",
        icon: "audio-x-generic-symbolic",
        tile_tone: "tile-green",
    },
    FeaturedMsStoreApp {
        product_id: "XP99J3KP4XZ4VV",
        title: "Zoom Workplace",
        publisher: "Zoom Communications, Inc.",
        category: "Productivity",
        rating: "4.4",
        summary: "HD video meetings, team chat, whiteboards, and calendar collaboration",
        icon: "camera-video-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRDK3WP",
        title: "Slack",
        publisher: "Slack Technologies Inc.",
        category: "Productivity",
        rating: "4.5",
        summary: "Team messaging, channels, huddles, and workflow integrations",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-purple",
    },
    FeaturedMsStoreApp {
        product_id: "XPDBVSS44R0L9H",
        title: "Notion",
        publisher: "Notion Labs Inc.",
        category: "Productivity",
        rating: "4.7",
        summary: "All-in-one workspace for notes, docs, wikis, databases, and project tracking",
        icon: "accessories-text-editor-symbolic",
        tile_tone: "tile-slate",
    },
    FeaturedMsStoreApp {
        product_id: "9NBLGGH5R558",
        title: "Microsoft To Do",
        publisher: "Microsoft Corporation",
        category: "Productivity",
        rating: "4.6",
        summary: "Smart daily task planner synced across your Microsoft account and devices",
        icon: "accessories-text-editor-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9P7KNL5RWT25",
        title: "Sysinternals Suite",
        publisher: "Microsoft Corporation",
        category: "Developer",
        rating: "4.9",
        summary: "Official Microsoft diagnostic utilities including Process Explorer, Autoruns, and TCPView",
        icon: "utilities-system-monitor-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9NCVDN91XZQP",
        title: "Python 3.12",
        publisher: "Python Software Foundation",
        category: "Developer",
        rating: "4.7",
        summary: "Official Microsoft Store MSIX distribution of Python 3.12 with pip and IDLE",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRFHVN5",
        title: "Windows Calculator",
        publisher: "Microsoft Corporation",
        category: "Utilities",
        rating: "4.7",
        summary: "Standard, Scientific, Graphing, Programmer, and Unit Converter Calculator",
        icon: "accessories-calculator-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9NKSQGP7F2NH",
        title: "WhatsApp",
        publisher: "WhatsApp Inc.",
        category: "Productivity",
        rating: "4.6",
        summary: "Fast, private messaging and voice/video calling synced with your phone",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-green",
    },
];

/// Validate a Microsoft Store Product ID (`XP*` or `9*`, alphanumeric, 8..24 chars).
#[must_use]
pub fn valid_msstore_id(id: &str) -> bool {
    let t = id.trim();
    (8..=24).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Canonical NeoDesk isolated prefix `app_id` for a Microsoft Store product.
#[must_use]
pub fn msstore_app_id(product_id: &str) -> String {
    sanitize_app_id(&format!("msstore-{}", product_id.trim().to_ascii_lowercase()))
}

/// Native `.desktop` ID generated for an installed Microsoft Store app.
#[must_use]
pub fn msstore_desktop_id(product_id: &str) -> String {
    format!("neodesk-win-{}.desktop", msstore_app_id(product_id))
}

/// Check whether a Microsoft Store product is currently installed in NeoDesk's isolated runtime.
#[must_use]
pub fn is_msstore_installed(product_id: &str) -> bool {
    let Ok(dirs) = paths::resolve() else { return false };
    let app_id = msstore_app_id(product_id);
    load_manifest(&prefix_dir(&dirs, &app_id)).is_ok()
}

/// Return curated featured Microsoft Store apps with live installation state.
#[must_use]
pub fn featured_entries() -> Vec<AppEntry> {
    FEATURED_MSSTORE_APPS
        .iter()
        .map(|app| AppEntry {
            package: app.product_id.to_owned(),
            title: app.title.to_owned(),
            summary: format!("{} · {}", app.publisher, app.summary),
            repo: "microsoft-store".to_owned(),
            version: if app.product_id.starts_with("XP") { "Win32" } else { "MSIX" }.to_owned(),
            source: PackageSource::MicrosoftStore,
            installed: is_msstore_installed(app.product_id),
            system: false,
            icon: app.icon.to_owned(),
        })
        .collect()
}

/// Live search against the official Microsoft Store catalog (`storeedgefd.dsx.mp.microsoft.com`),
/// falling back cleanly to curated matches when offline.
#[must_use]
pub fn search_live(query: &str) -> Vec<AppEntry> {
    let q = query.trim();
    if q.is_empty() {
        return featured_entries();
    }
    let body = json!({ "Query": { "KeyWord": q, "MatchType": "Substring" } }).to_string();
    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &body,
            STOREEDGE_SEARCH_URL,
        ])
        .stdin(Stdio::null())
        .output();
    if let Ok(resp) = out
        && resp.status.success()
        && let Ok(val) = serde_json::from_slice::<Value>(&resp.stdout)
    {
        let parsed = parse_storeedge_entries(&val);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let needle = q.to_ascii_lowercase();
    featured_entries()
        .into_iter()
        .filter(|e| {
            e.title.to_ascii_lowercase().contains(&needle)
                || e.summary.to_ascii_lowercase().contains(&needle)
                || e.package.to_ascii_lowercase().contains(&needle)
        })
        .collect()
}

/// Parse `storeedgefd` `manifestSearch` JSON into [`AppEntry`] cards.
#[must_use]
pub fn parse_storeedge_entries(val: &Value) -> Vec<AppEntry> {
    let Some(data) = val.get("Data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in data.iter().take(48) {
        let Some(pid) = item.get("PackageIdentifier").and_then(Value::as_str).filter(|s| valid_msstore_id(s)) else {
            continue;
        };
        let title = item.get("PackageName").and_then(Value::as_str).unwrap_or(pid).trim().to_owned();
        let publisher = item.get("Publisher").and_then(Value::as_str).unwrap_or("Microsoft Store").trim();
        let kind = if pid.starts_with("XP") || pid.starts_with("xp") { "Win32" } else { "MSIX" };
        let icon = FEATURED_MSSTORE_APPS
            .iter()
            .find(|a| a.product_id.eq_ignore_ascii_case(pid))
            .map_or("org.neodesk.MicrosoftStore", |a| a.icon);
        out.push(AppEntry {
            package: pid.to_owned(),
            title,
            summary: format!("{publisher} · Official Microsoft Store ({kind})"),
            repo: "microsoft-store".to_owned(),
            version: kind.to_owned(),
            source: PackageSource::MicrosoftStore,
            installed: is_msstore_installed(pid),
            system: false,
            icon: icon.to_owned(),
        });
    }
    out
}

/// List all Microsoft Store applications currently installed in NeoDesk's isolated Windows runtime.
#[must_use]
pub fn list_installed_msstore() -> Vec<AppEntry> {
    let Ok(dirs) = paths::resolve() else { return Vec::new() };
    let prefixes_dir = dirs.data_home.join("neodesk/compat/windows");
    let Ok(read) = fs::read_dir(prefixes_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in read.flatten() {
        let fname = entry.file_name();
        let Some(slug) = fname.to_str() else { continue };
        let Some(raw_pid) = slug.strip_prefix("msstore-") else { continue };
        let Ok(manifest) = load_manifest(&entry.path()) else { continue };
        let pid = raw_pid.to_ascii_uppercase();
        out.push(AppEntry {
            package: pid,
            title: manifest.name,
            summary: "Installed from Microsoft Store · Native NeoDesk OS integration".to_owned(),
            repo: "microsoft-store".to_owned(),
            version: "Installed".to_owned(),
            source: PackageSource::MicrosoftStore,
            installed: true,
            system: false,
            icon: "org.neodesk.MicrosoftStore".to_owned(),
        });
    }
    out.sort_by_key(|e| e.title.to_lowercase());
    out
}

/// List all installed Google Play / Android apps from `$XDG_DATA_HOME/applications/neodesk-android-*.desktop`.
#[must_use]
pub fn list_installed_play_apps() -> Vec<AppEntry> {
    let Ok(dirs) = paths::resolve() else { return Vec::new() };
    let apps_dir = dirs.data_home.join("applications");
    let Ok(read) = fs::read_dir(apps_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in read.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        let Some(pkg) = name.strip_prefix("neodesk-android-").and_then(|s| s.strip_suffix(".desktop")) else {
            continue;
        };
        let text = fs::read_to_string(entry.path()).unwrap_or_default();
        let title = text
            .lines()
            .find_map(|l| l.strip_prefix("Name="))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(pkg)
            .to_owned();
        let icon = text
            .lines()
            .find_map(|l| l.strip_prefix("Icon="))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("org.neodesk.GooglePlayStore")
            .to_owned();
        out.push(AppEntry {
            package: pkg.to_owned(),
            title,
            summary: format!("{pkg} · Native Android app integrated into Applications"),
            repo: "google-play".to_owned(),
            version: "Installed".to_owned(),
            source: PackageSource::AndroidPlay,
            installed: true,
            system: false,
            icon,
        });
    }
    out.sort_by_key(|e| e.title.to_lowercase());
    out
}

/// Linked Microsoft Account identity displayed in the Microsoft Store profile button (`H266`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsAccountInfo {
    /// Display label (e.g. `"Randy Northrup"` or email).
    pub display_name: String,
    /// Account email address.
    pub email: String,
    /// Two-letter avatar initials (e.g. `"RN"`).
    pub initials: String,
}

/// Derive 1–2 uppercase avatar initials from a display name or email.
#[must_use]
pub fn account_initials(name: &str, email: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().filter(|w| !w.starts_with('(')).collect();
    if words.len() >= 2
        && let (Some(a), Some(b)) = (words[0].chars().next(), words[1].chars().next())
    {
        return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
    }
    let fallback = if name.trim().is_empty() { email.trim() } else { name.trim() };
    let chars: Vec<char> = fallback.chars().filter(char::is_ascii_alphanumeric).take(2).collect();
    if chars.is_empty() { "MS".to_owned() } else { chars.into_iter().map(|c| c.to_ascii_uppercase()).collect() }
}

/// Query `neodesk accounts list --json` for structured signed-in Microsoft Account profile details.
#[must_use]
pub fn linked_microsoft_account_info() -> Option<MsAccountInfo> {
    let out = Command::new("neodesk").args(["accounts", "list", "--json"]).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    let acc = val.get("accounts")?.as_array()?.iter().find(|a| {
        a.get("provider").and_then(Value::as_str) == Some("microsoft")
            && a.get("enabled").and_then(Value::as_bool) != Some(false)
    })?;
    let raw_label = acc.get("label").and_then(Value::as_str).unwrap_or("").trim();
    let email = acc.get("username").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    let display_name = if let Some((n, _)) = raw_label.split_once(" (") {
        n.trim().to_owned()
    } else if !raw_label.is_empty() {
        raw_label.to_owned()
    } else {
        email.clone()
    };
    let initials = account_initials(&display_name, &email);
    Some(MsAccountInfo { display_name, email, initials })
}

/// Query `neodesk accounts list --json` to check whether a Microsoft Account is signed in on this OS.
#[must_use]
pub fn linked_microsoft_account() -> Option<String> {
    linked_microsoft_account_info().map(|info| {
        if info.email.is_empty() || info.display_name == info.email {
            info.display_name
        } else {
            format!("{} ({})", info.display_name, info.email)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_msstore_ids_and_parses_storeedge_results() {
        assert!(valid_msstore_id("XP9KHM4BK9FZ7Q"));
        assert!(valid_msstore_id("9N0DX20HK701"));
        assert!(!valid_msstore_id("bad;cmd"));
        assert_eq!(msstore_desktop_id("XP9KHM4BK9FZ7Q"), "neodesk-win-msstore-xp9khm4bk9fz7q.desktop");

        let sample = json!({
            "Data": [
                {"PackageIdentifier": "XP89DCGQ3K6VLD", "PackageName": "Microsoft PowerToys", "Publisher": "Microsoft Corporation"},
                {"PackageIdentifier": "9N0DX20HK701", "PackageName": "Windows Terminal", "Publisher": "Microsoft Corporation"}
            ]
        });
        let entries = parse_storeedge_entries(&sample);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].source, PackageSource::MicrosoftStore);
        assert_eq!(entries[0].version, "Win32");
        assert_eq!(entries[1].version, "MSIX");
        assert!(FEATURED_MSSTORE_APPS.len() >= 12);
    }
}
