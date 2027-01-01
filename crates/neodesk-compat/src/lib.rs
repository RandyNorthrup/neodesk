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
mod font_names;
pub mod hub;
pub mod msstore;
pub mod office_c2r;
pub mod open_files;
pub mod pkgmgr;
pub mod provision;
pub mod runners;
pub mod script_runner;
pub mod usbmux;
pub mod vr;
pub mod window;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::UNIX_EPOCH;

pub use gtk::gdk_pixbuf::prelude::PixbufLoaderExt as _;
pub use neodesk_compat_core::ops::{
    FileInspection, capability_badges, discover_games, inspect_file, inspection_to_json, list_installed_apps,
};
use neodesk_compat_core::pe::{self, BinaryKind, InstallerFramework};
use neodesk_compat_core::prefix::{
    AppManifest, GraphicsDriver, Win32Palette, WindowsEngine, build_gamescope_args, build_launch_env,
    discover_installed_shortcuts, encode_reg_file_utf16le, ensure_cloud_app_home_folders, ensure_isolated_library_link,
    kernel_has_ntsync, load_manifest, prefix_dir, render_desktop_entry, render_registry_patch_with_dpi,
    repair_environment, resolve_effective_dpi, sanitize_app_id, save_manifest, sync_user_folder_links, uninstall_app,
    write_registry_patch,
};
use neodesk_compat_core::recipes;
use neodesk_compat_core::rom::{RomLaunchPlan, RomSettings};
use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::neodesk::{NeoDeskComp, Request as CompRequest};
use neodesk_core::config;
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::model as theme_model;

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
    write_registry_patch(&pfx_root.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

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
        dpi: 0,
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
    write_registry_patch(&pfx_root.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;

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
        dpi: 0,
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

/// Hardware-vendor native GPU compute/video DLL overrides matching `wine-neodesk`'s bundled
/// bridges (`nvapi64`, `nvofapi64`, `nvapi`, `nvcuda`, `nvcuda64`, `nvcuvid`, `nvencodeapi64`,
/// `nvoptix` on NVIDIA; `libmfx64-gen` on Intel; `amfrt64` on AMD) so creative apps such as
/// Adobe Creative Cloud automatically unlock CUDA, NVENC, NVDEC, `OptiX`, NVAPI, Quick Sync, and
/// AMF out of the box without per-app manual overrides.
fn hardware_gpu_dll_overrides(
    gpus: &[(String, String)],
    has_nvidiactl: bool,
) -> (bool, Vec<(&'static str, &'static str)>) {
    let has_nvidia = has_nvidiactl || gpus.iter().any(|(v, _)| v.trim().eq_ignore_ascii_case("0x10de"));
    let has_intel = gpus.iter().any(|(v, _)| v.trim().eq_ignore_ascii_case("0x8086"));
    let has_amd = gpus.iter().any(|(v, _)| v.trim().eq_ignore_ascii_case("0x1002"));
    let mut overrides = Vec::new();
    if has_nvidia {
        overrides.extend_from_slice(&[
            ("nvapi64", "native"),
            ("nvofapi64", "native"),
            ("nvapi", "native"),
            ("nvcuda", "native"),
            ("nvcuda64", "native"),
            ("nvcuvid", "native"),
            ("nvencodeapi64", "native"),
            ("nvoptix", "native"),
        ]);
    }
    if has_intel {
        overrides.push(("libmfx64-gen", "native"));
    }
    if has_amd {
        overrides.push(("amfrt64", "native"));
    }
    (has_nvidia, overrides)
}

fn apply_hardware_gpu_overrides(env: &mut HashMap<String, String>, drm_gpus: &[(String, String)]) {
    let (has_nvidia_gpu, hw_overrides) = hardware_gpu_dll_overrides(drm_gpus, Path::new("/dev/nvidiactl").exists());
    if has_nvidia_gpu {
        env.entry("DXVK_ENABLE_NVAPI".to_owned()).or_insert_with(|| "1".to_owned());
        env.entry("PROTON_ENABLE_NVAPI".to_owned()).or_insert_with(|| "1".to_owned());
    }
    if hw_overrides.is_empty() {
        return;
    }
    let entry = env.entry("WINEDLLOVERRIDES".to_owned()).or_default();
    for (dll, mode) in hw_overrides {
        let key_prefix = format!("{dll}=");
        if !entry.split(';').any(|part| part.trim().starts_with(&key_prefix)) {
            if !entry.is_empty() && !entry.ends_with(';') {
                entry.push(';');
            }
            entry.push_str(dll);
            entry.push('=');
            entry.push_str(mode);
        }
    }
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

fn is_nvidia_iray_app(manifest: &AppManifest, pfx: &Path) -> bool {
    let lower_exe = manifest.executable.to_ascii_lowercase();
    if lower_exe.contains("substance 3d") || lower_exe.contains("iray") {
        return true;
    }
    let wine_root = if pfx.join("pfx").is_dir() { pfx.join("pfx") } else { pfx.to_path_buf() };
    let exe_unix = if Path::new(&manifest.executable).is_absolute() {
        Some(PathBuf::from(&manifest.executable))
    } else {
        manifest
            .executable
            .strip_prefix("C:\\")
            .or_else(|| manifest.executable.strip_prefix("c:\\"))
            .or_else(|| manifest.executable.strip_prefix("C:/"))
            .or_else(|| manifest.executable.strip_prefix("c:/"))
            .map(|rest| wine_root.join("drive_c").join(rest.replace('\\', "/")))
    };
    exe_unix
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .is_some_and(|dir| dir.join("libneuray.dll").is_file() || dir.join("PlugIns/iray/libneuray.dll").is_file())
}

fn apply_nvidia_iray_guard(manifest: &AppManifest, pfx: &Path, env: &mut HashMap<String, String>) {
    // NVIDIA Iray (`libneuray.dll`, shipped in Substance 3D Painter/Designer/Stager) queries
    // NVAPI thermal/PCIe width APIs that return `NVAPI_NO_IMPLEMENTATION` under `dxvk-nvapi`
    // without `nvml.dll`, causing `Gpu_description_impl::get_name()` to return NULL (`strlen`
    // page fault). Disabling `nvapi64` when `nvml.dll` is absent lets Iray initialize CUDA
    // device 0 cleanly via `nvcuda.dll` + `nvoptix.dll` with zero crashes (`H174`).
    let wine_sys32 = if pfx.join("pfx").is_dir() {
        pfx.join("pfx/drive_c/windows/system32")
    } else {
        pfx.join("drive_c/windows/system32")
    };
    if is_nvidia_iray_app(manifest, pfx) && !wine_sys32.join("nvml.dll").is_file() {
        env.insert("DXVK_ENABLE_NVAPI".to_owned(), "0".to_owned());
        env.insert("PROTON_ENABLE_NVAPI".to_owned(), "0".to_owned());
        disable_dll_override(env, "nvapi64");
        disable_dll_override(env, "nvapi");
    }
}

fn disable_dll_override(env: &mut HashMap<String, String>, dll: &str) {
    let key_prefix = format!("{dll}=");
    let existing = env.remove("WINEDLLOVERRIDES").unwrap_or_default();
    let mut parts: Vec<String> = existing
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.starts_with(&key_prefix))
        .map(ToOwned::to_owned)
        .collect();
    parts.push(format!("{dll}=d"));
    env.insert("WINEDLLOVERRIDES".to_owned(), parts.join(";"));
}

fn is_non_utf8_locale(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "c" || lower == "posix" || !lower.contains("utf-8") && !lower.contains("utf8")
}

/// Guarantee a UTF-8 Unix locale so Windows installers and applications creating filenames with
/// non-ASCII Unicode characters (such as curly quotes in Reason 13's `Grime ‘n’ Garage.rsmeta`)
/// never fail `MoveFileW` with `ERROR_FILE_NOT_FOUND` under minimal/SSH/POSIX environments.
fn ensure_utf8_locale(env: &mut HashMap<String, String>) {
    let effective = env
        .get("LC_ALL")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| env.get("LC_CTYPE").filter(|v| !v.trim().is_empty()))
        .or_else(|| env.get("LANG").filter(|v| !v.trim().is_empty()));
    if effective.is_none_or(|v| is_non_utf8_locale(v)) {
        if env.get("LC_ALL").is_some_and(|v| is_non_utf8_locale(v)) {
            env.remove("LC_ALL");
        }
        env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
        env.insert("LC_CTYPE".to_owned(), "en_US.UTF-8".to_owned());
    }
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

/// Inspect any live `wineserver` already serving `wine_pfx` and return its display mode:
/// `Some((wayland_display, x11_display))` when a `wineserver` is active, or `None` when none runs.
fn active_prefix_wineserver_display(wine_pfx: &Path) -> Option<(Option<String>, Option<String>)> {
    let target_pfx = wine_pfx.to_string_lossy();
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let comm = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if comm.trim() != "wineserver" {
            continue;
        }
        let Ok(env_bytes) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        let env_str = String::from_utf8_lossy(&env_bytes);
        let mut matches_pfx = false;
        let mut wayland = None;
        let mut x11 = None;
        for kv in env_str.split('\0') {
            if let Some(v) = kv.strip_prefix("WINEPREFIX=") {
                if v == target_pfx.as_ref() {
                    matches_pfx = true;
                }
            } else if let Some(v) = kv.strip_prefix("WAYLAND_DISPLAY=") {
                if !v.is_empty() {
                    wayland = Some(v.to_owned());
                }
            } else if let Some(v) = kv.strip_prefix("DISPLAY=")
                && !v.is_empty()
            {
                x11 = Some(v.to_owned());
            }
        }
        if matches_pfx {
            return Some((wayland, x11));
        }
    }
    None
}

fn align_prefix_display_driver(
    manifest: &AppManifest,
    pfx: &Path,
    env: &mut HashMap<String, String>,
    host_display: Option<String>,
) {
    if is_creative_cloud_desktop_manifest(manifest) {
        if let Some(disp) = host_display.filter(|d| !d.is_empty()) {
            // Creative Cloud Desktop's CEF 116 shell renders via cross-process child HWND over
            // XWayland (`winex11.drv`); keep native creative apps on Wayland when CCD is closed.
            env.insert("DISPLAY".to_owned(), disp);
            env.remove("WAYLAND_DISPLAY");
        }
        return;
    }
    // If another app in this shared prefix (e.g. Creative Cloud Desktop) already started an X11
    // `wineserver`, inherit that `DISPLAY` so child apps (`sniffer.exe`, Photoshop, Premiere) can
    // initialize DXVK/Vulkan cleanly instead of failing `vkCreateInstance`. Conversely, if a
    // headless `wineboot`/`regedit` `wineserver` survived with neither display, kill it first.
    if let Some((ws_wayland, ws_x11)) = active_prefix_wineserver_display(&pfx.join("pfx")) {
        match (ws_wayland, ws_x11) {
            (None, Some(x11_disp)) => {
                env.insert("DISPLAY".to_owned(), x11_disp);
            }
            (None, None) => {
                stop_prefix_wineserver(pfx);
            }
            _ => {}
        }
    }
}

pub(crate) fn build_windows_env(manifest: &AppManifest, pfx: &Path) -> HashMap<String, String> {
    let host_display = std::env::var("DISPLAY").ok().filter(|d| !d.is_empty());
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
    apply_hardware_gpu_overrides(&mut env, &drm_gpus);
    apply_nvidia_iray_guard(manifest, pfx, &mut env);
    ensure_utf8_locale(&mut env);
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
    if manifest.enable_dxvk && !env.contains_key("DXVK_STATE_CACHE_PATH") {
        let cache_dir = pfx.parent().unwrap_or(pfx).join("dxvk-cache");
        let _ = fs::create_dir_all(&cache_dir);
        env.insert("DXVK_STATE_CACHE_PATH".to_owned(), cache_dir.to_string_lossy().into_owned());
    }
    env.entry("MESA_SHADER_CACHE_MAX_SIZE".to_owned()).or_insert_with(|| "4G".to_owned());
    env.entry("ANV_GPL".to_owned()).or_insert_with(|| "true".to_owned());
    env.entry("RADV_PERFTEST".to_owned()).or_insert_with(|| "gpl".to_owned());
    env.entry("NEODESK_FAST_DIRCACHE".to_owned()).or_insert_with(|| "1".to_owned());
    env.entry("NEODESK_FAST_REGCACHE".to_owned()).or_insert_with(|| "1".to_owned());
    env.entry("NEODESK_VIRTUAL_THP".to_owned()).or_insert_with(|| "1".to_owned());
    env.entry("GLIBC_TUNABLES".to_owned())
        .or_insert_with(|| "glibc.malloc.tcache_count=128:glibc.malloc.mmap_threshold=131072".to_owned());
    if manifest.enable_dxvk {
        match env.get_mut("DXVK_CONFIG") {
            Some(existing) if !existing.contains("dxvk.enableGraphicsPipelineLibrary") => {
                if !existing.is_empty() && !existing.trim_end().ends_with(';') {
                    existing.push_str("; ");
                }
                existing.push_str("dxvk.enableGraphicsPipelineLibrary = Auto");
            }
            Some(_) => {}
            None => {
                env.insert("DXVK_CONFIG".to_owned(), "dxvk.enableGraphicsPipelineLibrary = Auto".to_owned());
            }
        }
    }
    // On compact systems (<= 4 logical CPUs), cap per-device DXVK shader compiler threads to 1
    // for non-game desktop apps (e.g. Microsoft Outlook/Office, which create multiple D3D11
    // devices) so background pipeline compilation never starves interactive UI threads.
    let low_core_host = std::thread::available_parallelism().is_ok_and(|n| n.get() <= 4);
    if low_core_host && !manifest.is_game && manifest.enable_dxvk {
        match env.get_mut("DXVK_CONFIG") {
            Some(existing) if !existing.contains("dxvk.numCompilerThreads") => {
                if !existing.is_empty() && !existing.trim_end().ends_with(';') {
                    existing.push_str("; ");
                }
                existing.push_str("dxvk.numCompilerThreads = 1");
            }
            None => {
                env.insert("DXVK_CONFIG".to_owned(), "dxvk.numCompilerThreads = 1".to_owned());
            }
            _ => {}
        }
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
    align_prefix_display_driver(manifest, pfx, &mut env, host_display);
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
    manifest.args = open_files::windows_arguments(&pfx, extra_args);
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
    manifest.args = open_files::windows_arguments(&pfx, extra_args);
    Ok(manifest)
}

const WINESERVER_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);
const WINESERVER_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
const WINESERVER_KEEPALIVE_SECS: &str = "3";
const MIN_BASE_PREFIX_FREE_BYTES: u64 = 3 * 1024 * 1024 * 1024;

/// Shared pre-initialized golden Wine base prefix (`$XDG_DATA_HOME/neodesk/compat/.base-prefix`)
/// cloned via `cp -a --reflink=auto` when provisioning any new Windows app so setup skips the
/// 15–20 s `wineboot --init` step (`H146`).
#[must_use]
pub fn base_prefix_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join("compat/.base-prefix")
}

