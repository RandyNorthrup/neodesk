// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Zero-GTK pure-Rust headless operations for `neodesk compat` (`--caps`, `--inspect`, `--list`,
//! `--games`, `--systems`, `--firmware`).
//!
//! Shared between the lightweight `neodesk` CLI (~8 ms cold start, zero GTK linkage), NeoDesk
//! Settings, and the frosted-glass GTK 4 `neodesk-compat` GUI window so there is one canonical
//! implementation.

use std::fs;
use std::path::{Path, PathBuf};

use neodesk_core::paths::{self, XdgDirs};

use crate::android::{self, AndroidPackageInfo};
use crate::clickonce;
use crate::games::{
    GameModeCapabilities, GameStore, InstalledGame, load_game_scan_folders, parse_heroic_installed_json,
    scan_all_steam_libraries, scan_bottles_dir, scan_lutris_games_dir, scan_prism_instances_dir, scan_rom_directory,
};
use crate::lnk;
use crate::pe::{
    self, AntiCheatAdvisory, Architecture, BinaryKind, ExtractedIcon, InstallerFramework, RuntimePlan, Subsystem,
    VersionInfo,
};
use crate::prefix::{AppManifest, WindowsEngine, load_manifest, prefixes_root, sanitize_app_id};
use crate::recipes::{self, AppRecipe};
use crate::rom::{self, RomInspection, RomSettings};

/// Result of inspecting a Windows binary (`.exe`/`.dll`/`.msi`), shortcut (`.lnk`), or native Console ROM.
#[derive(Debug, Clone)]
pub struct FileInspection {
    /// Original file path on disk.
    pub source_path: PathBuf,
    /// Suggested human-readable display name (preferring embedded `ProductName` or ROM title).
    pub suggested_name: String,
    /// Suggested sanitized lowercase `app_id` / `rom_id`.
    pub suggested_id: String,
    /// Detected architecture (`None` for `.lnk`, `.msi`, or console ROMs).
    pub arch: Option<Architecture>,
    /// Detected subsystem (`None` for non-PE files).
    pub subsystem: Option<Subsystem>,
    /// Extracted PNG or `.ico` icon bytes if embedded in the PE binary.
    pub icon: Option<ExtractedIcon>,
    /// Optional target path parsed from a `.lnk` Shell Link.
    pub link_target: Option<String>,
    /// Optional command-line arguments parsed from a `.lnk` Shell Link.
    pub link_args: Option<String>,
    /// Optional working directory parsed from a `.lnk` Shell Link.
    pub link_working_dir: Option<String>,
    /// Automatically matched zero-VM compatibility recipe, if recognized.
    pub recipe: Option<&'static AppRecipe>,
    /// Embedded `VS_VERSION_INFO` or `.msi` product/company/version metadata.
    pub version: VersionInfo,
    /// Classification as installer vs portable app vs DLL (for Windows files).
    pub binary_kind: Option<BinaryKind>,
    /// Lowercase DLL imports extracted from PE Import & Delay-Import tables.
    pub imported_dlls: Vec<String>,
    /// Whether this binary uses the .NET / CLR runtime.
    pub is_dotnet: bool,
    /// Synthesized zero-configuration Windows runtime plan.
    pub runtime_plan: Option<RuntimePlan>,
    /// Honest anti-cheat advisory when a known anti-cheat module is detected.
    pub anti_cheat: Option<AntiCheatAdvisory>,
    /// Populated when the inspected file is a native Console ROM / disc image.
    pub rom: Option<RomInspection>,
    /// Populated when the inspected file is a mobile/Android package (`.apk`, `.xapk`, `.apkm`, `.apks`).
    pub android: Option<AndroidPackageInfo>,
}

