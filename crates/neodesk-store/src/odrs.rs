// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Live GNOME Open Desktop Ratings Service (`odrs.gnome.org`) ratings & community reviews,
//! plus real upstream Flathub `AppStream` screenshots and OARS content ratings for **App Store** (`H341`).
//!
//! Zero fabricated ratings, zero hardcoded age ratings, zero synthetic previews: every metric,
//! review, screenshot, and content rating displayed in the UI comes strictly from live upstream
//! services (or local `AppStream` metainfo) and is omitted cleanly whenever unavailable.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use gtk::glib;
use neodesk_core::paths;
use serde_json::{Value, json};

use crate::catalog::{AppEntry, PackageSource};

const ODRS_RATINGS_URL: &str = "https://odrs.gnome.org/1.0/reviews/api/ratings";
const ODRS_FETCH_URL: &str = "https://odrs.gnome.org/1.0/reviews/api/fetch";
const FLATHUB_APPSTREAM_BASE: &str = "https://flathub.org/api/v2/appstream";
const RATINGS_CACHE_TTL: Duration = Duration::from_hours(24);
const MAX_IMAGE_BYTES: u64 = 6 * 1024 * 1024;
const ALLOWED_SCREENSHOT_HOSTS: &[&str] = &["dl.flathub.org", "cdn.flathub.org"];

/// Canonical Arch/vendor package name -> upstream `AppStream` / Flathub application ID.
const PACKAGE_TO_APPSTREAM: &[(&str, &str)] = &[
    ("firefox", "org.mozilla.firefox"),
    ("chromium", "org.chromium.Chromium"),
    ("google-chrome", "com.google.Chrome"),
    ("vivaldi", "com.vivaldi.Vivaldi"),
    ("torbrowser-launcher", "org.torproject.torbrowser-launcher"),
    ("thunderbird", "org.mozilla.Thunderbird"),
    ("discord", "com.discordapp.Discord"),
    ("signal-desktop", "org.signal.Signal"),
    ("telegram-desktop", "org.telegram.desktop"),
    ("element-desktop", "im.riot.Riot"),
    ("libreoffice-fresh", "org.libreoffice.LibreOffice"),
    ("obsidian", "md.obsidian.Obsidian"),
    ("nextcloud-client", "com.nextcloud.desktopclient.nextcloud"),
    ("xournalpp", "com.github.xournalpp.xournalpp"),
    ("calibre", "com.calibre_ebook.calibre"),
    ("foliate", "com.github.johnfactotum.Foliate"),
    ("vlc", "org.videolan.VLC"),
    ("mpv", "io.mpv.Mpv"),
    ("spotify-launcher", "com.spotify.Client"),
    ("strawberry", "org.strawberrymusicplayer.strawberry"),
    ("obs-studio", "com.obsproject.Studio"),
    ("audacity", "org.audacityteam.Audacity"),
    ("ardour", "org.ardour.Ardour"),
    ("lmms", "io.lmms.LMMS"),
    ("kdenlive", "org.kde.kdenlive"),
    ("shotcut", "org.shotcut.Shotcut"),
    ("handbrake", "fr.handbrake.ghb"),
    ("gimp", "org.gimp.GIMP"),
    ("inkscape", "org.inkscape.Inkscape"),
    ("blender", "org.blender.Blender"),
    ("krita", "org.kde.krita"),
    ("darktable", "org.darktable.Darktable"),
    ("rawtherapee", "com.rawtherapee.RawTherapee"),
    ("code", "com.visualstudio.code"),
    ("vscode", "com.visualstudio.code"),
    ("zed", "dev.zed.Zed"),
    ("neovim", "io.neovim.nvim"),
    ("godot", "org.godotengine.Godot"),
    ("steam", "com.valvesoftware.Steam"),
    ("prismlauncher", "org.prismlauncher.PrismLauncher"),
    ("goverlay", "io.github.benjamimgois.goverlay"),
    ("retroarch", "org.libretro.RetroArch"),
    ("dolphin-emu", "org.DolphinEmu.dolphin-emu"),
    ("ppsspp", "org.ppsspp.PPSSPP"),
    ("mgba-qt", "io.mgba.mGBA"),
    ("bitwarden", "com.bitwarden.desktop"),
    ("keepassxc", "org.keepassxc.KeePassXC"),
    ("proton-vpn-gtk-app", "com.protonvpn.www"),
    ("qbittorrent", "org.qbittorrent.qBittorrent"),
    ("remmina", "org.remmina.Remmina"),
    ("wireshark-qt", "org.wireshark.Wireshark"),
    ("gparted", "org.gnome.GParted"),
];

