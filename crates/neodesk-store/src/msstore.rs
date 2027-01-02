// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live Microsoft Store catalog client (charts, v9 search, full product details, real user reviews,
//! cached artwork/logos), Microsoft Account sign-in status, and Google Play installed app discovery
//! for **App Store** and the **Microsoft Store** window (`#121`, `#136`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_compat_core::pkgmgr::{PackageLedger, PkgSource, package_ledger_path};
use neodesk_compat_core::prefix::{load_manifest, prefix_dir, sanitize_app_id};
use neodesk_core::paths;
use serde_json::Value;

use crate::catalog::{AppEntry, PackageSource};

const STOREEDGE_BASE: &str = "https://storeedgefd.dsx.mp.microsoft.com/v9.0";
const APPS_RECO_BASE: &str = "https://apps.microsoft.com/api/Reco/GetComputedProductsList";
const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const ALLOWED_IMAGE_HOSTS: &[&str] = &[
    "store-images.s-microsoft.com",
    "store-images.microsoft.com",
    "images-eds-ssl.xboxlive.com",
    "cdn.store-assets.com",
    "compass-ssl.xbox.com",
    "compass-ssl.xboxlive.com",
];

/// Offline fallback catalog item with official Microsoft Store Product ID (zero hardcoded ratings).
#[derive(Debug, Clone, Copy)]
pub struct FeaturedMsStoreApp {
    /// Official Microsoft Store Product ID (`XP*` or `9*`).
    pub product_id: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Publisher display name.
    pub publisher: &'static str,
    /// Store shelf / category label (`Productivity`, `Developer`, `Media`, `Creative`, `Gaming`, `Utilities`).
    pub category: &'static str,
    /// Concise description.
    pub summary: &'static str,
    /// Fallback symbolic icon name used only until the real Store logo loads.
    pub icon: &'static str,
    /// Tile accent tint CSS class (`tile-blue`, `tile-purple`, `tile-orange`, `tile-teal`, `tile-green`, `tile-indigo`, `tile-slate`).
    pub tile_tone: &'static str,
}

/// Curated offline fallback Microsoft Store apps (live Store charts replace these whenever online).
pub const FEATURED_MSSTORE_APPS: &[FeaturedMsStoreApp] = &[
    FeaturedMsStoreApp {
        product_id: "XP9KHM4BK9FZ7Q",
        title: "Visual Studio Code",
        publisher: "Microsoft Corporation",
        category: "Developer tools",
        summary: "Code editing, debugging, Git integration, and extensions built by Microsoft",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "XP89DCGQ3K6VLD",
        title: "Microsoft PowerToys",
        publisher: "Microsoft Corporation",
        category: "Utilities & tools",
        summary: "Suite of Windows utilities from Microsoft — FancyZones, PowerRename, and Command Palette",
        icon: "applications-utilities-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9N0DX20HK701",
        title: "Windows Terminal",
        publisher: "Microsoft Corporation",
        category: "Developer tools",
        summary: "Modern tabbed terminal with PowerShell, GPU-accelerated text rendering, and custom themes",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-slate",
    },
    FeaturedMsStoreApp {
        product_id: "XPDM1ZW6815MQM",
        title: "VLC",
        publisher: "VideoLAN",
        category: "Photo & video",
        summary: "Free open-source multimedia player for video, audio, discs, and network streams",
        icon: "camera-video-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "XPFFH613W8V6LV",
        title: "OBS Studio",
        publisher: "OBS Project",
        category: "Photo & video",
        summary: "Free and open-source studio for screen recording and live streaming",
        icon: "camera-video-symbolic",
        tile_tone: "tile-indigo",
    },
    FeaturedMsStoreApp {
        product_id: "XPDC2RH70K22MN",
        title: "Discord",
        publisher: "Discord Inc.",
        category: "Social",
        summary: "Voice, video, and text chat for communities, streams, and friends",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-indigo",
    },
    FeaturedMsStoreApp {
        product_id: "9NZVDKPMR9RD",
        title: "Mozilla Firefox",
        publisher: "Mozilla",
        category: "Productivity",
        summary: "Fast, private web browser backed by Mozilla with built-in Enhanced Tracking Protection",
        icon: "web-browser-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "9PP3C07GTVRH",
        title: "Blender",
        publisher: "Blender Foundation",
        category: "Graphics & design",
        summary: "Complete 3D creation suite — modeling, sculpting, animation, rendering, and compositing",
        icon: "applications-graphics-symbolic",
        tile_tone: "tile-orange",
    },
    FeaturedMsStoreApp {
        product_id: "9PNSJCLXDZ0V",
        title: "GIMP",
        publisher: "GIMP",
        category: "Graphics & design",
        summary: "GNU Image Manipulation Program for photo retouching, image composition, and graphic design",
        icon: "applications-graphics-symbolic",
        tile_tone: "tile-purple",
    },
    FeaturedMsStoreApp {
        product_id: "9NCBCSZSJRSB",
        title: "Spotify - Music and Podcasts",
        publisher: "Spotify AB",
        category: "Music",
        summary: "Stream millions of songs, playlists, audiobooks, and podcasts from your desktop",
        icon: "audio-x-generic-symbolic",
        tile_tone: "tile-green",
    },
    FeaturedMsStoreApp {
        product_id: "XP99J3KP4XZ4VV",
        title: "Zoom Workplace",
        publisher: "Zoom Communications, Inc.",
        category: "Productivity",
        summary: "HD video meetings, team chat, whiteboards, and calendar collaboration",
        icon: "camera-video-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRDK3WP",
        title: "Slack",
        publisher: "Slack Technologies Inc.",
        category: "Productivity",
        summary: "Team messaging, channels, huddles, and workflow integrations",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-purple",
    },
    FeaturedMsStoreApp {
        product_id: "XPDBVSS44R0L9H",
        title: "Notion",
        publisher: "Notion Labs Inc.",
        category: "Productivity",
        summary: "All-in-one workspace for notes, docs, wikis, databases, and project tracking",
        icon: "accessories-text-editor-symbolic",
        tile_tone: "tile-slate",
    },
    FeaturedMsStoreApp {
        product_id: "9NBLGGH5R558",
        title: "Microsoft To Do",
        publisher: "Microsoft Corporation",
        category: "Productivity",
        summary: "Smart daily task planner synced across your Microsoft account and devices",
        icon: "accessories-text-editor-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9P7KNL5RWT25",
        title: "Sysinternals Suite",
        publisher: "Microsoft Corporation",
        category: "Developer tools",
        summary: "Diagnostic utilities including Process Explorer, Autoruns, and TCPView",
        icon: "utilities-system-monitor-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9NCVDN91XZQP",
        title: "Python 3.12",
        publisher: "Python Software Foundation",
        category: "Developer tools",
        summary: "Python 3.12 programming language distribution with pip and IDLE",
        icon: "utilities-terminal-symbolic",
        tile_tone: "tile-blue",
    },
    FeaturedMsStoreApp {
        product_id: "9WZDNCRFHVN5",
        title: "Windows Calculator",
        publisher: "Microsoft Corporation",
        category: "Utilities & tools",
        summary: "Standard, Scientific, Graphing, Programmer, and Unit Converter Calculator",
        icon: "accessories-calculator-symbolic",
        tile_tone: "tile-teal",
    },
    FeaturedMsStoreApp {
        product_id: "9NKSQGP7F2NH",
        title: "WhatsApp",
        publisher: "WhatsApp Inc.",
        category: "Social",
        summary: "Fast, private messaging and voice/video calling synced with your phone",
        icon: "mail-unread-symbolic",
        tile_tone: "tile-green",
    },
];

