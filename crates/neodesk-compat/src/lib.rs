// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Windows App Runner/Installer, Console ROM Launcher, Top Bar Slide-Out Menu Bridge,
//! Isolated Prefix Manager, and `NeoDesk Game Mode` library.
//!
//! Pure, testable filesystem & runtime operations live here and in [`neodesk_compat_core`];
//! [`barmenu`] bridges running Windows apps and Console ROMs into NeoDesk's existing Top Bar
//! Slide-Out Menu Bar Tray (`org.neodesk.Bar.MenuBar` / `com.canonical.dbusmenu`), and [`window`]
//! renders the full Apps, Games, Launchers, and Optional Console Firmware Hub.

pub mod android;
pub mod barmenu;
pub mod ble_bridge;
pub mod browser_compat;
pub mod clickonce;
pub mod hub;
pub mod office_c2r;
pub mod provision;
pub mod runners;
pub mod script_runner;
pub mod usbmux;
pub mod vr;
pub mod window;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub use gtk::gdk_pixbuf::prelude::PixbufLoaderExt as _;
pub use neodesk_compat_core::ops::{
    FileInspection, capability_badges, discover_games, inspect_file, inspection_to_json, list_installed_apps,
};
use neodesk_compat_core::pe::{self, BinaryKind, InstallerFramework};
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, Win32Palette, WindowsEngine, build_gamescope_args, build_launch_env,
    discover_installed_shortcuts, ensure_cloud_app_home_folders, ensure_isolated_library_link, kernel_has_ntsync,
    load_manifest, prefix_dir, prefix_has_core_fonts, render_desktop_entry, render_registry_patch_for_prefix,
    render_registry_patch_with_dpi, repair_environment, sanitize_app_id, save_manifest, sync_user_folder_links,
    uninstall_app,
};
use neodesk_compat_core::recipes;
use neodesk_compat_core::rom::{RomLaunchPlan, RomSettings};
use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::neodesk::{NeoDeskComp, Request as CompRequest};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model as theme_model;
use neodesk_core::{config, launching};

fn binary_in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

pub(crate) fn active_palette(dirs: &XdgDirs) -> Option<Win32Palette> {
    config::load(&dirs.config_file())
        .ok()
        .and_then(|cfg| theme_model::builtin(&cfg.appearance.theme).ok())
        .or_else(|| theme_model::builtin("slate").ok())
        .map(|theme| Win32Palette::from_theme(&theme))
}

/// Toggle NeoDesk compositor Game Mode live via IPC (best-effort; never blocks launch).
pub fn set_compositor_game_mode(enabled: bool) {
    if let Some(comp) = NeoDeskComp::from_env() {
        let _ = comp.send(&CompRequest::SetGameMode { enabled });
    }
}