/// Aggregate ODRS rating statistics for a single application (`total > 0` always).
#[derive(Debug, Clone, PartialEq)]
pub struct AppRating {
    /// Weighted star average (`1.0..=5.0`).
    pub average: f64,
    /// Total valid 1–5 star ratings.
    pub total: u64,
    /// Per-star counts ordered `[star1, star2, star3, star4, star5]`.
    pub stars: [u64; 5],
}

/// Real user review returned by GNOME ODRS (`reviews/api/fetch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OdrsReview {
    /// Reviewer display name.
    pub author: String,
    /// Star rating (`1..=5`).
    pub rating: u8,
    /// Short summary headline.
    pub summary: String,
    /// Review body text.
    pub description: String,
    /// Formatted date (`"Dec 16, 2026"`) or empty if unavailable.
    pub date: String,
    /// Distro / version context reported by reviewer.
    pub version: String,
}

/// Cached upstream screenshot ready for GTK display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedScreenshot {
    /// Local path inside `$XDG_CACHE_HOME/neodesk/store-media/`.
    pub path: PathBuf,
    /// Optional upstream screenshot caption.
    pub caption: String,
}

/// Complete live storefront media & community feedback bundle for an app detail sheet.
#[derive(Debug, Clone, Default)]
pub struct AppStorefrontMedia {
    /// Live ODRS aggregate rating (`None` when unrated).
    pub rating: Option<AppRating>,
    /// Live ODRS community reviews (empty when unavailable).
    pub reviews: Vec<OdrsReview>,
    /// Downloaded real upstream screenshots (empty when none exist — section hidden).
    pub screenshots: Vec<CachedScreenshot>,
    /// Real upstream age / content rating badge (OARS/ESRB from Flathub `AppStream` or `None`).
    pub age_rating: Option<String>,
    /// Source attribution label (`"GNOME ODRS"` or `"Microsoft Store"`).
    pub rating_source: &'static str,
}

/// Cached in-memory index of live ODRS ratings keyed by normalized lowercase `AppStream` ID.
#[derive(Debug, Clone, Default)]
pub struct OdrsRatingsIndex {
    by_norm_id: HashMap<String, AppRating>,
}

impl OdrsRatingsIndex {
    /// Look up the live ODRS rating for a catalog [`AppEntry`].
    #[must_use]
    pub fn get_for_entry(&self, entry: &AppEntry) -> Option<&AppRating> {
        let app_id = resolve_appstream_id(&entry.package, entry.source)?;
        self.get_by_app_id(&app_id)
    }

    /// Look up by `AppStream` ID (case-insensitive, ignoring optional `.desktop` suffix).
    #[must_use]
    pub fn get_by_app_id(&self, app_id: &str) -> Option<&AppRating> {
        let norm = normalize_app_id(app_id);
        self.by_norm_id.get(&norm)
    }

    /// Number of rated apps indexed from ODRS.
    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_norm_id.len()
    }

    /// Whether the ratings index is empty (e.g. offline with no cached file).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_norm_id.is_empty()
    }
}

fn normalize_app_id(id: &str) -> String {
    let trimmed = id.trim();
    let stripped = trimmed.strip_suffix(".desktop").unwrap_or(trimmed);
    stripped.to_ascii_lowercase()
}