/// Live Microsoft Store product card populated directly from Microsoft's Store APIs.
#[derive(Debug, Clone)]
pub struct StoreProductCard {
    /// Canonical uppercase Microsoft Store Product ID.
    pub product_id: String,
    /// Product display title.
    pub title: String,
    /// Publisher display name.
    pub publisher: String,
    /// Primary store category (e.g. `"Music"`, `"Action & adventure"`).
    pub category: String,
    /// Formatted store price (`"Free"`, `"$4.99"`, `"Included"`).
    pub display_price: String,
    /// Whether the app is free to download.
    pub is_free: bool,
    /// Whether the product is a game.
    pub is_game: bool,
    /// Live Microsoft Store average rating (`None` when unrated — never fabricated).
    pub average_rating: Option<f64>,
    /// Live rating count label (`"35K"`, `"4,063"` — `None` when unrated).
    pub rating_count_label: Option<String>,
    /// Short product summary / description.
    pub summary: String,
    /// Direct Microsoft CDN URL for the app's real logo.
    pub icon_url: Option<String>,
    /// Direct Microsoft CDN URL for hero / poster artwork.
    pub hero_url: Option<String>,
    /// Fallback icon name when offline or before logo finishes caching.
    pub icon_fallback: String,
    /// Subtle accent tile CSS class for fallback icons.
    pub tile_tone: String,
    /// Whether installed on this machine.
    pub installed: bool,
}

impl StoreProductCard {
    /// Convert to an [`AppEntry`] for install/uninstall/launch wiring.
    #[must_use]
    pub fn to_app_entry(&self) -> AppEntry {
        AppEntry {
            package: self.product_id.clone(),
            title: self.title.clone(),
            summary: if self.summary.is_empty() {
                format!("{} · {}", self.publisher, self.category)
            } else {
                format!("{} · {}", self.publisher, self.summary)
            },
            repo: "microsoft-store".to_owned(),
            version: self.display_price.clone(),
            source: PackageSource::MicrosoftStore,
            installed: self.installed,
            system: false,
            icon: self.icon_fallback.clone(),
        }
    }

    /// Build an offline fallback card from [`FeaturedMsStoreApp`] with NO fabricated rating.
    #[must_use]
    pub fn from_featured(app: &FeaturedMsStoreApp, installed: bool) -> Self {
        Self {
            product_id: app.product_id.to_ascii_uppercase(),
            title: app.title.to_owned(),
            publisher: app.publisher.to_owned(),
            category: app.category.to_owned(),
            display_price: "Free".to_owned(),
            is_free: true,
            is_game: false,
            average_rating: None,
            rating_count_label: None,
            summary: app.summary.to_owned(),
            icon_url: None,
            hero_url: None,
            icon_fallback: app.icon.to_owned(),
            tile_tone: app.tile_tone.to_owned(),
            installed,
        }
    }
}

/// Full live Microsoft Store product page payload (`v9.0/products/<ID>`).
#[derive(Debug, Clone)]
pub struct StoreProductDetail {
    /// Core card metadata (with refreshed title, publisher, rating, logo, category, price).
    pub card: StoreProductCard,
    /// Full Store description text.
    pub description: String,
    /// Real screenshot image URLs from Microsoft Store CDN.
    pub screenshots: Vec<String>,
    /// Exact numeric rating count (0 when unrated).
    pub rating_count: u64,
    /// Age rating badge (e.g. `"ESRB: Everyone"` / `"For all ages"`).
    pub age_rating: Option<String>,
    /// Approximate download/install size in bytes when provided by Microsoft.
    pub approximate_size_bytes: Option<u64>,
    /// Formatted last update date (e.g. `"Sep 23, 2021"`).
    pub last_updated: Option<String>,
    /// Privacy policy URL when provided.
    pub privacy_url: Option<String>,
    /// Related apps from the same category for **"Discover more"**.
    pub related: Vec<StoreProductCard>,
}

/// Real user review returned by Microsoft's `v9.0/ratings/product/<ID>` API.
#[derive(Debug, Clone)]
pub struct StoreReview {
    /// Reviewer display name from Microsoft Store.
    pub reviewer: String,
    /// Star rating (`1..=5`).
    pub rating: u8,
    /// Review title.
    pub title: String,
    /// Review body text.
    pub body: String,
    /// Formatted submission date.
    pub date: String,
    /// Helpful upvote count.
    pub helpful: u64,
}

/// Deduplicated Home page charts fetched live from Microsoft Store.
#[derive(Debug, Clone, Default)]
pub struct StoreHomeCharts {
    /// Featured hero items with real artwork for the top spotlight carousel.
    pub hero_items: Vec<StoreProductCard>,
    /// Top free apps chart (no duplicates across shelves).
    pub top_free_apps: Vec<StoreProductCard>,
    /// Top free games chart (no duplicates across shelves).
    pub top_free_games: Vec<StoreProductCard>,
    /// Trending apps chart (no duplicates across shelves).
    pub trending_apps: Vec<StoreProductCard>,
    /// `true` when live Microsoft Store APIs were unreachable and offline featured fallback is shown.
    pub offline: bool,
}

/// Live apps catalog payload for the Microsoft Store **Apps** page.
#[derive(Debug, Clone, Default)]
pub struct StoreAppsCatalog {
    /// Apps returned by live charts or offline saved featured list.
    pub items: Vec<StoreProductCard>,
    /// `true` when live Microsoft Store APIs were unreachable.
    pub offline: bool,
}

/// Live search payload for Microsoft Store `v9.0/search`.
#[derive(Debug, Clone, Default)]
pub struct StoreSearchResult {
    /// Matching products from live search or offline saved featured catalog.
    pub items: Vec<StoreProductCard>,
    /// `true` when live Microsoft Store search APIs were unreachable.
    pub offline: bool,
}

/// Live Games charts for the Microsoft Store **Gaming** page.
#[derive(Debug, Clone, Default)]
pub struct StoreGamesCharts {
    /// Top free PC games.
    pub top_free_games: Vec<StoreProductCard>,
    /// Best-rated & trending PC games (deduplicated against `top_free_games`).
    pub popular_games: Vec<StoreProductCard>,
    /// `true` when live Microsoft Store games charts were unreachable.
    pub offline: bool,
}

/// Search media-type filter for Microsoft Store `v9.0/search`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMediaFilter {
    /// Both apps and games.
    All,
    /// Applications only.
    Apps,
    /// Games only.
    Games,
}

/// Search price filter applied on the client over live search results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPriceFilter {
    /// Any price.
    All,
    /// Free apps/games only.
    Free,
    /// Paid or subscription items only.
    Paid,
}