fn mtime_nanos(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

fn base_prefix_fingerprint() -> String {
    let inf = Path::new("/usr/share/wine/wine.inf");
    let inf_len = fs::metadata(inf).map_or(0, |m| m.len());
    let inf_mt = mtime_nanos(inf);
    let mono = u8::from(neodesk_compat_core::prefix::has_local_wine_mono());
    let shim = Path::new("/usr/share/neodesk/compat/shims/neodesk_compat_shim.dll");
    let shim_len = fs::metadata(shim).map_or(0, |m| m.len());
    let shim_mt = mtime_nanos(shim);
    let vcr = paths::resolve().is_ok_and(|d| {
        provision::runners_dir(&d).join("vcredist/extracted/x64/mfc140u.dll").is_file()
            && provision::runners_dir(&d).join("vcredist/extracted/x86/mfc140u.dll").is_file()
    });
    format!("v3|inf:{inf_len}:{inf_mt}|mono:{mono}|shim:{shim_len}:{shim_mt}|vcr:{}", u8::from(vcr))
}

fn has_enough_disk_for_base_prefix(parent: &Path) -> bool {
    let check_dir = if parent.is_dir() { parent } else { parent.parent().unwrap_or_else(|| Path::new("/")) };
    nix::sys::statvfs::statvfs(check_dir).is_ok_and(|st| {
        #[allow(clippy::unnecessary_cast)]
        let avail = (st.blocks_available() as u64).saturating_mul(st.fragment_size() as u64);
        avail >= MIN_BASE_PREFIX_FREE_BYTES
    })
}

fn base_dir_for_prefix(pfx: &Path) -> Option<PathBuf> {
    let windows_dir = pfx.parent()?;
    if windows_dir.file_name().and_then(|n| n.to_str()) != Some("windows") {
        return None;
    }
    Some(windows_dir.parent()?.join(".base-prefix"))
}

fn ensure_base_prefix_template<S: std::hash::BuildHasher>(
    base_dir: &Path,
    env: &HashMap<String, String, S>,
    progress: &mut dyn FnMut(&str),
) -> bool {
    let stamp = base_dir.join(".template-stamp");
    let wanted = base_prefix_fingerprint();
    if base_dir.join("pfx/system.reg").is_file()
        && base_dir.join("pfx/.update-timestamp").is_file()
        && fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == wanted)
    {
        return true;
    }
    let Some(parent) = base_dir.parent() else {
        return false;
    };
    if fs::create_dir_all(parent).is_err() || !has_enough_disk_for_base_prefix(parent) {
        return false;
    }
    progress("Preparing fast Windows base template…");
    let tmp_base = parent.join(format!(".base-prefix.tmp.{}", std::process::id()));
    let _ = paths::remove_tree(&tmp_base);
    let tmp_wine_pfx = tmp_base.join("pfx");
    if fs::create_dir_all(&tmp_wine_pfx).is_err() {
        return false;
    }
    let mut boot_env = headless_wineboot_env(env);
    boot_env.insert("WINEPREFIX".to_owned(), tmp_wine_pfx.to_string_lossy().into_owned());
    let boot_bin = if binary_in_path("wineboot") { "wineboot" } else { "wine" };
    let mut cmd = Command::new(boot_bin);
    if boot_bin == "wine" {
        cmd.arg("wineboot");
    }
    let booted = cmd
        .arg("--init")
        .env_clear()
        .envs(&boot_env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    run_wineserver_wait(&boot_env);
    if !booted || !tmp_wine_pfx.join("system.reg").is_file() {
        let _ = paths::remove_tree(&tmp_base);
        return false;
    }
    provision::stage_universal_shims_and_fonts(&tmp_base);
    if let Ok(resolved_dirs) = paths::resolve() {
        let _ = provision::stage_universal_vcredist(&resolved_dirs, &tmp_base, true);
    }
    // Pre-apply NeoDesk's default Wayland + active theme + active DPI registry policy directly
    // into `.base-prefix` ONCE so cloned prefixes whose `neodesk.reg` matches skip the 4.5 s
    // `regedit /s` + `wineserver -w` pass completely (`H146`).
    let palette = paths::resolve().ok().and_then(|d| active_palette(&d));
    let base_reg = render_registry_patch_with_dpi(GraphicsDriver::Wayland, palette, primary_monitor_dpi());
    let base_reg_path = tmp_base.join("neodesk.reg");
    if write_registry_patch(&base_reg_path, &base_reg).is_ok() {
        let mut reg_env = headless_wine_env(env);
        reg_env.insert("WINEPREFIX".to_owned(), tmp_wine_pfx.to_string_lossy().into_owned());
        let ok = provision::apply_registry_patch(&tmp_base, &reg_env);
        run_wineserver_wait(&reg_env);
        if !ok {
            let _ = fs::remove_file(&base_reg_path);
        }
    }
    let _ = fs::write(tmp_base.join(".template-stamp"), format!("{wanted}\n"));

    if base_dir.exists() {
        let old = parent.join(format!(".base-prefix.old.{}", std::process::id()));
        let _ = paths::remove_tree(&old);
        if fs::rename(base_dir, &old).is_ok() {
            let _ = paths::remove_tree(&old);
        }
    }
    if fs::rename(&tmp_base, base_dir).is_err() {
        let _ = paths::remove_tree(&tmp_base);
        return base_dir.join("pfx/system.reg").is_file();
    }
    true
}

fn clone_base_prefix_into<S: std::hash::BuildHasher>(
    pfx: &Path,
    base_dir: &Path,
    env: &HashMap<String, String, S>,
) -> bool {
    let dst_pfx = pfx.join("pfx");
    if dst_pfx.join("system.reg").is_file()
        || dst_pfx.join("drive_c/Program Files").is_dir()
        || dst_pfx.join("drive_c/Program Files (x86)").is_dir()
    {
        return false;
    }
    let src_pfx = base_dir.join("pfx");
    if !src_pfx.join("system.reg").is_file() {
        return false;
    }
    if !has_enough_disk_for_base_prefix(pfx) {
        return false;
    }
    let staging = pfx.join(format!(".pfx-clone.{}", std::process::id()));
    let _ = paths::remove_tree(&staging);
    let copied = Command::new("cp")
        .args(["-a", "--reflink=auto"])
        .arg(&src_pfx)
        .arg(&staging)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !copied || !staging.join("system.reg").is_file() {
        let _ = paths::remove_tree(&staging);
        return false;
    }
    if dst_pfx.exists() && paths::remove_tree(&dst_pfx).is_err() {
        let _ = paths::remove_tree(&staging);
        return false;
    }
    if fs::rename(&staging, &dst_pfx).is_err() {
        let _ = paths::remove_tree(&staging);
        return false;
    }
    let _ = ensure_isolated_library_link(pfx);
    if let Some(home) = env.get("HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(PathBuf::from)) {
        sync_user_folder_links(pfx, &home);
        if let Some(app_id) = pfx.file_name().and_then(|n| n.to_str()) {
            ensure_cloud_app_home_folders(pfx, &home, app_id);
        }
    }
    // If `.base-prefix` already applied the exact same `neodesk.reg` bytes, mark `.reg-applied`
    // immediately so the new app skips a redundant `regedit /s` + `wineserver -w` cycle.
    let base_reg = fs::read(base_dir.join("neodesk.reg")).ok();
    let app_reg = fs::read(pfx.join("neodesk.reg")).ok();
    if let (Some(b), Some(a)) = (base_reg, app_reg)
        && b == a
    {
        if let Err(err) = fs::write(pfx.join(".reg-applied"), b"ok\n") {
            let _ = std::io::Write::write_fmt(
                &mut std::io::stderr(),
                format_args!("neodesk-compat: could not write .reg-applied stamp: {err}\n"),
            );
        }
    } else if let Err(err) = fs::remove_file(pfx.join(".reg-applied"))
        && err.kind() != std::io::ErrorKind::NotFound
    {
        let _ = std::io::Write::write_fmt(
            &mut std::io::stderr(),
            format_args!("neodesk-compat: could not clear .reg-applied stamp: {err}\n"),
        );
    }
    true
}

/// Pre-warm the shared golden Windows base prefix template (`neodesk-compat --warm-base-prefix`)
/// so every subsequent Windows `.exe`/`.msi` installation clones cleanly in milliseconds (`H146`).
///
/// # Errors
/// Returns an error if Wine is unavailable or the template could not be initialized.
pub fn warm_base_prefix(dirs: &XdgDirs, progress: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    if !binary_in_path("wine") && !binary_in_path("wineboot") {
        return Err("NeoDesk Windows App Runtime is not installed".to_owned());
    }
    let base_dir = base_prefix_dir(dirs);
    let env: HashMap<String, String> = std::env::vars().collect();
    if ensure_base_prefix_template(&base_dir, &env, progress) {
        Ok(base_dir)
    } else {
        Err("could not initialize Windows app environment template (check free disk space)".to_owned())
    }
}

/// Keep a prefix's `wineserver` warm for 20 s after the last interactive window closes (0.0% idle
/// CPU) so re-launching apps or switching across multi-app suites (Word/Excel/Outlook/Adobe)
/// skips cold registry parsing and runs ~30× faster (`H146`).
fn warm_wineserver_keepalive<S: std::hash::BuildHasher>(pfx: &Path, env: &HashMap<String, String, S>) {
    if !binary_in_path("wineserver") || any_wine_process_in_prefix(&pfx.join("pfx")) {
        return;
    }
    let _ = Command::new("wineserver")
        .args(["-p", WINESERVER_KEEPALIVE_SECS])
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Cleanly terminate any resident keepalive `wineserver` for `pfx` before destructive repair/uninstall.
pub(crate) fn stop_prefix_wineserver(pfx: &Path) {
    let wine_pfx = pfx.join("pfx");
    if !wine_pfx.is_dir() || !binary_in_path("wineserver") {
        return;
    }
    let _ = Command::new("wineserver")
        .arg("-k")
        .env("WINEPREFIX", &wine_pfx)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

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
                // stop waiting rather than hanging the caller indefinitely. If this wait followed a
                // strictly headless `wineboot`/`regedit` pass (no display env), also tear down the
                // headless `wineserver` so the next interactive GUI app starts with a real display.
                let _ = child.kill();
                let _ = child.wait();
                let is_headless = env.get("WAYLAND_DISPLAY").is_none_or(String::is_empty)
                    && env.get("DISPLAY").is_none_or(String::is_empty);
                if is_headless {
                    let _ = Command::new("wineserver")
                        .arg("-k")
                        .env_clear()
                        .envs(env)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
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
    headless.insert("WINEBOOT_HIDE_DIALOG".to_owned(), "1".to_owned());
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

fn manifest_desktop_id(manifest: &AppManifest) -> String {
    manifest
        .desktop_entry
        .as_deref()
        .and_then(|p| neodesk_core::launching::desktop_id_from_entry(&p.to_string_lossy()))
        .unwrap_or_else(|| format!("neodesk-win-{}", manifest.app_id))
}

fn in_manifest_scope(manifest: &AppManifest) -> bool {
    let Some(unit) = neodesk_core::launching::current_cgroup_unit() else {
        return false;
    };
    let primary = manifest_desktop_id(manifest);
    if neodesk_core::launching::unit_matches_desktop_id(&unit, &primary) {
        return true;
    }
    manifest
        .extra_desktop_entries
        .iter()
        .any(|entry| neodesk_core::launching::unit_matches_desktop_id(&unit, &entry.to_string_lossy()))
}

fn scoped_command_for_manifest(
    manifest: &AppManifest,
    argv: &[String],
    env: &HashMap<String, String>,
) -> Result<Command, String> {
    let (prog, rest) = argv.split_first().ok_or_else(|| "empty launch command".to_owned())?;
    let user_systemd_ready = env
        .get("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .is_some_and(|dir| Path::new(dir).join("systemd/private").exists())
        && env.get("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty())
        && binary_in_path("systemd-run");
    let mut cmd = if !in_manifest_scope(manifest) && user_systemd_ready {
        let desktop_id = manifest_desktop_id(manifest);
        let mut sd = Command::new("systemd-run");
        sd.args(neodesk_core::launching::systemd_run_args(argv, Some(&desktop_id)));
        sd
    } else {
        let mut direct = Command::new(prog);
        direct.args(rest);
        direct
    };
    cmd.env_clear().envs(env);
    Ok(cmd)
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
    let mut cmd = scoped_command_for_manifest(manifest, &argv, &env)?;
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

/// Resolve the working directory for a Windows launch: use `manifest.working_dir` when present
/// and valid, otherwise automatically fall back to the executable's own directory (resolving both
/// host Unix paths and `C:\...` Windows paths inside `pfx/pfx/drive_c`) so apps that load relative
/// `locale/`, `data/`, or sibling DLLs (such as OBS Studio `bin/64bit/obs64.exe`) never fail (`H195`).
fn effective_working_dir(manifest: &AppManifest, pfx: &Path) -> Option<PathBuf> {
    if let Some(wd) = &manifest.working_dir
        && wd.is_dir()
    {
        return Some(wd.clone());
    }
    let raw = Path::new(&manifest.executable);
    if raw.is_absolute()
        && let Some(parent) = raw.parent()
        && parent.is_dir()
    {
        return Some(parent.to_path_buf());
    }
    let drive_c = pfx.join("pfx/drive_c");
    neodesk_compat_core::prefix::resolve_windows_path_in_drive_c(&drive_c, &manifest.executable)
        .and_then(|resolved| resolved.parent().map(Path::to_path_buf))
        .filter(|parent| parent.is_dir())
}

/// Returns `true` when `dir` is a shared OS/root directory whose children belong to unrelated
/// applications and must never be scanned upward as a single app's parent folder.
fn is_shared_root_dir(dir: &Path, drive_c: &Path) -> bool {
    if dir == drive_c || dir.parent().is_none() {
        return true;
    }
    if let Ok(rel) = dir.strip_prefix(drive_c) {
        let lower = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        matches!(lower.as_str(), "" | "program files" | "program files (x86)" | "windows" | "users" | "programdata")
    } else {
        let lower = dir.to_string_lossy().to_ascii_lowercase();
        matches!(lower.as_str(), "/" | "/home" | "/usr" | "/opt" | "/tmp" | "/var")
    }
}

/// Returns `true` when a subdirectory name should be skipped during recursive DLL discovery
/// (either non-library noise folders or foreign CPU architectures like `win-arm64`).
fn should_skip_dll_scan_dir(name: &str, in_runtimes: bool, target_is_64bit: bool) -> bool {
    let low = name.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "node_modules"
            | ".git"
            | "locales"
            | "translations"
            | "cache"
            | "gpucache"
            | "code cache"
            | "dawncache"
            | "shader"
            | "shaders"
            | "docs"
            | "doc"
            | "examples"
            | "samples"
            | "tests"
            | "test"
            | "man"
            | "share"
            | "arm64"
            | "aarch64"
            | "win-arm64"
            | "win-arm"
            | "arm"
    ) {
        return true;
    }
    if in_runtimes {
        if target_is_64bit && matches!(low.as_str(), "win-x86" | "x86" | "win32") {
            return true;
        }
        if !target_is_64bit && matches!(low.as_str(), "win-x64" | "x64" | "amd64" | "win64") {
            return true;
        }
    }
    false
}

/// Collect nested (up to depth 5) and sibling/parent subdirectories (capped at 24) around an
/// executable's directory that contain `.dll` files and format them as Windows paths for `WINEPATH`.
///
/// Many portable Windows applications (Qt6/Qt5, SDL2, OpenSSL, MinGW, `.NET` `runtimes/win-x64/native`,
/// `pywebview` `webview/lib/runtimes/win-x64/native`, Scoop/winget zips) place their primary `.exe`
/// in `bin/` or the app root while storing shared libraries in nested/sibling library folders;
/// automatically surfacing architecture-matched directories on `WINEPATH` eliminates
/// `err:module:import_dll` and `DllNotFoundException` (`WebView2Loader.dll`) failures with zero setup.
fn collect_app_dll_winepath(pfx: &Path, executable: &str) -> Vec<String> {
    let drive_c = pfx.join("pfx/drive_c");
    let exe_path = neodesk_compat_core::prefix::resolve_windows_path_in_drive_c(&drive_c, executable)
        .unwrap_or_else(|| PathBuf::from(executable));
    let Some(parent) = exe_path.parent().filter(|p| p.is_dir()) else {
        return Vec::new();
    };
    let target_is_64bit = pe::inspect_path(&exe_path).map_or(true, |info| info.is_64bit);
    let mut dirs_found: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut queue: std::collections::VecDeque<(PathBuf, usize, bool)> = std::collections::VecDeque::new();
    seen.insert(parent.to_path_buf());
    queue.push_back((parent.to_path_buf(), 0, false));

    // If the executable lives inside a nested `bin/` or arch folder (`App/bin/foo.exe`), also
    // check the immediate app root (`App/`) and its sibling library folders (`App/lib/`, etc.).
    if let Some(grandparent) = parent.parent().filter(|p| p.is_dir() && !is_shared_root_dir(p, &drive_c))
        && seen.insert(grandparent.to_path_buf())
    {
        queue.push_back((grandparent.to_path_buf(), 1, false));
    }

    while let Some((dir, depth, in_runtimes)) = queue.pop_front() {
        if dirs_found.len() >= 24 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut has_dll = false;
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if depth < 5 {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !should_skip_dll_scan_dir(&name, in_runtimes, target_is_64bit) {
                        let next_in_runtimes = in_runtimes || name.eq_ignore_ascii_case("runtimes");
                        subdirs.push((p, next_in_runtimes));
                    }
                }
            } else if !has_dll && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
                has_dll = true;
            }
        }
        if has_dll && dir != parent {
            dirs_found.push(dir);
        }
        subdirs.sort_by(|a, b| a.0.cmp(&b.0));
        for (sub, next_rt) in subdirs {
            if seen.insert(sub.clone()) {
                queue.push_back((sub, depth + 1, next_rt));
            }
        }
    }
    dirs_found
        .into_iter()
        .map(|d| {
            if let Ok(rel) = d.strip_prefix(&drive_c) {
                format!("C:\\{}", rel.to_string_lossy().replace('/', "\\"))
            } else {
                unix_to_wine_path(&d.to_string_lossy())
            }
        })
        .collect()
}

/// Optional OS-provided fallback MinGW runtime DLL directory (`/usr/share/neodesk/compat/runtime-fallback/{x64,x86}`),
/// appended strictly at the END of `WINEPATH` so app-bundled DLLs always take precedence while
/// portable apps missing `libgcc_s_seh-1.dll`, `libwinpthread-1.dll`, or `libstdc++-6.dll` still boot cleanly.
fn fallback_runtime_dll_winepath_with_root(pfx: &Path, executable: &str, fallback_root: &Path) -> Option<String> {
    let drive_c = pfx.join("pfx/drive_c");
    let exe_path = neodesk_compat_core::prefix::resolve_windows_path_in_drive_c(&drive_c, executable)
        .unwrap_or_else(|| PathBuf::from(executable));
    let is_64bit = pe::inspect_path(&exe_path).map_or(true, |info| info.is_64bit);
    let arch_dir = fallback_root.join(if is_64bit { "x64" } else { "x86" });
    arch_dir.is_dir().then(|| unix_to_wine_path(&arch_dir.to_string_lossy()))
}

/// Inject shared runtime environment variables (`DOTNET_ROOT`, `JAVA_HOME`, and `WINEPATH` with
/// JRE `bin/`, nested/sibling app DLL directories, and tail fallback runtime DLLs) into a Windows
/// launch environment.
fn inject_runtime_env_paths(pfx: &Path, executable: &str, env: &mut HashMap<String, String>) {
    inject_runtime_env_paths_with_fallback(
        pfx,
        executable,
        env,
        Path::new("/usr/share/neodesk/compat/runtime-fallback"),
    );
}

fn inject_runtime_env_paths_with_fallback(
    pfx: &Path,
    executable: &str,
    env: &mut HashMap<String, String>,
    fallback_root: &Path,
) {
    let drive_c = pfx.join("pfx/drive_c");
    if drive_c.join("Program Files/dotnet").exists() {
        env.insert("DOTNET_ROOT".to_owned(), "C:\\Program Files\\dotnet".to_owned());
    }
    let mut extra_paths = Vec::new();
    if drive_c.join("Program Files/Java/jre/bin/java.exe").is_file() {
        env.insert("JAVA_HOME".to_owned(), "C:\\Program Files\\Java\\jre".to_owned());
        extra_paths.push("C:\\Program Files\\Java\\jre\\bin".to_owned());
    }
    let wv2_root = drive_c.join("Program Files (x86)/Microsoft/EdgeWebView/Application");
    if let Ok(entries) = fs::read_dir(&wv2_root)
        && let Some(ver_dir) = entries.flatten().map(|e| e.path()).find(|p| p.join("msedgewebview2.exe").is_file())
        && let Some(ver_name) = ver_dir.file_name().and_then(|n| n.to_str())
    {
        env.entry("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER".to_owned())
            .or_insert_with(|| format!("C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\{ver_name}"));
        env.entry("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS".to_owned())
            .or_insert_with(|| "--no-sandbox --disable-gpu-sandbox".to_owned());
    }
    let exe_host_path = neodesk_compat_core::prefix::resolve_windows_path_in_drive_c(&drive_c, executable)
        .unwrap_or_else(|| PathBuf::from(executable));
    if exe_host_path
        .parent()
        .is_some_and(|dir| dir.join("Qt6WebEngineCore.dll").is_file() || dir.join("Qt5WebEngineCore.dll").is_file())
    {
        env.entry("QTWEBENGINE_DISABLE_SANDBOX".to_owned()).or_insert_with(|| "1".to_owned());
        env.entry("QTWEBENGINE_CHROMIUM_FLAGS".to_owned())
            .or_insert_with(|| "--no-sandbox --disable-gpu-sandbox".to_owned());
    }
    extra_paths.extend(collect_app_dll_winepath(pfx, executable));
    let existing = env.get("WINEPATH").filter(|s| !s.is_empty()).cloned();
    if let Some(ex) = existing {
        extra_paths.push(ex);
    }
    if let Some(fb) = fallback_runtime_dll_winepath_with_root(pfx, executable, fallback_root) {
        extra_paths.push(fb);
    }
    if !extra_paths.is_empty() {
        env.insert("WINEPATH".to_owned(), extra_paths.join(";"));
    }
}

/// Assemble the effective runtime component verbs for a Windows launch, self-healing pre-existing
/// `.NET 6–10` prefixes (gated by a one-time stamp) and staging NeoDesk's bundled `DirectComposition`
/// DXVK DLLs for all DXVK-enabled apps when `/usr/lib/wine/dxvk` is present on disk (`H163`/`H166`).
fn effective_launch_runtime_verbs(
    pfx: &Path,
    manifest: &AppManifest,
    normalized_manifest: &mut AppManifest,
    bundled_dxvk_ready: bool,
) -> Vec<String> {
    let mut verbs = manifest.runtime_verbs.clone();
    let dotnet_dir = pfx.join("pfx/drive_c/Program Files/dotnet");
    let dotnet_checked = pfx.join(".dotnet-checked");
    if !dotnet_dir.exists()
        && !dotnet_checked.exists()
        && !verbs.iter().any(|v| v.to_ascii_lowercase().starts_with("dotnetdesktop"))
    {
        let target_exe = Path::new(&manifest.executable);
        if target_exe.is_file()
            && let Ok(info) = pe::inspect_path(target_exe)
            && let Some(major) = info.dotnet_desktop_major
        {
            let verb = format!("dotnetdesktop{major}");
            verbs.push(verb.clone());
            normalized_manifest.runtime_verbs.push(verb);
            let _ = save_manifest(pfx, normalized_manifest);
        }
        let _ = fs::write(&dotnet_checked, b"1\n");
    }
    let wv2_checked = pfx.join(".webview2-checked");
    if !wv2_checked.exists() && !verbs.iter().any(|v| v.eq_ignore_ascii_case("webview2")) {
        let drive_c = pfx.join("pfx/drive_c");
        let target_exe = neodesk_compat_core::prefix::resolve_windows_path_in_drive_c(&drive_c, &manifest.executable)
            .unwrap_or_else(|| PathBuf::from(&manifest.executable));
        let imports_wv2 = target_exe.is_file()
            && pe::inspect_path(&target_exe)
                .is_ok_and(|info| info.imported_dlls.iter().any(|d| d == "webview2loader.dll"));
        let tree_has_wv2 =
            target_exe.parent().filter(|p| p.is_dir()).is_some_and(|dir| pkgmgr::dir_references_webview2(dir, 5));
        if imports_wv2 || tree_has_wv2 {
            verbs.push("webview2".to_owned());
            if !normalized_manifest.runtime_verbs.iter().any(|v| v.eq_ignore_ascii_case("webview2")) {
                normalized_manifest.runtime_verbs.push("webview2".to_owned());
                let _ = save_manifest(pfx, normalized_manifest);
            }
        }
        let _ = fs::write(&wv2_checked, b"1\n");
    }
    if manifest.enable_dxvk
        && (manifest.is_game || bundled_dxvk_ready)
        && !verbs.iter().any(|v| v.eq_ignore_ascii_case("dxvk"))
    {
        verbs.push("dxvk".to_owned());
        if !normalized_manifest.runtime_verbs.iter().any(|v| v.eq_ignore_ascii_case("dxvk")) {
            normalized_manifest.runtime_verbs.push("dxvk".to_owned());
        }
    }
    if manifest.is_game && manifest.enable_vkd3d && !verbs.iter().any(|v| v.eq_ignore_ascii_case("vkd3d")) {
        verbs.push("vkd3d".to_owned());
        if !normalized_manifest
            .runtime_verbs
            .iter()
            .any(|v| v.eq_ignore_ascii_case("vkd3d") || v.eq_ignore_ascii_case("vkd3d-proton"))
        {
            normalized_manifest.runtime_verbs.push("vkd3d".to_owned());
        }
    }
    verbs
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

    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare app environment: {err}"))?;
    ensure_cloud_app_home_folders(&pfx, &dirs.home, &manifest.app_id);
    let mut normalized_manifest = manifest.clone();
    office_c2r::normalize_office_dll_overrides(&pfx, &mut normalized_manifest);
    refresh_neodesk_reg_if_changed(dirs, &pfx, &normalized_manifest);
    // Compute effective launch verbs BEFORE `build_windows_env` so `WINEDLLOVERRIDES` receives
    // `d3d9,d3d10core,d3d11,dxgi=native,builtin` whenever bundled DXVK is staged (`H166`).
    let bundled_dxvk_ready = Path::new("/usr/lib/wine/dxvk/x86_64-windows").is_dir();
    let verbs = effective_launch_runtime_verbs(&pfx, manifest, &mut normalized_manifest, bundled_dxvk_ready);
    let mut env = build_windows_env(&normalized_manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &normalized_manifest, progress)?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);
    office_c2r::sync_office_vreg_if_needed(&pfx, &env, progress);
    let _ = provision::stage_universal_vcredist(dirs, &pfx, true);
    provision::apply_runtime_components(dirs, &pfx, &verbs, &env, progress);
    inject_runtime_env_paths(&pfx, &normalized_manifest.executable, &mut env);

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

    // Use env_clear() + envs(&env) so explicitly removed keys (such as DISPLAY when running on
    // native Wayland) are never silently inherited from the parent desktop session.
    let mut cmd = scoped_command_for_manifest(&normalized_manifest, &argv, &env)?;
    if let Some(wd) = effective_working_dir(&normalized_manifest, &pfx) {
        cmd.current_dir(wd);
    }
    if manifest.is_game && manifest.enable_gamemode {
        set_compositor_game_mode(true);
    }
    if !runner.is_umu && !is_msi && !is_batch {
        warm_wineserver_keepalive(&pfx, &env);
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
    let bundled_dxvk_ready = Path::new("/usr/lib/wine/dxvk/x86_64-windows").is_dir();
    let mut normalized_manifest = manifest.clone();
    let verbs = effective_launch_runtime_verbs(&pfx, &manifest, &mut normalized_manifest, bundled_dxvk_ready);
    manifest = normalized_manifest;
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, progress)?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, progress);
    let _ = provision::stage_universal_vcredist(dirs, &pfx, true);
    provision::apply_runtime_components(dirs, &pfx, &verbs, &env, progress);
    inject_runtime_env_paths(&pfx, &inspection.source_path.to_string_lossy(), &mut env);

    let handled_clickonce = clickonce::install_clickonce_if_applicable(&inspection.source_path, &pfx, progress)?;
    let is_msix = matches!(inspection.binary_kind, Some(BinaryKind::Installer(InstallerFramework::Msix)))
        || inspection.source_path.extension().is_some_and(|e| {
            e.eq_ignore_ascii_case("msix")
                || e.eq_ignore_ascii_case("appx")
                || e.eq_ignore_ascii_case("msixbundle")
                || e.eq_ignore_ascii_case("appxbundle")
        });
    let handled_msix = if handled_clickonce.is_none() && is_msix {
        progress("Unpacking Windows application package…");
        Some(pkgmgr::install_local_msix_into_prefix(&inspection.source_path, &pfx, &manifest.app_id, &manifest.name)?)
    } else {
        None
    };
    let handled_apple = if handled_clickonce.is_some() || handled_msix.is_some() {
        false
    } else {
        usbmux::install_apple_bundle_if_applicable(&inspection.source_path, &pfx, &env, progress)?
    };
    let status = if handled_clickonce.is_some() || handled_msix.is_some() || handled_apple {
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
    } else if let Some(msix_shortcut) = handled_msix {
        vec![msix_shortcut]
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
    if !runner.is_umu {
        sync_wow64_com_registrations(&pfx, &env);
    }

    if status.is_some_and(|s| !s.success()) && shortcuts.is_empty() {
        let _ = uninstall_app(&pfx);
        return Err("Installer closed before finishing setup.".to_owned());
    }

    if let Some(primary) = shortcuts.first() {
        manifest.executable = primary.executable.to_string_lossy().into_owned();
        manifest.args.clone_from(&primary.args);
        manifest.working_dir = primary
            .working_dir
            .clone()
            .filter(|d| d.is_dir())
            .or_else(|| primary.executable.parent().map(Path::to_path_buf));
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
            let escaped_exe = extra.executable.to_string_lossy().replace('"', "\\\"").replace('%', "%%");
            let desktop_text = format!(
                "[Desktop Entry]\nType=Application\nName={}\nExec=neodesk-compat --launch-in {} \"{}\"\nIcon={}\nCategories={}\nStartupWMClass={}\nX-NeoDesk-Compat=windows\n",
                extra.name,
                manifest.app_id,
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
        open_files::refresh_later(&manifest.app_id);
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
    ensure_isolated_library_link(&pfx).map_err(|err| format!("prepare app environment: {err}"))?;
    ensure_cloud_app_home_folders(&pfx, &dirs.home, &manifest.app_id);
    office_c2r::normalize_office_dll_overrides(&pfx, &mut manifest);
    refresh_neodesk_reg_if_changed(dirs, &pfx, &manifest);
    let bundled_dxvk_ready = Path::new("/usr/lib/wine/dxvk/x86_64-windows").is_dir();
    let mut normalized_manifest = manifest.clone();
    let verbs = effective_launch_runtime_verbs(&pfx, &manifest, &mut normalized_manifest, bundled_dxvk_ready);
    manifest = normalized_manifest;
    let mut env = build_windows_env(&manifest, &pfx);
    let runner = provision::ensure_windows_runtime(dirs, &manifest, &mut |_| {})?;
    env.extend(runner.extra_env);
    sync_registry_if_needed(&pfx, &env, runner.is_umu, &mut |_| {});
    office_c2r::sync_office_vreg_if_needed(&pfx, &env, &mut |_| {});
    let _ = provision::stage_universal_vcredist(dirs, &pfx, true);
    provision::apply_runtime_components(dirs, &pfx, &verbs, &env, &mut |_| {});
    inject_runtime_env_paths(&pfx, &manifest.executable, &mut env);
    // Detached CLI launches (`launch_installed_app_with_args`) return immediately without waiting for
    // child exit, so they must not strand compositor Game Mode enabled after the app closes (`H299`).
    // Tracked sessions (`spawn_windows_child_with_progress` / `barmenu.rs`) enable and restore Game Mode cleanly.
    let mut argv = Vec::new();
    if manifest.show_fps_overlay && binary_in_path("mangohud") {
        argv.push("mangohud".to_owned());
    }
    argv.push(runner.program.clone());
    argv.push(manifest.executable.clone());
    let exe_lower = manifest.executable.to_ascii_lowercase();
    let is_resolume_app = (exe_lower.ends_with("\\arena.exe")
        || exe_lower.ends_with("/arena.exe")
        || exe_lower.ends_with("\\avenue.exe")
        || exe_lower.ends_with("/avenue.exe"))
        && exe_lower.contains("resolume");
    if is_resolume_app && !manifest.args.iter().any(|a| a.eq_ignore_ascii_case("--nosplash")) {
        argv.push("--nosplash".to_owned());
    }
    argv.extend(manifest.args.iter().filter(|a| !a.is_empty() && !a.contains('\0')).cloned());
    let extra_args = open_files::windows_arguments(&pfx, extra_args);
    argv.extend(extra_args.into_iter().filter(|a| !a.is_empty() && !a.contains('\0')));
    if !runner.is_umu {
        warm_wineserver_keepalive(&pfx, &env);
    }
    disable_wine_coredumps();
    let mut cmd = scoped_command_for_manifest(&manifest, &argv, &env)?;
    if let Some(wd) = effective_working_dir(&manifest, &pfx) {
        cmd.current_dir(wd);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| format!("launch failed ({}): {err}", runner.program))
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
    let Ok(entries) = fs::read_dir("/proc") else { return false };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .any(|pid| is_wine_process_in_prefix(pid, wine_pfx))
}

pub(crate) fn is_wine_process_in_prefix(pid: u32, wine_pfx: &Path) -> bool {
    let wine_pfx = wine_pfx.to_string_lossy();
    fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| {
        String::from_utf8_lossy(&env).split('\0').any(|kv| kv.strip_prefix("WINEPREFIX=") == Some(wine_pfx.as_ref()))
    })
}

/// Keep `office_c2r.reg`'s `LogPixels` and `FontSmoothingType` in sync with `effective_dpi` while
/// preserving all other Click-to-Run and identity settings verbatim.
fn sync_office_reg_dpi(pfx: &Path, effective_dpi: u32) -> bool {
    let office_reg = pfx.join("office_c2r.reg");
    let Ok(existing) = fs::read_to_string(&office_reg) else {
        return false;
    };
    let clean_dpi = effective_dpi.clamp(96, 288);
    let desired_dpi_line = format!("\"LogPixels\"=dword:{clean_dpi:08x}");
    let smoothing_type = if clean_dpi >= 144 { 1_u32 } else { 2_u32 };
    let desired_smooth_line = format!("\"FontSmoothingType\"=dword:{smoothing_type:08x}");
    let mut updated = String::with_capacity(existing.len());
    let mut changed = false;
    for raw_line in existing.split_inclusive('\n') {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        let ending = &raw_line[trimmed.len()..];
        if trimmed.starts_with("\"LogPixels\"=dword:") {
            if trimmed != desired_dpi_line {
                changed = true;
            }
            updated.push_str(&desired_dpi_line);
            updated.push_str(ending);
        } else if trimmed.starts_with("\"FontSmoothingType\"=dword:") {
            if trimmed != desired_smooth_line {
                changed = true;
            }
            updated.push_str(&desired_smooth_line);
            updated.push_str(ending);
        } else {
            updated.push_str(raw_line);
        }
    }
    changed && fs::write(&office_reg, updated).is_ok()
}

/// Update `neodesk.reg` after the user tweaks Display Pipeline or DPI inside the Slide-Down Option Menu.
///
/// # Errors
/// Returns a descriptive error on filesystem failure.
pub fn save_windows_settings(dirs: &XdgDirs, manifest: &AppManifest) -> Result<(), String> {
    let pfx = prefix_dir(dirs, &manifest.app_id);
    let effective_dpi = resolve_effective_dpi(manifest.dpi, primary_monitor_dpi());
    let reg = render_registry_patch_with_dpi(manifest.driver, active_palette(dirs), effective_dpi);
    write_registry_patch(&pfx.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
    let _ = sync_office_reg_dpi(&pfx, effective_dpi);
    let _ = fs::remove_file(pfx.join(".reg-applied"));
    let _ = fs::remove_file(pfx.join("pfx/.neutron-maximized-inset"));
    let _ = fs::remove_file(pfx.join("pfx/.neutron-popup-area"));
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

/// Regenerate `neodesk.reg` (and sync `office_c2r.reg` DPI/font smoothing) automatically whenever
/// NeoDesk OS updates the base compatibility registry policy or the active display scale changes
/// so existing app prefixes stay crisp and up to date transparently on next launch.
fn refresh_neodesk_reg_if_changed(dirs: &XdgDirs, pfx: &Path, manifest: &AppManifest) {
    let effective_dpi = resolve_effective_dpi(manifest.dpi, primary_monitor_dpi());
    let reg_path = pfx.join("neodesk.reg");
    let desired = render_registry_patch_with_dpi(manifest.driver, active_palette(dirs), effective_dpi);
    let desired_bytes = encode_reg_file_utf16le(&desired);
    let neodesk_changed = fs::read(&reg_path).ok().as_deref() != Some(desired_bytes.as_slice());
    let office_changed = sync_office_reg_dpi(pfx, effective_dpi);
    if !neodesk_changed && !office_changed {
        return;
    }
    if !neodesk_changed || fs::write(&reg_path, desired_bytes).is_ok() {
        let _ = fs::remove_file(pfx.join(".reg-applied"));
        let _ = fs::remove_file(pfx.join("pfx/.neutron-maximized-inset"));
        let _ = fs::remove_file(pfx.join("pfx/.neutron-popup-area"));
    }
}

const PRESERVED_CORE_FONTS: [&str; 22] = [
    "arial.ttf",
    "arialbd.ttf",
    "arialbi.ttf",
    "ariali.ttf",
    "ariblk.ttf",
    "cour.ttf",
    "courbd.ttf",
    "courbi.ttf",
    "couri.ttf",
    "times.ttf",
    "timesbd.ttf",
    "timesbi.ttf",
    "timesi.ttf",
    "verdana.ttf",
    "verdanab.ttf",
    "verdanai.ttf",
    "verdanaz.ttf",
    "georgia.ttf",
    "trebuc.ttf",
    "comic.ttf",
    "impact.ttf",
    "tahoma.ttf",
];

fn snapshot_genuine_core_fonts(pfx: &Path) -> Vec<(String, Vec<u8>)> {
    let fonts_dir = pfx.join("pfx/drive_c/windows/Fonts");
    let mut saved = Vec::new();
    for name in PRESERVED_CORE_FONTS {
        let path = fonts_dir.join(name);
        if !provision::is_stand_in_font(&path)
            && let Ok(bytes) = fs::read(&path)
        {
            saved.push((name.to_owned(), bytes));
        }
    }
    saved
}

fn purge_stale_adobe_font_caches(pfx: &Path) {
    let users_dir = pfx.join("pfx/drive_c/users");
    let Ok(users) = fs::read_dir(&users_dir) else {
        return;
    };
    for user in users.flatten() {
        let local = user.path().join("AppData/Local");
        for root in [local.join("Adobe/TypeSupport"), local.join("Temp/Adobe")] {
            purge_adobe_fnt_lst_recursive(&root, 4);
        }
    }
}

fn purge_adobe_fnt_lst_recursive(dir: &Path, depth: u8) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            purge_adobe_fnt_lst_recursive(&path, depth - 1);
        } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lst"))
            && path.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                let lower = name.to_ascii_lowercase();
                lower.starts_with("adobefnt") || lower.starts_with("adobe_pdflfonts")
            })
        {
            let _ = fs::remove_file(&path);
        }
    }
}