/// Detect the active primary display scale from `neodesk-comp` and convert it to Windows DPI
/// (`96 * scale`, e.g. `192` on a `2×` Retina screen, `96` on `1×`) so Windows apps render at
/// crisp native Retina resolution with zero blurry upscaling.
#[must_use]
pub(crate) fn primary_monitor_dpi() -> u32 {
    let scale: f64 = NeoDeskComp::from_env()
        .and_then(|c| c.monitors().ok())
        .and_then(|mons| mons.iter().find(|m| m.focused).or_else(|| mons.first()).map(|m| m.scale))
        .unwrap_or(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let dpi = (96.0 * scale).round().clamp(96.0, 288.0) as u32;
    dpi
}

fn scale_dimensions_to_fit(width: i32, height: i32, limit: i32) -> (i32, i32) {
    if width <= limit && height <= limit {
        return (width.max(1), height.max(1));
    }
    let long_edge = f64::from(width.max(height).max(1));
    let factor = f64::from(limit) / long_edge;
    #[allow(clippy::cast_possible_truncation)]
    let new_w = ((f64::from(width) * factor).round() as i32).clamp(1, limit);
    #[allow(clippy::cast_possible_truncation)]
    let new_h = ((f64::from(height) * factor).round() as i32).clamp(1, limit);
    (new_w, new_h)
}

fn write_icon_as_png(icon: &pe::ExtractedIcon, out_path: &Path, max_size: Option<i32>) -> Result<(), String> {
    if icon.is_png && max_size.is_none() {
        return fs::write(out_path, &icon.bytes).map_err(|err| format!("write icon png: {err}"));
    }
    let format = if icon.is_png { "png" } else { "ico" };
    let loader =
        gtk::gdk_pixbuf::PixbufLoader::with_type(format).map_err(|err| format!("init {format} decoder: {err}"))?;
    loader.write(&icon.bytes).map_err(|err| format!("decode {format} icon: {err}"))?;
    loader.close().map_err(|err| format!("finalize {format} icon: {err}"))?;
    let pixbuf = loader.pixbuf().ok_or_else(|| format!("{format} decoder produced no image"))?;
    let final_pixbuf = if let Some(limit) = max_size.filter(|&s| s > 0)
        && (pixbuf.width() > limit || pixbuf.height() > limit)
    {
        let (w, h) = scale_dimensions_to_fit(pixbuf.width(), pixbuf.height(), limit);
        pixbuf
            .scale_simple(w, h, gtk::gdk_pixbuf::InterpType::Bilinear)
            .ok_or_else(|| "could not scale icon thumbnail".to_owned())?
    } else {
        pixbuf
    };
    final_pixbuf.savev(out_path, "png", &[]).map_err(|err| format!("encode png icon: {err}"))
}

pub(crate) fn write_extracted_icon(dirs: &XdgDirs, app_id: &str, icon: &pe::ExtractedIcon) -> Result<PathBuf, String> {
    let icon_dir = dirs.data_home.join("icons").join("hicolor").join("256x256").join("apps");
    fs::create_dir_all(&icon_dir).map_err(|err| format!("create icon dir: {err}"))?;
    let dest = icon_dir.join(format!("neodesk-win-{app_id}.png"));
    write_icon_as_png(icon, &dest, None)?;
    Ok(dest)
}

/// Create an isolated per-app Windows prefix, write `manifest.toml` & `neodesk.reg`, sync user
/// folders (`Documents`, `Downloads`, `Desktop`, ...), extract its icon, and install a `.desktop` entry.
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
    let app_id = if inspection.recipe.is_some_and(|r| r.id == "adobe-creative") {
        "adobe-creative-cloud".to_owned()
    } else {
        sanitize_app_id(clean_name)
    };
    let pfx_root = prefix_dir(dirs, &app_id);
    ensure_isolated_library_link(&pfx_root).map_err(|err| format!("create isolated app library: {err}"))?;
    sync_user_folder_links(&pfx_root, &dirs.home);

    // Copy executable payload into isolated prefix so deleting Downloads never breaks standalone installs.
    let file_name = inspection.source_path.file_name().and_then(|n| n.to_str()).unwrap_or("app.exe");
    let app_bin_dir = pfx_root.join("app");
    fs::create_dir_all(&app_bin_dir).map_err(|err| format!("create app dir: {err}"))?;
    let installed_bin = app_bin_dir.join(file_name);
    if inspection.source_path.is_file() {
        fs::copy(&inspection.source_path, &installed_bin).map_err(|err| format!("copy payload: {err}"))?;
    }

    let dpi = primary_monitor_dpi();
    let reg = render_registry_patch_with_dpi(driver, active_palette(dirs), dpi);
    fs::write(pfx_root.join("neodesk.reg"), reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

    let icon_path = match &inspection.icon {
        Some(icon) => Some(write_extracted_icon(dirs, &app_id, icon)?),
        None => None,
    };

    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;
    let desktop_path = apps_dir.join(format!("neodesk-win-{app_id}.desktop"));

    let plan = inspection.runtime_plan.as_ref();
    let dll_overrides = plan.map_or_else(
        || inspection.recipe.map_or_else(BTreeMap::new, recipes::recipe_dll_overrides),
        |p| p.dll_overrides.clone(),
    );
    let runtime_verbs = plan.map_or_else(Vec::new, |p| p.runtime_verbs.clone());
    let umu_id = plan.and_then(|p| p.umu_id.clone());
    let is_game = plan.is_some_and(|p| p.is_game) || engine == WindowsEngine::GeProton;
    let realtime_audio = plan.is_some_and(|p| p.realtime_audio);

    let manifest = AppManifest {
        app_id: app_id.clone(),
        name: clean_name.to_owned(),
        executable: installed_bin.to_string_lossy().into_owned(),
        args: plan.map_or_else(Vec::new, |p| p.extra_args.clone()),
        engine,
        driver,
        dll_overrides,
        desktop_entry: Some(desktop_path.clone()),
        icon_path,
        umu_id,
        runtime_verbs,
        working_dir: Some(app_bin_dir),
        is_game,
        realtime_audio,
        dpi,
        ..AppManifest::default()
    };

    fs::write(&desktop_path, render_desktop_entry(&manifest)).map_err(|err| format!("write .desktop: {err}"))?;
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(manifest)
}

/// Prepare a portable Windows `.exe` or `.lnk` for immediate 1-click native launch **in-place**
/// (keeping its parent folder as the working directory so sibling `.dll`s and data files work
/// identically to Windows!).
///
/// # Errors
/// Returns a descriptive error string on filesystem failure.
pub fn prepare_portable_app(dirs: &XdgDirs, inspection: &FileInspection) -> Result<AppManifest, String> {
    let app_id = sanitize_app_id(&inspection.suggested_id);
    let pfx_root = prefix_dir(dirs, &app_id);

    // Reuse existing user-tuned manifest if already prepared for this portable app.
    if let Ok(mut existing) = load_manifest(&pfx_root) {
        ensure_isolated_library_link(&pfx_root).map_err(|err| format!("sync app library: {err}"))?;
        sync_user_folder_links(&pfx_root, &dirs.home);
        if inspection.source_path.is_file() && inspection.link_target.is_none() {
            existing.executable = inspection.source_path.to_string_lossy().into_owned();
            existing.working_dir = inspection.source_path.parent().map(Path::to_path_buf);
            let _ = save_manifest(&pfx_root, &existing);
        }
        return Ok(existing);
    }

    ensure_isolated_library_link(&pfx_root).map_err(|err| format!("create isolated app library: {err}"))?;
    sync_user_folder_links(&pfx_root, &dirs.home);

    let plan = inspection
        .runtime_plan
        .clone()
        .unwrap_or_else(|| pe::synthesize_runtime_plan(None, inspection.recipe, &inspection.suggested_name));
    let dpi = primary_monitor_dpi();
    let reg = render_registry_patch_with_dpi(plan.driver, active_palette(dirs), dpi);
    fs::write(pfx_root.join("neodesk.reg"), reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

    let icon_path = match &inspection.icon {
        Some(icon) => write_extracted_icon(dirs, &app_id, icon).ok(),
        None => None,
    };

    let (executable, working_dir, args) = if let Some(target) = &inspection.link_target {
        let link_args =
            inspection.link_args.as_deref().map_or_default(|a| a.split_whitespace().map(str::to_owned).collect());
        (target.clone(), inspection.source_path.parent().map(Path::to_path_buf), link_args)
    } else {
        (
            inspection.source_path.to_string_lossy().into_owned(),
            inspection.source_path.parent().map(Path::to_path_buf),
            plan.extra_args,
        )
    };

    let manifest = AppManifest {
        app_id,
        name: inspection.suggested_name.clone(),
        executable,
        args,
        engine: plan.engine,
        driver: plan.driver,
        dll_overrides: plan.dll_overrides,
        desktop_entry: None,
        icon_path,
        umu_id: plan.umu_id,
        runtime_verbs: plan.runtime_verbs,
        working_dir,
        is_game: plan.is_game,
        realtime_audio: plan.realtime_audio,
        dpi,
        ..AppManifest::default()
    };
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(manifest)
}

/// Pin or update a Windows app's `.desktop` entry so it appears in NeoDesk Launcher & All Applications.
///
/// # Errors
/// Returns a human-readable error if creating the `.desktop` entry or saving the manifest fails.
pub fn pin_windows_app(dirs: &XdgDirs, manifest: &mut AppManifest) -> Result<PathBuf, String> {
    let apps_dir = dirs.data_home.join("applications");
    fs::create_dir_all(&apps_dir).map_err(|err| format!("create applications dir: {err}"))?;
    let desktop_path = apps_dir.join(format!("neodesk-win-{}.desktop", manifest.app_id));
    fs::write(&desktop_path, render_desktop_entry(manifest)).map_err(|err| format!("write .desktop: {err}"))?;
    manifest.desktop_entry = Some(desktop_path.clone());
    save_manifest(&prefix_dir(dirs, &manifest.app_id), manifest).map_err(|err| format!("save manifest: {err}"))?;
    Ok(desktop_path)
}

/// Disable core dumps (`RLIMIT_CORE = 0`) before spawning Wine processes so crash-looping Windows
/// helper daemons (such as `AdobeIPCBroker`) never trigger `systemd-coredump` OOM storms on 8 GiB
/// laptops. Inherited cleanly across `fork`/`exec` with zero `unsafe` code.
pub(crate) fn disable_wine_coredumps() {
    let _ = nix::sys::resource::setrlimit(nix::sys::resource::Resource::RLIMIT_CORE, 0, 0);
}

/// Whether an Intel PCI device ID belongs to Gen8–Gen9.5 (Broadwell through Comet Lake / Amber Lake),
/// which `intel-compute-runtime` (NEO) dropped and therefore requires Mesa Rusticl (`iris`).
fn is_intel_gen8_to_gen95(device_hex: &str) -> bool {
    let trimmed = device_hex.trim().trim_start_matches("0x").trim_start_matches("0X");
    let Ok(id) = u16::from_str_radix(trimmed, 16) else {
        return false;
    };
    matches!(id & 0xff00, 0x1600 | 0x1900 | 0x3100 | 0x3e00 | 0x5900 | 0x5a00 | 0x8700 | 0x9b00)
}

/// Compute the optimal `RUSTICL_ENABLE` driver list for the detected PCI GPUs and installed `OpenCL`
/// ICD files under `/etc/OpenCL/vendors/`.
fn rusticl_enable_for_hardware(gpus: &[(String, String)], icd_files: &[String]) -> Option<String> {
    let has_rusticl = icd_files.iter().any(|f| f.eq_ignore_ascii_case("rusticl.icd"));
    if !has_rusticl {
        return None;
    }
    let has_intel_neo = icd_files.iter().any(|f| {
        let lower = f.to_ascii_lowercase();
        lower.contains("intel") && !lower.contains("rusticl")
    });
    let has_amd_rocm = icd_files.iter().any(|f| {
        let lower = f.to_ascii_lowercase();
        lower.contains("amdocl") || lower.contains("rocm")
    });
    let has_nvidia = icd_files.iter().any(|f| f.to_ascii_lowercase().contains("nvidia"));

    let mut drivers: Vec<&'static str> = Vec::new();
    for (vendor, device) in gpus {
        let v = vendor.trim().to_ascii_lowercase();
        if v == "0x8086" && (!has_intel_neo || is_intel_gen8_to_gen95(device)) && !drivers.contains(&"iris") {
            drivers.push("iris");
        } else if v == "0x1002" && !has_amd_rocm && !drivers.contains(&"radeonsi") {
            drivers.push("radeonsi");
        } else if v == "0x10de" && !has_nvidia && !drivers.contains(&"nouveau") {
            drivers.push("nouveau");
        }
    }
    if drivers.is_empty() { None } else { Some(drivers.join(",")) }
}

/// Detect PCI vendor/device pairs for all DRM cards present under `/sys/class/drm`.
fn detect_drm_gpus() -> Vec<(String, String)> {
    let mut gpus = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("card") || name_str.contains('-') {
                continue;
            }
            let dev_dir = entry.path().join("device");
            if let (Ok(vendor), Ok(device)) =
                (fs::read_to_string(dev_dir.join("vendor")), fs::read_to_string(dev_dir.join("device")))
            {
                gpus.push((vendor, device));
            }
        }
    }
    gpus
}

/// Auto-detect GPUs needing Mesa Rusticl `OpenCL` (`iris`/`radeonsi`/`nouveau`) when no native
/// vendor `OpenCL` ICD handles the hardware.
fn detect_rusticl_enable(gpus: &[(String, String)]) -> Option<String> {
    let mut icd_files = Vec::new();
    if let Ok(entries) = fs::read_dir("/etc/OpenCL/vendors") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                icd_files.push(name.to_owned());
            }
        }
    }
    rusticl_enable_for_hardware(gpus, &icd_files)
}