/// Validate a Microsoft Store Product ID (`XP*`, `9*`, `BT*`, etc., alphanumeric, 8..24 chars).
#[must_use]
pub fn valid_msstore_id(id: &str) -> bool {
    let t = id.trim();
    (8..=24).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Canonical Microsoft Store web product page URL (`https://apps.microsoft.com/detail/<ID>`).
#[must_use]
pub fn msstore_web_url(product_id: &str) -> String {
    format!("https://apps.microsoft.com/detail/{}", product_id.trim().to_ascii_uppercase())
}

/// Return `true` for desktop (`XP*`) listings provided, updated, and billed directly by their
/// publisher rather than by the Microsoft Store (`#503`).
#[must_use]
pub fn is_publisher_managed_desktop_product(product_id: &str) -> bool {
    product_id.trim().to_ascii_uppercase().starts_with("XP")
}

/// Return `true` when the Microsoft Store itself sells the product (non-free `9*` products,
/// including priced apps and Game Pass `"Included"` titles). Publisher-managed `XP*` desktop apps
/// are always directly installable like in the real Windows 11 Microsoft Store.
#[must_use]
pub fn requires_store_purchase(card: &StoreProductCard) -> bool {
    !card.is_free && !is_publisher_managed_desktop_product(&card.product_id)
}

/// Publisher-managed notice shown beneath the **Install** button on `XP*` detail pages, matching
/// the Windows 11 Microsoft Store.
#[must_use]
pub fn publisher_managed_note(card: &StoreProductCard) -> Option<String> {
    if !is_publisher_managed_desktop_product(&card.product_id) {
        return None;
    }
    let publisher = card.publisher.trim();
    if publisher.is_empty() {
        Some("The publisher provides, updates, and manages install location".to_owned())
    } else {
        Some(format!("{publisher} provides, updates, and manages install location"))
    }
}

/// Return `true` only when Microsoft Store pricing fields positively confirm a free download.
///
/// Paid Win32 (`XP*`) listings report `"DisplayPrice": "Paid"` with `"Price": 0.0`, and subscription
/// titles report `"DisplayPrice": "Included"` with `"Price": 0.0`, so numeric `0.0` alone must never
/// override a non-free display price label.
#[must_use]
pub fn is_store_price_free(display_price: &str, price: Option<f64>) -> bool {
    if price.is_some_and(|p| !p.is_finite() || p > 0.0) {
        return false;
    }
    let trimmed = display_price.trim();
    if trimmed.is_empty() {
        price == Some(0.0)
    } else {
        trimmed.eq_ignore_ascii_case("Free") || trimmed.eq_ignore_ascii_case("Free+")
    }
}

/// Canonical NeoDesk `app_id` for a Microsoft Store product.
#[must_use]
pub fn msstore_app_id(product_id: &str) -> String {
    sanitize_app_id(&format!("msstore-{}", product_id.trim().to_ascii_lowercase()))
}

/// Native `.desktop` ID generated for an installed Microsoft Store app.
#[must_use]
pub fn msstore_desktop_id(product_id: &str) -> String {
    format!("neodesk-win-{}.desktop", msstore_app_id(product_id))
}

/// Check whether a Microsoft Store product is currently installed.
#[must_use]
pub fn is_msstore_installed(product_id: &str) -> bool {
    let Ok(dirs) = paths::resolve() else { return false };
    let app_id = msstore_app_id(product_id);
    load_manifest(&prefix_dir(&dirs, &app_id)).is_ok()
}

fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("%{b:02X}"));
        }
    }
    out
}

fn fetch_json_get(url: &str) -> Option<Value> {
    let out = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-A",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice::<Value>(&out.stdout).ok()
}

/// Verify an image URL is HTTPS and points to an allowlisted Microsoft Store CDN host.
#[must_use]
pub fn is_allowed_ms_image_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    ALLOWED_IMAGE_HOSTS.iter().any(|allowed| host == *allowed)
}

fn media_cache_dir() -> Option<PathBuf> {
    let dirs = paths::resolve().ok()?;
    let dir = dirs.cache_home.join(paths::APP_NAME).join("msstore-media");
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn sanitize_cache_key(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// Return an already-cached image file path on disk without making a network request.
#[must_use]
pub fn existing_cached_image(cache_key: &str) -> Option<PathBuf> {
    let dir = media_cache_dir()?;
    let path = dir.join(format!("{}.img", sanitize_cache_key(cache_key)));
    if path.metadata().is_ok_and(|m| m.is_file() && m.len() > 64) { Some(path) } else { None }
}

/// Download and cache a Microsoft Store logo, hero art, or screenshot image atomically on disk.
#[must_use]
pub fn fetch_cached_image(url: &str, cache_key: &str) -> Option<PathBuf> {
    if let Some(existing) = existing_cached_image(cache_key) {
        return Some(existing);
    }
    if !is_allowed_ms_image_url(url) {
        return None;
    }
    let dir = media_cache_dir()?;
    let clean = sanitize_cache_key(cache_key);
    let final_path = dir.join(format!("{clean}.img"));
    let tmp_path = dir.join(format!("{clean}.{}.tmp", std::process::id()));
    let status = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "--max-filesize",
            &MAX_IMAGE_BYTES.to_string(),
            "-A",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
            "-o",
        ])
        .arg(&tmp_path)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    let meta = fs::metadata(&tmp_path).ok()?;
    if !meta.is_file() || meta.len() < 64 || meta.len() > MAX_IMAGE_BYTES {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    if fs::rename(&tmp_path, &final_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    Some(final_path)
}

/// Look up an installed Microsoft Store app's local desktop icon path (if extracted on install).
#[must_use]
pub fn installed_desktop_icon(product_id: &str) -> Option<String> {
    let dirs = paths::resolve().ok()?;
    let desktop_path = dirs.data_home.join("applications").join(msstore_desktop_id(product_id));
    let text = fs::read_to_string(desktop_path).ok()?;
    let icon = text.lines().find_map(|l| l.strip_prefix("Icon="))?.trim();
    if icon.is_empty() {
        return None;
    }
    if Path::new(icon).is_absolute() && Path::new(icon).is_file() { Some(icon.to_owned()) } else { None }
}

/// Format an integer count with thousands commas (`4063` -> `"4,063"`).
#[must_use]
pub fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format an approximate byte size into a human-friendly label (`142.3 MB`, `1.4 GB`).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_size_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Format an ISO-8601 UTC date prefix (`"2024-07-02T03:01:06Z"`) into `"Jul 2, 2024"`.
#[must_use]
pub fn format_iso_date(raw: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let date_part = raw.split('T').next()?.trim();
    let mut parts = date_part.split('-');
    let year = parts.next()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let mon = *MONTHS.get(month.checked_sub(1)?)?;
    Some(format!("{mon} {day}, {year}"))
}

fn tone_for_category(category: &str, is_game: bool) -> &'static str {
    if is_game {
        return "tile-indigo";
    }
    let low = category.to_ascii_lowercase();
    if low.contains("music") || low.contains("social") {
        "tile-green"
    } else if low.contains("photo") || low.contains("video") || low.contains("graphics") {
        "tile-orange"
    } else if low.contains("developer") || low.contains("business") || low.contains("productivity") {
        "tile-blue"
    } else if low.contains("utilities") || low.contains("tools") {
        "tile-teal"
    } else {
        "tile-purple"
    }
}

fn fallback_icon_for_category(category: &str, is_game: bool) -> &'static str {
    if is_game {
        return "input-gaming-symbolic";
    }
    let low = category.to_ascii_lowercase();
    if low.contains("music") || low.contains("audio") {
        "audio-x-generic-symbolic"
    } else if low.contains("photo") || low.contains("video") {
        "camera-video-symbolic"
    } else if low.contains("developer") {
        "utilities-terminal-symbolic"
    } else if low.contains("graphics") {
        "applications-graphics-symbolic"
    } else if low.contains("social") {
        "mail-unread-symbolic"
    } else {
        "applications-utilities-symbolic"
    }
}

