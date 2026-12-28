// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Unified PC & Console game library parser (Steam multi-drive, Heroic Epic/GOG/Amazon, Lutris,
//! Bottles, itch.io, standalone Windows games, and native Console ROMs) and `NeoDesk Game Mode`
//! capability detector.
//!
//! Zero polling daemons (`0.00%` idle CPU): consumers run these pure parsers on demand or via `inotify`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::prefix::kernel_has_ntsync;

/// Sysfs path indicating Linux `sched_ext` BPF scheduler support.
pub const SCHED_EXT_SYSFS: &str = "/sys/kernel/sched_ext";

/// Launcher source for an indexed game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameStore {
    /// Valve Steam (`steamapps/appmanifest_<appid>.acf`).
    Steam,
    /// Epic Games Store (managed natively by NeoDesk or discovered from Legendary).
    Epic,
    /// GOG (managed natively by NeoDesk or discovered from GOG manifests).
    Gog,
    /// Amazon Games (managed natively by NeoDesk or discovered from Nile).
    Amazon,
    /// Heroic Games Launcher legacy library (Epic / GOG / Amazon).
    Heroic,
    /// Imported Lutris YAML library (launched natively by NeoDesk without external Lutris).
    Lutris,
    /// Bottles external programs (`bottle.yml`).
    Bottles,
    /// itch.io local game installation.
    Itch,
    /// Minecraft Java / modpack instance managed by Prism Launcher.
    Minecraft,
    /// Native Linux game managed by NeoDesk.
    Linux,
    /// Native Console ROM managed by NeoDesk.
    Rom,
    /// Standalone Windows game or storefront client managed natively by NeoDesk.
    Standalone,
}

impl GameStore {
    /// Human-readable source label shown in NeoDesk Games UI.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::Epic => "Epic Games",
            Self::Gog => "GOG",
            Self::Amazon => "Amazon Games",
            Self::Heroic => "Epic / GOG",
            Self::Lutris => "Imported PC Game",
            Self::Bottles => "Imported Windows App",
            Self::Itch => "itch.io",
            Self::Minecraft => "Minecraft (Prism)",
            Self::Linux => "Native Linux",
            Self::Rom => "Console ROM",
            Self::Standalone => "NeoDesk PC",
        }
    }
}

/// One installed game discovered on the system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledGame {
    /// Store identifier (e.g. Steam numeric `AppID` `"1245620"`).
    pub id: String,
    /// Human game title.
    pub name: String,
    /// Store origin.
    pub store: GameStore,
    /// Relative or absolute installation folder or ROM path.
    pub install_dir: PathBuf,
    /// Installed size on disk in bytes (0 if unknown).
    pub size_bytes: u64,
    /// Launch argv used to start the game cleanly.
    pub launch_argv: Vec<String>,
    /// Optional local cover art or banner image path.
    #[serde(default)]
    pub cover_path: Option<PathBuf>,
    /// NeoDesk managed `app_id` when configurable directly in NeoDesk's per-game settings sheet.
    #[serde(default)]
    pub app_id: Option<String>,
    /// Whether the user starred this game as a favorite.
    #[serde(default)]
    pub favorite: bool,
    /// Accumulated recorded play time in seconds.
    #[serde(default)]
    pub playtime_secs: u64,
}

bitflags::bitflags! {
    /// Host hardware & kernel capabilities detected for `NeoDesk Game Mode`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct GameModeCapabilities: u32 {
        /// Host kernel exposes `/dev/ntsync`.
        const NTSYNC = 1 << 0;
        /// Host kernel exposes `/sys/kernel/sched_ext`.
        const SCHED_EXT = 1 << 1;
        /// `scx_lavd` binary is installed and available for `neodesk-helper`.
        const SCX_LAVD = 1 << 2;
        /// `gamescope` microcompositor is installed.
        const GAMESCOPE = 1 << 3;
        /// `mangohud` telemetry overlay is installed.
        const MANGOHUD = 1 << 4;
    }
}

impl GameModeCapabilities {
    /// Probe the current Linux host without spawning any processes.
    #[must_use]
    pub fn detect() -> Self {
        let mut caps = Self::empty();
        if kernel_has_ntsync() {
            caps |= Self::NTSYNC;
        }
        if Path::new(SCHED_EXT_SYSFS).exists() {
            caps |= Self::SCHED_EXT;
        }
        if binary_in_path("scx_lavd") {
            caps |= Self::SCX_LAVD;
        }
        if binary_in_path("gamescope") {
            caps |= Self::GAMESCOPE;
        }
        if binary_in_path("mangohud") {
            caps |= Self::MANGOHUD;
        }
        caps
    }
}

fn binary_in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join(name);
            candidate.is_file()
        })
    })
}

/// Parse a Valve VDF/ACF flat key-value manifest (`steamapps/appmanifest_<id>.acf`).
#[must_use]
pub fn parse_steam_acf(content: &str, steamapps_dir: &Path) -> Option<InstalledGame> {
    let mut kv = BTreeMap::new();
    for line in content.lines() {
        let mut parts = Vec::new();
        let mut in_quote = false;
        let mut escaped = false;
        let mut current = String::new();
        for ch in line.chars() {
            if escaped {
                current.push(ch);
                escaped = false;
            } else if ch == '\\' && in_quote {
                escaped = true;
            } else if ch == '"' {
                if in_quote {
                    parts.push(std::mem::take(&mut current));
                }
                in_quote = !in_quote;
            } else if in_quote {
                current.push(ch);
            }
        }
        if parts.len() == 2 {
            kv.insert(parts[0].to_ascii_lowercase(), parts[1].clone());
        }
    }
    let appid = kv.get("appid")?.trim().to_owned();
    let name = kv.get("name")?.trim().to_owned();
    if appid.is_empty() || name.is_empty() {
        return None;
    }
    // StateFlags bit 2 (4) means fully installed; skip half-downloaded or uninstalled manifests when present.
    if let Some(flags) = kv.get("stateflags").and_then(|s| s.parse::<u32>().ok())
        && (flags & 4) == 0
    {
        return None;
    }
    let install_rel = kv.get("installdir").map_or_default(String::as_str);
    let size_bytes = kv.get("sizeondisk").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let cover_path = find_steam_cover_art(steamapps_dir, &appid);
    Some(InstalledGame {
        launch_argv: vec!["steam".to_owned(), format!("steam://rungameid/{appid}")],
        id: appid,
        name,
        store: GameStore::Steam,
        install_dir: steamapps_dir.join("common").join(install_rel),
        size_bytes,
        cover_path,
        app_id: None,
        favorite: false,
        playtime_secs: 0,
    })
}