/// Intel Gen8–Gen9.5 GPUs support `D3D_FEATURE_LEVEL_12_1` on Windows and Vulkan 1.4 / SM 6.8 on
/// Mesa ANV, but `vkd3d-proton` caps them to `11_1` by default, causing D3D12 `12_0`+ apps such as
/// Adobe Character Animator to fail GPU enumeration (`Feature level 0xc000 is not supported`).
/// Request `12_1` automatically when an Intel Gen8–Gen9.5 GPU is the only GPU present.
fn vkd3d_feature_level_for_hardware(gpus: &[(String, String)]) -> Option<&'static str> {
    let has_gen8_to_gen95 = gpus
        .iter()
        .any(|(vendor, device)| vendor.trim().eq_ignore_ascii_case("0x8086") && is_intel_gen8_to_gen95(device));
    let has_newer_or_discrete = gpus.iter().any(|(vendor, device)| {
        let v = vendor.trim().to_ascii_lowercase();
        v == "0x1002" || v == "0x10de" || (v == "0x8086" && !is_intel_gen8_to_gen95(device))
    });
    if has_gen8_to_gen95 && !has_newer_or_discrete { Some("12_1") } else { None }
}

fn is_adobe_dva_manifest(manifest: &AppManifest) -> bool {
    const DVA_APPS: [&str; 6] =
        ["premiere", "audition", "media encoder", "after effects", "afterfx", "character animator"];
    let haystacks = [manifest.name.as_str(), manifest.app_id.as_str(), manifest.executable.as_str()];
    haystacks.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        DVA_APPS.iter().any(|needle| lower.contains(needle))
    })
}

fn is_adobe_lightroom_manifest(manifest: &AppManifest) -> bool {
    let haystacks = [manifest.name.as_str(), manifest.app_id.as_str(), manifest.executable.as_str()];
    haystacks.iter().any(|s| s.to_ascii_lowercase().contains("lightroom"))
}

fn is_creative_cloud_desktop_manifest(manifest: &AppManifest) -> bool {
    let exe = manifest.executable.to_ascii_lowercase();
    exe.ends_with("creative cloud.exe") || exe.contains("\\adobe creative cloud\\acc\\creative cloud.exe")
}

fn is_quickbooks_manifest(manifest: &AppManifest) -> bool {
    let haystacks = [manifest.name.as_str(), manifest.app_id.as_str(), manifest.executable.as_str()];
    haystacks.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("quickbooks") || lower.contains("qbw32") || lower.contains("intuit")
    })
}

fn is_ableton_manifest(manifest: &AppManifest) -> bool {
    let haystacks = [manifest.name.as_str(), manifest.app_id.as_str(), manifest.executable.as_str()];
    haystacks.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("ableton") || lower.contains("live 11") || lower.contains("live 12")
    })
}

fn is_samsung_smart_switch_manifest(manifest: &AppManifest) -> bool {
    let haystacks = [manifest.name.as_str(), manifest.app_id.as_str(), manifest.executable.as_str()];
    haystacks.iter().any(|s| {
        let lower = s.to_ascii_lowercase();
        lower.contains("smart switch") || lower.contains("smartswitch") || lower.contains("smart.switch")
    })
}

pub(crate) fn build_windows_env(manifest: &AppManifest, pfx: &Path) -> HashMap<String, String> {
    let launch_env = build_launch_env(manifest, pfx, kernel_has_ntsync());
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
    let drm_gpus = detect_drm_gpus();
    if !env.contains_key("RUSTICL_ENABLE")
        && let Some(rusticl) = detect_rusticl_enable(&drm_gpus)
    {
        env.insert("RUSTICL_ENABLE".to_owned(), rusticl);
        // Ensure glibc returns freed Rusticl Clang/LLVM shader compilation arenas immediately to
        // the OS instead of retaining multi-GiB brk heaps on 8 GiB systems.
        env.entry("MALLOC_MMAP_THRESHOLD_".to_owned()).or_insert_with(|| "131072".to_owned());
    }
    if let Some(fl) = vkd3d_feature_level_for_hardware(&drm_gpus) {
        env.entry("VKD3D_FEATURE_LEVEL".to_owned()).or_insert_with(|| fl.to_owned());
    }
    if !env.contains_key("VKD3D_SHADER_CACHE_PATH") {
        let cache_dir = pfx.parent().unwrap_or(pfx).join("vkd3d-cache");
        let _ = fs::create_dir_all(&cache_dir);
        env.insert("VKD3D_SHADER_CACHE_PATH".to_owned(), cache_dir.to_string_lossy().into_owned());
    }
    if is_adobe_dva_manifest(manifest) {
        env.entry("NEUTRON_DISABLE_BTW".to_owned()).or_insert_with(|| "1".to_owned());
    }
    if is_adobe_lightroom_manifest(manifest) {
        env.entry("NEUTRON_D2D_COLOR_MANAGEMENT".to_owned()).or_insert_with(|| "1".to_owned());
    }
    // QuickBooks's Win32 setup & launcher attach their visible main dialog to a hidden/minimized
    // 160x31 taskbar-proxy owner (`WS_MINIMIZE`). Disable Neutron owned-subsurface attachment so
    // the visible QuickBooks window stays an independent centered xdg_toplevel instead of being
    // clipped away with the minimized owner (`H95`).
    if is_quickbooks_manifest(manifest) || is_ableton_manifest(manifest) || is_samsung_smart_switch_manifest(manifest) {
        env.entry("NEUTRON_OWNED_SUBSURFACE".to_owned()).or_insert_with(|| "0".to_owned());
    }
    if is_ableton_manifest(manifest) {
        // Avoid WineD3D OpenGL's 2x HiDPI bottom-half viewport shift on Ableton Live 12; Vulkan
        // WineD3D lets Ableton fall back cleanly to crisp 2x native HiDPI rendering.
        env.entry("WINE_D3D_CONFIG".to_owned()).or_insert_with(|| "renderer=vulkan".to_owned());
    }
    // `neodesk-comp` tiles full-workspace windows with outer gaps (e.g. 1268x788 in 1280x800) plus
    // `Maximized` + `Tiled*`. Preserve `Maximized` so apps like Adobe InDesign / InCopy fill the
    // tile cleanly instead of restoring down to a small saved `rcNormalPosition`.
    if manifest.driver == GraphicsDriver::Wayland {
        env.entry("NEUTRON_TILED_NOT_MAX".to_owned()).or_insert_with(|| "0".to_owned());
    }
    if is_creative_cloud_desktop_manifest(manifest) && env.get("DISPLAY").is_some_and(|d| !d.is_empty()) {
        // Creative Cloud Desktop's CEF 116 shell renders cleanly over 2x XWayland; keep Wayland
        // free for native 2x Retina Creative Cloud creative apps.
        env.remove("WAYLAND_DISPLAY");
    }
    env
}

/// Translate an absolute Unix path into a Wine `Z:\...` path.
#[must_use]
pub fn unix_to_wine_path(path: &str) -> String {
    if path.starts_with('/') { format!("Z:{}", path.replace('/', "\\")) } else { path.to_owned() }
}

/// If `exe_path` already lives inside a NeoDesk-managed Windows prefix (`.../prefixes/<app_id>/pfx/...`),
/// load that prefix's manifest and adapt it to launch `exe_path` directly inside the same prefix
/// (preserving all installed DLLs, shims, registry keys, `WebView2`, and overrides).
#[must_use]
pub fn resolve_enclosing_prefix_manifest(
    dirs: &XdgDirs,
    exe_path: &Path,
    extra_args: &[String],
) -> Option<AppManifest> {
    let prefixes_root = neodesk_compat_core::prefix::prefixes_root(dirs);
    let rel = exe_path.strip_prefix(&prefixes_root).ok()?;
    let app_id = rel.components().next()?.as_os_str().to_str()?;
    let pfx = prefix_dir(dirs, app_id);
    let mut manifest = load_manifest(&pfx).ok()?;
    manifest.executable = exe_path.to_string_lossy().into_owned();
    manifest.working_dir = exe_path.parent().map(Path::to_path_buf);
    if let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) {
        stem.clone_into(&mut manifest.name);
    }
    manifest.args =
        extra_args.iter().map(|a| if Path::new(a).is_file() { unix_to_wine_path(a) } else { a.clone() }).collect();
    Some(manifest)
}