fn pick_best_image(images: &[Value], preferred_types: &[&str]) -> Option<String> {
    for wanted in preferred_types {
        let mut best: Option<(i64, String)> = None;
        for img in images {
            let kind = img.get("ImageType").and_then(Value::as_str).unwrap_or("");
            if !kind.eq_ignore_ascii_case(wanted) {
                continue;
            }
            let Some(url) = img.get("Url").and_then(Value::as_str).filter(|u| is_allowed_ms_image_url(u)) else {
                continue;
            };
            let w = img.get("Width").and_then(Value::as_i64).unwrap_or(0);
            if best.as_ref().is_none_or(|(bw, _)| w > *bw) {
                best = Some((w, url.to_owned()));
            }
        }
        if let Some((_, url)) = best {
            return Some(url);
        }
    }
    None
}

fn parse_rating_pair(
    avg_val: Option<f64>,
    count_num: Option<u64>,
    count_fmt: Option<&str>,
) -> (Option<f64>, Option<String>) {
    let avg = avg_val.filter(|r| *r > 0.0 && *r <= 5.0);
    let count_label = count_fmt
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "0")
        .map(str::to_owned)
        .or_else(|| count_num.filter(|c| *c > 0).map(format_thousands));
    match (avg, count_label) {
        (Some(r), Some(lbl)) => (Some(r), Some(lbl)),
        (Some(r), None) if count_num.is_none() && count_fmt.is_none() => (Some(r), None),
        _ => (None, None),
    }
}

/// Parse Microsoft's `apps.microsoft.com/api/Reco/GetComputedProductsList` response into [`StoreProductCard`]s.
#[must_use]
pub fn parse_reco_chart(val: &Value) -> Vec<StoreProductCard> {
    let Some(list) = val.get("productsList").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list {
        let Some(raw_id) = item.get("productId").and_then(Value::as_str).filter(|s| valid_msstore_id(s)) else {
            continue;
        };
        let pid = raw_id.trim().to_ascii_uppercase();
        let title = item.get("title").and_then(Value::as_str).unwrap_or(&pid).trim().to_owned();
        if title.is_empty() {
            continue;
        }
        let publisher =
            item.get("publisherName").and_then(Value::as_str).unwrap_or("Microsoft Store").trim().to_owned();
        let is_game = item.get("isGame").and_then(Value::as_bool).unwrap_or(false);
        let category = item
            .get("categories")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_str)
            .unwrap_or(if is_game { "Games" } else { "Apps" })
            .trim()
            .to_owned();
        let raw_price = item.get("displayPrice").and_then(Value::as_str).unwrap_or("").trim();
        let price_num = item.get("price").and_then(Value::as_f64);
        let display_price = if raw_price.is_empty() {
            if price_num == Some(0.0) { "Free".to_owned() } else { String::new() }
        } else {
            raw_price.to_owned()
        };
        let is_free = is_store_price_free(&display_price, price_num);
        let (average_rating, rating_count_label) = parse_rating_pair(
            item.get("averageRating").and_then(Value::as_f64),
            None,
            item.get("ratingCountFormatted").and_then(Value::as_str),
        );
        let summary = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        let icon_url =
            item.get("iconUrl").and_then(Value::as_str).filter(|u| is_allowed_ms_image_url(u)).map(str::to_owned);
        let hero_url = ["posterArtUrl", "boxArtUrl"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str).filter(|u| is_allowed_ms_image_url(u)))
            .or_else(|| {
                item.get("screenshots")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_str)
                    .filter(|u| is_allowed_ms_image_url(u))
            })
            .map(str::to_owned);
        let featured_fallback = FEATURED_MSSTORE_APPS.iter().find(|a| a.product_id.eq_ignore_ascii_case(&pid));
        out.push(StoreProductCard {
            installed: is_msstore_installed(&pid),
            icon_fallback: featured_fallback
                .map_or_else(|| fallback_icon_for_category(&category, is_game), |a| a.icon)
                .to_owned(),
            tile_tone: featured_fallback
                .map_or_else(|| tone_for_category(&category, is_game), |a| a.tile_tone)
                .to_owned(),
            product_id: pid,
            title,
            publisher,
            category,
            display_price,
            is_free,
            is_game,
            average_rating,
            rating_count_label,
            summary,
            icon_url,
            hero_url,
        });
    }
    out
}

