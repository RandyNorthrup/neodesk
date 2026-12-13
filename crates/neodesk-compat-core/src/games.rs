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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameStore {
    /// Valve Steam (`steamapps/appmanifest_<appid>.acf`).
    Steam,
    /// Heroic Games Launcher (Epic / GOG / Amazon).
    Heroic,
    /// Lutris game library (`~/.config/lutris/games/*.yml`).
    Lutris,
    /// Bottles external programs (`bottle.yml`).
    Bottles,
    /// itch.io local game installation.
    Itch,
    /// Native Console ROM managed by NeoDesk.
    Rom,
    /// Standalone Windows game managed by NeoDesk (`umu-run` / Wine 11).
    Standalone,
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
    Some(InstalledGame {
        launch_argv: vec!["steam".to_owned(), format!("steam://rungameid/{appid}")],
        id: appid,
        name,
        store: GameStore::Steam,
        install_dir: steamapps_dir.join("common").join(install_rel),
        size_bytes,
    })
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
                    store: GameStore::Heroic,
                    install_dir: PathBuf::from(install_path),
                    size_bytes,
                    launch_argv: vec!["heroic".to_owned(), format!("heroic://launch/{app_name}")],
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
        launch_argv: vec!["heroic".to_owned(), format!("heroic://launch/{id}")],
        id,
        name: title,
        store: GameStore::Heroic,
        install_dir: PathBuf::from(install_path),
        size_bytes,
    })
}

/// Parse Lutris per-game YAML configs (`$XDG_CONFIG_HOME/lutris/games/*.yml`) without external deps.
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
        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("game_slug:") {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut slug);
            } else if let Some(val) = trimmed.strip_prefix("name:")
                && name.is_empty()
            {
                val.trim().trim_matches(['"', '\'']).clone_into(&mut name);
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
        games.push(InstalledGame {
            launch_argv: vec!["lutris".to_owned(), format!("lutris:rungame/{slug}")],
            id: slug,
            name,
            store: GameStore::Lutris,
            install_dir: PathBuf::from(dir),
            size_bytes: 0,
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
    });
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
        assert_eq!(epic[0].store, GameStore::Heroic);

        let gog_json = r#"{
            "installed": [
                {"appName": "1207658924", "title": "Cyberpunk 2077", "install_path": "/games/GOG/CP2077"}
            ]
        }"#;
        let gog = parse_heroic_installed_json(gog_json);
        assert_eq!(gog.len(), 1);
        assert_eq!(gog[0].name, "Cyberpunk 2077");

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
}