fn find_steam_cover_art(steamapps_dir: &Path, appid: &str) -> Option<PathBuf> {
    let steam_root = steamapps_dir.parent()?;
    let cache = steam_root.join("appcache/librarycache");
    for rel in [
        format!("{appid}_library_600x900.jpg"),
        format!("{appid}_header.jpg"),
        format!("{appid}/library_600x900.jpg"),
        format!("{appid}/header.jpg"),
    ] {
        let candidate = cache.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Scan a Steam `steamapps/` directory for all installed `appmanifest_*.acf` titles.
#[must_use]
pub fn scan_steamapps_dir(steamapps_dir: &Path) -> Vec<InstalledGame> {
    let Ok(entries) = fs::read_dir(steamapps_dir) else {
        return Vec::new();
    };
    let mut games = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.starts_with("appmanifest_") || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("acf")) {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path)
            && let Some(game) = parse_steam_acf(&raw, steamapps_dir)
        {
            games.push(game);
        }
    }
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

/// Parse Heroic Games Launcher's `installed.json` across Legendary (Epic map), GOG (`{"installed": [...]}`),
/// and Nile (Amazon array) formats into [`InstalledGame`] rows.
#[must_use]
pub fn parse_heroic_installed_json(content: &str) -> Vec<InstalledGame> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let mut games = Vec::new();

    if let Some(obj) = val.as_object() {
        // GOG format: {"installed": [{"appName": "...", "install_path": "...", ...}]}
        if let Some(arr) = obj.get("installed").and_then(serde_json::Value::as_array) {
            for entry in arr {
                if let Some(game) = parse_heroic_array_entry(entry) {
                    games.push(game);
                }
            }
        } else {
            // Legendary (Epic) format: {"AppName": {"title": "...", "install_path": "..."}}
            for (app_name, entry) in obj {
                let Some(title) = entry.get("title").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let install_path = entry.get("install_path").and_then(serde_json::Value::as_str).unwrap_or_default();
                let size_bytes = entry.get("install_size").and_then(serde_json::Value::as_u64).unwrap_or(0);
                games.push(InstalledGame {
                    id: app_name.clone(),
                    name: title.to_owned(),
                    store: GameStore::Epic,
                    install_dir: PathBuf::from(install_path),
                    size_bytes,
                    launch_argv: vec!["neodesk-compat".to_owned(), install_path.to_owned()],
                    cover_path: None,
                    app_id: None,
                    favorite: false,
                    playtime_secs: 0,
                });
            }
        }
    } else if let Some(arr) = val.as_array() {
        // Nile (Amazon Prime Gaming) format: [{"id": "...", "path": "...", "size": ...}]
        for entry in arr {
            if let Some(game) = parse_heroic_array_entry(entry) {
                games.push(game);
            }
        }
    }

    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

fn parse_heroic_array_entry(entry: &serde_json::Value) -> Option<InstalledGame> {
    let id = entry.get("appName").or_else(|| entry.get("id")).and_then(serde_json::Value::as_str)?.trim().to_owned();
    if id.is_empty() {
        return None;
    }
    let install_path =
        entry.get("install_path").or_else(|| entry.get("path")).and_then(serde_json::Value::as_str).unwrap_or_default();
    let title = entry
        .get("title")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| Path::new(install_path).file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .unwrap_or_else(|| id.clone());
    let size_bytes =
        entry.get("install_size").or_else(|| entry.get("size")).and_then(serde_json::Value::as_u64).unwrap_or(0);
    Some(InstalledGame {
        launch_argv: vec!["neodesk-compat".to_owned(), install_path.to_owned()],
        id,
        name: title,
        store: GameStore::Gog,
        install_dir: PathBuf::from(install_path),
        size_bytes,
        cover_path: None,
        app_id: None,
        favorite: false,
        playtime_secs: 0,
    })
}

/// Parse legacy Lutris per-game YAML configs (`$XDG_CONFIG_HOME/lutris/games/*.yml`) without
/// invoking external `lutris` — launching the game's actual executable natively through NeoDesk.
#[must_use]
pub fn scan_lutris_games_dir(games_dir: &Path) -> Vec<InstalledGame> {
    let Ok(entries) = fs::read_dir(games_dir) else {
        return Vec::new();
    };
    let mut games = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml")) {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let mut slug = String::new();
        let mut name = String::new();
        let mut dir = String::new();
        let mut exe = String::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("game_slug:") {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut slug);
            } else if let Some(val) = trimmed.strip_prefix("name:")
                && name.is_empty()
            {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut name);
            } else if let Some(val) = trimmed.strip_prefix("exe:")
                && exe.is_empty()
            {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut exe);
            } else if let Some(val) = trimmed.strip_prefix("working_dir:").or_else(|| trimmed.strip_prefix("prefix:"))
                && dir.is_empty()
            {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut dir);
            }
        }
        if slug.is_empty()
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            stem.rsplit_once('-').map_or(stem, |(prefix, _)| prefix).clone_into(&mut slug);
        }
        if slug.is_empty() {
            continue;
        }
        if name.is_empty() {
            name = slug.replace('-', " ");
        }
        let target_exe = if exe.is_empty() {
            PathBuf::from(&dir)
        } else {
            let p = PathBuf::from(&exe);
            if p.is_absolute() || dir.is_empty() { p } else { PathBuf::from(&dir).join(p) }
        };
        games.push(InstalledGame {
            launch_argv: vec!["neodesk-compat".to_owned(), target_exe.to_string_lossy().into_owned()],
            id: slug,
            name,
            store: GameStore::Lutris,
            install_dir: target_exe,
            size_bytes: 0,
            cover_path: None,
            app_id: None,
            favorite: false,
            playtime_secs: 0,
        });
    }
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