/// Load `app_id`'s prefix manifest adapted to run `exe_path` inside that prefix (for multi-app
/// suites like Microsoft Office / Adobe Creative Cloud where Word/Excel/PowerPoint share a prefix).
///
/// # Errors
/// Returns an error if the prefix manifest cannot be loaded.
pub fn manifest_for_exe_in_prefix(
    dirs: &XdgDirs,
    app_id: &str,
    exe_path: &Path,
    extra_args: &[String],
) -> Result<AppManifest, String> {
    let pfx = prefix_dir(dirs, app_id);
    let mut manifest = load_manifest(&pfx).map_err(|err| format!("unknown Windows app '{app_id}': {err}"))?;
    manifest.executable = exe_path.to_string_lossy().into_owned();
    manifest.working_dir = exe_path.parent().map(Path::to_path_buf);
    if let Ok(pe_info) = pe::inspect_path(exe_path)
        && let Some(best) = pe_info.version.best_display_name()
    {
        best.clone_into(&mut manifest.name);
    } else if let Some(stem) = exe_path.file_stem().and_then(|s| s.to_str()) {
        stem.clone_into(&mut manifest.name);
    }
    manifest.args =
        extra_args.iter().map(|a| if Path::new(a).is_file() { unix_to_wine_path(a) } else { a.clone() }).collect();
    Ok(manifest)
}

const WINESERVER_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);
const WINESERVER_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);

pub(crate) fn run_wineserver_wait<S: std::hash::BuildHasher>(env: &HashMap<String, String, S>) {
    if !binary_in_path("wineserver") {
        return;
    }
    let Ok(mut child) = Command::new("wineserver")
        .arg("-w")
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let deadline = std::time::Instant::now() + WINESERVER_WAIT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if std::time::Instant::now() >= deadline => {
                // Prefix still hosts resident Windows services (e.g. AdobeUpdateService / CCXProcess);
                // stop waiting rather than hanging the caller indefinitely.
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => std::thread::sleep(WINESERVER_POLL_INTERVAL),
        }
    }
}

/// Build a strictly headless environment for prefix registry sync and runtime component setup so
/// Wine (`regedit`, `winetricks`, silent MSI/EXE redistributables) can NEVER open a display
/// connection or flash an `"Updating Wine configuration..."` dialog on the user's screen.
pub(crate) fn headless_wine_env<S: std::hash::BuildHasher>(
    env: &HashMap<String, String, S>,
) -> HashMap<String, String> {
    let mut headless: HashMap<String, String> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    headless.remove("DISPLAY");
    headless.remove("WAYLAND_DISPLAY");
    headless.remove("WAYLAND_SOCKET");
    headless.insert("WINEDLLOVERRIDES".to_owned(), "mscoree,mshtml,winemenubuilder.exe=".to_owned());
    headless.insert("WINEDEBUG".to_owned(), "-all".to_owned());
    headless
}

/// Build a strictly headless environment for `wineboot --init`/`-u` that enables local
/// `/usr/share/wine/mono` when installed on the host so `.NET Framework 1.1..4.8` apps and setup
/// bootstrappers work out of the box without any interactive Wine Mono download dialog.
fn headless_wineboot_env<S: std::hash::BuildHasher>(env: &HashMap<String, String, S>) -> HashMap<String, String> {
    let mut headless = headless_wine_env(env);
    if neodesk_compat_core::prefix::has_local_wine_mono() {
        headless.insert("WINEDLLOVERRIDES".to_owned(), "mshtml,winemenubuilder.exe=".to_owned());
    }
    headless
}

/// Whether `pfx/pfx` needs a silent headless `wineboot` pass (brand-new prefix or system Wine was
/// upgraded since `.update-timestamp` was written).
fn prefix_needs_headless_boot(pfx: &Path) -> bool {
    let wine_pfx = pfx.join("pfx");
    let sys_reg = wine_pfx.join("system.reg");
    let stamp = wine_pfx.join(".update-timestamp");
    if !sys_reg.is_file() || !stamp.is_file() {
        return true;
    }
    let inf = Path::new("/usr/share/wine/wine.inf");
    match (fs::metadata(inf).and_then(|m| m.modified()), fs::metadata(&stamp).and_then(|m| m.modified())) {
        (Ok(inf_t), Ok(stamp_t)) => inf_t > stamp_t,
        _ => false,
    }
}

fn spawn_native_linux_child(manifest: &AppManifest) -> Result<Child, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    if manifest.show_fps_overlay {
        env.insert("MANGOHUD".to_owned(), "1".to_owned());
    }
    for (k, v) in &manifest.extra_env {
        if !k.trim().is_empty() {
            env.insert(k.clone(), v.clone());
        }
    }
    let mut argv = Vec::new();
    if manifest.is_game && manifest.enable_gamemode && binary_in_path("gamemoderun") {
        argv.push("gamemoderun".to_owned());
    }
    if manifest.gamescope_enabled && binary_in_path("gamescope") {
        argv.push("gamescope".to_owned());
        argv.extend(build_gamescope_args(manifest));
    }
    if manifest.show_fps_overlay && binary_in_path("mangohud") {
        argv.push("mangohud".to_owned());
    }
    argv.push(manifest.executable.clone());
    argv.extend(manifest.args.iter().filter(|a| !a.is_empty() && !a.contains('\0')).cloned());
    let (prog, rest) = argv.split_first().ok_or_else(|| "empty launch command".to_owned())?;
    let mut cmd = Command::new(prog);
    cmd.args(rest).env_clear().envs(&env);
    if let Some(wd) = &manifest.working_dir
        && wd.is_dir()
    {
        cmd.current_dir(wd);
    }
    if manifest.is_game && manifest.enable_gamemode {
        set_compositor_game_mode(true);
    }
    disable_wine_coredumps();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("could not start {}: {err}", manifest.name))
}

/// Spawn a managed Windows app or native Linux game as a tracked child process, automatically
/// provisioning any missing runtime engine (`GE-Proton` / `umu-run` / `wine`), DirectX Vulkan
/// translation DLLs, and required runtime components while reporting plain-English status updates.
///
/// # Errors
/// Returns a descriptive error string if the runtime cannot be provisioned or spawning fails.
pub fn spawn_windows_child_with_progress(
    dirs: &XdgDirs,
    manifest: &AppManifest,
    progress: &mut dyn FnMut(&str),
) -> Result<Child, String> {
    if manifest.is_native_linux {
        return spawn_native_linux_child(manifest);
    }
    let pfx = prefix_dir(dirs, &manifest.app_id);

    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare prefix: {err}"))?;
    ensure_cloud_app_home_folders(&pfx, &dirs.home, &manifest.app_id);
    let mut normalized_manifest = manifest.clone();
    office_c2r::normalize_office_dll_overrides(&pfx, &mut normalized_manifest);
    refresh_neodesk_reg_if_changed(dirs, &pfx, &normalized_manifest);
    let mut env = build_windows_env(&normalized_manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &normalized_manifest, progress)?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);
    office_c2r::sync_office_vreg_if_needed(&pfx, &env, progress);
    let mut verbs = manifest.runtime_verbs.clone();
    if manifest.is_game && manifest.enable_dxvk && !verbs.iter().any(|v| v.eq_ignore_ascii_case("dxvk")) {
        verbs.push("dxvk".to_owned());
    }
    if manifest.is_game && manifest.enable_vkd3d && !verbs.iter().any(|v| v.eq_ignore_ascii_case("vkd3d")) {
        verbs.push("vkd3d".to_owned());
    }
    provision::apply_runtime_components(dirs, &pfx, &verbs, &env, progress);
    if pfx.join("pfx/drive_c/Program Files/dotnet").exists() {
        env.insert("DOTNET_ROOT".to_owned(), "C:\\Program Files\\dotnet".to_owned());
    }

    let exe_path = Path::new(&manifest.executable);
    let is_msi = exe_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));
    let is_batch = exe_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("bat") || e.eq_ignore_ascii_case("cmd"));

    let mut argv = Vec::new();
    if manifest.is_game && manifest.enable_gamemode && binary_in_path("gamemoderun") {
        argv.push("gamemoderun".to_owned());
    }
    if manifest.gamescope_enabled && binary_in_path("gamescope") {
        argv.push("gamescope".to_owned());
        argv.extend(build_gamescope_args(manifest));
    }
    if manifest.show_fps_overlay && binary_in_path("mangohud") {
        argv.push("mangohud".to_owned());
    }
    argv.push(runner.program);
    if is_msi {
        argv.push("msiexec".to_owned());
        argv.push("/i".to_owned());
        argv.push(unix_to_wine_path(&manifest.executable));
    } else if is_batch {
        argv.push("cmd".to_owned());
        argv.push("/c".to_owned());
        argv.push(unix_to_wine_path(&manifest.executable));
    } else {
        argv.push(manifest.executable.clone());
        // Resolume Arena/Avenue's WS_EX_LAYERED splash window waits for a second WM_PAINT after
        // UpdateLayeredWindow that Wine suppresses; pass `--nosplash` so the OpenGL studio launches
        // immediately when invoked via shortcut or executable (`H90`).
        let exe_lower = manifest.executable.to_ascii_lowercase();
        let is_resolume_app = (exe_lower.ends_with("\\arena.exe")
            || exe_lower.ends_with("/arena.exe")
            || exe_lower.ends_with("\\avenue.exe")
            || exe_lower.ends_with("/avenue.exe"))
            && exe_lower.contains("resolume");
        if is_resolume_app && !manifest.args.iter().any(|a| a.eq_ignore_ascii_case("--nosplash")) {
            argv.push("--nosplash".to_owned());
        }
    }
    argv.extend(manifest.args.iter().filter(|a| !a.is_empty() && !a.contains('\0')).cloned());

    let (prog, rest) = argv.split_first().ok_or_else(|| "empty launch command".to_owned())?;
    let mut cmd = Command::new(prog);
    // Use env_clear() + envs(&env) so explicitly removed keys (such as DISPLAY when running on
    // native Wayland) are never silently inherited from the parent desktop session.
    cmd.args(rest).env_clear().envs(&env);
    if let Some(wd) = &manifest.working_dir
        && wd.is_dir()
    {
        cmd.current_dir(wd);
    }
    if manifest.is_game && manifest.enable_gamemode {
        set_compositor_game_mode(true);
    }
    disable_wine_coredumps();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("could not start {}: {err}", manifest.name))
}

