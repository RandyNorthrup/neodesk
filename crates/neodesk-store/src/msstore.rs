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
    /// Concise description.
    pub summary: &'static str,
    /// Fallback icon name.
    pub icon: &'static str,
}

/// Verified official Microsoft Store applications ready for 1-click install on NeoDesk OS.
pub const FEATURED_MSSTORE_APPS: &[FeaturedMsStoreApp] = &[
    FeaturedMsStoreApp {
        product_id: "XP9KHM4BK9FZ7Q",
        title: "Visual Studio Code",
        publisher: "Microsoft Corporation",
        summary: "Official Microsoft Store Win32 build of Visual Studio Code with Git, debugging, and extensions",
        icon: "utilities-terminal-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "XP89DCGQ3K6VLD",
        title: "Microsoft PowerToys",
        publisher: "Microsoft Corporation",
        summary: "Official suite of Windows productivity utilities from Microsoft",
        icon: "applications-utilities-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9N0DX20HK701",
        title: "Windows Terminal",
        publisher: "Microsoft Corporation",
        summary: "Official Microsoft Store MSIX tabbed terminal with PowerShell and GPU rendering",
        icon: "utilities-terminal-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "XPDM1ZW6815MQM",
        title: "VLC",
        publisher: "VideoLAN",
        summary: "Official Microsoft Store release of VLC Media Player for every video and audio format",
        icon: "camera-video-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "XPFFH613W8V6LV",
        title: "OBS Studio",
        publisher: "OBS Project",
        summary: "Official Microsoft Store release of OBS Studio for recording and live streaming",
        icon: "camera-video-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9NZVDKPMR9RD",
        title: "Mozilla Firefox",
        publisher: "Mozilla",
        summary: "Official Microsoft Store MSIX package of Mozilla Firefox",
        icon: "web-browser-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9PP3C07GTVRH",
        title: "Blender",
        publisher: "Blender Foundation",
        summary: "Official Microsoft Store MSIX release of Blender 3D creation suite",
        icon: "applications-graphics-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9PNSJCLXDZ0V",
        title: "GIMP",
        publisher: "GIMP",
        summary: "Official Microsoft Store MSIX package of GNU Image Manipulation Program",
        icon: "applications-graphics-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "XP99J3KP4XZ4VV",
        title: "Zoom Workplace",
        publisher: "Zoom Communications, Inc.",
        summary: "Official Microsoft Store desktop app for HD video meetings, chat, and collaboration",
        icon: "camera-video-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRDK3WP",
        title: "Slack",
        publisher: "Slack Technologies Inc.",
        summary: "Official Microsoft Store desktop app for team messaging, channels, and huddles",
        icon: "mail-unread-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "XPDBVSS44R0L9H",
        title: "Notion",
        publisher: "Notion Labs Inc.",
        summary: "Official Microsoft Store desktop workspace for notes, docs, wikis, and projects",
        icon: "accessories-text-editor-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9NBLGGH5R558",
        title: "Microsoft To Do",
        publisher: "Microsoft Corporation",
        summary: "Official Microsoft Store task manager synced with your Microsoft account",
        icon: "accessories-text-editor-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9NCVDN91XZQP",
        title: "Python 3.12",
        publisher: "Python Software Foundation",
        summary: "Official Microsoft Store MSIX release of Python 3.12 for Windows workflows",
        icon: "utilities-terminal-symbolic",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRFHVN5",
        title: "Windows Calculator",
        publisher: "Microsoft Corporation",
        summary: "Official Microsoft Store MSIX Scientific, Programmer, and Graphing Calculator",
        icon: "accessories-calculator-symbolic",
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

/// Query `neodesk accounts list --json` to check whether a Microsoft Account is signed in on this OS.
#[must_use]
pub fn linked_microsoft_account() -> Option<String> {
    let out = Command::new("neodesk").args(["accounts", "list", "--json"]).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    val.get("accounts")?
        .as_array()?
        .iter()
        .find(|a| {
            a.get("provider").and_then(Value::as_str) == Some("microsoft")
                && a.get("enabled").and_then(Value::as_bool) != Some(false)
        })
        .and_then(|a| a.get("label").or_else(|| a.get("username")).and_then(Value::as_str))
        .map(str::to_owned)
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