/// Scan Bottles (`bottle.yml`) external program definitions into unified [`InstalledGame`] rows.
#[must_use]
pub fn scan_bottles_dir(bottles_root: &Path, use_flatpak: bool) -> Vec<InstalledGame> {
    let Ok(entries) = fs::read_dir(bottles_root) else {
        return Vec::new();
    };
    let mut games = Vec::new();
    for entry in entries.flatten() {
        let bottle_dir = entry.path();
        if !bottle_dir.is_dir() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(bottle_dir.join("bottle.yml")) else {
            continue;
        };
        let bottle_name = entry.file_name().to_string_lossy().into_owned();
        let mut in_ext = false;
        let mut current_name = String::new();
        let mut current_path = String::new();
        for line in raw.lines() {
            if !line.starts_with(' ') && !line.starts_with('\t') {
                if !current_name.is_empty() {
                    push_bottle_program(&mut games, &bottle_name, &current_name, &current_path, use_flatpak);
                    current_name.clear();
                    current_path.clear();
                }
                in_ext = line.trim_start().starts_with("External_Programs:");
                continue;
            }
            if !in_ext {
                continue;
            }
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("name:") {
                if !current_name.is_empty() {
                    push_bottle_program(&mut games, &bottle_name, &current_name, &current_path, use_flatpak);
                    current_path.clear();
                }
                val.trim().trim_matches(['"', '\'']).clone_into(&mut current_name);
            } else if let Some(val) = trimmed.strip_prefix("path:") {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut current_path);
            }
        }
        if !current_name.is_empty() {
            push_bottle_program(&mut games, &bottle_name, &current_name, &current_path, use_flatpak);
        }
    }
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

fn push_bottle_program(
    games: &mut Vec<InstalledGame>,
    bottle_name: &str,
    prog_name: &str,
    prog_path: &str,
    use_flatpak: bool,
) {
    let launch_argv = if use_flatpak {
        vec![
            "flatpak".to_owned(),
            "run".to_owned(),
            "--command=bottles-cli".to_owned(),
            "com.usebottles.bottles".to_owned(),
            "run".to_owned(),
            "-b".to_owned(),
            bottle_name.to_owned(),
            "-p".to_owned(),
            prog_name.to_owned(),
        ]
    } else {
        vec![
            "bottles-cli".to_owned(),
            "run".to_owned(),
            "-b".to_owned(),
            bottle_name.to_owned(),
            "-p".to_owned(),
            prog_name.to_owned(),
        ]
    };
    games.push(InstalledGame {
        id: format!("{bottle_name}:{prog_name}"),
        name: prog_name.to_owned(),
        store: GameStore::Bottles,
        install_dir: PathBuf::from(prog_path),
        size_bytes: 0,
        launch_argv,
        cover_path: None,
        app_id: None,
        favorite: false,
        playtime_secs: 0,
    });
}

/// User-configured folders scanned on demand for Console ROMs and local PC games
/// (`$XDG_CONFIG_HOME/neodesk/game-folders.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameFoldersConfig {
    /// Additional directories scanned for Console ROMs and local game libraries.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
}

/// Load user-configured game/ROM scan folders from `$XDG_CONFIG_HOME/neodesk/game-folders.toml`.
#[must_use]
pub fn load_game_scan_folders(config_home: &Path) -> Vec<PathBuf> {
    let path = config_home.join("neodesk/game-folders.toml");
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str::<GameFoldersConfig>(&raw).ok())
        .map_or_default(|c| c.folders)
}

/// Persist user-configured game/ROM scan folders to `$XDG_CONFIG_HOME/neodesk/game-folders.toml`.
///
/// # Errors
/// Returns an `io::Error` if writing the configuration file fails.
pub fn save_game_scan_folders(config_home: &Path, folders: &[PathBuf]) -> std::io::Result<()> {
    let dir = config_home.join("neodesk");
    fs::create_dir_all(&dir)?;
    let cfg = GameFoldersConfig { folders: folders.to_vec() };
    let serialized = toml::to_string_pretty(&cfg).map_err(|err| std::io::Error::other(err.to_string()))?;
    fs::write(dir.join("game-folders.toml"), serialized)
}

/// Bounded scan of a user-selected directory for Console ROM files (depth-capped to avoid walking huge drives).
#[must_use]
pub fn scan_rom_directory(root: &Path, max_depth: usize, max_results: usize) -> Vec<InstalledGame> {
    let mut found = Vec::new();
    scan_rom_dir_recursive(root, 0, max_depth, max_results, &mut found);
    found.sort_by_key(|g| g.name.to_lowercase());
    found
}

fn scan_rom_dir_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    max_results: usize,
    out: &mut Vec<InstalledGame>,
) {
    if depth > max_depth || out.len() >= max_results {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max_results {
            break;
        }
        let path = entry.path();
        if path.is_dir() {
            if depth < max_depth {
                scan_rom_dir_recursive(&path, depth + 1, max_depth, max_results, out);
            }
            continue;
        }
        if let Some(rom_info) = crate::rom::inspect_rom_path(&path) {
            out.push(InstalledGame {
                id: rom_info.rom_id,
                name: format!("{} ({})", rom_info.display_name, rom_info.system_name),
                store: GameStore::Rom,
                install_dir: path.clone(),
                size_bytes: fs::metadata(&path).map_or(0, |m| m.len()),
                launch_argv: vec!["neodesk-compat".to_owned(), path.to_string_lossy().into_owned()],
                cover_path: None,
                app_id: None,
                favorite: false,
                playtime_secs: 0,
            });
        }
    }
}