/// Resolve an upstream reverse-DNS `AppStream` ID for `package` when one exists.
#[must_use]
pub fn resolve_appstream_id(package: &str, source: PackageSource) -> Option<String> {
    if source == PackageSource::Flatpak {
        return Some(package.to_owned());
    }
    if matches!(
        source,
        PackageSource::MicrosoftStore
            | PackageSource::AndroidPlay
            | PackageSource::MacApp
            | PackageSource::CompatStorefront
    ) {
        return None;
    }
    if let Some((_, app_id)) = PACKAGE_TO_APPSTREAM.iter().find(|(pkg, _)| *pkg == package) {
        return Some((*app_id).to_owned());
    }
    // Check installed AppStream metainfo owned by the package if present on disk.
    find_local_metainfo_id(package)
}

fn find_local_metainfo_id(package: &str) -> Option<String> {
    if !crate::catalog::valid_package_name(package) {
        return None;
    }
    let out = Command::new(crate::catalog::PACMAN)
        .args(["-Qlq", "--", package])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let path = stdout.lines().find(|line| {
        (line.starts_with("/usr/share/metainfo/") || line.starts_with("/usr/share/appdata/"))
            && (line.ends_with(".metainfo.xml") || line.ends_with(".appdata.xml"))
    })?;
    let xml = fs::read_to_string(path).ok()?;
    extract_xml_tag(&xml, "id").map(|id| id.strip_suffix(".desktop").unwrap_or(&id).to_owned())
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    let val = rest[..end].trim();
    if val.is_empty() { None } else { Some(val.to_owned()) }
}

/// Parse the JSON returned by `https://odrs.gnome.org/1.0/reviews/api/ratings`.
///
/// Combines duplicate case/suffix entries (e.g. `org.videolan.VLC` and `org.videolan.vlc.desktop`)
/// cleanly by summing their star counts, and omits any entry with zero 1–5 star ratings.
#[must_use]
pub fn parse_odrs_ratings_json(raw: &[u8]) -> OdrsRatingsIndex {
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(raw) else {
        return OdrsRatingsIndex::default();
    };
    let mut accum: HashMap<String, [u64; 5]> = HashMap::with_capacity(map.len());
    for (app_id, val) in map {
        let Some(obj) = val.as_object() else { continue };
        let stars = [
            obj.get("star1").and_then(Value::as_u64).unwrap_or(0),
            obj.get("star2").and_then(Value::as_u64).unwrap_or(0),
            obj.get("star3").and_then(Value::as_u64).unwrap_or(0),
            obj.get("star4").and_then(Value::as_u64).unwrap_or(0),
            obj.get("star5").and_then(Value::as_u64).unwrap_or(0),
        ];
        if stars.iter().sum::<u64>() == 0 {
            continue;
        }
        let key = normalize_app_id(&app_id);
        let entry = accum.entry(key).or_insert([0; 5]);
        for (dst, src) in entry.iter_mut().zip(stars) {
            *dst = dst.saturating_add(src);
        }
    }
    let mut by_norm_id = HashMap::with_capacity(accum.len());
    for (key, stars) in accum {
        let total: u64 = stars.iter().sum();
        if total == 0 {
            continue;
        }
        let weighted: u64 = stars[0] + stars[1] * 2 + stars[2] * 3 + stars[3] * 4 + stars[4] * 5;
        #[allow(clippy::cast_precision_loss)]
        let average = (weighted as f64) / (total as f64);
        by_norm_id.insert(key, AppRating { average, total, stars });
    }
    OdrsRatingsIndex { by_norm_id }
}

