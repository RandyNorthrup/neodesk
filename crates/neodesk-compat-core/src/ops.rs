// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Zero-GTK pure-Rust headless operations for `neodesk compat` (`--caps`, `--inspect`, `--list`, `--games`).
//!
//! Shared between the lightweight `neodesk` CLI (~8 ms cold start, zero GTK linkage) and the
//! frosted-glass GTK 4 `neodesk-compat` GUI window so there is one canonical implementation.

use std::fs;
use std::path::{Path, PathBuf};

use neodesk_core::paths::XdgDirs;

use crate::games::{GameModeCapabilities, InstalledGame, parse_heroic_installed_json, scan_steamapps_dir};
use crate::lnk;
use crate::pe::{self, Architecture, ExtractedIcon, Subsystem};
use crate::prefix::{AppManifest, load_manifest, prefixes_root, sanitize_app_id};

/// Result of inspecting a Windows binary (`.exe`/`.dll`) or shortcut (`.lnk`) before installing.
#[derive(Debug, Clone)]
pub struct FileInspection {
    /// Original file path on disk.
    pub source_path: PathBuf,
    /// Suggested human-readable display name.
    pub suggested_name: String,
    /// Suggested sanitized lowercase `app_id`.
    pub suggested_id: String,
    /// Detected architecture (`None` for `.lnk` or `.msi` without PE header).
    pub arch: Option<Architecture>,
    /// Detected subsystem (`None` for non-PE files).
    pub subsystem: Option<Subsystem>,
    /// Extracted PNG or `.ico` icon bytes if embedded in the PE binary.
    pub icon: Option<ExtractedIcon>,
    /// Optional target path parsed from a `.lnk` Shell Link.
    pub link_target: Option<String>,
}

/// Inspect a local `.exe`, `.dll`, `.msi`, or `.lnk` file safely without executing it.
///
/// # Errors
/// Returns a human-readable error if the file cannot be read or is unrecognized.
pub fn inspect_file(path: &Path) -> Result<FileInspection, String> {
    let bytes = fs::read(path).map_err(|err| format!("could not read {}: {err}", path.display()))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Windows App");
    let suggested_name = stem.replace(['_', '-'], " ");
    let suggested_id = sanitize_app_id(stem);

    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        let parsed = lnk::parse(&bytes).map_err(|err| err.to_string())?;
        let display = parsed.description.filter(|s| !s.trim().is_empty()).unwrap_or(suggested_name);
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_id: sanitize_app_id(&display),
            suggested_name: display,
            arch: None,
            subsystem: None,
            icon: None,
            link_target: parsed.target_path,
        });
    }

    if let Ok(info) = pe::inspect(&bytes) {
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name,
            suggested_id,
            arch: Some(info.arch),
            subsystem: Some(info.subsystem),
            icon: info.best_icon,
            link_target: None,
        });
    }

    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi")) {
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name,
            suggested_id,
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
        });
    }

    Err(format!("unsupported Windows file format: {}", path.display()))
}

/// List every installed Windows application managed inside `$XDG_DATA_HOME/neodesk/compat/windows`.
#[must_use]
pub fn list_installed_apps(dirs: &XdgDirs) -> Vec<AppManifest> {
    let root = prefixes_root(dirs);
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut apps = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && let Ok(manifest) = load_manifest(&path)
        {
            apps.push(manifest);
        }
    }
    apps.sort_by_key(|m| m.name.to_lowercase());
    apps
}

/// Discover installed Steam and Heroic games under standard XDG directories without polling.
#[must_use]
pub fn discover_games(dirs: &XdgDirs) -> Vec<InstalledGame> {
    let mut games = Vec::new();
    for steamapps in
        [dirs.data_home.join("Steam").join("steamapps"), dirs.home.join(".steam").join("steam").join("steamapps")]
    {
        if steamapps.is_dir() {
            games.extend(scan_steamapps_dir(&steamapps));
            break;
        }
    }
    for heroic_json in [
        dirs.config_home.join("heroic").join("legendaryConfig").join("legendary").join("installed.json"),
        dirs.config_home.join("heroic").join("gog_store").join("installed.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&heroic_json) {
            games.extend(parse_heroic_installed_json(&raw));
        }
    }
    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// Format host `GameModeCapabilities` as concise human badges for UI & CLI output.
#[must_use]
pub fn capability_badges(caps: GameModeCapabilities) -> Vec<&'static str> {
    let mut out = Vec::new();
    if caps.contains(GameModeCapabilities::NTSYNC) {
        out.push("Kernel ntsync");
    } else {
        out.push("fsync fallback");
    }
    if caps.contains(GameModeCapabilities::SCHED_EXT) {
        out.push(if caps.contains(GameModeCapabilities::SCX_LAVD) {
            "sched_ext (scx_lavd ready)"
        } else {
            "sched_ext kernel"
        });
    }
    if caps.contains(GameModeCapabilities::GAMESCOPE) {
        out.push("gamescope");
    }
    if caps.contains(GameModeCapabilities::MANGOHUD) {
        out.push("MangoHud");
    }
    out
}

/// Serialize a [`FileInspection`] to clean JSON for `neodesk compat --inspect <file>`.
#[must_use]
pub fn inspection_to_json(info: &FileInspection) -> serde_json::Value {
    serde_json::json!({
        "path": info.source_path,
        "name": info.suggested_name,
        "app_id": info.suggested_id,
        "arch": info.arch.map(|a| format!("{a:?}")),
        "subsystem": info.subsystem.map(|s| format!("{s:?}")),
        "has_icon": info.icon.is_some(),
        "link_target": info.link_target,
    })
}