/// Inspect a local Windows file (`.exe`, `.dll`, `.msi`, `.lnk`) or Console ROM safely without executing it.
///
/// Uses memory-bounded header/section reads so inspecting multi-gigabyte installers or optical
/// console ISOs stays fast and low-memory.
///
/// # Errors
/// Returns a human-readable error if the file cannot be read or is unrecognized.
#[allow(clippy::too_many_lines)] // dispatches four file formats cleanly in one entry point
pub fn inspect_file(path: &Path) -> Result<FileInspection, String> {
    if !path.exists() {
        return Err(format!("file not found: {}", path.display()));
    }
    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Application");
    let stem_name = stem.replace(['_', '-'], " ");

    // 1. Windows Shell Link (.lnk)
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        let bytes = fs::read(path).map_err(|err| format!("could not read {}: {err}", path.display()))?;
        let parsed = lnk::parse(&bytes).map_err(|err| err.to_string())?;
        let display = parsed.description.filter(|s| !s.trim().is_empty()).unwrap_or(stem_name);
        let recipe = recipes::match_recipe(file_name)
            .or_else(|| recipes::match_recipe(&display))
            .or_else(|| parsed.target_path.as_deref().and_then(recipes::match_recipe));
        let runtime_plan = Some(pe::synthesize_runtime_plan(None, recipe, file_name));
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_id: sanitize_app_id(&display),
            suggested_name: display,
            arch: None,
            subsystem: None,
            icon: None,
            link_target: parsed.target_path,
            link_args: parsed.arguments,
            link_working_dir: parsed.working_dir,
            recipe,
            version: VersionInfo::default(),
            binary_kind: Some(BinaryKind::PortableApp),
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan,
            anti_cheat: None,
            rom: None,
            android: None,
        });
    }

    // 1b. Android package (.apk / .xapk / .apkm / .apks)
    if android::is_android_package(path) {
        let pkg = android::inspect_package(path)?;
        let suggested_name = pkg.app_name.clone();
        let suggested_id = sanitize_app_id(&pkg.package_name);
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name,
            suggested_id,
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe: None,
            version: VersionInfo {
                product_name: Some(pkg.app_name.clone()),
                file_version: pkg.version_name.clone(),
                ..VersionInfo::default()
            },
            binary_kind: None,
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan: None,
            anti_cheat: None,
            rom: None,
            android: Some(pkg),
        });
    }

    // 1c. Microsoft ClickOnce Deployment Manifest (.application) or Shortcut (.appref-ms)
    if clickonce::is_clickonce_file(path) {
        let bytes = fs::read(path).map_err(|err| format!("could not read {}: {err}", path.display()))?;
        let (display, version_str, publisher, url) =
            if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("appref-ms")) {
                let url = clickonce::parse_appref_ms(&bytes).unwrap_or_default();
                (stem_name.clone(), String::new(), String::new(), url)
            } else if let Ok(dep) = clickonce::parse_deployment_manifest(&bytes, None, &stem_name) {
                (dep.name, dep.version, dep.publisher, dep.deployment_url)
            } else {
                (stem_name.clone(), String::new(), String::new(), String::new())
            };
        let recipe = recipes::match_recipe(file_name)
            .or_else(|| recipes::match_recipe(&display))
            .or_else(|| recipes::match_recipe(&url));
        let mut plan = pe::synthesize_runtime_plan(None, recipe, &display);
        if !plan.runtime_verbs.iter().any(|v| v == "dotnet48") {
            plan.runtime_verbs.push("dotnet48".to_owned());
        }
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_id: sanitize_app_id(&display),
            suggested_name: display.clone(),
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe,
            version: VersionInfo {
                product_name: Some(display),
                company_name: (!publisher.is_empty()).then_some(publisher),
                file_version: (!version_str.is_empty()).then_some(version_str),
                ..VersionInfo::default()
            },
            binary_kind: Some(BinaryKind::Installer(InstallerFramework::ClickOnce)),
            imported_dlls: Vec::new(),
            is_dotnet: true,
            runtime_plan: Some(plan),
            anti_cheat: None,
            rom: None,
            android: None,
        });
    }

    // 2. Windows PE32 / PE32+ (.exe / .dll) — bounded memory read safe on 4+ GiB installers!
    if let Ok(info) = pe::inspect_path(path) {
        let mut meta_text = info.version.searchable_text();
        let clickonce_url = fs::metadata(path)
            .ok()
            .filter(|m| m.len() <= 16 * 1024 * 1024)
            .and_then(|_| fs::read(path).ok())
            .and_then(|bytes| clickonce::extract_bootstrapper_application_url(&bytes));
        if let Some(ref url) = clickonce_url {
            meta_text.push(' ');
            meta_text.push_str(url);
        }
        let recipe = recipes::match_recipe(file_name)
            .or_else(|| recipes::match_recipe(&meta_text))
            .or_else(|| recipes::match_recipe(&stem_name));
        let suggested_name = if let Some(r) = recipe
            && clickonce_url.is_some()
        {
            r.display_name.to_owned()
        } else {
            info.version.best_display_name().map(str::to_owned).unwrap_or(stem_name)
        };
        let suggested_id = sanitize_app_id(&suggested_name);
        let mut plan = pe::synthesize_runtime_plan(Some(&info), recipe, file_name);
        if clickonce_url.is_some() && !plan.runtime_verbs.iter().any(|v| v == "dotnet48") {
            plan.runtime_verbs.push("dotnet48".to_owned());
        }
        let runtime_plan = Some(plan);
        let anti_cheat = pe::detect_anti_cheat(&info.imported_dlls, &info.version, path);
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name,
            suggested_id,
            arch: Some(info.arch),
            subsystem: Some(info.subsystem),
            icon: info.best_icon,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe,
            version: info.version,
            binary_kind: if clickonce_url.is_some() {
                Some(BinaryKind::Installer(InstallerFramework::ClickOnce))
            } else {
                Some(info.binary_kind)
            },
            imported_dlls: info.imported_dlls,
            is_dotnet: info.is_dotnet || clickonce_url.is_some(),
            runtime_plan,
            anti_cheat,
            rom: None,
            android: None,
        });
    }

    // 3. Windows Installer (.msi)
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi")) {
        let mut head = vec![0_u8; 2 * 1024 * 1024];
        let version = fs::File::open(path)
            .and_then(|mut f| {
                use std::io::Read as _;
                let n = f.read(&mut head)?;
                head.truncate(n);
                Ok(head)
            })
            .ok()
            .and_then(|buf| pe::inspect_msi(&buf))
            .unwrap_or_default();
        let meta_text = version.searchable_text();
        let recipe = recipes::match_recipe(file_name)
            .or_else(|| recipes::match_recipe(&meta_text))
            .or_else(|| recipes::match_recipe(&stem_name));
        let suggested_name = version.best_display_name().map(str::to_owned).unwrap_or(stem_name);
        let suggested_id = sanitize_app_id(&suggested_name);
        let runtime_plan = Some(pe::synthesize_runtime_plan(None, recipe, file_name));
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name,
            suggested_id,
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe,
            version,
            binary_kind: Some(BinaryKind::Installer(InstallerFramework::Msi)),
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan,
            anti_cheat: None,
            rom: None,
            android: None,
        });
    }

    // 3a. Windows 11 MSIX / APPX package (.msix / .appx / .msixbundle / .appxbundle)
    if path.extension().is_some_and(|e| {
        e.eq_ignore_ascii_case("msix")
            || e.eq_ignore_ascii_case("appx")
            || e.eq_ignore_ascii_case("msixbundle")
            || e.eq_ignore_ascii_case("appxbundle")
    }) {
        let recipe = recipes::match_recipe(file_name).or_else(|| recipes::match_recipe(&stem_name));
        let suggested_id = sanitize_app_id(&stem_name);
        let runtime_plan = Some(pe::synthesize_runtime_plan(None, recipe, file_name));
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name: stem_name,
            suggested_id,
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe,
            version: VersionInfo::default(),
            binary_kind: Some(BinaryKind::Installer(InstallerFramework::Msix)),
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan,
            anti_cheat: None,
            rom: None,
            android: None,
        });
    }

    // 3b. Windows batch scripts (.bat / .cmd) -> run transparently via cmd.exe /c
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd")) {
        let recipe = recipes::match_recipe(file_name).or_else(|| recipes::match_recipe(&stem_name));
        let runtime_plan = Some(pe::synthesize_runtime_plan(None, recipe, file_name));
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_id: sanitize_app_id(&stem_name),
            suggested_name: stem_name,
            arch: None,
            subsystem: Some(Subsystem::Console),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe,
            version: VersionInfo::default(),
            binary_kind: Some(BinaryKind::PortableApp),
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan,
            anti_cheat: None,
            rom: None,
            android: None,
        });
    }

    // 4. Native Console ROM / Disc Image (all 43 systems!)
    if let Some(rom_info) = rom::inspect_rom_path(path) {
        return Ok(FileInspection {
            source_path: path.to_path_buf(),
            suggested_name: rom_info.display_name.clone(),
            suggested_id: rom_info.rom_id.clone(),
            arch: None,
            subsystem: Some(Subsystem::Gui),
            icon: None,
            link_target: None,
            link_args: None,
            link_working_dir: None,
            recipe: None,
            version: VersionInfo::default(),
            binary_kind: None,
            imported_dlls: Vec::new(),
            is_dotnet: false,
            runtime_plan: None,
            anti_cheat: None,
            rom: Some(rom_info),
            android: None,
        });
    }

    Err(format!("unsupported application or ROM file format: {}", path.display()))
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