fn cache_dir() -> Option<PathBuf> {
    let dirs = paths::resolve().ok()?;
    let dir = dirs.cache_home.join(paths::APP_NAME);
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn ratings_cache_path() -> Option<PathBuf> {
    Some(cache_dir()?.join("odrs-ratings.json"))
}

fn media_cache_dir() -> Option<PathBuf> {
    let dir = cache_dir()?.join("store-media");
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn is_fresh(path: &Path, ttl: Duration) -> bool {
    path.metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
        .is_some_and(|age| age < ttl)
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() && fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// Load the live ODRS ratings summary using a 24-hour atomic disk cache, falling back gracefully
/// to stale cache or empty index when offline (never fabricating numbers).
#[must_use]
pub fn load_ratings_index() -> OdrsRatingsIndex {
    if let Some(cache_path) = ratings_cache_path()
        && is_fresh(&cache_path, RATINGS_CACHE_TTL)
        && let Ok(bytes) = fs::read(&cache_path)
    {
        let parsed = parse_odrs_ratings_json(&bytes);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    if let Ok(out) = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "6", "--max-time", "12", "-A", "NeoDesk-AppStore/1.0", ODRS_RATINGS_URL])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && out.status.success()
        && !out.stdout.is_empty()
    {
        let parsed = parse_odrs_ratings_json(&out.stdout);
        if !parsed.is_empty() {
            if let Some(cache_path) = ratings_cache_path() {
                write_atomic(&cache_path, &out.stdout);
            }
            return parsed;
        }
    }

    // Offline fallback: read previously cached real ODRS snapshot if present; never fabricate.
    if let Some(cache_path) = ratings_cache_path()
        && let Ok(bytes) = fs::read(&cache_path)
    {
        return parse_odrs_ratings_json(&bytes);
    }
    OdrsRatingsIndex::default()
}

/// Parse the JSON array returned by `https://odrs.gnome.org/1.0/reviews/api/fetch`.
#[must_use]
pub fn parse_odrs_reviews_json(raw: &[u8]) -> Vec<OdrsReview> {
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.into_iter().take(8) {
        let summary = item.get("summary").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let description = item.get("description").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if summary.is_empty() && description.is_empty() {
            continue;
        }
        let raw_rating = item.get("rating").and_then(Value::as_u64).unwrap_or(0);
        if raw_rating == 0 {
            continue;
        }
        let rating = u8::try_from(((raw_rating + 10) / 20).clamp(1, 5)).unwrap_or(1);
        let author = item
            .get("user_display")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Linux user")
            .to_owned();
        let date = item.get("date_created").and_then(Value::as_f64).and_then(format_unix_date).unwrap_or_default();
        let version = item.get("version").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        out.push(OdrsReview { author, rating, summary, description, date, version });
    }
    out
}

#[allow(clippy::cast_possible_truncation)]
fn format_unix_date(ts: f64) -> Option<String> {
    if !ts.is_finite() || ts <= 0.0 {
        return None;
    }
    let dt = glib::DateTime::from_unix_utc(ts as i64).ok()?;
    dt.format("%b %-d, %Y").ok().map(|s| s.to_string())
}

/// Fetch real user reviews for `app_id` from GNOME ODRS.
#[must_use]
pub fn fetch_odrs_reviews(app_id: &str) -> Vec<OdrsReview> {
    let payload = json!({
        "app_id": app_id,
        "distro": "NeoDesk OS",
        "locale": "en_US",
        "limit": 8,
        "version": "unknown",
        "user_hash": "0000000000000000000000000000000000000000",
    })
    .to_string();
    let Ok(out) = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "6",
            "--max-time",
            "10",
            "-A",
            "NeoDesk-AppStore/1.0",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-d",
            &payload,
            ODRS_FETCH_URL,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_odrs_reviews_json(&out.stdout)
}

/// Verify that a screenshot URL is HTTPS and hosted on an allowlisted Flathub CDN host.
#[must_use]
pub fn is_allowed_screenshot_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    ALLOWED_SCREENSHOT_HOSTS.iter().any(|allowed| host == *allowed)
}

/// Parsed upstream Flathub `AppStream` screenshot URLs and optional authoritative OARS/ESRB age rating.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedAppStream {
    /// Ordered `(url, caption)` pairs (default screenshot first, up to 6).
    pub screenshots: Vec<(String, String)>,
    /// Authoritative content / age rating label (`None` when upstream provides none).
    pub age_rating: Option<String>,
}

