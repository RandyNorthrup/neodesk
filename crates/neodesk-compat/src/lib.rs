// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Windows App Installer, Isolated Prefix Manager, and `NeoDesk Game Mode` library.
//!
//! Pure, testable filesystem & runtime operations live here and in [`neodesk_compat_core::ops`];
//! [`window`] renders the frosted-glass GTK 4 interface using `neodesk_services::shared_css!()`.

pub mod window;

use std::collections::{BTreeMap, HashMap};
use std::fs;

pub use neodesk_compat_core::ops::{
    FileInspection, capability_badges, discover_games, inspect_file, inspection_to_json, list_installed_apps,
};
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, Win32Palette, WindowsEngine, build_launch_env, ensure_isolated_library_link,
    kernel_has_ntsync, load_manifest, prefix_dir, render_desktop_entry, render_registry_patch, repair_environment,
    sanitize_app_id, save_manifest, uninstall_app,
};
use neodesk_compat_core::recipes;
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model as theme_model;
use neodesk_core::{config, launching};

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
    ensure_isolated_library_link(&pfx_root).map_err(|err| format!("create isolated app library: {err}"))?;

    // Copy executable payload into isolated prefix so deleting Downloads never breaks the app.
    let file_name = inspection.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("app.exe");
    let app_bin_dir = pfx_root.join("app");
    fs::create_dir_all(&app_bin_dir).map_err(|err| format!("create app dir: {err}"))?;
    let installed_bin = app_bin_dir.join(file_name);
    if inspection.source_path.is_file() {
        fs::copy(&inspection.source_path, &installed_bin).map_err(|err| format!("copy payload: {err}"))?;
    }

    // Sync the user's active NeoDesk theme palette + native display + crash-free settings into the app registry.
    let active_palette = config::load(&dirs.config_file())
        .ok()
        .and_then(|cfg| theme_model::builtin(&cfg.appearance.theme).ok())
        .or_else(|| theme_model::builtin("rose-gold").ok())
        .map(|theme| Win32Palette::from_theme(&theme));
    let reg = render_registry_patch(driver, active_palette);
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

    let dll_overrides = inspection.recipe.map_or_else(BTreeMap::new, recipes::recipe_dll_overrides);

    let manifest = AppManifest {
        app_id: app_id.clone(),
        name: clean_name.to_owned(),
        executable: installed_bin.to_string_lossy().into_owned(),
        args: Vec::new(),
        engine,
        driver,
        dll_overrides,
        desktop_entry: Some(desktop_path.clone()),
        icon_path,
    };

    fs::write(&desktop_path, render_desktop_entry(&manifest)).map_err(|err| format!("write .desktop: {err}"))?;
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(manifest)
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
    if let Some(recipe) = recipes::match_recipe(&manifest.name)
        .or_else(|| recipes::match_recipe(&manifest.app_id))
        .or_else(|| recipes::match_recipe(&manifest.executable))
    {
        for (k, v) in recipes::recipe_extra_env(recipe) {
            env.insert(k, v);
        }
    }

    let runner = match manifest.engine {
        WindowsEngine::Wine11 => "wine",
        WindowsEngine::GeProton => "umu-run",
    };
    sync_registry_if_needed(&pfx, &env);
    let mut argv = vec![runner.to_owned(), manifest.executable];
    argv.extend(manifest.args);
    launching::spawn(&argv, Some(&env)).map_err(|err| format!("launch failed ({runner}): {err}"))
}

fn sync_registry_if_needed(pfx: &std::path::Path, env: &HashMap<String, String>) {
    let reg = pfx.join("neodesk.reg");
    let stamp = pfx.join(".reg-applied");
    let Ok(reg_meta) = fs::metadata(&reg) else {
        return;
    };
    let needs_apply = match (reg_meta.modified(), fs::metadata(&stamp).and_then(|m| m.modified())) {
        (Ok(reg_t), Ok(stamp_t)) => reg_t > stamp_t,
        _ => true,
    };
    if !needs_apply {
        return;
    }
    let applied = std::process::Command::new("wine")
        .args(["regedit", "/s"])
        .arg(&reg)
        .envs(env)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if applied {
        let _ = fs::write(&stamp, b"ok\n");
    }
}

/// Non-destructively repair an installed app or game launcher's runtime while keeping its
/// downloaded game files inside `library/` untouched.
///
/// # Errors
/// Returns an error if the app does not exist or its runtime cannot be rebuilt.
pub fn repair_installed_app(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id);
    if !pfx.exists() {
        return Err(format!("unknown installed app '{app_id}'"));
    }
    repair_environment(&pfx).map(|_| ()).map_err(|err| format!("repair '{app_id}' failed: {err}"))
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use neodesk_compat_core::pe::{Architecture, Subsystem};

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

    #[test]
    fn recipe_dll_overrides_apply_automatically_during_install() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let src_exe = tmp.path().join("Ableton_Live_12_Suite_Installer.exe");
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
        let recipe = inspected.recipe.expect("ableton recipe matched");
        assert_eq!(recipe.id, "ableton-live");

        let manifest =
            install_windows_app(&dirs, &inspected, "Ableton Live 12", recipe.engine, recipe.driver).expect("install");
        assert_eq!(manifest.dll_overrides.get("wineasio64").map(String::as_str), Some("native"));
        assert_eq!(manifest.dll_overrides.get("d3d11").map(String::as_str), Some("native,builtin"));
    }
}