/// Parse Microsoft's `v9.0/search` JSON into [`StoreProductCard`]s.
#[must_use]
pub fn parse_v9_search(val: &Value, default_game: bool) -> Vec<StoreProductCard> {
    let Some(cards) = val.get("Payload").and_then(|p| p.get("SearchResults")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in cards.iter().take(40) {
        let Some(raw_id) = item.get("ProductId").and_then(Value::as_str).filter(|s| valid_msstore_id(s)) else {
            continue;
        };
        let pid = raw_id.trim().to_ascii_uppercase();
        let title = item.get("Title").and_then(Value::as_str).unwrap_or(&pid).trim().to_owned();
        let publisher =
            item.get("PublisherName").and_then(Value::as_str).unwrap_or("Microsoft Store").trim().to_owned();
        let is_game = default_game || item.get("IsGamingAppOnly").and_then(Value::as_bool).unwrap_or(false);
        let category = item
            .get("Categories")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            .unwrap_or(if is_game { "Games" } else { "Apps" })
            .trim()
            .to_owned();
        let raw_price = item.get("DisplayPrice").and_then(Value::as_str).unwrap_or("").trim();
        let price_num = item.get("Price").and_then(Value::as_f64);
        let display_price = if raw_price.is_empty() {
            if price_num == Some(0.0) { "Free".to_owned() } else { String::new() }
        } else {
            raw_price.to_owned()
        };
        let is_free = is_store_price_free(&display_price, price_num);
        let count_str = item.get("RatingsCount").and_then(Value::as_str);
        let count_num = item.get("RatingsCount").and_then(Value::as_u64);
        let (average_rating, rating_count_label) =
            parse_rating_pair(item.get("AverageRating").and_then(Value::as_f64), count_num, count_str);
        let images = item.get("Images").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let icon_url = pick_best_image(images, &["logo", "tile", "boxart", "poster"]);
        let hero_url = pick_best_image(images, &["superheroart", "poster", "boxart", "screenshot"]);
        let summary = item
            .get("LongDescription")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        let featured_fallback = FEATURED_MSSTORE_APPS.iter().find(|a| a.product_id.eq_ignore_ascii_case(&pid));
        out.push(StoreProductCard {
            installed: is_msstore_installed(&pid),
            icon_fallback: featured_fallback
                .map_or_else(|| fallback_icon_for_category(&category, is_game), |a| a.icon)
                .to_owned(),
            tile_tone: featured_fallback
                .map_or_else(|| tone_for_category(&category, is_game), |a| a.tile_tone)
                .to_owned(),
            product_id: pid,
            title,
            publisher,
            category,
            display_price,
            is_free,
            is_game,
            average_rating,
            rating_count_label,
            summary,
            icon_url,
            hero_url,
        });
    }
    out
}

/// Parse Microsoft's `v9.0/products/<ID>` payload into a [`StoreProductDetail`].
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn parse_v9_product_detail(val: &Value, product_id: &str) -> Option<StoreProductDetail> {
    let p = val.get("Payload")?;
    let pid = product_id.trim().to_ascii_uppercase();
    let title = p.get("Title").and_then(Value::as_str).unwrap_or(&pid).trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let publisher = p.get("PublisherName").and_then(Value::as_str).unwrap_or("Microsoft Store").trim().to_owned();
    let is_game = p.get("ProductType").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("Game"));
    let category = p
        .get("Categories")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_str)
        .or_else(|| p.get("CategoryId").and_then(Value::as_str))
        .unwrap_or(if is_game { "Games" } else { "Apps" })
        .trim()
        .to_owned();
    let raw_price = p.get("DisplayPrice").and_then(Value::as_str).unwrap_or("").trim();
    let price_num = p.get("Price").and_then(Value::as_f64);
    let display_price = if raw_price.is_empty() {
        if price_num == Some(0.0) { "Free".to_owned() } else { String::new() }
    } else {
        raw_price.to_owned()
    };
    let is_free = is_store_price_free(&display_price, price_num);
    let rating_count = p.get("RatingCount").and_then(Value::as_u64).unwrap_or(0);
    let (average_rating, rating_count_label) =
        parse_rating_pair(p.get("AverageRating").and_then(Value::as_f64), Some(rating_count), None);
    let description = p.get("Description").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    let images = p.get("Images").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let icon_url = pick_best_image(images, &["logo", "tile", "boxart", "poster"]);
    let hero_url = pick_best_image(images, &["superheroart", "poster", "screenshot", "boxart"]);

    let mut screenshots = Vec::new();
    let mut seen_urls = HashSet::new();
    for img in images {
        let kind = img.get("ImageType").and_then(Value::as_str).unwrap_or("");
        if !kind.eq_ignore_ascii_case("screenshot") {
            continue;
        }
        if let Some(url) = img.get("Url").and_then(Value::as_str).filter(|u| is_allowed_ms_image_url(u))
            && seen_urls.insert(url.to_owned())
        {
            screenshots.push(url.to_owned());
        }
    }

    let age_rating = p.get("ProductRatings").and_then(Value::as_array).and_then(|arr| arr.first()).and_then(|r| {
        let sys = r.get("RatingSystemShortName").and_then(Value::as_str).unwrap_or("").trim();
        let short = r.get("ShortName").and_then(Value::as_str).unwrap_or("").trim();
        let desc = r.get("Description").and_then(Value::as_str).unwrap_or("").trim();
        if !short.is_empty() && !desc.is_empty() {
            Some(if sys.is_empty() { format!("{short} · {desc}") } else { format!("{sys} {short} · {desc}") })
        } else if !short.is_empty() {
            Some(if sys.is_empty() { short.to_owned() } else { format!("{sys} {short}") })
        } else {
            None
        }
    });

    let approximate_size_bytes = p
        .get("ApproximateSizeInBytes")
        .and_then(Value::as_u64)
        .filter(|&b| b > 0)
        .or_else(|| p.get("MaxInstallSizeInBytes").and_then(Value::as_u64).filter(|&b| b > 0));
    let last_updated = p.get("LastUpdateDateUtc").and_then(Value::as_str).and_then(format_iso_date);
    let privacy_url = p
        .get("PrivacyUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_owned);

    let summary = description.lines().next().unwrap_or("").trim().to_owned();
    let featured_fallback = FEATURED_MSSTORE_APPS.iter().find(|a| a.product_id.eq_ignore_ascii_case(&pid));
    let card = StoreProductCard {
        installed: is_msstore_installed(&pid),
        icon_fallback: featured_fallback
            .map_or_else(|| fallback_icon_for_category(&category, is_game), |a| a.icon)
            .to_owned(),
        tile_tone: featured_fallback.map_or_else(|| tone_for_category(&category, is_game), |a| a.tile_tone).to_owned(),
        product_id: pid,
        title,
        publisher,
        category,
        display_price,
        is_free,
        is_game,
        average_rating,
        rating_count_label,
        summary,
        icon_url,
        hero_url,
    };

    Some(StoreProductDetail {
        card,
        description,
        screenshots,
        rating_count,
        age_rating,
        approximate_size_bytes,
        last_updated,
        privacy_url,
        related: Vec::new(),
    })
}