/// Parse the JSON returned by `https://flathub.org/api/v2/appstream/<app_id>`.
#[must_use]
pub fn parse_flathub_appstream(val: &Value) -> ParsedAppStream {
    let mut default_shots = Vec::new();
    let mut other_shots = Vec::new();
    let mut seen = HashSet::new();

    if let Some(shots) = val.get("screenshots").and_then(Value::as_array) {
        for shot in shots {
            let caption = shot.get("caption").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            let is_default = shot.get("default").and_then(Value::as_bool).unwrap_or(false);
            let url = pick_best_flathub_screenshot(shot);
            let Some(u) = url.filter(|u| is_allowed_screenshot_url(u)) else { continue };
            if !seen.insert(u.clone()) {
                continue;
            }
            if is_default {
                default_shots.push((u, caption));
            } else {
                other_shots.push((u, caption));
            }
        }
    }
    default_shots.extend(other_shots);
    default_shots.truncate(6);

    let age_rating = parse_flathub_age_rating(val);
    ParsedAppStream { screenshots: default_shots, age_rating }
}

fn pick_best_flathub_screenshot(shot: &Value) -> Option<String> {
    let sizes = shot.get("sizes").and_then(Value::as_array)?;
    let mut preferred: Option<(u32, String)> = None;
    let mut fallback: Option<(u32, String)> = None;
    for sz in sizes {
        let Some(src) = sz.get("src").and_then(Value::as_str).filter(|u| is_allowed_screenshot_url(u)) else {
            continue;
        };
        let width: u32 = sz
            .get("width")
            .and_then(|v| v.as_u64().map(|n| u32::try_from(n).unwrap_or(0)).or_else(|| v.as_str()?.parse().ok()))
            .unwrap_or(0);
        // Prefer ~700..=1400px wide images for crisp, fast-loading gallery cards & lightbox.
        if (600..=1600).contains(&width) && preferred.as_ref().is_none_or(|(bw, _)| width > *bw) {
            preferred = Some((width, src.to_owned()));
        }
        if fallback.as_ref().is_none_or(|(bw, _)| width > *bw) {
            fallback = Some((width, src.to_owned()));
        }
    }
    preferred.or(fallback).map(|(_, u)| u)
}

fn parse_flathub_age_rating(val: &Value) -> Option<String> {
    let details = val.get("content_rating_details")?.as_object()?;
    let locale = details.get("en_US").or_else(|| details.values().next())?.as_object()?;
    let min_age = locale.get("minimumAge").and_then(Value::as_u64);
    let age_text = locale.get("minimumAgeText").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let system = locale.get("contentRatingSystem").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    match (system, min_age, age_text) {
        (Some(sys), Some(age), Some(text)) if age > 0 => Some(format!("{sys} {age}+ · {text}")),
        (Some(sys), _, Some(text)) => Some(format!("{sys} · {text}")),
        (_, Some(age), _) if age > 0 => Some(format!("{age}+")),
        (_, _, Some(text)) => Some(text.to_owned()),
        _ => None,
    }
}