/// Spawn a managed Windows app as a tracked child process so the Slide-Down Option Menu follows
/// its lifecycle and closes cleanly when the app exits.
///
/// # Errors
/// Returns a descriptive error string if the runtime is unavailable or spawning fails.
pub fn spawn_windows_child(dirs: &XdgDirs, manifest: &AppManifest) -> Result<Child, String> {
    spawn_windows_child_with_progress(dirs, manifest, &mut |_| {})
}

/// Run a Windows setup wizard (`.exe` installer or `.msi` package) inside its isolated prefix,
/// automatically provisioning required runtime components, waiting for child setup processes
/// (`wineserver -w`), then discovering newly installed Start Menu shortcuts / `Program Files`
/// binaries, extracting crisp PE icons, and registering native `.desktop` entries!
///
/// # Errors
/// Returns a descriptive error string if launching the installer fails.
#[allow(clippy::too_many_lines)] // full end-to-end installer + post-install registration pipeline
pub fn run_installer_and_register_with_progress(
    dirs: &XdgDirs,
    inspection: &FileInspection,
    name: &str,
    engine: WindowsEngine,
    driver: GraphicsDriver,
    progress: &mut dyn FnMut(&str),
) -> Result<AppManifest, String> {
    progress("Preparing isolated application space…");
    let mut manifest = install_windows_app(dirs, inspection, name, engine, driver)?;
    let pfx = prefix_dir(dirs, &manifest.app_id);
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);
    provision::apply_runtime_components(dirs, &pfx, &manifest.runtime_verbs, &env, progress);
    if pfx.join("pfx/drive_c/Program Files/dotnet").exists() {
        env.insert("DOTNET_ROOT".to_owned(), "C:\\Program Files\\dotnet".to_owned());
    }

    let handled_clickonce = clickonce::install_clickonce_if_applicable(&inspection.source_path, &pfx, progress)?;
    let handled_apple = if handled_clickonce.is_some() {
        false
    } else {
        usbmux::install_apple_bundle_if_applicable(&inspection.source_path, &pfx, &env, progress)?
    };
    let status = if handled_clickonce.is_some() || handled_apple {
        None
    } else {
        let is_msi = matches!(inspection.binary_kind, Some(BinaryKind::Installer(InstallerFramework::Msi)))
            || inspection.source_path.extension().is_some_and(|e| e.eq_ignore_ascii_case("msi"));

        progress("Running setup — follow the installer window…");
        let mut cmd = Command::new(&runner.program);
        if is_msi {
            cmd.args(["msiexec", "/i"]).arg(unix_to_wine_path(&inspection.source_path.to_string_lossy()));
        } else {
            cmd.arg(&inspection.source_path);
        }
        if let Some(parent) = inspection.source_path.parent() {
            cmd.current_dir(parent);
        }
        disable_wine_coredumps();
        let st = cmd
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|err| format!("could not run installer: {err}"))?;
        Some(st)
    };

    progress("Finalizing installation & app shortcuts…");
    let mut shortcuts = if let Some(co) = handled_clickonce {
        vec![neodesk_compat_core::prefix::DiscoveredShortcut {
            name: co.name,
            executable: co.executable,
            args: co.args,
            working_dir: Some(co.working_dir),
        }]
    } else {
        discover_installed_shortcuts(&pfx)
    };
    // Only wait for wineserver if no installed app was found yet (e.g. two-stage Inno Setup /
    // InstallShield bootstrappers that exit immediately after spawning their child setup wizard).
    // Skipping wineserver -w when shortcuts already exist avoids blocking on apps auto-launched at
    // the end of setup ("Launch <App> now"), so the real .desktop entry registers immediately!
    if !handled_apple && shortcuts.is_empty() && !runner.is_umu {
        run_wineserver_wait(&env);
        shortcuts = discover_installed_shortcuts(&pfx);
    }

    if status.is_some_and(|s| !s.success()) && shortcuts.is_empty() {
        let _ = uninstall_app(&pfx);
        return Err("Installer closed before finishing setup.".to_owned());
    }

    if let Some(primary) = shortcuts.first() {
        manifest.executable = primary.executable.to_string_lossy().into_owned();
        manifest.args.clone_from(&primary.args);
        manifest.working_dir.clone_from(&primary.working_dir);
        manifest.name.clone_from(&primary.name);
        if let Ok(pe_info) = pe::inspect_path(&primary.executable) {
            if let Some(best_name) = pe_info.version.best_display_name() {
                best_name.clone_into(&mut manifest.name);
            }
            if let Some(icon) = pe_info.best_icon
                && let Ok(icon_path) = write_extracted_icon(dirs, &manifest.app_id, &icon)
            {
                manifest.icon_path = Some(icon_path);
            }
        }
        if let Some(desktop) = &manifest.desktop_entry {
            let _ = fs::write(desktop, render_desktop_entry(&manifest));
        }

        let apps_dir = dirs.data_home.join("applications");
        let _ = fs::create_dir_all(&apps_dir);
        for extra in shortcuts.iter().skip(1).take(8) {
            let extra_slug = sanitize_app_id(&format!("{}-{}", manifest.app_id, extra.name));
            let extra_icon = pe::inspect_path(&extra.executable)
                .ok()
                .and_then(|p| p.best_icon)
                .and_then(|ic| write_extracted_icon(dirs, &extra_slug, &ic).ok());
            if let Some(ref ic) = extra_icon {
                manifest.extra_icons.push(ic.clone());
            }
            let icon_line = extra_icon
                .as_ref()
                .or(manifest.icon_path.as_ref())
                .map_or_else(|| "application-x-ms-dos-executable".to_owned(), |p| p.to_string_lossy().into_owned());
            let wm_class = extra.executable.file_name().and_then(|n| n.to_str()).unwrap_or(&extra_slug);
            let escaped_exe = extra.executable.to_string_lossy().replace('"', "\\\"");
            let desktop_text = format!(
                "[Desktop Entry]\nType=Application\nName={}\nExec=neodesk-compat \"{}\"\nIcon={}\nCategories={}\nStartupWMClass={}\nX-NeoDesk-Compat=windows\n",
                extra.name,
                escaped_exe,
                icon_line,
                if manifest.is_game { "Game;" } else { "Utility;" },
                wm_class
            );
            let desktop_file = apps_dir.join(format!("neodesk-win-{extra_slug}.desktop"));
            if fs::write(&desktop_file, desktop_text).is_ok() {
                manifest.extra_desktop_entries.push(desktop_file);
            }
        }
        save_manifest(&pfx, &manifest).map_err(|err| format!("update manifest after install: {err}"))?;
    }

    Ok(manifest)
}

/// Run a Windows setup wizard (`.exe` installer or `.msi` package) without a progress callback.
///
/// # Errors
/// Returns a descriptive error string if launching the installer fails.
pub fn run_installer_and_register(
    dirs: &XdgDirs,
    inspection: &FileInspection,
    name: &str,
    engine: WindowsEngine,
    driver: GraphicsDriver,
) -> Result<AppManifest, String> {
    run_installer_and_register_with_progress(dirs, inspection, name, engine, driver, &mut |_| {})
}