/// Parse Microsoft's `v9.0/ratings/product/<ID>` payload into real [`StoreReview`] entries.
#[must_use]
pub fn parse_v9_reviews(val: &Value) -> Vec<StoreReview> {
    let Some(list) = val.get("Payload").and_then(|p| p.get("Reviews")).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list.iter().take(12) {
        let reviewer = item.get("ReviewerName").and_then(Value::as_str).unwrap_or("Microsoft Store user").trim();
        let rating = u8::try_from(item.get("Rating").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(0).clamp(1, 5);
        let title = item.get("Title").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let body = item.get("ReviewText").and_then(Value::as_str).unwrap_or("").replace('\r', "\n").trim().to_owned();
        if title.is_empty() && body.is_empty() {
            continue;
        }
        let date =
            item.get("SubmittedDateTimeUtc").and_then(Value::as_str).and_then(format_iso_date).unwrap_or_default();
        let helpful = item.get("HelpfulPositive").and_then(Value::as_u64).unwrap_or(0);
        out.push(StoreReview {
            reviewer: if reviewer.is_empty() { "Microsoft Store user".to_owned() } else { reviewer.to_owned() },
            rating,
            title,
            body,
            date,
            helpful,
        });
    }
    out
}

/// Fetch one live Microsoft Store chart (`TopFree`, `Trending`, `BestRated`) for `apps` or `games`.
#[must_use]
pub fn fetch_chart(list_name: &str, media_type: &str, category: &str, count: usize) -> Vec<StoreProductCard> {
    let url = format!(
        "{APPS_RECO_BASE}?listName={}&pgNo=1&noItems={count}&filteredCategories={}&mediaType={}&gl=US&hl=en-us",
        url_encode_component(list_name),
        url_encode_component(category),
        url_encode_component(media_type),
    );
    fetch_json_get(&url).map_or_else(Vec::new, |v| parse_reco_chart(&v))
}

/// Deduplicate shelves so no Product ID appears twice across Home's rows.
#[must_use]
pub fn dedup_home_charts(
    top_apps_raw: Vec<StoreProductCard>,
    top_games_raw: Vec<StoreProductCard>,
    trending_raw: Vec<StoreProductCard>,
) -> StoreHomeCharts {
    let mut seen_hero = HashSet::new();
    let mut hero_items = Vec::new();
    for card in top_apps_raw.iter().take(2).chain(top_games_raw.iter().take(2)).chain(trending_raw.iter().take(2)) {
        if hero_items.len() >= 4 {
            break;
        }
        if seen_hero.insert(card.product_id.clone()) {
            hero_items.push(card.clone());
        }
    }

    let mut seen_shelves = HashSet::new();
    let mut take_unique = |raw: Vec<StoreProductCard>, max: usize| -> Vec<StoreProductCard> {
        let mut out = Vec::new();
        for card in raw {
            if out.len() >= max {
                break;
            }
            if seen_shelves.insert(card.product_id.clone()) {
                out.push(card);
            }
        }
        out
    };

    let top_free_apps = take_unique(top_apps_raw, 12);
    let top_free_games = take_unique(top_games_raw, 12);
    let trending_apps = take_unique(trending_raw, 12);

    StoreHomeCharts { hero_items, top_free_apps, top_free_games, trending_apps, offline: false }
}

/// Fetch live deduplicated Home charts (Top free apps, Top free games, Trending) with explicit offline indicator.
#[must_use]
pub fn fetch_home_charts() -> StoreHomeCharts {
    let top_apps = fetch_chart("TopFree", "apps", "AllProducts", 16);
    let top_games = fetch_chart("TopFree", "games", "AllProducts", 16);
    let trending = fetch_chart("Trending", "apps", "AllProducts", 16);
    if !top_apps.is_empty() || !top_games.is_empty() || !trending.is_empty() {
        return dedup_home_charts(top_apps, top_games, trending);
    }
    // Offline fallback: distinct non-overlapping slices, ZERO fabricated ratings, explicitly flagged offline.
    let all: Vec<StoreProductCard> = FEATURED_MSSTORE_APPS
        .iter()
        .map(|a| StoreProductCard::from_featured(a, is_msstore_installed(a.product_id)))
        .collect();
    let hero_items = all.iter().take(4).cloned().collect();
    let top_free_apps = all.iter().take(6).cloned().collect();
    let trending_apps = all.iter().skip(6).take(6).cloned().collect();
    StoreHomeCharts { hero_items, top_free_apps, top_free_games: Vec::new(), trending_apps, offline: true }
}

/// Fetch live apps catalog for the **Apps** tab with explicit offline indicator.
#[must_use]
pub fn fetch_apps_catalog() -> StoreAppsCatalog {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for card in fetch_chart("TopFree", "apps", "AllProducts", 24).into_iter().chain(fetch_chart(
        "Trending",
        "apps",
        "AllProducts",
        18,
    )) {
        if seen.insert(card.product_id.clone()) {
            out.push(card);
        }
    }
    if out.is_empty() {
        let items = FEATURED_MSSTORE_APPS
            .iter()
            .map(|a| StoreProductCard::from_featured(a, is_msstore_installed(a.product_id)))
            .collect();
        return StoreAppsCatalog { items, offline: true };
    }
    StoreAppsCatalog { items: out, offline: false }
}

/// Fetch live PC games charts for the **Gaming** tab (real games from Microsoft Store charts).
#[must_use]
pub fn fetch_games_charts() -> StoreGamesCharts {
    let top_free_games = fetch_chart("TopFree", "games", "AllProducts", 18);
    let mut seen: HashSet<String> = top_free_games.iter().map(|c| c.product_id.clone()).collect();
    let mut popular_games = Vec::new();
    for card in fetch_chart("BestRated", "games", "AllProducts", 18).into_iter().chain(fetch_chart(
        "Trending",
        "games",
        "AllProducts",
        12,
    )) {
        if seen.insert(card.product_id.clone()) {
            popular_games.push(card);
        }
    }
    let offline = top_free_games.is_empty() && popular_games.is_empty();
    StoreGamesCharts { top_free_games, popular_games, offline }
}

/// Live search via Microsoft's `v9.0/search` endpoint with explicit offline indicator.
#[must_use]
pub fn search_store_cards(query: &str, filter: SearchMediaFilter) -> StoreSearchResult {
    let q = query.trim();
    if q.is_empty() {
        return StoreSearchResult::default();
    }
    let encoded = url_encode_component(q);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut any_endpoint_ok = false;
    let kinds: &[(&str, bool)] = match filter {
        SearchMediaFilter::All => &[("apps", false), ("games", true)],
        SearchMediaFilter::Apps => &[("apps", false)],
        SearchMediaFilter::Games => &[("games", true)],
    };
    for &(media_type, is_game) in kinds {
        let url = format!(
            "{STOREEDGE_BASE}/search?market=US&locale=en-us&deviceFamily=Windows.Desktop&query={encoded}&mediaType={media_type}"
        );
        if let Some(val) = fetch_json_get(&url) {
            any_endpoint_ok = true;
            for card in parse_v9_search(&val, is_game) {
                if seen.insert(card.product_id.clone()) {
                    out.push(card);
                }
            }
        }
    }
    if any_endpoint_ok {
        return StoreSearchResult { items: out, offline: false };
    }
    let needle = q.to_ascii_lowercase();
    let items = FEATURED_MSSTORE_APPS
        .iter()
        .filter(|a| {
            a.title.to_ascii_lowercase().contains(&needle)
                || a.summary.to_ascii_lowercase().contains(&needle)
                || a.product_id.to_ascii_lowercase().contains(&needle)
        })
        .map(|a| StoreProductCard::from_featured(a, is_msstore_installed(a.product_id)))
        .collect();
    StoreSearchResult { items, offline: true }
}

/// Fetch full live product detail (`v9.0/products/<ID>`) plus category-matched related apps.
#[must_use]
pub fn fetch_product_detail(product_id: &str) -> Option<StoreProductDetail> {
    let pid = product_id.trim();
    if !valid_msstore_id(pid) {
        return None;
    }
    let url = format!("{STOREEDGE_BASE}/products/{pid}?market=US&locale=en-us&deviceFamily=Windows.Desktop");
    let val = fetch_json_get(&url)?;
    let mut detail = parse_v9_product_detail(&val, pid)?;
    let media = if detail.card.is_game { "games" } else { "apps" };
    let cat = if detail.card.category.is_empty() { "AllProducts" } else { detail.card.category.as_str() };
    let mut related: Vec<StoreProductCard> = fetch_chart("TopFree", media, cat, 8)
        .into_iter()
        .filter(|c| !c.product_id.eq_ignore_ascii_case(pid))
        .take(6)
        .collect();
    if related.is_empty() {
        related = fetch_chart("TopFree", media, "AllProducts", 8)
            .into_iter()
            .filter(|c| !c.product_id.eq_ignore_ascii_case(pid))
            .take(6)
            .collect();
    }
    detail.related = related;
    Some(detail)
}

/// Fetch real user reviews (`v9.0/ratings/product/<ID>`).
#[must_use]
pub fn fetch_product_reviews(product_id: &str) -> Vec<StoreReview> {
    let pid = product_id.trim();
    if !valid_msstore_id(pid) {
        return Vec::new();
    }
    let url = format!("{STOREEDGE_BASE}/ratings/product/{pid}?market=US&locale=en-us&deviceFamily=Windows.Desktop");
    fetch_json_get(&url).map_or_else(Vec::new, |v| parse_v9_reviews(&v))
}

/// Return curated featured Microsoft Store apps as [`AppEntry`] cards for the unified App Store window.
#[must_use]
pub fn featured_entries() -> Vec<AppEntry> {
    FEATURED_MSSTORE_APPS
        .iter()
        .map(|app| StoreProductCard::from_featured(app, is_msstore_installed(app.product_id)).to_app_entry())
        .collect()
}

/// Live Microsoft Store search returning [`AppEntry`] items for the unified App Store window.
#[must_use]
pub fn search_live(query: &str) -> Vec<AppEntry> {
    if query.trim().is_empty() {
        return featured_entries();
    }
    search_store_cards(query, SearchMediaFilter::All).items.iter().map(StoreProductCard::to_app_entry).collect()
}

/// List all installed Microsoft Store applications with their real cached/desktop icons.
#[must_use]
pub fn list_installed_msstore() -> Vec<AppEntry> {
    let Ok(dirs) = paths::resolve() else { return Vec::new() };
    let ledger_versions: HashMap<String, String> =
        PackageLedger::load(&package_ledger_path(&dirs)).ok().map_or_default(|ledger| {
            ledger
                .list(Some(PkgSource::Winget))
                .into_iter()
                .filter_map(|p| {
                    let pid = p.id.to_ascii_lowercase().strip_prefix("msstore-")?.to_ascii_uppercase();
                    if p.version.trim().is_empty() { None } else { Some((pid, p.version.clone())) }
                })
                .collect()
        });
    let prefixes_dir = dirs.data_home.join("neodesk/compat/windows");
    let Ok(read) = fs::read_dir(prefixes_dir) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in read.flatten() {
        let fname = entry.file_name();
        let Some(slug) = fname.to_str() else { continue };
        let Some(raw_pid) = slug.strip_prefix("msstore-") else { continue };
        let Ok(manifest) = load_manifest(&entry.path()) else { continue };
        let pid = raw_pid.to_ascii_uppercase();
        let icon = installed_desktop_icon(&pid).unwrap_or_else(|| {
            FEATURED_MSSTORE_APPS
                .iter()
                .find(|a| a.product_id.eq_ignore_ascii_case(&pid))
                .map_or_else(|| "org.neodesk.MicrosoftStore".to_owned(), |a| a.icon.to_owned())
        });
        let version = ledger_versions.get(&pid).cloned().unwrap_or_else(|| "Installed".to_owned());
        out.push(AppEntry {
            package: pid,
            title: manifest.name,
            summary: "Installed from Microsoft Store".to_owned(),
            repo: "microsoft-store".to_owned(),
            version,
            source: PackageSource::MicrosoftStore,
            installed: true,
            system: false,
            icon,
        });
    }
    out.sort_by_key(|e| e.title.to_lowercase());
    out
}

/// An available Microsoft Store app update returned by `neodesk-compat --check-msstore-updates --json` (`#504`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreAppUpdate {
    /// Canonical uppercase Microsoft Store Product ID (`XP*` or `9*`).
    pub product_id: String,
    /// Display name of the app.
    pub name: String,
    /// Currently installed version recorded locally.
    pub installed_version: String,
    /// Newer available version reported by Microsoft Store.
    pub available_version: String,
}

