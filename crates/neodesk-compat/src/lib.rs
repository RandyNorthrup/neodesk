// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Windows App Installer, Isolated Prefix Manager, and `NeoDesk Game Mode` library.
//!
//! Pure, testable filesystem & runtime operations live here; [`window`] renders the frosted-glass
//! GTK 4 interface using `neodesk_services::shared_css!()`.

pub mod window;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use neodesk_compat_core::games::{
    GameModeCapabilities, InstalledGame, parse_heroic_installed_json, scan_steamapps_dir,
};
use neodesk_compat_core::lnk;
use neodesk_compat_core::pe::{self, Architecture, ExtractedIcon, Subsystem};
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, WindowsEngine, build_launch_env, kernel_has_ntsync, load_manifest, prefix_dir,
    prefixes_root, render_desktop_entry, render_registry_patch, sanitize_app_id, save_manifest, uninstall_app,
};
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;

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

/// Create an isolated per-app Windows prefix, write `manifest.toml` & `neodesk.reg`, extract its
/// icon into `$XDG_DATA_HOME/icons/hicolor/`, and install a clean `.desktop` entry.
///
/// # Errors
/// Returns a descriptive error string on filesystem failure.
pub fn install_windows_app(
    dirs: &XdgDirs,
    inspection: &FileInspection,
    name: &str,
    engine: WindowsEngine,
    driver: GraphicsDriver,
) -> Result<AppManifest, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("application name cannot be empty".to_owned());
    }
    let app_id = sanitize_app_id(clean_name);
    let pfx_root = prefix_dir(dirs, &app_id);
    fs::create_dir_all(pfx_root.join("pfx")).map_err(|err| format!("create prefix: {err}"))?;

    // Copy executable payload into isolated prefix so deleting Downloads never breaks the app.
    let file_name = inspection.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("app.exe");
    let app_bin_dir = pfx_root.join("app");
    fs::create_dir_all(&app_bin_dir).map_err(|err| format!("create app dir: {err}"))?;
    let installed_bin = app_bin_dir.join(file_name);
    if inspection.source_path.is_file() {
        fs::copy(&inspection.source_path, &installed_bin).map_err(|err| format!("copy payload: {err}"))?;
    }

    // Write native Wayland + winemenubuilder-disabled registry patch.
    let reg = render_registry_patch(driver, None);
    fs::write(pfx_root.join("neodesk.reg"), reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

    // Extract icon into user hicolor icon folder if available.
    let icon_path = if let Some(icon) = &inspection.icon {
        let ext = if icon.is_png { "png" } else { "ico" };
        let icon_dir = dirs.data_home.join("icons").join("hicolor").join("256x256").join("apps");
        fs::create_dir_all(&icon_dir).map_err(|err| format!("create icon dir: {err}"))?;
        let dest = icon_dir.join(format!("neodesk-win-{app_id}.{ext}"));
        fs::write(&dest, &icon.bytes).map_err(|err| format!("write icon: {err}"))?;
        Some(dest)
    } else {
        None
    };

    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;
    let desktop_path = apps_dir.join(format!("neodesk-win-{app_id}.desktop"));

    let manifest = AppManifest {
        app_id: app_id.clone(),
        name: clean_name.to_owned(),
        executable: installed_bin.to_string_lossy().into_owned(),
        args: Vec::new(),
        engine,
        driver,
        dll_overrides: BTreeMap::new(),
        desktop_entry: Some(desktop_path.clone()),
        icon_path,
    };

    fs::write(&desktop_path, render_desktop_entry(&manifest)).map_err(|err| format!("write .desktop: {err}"))?;
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(manifest)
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

/// Launch an installed isolated Windows app cleanly inside its own `systemd-run --user --scope`.
///
/// # Errors
/// Returns an error if the manifest cannot be loaded or the runtime binary cannot be spawned.
pub fn launch_installed_app(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id);
    let manifest = load_manifest(&pfx).map_err(|err| format!("unknown Windows app '{app_id}': {err}"))?;
    let launch_env = build_launch_env(&manifest, &pfx, kernel_has_ntsync());
    let mut env: HashMap<String, String> = std::env::vars().collect();
    for (k, v) in launch_env {
        if v.is_empty() {
            env.remove(&k);
        } else {
            env.insert(k, v);
        }
    }

    let runner = match manifest.engine {
        WindowsEngine::Wine11 => "wine",
        WindowsEngine::GeProton => "umu-run",
    };
    let mut argv = vec![runner.to_owned(), manifest.executable];
    argv.extend(manifest.args);
    launching::spawn(&argv, Some(&env)).map_err(|err| format!("launch failed ({runner}): {err}"))
}

/// Atomically uninstall an isolated Windows app (removes prefix, `.desktop`, and extracted icon).
///
/// # Errors
/// Returns an error if the app does not exist or cannot be removed.
pub fn uninstall_installed_app(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id);
    if !pfx.exists() {
        return Err(format!("unknown Windows app '{app_id}'"));
    }
    uninstall_app(&pfx).map_err(|err| format!("uninstall '{app_id}' failed: {err}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.to_path_buf(),
            config_home: root.join("config"),
            data_home: root.join("data"),
            state_home: root.join("state"),
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
        }
    }

    #[test]
    fn installs_lists_and_atomically_uninstalls_windows_app_prefix() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let src_exe = tmp.path().join("My_Tool.exe");
        // Minimal valid PE32+ header
        let mut pe = vec![0_u8; 0x200];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664_u16.to_le_bytes());
        pe[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
        pe[0x98..0x9a].copy_from_slice(&0x020b_u16.to_le_bytes());
        pe[0x98 + 68..0x98 + 70].copy_from_slice(&2_u16.to_le_bytes());
        fs::write(&src_exe, &pe).expect("write exe");

        let inspected = inspect_file(&src_exe).expect("inspect PE");
        assert_eq!(inspected.suggested_id, "my-tool");
        assert_eq!(inspected.arch, Some(Architecture::X86_64));
        assert_eq!(inspected.subsystem, Some(Subsystem::Gui));

        let manifest =
            install_windows_app(&dirs, &inspected, "My Tool", WindowsEngine::Wine11, GraphicsDriver::Wayland)
                .expect("install");
        assert_eq!(manifest.app_id, "my-tool");
        assert!(manifest.desktop_entry.as_ref().is_some_and(|p| p.exists()));
        assert_eq!(list_installed_apps(&dirs).len(), 1);

        uninstall_installed_app(&dirs, "my-tool").expect("uninstall");
        assert_eq!(list_installed_apps(&dirs), Vec::new());
        assert!(!manifest.desktop_entry.as_ref().expect("desktop path").exists());
    }
}