fn restore_genuine_core_fonts(pfx: &Path, saved: &[(String, Vec<u8>)]) {
    if saved.is_empty() {
        return;
    }
    let fonts_dir = pfx.join("pfx/drive_c/windows/Fonts");
    let mut restored_any = false;
    for (name, bytes) in saved {
        let path = fonts_dir.join(name);
        let needs_restore = fs::metadata(&path).map_or(true, |m| m.len() != bytes.len() as u64);
        if needs_restore && fs::write(&path, bytes).is_ok() {
            restored_any = true;
        }
    }
    if restored_any {
        purge_stale_adobe_font_caches(pfx);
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
        let fresh = !pfx.join("pfx/system.reg").is_file();
        let cloned = fresh
            && base_dir_for_prefix(pfx).is_some_and(|base_dir| {
                ensure_base_prefix_template(&base_dir, env, progress) && clone_base_prefix_into(pfx, &base_dir, env)
            });
        if !cloned {
            let preserved_fonts = if fresh { Vec::new() } else { snapshot_genuine_core_fonts(pfx) };
            let boot_env = headless_wineboot_env(env);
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
            restore_genuine_core_fonts(pfx, &preserved_fonts);
            // Force registry re-application after a fresh or upgraded prefix boot.
            let _ = fs::remove_file(pfx.join(".reg-applied"));
        }
    }

    // Stage NeoDesk OS universal compatibility shims (Direct2D 1.1+ effects, DirectWrite Selawik/
    // Carlito/Caladea typography, WinRT statics, ole32/sppc/UIA) and fonts into EVERY Windows prefix.
    provision::stage_universal_shims_and_fonts(pfx);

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
    // Always run regedit headlessly (no DISPLAY/WAYLAND_DISPLAY) with Mono/Gecko/winemenubuilder
    // disabled so no internal configuration window can ever appear on screen.
    let had_running = any_wine_process_in_prefix(&pfx.join("pfx"));
    let applied = provision::apply_registry_patch(pfx, &headless);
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
    if !is_umu {
        sync_wow64_com_registrations(pfx, env);
    }
}