fn discover_prism_games(dirs: &XdgDirs) -> Vec<InstalledGame> {
    let mut found = Vec::new();
    let mut seen_prism = std::collections::HashSet::new();
    for (prism_root, is_flatpak) in [
        (dirs.data_home.join("PrismLauncher"), false),
        (dirs.home.join(".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher"), true),
    ] {
        for mc in scan_prism_instances_dir(&prism_root, is_flatpak) {
            if seen_prism.insert(mc.id.clone()) {
                found.push(mc);
            }
        }
    }
    found
}

/// Discover installed games across Steam (multi-drive), Epic / GOG / Amazon store manifests,
/// Prism Launcher Minecraft instances, standalone NeoDesk PC/Linux games, imported legacy configs,
/// configured scan folders, and Console ROMs — all runnable natively through NeoDesk without
/// external Lutris/Heroic apps.
#[must_use]
pub fn discover_games(dirs: &XdgDirs) -> Vec<InstalledGame> {
    let mut games = Vec::new();

    // Steam (primary + all secondary NVMe/SATA drives via libraryfolders.vdf)
    for steamapps in
        [dirs.data_home.join("Steam").join("steamapps"), dirs.home.join(".steam").join("steam").join("steamapps")]
    {
        if steamapps.is_dir() {
            games.extend(scan_all_steam_libraries(&steamapps));
            break;
        }
    }

    // Native Epic (Legendary), GOG, and Amazon (Nile) manifests (including migrated configs)
    let flatpak_heroic = dirs.home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic");
    for store_json in [
        dirs.config_home.join("legendary/installed.json"),
        dirs.config_home.join("nile/installed.json"),
        dirs.config_home.join("heroic/legendaryConfig/legendary/installed.json"),
        dirs.config_home.join("heroic/gog_store/installed.json"),
        dirs.config_home.join("heroic/nile_config/nile/installed.json"),
        flatpak_heroic.join("legendaryConfig/legendary/installed.json"),
        flatpak_heroic.join("gog_store/installed.json"),
        flatpak_heroic.join("nile_config/nile/installed.json"),
    ] {
        if let Ok(raw) = fs::read_to_string(&store_json) {
            games.extend(parse_heroic_installed_json(&raw));
        }
    }

    // Legacy Lutris configs (launched directly via neodesk-compat — zero external lutris binary)
    games.extend(scan_lutris_games_dir(&dirs.config_home.join("lutris/games")));
    games.extend(scan_lutris_games_dir(&dirs.home.join(".var/app/net.lutris.Lutris/config/lutris/games")));

    // Legacy Bottles configs
    games.extend(scan_bottles_dir(&dirs.data_home.join("bottles/bottles"), false));
    games.extend(scan_bottles_dir(&dirs.home.join(".var/app/com.usebottles.bottles/data/bottles/bottles"), true));

    // Prism Launcher Minecraft instances (native + Flatpak, deduplicated by instance ID)
    games.extend(discover_prism_games(dirs));

    // NeoDesk native managed PC & Linux games
    for app in list_installed_apps(dirs) {
        if app.is_game || app.is_native_linux || app.engine == WindowsEngine::GeProton {
            let store = if app.is_native_linux {
                GameStore::Linux
            } else {
                match app.source.as_deref() {
                    Some("epic") => GameStore::Epic,
                    Some("gog") => GameStore::Gog,
                    Some("amazon") => GameStore::Amazon,
                    Some("itch") => GameStore::Itch,
                    _ => GameStore::Standalone,
                }
            };
            let cover = app.cover_path.clone().or_else(|| app.icon_path.clone());
            games.push(InstalledGame {
                id: app.app_id.clone(),
                name: app.name,
                store,
                install_dir: PathBuf::from(&app.executable),
                size_bytes: 0,
                launch_argv: vec!["neodesk-compat".to_owned(), "--launch".to_owned(), app.app_id.clone()],
                cover_path: cover,
                app_id: Some(app.app_id),
                favorite: app.favorite,
                playtime_secs: app.playtime_secs,
            });
        }
    }

    // Native Console ROMs remembered by NeoDesk
    let mut seen_roms = std::collections::HashSet::new();
    let roms_root = dirs.data_home.join(paths::APP_NAME).join(rom::ROMS_SUBDIR);
    if let Ok(entries) = fs::read_dir(roms_root) {
        for entry in entries.flatten() {
            let settings_path = entry.path().join("settings.toml");
            if let Ok(raw) = fs::read_to_string(&settings_path)
                && let Ok(settings) = toml::from_str::<RomSettings>(&raw)
                && settings.rom_path.is_file()
            {
                let spec = rom::system_spec(settings.system);
                seen_roms.insert(settings.rom_path.clone());
                games.push(InstalledGame {
                    id: settings.rom_id,
                    name: format!("{} ({})", settings.display_name, spec.name),
                    store: GameStore::Rom,
                    install_dir: settings.rom_path.clone(),
                    size_bytes: fs::metadata(&settings.rom_path).map_or(0, |m| m.len()),
                    launch_argv: vec!["neodesk-compat".to_owned(), settings.rom_path.to_string_lossy().into_owned()],
                    cover_path: None,
                    app_id: None,
                    favorite: false,
                    playtime_secs: 0,
                });
            }
        }
    }

    // User-added scan folders (`~/.config/neodesk/game-folders.toml`)
    for folder in load_game_scan_folders(&dirs.config_home) {
        if folder.is_dir() {
            for rom_game in scan_rom_directory(&folder, 3, 250) {
                if seen_roms.insert(rom_game.install_dir.clone()) {
                    games.push(rom_game);
                }
            }
        }
    }

    games.sort_by(|a, b| b.favorite.cmp(&a.favorite).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    games
}

/// Format host `GameModeCapabilities` as clean, jargon-free performance badges for UI & CLI output.
#[must_use]
pub fn capability_badges(caps: GameModeCapabilities) -> Vec<&'static str> {
    let mut out = Vec::new();
    if caps.contains(GameModeCapabilities::NTSYNC) {
        out.push("Direct Kernel Sync");
    } else {
        out.push("Standard Sync");
    }
    if caps.contains(GameModeCapabilities::SCHED_EXT) {
        out.push(if caps.contains(GameModeCapabilities::SCX_LAVD) {
            "Gaming Scheduler Ready"
        } else {
            "Adaptive Scheduler"
        });
    }
    if caps.contains(GameModeCapabilities::GAMESCOPE) {
        out.push("Display Scaling");
    }
    if caps.contains(GameModeCapabilities::MANGOHUD) {
        out.push("Performance Overlay");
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
        "version": info.version,
        "binary_kind": info.binary_kind,
        "is_dotnet": info.is_dotnet,
        "imported_dlls_count": info.imported_dlls.len(),
        "runtime_plan": info.runtime_plan,
        "anti_cheat": info.anti_cheat,
        "rom": info.rom,
        "android": info.android,
        "recipe": info.recipe,
    })
}