/// Parse Steam's `steamapps/libraryfolders.vdf` to discover all configured game library roots
/// across primary, secondary NVMe/SATA, and external storage drives.
#[must_use]
pub fn parse_steam_library_folders(content: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for line in content.lines() {
        let mut parts = Vec::new();
        let mut in_quote = false;
        let mut escaped = false;
        let mut current = String::new();
        for ch in line.chars() {
            if escaped {
                current.push(ch);
                escaped = false;
            } else if ch == '\\' && in_quote {
                escaped = true;
            } else if ch == '"' {
                if in_quote {
                    parts.push(std::mem::take(&mut current));
                }
                in_quote = !in_quote;
            } else if in_quote {
                current.push(ch);
            }
        }
        if parts.len() == 2 && parts[0].eq_ignore_ascii_case("path") {
            let trimmed = parts[1].trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed).join("steamapps");
                if !dirs.contains(&candidate) {
                    dirs.push(candidate);
                }
            }
        }
    }
    dirs
}

/// Scan the primary `steamapps/` folder PLUS every secondary drive listed in `libraryfolders.vdf`,
/// deduplicating by Steam `AppID`.
#[must_use]
pub fn scan_all_steam_libraries(primary_steamapps: &Path) -> Vec<InstalledGame> {
    let mut folders = vec![primary_steamapps.to_path_buf()];
    if let Ok(vdf) = fs::read_to_string(primary_steamapps.join("libraryfolders.vdf")) {
        for extra in parse_steam_library_folders(&vdf) {
            if !folders.contains(&extra) {
                folders.push(extra);
            }
        }
    }
    let mut by_id: BTreeMap<String, InstalledGame> = BTreeMap::new();
    for folder in folders {
        for game in scan_steamapps_dir(&folder) {
            by_id.entry(game.id.clone()).or_insert(game);
        }
    }
    let mut games: Vec<InstalledGame> = by_id.into_values().collect();
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

/// Scan a Prism Launcher data root (e.g. `~/.local/share/PrismLauncher` or its Flatpak data dir)
/// for installed Minecraft instances (`instances/*/instance.cfg`) so each instance appears
/// directly in NeoDesk Games with 1-click `--launch`, custom icon art, and recorded playtime.
#[must_use]
pub fn scan_prism_instances_dir(prism_root: &Path, is_flatpak: bool) -> Vec<InstalledGame> {
    let instances_dir = prism_root.join("instances");
    let Ok(entries) = fs::read_dir(&instances_dir) else {
        return Vec::new();
    };
    let icons_dir = prism_root.join("icons");
    let mut games = Vec::new();

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(folder_id) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if folder_id.starts_with('.') || folder_id.starts_with('_') {
            continue;
        }
        let cfg_path = dir.join("instance.cfg");
        let Ok(raw) = fs::read_to_string(&cfg_path) else {
            continue;
        };

        let mut display_name: Option<String> = None;
        let mut icon_key: Option<String> = None;
        let mut playtime_secs: u64 = 0;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                continue;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                continue;
            };
            let k = key.trim();
            let v = val.trim();
            match k {
                "name" if !v.is_empty() => display_name = Some(v.to_owned()),
                "iconKey" if !v.is_empty() => icon_key = Some(v.to_owned()),
                "totalTimePlayed" => {
                    if let Ok(secs) = v.parse::<u64>() {
                        playtime_secs = secs;
                    }
                }
                _ => {}
            }
        }

        let cover_path = icon_key.as_deref().and_then(|key| {
            for base in [&icons_dir, &dir] {
                for ext in ["png", "svg", "webp", "jpg", "jpeg"] {
                    let candidate = base.join(format!("{key}.{ext}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            None
        });

        let launch_argv = if is_flatpak {
            vec![
                "flatpak".to_owned(),
                "run".to_owned(),
                "org.prismlauncher.PrismLauncher".to_owned(),
                "--launch".to_owned(),
                folder_id.to_owned(),
            ]
        } else {
            vec!["prismlauncher".to_owned(), "--launch".to_owned(), folder_id.to_owned()]
        };

        games.push(InstalledGame {
            id: format!("prism:{folder_id}"),
            name: display_name.unwrap_or_else(|| folder_id.to_owned()),
            store: GameStore::Minecraft,
            install_dir: dir,
            size_bytes: 0,
            launch_argv,
            cover_path,
            app_id: None,
            favorite: false,
            playtime_secs,
        });
    }

    games.sort_by_key(|g| g.name.to_lowercase());
    games
}

/// Detect whether a Wayland window's `app_id` / `WM_CLASS` represents an active PC or Console game
/// (triggering automatic `NeoDesk Game Mode` entry on focus and restoration on exit).
#[must_use]
pub fn is_game_window_class(app_id: &str) -> bool {
    let lower = app_id.to_ascii_lowercase();
    lower.starts_with("steam_app_")
        || lower == "gamescope"
        || lower.starts_with("umu-")
        || matches!(
            lower.as_str(),
            "retroarch"
                | "dolphin-emu"
                | "pcsx2"
                | "pcsx2-qt"
                | "rpcs3"
                | "cemu"
                | "duckstation"
                | "duckstation-qt"
                | "ppsspp"
                | "ppssppsdl"
                | "ppssppqt"
                | "mgba-qt"
                | "melonds"
                | "flycast"
                | "azahar"
                | "citra-qt"
                | "ryujinx"
                | "ares"
                | "mednafen"
                | "mame"
                | "xemu"
                | "xenia"
                | "scummvm"
                | "starcitizen"
                | "battle.net"
                | "eadesktop"
                | "upc"
                | "hoyoplay"
        )
        || lower.contains("prismlauncher")
        || lower.contains("retroarch")
        || lower.contains("dolphin-emu")
        || lower.contains("pcsx2")
        || lower.contains("rpcs3")
        || Path::new(&lower).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_acf_and_skips_uninstalled_entries() {
        let installed_acf = r#"
"AppState"
{
    "appid"     "1245620"
    "name"      "ELDEN RING"
    "StateFlags" "4"
    "installdir" "ELDEN RING"
    "SizeOnDisk" "68452311040"
}
"#;
        let game = parse_steam_acf(installed_acf, Path::new("/games/steamapps")).expect("installed game");
        assert_eq!(game.id, "1245620");
        assert_eq!(game.name, "ELDEN RING");
        assert_eq!(game.store, GameStore::Steam);
        assert_eq!(game.size_bytes, 68_452_311_040);
        assert_eq!(game.install_dir, PathBuf::from("/games/steamapps/common/ELDEN RING"));
        assert_eq!(game.launch_argv, vec!["steam", "steam://rungameid/1245620"]);

        let downloading_acf = r#"
"AppState"
{
    "appid" "999"
    "name" "Incomplete"
    "StateFlags" "1026"
}
"#;
        assert!(parse_steam_acf(downloading_acf, Path::new("/games/steamapps")).is_none());
    }

    #[test]
    fn parses_heroic_epic_gog_and_nile_formats_and_detects_game_window_classes() {
        let epic_json = r#"{
            "Sugar": {
                "title": "Rocket League",
                "install_path": "/games/Heroic/RocketLeague",
                "install_size": 25000000000
            }
        }"#;
        let epic = parse_heroic_installed_json(epic_json);
        assert_eq!(epic.len(), 1);
        assert_eq!(epic[0].name, "Rocket League");
        assert_eq!(epic[0].store, GameStore::Epic);

        let gog_json = r#"{
            "installed": [
                {"appName": "1207658924", "title": "Cyberpunk 2077", "install_path": "/games/GOG/CP2077"}
            ]
        }"#;
        let gog = parse_heroic_installed_json(gog_json);
        assert_eq!(gog.len(), 1);
        assert_eq!(gog[0].name, "Cyberpunk 2077");
        assert_eq!(gog[0].store, GameStore::Gog);

        assert!(is_game_window_class("steam_app_1245620"));
        assert!(is_game_window_class("gamescope"));
        assert!(is_game_window_class("Cyberpunk2077.exe"));
        assert!(is_game_window_class("retroarch"));
        assert!(is_game_window_class("pcsx2-qt"));
        assert!(is_game_window_class("rpcs3"));
        assert!(is_game_window_class("org.prismlauncher.PrismLauncher"));
        assert!(!is_game_window_class("org.neodesk.FileExplorer"));
    }

    #[test]
    fn scans_lutris_and_bottles_libraries() {
        let td = tempfile::tempdir().expect("tempdir");
        let lutris_dir = td.path().join("lutris");
        fs::create_dir_all(&lutris_dir).expect("mkdir");
        fs::write(
            lutris_dir.join("diablo-iv-12345.yml"),
            "game_slug: diablo-iv\nname: Diablo IV\ngame:\n  prefix: /games/diablo\n",
        )
        .expect("write yml");
        let lutris_games = scan_lutris_games_dir(&lutris_dir);
        assert_eq!(lutris_games.len(), 1);
        assert_eq!(lutris_games[0].name, "Diablo IV");
        assert_eq!(lutris_games[0].store, GameStore::Lutris);

        let bottle = td.path().join("bottles/Gaming");
        fs::create_dir_all(&bottle).expect("mkdir bottle");
        fs::write(
            bottle.join("bottle.yml"),
            "Name: Gaming\nExternal_Programs:\n  abc:\n    name: Hollow Knight\n    path: /games/hk.exe\n",
        )
        .expect("write bottle");
        let bottle_games = scan_bottles_dir(&td.path().join("bottles"), false);
        assert_eq!(bottle_games.len(), 1);
        assert_eq!(bottle_games[0].name, "Hollow Knight");
        assert_eq!(bottle_games[0].store, GameStore::Bottles);
    }

    #[test]
    fn discovers_steam_games_across_multiple_drives_via_libraryfolders_vdf() {
        let td = tempfile::tempdir().expect("tempdir");
        let primary = td.path().join("primary/steamapps");
        let secondary = td.path().join("nvme-games");
        let secondary_apps = secondary.join("steamapps");
        fs::create_dir_all(&primary).expect("mkdir primary");
        fs::create_dir_all(&secondary_apps).expect("mkdir secondary");

        let vdf = format!(
            "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\" \"{}\"\n  }}\n  \"1\"\n  {{\n    \"path\" \"{}\"\n  }}\n}}\n",
            td.path().join("primary").display(),
            secondary.display()
        );
        fs::write(primary.join("libraryfolders.vdf"), vdf).expect("write vdf");
        fs::write(
            primary.join("appmanifest_100.acf"),
            "\"AppState\"\n{\n  \"appid\" \"100\"\n  \"name\" \"Primary Game\"\n  \"StateFlags\" \"4\"\n  \"installdir\" \"Primary\"\n}\n",
        )
        .expect("write primary acf");
        fs::write(
            secondary_apps.join("appmanifest_200.acf"),
            "\"AppState\"\n{\n  \"appid\" \"200\"\n  \"name\" \"NVMe Drive Game\"\n  \"StateFlags\" \"4\"\n  \"installdir\" \"NVMe\"\n}\n",
        )
        .expect("write secondary acf");

        let games = scan_all_steam_libraries(&primary);
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].name, "NVMe Drive Game");
        assert_eq!(games[1].name, "Primary Game");
    }

    #[test]
    fn scans_prism_launcher_minecraft_instances_and_icons() {
        let td = tempfile::tempdir().expect("tempdir");
        let prism = td.path().join("PrismLauncher");
        let inst = prism.join("instances/NeoDeskSurvival");
        let icons = prism.join("icons");
        fs::create_dir_all(&inst).expect("mkdir inst");
        fs::create_dir_all(&icons).expect("mkdir icons");
        fs::create_dir_all(prism.join("instances/_MMC_TEMP")).expect("mkdir temp");
        fs::write(icons.join("grass_custom.png"), b"\x89PNG\r\n\x1a\n").expect("write icon");
        fs::write(
            inst.join("instance.cfg"),
            "[General]\nname=NeoDesk Survival 1.21\niconKey=grass_custom\ntotalTimePlayed=5400\n",
        )
        .expect("write cfg");

        let native = scan_prism_instances_dir(&prism, false);
        assert_eq!(native.len(), 1);
        assert_eq!(native[0].id, "prism:NeoDeskSurvival");
        assert_eq!(native[0].name, "NeoDesk Survival 1.21");
        assert_eq!(native[0].store, GameStore::Minecraft);
        assert_eq!(native[0].playtime_secs, 5400);
        assert_eq!(native[0].cover_path, Some(icons.join("grass_custom.png")));
        assert_eq!(native[0].launch_argv, vec!["prismlauncher", "--launch", "NeoDeskSurvival"]);

        let flatpak = scan_prism_instances_dir(&prism, true);
        assert_eq!(
            flatpak[0].launch_argv,
            vec!["flatpak", "run", "org.prismlauncher.PrismLauncher", "--launch", "NeoDeskSurvival"]
        );
    }

    #[test]
    fn covers_game_store_labels_capabilities_and_heroic_store_formats() {
        for store in [
            GameStore::Steam,
            GameStore::Epic,
            GameStore::Gog,
            GameStore::Amazon,
            GameStore::Heroic,
            GameStore::Lutris,
            GameStore::Bottles,
            GameStore::Itch,
            GameStore::Minecraft,
            GameStore::Linux,
            GameStore::Rom,
            GameStore::Standalone,
        ] {
            assert_ne!(store.label(), "");
        }
        let _caps = GameModeCapabilities::detect();

        // Legendary (Epic map), GOG (installed array), Nile (Amazon top-level array), and malformed JSON.
        let epic = parse_heroic_installed_json(
            r#"{"Fortnite":{"title":"Fortnite","install_path":"/games/Fortnite","install_size":42000}}"#,
        );
        assert_eq!(epic.len(), 1);
        assert_eq!(epic[0].store, GameStore::Epic);

        let gog = parse_heroic_installed_json(
            r#"{"installed":[{"appName":"1207658924","title":"Cyberpunk 2077","install_path":"/games/CP77","install_size":70000}]}"#,
        );
        assert_eq!(gog.len(), 1);
        assert_eq!(gog[0].name, "Cyberpunk 2077");

        let nile = parse_heroic_installed_json(r#"[{"id":"amzn-1","path":"/games/IndieGem","size":1024}]"#);
        assert_eq!(nile.len(), 1);
        assert_eq!(nile[0].name, "IndieGem");

        assert_eq!(parse_heroic_installed_json("not-json"), Vec::new());

        // Steam cover art detection & StateFlags uninstalled skip.
        let td = tempfile::tempdir().expect("tempdir");
        let steamapps = td.path().join("steamapps");
        let cache = td.path().join("appcache/librarycache");
        fs::create_dir_all(&steamapps).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("570_library_600x900.jpg"), b"jpg").unwrap();
        let acf = "\"AppState\"\n{\n  \"appid\" \"570\"\n  \"name\" \"Dota 2\"\n  \"StateFlags\" \"4\"\n  \"installdir\" \"dota 2 beta\"\n  \"SizeOnDisk\" \"50000\"\n}\n";
        let g = parse_steam_acf(acf, &steamapps).expect("dota2");
        assert!(g.cover_path.is_some());
        let uninstalled = "\"AppState\"\n{\n  \"appid\" \"570\"\n  \"name\" \"Dota 2\"\n  \"StateFlags\" \"2\"\n}\n";
        assert!(parse_steam_acf(uninstalled, &steamapps).is_none());
    }

    #[test]
    fn steam_acf_escapes_cover_fallbacks_and_directory_edge_cases() {
        assert!(binary_in_path("sh"));
        assert!(!binary_in_path("neodesk_nonexistent_bin_probe"));

        let td = tempfile::tempdir().expect("tempdir");
        let steamapps = td.path().join("steamapps");
        let nested_cover = td.path().join("appcache/librarycache/420");
        fs::create_dir_all(&steamapps).expect("mkdir steamapps");
        fs::create_dir_all(&nested_cover).expect("mkdir cover");
        fs::write(nested_cover.join("header.jpg"), b"jpg").expect("write cover");

        let escaped_acf = "\"AppState\"\n{\n  \"appid\" \"420\"\n  \"name\" \"Half-Life \\\"2\\\" \\\\ Ep\"\n}\n";
        let parsed = parse_steam_acf(escaped_acf, &steamapps).expect("escaped acf");
        assert_eq!(parsed.name, "Half-Life \"2\" \\ Ep");
        assert_eq!(parsed.size_bytes, 0);
        assert_eq!(parsed.cover_path, Some(nested_cover.join("header.jpg")));

        assert!(parse_steam_acf("\"appid\" \"\"\n\"name\" \"EmptyId\"\n", &steamapps).is_none());
        assert!(parse_steam_acf("\"appid\" \"1\"\n\"name\" \"   \"\n", &steamapps).is_none());
        assert!(parse_steam_acf("\"name\" \"NoId\"\n", &steamapps).is_none());
        assert!(parse_steam_acf("\"appid\" \"1\"\n", &steamapps).is_none());
        assert!(find_steam_cover_art(Path::new("/"), "420").is_none());
        assert!(find_steam_cover_art(&steamapps, "99999").is_none());

        assert_eq!(scan_steamapps_dir(&td.path().join("missing")), Vec::new());
        fs::write(steamapps.join("notes.txt"), "ignore").expect("write txt");
        fs::write(steamapps.join("appmanifest_5.bak"), "ignore").expect("write bak");
        fs::create_dir_all(steamapps.join("appmanifest_6.acf")).expect("mkdir fake acf");
        fs::write(steamapps.join("appmanifest_7.acf"), "\"appid\" \"7\"\n\"name\" \"Pending\"\n\"StateFlags\" \"2\"\n")
            .expect("write pending");
        fs::write(steamapps.join("appmanifest_420.acf"), escaped_acf).expect("write valid");
        let found = scan_steamapps_dir(&steamapps);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "420");
    }

    #[test]
    fn steam_library_folders_escapes_dedup_and_missing_vdf() {
        let vdf = "\"libraryfolders\"\n{\n  \"0\"\n  {\n    \"path\" \"/mnt/games\\\\disk1\"\n  }\n  \"1\"\n  {\n    \"path\" \"/mnt/games\\\\disk1\"\n  }\n  \"2\"\n  {\n    \"path\" \"   \"\n  }\n}\n";
        let libs = parse_steam_library_folders(vdf);
        assert_eq!(libs, vec![PathBuf::from("/mnt/games\\disk1/steamapps")]);

        let td = tempfile::tempdir().expect("tempdir");
        let primary = td.path().join("primary/steamapps");
        let mirror = td.path().join("mirror/steamapps");
        fs::create_dir_all(&primary).expect("mkdir primary");
        fs::create_dir_all(&mirror).expect("mkdir mirror");
        let acf_primary = "\"appid\" \"10\"\n\"name\" \"Alpha\"\n\"StateFlags\" \"4\"\n";
        let acf_mirror = "\"appid\" \"10\"\n\"name\" \"Alpha Duplicate\"\n\"StateFlags\" \"4\"\n";
        fs::write(primary.join("appmanifest_10.acf"), acf_primary).expect("write primary");
        fs::write(mirror.join("appmanifest_10.acf"), acf_mirror).expect("write mirror");

        // Without libraryfolders.vdf only primary is scanned.
        let single = scan_all_steam_libraries(&primary);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].name, "Alpha");

        // With libraryfolders.vdf pointing to mirror, duplicate AppID stays deduplicated.
        let vdf_text = format!("\"0\" {{\n  \"path\" \"{}\"\n}}\n", td.path().join("mirror").display());
        fs::write(primary.join("libraryfolders.vdf"), vdf_text).expect("write vdf");
        let deduped = scan_all_steam_libraries(&primary);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].name, "Alpha");
    }

    #[test]
    fn heroic_json_edge_cases_and_fallback_titles() {
        assert_eq!(parse_heroic_installed_json("42"), Vec::new());
        assert_eq!(parse_heroic_installed_json("null"), Vec::new());

        let epic_partial = r#"{
            "NoTitle": {"install_path": "/games/ignored"},
            "HasTitle": {"title": "Control"}
        }"#;
        let epic = parse_heroic_installed_json(epic_partial);
        assert_eq!(epic.len(), 1);
        assert_eq!(epic[0].name, "Control");
        assert_eq!(epic[0].size_bytes, 0);

        let gog_edge = r#"{
            "installed": [
                {"title": "MissingId"},
                {"appName": "   ", "title": "BlankId"},
                {"appName": "id-only", "title": "  ", "install_path": ""},
                {"appName": "dir-name", "title": "", "install_path": "/games/Witcher3"}
            ]
        }"#;
        let gog = parse_heroic_installed_json(gog_edge);
        assert_eq!(gog.len(), 2);
        assert_eq!(gog[0].name, "id-only");
        assert_eq!(gog[1].name, "Witcher3");

        let nile_edge = r#"[{}, {"id": "   "}, {"id": "amzn-ok", "title": "Mini Motorways", "path": "/games/mm"}]"#;
        let nile = parse_heroic_installed_json(nile_edge);
        assert_eq!(nile.len(), 1);
        assert_eq!(nile[0].name, "Mini Motorways");
    }

    #[test]
    fn lutris_scan_handles_exe_paths_stem_fallbacks_and_invalid_entries() {
        let td = tempfile::tempdir().expect("tempdir");
        assert_eq!(scan_lutris_games_dir(&td.path().join("missing")), Vec::new());

        let dir = td.path().join("lutris");
        fs::create_dir_all(dir.join("broken.yml")).expect("mkdir broken");
        fs::write(dir.join("readme.txt"), "skip").expect("write txt");
        fs::write(dir.join("-.yml"), "game:\n  exe: none.exe\n").expect("write empty slug");
        fs::write(dir.join("quake.yaml"), "game:\n  working_dir: /games/quake\n  exe: bin/quake.exe\n")
            .expect("write yaml");
        fs::write(dir.join("doom-eternal-999.yml"), "game:\n  prefix: /games/pfx\n  exe: /opt/doom/doom.exe\n")
            .expect("write abs exe");
        fs::write(dir.join("celeste-1.yml"), "game:\n  exe: celeste.exe\n").expect("write rel exe");

        let games = scan_lutris_games_dir(&dir);
        assert_eq!(games.len(), 3);
        assert_eq!(games[0].id, "celeste");
        assert_eq!(games[0].install_dir, PathBuf::from("celeste.exe"));
        assert_eq!(games[1].id, "doom-eternal");
        assert_eq!(games[1].name, "doom eternal");
        assert_eq!(games[1].install_dir, PathBuf::from("/opt/doom/doom.exe"));
        assert_eq!(games[2].id, "quake");
        assert_eq!(games[2].name, "quake");
        assert_eq!(games[2].install_dir, PathBuf::from("/games/quake/bin/quake.exe"));
    }

    #[test]
    fn bottles_scan_handles_multiple_programs_section_flush_and_flatpak() {
        let td = tempfile::tempdir().expect("tempdir");
        assert_eq!(scan_bottles_dir(&td.path().join("missing"), false), Vec::new());

        let root = td.path().join("bottles");
        let empty_bottle = root.join("Empty");
        let arcade_bottle = root.join("Arcade");
        fs::create_dir_all(&empty_bottle).expect("mkdir empty");
        fs::create_dir_all(&arcade_bottle).expect("mkdir arcade");
        fs::write(root.join("stray.txt"), "skip").expect("write stray");
        fs::write(
            arcade_bottle.join("bottle.yml"),
            "Name: Arcade\nExternal_Programs:\n  p1:\n    name: Celeste\n    path: /games/celeste.exe\n  p2:\n    name: Hades\n    path: /games/hades.exe\nParameters:\n  dxvk: true\n",
        )
        .expect("write bottle.yml");

        let native = scan_bottles_dir(&root, false);
        assert_eq!(native.len(), 2);
        assert_eq!(native[0].name, "Celeste");
        assert_eq!(native[0].launch_argv, vec!["bottles-cli", "run", "-b", "Arcade", "-p", "Celeste"]);
        assert_eq!(native[1].name, "Hades");

        let flatpak = scan_bottles_dir(&root, true);
        assert_eq!(flatpak.len(), 2);
        assert_eq!(
            flatpak[0].launch_argv,
            vec![
                "flatpak",
                "run",
                "--command=bottles-cli",
                "com.usebottles.bottles",
                "run",
                "-b",
                "Arcade",
                "-p",
                "Celeste",
            ]
        );
    }

    #[test]
    fn game_scan_folders_roundtrip_and_rom_directory_scanning() {
        let td = tempfile::tempdir().expect("tempdir");
        let cfg_home = td.path().join("config");
        assert_eq!(load_game_scan_folders(&cfg_home), Vec::<PathBuf>::new());

        fs::create_dir_all(cfg_home.join("neodesk")).expect("mkdir neodesk");
        fs::write(cfg_home.join("neodesk/game-folders.toml"), "not = [valid").expect("write corrupt");
        assert_eq!(load_game_scan_folders(&cfg_home), Vec::<PathBuf>::new());

        let wanted = vec![td.path().join("roms"), td.path().join("extra")];
        save_game_scan_folders(&cfg_home, &wanted).expect("save folders");
        assert_eq!(load_game_scan_folders(&cfg_home), wanted);

        assert_eq!(scan_rom_directory(&td.path().join("missing"), 2, 10), Vec::new());
        let rom_root = td.path().join("collection");
        let nested = rom_root.join("handheld");
        let deep = nested.join("too_deep");
        fs::create_dir_all(&deep).expect("mkdir deep");
        fs::write(rom_root.join("Super_Mario.nes"), b"NES\x1a\x02\x01").expect("write nes");
        fs::write(rom_root.join("README.md"), b"# Notes").expect("write md");
        fs::write(rom_root.join("notes.txt"), b"plain text").expect("write txt");
        fs::write(nested.join("Metroid.gba"), [0_u8; 8]).expect("write gba");
        fs::write(nested.join("Chrono.sfc"), [0_u8; 8]).expect("write sfc");
        fs::write(deep.join("Hidden.nes"), b"NES\x1a\x02\x01").expect("write deep nes");

        let depth_one = scan_rom_directory(&rom_root, 1, 10);
        assert_eq!(depth_one.len(), 3);
        assert!(depth_one.iter().all(|g| g.store == GameStore::Rom));
        assert!(depth_one.iter().all(|g| !g.name.contains("Hidden")));

        let capped = scan_rom_directory(&rom_root, 2, 2);
        assert_eq!(capped.len(), 2);
        assert_eq!(scan_rom_directory(&rom_root, 2, 0), Vec::new());
        let mut guard_out = Vec::new();
        scan_rom_dir_recursive(&rom_root, 3, 2, 10, &mut guard_out);
        assert_eq!(guard_out, Vec::new());
    }

    #[test]
    fn prism_instances_edge_cases_and_game_window_classes() {
        let td = tempfile::tempdir().expect("tempdir");
        assert_eq!(scan_prism_instances_dir(&td.path().join("missing"), false), Vec::new());

        let prism = td.path().join("PrismLauncher");
        let instances = prism.join("instances");
        let minimal = instances.join("MinimalPack");
        let no_icon = instances.join("NoIconPack");
        fs::create_dir_all(&minimal).expect("mkdir minimal");
        fs::create_dir_all(&no_icon).expect("mkdir no_icon");
        fs::create_dir_all(instances.join(".hidden")).expect("mkdir hidden");
        fs::create_dir_all(instances.join("NoCfgDir")).expect("mkdir nocfg");
        fs::write(instances.join("stray.txt"), "skip").expect("write stray");
        fs::write(minimal.join("local_badge.svg"), "<svg/>").expect("write svg");
        fs::write(
            minimal.join("instance.cfg"),
            "# comment\n\n[General]\nmalformed_line\nname=\niconKey=local_badge\ntotalTimePlayed=bad\nother=1\n",
        )
        .expect("write minimal cfg");
        fs::write(no_icon.join("instance.cfg"), "name=No Icon\niconKey=missing_icon\n").expect("write no_icon cfg");

        let found = scan_prism_instances_dir(&prism, false);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "MinimalPack");
        assert_eq!(found[0].playtime_secs, 0);
        assert_eq!(found[0].cover_path, Some(minimal.join("local_badge.svg")));
        assert_eq!(found[1].name, "No Icon");
        assert!(found[1].cover_path.is_none());

        for class_name in [
            "umu-default",
            "dolphin-emu",
            "cemu",
            "duckstation-qt",
            "ppsspp",
            "mgba-qt",
            "melonds",
            "flycast",
            "azahar",
            "ryujinx",
            "ares",
            "mednafen",
            "mame",
            "xemu",
            "xenia",
            "scummvm",
            "starcitizen",
            "battle.net",
            "eadesktop",
            "upc",
            "hoyoplay",
            "org.libretro.RetroArch",
            "org.DolphinEmu.dolphin-emu",
            "net.pcsx2.PCSX2",
            "net.rpcs3.RPCS3",
        ] {
            assert!(is_game_window_class(class_name), "expected game class: {class_name}");
        }
    }
}