/// Structured result of checking installed Microsoft Store apps for updates (`#504`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreUpdateCheckReport {
    /// RFC 3339 UTC timestamp from `neodesk-compat`.
    pub checked_at_utc: String,
    /// Number of installed Microsoft Store apps checked.
    pub checked_count: usize,
    /// Apps that have a newer version available.
    pub updates: Vec<StoreAppUpdate>,
    /// Per-app non-fatal lookup warnings.
    pub errors: Vec<String>,
}

/// Parse the JSON emitted by `neodesk-compat --check-msstore-updates --json`.
#[must_use]
pub fn parse_msstore_update_report(val: &Value) -> StoreUpdateCheckReport {
    let checked_at_utc = val.get("checked_at_utc").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    let checked_count = usize::try_from(val.get("checked_count").and_then(Value::as_u64).unwrap_or(0)).unwrap_or(0);
    let mut updates = Vec::new();
    if let Some(arr) = val.get("updates").and_then(Value::as_array) {
        for item in arr {
            let pid = item.get("product_id").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
            if !valid_msstore_id(&pid) {
                continue;
            }
            let name = item.get("name").and_then(Value::as_str).unwrap_or(&pid).trim().to_owned();
            let installed_version =
                item.get("installed_version").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            let available_version =
                item.get("available_version").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            if available_version.is_empty() {
                continue;
            }
            updates.push(StoreAppUpdate { product_id: pid, name, installed_version, available_version });
        }
    }
    let errors = val.get("errors").and_then(Value::as_array).map_or_default(|arr| {
        arr.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
    });
    StoreUpdateCheckReport { checked_at_utc, checked_count, updates, errors }
}