/// Spawn a native Console ROM as a tracked child process, automatically provisioning any missing
/// console core / standalone runtime, controller profiles, and CRT/LCD shaders on first launch!
///
/// # Errors
/// Returns a clear user-facing error if provisioning or spawning fails.
pub fn spawn_rom_child_with_progress(
    dirs: &XdgDirs,
    settings: &RomSettings,
    progress: &mut dyn FnMut(&str),
) -> Result<(Child, RomLaunchPlan), String> {
    let plan = provision::ensure_rom_runtime(dirs, settings, progress)?;
    let (program, args) = plan.argv.split_first().ok_or_else(|| "empty ROM launch command".to_owned())?;
    if settings.game_mode {
        set_compositor_game_mode(true);
    }
    let mut cmd = Command::new(program);
    cmd.args(args);
    // Xenia Canary's Linux GTK3 window presents Vulkan swapchains via X11/XWayland; force GDK_BACKEND=x11
    // whenever XWayland DISPLAY is present so the Vulkan viewport renders instead of a blank GTK frame.
    if plan.engine_kind.starts_with("xenia") && std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        cmd.env("GDK_BACKEND", "x11");
    }
    // Dolphin's Qt6 frontend requires xcb (XWayland) for reliable external GL/Vulkan thread presentation.
    if plan.engine_kind == "dolphin-emu" && std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        cmd.env("QT_QPA_PLATFORM", "xcb");
    }
    // When running under an overridden XDG_DATA_HOME, still let `flatpak run` locate the user's
    // installed Flatpak runtimes in `$HOME/.local/share/flatpak`.
    if program == "flatpak"
        && std::env::var_os("FLATPAK_USER_DIR").is_none()
        && !dirs.data_home.join("flatpak/app").is_dir()
        && dirs.home.join(".local/share/flatpak/app").is_dir()
    {
        cmd.env("FLATPAK_USER_DIR", dirs.home.join(".local/share/flatpak"));
    }
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("could not launch {}: {err}", settings.display_name))?;
    Ok((child, plan))
}

/// Spawn a native Console ROM as a tracked child process for the Slide-Down Option Menu.
///
/// # Errors
/// Returns a clear user-facing error if no compatible system runtime can be provisioned.
pub fn spawn_rom_child(dirs: &XdgDirs, settings: &RomSettings) -> Result<(Child, RomLaunchPlan), String> {
    spawn_rom_child_with_progress(dirs, settings, &mut |_| {})
}

/// Launch an installed isolated Windows app cleanly (auto-provisioning runtime & re-applying
/// theme/HiDPI registry when updated).
///
/// # Errors
/// Returns an error if the manifest cannot be loaded or the runtime binary cannot be spawned.
pub fn launch_installed_app(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    launch_installed_app_with_args(dirs, app_id, &[])
}

/// Launch an installed isolated Windows app with optional extra CLI or URI arguments (e.g. `tel:`/`gomeet:`).
///
/// # Errors
/// Returns an error if the manifest cannot be loaded or the runtime binary cannot be spawned.
pub fn launch_installed_app_with_args(dirs: &XdgDirs, app_id: &str, extra_args: &[String]) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id);
    let mut manifest = load_manifest(&pfx).map_err(|err| format!("unknown Windows app '{app_id}': {err}"))?;
    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare prefix: {err}"))?;
    ensure_cloud_app_home_folders(&pfx, &dirs.home, &manifest.app_id);
    office_c2r::normalize_office_dll_overrides(&pfx, &mut manifest);
    refresh_neodesk_reg_if_changed(dirs, &pfx, &manifest);
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, &mut |_| {})?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, &mut |_| {});
    office_c2r::sync_office_vreg_if_needed(&pfx, &env, &mut |_| {});
    provision::apply_runtime_components(dirs, &pfx, &manifest.runtime_verbs, &env, &mut |_| {});
    if pfx.join("pfx/drive_c/Program Files/dotnet").exists() {
        env.insert("DOTNET_ROOT".to_owned(), "C:\\Program Files\\dotnet".to_owned());
    }
    if manifest.is_game {
        set_compositor_game_mode(true);
    }
    let mut argv = Vec::new();
    if manifest.show_fps_overlay && binary_in_path("mangohud") {
        argv.push("mangohud".to_owned());
    }
    argv.push(runner.program.clone());
    argv.push(manifest.executable);
    argv.extend(manifest.args.into_iter().filter(|a| !a.is_empty() && !a.contains('\0')));
    argv.extend(extra_args.iter().filter(|a| !a.is_empty() && !a.contains('\0')).cloned());
    disable_wine_coredumps();
    launching::spawn(&argv, Some(&env)).map_err(|err| format!("launch failed ({}): {err}", runner.program))
}

/// Run a low-priority, headless background update check for installed Adobe Creative Cloud / AGS
/// prefixes (`neodesk-adobe-update.service`, `H138`). Exits immediately with zero overhead when no
/// Adobe Creative Cloud prefix is installed.
#[must_use]
pub fn update_all_adobe_prefixes(dirs: &XdgDirs, quiet: bool) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let root = dirs.data_home.join("neodesk/compat/windows");
    let Ok(entries) = fs::read_dir(&root) else {
        return results;
    };
    for entry in entries.flatten() {
        let pfx = entry.path();
        if !pfx.is_dir() {
            continue;
        }
        let app_id = entry.file_name().to_string_lossy().into_owned();
        let candidates: [(&str, &[&str]); 4] = [
            (
                "pfx/drive_c/Program Files (x86)/Common Files/Adobe/Adobe Desktop Common/HDBox/Adobe Update Helper.exe",
                &["--checkUpdates"],
            ),
            ("pfx/drive_c/Program Files (x86)/Common Files/Adobe/ARM/1.0/AdobeARM.exe", &["/check"]),
            (
                "pfx/drive_c/Program Files (x86)/Common Files/Adobe/OOBE/PDApp/UWA/AAM Updates Notifier.exe",
                &["--silent"],
            ),
            (
                "pfx/drive_c/Program Files (x86)/Common Files/Adobe/Adobe Desktop Common/ADS/Adobe Desktop Service.exe",
                &["--silent"],
            ),
        ];
        let Some((target, args)) = candidates.into_iter().find_map(|(rel, args)| {
            let full = pfx.join(rel);
            full.is_file().then_some((full, args))
        }) else {
            continue;
        };
        let wine_pfx = pfx.join("pfx");
        if any_wine_process_in_prefix(&wine_pfx) {
            continue;
        }
        let manifest =
            load_manifest(&pfx).unwrap_or_else(|_| AppManifest { app_id: app_id.clone(), ..AppManifest::default() });
        let env = headless_wine_env(&build_windows_env(&manifest, &pfx));
        let ok = match Command::new("wine")
            .arg(&target)
            .args(args)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                let mut exited_ok = false;
                loop {
                    if let Ok(Some(status)) = child.try_wait() {
                        exited_ok = status.success();
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                if binary_in_path("wineserver") {
                    let _ = Command::new("wineserver")
                        .arg("-k")
                        .env_clear()
                        .envs(&env)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                exited_ok
            }
            Err(_) => false,
        };
        let msg = if ok {
            "Adobe background updater completed cleanly".to_owned()
        } else {
            "Adobe background updater check finished".to_owned()
        };
        if !quiet {
            let mut out = std::io::stdout().lock();
            let _ = std::io::Write::write_fmt(&mut out, format_args!("{app_id}: {msg}\n"));
        }
        results.push((app_id, msg));
    }
    results
}

pub(crate) fn any_wine_process_in_prefix(wine_pfx: &Path) -> bool {
    let target_pfx = wine_pfx.to_string_lossy();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        if let Ok(env_bytes) = fs::read(entry.path().join("environ")) {
            let env_str = String::from_utf8_lossy(&env_bytes);
            if env_str.split('\0').any(|kv| kv.strip_prefix("WINEPREFIX=").is_some_and(|v| v == target_pfx.as_ref())) {
                return true;
            }
        }
    }
    false
}