fn sanitize_cache_key(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

fn fetch_cached_screenshot(url: &str, cache_key: &str) -> Option<PathBuf> {
    if !is_allowed_screenshot_url(url) {
        return None;
    }
    let dir = media_cache_dir()?;
    let clean = sanitize_cache_key(cache_key);
    let final_path = dir.join(format!("{clean}.img"));
    if final_path.metadata().is_ok_and(|m| m.is_file() && m.len() > 128) {
        return Some(final_path);
    }
    let tmp_path = dir.join(format!("{clean}.{}.tmp", std::process::id()));
    let status = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "6",
            "--max-time",
            "12",
            "--max-filesize",
            &MAX_IMAGE_BYTES.to_string(),
            "-A",
            "NeoDesk-AppStore/1.0",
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
    if !meta.is_file() || meta.len() < 128 || meta.len() > MAX_IMAGE_BYTES {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    if fs::rename(&tmp_path, &final_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return None;
    }
    Some(final_path)
}

fn fetch_flathub_appstream(app_id: &str) -> Option<ParsedAppStream> {
    if !crate::catalog::valid_flatpak_id(app_id) {
        return None;
    }
    let url = format!("{FLATHUB_APPSTREAM_BASE}/{app_id}");
    let out = Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "6", "--max-time", "10", "-A", "NeoDesk-AppStore/1.0", &url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val: Value = serde_json::from_slice(&out.stdout).ok()?;
    Some(parse_flathub_appstream(&val))
}

/// Load real upstream screenshots, OARS content rating, ODRS rating, and ODRS reviews for `entry`.
///
/// Runs off the UI thread when opening a package detail sheet.
#[must_use]
pub fn load_storefront_media(entry: &AppEntry, ratings_index: &OdrsRatingsIndex) -> AppStorefrontMedia {
    if entry.source == PackageSource::MicrosoftStore {
        let mut media = AppStorefrontMedia { rating_source: "Microsoft Store", ..AppStorefrontMedia::default() };
        if let Some(detail) = crate::catalog::msstore::fetch_product_detail(&entry.package) {
            media.age_rating = detail.age_rating;
            if let Some(avg) = detail.card.average_rating
                && detail.rating_count > 0
            {
                media.rating = Some(AppRating { average: avg, total: detail.rating_count, stars: [0; 5] });
            }
            for (idx, url) in detail.screenshots.iter().take(6).enumerate() {
                let key = format!("ms-{}-shot-{idx}", entry.package);
                if let Some(path) = crate::catalog::msstore::fetch_cached_image(url, &key) {
                    media.screenshots.push(CachedScreenshot { path, caption: String::new() });
                }
            }
        }
        for rev in crate::catalog::msstore::fetch_product_reviews(&entry.package).into_iter().take(6) {
            media.reviews.push(OdrsReview {
                author: rev.reviewer,
                rating: rev.rating,
                summary: rev.title,
                description: rev.body,
                date: rev.date,
                version: String::new(),
            });
        }
        return media;
    }

    let Some(app_id) = resolve_appstream_id(&entry.package, entry.source) else {
        return AppStorefrontMedia { rating_source: "GNOME ODRS", ..AppStorefrontMedia::default() };
    };

    let rating = ratings_index.get_by_app_id(&app_id).cloned();
    let reviews = if rating.is_some() { fetch_odrs_reviews(&app_id) } else { Vec::new() };

    let mut screenshots = Vec::new();
    let mut age_rating = None;
    if let Some(appstream) = fetch_flathub_appstream(&app_id) {
        age_rating = appstream.age_rating;
        for (idx, (url, caption)) in appstream.screenshots.into_iter().take(5).enumerate() {
            let key = format!("fh-{app_id}-shot-{idx}");
            if let Some(path) = fetch_cached_screenshot(&url, &key) {
                screenshots.push(CachedScreenshot { path, caption });
            }
        }
    }

    AppStorefrontMedia { rating, reviews, screenshots, age_rating, rating_source: "GNOME ODRS" }
}

/// Format an integer count with thousands separators (`1327` -> `"1,327"`).
#[must_use]
pub fn format_thousands(n: u64) -> String {
    crate::catalog::msstore::format_thousands(n)
}

/// Render a 5-star glyph bar (`"★★★★☆"`) for a rating `1..=5`.
#[must_use]
pub fn stars_glyph(rating: u8) -> String {
    let filled = usize::from(rating.clamp(1, 5));
    let mut s = String::with_capacity(15);
    for _ in 0..filled {
        s.push('\u{2605}');
    }
    for _ in filled..5 {
        s.push('\u{2606}');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_odrs_ratings_merges_case_variants_and_omits_unrated() {
        let sample = br#"{
            "org.videolan.VLC": {"total": 10, "star0": 0, "star1": 1, "star2": 0, "star3": 1, "star4": 2, "star5": 6},
            "org.videolan.vlc.desktop": {"total": 2, "star0": 0, "star1": 0, "star2": 0, "star3": 0, "star4": 0, "star5": 2},
            "org.example.Unrated": {"total": 0, "star0": 3, "star1": 0, "star2": 0, "star3": 0, "star4": 0, "star5": 0}
        }"#;
        let idx = parse_odrs_ratings_json(sample);
        assert_eq!(idx.len(), 1);
        let vlc = idx.get_by_app_id("org.videolan.VLC").expect("vlc rating");
        assert_eq!(vlc.total, 12);
        assert_eq!(vlc.stars, [1, 0, 1, 2, 8]);
        assert!((vlc.average - (52.0 / 12.0)).abs() < 1e-6);
        assert!(idx.get_by_app_id("org.example.Unrated").is_none());
    }

    #[test]
    fn parses_odrs_reviews_and_skips_empty_or_zero_rated() {
        let sample = br#"[
            {
                "app_id": "org.videolan.vlc",
                "date_created": 1700000000.0,
                "description": "Plays every format cleanly.",
                "rating": 100,
                "summary": "Rock solid",
                "user_display": "Alex",
                "version": "3.0.21"
            },
            {
                "app_id": "org.videolan.vlc",
                "date_created": 1700000000.0,
                "description": "",
                "rating": 80,
                "summary": "",
                "user_display": "Empty"
            },
            {
                "app_id": "org.videolan.vlc",
                "date_created": 1700000000.0,
                "description": "Unrated comment",
                "rating": 0,
                "summary": "Zero",
                "user_display": "Zero"
            }
        ]"#;
        let reviews = parse_odrs_reviews_json(sample);
        assert_eq!(reviews.len(), 1);
        assert_eq!(reviews[0].author, "Alex");
        assert_eq!(reviews[0].rating, 5);
        assert_eq!(reviews[0].summary, "Rock solid");
        assert_eq!(reviews[0].version, "3.0.21");
        assert_ne!(reviews[0].date, "");
    }

    #[test]
    fn parses_flathub_appstream_screenshots_and_oars_content_rating() {
        let val = json!({
            "screenshots": [
                {
                    "caption": "Second view",
                    "sizes": [
                        {"width": "800", "height": "600", "src": "https://dl.flathub.org/media/app/s2.png"},
                        {"width": "1200", "height": "900", "src": "https://evil.example/bad.png"}
                    ]
                },
                {
                    "default": true,
                    "caption": "Main window",
                    "sizes": [
                        {"width": "224", "height": "154", "src": "https://dl.flathub.org/media/app/s1_small.png"},
                        {"width": "1000", "height": "690", "src": "https://dl.flathub.org/media/app/s1_orig.png"}
                    ]
                }
            ],
            "content_rating_details": {
                "en_US": {
                    "minimumAge": 3,
                    "minimumAgeText": "Early Childhood",
                    "contentRatingSystem": "ESRB"
                }
            }
        });
        let parsed = parse_flathub_appstream(&val);
        assert_eq!(parsed.screenshots.len(), 2);
        // Default screenshot is ordered first and picks the 1000px image over 224px.
        assert_eq!(parsed.screenshots[0].0, "https://dl.flathub.org/media/app/s1_orig.png");
        assert_eq!(parsed.screenshots[0].1, "Main window");
        assert_eq!(parsed.screenshots[1].0, "https://dl.flathub.org/media/app/s2.png");
        assert_eq!(parsed.age_rating.as_deref(), Some("ESRB 3+ · Early Childhood"));
    }

    #[test]
    fn allows_only_flathub_https_screenshot_hosts() {
        assert!(is_allowed_screenshot_url("https://dl.flathub.org/media/a.png"));
        assert!(is_allowed_screenshot_url("https://cdn.flathub.org/media/a.png"));
        assert!(!is_allowed_screenshot_url("http://dl.flathub.org/media/a.png"));
        assert!(!is_allowed_screenshot_url("https://evil.example/a.png"));
        assert_eq!(stars_glyph(4), "★★★★☆");
    }
}