/// Invoke `neodesk-compat --check-msstore-updates --json` to check every installed Microsoft Store app for updates.
///
/// # Errors
/// Returns a user-facing error if `neodesk-compat` fails to run or returns invalid JSON.
pub fn check_msstore_updates_cli() -> Result<StoreUpdateCheckReport, String> {
    let out = Command::new("neodesk-compat")
        .args(["--check-msstore-updates", "--json"])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("could not run update check: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() { "update check did not finish".to_owned() } else { stderr });
    }
    let val: Value =
        serde_json::from_slice(&out.stdout).map_err(|err| format!("could not read update check response: {err}"))?;
    Ok(parse_msstore_update_report(&val))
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
            summary: format!("{pkg} · Installed from Google Play"),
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
    /// Display label (e.g. display name or email).
    pub display_name: String,
    /// Account email address.
    pub email: String,
    /// Two-letter avatar initials.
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
    use serde_json::json;

    #[test]
    fn validates_ids_image_hosts_and_formatters() {
        assert!(valid_msstore_id("XP9KHM4BK9FZ7Q"));
        assert!(valid_msstore_id("9N0DX20HK701"));
        assert!(!valid_msstore_id("bad;cmd"));
        assert_eq!(msstore_desktop_id("XP9KHM4BK9FZ7Q"), "neodesk-win-msstore-xp9khm4bk9fz7q.desktop");

        assert!(is_allowed_ms_image_url("https://store-images.s-microsoft.com/image/apps.1.png"));
        assert!(is_allowed_ms_image_url("https://images-eds-ssl.xboxlive.com/image?url=abc"));
        assert!(!is_allowed_ms_image_url("http://store-images.s-microsoft.com/insecure.png"));
        assert!(!is_allowed_ms_image_url("https://evil.example/logo.png"));

        assert_eq!(format_thousands(4063), "4,063");
        assert_eq!(format_thousands(35166), "35,166");
        assert_eq!(format_size_bytes(149_000_000), "142.1 MB");
        assert_eq!(format_iso_date("2021-09-23T17:54:12Z").as_deref(), Some("Sep 23, 2021"));
    }

    #[test]
    fn parses_live_reco_search_detail_reviews_and_deduplicates_home() {
        let reco = json!({
            "productsList": [
                {
                    "productId": "9ncbcszsjrsb",
                    "title": "Spotify - Music and Podcasts",
                    "publisherName": "Spotify AB",
                    "categories": ["Music"],
                    "averageRating": 4.2,
                    "ratingCountFormatted": "35K",
                    "displayPrice": "Free",
                    "price": 0.0,
                    "isGame": false,
                    "iconUrl": "https://store-images.s-microsoft.com/image/spotify.png",
                    "posterArtUrl": "https://store-images.s-microsoft.com/image/spotify-hero.png"
                },
                {
                    "productId": "9p1t015zknf8",
                    "title": "Wolf Firewall",
                    "publisherName": "Wolf",
                    "categories": ["Utilities & tools"],
                    "averageRating": 0,
                    "ratingCountFormatted": "0",
                    "displayPrice": "Free",
                    "isGame": false
                }
            ]
        });
        let cards = parse_reco_chart(&reco);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].product_id, "9NCBCSZSJRSB");
        assert_eq!(cards[0].average_rating, Some(4.2));
        assert_eq!(cards[0].rating_count_label.as_deref(), Some("35K"));
        // Zero-rated apps must hide stars completely (#121).
        assert_eq!(cards[1].average_rating, None);
        assert_eq!(cards[1].rating_count_label, None);

        // Deduplicating across Home shelves never lists the same product twice.
        let dup_home = dedup_home_charts(cards.clone(), Vec::new(), cards.clone());
        assert_eq!(dup_home.top_free_apps.len(), 2);
        assert!(dup_home.trending_apps.is_empty());

        let search = json!({
            "Payload": {
                "SearchResults": [{
                    "ProductId": "XPDM1ZW6815MQM",
                    "Title": "VLC",
                    "PublisherName": "VideoLAN",
                    "AverageRating": 4.7,
                    "RatingsCount": "4,063",
                    "DisplayPrice": "Free",
                    "Categories": ["Photo & video"],
                    "Images": [
                        {"ImageType": "logo", "Width": 300, "Url": "https://images-eds-ssl.xboxlive.com/image?url=vlc"}
                    ]
                }]
            }
        });
        let found = parse_v9_search(&search, false);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].average_rating, Some(4.7));
        assert!(found[0].icon_url.is_some());

        let detail_json = json!({
            "Payload": {
                "Title": "VLC",
                "PublisherName": "VideoLAN",
                "AverageRating": 4.7,
                "RatingCount": 4063,
                "Description": "Full VLC description.",
                "Categories": ["Photo & video"],
                "DisplayPrice": "Free",
                "LastUpdateDateUtc": "2021-09-23T17:54:12Z",
                "ApproximateSizeInBytes": 42_000_000,
                "PrivacyUrl": "https://www.videolan.org/privacy.html",
                "ProductRatings": [{"RatingSystemShortName": "ESRB", "ShortName": "E", "Description": "For all ages"}],
                "Images": [
                    {"ImageType": "logo", "Width": 2160, "Url": "https://images-eds-ssl.xboxlive.com/image?url=logo"},
                    {"ImageType": "screenshot", "Width": 1920, "Url": "https://images-eds-ssl.xboxlive.com/image?url=s1"}
                ]
            }
        });
        let det = parse_v9_product_detail(&detail_json, "XPDM1ZW6815MQM").expect("detail");
        assert_eq!(det.rating_count, 4063);
        assert_eq!(det.screenshots.len(), 1);
        assert_eq!(det.age_rating.as_deref(), Some("ESRB E · For all ages"));
        assert_eq!(det.last_updated.as_deref(), Some("Sep 23, 2021"));

        let rev_json = json!({
            "Payload": {
                "Reviews": [{
                    "ReviewerName": "Adam",
                    "Rating": 5,
                    "Title": "Great player",
                    "ReviewText": "Works great.",
                    "SubmittedDateTimeUtc": "2024-07-02T03:01:06Z",
                    "HelpfulPositive": 35
                }]
            }
        });
        let revs = parse_v9_reviews(&rev_json);
        assert_eq!(revs.len(), 1);
        assert_eq!(revs[0].reviewer, "Adam");
        assert_eq!(revs[0].date, "Jul 2, 2024");
    }

    #[test]
    fn featured_fallback_has_no_fabricated_ratings_or_jargon() {
        for app in FEATURED_MSSTORE_APPS {
            let card = StoreProductCard::from_featured(app, false);
            assert!(card.average_rating.is_none());
            assert!(card.rating_count_label.is_none());
            let hay = format!("{} {} {}", app.title, app.summary, app.category).to_ascii_lowercase();
            assert!(!hay.contains("win32"), "featured app {} mentions Win32", app.product_id);
            assert!(!hay.contains("msix"), "featured app {} mentions MSIX", app.product_id);
            assert!(
                !hay.contains("official microsoft store"),
                "featured app {} mentions trademark badge",
                app.product_id
            );
        }
    }

    #[test]
    fn paid_and_subscription_store_products_are_never_marked_free() {
        // Recorded paid MSIX product (Crosshair X, $4.99).
        let paid_msix = json!({
            "Payload": {
                "ProductId": "9P8PRDD1ZM6L",
                "Title": "Crosshair X",
                "PublisherName": "CenterPoint Gaming",
                "DisplayPrice": "$4.99",
                "Price": 4.99,
                "Categories": ["Utilities & tools"]
            }
        });
        let det = parse_v9_product_detail(&paid_msix, "9P8PRDD1ZM6L").expect("paid detail");
        assert!(!det.card.is_free);
        assert!(requires_store_purchase(&det.card));
        assert_eq!(publisher_managed_note(&det.card), None);
        assert_eq!(det.card.display_price, "$4.99");
        assert_eq!(msstore_web_url(&det.card.product_id), "https://apps.microsoft.com/detail/9P8PRDD1ZM6L");

        // Recorded publisher-managed Win32 XP* product (Adobe Photoshop reports DisplayPrice "Paid"
        // with Price 0.0): keeps its "Paid" tag, stays directly installable, and shows the
        // publisher-managed notice like the real Windows 11 Store.
        let paid_xp = json!({
            "Payload": {
                "ProductId": "XPFD4T9N395QN6",
                "Title": "Adobe Photoshop",
                "PublisherName": "ADOBE INC.",
                "DisplayPrice": "Paid",
                "Price": 0.0,
                "Categories": ["Photo & video"]
            }
        });
        let det_xp = parse_v9_product_detail(&paid_xp, "XPFD4T9N395QN6").expect("paid xp detail");
        assert!(!det_xp.card.is_free, "DisplayPrice=Paid with Price=0.0 keeps its Paid label");
        assert!(!requires_store_purchase(&det_xp.card), "XP* desktop apps install directly");
        assert_eq!(det_xp.card.display_price, "Paid");
        assert_eq!(
            publisher_managed_note(&det_xp.card).as_deref(),
            Some("ADOBE INC. provides, updates, and manages install location")
        );

        // Recorded Game Pass subscription game ("Included" with Price 0.0) requires Store purchase.
        let sub_msix = json!({
            "Payload": {
                "ProductId": "9NXP44L49SHJ",
                "Title": "Minecraft",
                "PublisherName": "Mojang",
                "DisplayPrice": "Included",
                "Price": 0.0,
                "Categories": ["Action & adventure"]
            }
        });
        let det_sub = parse_v9_product_detail(&sub_msix, "9NXP44L49SHJ").expect("sub detail");
        assert!(!det_sub.card.is_free);
        assert!(requires_store_purchase(&det_sub.card));
        assert!(!is_store_price_free("Included", Some(0.0)));
        assert!(is_store_price_free("Free", Some(0.0)));
        assert!(is_store_price_free("Free+", Some(0.0)));
        assert!(!is_store_price_free("", None));
    }

    #[test]
    fn parses_msstore_update_check_json_report() {
        let payload = json!({
            "checked_at_utc": "2027-01-02T11:35:00Z",
            "checked_count": 2,
            "updates": [
                {
                    "product_id": "9wzdncrfhvn5",
                    "name": "Windows Calculator",
                    "installed_version": "2021.2400.0.0",
                    "available_version": "2021.2607.0.0",
                    "kind": "msix"
                },
                {
                    "product_id": "XPDM1ZW6815MQM",
                    "name": "VLC",
                    "installed_version": "3.0.20",
                    "available_version": "3.0.21",
                    "kind": "win32"
                }
            ],
            "errors": []
        });
        let rep = parse_msstore_update_report(&payload);
        assert_eq!(rep.checked_count, 2);
        assert_eq!(rep.checked_at_utc, "2027-01-02T11:35:00Z");
        assert_eq!(rep.updates.len(), 2);
        assert_eq!(rep.updates[0].product_id, "9WZDNCRFHVN5");
        assert_eq!(rep.updates[0].available_version, "2021.2607.0.0");
        assert_eq!(rep.updates[1].product_id, "XPDM1ZW6815MQM");
        assert_eq!(rep.updates[1].available_version, "3.0.21");
    }
}