/// Update `neodesk.reg` after the user tweaks Display Pipeline or DPI inside the Slide-Down Option Menu.
///
/// # Errors
/// Returns a descriptive error on filesystem failure.
pub fn save_windows_settings(dirs: &XdgDirs, manifest: &AppManifest) -> Result<(), String> {
    let pfx = prefix_dir(dirs, &manifest.app_id);
    let reg = render_registry_patch_for_prefix(&pfx, manifest.driver, active_palette(dirs), manifest.dpi);
    fs::write(pfx.join("neodesk.reg"), reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
    let _ = fs::remove_file(pfx.join(".reg-applied"));
    save_manifest(&pfx, manifest).map_err(|err| format!("save manifest.toml: {err}"))
}

/// Extract the best embedded PE icon from an `.exe` and ALWAYS write a valid Freedesktop PNG
/// thumbnail (transcoding classic Win32 `.ico` / DIB resources headless via `gdk-pixbuf` with zero
/// display connection and downscaling to `max_size` when requested so `neodesk-explorer`'s `bwrap`
/// thumbnail sandbox accepts every `.exe`!).
///
/// # Errors
/// Returns a descriptive error if the binary has no embedded icon or cannot be encoded/written.
pub fn extract_exe_thumbnail(exe_path: &Path, out_path: &Path, max_size: Option<i32>) -> Result<(), String> {
    let info = pe::inspect_path(exe_path).map_err(|err| err.to_string())?;
    let icon = info.best_icon.ok_or_else(|| "no embedded icon found".to_owned())?;
    write_icon_as_png(&icon, out_path, max_size)
}

/// Regenerate `neodesk.reg` automatically whenever NeoDesk OS updates the base compatibility
/// registry policy (e.g., `WebView2` `AdditionalBrowserArguments`, `dcomp` overrides, theme palette)
/// so existing app prefixes stay up to date transparently on next launch.
fn refresh_neodesk_reg_if_changed(dirs: &XdgDirs, pfx: &Path, manifest: &AppManifest) {
    let reg_path = pfx.join("neodesk.reg");
    let desired = render_registry_patch_for_prefix(pfx, manifest.driver, active_palette(dirs), manifest.dpi);
    if fs::read_to_string(&reg_path).ok().as_deref() == Some(desired.as_str()) {
        return;
    }
    if fs::write(&reg_path, desired).is_ok() {
        let _ = fs::remove_file(pfx.join(".reg-applied"));
    }
}

pub(crate) fn sync_registry_if_needed(
    pfx: &Path,
    env: &HashMap<String, String>,
    is_umu: bool,
    progress: &mut dyn FnMut(&str),
) {
    let headless = headless_wine_env(env);
    if !is_umu && prefix_needs_headless_boot(pfx) {
        progress("Preparing application environment…");
        let boot_env = headless_wineboot_env(env);
        let fresh = !pfx.join("pfx/system.reg").is_file();
        let boot_arg = if fresh { "--init" } else { "-u" };
        let boot_bin = if binary_in_path("wineboot") { "wineboot" } else { "wine" };
        let mut cmd = Command::new(boot_bin);
        if boot_bin == "wine" {
            cmd.arg("wineboot");
        }
        let _ = cmd
            .arg(boot_arg)
            .env_clear()
            .envs(&boot_env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        run_wineserver_wait(&boot_env);
        // Force registry re-application after a fresh or upgraded prefix boot.
        let _ = fs::remove_file(pfx.join(".reg-applied"));
    }

    // Stage NeoDesk OS universal compatibility shims (Direct2D 1.1+ effects, DirectWrite Selawik/
    // Carlito/Caladea typography, WinRT statics, ole32/sppc/UIA) and fonts into EVERY Windows prefix.
    provision::stage_universal_shims_and_fonts(pfx);

    let reg = pfx.join("neodesk.reg");
    // If genuine Microsoft Core Fonts are present inside this prefix, replace Liberation fallback
    // aliases in neodesk.reg with deletions while preserving the active theme palette.
    if prefix_has_core_fonts(pfx)
        && let Ok(existing) = fs::read_to_string(&reg)
        && existing.contains("\"Arial\"=\"Liberation Sans\"")
    {
        let updated = existing
            .replace("\"Arial\"=\"Liberation Sans\"", "\"Arial\"=-")
            .replace("\"Times New Roman\"=\"Liberation Serif\"", "\"Times New Roman\"=-")
            .replace("\"Courier New\"=\"Liberation Mono\"", "\"Courier New\"=-");
        let _ = fs::write(&reg, updated);
        let _ = fs::remove_file(pfx.join(".reg-applied"));
    }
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
    // Always run regedit headlessly (no DISPLAY/WAYLAND_DISPLAY) with Mono/Gecko/winemenubuilder
    // disabled so no internal configuration window can ever appear on screen, and pass a Z:\ path
    // because regedit rejects leading-slash Unix paths.
    let had_running = any_wine_process_in_prefix(&pfx.join("pfx"));
    let applied = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(unix_to_wine_path(&reg.to_string_lossy()))
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    // Re-apply Office-specific registry policy after refreshing generic neodesk.reg so
    // Microsoft 365 keeps its global win10 version, ClearType font smoothing, and OneAuth keys.
    let office_reg = pfx.join("office_c2r.reg");
    if applied && office_reg.is_file() {
        let _ = Command::new("wine")
            .args(["regedit", "/s"])
            .arg(unix_to_wine_path(&office_reg.to_string_lossy()))
            .env_clear()
            .envs(&headless)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if !had_running {
        run_wineserver_wait(&headless);
    }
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

/// Atomically uninstall an isolated Windows app (removes prefix, `.desktop` files, and extracted icons).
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

/// Add a locally installed PC (Windows `.exe`) or native Linux game directly into NeoDesk Games.
///
/// # Errors
/// Returns a descriptive error if the name is empty, the executable does not exist, or saving fails.
pub fn add_local_game(
    dirs: &XdgDirs,
    name: &str,
    executable: &Path,
    is_native_linux: bool,
) -> Result<AppManifest, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("game name cannot be empty".to_owned());
    }
    if !executable.is_file() {
        return Err(format!("executable not found: {}", executable.display()));
    }
    let app_id = sanitize_app_id(clean);
    let pfx_root = prefix_dir(dirs, &app_id);
    fs::create_dir_all(&pfx_root).map_err(|err| format!("create game entry dir: {err}"))?;
    if !is_native_linux {
        ensure_isolated_library_link(&pfx_root).map_err(|err| format!("create isolated library: {err}"))?;
        sync_user_folder_links(&pfx_root, &dirs.home);
        let reg = render_registry_patch_with_dpi(GraphicsDriver::Wayland, active_palette(dirs), primary_monitor_dpi());
        fs::write(pfx_root.join("neodesk.reg"), reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
    }
    let icon_path = if !is_native_linux
        && let Ok(pe_info) = pe::inspect_path(executable)
        && let Some(icon) = pe_info.best_icon
    {
        write_extracted_icon(dirs, &app_id, &icon).ok()
    } else {
        None
    };
    let apps_dir = dirs.data_home.join("applications");
    let _ = fs::create_dir_all(&apps_dir);
    let desktop_path = apps_dir.join(format!("neodesk-win-{app_id}.desktop"));
    let manifest = AppManifest {
        app_id,
        name: clean.to_owned(),
        executable: executable.to_string_lossy().into_owned(),
        engine: if is_native_linux { WindowsEngine::Wine11 } else { WindowsEngine::GeProton },
        driver: GraphicsDriver::Wayland,
        desktop_entry: Some(desktop_path.clone()),
        icon_path,
        working_dir: executable.parent().map(Path::to_path_buf),
        is_game: true,
        is_native_linux,
        source: Some(if is_native_linux { "linux" } else { "local" }.to_owned()),
        ..AppManifest::default()
    };
    let _ = fs::write(&desktop_path, render_desktop_entry(&manifest));
    save_manifest(&pfx_root, &manifest).map_err(|err| format!("save manifest.toml: {err}"))?;
    Ok(manifest)
}

/// Toggle favorite flag for a NeoDesk-managed game or app.
///
/// # Errors
/// Returns an error if the manifest cannot be loaded or saved.
pub fn toggle_game_favorite(dirs: &XdgDirs, app_id: &str) -> Result<bool, String> {
    let pfx = prefix_dir(dirs, app_id);
    let mut manifest = load_manifest(&pfx).map_err(|err| format!("load game '{app_id}': {err}"))?;
    manifest.favorite = !manifest.favorite;
    save_manifest(&pfx, &manifest).map_err(|err| format!("save game '{app_id}': {err}"))?;
    Ok(manifest.favorite)
}

/// Install one on-demand Windows runtime component (`vcrun2022`, `d3dcompiler_47`, `dotnet48`,
/// `corefonts`, `dxvk`, `vkd3d`, etc.) into an installed game's isolated prefix.
///
/// # Errors
/// Returns an error if the app prefix does not exist or runtime provisioning fails.
pub fn install_runtime_component_for_app(
    dirs: &XdgDirs,
    app_id: &str,
    verb: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let pfx = prefix_dir(dirs, app_id);
    let mut manifest = load_manifest(&pfx).map_err(|err| format!("load game '{app_id}': {err}"))?;
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);
    let clean = verb.trim().to_owned();
    if clean.is_empty() {
        return Err("runtime component name cannot be empty".to_owned());
    }
    let _ = fs::remove_file(pfx.join(".verbs-applied"));
    provision::apply_runtime_components(dirs, &pfx, std::slice::from_ref(&clean), &env, progress);
    if !manifest.runtime_verbs.contains(&clean) {
        manifest.runtime_verbs.push(clean);
        let _ = save_manifest(&pfx, &manifest);
    }
    Ok(())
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

    fn minimal_pe64() -> Vec<u8> {
        let mut pe = vec![0_u8; 0x200];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664_u16.to_le_bytes());
        pe[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
        pe[0x98..0x9a].copy_from_slice(&0x020b_u16.to_le_bytes());
        pe[0x98 + 68..0x98 + 70].copy_from_slice(&2_u16.to_le_bytes());
        pe
    }

    #[test]
    fn installs_lists_and_atomically_uninstalls_windows_app_prefix() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let src_exe = tmp.path().join("My_Tool.exe");
        fs::write(&src_exe, minimal_pe64()).expect("write exe");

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
    fn portable_app_keeps_parent_working_dir_for_sibling_dlls() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let folder = tmp.path().join("PortableTool");
        fs::create_dir_all(&folder).expect("mkdir");
        let src_exe = folder.join("CoolApp.exe");
        fs::write(&src_exe, minimal_pe64()).expect("write exe");

        let inspected = inspect_file(&src_exe).expect("inspect");
        let manifest = prepare_portable_app(&dirs, &inspected).expect("prepare portable");
        assert_eq!(manifest.executable, src_exe.to_string_lossy());
        assert_eq!(manifest.working_dir.as_deref(), Some(folder.as_path()));
    }

    #[test]
    fn recipe_dll_overrides_apply_automatically_during_install() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = test_dirs(tmp.path());
        let src_exe = tmp.path().join("Ableton_Live_12_Suite_Installer.exe");
        fs::write(&src_exe, minimal_pe64()).expect("write exe");

        let inspected = inspect_file(&src_exe).expect("inspect PE");
        let recipe = inspected.recipe.expect("ableton recipe matched");
        assert_eq!(recipe.id, "ableton-live");

        let manifest =
            install_windows_app(&dirs, &inspected, "Ableton Live 12", recipe.engine, recipe.driver).expect("install");
        assert_eq!(manifest.dll_overrides.get("wineasio64").map(String::as_str), Some("builtin"));
        assert_eq!(manifest.dll_overrides.get("d3d11").map(String::as_str), Some("builtin"));
        assert_eq!(manifest.dll_overrides.get("dxgi").map(String::as_str), Some("builtin"));
        assert!(manifest.realtime_audio);
        let env = build_windows_env(&manifest, &prefix_dir(&dirs, &manifest.app_id));
        assert_eq!(env.get("NEUTRON_OWNED_SUBSURFACE").map(String::as_str), Some("0"));
        assert_eq!(env.get("WINE_D3D_CONFIG").map(String::as_str), Some("renderer=vulkan"));
        assert_eq!(env.get("WINE_LARGE_ADDRESS_AWARE").map(String::as_str), Some("0"));
    }

    #[test]
    fn headless_init_env_strips_all_display_vars_and_silences_dialogs() {
        let mut env = HashMap::new();
        env.insert("DISPLAY".to_owned(), ":0".to_owned());
        env.insert("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned());
        env.insert("WAYLAND_SOCKET".to_owned(), "42".to_owned());
        env.insert("WINEPREFIX".to_owned(), "/tmp/pfx".to_owned());
        let headless = headless_wine_env(&env);
        assert!(!headless.contains_key("DISPLAY"));
        assert!(!headless.contains_key("WAYLAND_DISPLAY"));
        assert!(!headless.contains_key("WAYLAND_SOCKET"));
        assert_eq!(headless.get("WINEPREFIX").map(String::as_str), Some("/tmp/pfx"));
        assert_eq!(headless.get("WINEDEBUG").map(String::as_str), Some("-all"));
        assert_eq!(headless.get("WINEDLLOVERRIDES").map(String::as_str), Some("mscoree,mshtml,winemenubuilder.exe="));
    }

    #[test]
    fn prefix_needs_headless_boot_detects_missing_system_reg_or_timestamp() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert!(prefix_needs_headless_boot(tmp.path()));
        let pfx = tmp.path().join("pfx");
        fs::create_dir_all(&pfx).expect("mkdir");
        fs::write(pfx.join("system.reg"), b"WINE REGISTRY").expect("sys");
        assert!(prefix_needs_headless_boot(tmp.path()), "missing .update-timestamp must trigger headless boot");
        fs::write(pfx.join(".update-timestamp"), b"1").expect("stamp");
        assert!(!prefix_needs_headless_boot(tmp.path()));
    }

    #[test]
    fn detects_rusticl_drivers_and_premiere_btw_guard() {
        let rusticl_only = vec!["rusticl.icd".to_owned()];
        let with_intel_neo = vec!["intel.icd".to_owned(), "rusticl.icd".to_owned()];
        assert_eq!(
            rusticl_enable_for_hardware(&[("0x8086".to_owned(), "0x87c0".to_owned())], &rusticl_only).as_deref(),
            Some("iris")
        );
        // Gen9.5 Amber Lake (0x87c0) still needs Rusticl iris even if intel-compute-runtime is installed.
        assert_eq!(
            rusticl_enable_for_hardware(&[("0x8086".to_owned(), "0x87c0".to_owned())], &with_intel_neo).as_deref(),
            Some("iris")
        );
        // Gen12+/Arc (e.g. 0x56a0) uses native intel-compute-runtime when intel.icd is present.
        assert_eq!(rusticl_enable_for_hardware(&[("0x8086".to_owned(), "0x56a0".to_owned())], &with_intel_neo), None);
        assert_eq!(
            rusticl_enable_for_hardware(&[("0x1002".to_owned(), "0x744c".to_owned())], &rusticl_only).as_deref(),
            Some("radeonsi")
        );
        assert_eq!(vkd3d_feature_level_for_hardware(&[("0x8086".to_owned(), "0x87c0".to_owned())]), Some("12_1"));
        assert_eq!(
            vkd3d_feature_level_for_hardware(&[
                ("0x8086".to_owned(), "0x87c0".to_owned()),
                ("0x10de".to_owned(), "0x2684".to_owned()),
            ]),
            None
        );
        assert_eq!(vkd3d_feature_level_for_hardware(&[("0x8086".to_owned(), "0x56a0".to_owned())]), None);

        let ppro = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Premiere Pro 2027".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Premiere Pro 2027\\Adobe Premiere Pro.exe".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_adobe_dva_manifest(&ppro));
        let env = build_windows_env(&ppro, Path::new("/tmp/ppro-test"));
        assert_eq!(env.get("NEUTRON_DISABLE_BTW").map(String::as_str), Some("1"));
        assert_eq!(env.get("NEUTRON_TILED_NOT_MAX").map(String::as_str), Some("0"));

        let ame = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Media Encoder 2027".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Media Encoder 2027\\Adobe Media Encoder.exe".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_adobe_dva_manifest(&ame));
        let ccd = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Creative Cloud".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Creative Cloud\\ACC\\Creative Cloud.exe".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_creative_cloud_desktop_manifest(&ccd));
        let lr = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Lightroom".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Lightroom CC\\lightroom.exe".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_adobe_lightroom_manifest(&lr));
        let lr_env = build_windows_env(&lr, Path::new("/tmp/lr-test"));
        assert_eq!(lr_env.get("NEUTRON_D2D_COLOR_MANAGEMENT").map(String::as_str), Some("1"));
        assert_eq!(env.get("NEUTRON_D2D_COLOR_MANAGEMENT"), None);

        let qb = AppManifest {
            app_id: "quickbooks-desktop".to_owned(),
            name: "QuickBooks Desktop 2020".to_owned(),
            executable: "C:\\Program Files (x86)\\Intuit\\QuickBooks 2020\\QBW32.EXE".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_quickbooks_manifest(&qb));
        let qb_env = build_windows_env(&qb, Path::new("/tmp/qb-test"));
        assert_eq!(qb_env.get("NEUTRON_OWNED_SUBSURFACE").map(String::as_str), Some("0"));
    }
}