fn system_reg_fingerprint(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    Some(format!("{}:{mtime}", meta.len()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClsidSection {
    Other,
    Clsid64Inproc,
    Clsid64ProgId,
    Clsid32Inproc,
    Clsid32ProgId,
}

fn parse_clsid_section_header(rest: &str) -> (ClsidSection, Option<(&str, String)>) {
    let Some(header) = rest.split(']').next() else {
        return (ClsidSection::Other, None);
    };
    let lower = header.to_ascii_lowercase();
    if let Some(after) = lower.strip_prefix("software\\\\classes\\\\clsid\\\\") {
        if let Some(guid_end) = after.find("\\\\") {
            let sub = &after[guid_end + 2..];
            let sec = match sub {
                "inprocserver32" => ClsidSection::Clsid64Inproc,
                "progid" => ClsidSection::Clsid64ProgId,
                _ => ClsidSection::Other,
            };
            if sec != ClsidSection::Other {
                let orig_guid = &header["software\\\\classes\\\\clsid\\\\".len()..][..guid_end];
                if orig_guid.starts_with('{') && orig_guid.ends_with('}') {
                    return (sec, Some((orig_guid, orig_guid.to_ascii_lowercase())));
                }
            }
        }
    } else if let Some(after) = lower.strip_prefix("software\\\\classes\\\\wow6432node\\\\clsid\\\\")
        && let Some(guid_end) = after.find("\\\\")
    {
        let sub = &after[guid_end + 2..];
        let sec = match sub {
            "inprocserver32" => ClsidSection::Clsid32Inproc,
            "progid" => ClsidSection::Clsid32ProgId,
            _ => ClsidSection::Other,
        };
        let orig_guid = &header["software\\\\classes\\\\wow6432node\\\\clsid\\\\".len()..][..guid_end];
        if sec != ClsidSection::Other && orig_guid.starts_with('{') && orig_guid.ends_with('}') {
            return (sec, Some((orig_guid, orig_guid.to_ascii_lowercase())));
        }
    }
    (ClsidSection::Other, None)
}

/// Scan Wine `system.reg` text for 32-bit x86 COM servers (`Program Files (x86)` or `syswow64`)
/// registered only under 64-bit `HKLM\Software\Classes\CLSID\{GUID}\InprocServer32` while missing
/// a default server path under `Wow6432Node\CLSID\{GUID}\InprocServer32`, and render a CRLF
/// Registry Editor patch that mirrors them into `Wow6432Node`.
///
/// Returns `None` when every 32-bit COM registration already has its `Wow6432Node` server path.
#[must_use]
pub(crate) fn build_wow64_com_sync_reg(system_reg: &str) -> Option<String> {
    let mut wow32_inproc: HashSet<String> = HashSet::new();
    let mut wow32_progid: HashSet<String> = HashSet::new();
    let mut missing_inproc: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut clsid64_progid: HashMap<String, String> = HashMap::new();

    let mut cur_section = ClsidSection::Other;
    let mut cur_guid = String::new();
    let mut cur_guid_lower = String::new();

    for raw_line in system_reg.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix('[') {
            let (sec, parsed) = parse_clsid_section_header(rest);
            cur_section = sec;
            if let Some((orig, lower)) = parsed {
                orig.clone_into(&mut cur_guid);
                cur_guid_lower = lower;
            } else {
                cur_guid.clear();
                cur_guid_lower.clear();
            }
            continue;
        }
        if cur_section == ClsidSection::Other {
            continue;
        }
        let Some(val_raw) = line.strip_prefix("@=\"") else {
            continue;
        };
        if !val_raw.ends_with('"') || val_raw.len() < 2 {
            continue;
        }
        let quoted_val = &line[2..]; // includes surrounding quotes, already .reg escaped
        if quoted_val == "\"\"" {
            continue;
        }
        match cur_section {
            ClsidSection::Clsid32Inproc => {
                wow32_inproc.insert(cur_guid_lower.clone());
            }
            ClsidSection::Clsid32ProgId => {
                wow32_progid.insert(cur_guid_lower.clone());
            }
            ClsidSection::Clsid64ProgId => {
                clsid64_progid.entry(cur_guid_lower.clone()).or_insert_with(|| quoted_val.to_owned());
            }
            ClsidSection::Clsid64Inproc => {
                let val_lower = quoted_val.to_ascii_lowercase();
                if val_lower.contains("program files (x86)") || val_lower.contains("\\\\windows\\\\syswow64\\\\") {
                    missing_inproc
                        .entry(cur_guid_lower.clone())
                        .or_insert_with(|| (cur_guid.clone(), quoted_val.to_owned()));
                }
            }
            ClsidSection::Other => {}
        }
    }

    let mut out = String::new();
    for (guid_lower, (orig_guid, server_val)) in missing_inproc {
        if wow32_inproc.contains(&guid_lower) {
            continue;
        }
        if out.is_empty() {
            out.push_str("Windows Registry Editor Version 5.00\r\n\r\n");
        }
        let _ = write!(
            out,
            "[HKEY_LOCAL_MACHINE\\Software\\Classes\\Wow6432Node\\CLSID\\{orig_guid}\\InprocServer32]\r\n@={server_val}\r\n\r\n"
        );
        if !wow32_progid.contains(&guid_lower)
            && let Some(progid_val) = clsid64_progid.get(&guid_lower)
        {
            let _ = write!(
                out,
                "[HKEY_LOCAL_MACHINE\\Software\\Classes\\Wow6432Node\\CLSID\\{orig_guid}\\ProgID]\r\n@={progid_val}\r\n\r\n"
            );
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Self-heal any 32-bit COM `InprocServer32` registrations written into 64-bit
/// `HKLM\Software\Classes\CLSID` without a matching `Wow6432Node\CLSID` default path.
///
/// Stamp-gated on `system.reg` size + mtime so unchanged warm launches return in a single `stat()`.
pub(crate) fn sync_wow64_com_registrations(pfx: &Path, env: &HashMap<String, String>) {
    let wine_pfx = pfx.join("pfx");
    let sys_reg = wine_pfx.join("system.reg");
    let Some(fp) = system_reg_fingerprint(&sys_reg) else {
        return;
    };
    let stamp = pfx.join(".wow64-com-synced");
    if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == fp) {
        return;
    }
    let Ok(bytes) = fs::read(&sys_reg) else {
        return;
    };
    let content = String::from_utf8_lossy(&bytes);
    let Some(patch) = build_wow64_com_sync_reg(&content) else {
        let _ = fs::write(&stamp, format!("{fp}\n"));
        return;
    };
    if !binary_in_path("wine") {
        return;
    }
    let patch_path = pfx.join("wow64-com-sync.reg");
    if fs::write(&patch_path, patch).is_err() {
        return;
    }
    let headless = headless_wine_env(env);
    let had_running = any_wine_process_in_prefix(&wine_pfx);
    let ok = Command::new("wine")
        .args(["regedit", "/s"])
        .arg(unix_to_wine_path(&patch_path.to_string_lossy()))
        .env_clear()
        .envs(&headless)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !had_running {
        run_wineserver_wait(&headless);
    }
    if ok && let Some(new_fp) = system_reg_fingerprint(&sys_reg) {
        let _ = fs::write(&stamp, format!("{new_fp}\n"));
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
    stop_prefix_wineserver(&pfx);
    repair_environment(&pfx).map(|_| ()).map_err(|err| format!("repair '{app_id}' failed: {err}"))
}

/// Collect every desktop launcher filename owned by any installed Windows prefix (`desktop_entry`
/// plus `extra_desktop_entries`, e.g. Microsoft Office suite and multi-shortcut apps) and every
/// active prefix directory name. Returns `None` if any existing manifest fails to read or parse
/// so pruning never deletes live shortcuts during transient I/O errors or corruption.
fn collect_owned_windows_launchers(dirs: &XdgDirs) -> Option<(HashSet<String>, HashSet<String>)> {
    let mut owned = HashSet::new();
    let mut live_ids = HashSet::new();
    let windows_root = dirs.data_home.join("neodesk").join(neodesk_compat_core::prefix::WINDOWS_PREFIXES_SUBDIR);
    let entries = match fs::read_dir(&windows_root) {
        Ok(rd) => rd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some((owned, live_ids)),
        Err(_) => return None,
    };
    for entry in entries {
        let Ok(entry) = entry else { return None };
        let Ok(ft) = entry.file_type() else { return None };
        if !ft.is_dir() {
            continue;
        }
        let pfx = entry.path();
        if let Some(dir_name) = entry.file_name().to_str() {
            live_ids.insert(dir_name.to_owned());
            owned.insert(format!("neodesk-win-{dir_name}.desktop"));
        }
        let manifest_path = pfx.join("manifest.toml");
        match fs::symlink_metadata(&manifest_path) {
            Ok(_) => {
                let Ok(manifest) = load_manifest(&pfx) else { return None };
                live_ids.insert(manifest.app_id.clone());
                owned.insert(format!("neodesk-win-{}.desktop", manifest.app_id));
                for desktop in manifest.desktop_entry.iter().chain(manifest.extra_desktop_entries.iter()) {
                    if let Some(fname) = desktop.file_name().and_then(|n| n.to_str()) {
                        owned.insert(fname.to_owned());
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // Prefix directory exists without manifest.toml yet (install in progress); live_ids protects it.
            }
            Err(_) => return None,
        }
    }
    Some((owned, live_ids))
}

/// Prune orphaned Windows desktop launchers whose prefix directory definitely no longer exists,
/// along with stale Wine-generated `wine-extension-*.desktop`, `wine-protocol-*.desktop`, and
/// `applications/wine/**/*.desktop` files pointing at deleted prefixes (`H267`).
#[must_use]
pub fn prune_orphaned_windows_launchers(dirs: &XdgDirs) -> usize {
    let apps_dir = dirs.data_home.join("applications");
    let mut removed = 0_usize;
    let Ok(entries) = fs::read_dir(&apps_dir) else {
        return 0;
    };
    let ownership = collect_owned_windows_launchers(dirs);
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let path = entry.path();
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        if let Some(app_id) = name.strip_prefix("neodesk-win-").and_then(|s| s.strip_suffix(".desktop")) {
            let Some((owned, live_ids)) = &ownership else { continue };
            if owned.contains(name) || live_ids.iter().any(|id| app_id == id || app_id.starts_with(&format!("{id}-"))) {
                continue;
            }
            let pfx = prefix_dir(dirs, app_id);
            let definitely_missing =
                matches!(fs::symlink_metadata(&pfx), Err(err) if err.kind() == std::io::ErrorKind::NotFound);
            if definitely_missing {
                if fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
                let _ = fs::remove_file(dirs.data_home.join("neodesk/compat/icons").join(format!("{app_id}.png")));
                let _ = fs::remove_file(
                    dirs.data_home.join("icons/hicolor/256x256/apps").join(format!("neodesk-win-{app_id}.png")),
                );
            }
        } else if (name.starts_with("wine-extension-") || name.starts_with("wine-protocol-"))
            && name.ends_with(".desktop")
            && is_stale_wine_desktop(&path)
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    let wine_dir = apps_dir.join("wine");
    if fs::symlink_metadata(&wine_dir).is_ok_and(|meta| meta.is_dir()) {
        removed += prune_stale_wine_tree(&wine_dir);
    }
    if removed > 0 {
        let _ = Command::new("/usr/bin/update-desktop-database")
            .arg(&apps_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    removed
}

/// Tokenize a Freedesktop Desktop Entry `Exec=` value honoring `"..."` quoting and backslash escapes.
fn parse_desktop_exec_tokens(exec_val: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quotes = false;
    let mut chars = exec_val.chars();
    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => in_quotes = false,
                '\\' => {
                    let next = chars.next()?;
                    current.push(next);
                }
                _ => current.push(ch),
            }
        } else {
            match ch {
                '"' => {
                    in_quotes = true;
                    in_token = true;
                }
                '\\' => {
                    let next = chars.next()?;
                    current.push(next);
                    in_token = true;
                }
                c if c.is_ascii_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }
    if in_quotes {
        return None;
    }
    if in_token {
        tokens.push(current);
    }
    Some(tokens)
}

fn is_stale_wine_desktop(path: &Path) -> bool {
    let Ok(text) = fs::read_to_string(path) else { return false };
    let Some(exec_val) = text.lines().find_map(|l| l.strip_prefix("Exec=")) else { return false };
    let Some(tokens) = parse_desktop_exec_tokens(exec_val) else { return false };
    let Some(pfx_str) = tokens.iter().find_map(|tok| tok.strip_prefix("WINEPREFIX=")) else { return false };
    if pfx_str.is_empty() || !Path::new(pfx_str).is_absolute() {
        return false;
    }
    matches!(fs::symlink_metadata(pfx_str), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
}

fn prune_stale_wine_tree(dir: &Path) -> usize {
    let mut removed = 0_usize;
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            removed += prune_stale_wine_tree(&path);
        } else if ft.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("desktop")
            && is_stale_wine_desktop(&path)
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    if fs::read_dir(dir).is_ok_and(|mut it| it.next().is_none()) {
        let _ = fs::remove_dir(dir);
    }
    removed
}

/// Atomically uninstall an isolated Windows app (removes prefix, `.desktop` files, extracted icons,
/// CLI shims, and any matching `packages.toml` ledger record so `winget list` / `choco list` stay in sync).
///
/// # Errors
/// Returns an error if the app does not exist or cannot be removed.
pub fn uninstall_installed_app(dirs: &XdgDirs, app_id: &str) -> Result<(), String> {
    let ledger_path = neodesk_compat_core::pkgmgr::package_ledger_path(dirs);
    let mut removed_ledger_records = Vec::new();
    let mut ledger_dirty = false;
    let mut ledger = match neodesk_compat_core::pkgmgr::PackageLedger::load(&ledger_path) {
        Ok(l) => Some(l),
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "neodesk-compat: load package ledger during uninstall: {err}");
            None
        }
    };
    if let Some(ref mut l) = ledger {
        removed_ledger_records = l.remove_by_app_id(app_id);
        ledger_dirty = !removed_ledger_records.is_empty();
    }
    for rec in &removed_ledger_records {
        pkgmgr::remove_cli_shims(dirs, &rec.commands);
    }

    let pfx = prefix_dir(dirs, app_id);
    let res = if pfx.exists() {
        stop_prefix_wineserver(&pfx);
        uninstall_app(&pfx).map_err(|err| format!("uninstall '{app_id}' failed: {err}"))
    } else if ledger_dirty {
        Ok(())
    } else {
        Err(format!("unknown Windows app '{app_id}'"))
    };

    if res.is_ok()
        && ledger_dirty
        && let Some(ref l) = ledger
        && let Err(err) = l.save(&ledger_path)
    {
        let _ = writeln!(std::io::stderr(), "neodesk-compat: save package ledger during uninstall: {err}");
    }
    open_files::remove(dirs, app_id);
    let _ = prune_orphaned_windows_launchers(dirs);
    res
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
        write_registry_patch(&pfx_root.join("neodesk.reg"), &reg).map_err(|err| format!("write neodesk.reg: {err}"))?;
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

        // Register a matching package ledger entry + CLI shim and verify `uninstall_installed_app`
        // cleans up BOTH the prefix and `packages.toml` + CLI shims (`#124`).
        let ledger_path = neodesk_compat_core::pkgmgr::package_ledger_path(&dirs);
        let mut ledger = neodesk_compat_core::pkgmgr::PackageLedger::default();
        ledger.upsert(neodesk_compat_core::pkgmgr::InstalledPackage {
            source: neodesk_compat_core::pkgmgr::PkgSource::Winget,
            id: "Example.MyTool".to_owned(),
            name: "My Tool".to_owned(),
            version: "1.0.0".to_owned(),
            app_id: "my-tool".to_owned(),
            executable: manifest.executable.clone(),
            subsystem: "gui".to_owned(),
            installer_type: "portable".to_owned(),
            commands: vec!["mytool".to_owned()],
            installed_epoch: 1_700_000_000,
            checksum_verified: true,
            source_url: None,
        });
        ledger.save(&ledger_path).expect("save ledger");
        let shim_dir = neodesk_compat_core::pkgmgr::compat_bin_dir(&dirs);
        fs::create_dir_all(&shim_dir).expect("create shim dir");
        let shim_path = shim_dir.join("mytool");
        fs::write(&shim_path, "#!/bin/sh\n# NeoDesk OS managed Windows CLI shim\n").expect("write shim");

        uninstall_installed_app(&dirs, "my-tool").expect("uninstall");
        assert_eq!(list_installed_apps(&dirs), Vec::new());
        assert!(!manifest.desktop_entry.as_ref().expect("desktop path").exists());
        assert!(!shim_path.exists(), "CLI shim must be removed on uninstall");
        let reloaded = neodesk_compat_core::pkgmgr::PackageLedger::load(&ledger_path).expect("reload ledger");
        assert!(reloaded.packages.is_empty(), "packages.toml entry must be removed on Settings uninstall");

        // Plant orphaned Windows & stale Wine desktop entries and verify automatic pruning (`H267`).
        let apps_dir = dirs.data_home.join("applications");
        let icons_dir = dirs.data_home.join("neodesk/compat/icons");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::create_dir_all(&icons_dir).unwrap();
        let orphan = apps_dir.join("neodesk-win-ghost-app.desktop");
        let orphan_icon = icons_dir.join("ghost-app.png");
        fs::write(&orphan, "[Desktop Entry]\nName=Ghost\nExec=neodesk compat launch ghost-app\n").unwrap();
        fs::write(&orphan_icon, b"PNG").unwrap();
        let stale_wine = apps_dir.join("wine-extension-foo.desktop");
        fs::write(&stale_wine, "[Desktop Entry]\nName=Old\nExec=env \"WINEPREFIX=/nonexistent/pfx\" wine start %f\n")
            .unwrap();
        let stale_prog_dir = apps_dir.join("wine/Programs");
        fs::create_dir_all(&stale_prog_dir).unwrap();
        let stale_prog = stale_prog_dir.join("Broken.desktop");
        fs::write(&stale_prog, "[Desktop Entry]\nName=Broken\nExec=env WINEPREFIX=\"/nonexistent/pfx2\" wine x.exe\n")
            .unwrap();
        assert_eq!(prune_orphaned_windows_launchers(&dirs), 3);
        assert!(!orphan.exists());
        assert!(!orphan_icon.exists());
        assert!(!stale_wine.exists());
        assert!(!stale_prog.exists());
        assert!(!apps_dir.join("wine").exists());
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

        let (has_nv, nv_ov) = hardware_gpu_dll_overrides(&[("0x10de".to_owned(), "0x26b9".to_owned())], false);
        assert!(has_nv);
        assert!(nv_ov.contains(&("nvcuda", "native")));
        assert!(nv_ov.contains(&("nvencodeapi64", "native")));
        assert!(nv_ov.contains(&("nvoptix", "native")));
        assert!(nv_ov.contains(&("nvapi64", "native")));
        let (has_nv_intel, intel_ov) = hardware_gpu_dll_overrides(&[("0x8086".to_owned(), "0x87c0".to_owned())], false);
        assert!(!has_nv_intel);
        assert_eq!(intel_ov, vec![("libmfx64-gen", "native")]);

        let ppro = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Premiere Pro 2027".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Premiere Pro 2027\\Adobe Premiere Pro.exe".to_owned(),
            ..AppManifest::default()
        };
        assert!(is_adobe_dva_manifest(&ppro));
        let env = build_windows_env(&ppro, Path::new("/tmp/ppro-test"));
        assert_eq!(env.get("NEUTRON_DISABLE_BTW").map(String::as_str), Some("1"));
        assert_eq!(env.get("NEUTRON_TILED_NOT_MAX"), None);
        assert!(env.contains_key("DXVK_STATE_CACHE_PATH"));
        assert_eq!(env.get("MESA_SHADER_CACHE_MAX_SIZE").map(String::as_str), Some("4G"));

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

    #[test]
    fn sync_office_reg_dpi_updates_logpixels_and_smoothing_in_place() {
        let td = tempfile::tempdir().expect("tempdir");
        let reg_path = td.path().join("office_c2r.reg");
        fs::write(
            &reg_path,
            "Windows Registry Editor Version 5.00\r\n\r\n\
             [HKEY_CURRENT_USER\\Software\\Wine]\r\n\"Version\"=\"win10\"\r\n\r\n\
             [HKEY_CURRENT_USER\\Control Panel\\Desktop]\r\n\
             \"LogPixels\"=dword:00000090\r\n\
             \"FontSmoothingType\"=dword:00000002\r\n\r\n\
             [HKEY_CURRENT_USER\\Software\\Wine\\Fonts]\r\n\
             \"LogPixels\"=dword:00000090\r\n",
        )
        .expect("write office_c2r.reg");

        assert!(sync_office_reg_dpi(td.path(), 192));
        let text = fs::read_to_string(&reg_path).expect("read updated");
        assert!(text.contains("\"Version\"=\"win10\""));
        assert!(text.contains("\"LogPixels\"=dword:000000c0"));
        assert!(text.contains("\"FontSmoothingType\"=dword:00000001"));
        assert!(!text.contains("\"LogPixels\"=dword:00000090"));
        // Idempotent on second call.
        assert!(!sync_office_reg_dpi(td.path(), 192));
        // Switching down to 96 DPI restores ClearType (2).
        assert!(sync_office_reg_dpi(td.path(), 96));
        let text96 = fs::read_to_string(&reg_path).expect("read 96");
        assert!(text96.contains("\"LogPixels\"=dword:00000060"));
        assert!(text96.contains("\"FontSmoothingType\"=dword:00000002"));
    }

    #[test]
    fn golden_base_prefix_clones_cleanly_and_preserves_existing_program_files() {
        let td = tempfile::tempdir().expect("tempdir");
        let home = td.path().join("home");
        fs::create_dir_all(home.join("Documents")).expect("docs");
        let compat_root = td.path().join("compat");
        let base_dir = compat_root.join(".base-prefix");
        fs::create_dir_all(base_dir.join("pfx/drive_c/windows/system32")).expect("base sys32");
        fs::write(base_dir.join("pfx/system.reg"), b"WINE REGISTRY Version 2\n").expect("sysreg");
        fs::write(base_dir.join("pfx/.update-timestamp"), b"123\n").expect("ts");
        fs::write(base_dir.join("pfx/.shims-fonts-staged"), b"v1\n").expect("stamp");
        fs::write(base_dir.join("neodesk.reg"), b"Windows Registry Editor Version 5.00\r\n").expect("base reg");

        let app_pfx = compat_root.join("windows/demo-app");
        fs::create_dir_all(app_pfx.join("pfx/drive_c")).expect("skeleton");
        fs::write(app_pfx.join("neodesk.reg"), b"Windows Registry Editor Version 5.00\r\n").expect("app reg");
        assert_eq!(base_dir_for_prefix(&app_pfx), Some(base_dir.clone()));

        let mut env = HashMap::new();
        env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        assert!(clone_base_prefix_into(&app_pfx, &base_dir, &env));
        assert!(app_pfx.join("pfx/system.reg").is_file());
        assert!(app_pfx.join("pfx/.shims-fonts-staged").is_file());
        assert!(app_pfx.join(".reg-applied").is_file(), "matching neodesk.reg must skip redundant regedit");
        assert!(app_pfx.join("pfx/drive_c/Games").symlink_metadata().is_ok());

        // Refuses to overwrite a prefix that already has pre-extracted Program Files.
        let populated = compat_root.join("windows/pre-extracted");
        fs::create_dir_all(populated.join("pfx/drive_c/Program Files/App")).expect("progfiles");
        assert!(!clone_base_prefix_into(&populated, &base_dir, &env));
        assert!(populated.join("pfx/drive_c/Program Files/App").is_dir());
    }

    #[test]
    fn wow64_com_sync_mirrors_misplaced_32bit_clsids_without_touching_64bit_or_existing() {
        let sample = "\
WINE REGISTRY Version 2

[Software\\\\Classes\\\\CLSID\\\\{03C4C5F4-1893-444C-B8D8-002F0034DA92}\\\\InprocServer32] 1797795891
@=\"C:\\\\Program Files (x86)\\\\Intuit\\\\QuickBooks 2020\\\\Redemption.dll\"

[Software\\\\Classes\\\\CLSID\\\\{03C4C5F4-1893-444C-B8D8-002F0034DA92}\\\\ProgID] 1797795891
@=\"Redemption.MAPIFolder\"

[Software\\\\Classes\\\\Wow6432Node\\\\CLSID\\\\{03C4C5F4-1893-444C-B8D8-002F0034DA92}\\\\InprocServer32] 1797795892
\"ThreadingModel\"=\"Apartment\"

[Software\\\\Classes\\\\CLSID\\\\{11111111-1111-1111-1111-111111111111}\\\\InprocServer32] 1797795891
@=\"C:\\\\Program Files\\\\Native64\\\\Server64.dll\"

[Software\\\\Classes\\\\CLSID\\\\{22222222-2222-2222-2222-222222222222}\\\\InprocServer32] 1797795891
@=\"C:\\\\windows\\\\syswow64\\\\already.dll\"

[Software\\\\Classes\\\\Wow6432Node\\\\CLSID\\\\{22222222-2222-2222-2222-222222222222}\\\\InprocServer32] 1797795892
@=\"C:\\\\windows\\\\syswow64\\\\already.dll\"
";
        let reg = build_wow64_com_sync_reg(sample).expect("must emit patch for misplaced 32-bit CLSID");
        assert!(reg.contains("Windows Registry Editor Version 5.00\r\n"));
        assert!(reg.contains(
            "[HKEY_LOCAL_MACHINE\\Software\\Classes\\Wow6432Node\\CLSID\\{03C4C5F4-1893-444C-B8D8-002F0034DA92}\\InprocServer32]\r\n\
             @=\"C:\\\\Program Files (x86)\\\\Intuit\\\\QuickBooks 2020\\\\Redemption.dll\""
        ));
        assert!(reg.contains(
            "[HKEY_LOCAL_MACHINE\\Software\\Classes\\Wow6432Node\\CLSID\\{03C4C5F4-1893-444C-B8D8-002F0034DA92}\\ProgID]\r\n\
             @=\"Redemption.MAPIFolder\""
        ));
        assert!(!reg.contains("11111111"), "64-bit Program Files COM server must never be mirrored into Wow6432Node");
        assert!(!reg.contains("22222222"), "already-populated Wow6432Node CLSID must be skipped");
    }

    #[test]
    fn effective_launch_runtime_verbs_stages_bundled_dxvk_and_updates_env_overrides() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("windows/wg-vscode");
        fs::create_dir_all(pfx.join("pfx")).expect("pfx");

        let app = AppManifest {
            app_id: "wg-vscode".to_owned(),
            name: "Visual Studio Code".to_owned(),
            executable: "C:\\Program Files\\Microsoft VS Code\\Code.exe".to_owned(),
            enable_dxvk: true,
            is_game: false,
            runtime_verbs: Vec::new(),
            ..AppManifest::default()
        };

        // When bundled DXVK is available on disk, non-game DXVK-enabled apps receive `"dxvk"` in BOTH
        // `verbs` and `normalized.runtime_verbs`, so `build_windows_env` emits native DirectX overrides.
        let mut norm_bundled = app.clone();
        let verbs_bundled = effective_launch_runtime_verbs(&pfx, &app, &mut norm_bundled, true);
        assert_eq!(verbs_bundled, vec!["dxvk"]);
        assert!(norm_bundled.runtime_verbs.iter().any(|v| v == "dxvk"));
        let env = build_windows_env(&norm_bundled, &pfx);
        let overrides = env.get("WINEDLLOVERRIDES").expect("WINEDLLOVERRIDES");
        assert!(overrides.contains("d3d11=native,builtin"), "overrides={overrides}");
        assert!(overrides.contains("dxgi=native,builtin"), "overrides={overrides}");

        // Without bundled DXVK on disk, non-game apps do not trigger a network DXVK download.
        let mut norm_offline = app.clone();
        let verbs_offline = effective_launch_runtime_verbs(&pfx, &app, &mut norm_offline, false);
        assert_eq!(verbs_offline, Vec::<String>::new());
        assert_eq!(norm_offline.runtime_verbs, Vec::<String>::new());

        // Explicitly disabling DXVK keeps verbs empty even when bundled DXVK is present.
        let disabled = AppManifest { enable_dxvk: false, ..app };
        let mut norm_disabled = disabled.clone();
        assert_eq!(effective_launch_runtime_verbs(&pfx, &disabled, &mut norm_disabled, true), Vec::<String>::new());

        // Games with VKD3D enabled receive both `"dxvk"` and `"vkd3d"` cleanly.
        let game = AppManifest { is_game: true, enable_dxvk: true, enable_vkd3d: true, ..AppManifest::default() };
        let mut norm_game = game.clone();
        let verbs_game = effective_launch_runtime_verbs(&pfx, &game, &mut norm_game, false);
        assert_eq!(verbs_game, vec!["dxvk", "vkd3d"]);
        assert_eq!(norm_game.runtime_verbs, vec!["dxvk", "vkd3d"]);
    }

    #[test]
    fn core_font_snapshot_restores_overwritten_fonts_and_purges_adobe_caches() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("adobe");
        let fonts = pfx.join("pfx/drive_c/windows/Fonts");
        let cache = pfx.join("pfx/drive_c/users/alex/AppData/Local/Temp/Adobe/After Effects/27.0/Typesupport");
        fs::create_dir_all(&fonts).expect("fonts");
        fs::create_dir_all(&cache).expect("cache");
        let genuine_arial = provision::tests::fake_font(*b"MONO", 275_000);
        fs::write(fonts.join("arial.ttf"), &genuine_arial).expect("write genuine");
        fs::write(cache.join("AdobeFnt_OSFonts.lst"), b"WineArial").expect("write stale cache");

        // NeoDesk's stand-ins are large files too, but a new version of them has to come through.
        fs::write(fonts.join("georgia.ttf"), provision::tests::fake_font(*b"NEOD", 275_000)).expect("write stand-in");

        let saved = snapshot_genuine_core_fonts(&pfx);
        assert_eq!(saved.len(), 1);
        // Simulate `wineboot -u` clobbering arial.ttf with a 134 KB Wine stub.
        fs::write(fonts.join("arial.ttf"), provision::tests::fake_font(*b"1ASC", 134_000)).expect("write stub");
        restore_genuine_core_fonts(&pfx, &saved);
        assert_eq!(fs::read(fonts.join("arial.ttf")).expect("read restored"), genuine_arial);
        assert!(!cache.join("AdobeFnt_OSFonts.lst").exists(), "stale CoolType font cache must be purged");
    }

    #[test]
    fn iray_app_disables_nvapi64_without_nvml_while_keeping_cuda() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("adobe");
        fs::create_dir_all(pfx.join("pfx/drive_c/windows/system32")).expect("sys32");
        let painter = AppManifest {
            app_id: "adobe-creative-cloud".to_owned(),
            name: "Adobe Substance 3D Painter".to_owned(),
            executable: "C:\\Program Files\\Adobe\\Adobe Substance 3D Painter\\Adobe Substance 3D Painter.exe"
                .to_owned(),
            ..AppManifest::default()
        };
        assert!(is_nvidia_iray_app(&painter, &pfx));
        let mut env = HashMap::new();
        env.insert("WINEDLLOVERRIDES".to_owned(), "nvapi64=native;nvcuda=native;nvoptix=native".to_owned());
        disable_dll_override(&mut env, "nvapi64");
        let ov = env.get("WINEDLLOVERRIDES").expect("ov");
        assert!(ov.contains("nvapi64=d"), "ov={ov}");
        assert!(ov.contains("nvcuda=native"), "ov={ov}");
        assert!(ov.contains("nvoptix=native"), "ov={ov}");
    }

    #[test]
    fn utf8_locale_guard_upgrades_posix_and_preserves_utf8() {
        let mut posix_env = HashMap::new();
        posix_env.insert("LC_ALL".to_owned(), "POSIX".to_owned());
        ensure_utf8_locale(&mut posix_env);
        assert!(!posix_env.contains_key("LC_ALL"));
        assert_eq!(posix_env.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(posix_env.get("LC_CTYPE").map(String::as_str), Some("en_US.UTF-8"));

        let mut custom_utf8 = HashMap::new();
        custom_utf8.insert("LANG".to_owned(), "ja_JP.UTF-8".to_owned());
        ensure_utf8_locale(&mut custom_utf8);
        assert_eq!(custom_utf8.get("LANG").map(String::as_str), Some("ja_JP.UTF-8"));
        assert!(!custom_utf8.contains_key("LC_CTYPE"));
    }

    #[test]
    fn effective_working_dir_falls_back_to_unix_and_windows_exe_parent() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("obs");
        let bin64 = pfx.join("pfx/drive_c/Program Files/obs-studio/bin/64bit");
        fs::create_dir_all(&bin64).expect("mkdir bin64");
        let obs_exe = bin64.join("obs64.exe");
        fs::write(&obs_exe, b"MZ").expect("write exe");

        let unix_manifest = AppManifest {
            app_id: "obs".to_owned(),
            executable: obs_exe.to_string_lossy().into_owned(),
            working_dir: None,
            ..AppManifest::default()
        };
        assert_eq!(effective_working_dir(&unix_manifest, &pfx).as_deref(), Some(bin64.as_path()));

        let win_manifest = AppManifest {
            app_id: "obs".to_owned(),
            executable: "C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe".to_owned(),
            working_dir: None,
            ..AppManifest::default()
        };
        assert_eq!(effective_working_dir(&win_manifest, &pfx).as_deref(), Some(bin64.as_path()));
    }

    #[test]
    fn inject_runtime_env_paths_discovers_nested_dll_dirs_and_jre() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("app");
        let app_root = pfx.join("pfx/drive_c/NeoDeskApp");
        let bin_dir = app_root.join("bin");
        let lib_dir = app_root.join("lib/qt6");
        let jre_bin = pfx.join("pfx/drive_c/Program Files/Java/jre/bin");
        let wv2_ver = pfx.join("pfx/drive_c/Program Files (x86)/Microsoft/EdgeWebView/Application/159.0.4402.55");
        fs::create_dir_all(&bin_dir).expect("bin");
        fs::create_dir_all(&lib_dir).expect("lib");
        fs::create_dir_all(&jre_bin).expect("jre");
        fs::create_dir_all(&wv2_ver).expect("wv2");
        fs::write(app_root.join("app.exe"), b"MZ").expect("exe");
        fs::write(app_root.join("Qt6WebEngineCore.dll"), b"MZ").expect("qtwe");
        fs::write(bin_dir.join("Qt6Core.dll"), b"MZ").expect("qt6");
        fs::write(lib_dir.join("SDL2.dll"), b"MZ").expect("sdl2");
        fs::write(jre_bin.join("java.exe"), b"MZ").expect("java");
        fs::write(wv2_ver.join("msedgewebview2.exe"), b"MZ").expect("wv2");

        let mut env = HashMap::new();
        inject_runtime_env_paths(&pfx, "C:\\NeoDeskApp\\app.exe", &mut env);
        assert_eq!(env.get("JAVA_HOME").map(String::as_str), Some("C:\\Program Files\\Java\\jre"));
        assert_eq!(
            env.get("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER").map(String::as_str),
            Some("C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application\\159.0.4402.55")
        );
        assert_eq!(env.get("QTWEBENGINE_DISABLE_SANDBOX").map(String::as_str), Some("1"));
        assert_eq!(
            env.get("QTWEBENGINE_CHROMIUM_FLAGS").map(String::as_str),
            Some("--no-sandbox --disable-gpu-sandbox")
        );
        let wp = env.get("WINEPATH").expect("WINEPATH set");
        assert!(wp.contains("C:\\Program Files\\Java\\jre\\bin"), "wp={wp}");
        assert!(wp.contains("C:\\NeoDeskApp\\bin"), "wp={wp}");
        assert!(wp.contains("C:\\NeoDeskApp\\lib\\qt6"), "wp={wp}");
    }

    #[test]
    fn inject_runtime_env_paths_discovers_sibling_lib_and_appends_fallback_last() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("app");
        let app_root = pfx.join("pfx/drive_c/Program Files/PortableSuite");
        let bin_dir = app_root.join("bin");
        let sibling_lib = app_root.join("lib");
        let fallback_x64 = td.path().join("fallback/x64");
        fs::create_dir_all(&bin_dir).expect("bin");
        fs::create_dir_all(&sibling_lib).expect("lib");
        fs::create_dir_all(&fallback_x64).expect("fallback");
        fs::write(bin_dir.join("suite.exe"), b"MZ").expect("exe");
        fs::write(app_root.join("root_shared.dll"), b"MZ").expect("root dll");
        fs::write(sibling_lib.join("libcrypto-3-x64.dll"), b"MZ").expect("sibling dll");
        fs::write(fallback_x64.join("libgcc_s_seh-1.dll"), b"MZ").expect("fallback dll");

        let mut env = HashMap::new();
        inject_runtime_env_paths_with_fallback(
            &pfx,
            "C:\\Program Files\\PortableSuite\\bin\\suite.exe",
            &mut env,
            &td.path().join("fallback"),
        );
        let wp = env.get("WINEPATH").expect("WINEPATH set");
        assert!(wp.contains("C:\\Program Files\\PortableSuite"), "parent app root must be discovered: {wp}");
        assert!(wp.contains("C:\\Program Files\\PortableSuite\\lib"), "sibling lib dir must be discovered: {wp}");
        let expected_tail = unix_to_wine_path(&fallback_x64.to_string_lossy());
        assert!(wp.ends_with(&expected_tail), "fallback runtime dir must be strictly last in WINEPATH: {wp}");
    }

    #[test]
    fn inject_runtime_env_paths_discovers_depth5_pywebview_and_skips_foreign_arch() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("cv");
        let app_root = pfx.join("pfx/drive_c/Program Files/CompareViewer");
        let x64_native = app_root.join("webview/lib/runtimes/win-x64/native");
        let arm64_native = app_root.join("webview/lib/runtimes/win-arm64/native");
        let x86_native = app_root.join("webview/lib/runtimes/win-x86/native");
        fs::create_dir_all(&x64_native).expect("x64");
        fs::create_dir_all(&arm64_native).expect("arm64");
        fs::create_dir_all(&x86_native).expect("x86");
        fs::write(app_root.join("CompareViewer.exe"), b"MZ").expect("exe");
        fs::write(x64_native.join("WebView2Loader.dll"), b"MZ").expect("x64 loader");
        fs::write(arm64_native.join("WebView2Loader.dll"), b"MZ").expect("arm64 loader");
        fs::write(x86_native.join("WebView2Loader.dll"), b"MZ").expect("x86 loader");

        let mut env = HashMap::new();
        inject_runtime_env_paths(&pfx, "C:\\Program Files\\CompareViewer\\CompareViewer.exe", &mut env);
        let wp = env.get("WINEPATH").expect("WINEPATH set");
        assert!(
            wp.contains("C:\\Program Files\\CompareViewer\\webview\\lib\\runtimes\\win-x64\\native"),
            "depth-5 win-x64 native dir must be discovered: {wp}"
        );
        assert!(!wp.contains("win-arm64"), "win-arm64 must be excluded: {wp}");
        assert!(!wp.contains("win-x86"), "win-x86 must be excluded for 64-bit apps: {wp}");
    }

    #[test]
    fn prune_preserves_quoted_wine_prefixes_extra_office_shortcuts_and_skips_symlinks() {
        use std::os::unix::fs::symlink;

        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().to_path_buf(),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            cache_home: td.path().join("cache"),
            state_home: td.path().join("state"),
            runtime_dir: Some(td.path().join("run")),
        };
        let apps_dir = dirs.data_home.join("applications");
        let wine_prog = apps_dir.join("wine/Programs/Suite");
        fs::create_dir_all(&wine_prog).expect("wine prog");

        // 1. Live prefix with spaces in path and winemenubuilder-style quoted Exec=env "WINEPREFIX=..."
        let live_wine_pfx = td.path().join("live prefix with spaces");
        fs::create_dir_all(&live_wine_pfx).expect("live pfx");
        let live_wine_desktop = wine_prog.join("LiveApp.desktop");
        fs::write(
            &live_wine_desktop,
            format!("[Desktop Entry]\nExec=env \"WINEPREFIX={}\" wine C:\\\\app.exe\n", live_wine_pfx.display()),
        )
        .expect("live wine desktop");
        let dead_wine_desktop = wine_prog.join("DeadApp.desktop");
        fs::write(
            &dead_wine_desktop,
            format!(
                "[Desktop Entry]\nExec=env \"WINEPREFIX={}\" wine C:\\\\gone.exe\n",
                td.path().join("gone prefix").display()
            ),
        )
        .expect("dead wine desktop");

        // 2. Installed Office-style prefix owning extra_desktop_entries (Word/Excel) + dead orphan launcher
        let office_pfx = prefix_dir(&dirs, "office365");
        fs::create_dir_all(&office_pfx).expect("office pfx");
        let word_desktop = apps_dir.join("neodesk-win-office365-word.desktop");
        let orphan_desktop = apps_dir.join("neodesk-win-deleted-app.desktop");
        fs::write(&word_desktop, "[Desktop Entry]\nName=Word\n").expect("word");
        fs::write(&orphan_desktop, "[Desktop Entry]\nName=Deleted\n").expect("orphan");
        let mut manifest = AppManifest {
            app_id: "office365".to_owned(),
            name: "Microsoft 365".to_owned(),
            executable: "C:\\Program Files\\Office\\WINWORD.EXE".to_owned(),
            engine: WindowsEngine::Wine11,
            extra_desktop_entries: vec![word_desktop.clone()],
            ..AppManifest::default()
        };
        manifest.desktop_entry = Some(apps_dir.join("neodesk-win-office365.desktop"));
        save_manifest(&office_pfx, &manifest).expect("save manifest");

        // 3. Symlinked directory inside applications/wine/ pointing outside must NOT be traversed
        let outside = td.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        let outside_desktop = outside.join("KeepMe.desktop");
        fs::write(
            &outside_desktop,
            format!(
                "[Desktop Entry]\nExec=env \"WINEPREFIX={}\" wine C:\\\\gone.exe\n",
                td.path().join("nonexistent").display()
            ),
        )
        .expect("outside desktop");
        symlink(&outside, apps_dir.join("wine/escaped-link")).expect("symlink");

        let removed = prune_orphaned_windows_launchers(&dirs);
        assert_eq!(removed, 2, "must prune only DeadApp.desktop and neodesk-win-deleted-app.desktop");
        assert!(live_wine_desktop.exists(), "quoted live WINEPREFIX launcher must be preserved");
        assert!(!dead_wine_desktop.exists(), "stale WINEPREFIX launcher must be removed");
        assert!(word_desktop.exists(), "Office extra_desktop_entries launcher must be preserved");
        assert!(!orphan_desktop.exists(), "orphaned launcher must be removed");
        assert!(outside_desktop.exists(), "pruner must never traverse symlinked directories");
    }

    #[test]
    fn prune_aborts_neodesk_win_removal_when_any_manifest_is_corrupt() {
        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().to_path_buf(),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            cache_home: td.path().join("cache"),
            state_home: td.path().join("state"),
            runtime_dir: Some(td.path().join("run")),
        };
        let apps_dir = dirs.data_home.join("applications");
        fs::create_dir_all(&apps_dir).expect("apps");
        let bad_pfx = prefix_dir(&dirs, "corrupt-app");
        fs::create_dir_all(&bad_pfx).expect("bad pfx");
        fs::write(bad_pfx.join("manifest.toml"), "not valid toml = [[[").expect("corrupt manifest");
        let launcher = apps_dir.join("neodesk-win-corrupt-app-extra.desktop");
        fs::write(&launcher, "[Desktop Entry]\nName=Extra\n").expect("launcher");

        assert_eq!(prune_orphaned_windows_launchers(&dirs), 0);
        assert!(launcher.exists(), "must never prune neodesk-win launchers when any manifest is unreadable");
    }

    #[test]
    fn manifest_desktop_id_and_scoped_command_use_desktop_entry_name() {
        let mut manifest = AppManifest {
            app_id: "notepad-pp".to_owned(),
            name: "Notepad++".to_owned(),
            executable: "C:\\Program Files\\Notepad++\\notepad++.exe".to_owned(),
            ..AppManifest::default()
        };
        assert_eq!(manifest_desktop_id(&manifest), "neodesk-win-notepad-pp");

        manifest.desktop_entry =
            Some(PathBuf::from("/home/u/.local/share/applications/neodesk-win-custom-npp.desktop"));
        assert_eq!(manifest_desktop_id(&manifest), "neodesk-win-custom-npp");

        // Without a live systemd/private socket, scoped_command_for_manifest runs directly.
        let argv = vec!["wine".to_owned(), manifest.executable.clone()];
        let empty_env = HashMap::new();
        let direct = scoped_command_for_manifest(&manifest, &argv, &empty_env).expect("direct cmd");
        assert_eq!(direct.get_program(), "wine");

        // With a systemd/private socket + DBUS_SESSION_BUS_ADDRESS, wraps in systemd-run with the escaped desktop ID.
        if binary_in_path("systemd-run") {
            let td = tempfile::tempdir().expect("tempdir");
            fs::create_dir_all(td.path().join("systemd")).expect("mkdir systemd");
            fs::write(td.path().join("systemd/private"), b"").expect("fake private socket");
            let mut env = HashMap::new();
            env.insert("XDG_RUNTIME_DIR".to_owned(), td.path().to_string_lossy().into_owned());
            env.insert("DBUS_SESSION_BUS_ADDRESS".to_owned(), "unix:path=/tmp/fake-bus".to_owned());
            let scoped = scoped_command_for_manifest(&manifest, &argv, &env).expect("scoped cmd");
            assert_eq!(scoped.get_program(), "systemd-run");
            let sd_args: Vec<String> = scoped.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
            assert!(
                sd_args.iter().any(|a| a.starts_with(r"--unit=app-neodesk-neodesk\x2dwin\x2dcustom\x2dnpp-")
                    && a.strip_suffix(".scope").is_some()),
                "expected named systemd scope unit, got: {sd_args:?}"
            );
        }
    }
}
