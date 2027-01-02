// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Isolated per-app Windows prefix lifecycle, native Wayland (`winewayland.drv`) registry generation,
//! `HiDPI` & user-folder sync, theme palette sync, Start Menu `.lnk` post-install shortcut discovery,
//! `.desktop` desktop integration, and atomic 1-click uninstall.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::model as theme_model;
use serde::{Deserialize, Serialize};

use crate::file_types::entry_with_types;
use crate::lnk;

/// Relative subfolder under `$XDG_DATA_HOME/neodesk/` storing isolated Windows prefixes.
pub const WINDOWS_PREFIXES_SUBDIR: &str = "compat/windows";
/// Kernel NT synchronization device path (Linux >= 6.14).
pub const NTSYNC_DEVICE: &str = "/dev/ntsync";

/// Windows runtime engine chosen for a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowsEngine {
    /// Upstream Wine 11+ with native `winewayland.drv`.
    #[serde(alias = "Wine11")]
    Wine11,
    /// GE-Proton executed cleanly via `umu-run`.
    #[serde(alias = "GeProton")]
    GeProton,
}

/// Display driver backend configured inside the prefix's Wine registry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsDriver {
    /// Native Wayland surface integration (`winewayland.drv` — default).
    #[default]
    #[serde(alias = "Wayland")]
    Wayland,
    /// Per-app opt-out to `X11` (`XWayland`) for legacy apps incompatible with Wayland.
    #[serde(alias = "X11")]
    X11,
}

const fn default_dpi() -> u32 {
    96
}

const fn default_true() -> bool {
    true
}

fn default_upscaler() -> String {
    "auto".to_owned()
}

/// Persistent metadata for one installed Windows/Linux game or application (`manifest.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // flat TOML manifest fields matching per-game tuning options
pub struct AppManifest {
    /// Sanitized lowercase identifier (`[a-z0-9-]`), used as directory name and `StartupWMClass`.
    pub app_id: String,
    /// Human-readable application name shown in Launcher / Games Hub.
    pub name: String,
    /// Relative, Unix, or Windows path to the primary executable.
    pub executable: String,
    /// Optional command-line arguments passed when launching the executable.
    #[serde(default)]
    pub args: Vec<String>,
    /// Runtime engine (`wine11` or `ge-proton`).
    pub engine: WindowsEngine,
    /// Optional pinned runner version tag (e.g. `"GE-Proton10-32"`); `None` uses the latest managed runner.
    #[serde(default)]
    pub runner_version: Option<String>,
    /// Graphics driver (`wayland` default, per-app `x11` opt-out).
    #[serde(default)]
    pub driver: GraphicsDriver,
    /// Explicit DLL overrides (`name -> mode`, e.g. `"winemenubuilder.exe" -> ""` to disable).
    #[serde(default)]
    pub dll_overrides: BTreeMap<String, String>,
    /// Custom per-game environment variables applied on launch.
    #[serde(default)]
    pub extra_env: BTreeMap<String, String>,
    /// Generated `.desktop` file path tracked for clean 1-click uninstall.
    #[serde(default)]
    pub desktop_entry: Option<PathBuf>,
    /// Extracted PNG/ICO icon path tracked for clean 1-click uninstall.
    #[serde(default)]
    pub icon_path: Option<PathBuf>,
    /// Cover or banner image path shown in the NeoDesk Games Hub.
    #[serde(default)]
    pub cover_path: Option<PathBuf>,
    /// Optional unified game database ID (`GAMEID`) passed silently when launching via `umu-run`.
    #[serde(default)]
    pub umu_id: Option<String>,
    /// Background runtime components needed (e.g. `vcrun2022`, `dxvk`, `dotnet48`).
    #[serde(default)]
    pub runtime_verbs: Vec<String>,
    /// Optional working directory preserved for portable apps & `.lnk` shortcuts.
    #[serde(default)]
    pub working_dir: Option<PathBuf>,
    /// Whether this app should appear in the Games library and auto-engage Game Mode.
    #[serde(default)]
    pub is_game: bool,
    /// True when the entry executes a native Linux game binary directly (no Windows runtime).
    #[serde(default)]
    pub is_native_linux: bool,
    /// Origin label (e.g. `"script"`, `"epic"`, `"gog"`, `"local"`, `"linux"`, `"lutris-import"`).
    #[serde(default)]
    pub source: Option<String>,
    /// Pinned to the Favorites view in NeoDesk Games.
    #[serde(default)]
    pub favorite: bool,
    /// Accumulated recorded play time in seconds.
    #[serde(default)]
    pub playtime_secs: u64,
    /// Unix epoch timestamp of last launch.
    #[serde(default)]
    pub last_played_epoch: u64,
    /// Enable sub-5 ms low-latency studio audio scheduling (`PIPEWIRE_LATENCY=128/48000`).
    #[serde(default)]
    pub realtime_audio: bool,
    /// Show performance telemetry HUD (`MangoHud`) on launch.
    #[serde(default)]
    pub show_fps_overlay: bool,
    /// Enable DXVK (DirectX 8/9/10/11 → Vulkan).
    #[serde(default = "default_true")]
    pub enable_dxvk: bool,
    /// Enable VKD3D-Proton (DirectX 12 → Vulkan).
    #[serde(default = "default_true")]
    pub enable_vkd3d: bool,
    /// Enable DXVK-NVAPI (DLSS / Reflex on NVIDIA GPUs).
    #[serde(default)]
    pub enable_dxvk_nvapi: bool,
    /// Enable Linux kernel `/dev/ntsync` when available.
    #[serde(default = "default_true")]
    pub enable_ntsync: bool,
    /// Enable Wine Esync fallback.
    #[serde(default = "default_true")]
    pub enable_esync: bool,
    /// Enable Wine Fsync fallback.
    #[serde(default = "default_true")]
    pub enable_fsync: bool,
    /// Automatically engage NeoDesk Game Mode (`gamemoderun` + `scx_lavd` + compositor Game Mode).
    #[serde(default = "default_true")]
    pub enable_gamemode: bool,
    /// Wrap game execution inside `gamescope` microcompositor.
    #[serde(default)]
    pub gamescope_enabled: bool,
    /// Gamescope output width (`0` = native display width).
    #[serde(default)]
    pub gamescope_width: u32,
    /// Gamescope output height (`0` = native display height).
    #[serde(default)]
    pub gamescope_height: u32,
    /// Gamescope FPS limiter (`0` = uncapped).
    #[serde(default)]
    pub gamescope_fps_limit: u32,
    /// Gamescope upscaler filter (`"auto"`, `"fsr"`, `"nis"`, `"integer"`, `"pixel"`).
    #[serde(default = "default_upscaler")]
    pub gamescope_upscaler: String,
    /// Enable Gamescope HDR output passthrough.
    #[serde(default)]
    pub gamescope_hdr: bool,
    /// Configured Win32 `LogPixels` DPI (`0` = auto-match active display scale, `96` = 100%,
    /// `120` = 125%, `144` = 150%, `192` = 200%).
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// Additional `.desktop` shortcuts created by multi-app installers (cleaned up atomically).
    #[serde(default)]
    pub extra_desktop_entries: Vec<PathBuf>,
    /// Additional extracted icons created by multi-app installers (cleaned up atomically).
    #[serde(default)]
    pub extra_icons: Vec<PathBuf>,
    /// The MIME types and link types (`x-scheme-handler/tel`) that the app registered.
    #[serde(default)]
    pub mime_types: Vec<String>,
}

impl Default for AppManifest {
    fn default() -> Self {
        Self {
            app_id: String::new(),
            name: String::new(),
            executable: String::new(),
            args: Vec::new(),
            engine: WindowsEngine::Wine11,
            runner_version: None,
            driver: GraphicsDriver::Wayland,
            dll_overrides: BTreeMap::new(),
            extra_env: BTreeMap::new(),
            desktop_entry: None,
            icon_path: None,
            cover_path: None,
            umu_id: None,
            runtime_verbs: Vec::new(),
            working_dir: None,
            is_game: false,
            is_native_linux: false,
            source: None,
            favorite: false,
            playtime_secs: 0,
            last_played_epoch: 0,
            realtime_audio: false,
            show_fps_overlay: false,
            enable_dxvk: true,
            enable_vkd3d: true,
            enable_dxvk_nvapi: false,
            enable_ntsync: true,
            enable_esync: true,
            enable_fsync: true,
            enable_gamemode: true,
            gamescope_enabled: false,
            gamescope_width: 0,
            gamescope_height: 0,
            gamescope_fps_limit: 0,
            gamescope_upscaler: default_upscaler(),
            gamescope_hdr: false,
            dpi: default_dpi(),
            extra_desktop_entries: Vec::new(),
            extra_icons: Vec::new(),
            mime_types: Vec::new(),
        }
    }
}

/// Application shortcut discovered inside an isolated Windows prefix after an installer finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredShortcut {
    /// Human-readable application name (from `.lnk` stem/description or `.exe` metadata).
    pub name: String,
    /// Resolved host Unix path inside `pfx/drive_c/...`.
    pub executable: PathBuf,
    /// Optional command-line arguments from the `.lnk` shortcut.
    pub args: Vec<String>,
    /// Optional resolved host working directory.
    pub working_dir: Option<PathBuf>,
}

/// Resolve the effective Win32 `LogPixels` DPI for a prefix: `manifest_dpi == 0` follows the
/// active display scale (`monitor_dpi`, e.g. `192` on a `2×` Retina screen, `96` on `1×`), while
/// any non-zero value honors the user's explicit scaling override from the Bar menu.
#[must_use]
pub fn resolve_effective_dpi(manifest_dpi: u32, monitor_dpi: u32) -> u32 {
    if manifest_dpi == 0 { monitor_dpi.clamp(96, 288) } else { manifest_dpi.clamp(96, 288) }
}

/// Sanitize a human app name into a safe, portable lowercase `app_id` slug.
#[must_use]
pub fn sanitize_app_id(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() { "windows-app".to_owned() } else { slug }
}

/// Root folder holding all isolated Windows prefixes (`$XDG_DATA_HOME/neodesk/compat/windows`).
#[must_use]
pub fn prefixes_root(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join(paths::APP_NAME).join(WINDOWS_PREFIXES_SUBDIR)
}

/// Path to one app's isolated prefix root (`.../<app_id>`).
#[must_use]
pub fn prefix_dir(dirs: &XdgDirs, app_id: &str) -> PathBuf {
    prefixes_root(dirs).join(sanitize_app_id(app_id))
}

/// Persistent game/data library directory kept strictly outside `pfx/` so non-destructive
/// environment repairs rebuild the runtime without touching downloaded games.
#[must_use]
pub fn library_dir(prefix_path: &Path) -> PathBuf {
    prefix_path.join("library")
}

/// Ensure `<prefix_path>/library` exists and is linked from `<prefix_path>/pfx/drive_c/Games`.
///
/// # Errors
/// Returns an `io::Error` if creating directories or the symlink fails.
pub fn ensure_isolated_library_link(prefix_path: &Path) -> std::io::Result<PathBuf> {
    let lib = library_dir(prefix_path);
    fs::create_dir_all(&lib)?;
    let drive_c = prefix_path.join("pfx/drive_c");
    fs::create_dir_all(&drive_c)?;
    let games_link = drive_c.join("Games");
    if games_link.symlink_metadata().is_err() {
        std::os::unix::fs::symlink(&lib, &games_link)?;
    }
    Ok(lib)
}

/// Standard Windows user folders linked directly to Linux `$HOME` (`H137`).
pub const STANDARD_USER_FOLDERS: [&str; 6] = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos"];

/// Cloud storage & backup roots linked directly to Linux `$HOME` whenever present so Windows
/// cloud/backup clients read & write the user's real directories instead of isolated stubs (`H137`).
pub const CLOUD_USER_FOLDERS: [&str; 7] =
    ["OneDrive", "iCloudDrive", "iCloudPhotos", "Dropbox", "Google Drive", "Nextcloud", "Proton Drive"];

fn ensure_symlink_to_real(win_folder: &Path, real_dir: &Path) {
    match win_folder.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {}
        Ok(meta) if meta.is_dir() => {
            // Only replace if empty so we never clobber user files saved in an existing prefix.
            if fs::read_dir(win_folder).is_ok_and(|mut it| it.next().is_none()) && fs::remove_dir(win_folder).is_ok() {
                let _ = std::os::unix::fs::symlink(real_dir, win_folder);
            }
        }
        Err(_) => {
            if let Some(parent) = win_folder.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = std::os::unix::fs::symlink(real_dir, win_folder);
        }
        Ok(_) => {}
    }
}

/// Seamlessly link standard Windows user folders (`Desktop`, `Documents`, `Downloads`, `Pictures`,
/// `Music`, `Videos`) and active cloud/backup roots (`OneDrive`, `iCloudDrive`, `iCloudPhotos`,
/// `Dropbox`, `Google Drive`, `Nextcloud`, `Proton Drive`) inside the prefix to the user's real
/// Linux `$HOME` folders so Open/Save dialogs and always-running backup/cloud apps access the real
/// user folders directly with zero isolated stub copies (`H137`).
pub fn sync_user_folder_links(prefix_path: &Path, home: &Path) {
    let users_dir = prefix_path.join("pfx/drive_c/users");
    let username = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
    let mut targets = vec![users_dir.join(&username)];
    if users_dir.join("steamuser").is_dir() {
        targets.push(users_dir.join("steamuser"));
    }
    for user_root in targets {
        if fs::create_dir_all(&user_root).is_err() {
            continue;
        }
        for folder in STANDARD_USER_FOLDERS {
            let real_dir = home.join(folder);
            if !real_dir.is_dir() {
                continue;
            }
            ensure_symlink_to_real(&user_root.join(folder), &real_dir);
        }
        for cloud in CLOUD_USER_FOLDERS {
            let real_dir = home.join(cloud);
            if !real_dir.is_dir() {
                continue;
            }
            ensure_symlink_to_real(&user_root.join(cloud), &real_dir);
        }
        // Apple iCloud Photos default location (`Pictures\iCloud Photos`) -> real `~/Pictures/iCloud Photos`.
        let real_icloud_photos = home.join("Pictures").join("iCloud Photos");
        if real_icloud_photos.is_dir() {
            ensure_symlink_to_real(&user_root.join("Pictures").join("iCloud Photos"), &real_icloud_photos);
        }
    }
}

/// Pre-create and symlink real `$HOME` cloud root folders for known cloud/backup apps (`apple-icloud`,
/// `onedrive`, `dropbox`, `google-drive`) before first launch so the app never traps files in a prefix stub.
pub fn ensure_cloud_app_home_folders(prefix_path: &Path, home: &Path, app_id: &str) {
    let lower = app_id.to_ascii_lowercase();
    if lower.contains("icloud") {
        let _ = fs::create_dir_all(home.join("iCloudDrive"));
        let _ = fs::create_dir_all(home.join("Pictures").join("iCloud Photos"));
    } else if lower.contains("onedrive") {
        let _ = fs::create_dir_all(home.join("OneDrive"));
    } else if lower.contains("dropbox") {
        let _ = fs::create_dir_all(home.join("Dropbox"));
    } else if lower.contains("google-drive") || lower.contains("googledrive") {
        let _ = fs::create_dir_all(home.join("Google Drive"));
    }
    sync_user_folder_links(prefix_path, home);
}

/// Non-destructively repair an app or game launcher's runtime environment (`pfx/`) while
/// preserving 100% of `manifest.toml`, desktop entries, and downloaded games in `library/`.
///
/// # Errors
/// Returns an `io::Error` if the app manifest is missing or rebuilding the runtime folder fails.
pub fn repair_environment(prefix_path: &Path) -> std::io::Result<PathBuf> {
    let manifest = load_manifest(prefix_path)?;
    let lib = library_dir(prefix_path);
    fs::create_dir_all(&lib)?;
    let pfx = prefix_path.join("pfx");
    paths::remove_tree(&pfx)?;
    ensure_isolated_library_link(prefix_path)?;
    let reg = render_registry_patch_with_dpi(manifest.driver, None, manifest.dpi);
    write_registry_patch(&prefix_path.join("neodesk.reg"), &reg)?;
    Ok(lib)
}

/// Whether the host Linux kernel exposes `/dev/ntsync` for native NT synchronization.
#[must_use]
pub fn kernel_has_ntsync() -> bool {
    Path::new(NTSYNC_DEVICE).exists()
}

/// Whether system-packaged `wine-mono` is available locally under `/usr/share/wine/mono`.
#[must_use]
pub fn has_local_wine_mono() -> bool {
    fs::read_dir("/usr/share/wine/mono").is_ok_and(|mut it| it.next().is_some())
}

/// Whether system-packaged `wine-gecko` is available locally under `/usr/share/wine/gecko`.
#[must_use]
pub fn has_local_wine_gecko() -> bool {
    fs::read_dir("/usr/share/wine/gecko").is_ok_and(|mut it| it.next().is_some())
}

/// Detected host GPU topology from `/sys/class/drm` and Mesa GLVND ICDs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // flat 4-bit hardware capability summary
pub struct HostGpuProfile {
    /// True when an Intel GPU (`0x8086`) exposes a DRM node.
    pub has_intel_drm: bool,
    /// True when an AMD GPU (`0x1002`) exposes a DRM node.
    pub has_amd_drm: bool,
    /// True when an NVIDIA GPU (`0x10de`) has an active proprietary `nvidia` DRM node.
    pub has_nvidia_proprietary_drm: bool,
    /// True when `/usr/share/glvnd/egl_vendor.d/50_mesa.json` is installed on the host.
    pub mesa_egl_icd_present: bool,
}

/// Detect the host's active DRM GPU topology and Mesa GLVND presence (read-only `/sys/class/drm`).
#[must_use]
pub fn detect_host_gpu_profile() -> HostGpuProfile {
    let mut profile = HostGpuProfile {
        mesa_egl_icd_present: Path::new("/usr/share/glvnd/egl_vendor.d/50_mesa.json").is_file(),
        ..HostGpuProfile::default()
    };
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return profile;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("card") || name_str.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let Ok(vendor) = fs::read_to_string(dev.join("vendor")) else {
            continue;
        };
        let vendor = vendor.trim();
        if vendor.eq_ignore_ascii_case("0x8086") {
            profile.has_intel_drm = true;
        } else if vendor.eq_ignore_ascii_case("0x1002") {
            profile.has_amd_drm = true;
        } else if vendor.eq_ignore_ascii_case("0x10de") {
            let uevent = fs::read_to_string(dev.join("uevent")).unwrap_or_default();
            if uevent.lines().any(|l| l.trim().eq_ignore_ascii_case("DRIVER=nvidia")) {
                profile.has_nvidia_proprietary_drm = true;
            }
        }
    }
    profile
}

/// Build the launch environment variables for `manifest` inside `prefix_path`.
#[must_use]
pub fn build_launch_env(manifest: &AppManifest, prefix_path: &Path, has_ntsync: bool) -> BTreeMap<String, String> {
    build_launch_env_with_profile(
        manifest,
        prefix_path,
        has_ntsync,
        has_local_wine_mono(),
        has_local_wine_gecko(),
        &detect_host_gpu_profile(),
    )
}

/// Build launch environment variables with explicit system Mono/Gecko availability flags
/// (uses an empty [`HostGpuProfile`] for deterministic host-independent unit testing).
#[must_use]
pub fn build_launch_env_with_system(
    manifest: &AppManifest,
    prefix_path: &Path,
    has_ntsync: bool,
    local_mono: bool,
    local_gecko: bool,
) -> BTreeMap<String, String> {
    build_launch_env_with_profile(
        manifest,
        prefix_path,
        has_ntsync,
        local_mono,
        local_gecko,
        &HostGpuProfile::default(),
    )
}

/// Build launch environment variables with explicit system Mono/Gecko flags and host GPU profile.
#[must_use]
#[allow(clippy::too_many_lines)] // cohesive Wine/DXVK/VKD3D/Audio/LAA/GPU launch environment builder
pub fn build_launch_env_with_profile(
    manifest: &AppManifest,
    prefix_path: &Path,
    has_ntsync: bool,
    local_mono: bool,
    local_gecko: bool,
    gpu: &HostGpuProfile,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("WINEPREFIX".to_owned(), prefix_path.join("pfx").to_string_lossy().into_owned());
    // Always disable winemenubuilder.exe so Wine never pollutes ~/.local/share/applications.
    // Only suppress mscoree/mshtml when local wine-mono/wine-gecko packages are absent so
    // download popups never appear while installed .NET/HTML support stays active automatically.
    let mut overrides = manifest.dll_overrides.clone();
    overrides.entry("winemenubuilder.exe".to_owned()).or_default();
    // Prefer an app's bundled Microsoft D3DCompiler_47.dll (e.g. Adobe Dimension, Substance 3D,
    // CEF/Electron, Unity/Unreal) over Wine's vkd3d-shader builtin which lacks HLSL SM5 intrinsics
    // such as `reversebits()`, while falling back cleanly to builtin when unbundled.
    overrides.entry("d3dcompiler_47".to_owned()).or_insert_with(|| "native,builtin".to_owned());
    if !local_mono {
        overrides.entry("mscoree".to_owned()).or_default();
    }
    if !local_gecko {
        overrides.entry("mshtml".to_owned()).or_default();
    }
    // Native Microsoft .NET Framework 4.x (`clr.dll`) unloads and reloads `ole32.dll` during
    // startup; use Wine's builtin `ole32.dll` rather than the Office COM activation forwarder
    // unless a recipe explicitly requests otherwise.
    let uses_native_dotnet = overrides.get("mscoree").is_some_and(|v| v.contains("native"))
        || manifest.runtime_verbs.iter().any(|v| {
            v.eq_ignore_ascii_case("dotnet48")
                || v.eq_ignore_ascii_case("dotnet472")
                || v.eq_ignore_ascii_case("dotnet462")
        });
    if uses_native_dotnet {
        overrides.entry("ole32".to_owned()).or_insert_with(|| "builtin".to_owned());
    }
    // Whenever Visual C++ 2015-2022 Runtime (`vcrun2022`) is provisioned, prefer the installed
    // native Microsoft CRT/STL DLLs so Wine's builtin `msvcp140` never shadows native
    // concurrency/condition-variable primitives (e.g. JUCE / Resolume Arena 7).
    if manifest.runtime_verbs.iter().any(|v| v.eq_ignore_ascii_case("vcrun2022")) {
        for dll in [
            "concrt140",
            "mfc140",
            "mfc140u",
            "mfcm140",
            "mfcm140u",
            "msvcp140",
            "msvcp140_1",
            "msvcp140_2",
            "msvcp140_atomic_wait",
            "vcomp140",
            "vcruntime140",
            "vcruntime140_1",
        ] {
            overrides.entry(dll.to_owned()).or_insert_with(|| "native,builtin".to_owned());
        }
    }
    // Whenever DXVK is enabled via runtime_verbs or explicit native dxgi/d3d11 overrides, wire the
    // full DXVK DLL set (`d3d9`, `d3d10core`, `d3d11`, `dxgi` = `native,builtin`) so WPF/Direct3D
    // apps never silently fall back to WineD3D software rendering or mix Wine's builtin d3d10core
    // with DXVK's dxgi.dll. Respect explicit `"builtin"` overrides (e.g. Ableton Live, which calls
    // `dxgi.dll.DXGID3D10CreateDevice` not exported by DXVK).
    let wants_native_dx = |dll: &str| overrides.get(dll).is_some_and(|mode| mode.contains("native"));
    let uses_dxvk = manifest.enable_dxvk
        && (wants_native_dx("dxgi")
            || wants_native_dx("d3d11")
            || manifest.runtime_verbs.iter().any(|v| v.eq_ignore_ascii_case("dxvk")));
    let uses_vkd3d = manifest.enable_vkd3d
        && (wants_native_dx("d3d12")
            || manifest
                .runtime_verbs
                .iter()
                .any(|v| v.eq_ignore_ascii_case("vkd3d") || v.eq_ignore_ascii_case("vkd3d-proton")));
    if uses_dxvk {
        overrides.entry("d3d9".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        overrides.entry("d3d10core".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        overrides.entry("d3d11".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        overrides.entry("dxgi".to_owned()).or_insert_with(|| "native,builtin".to_owned());
    }
    if uses_vkd3d {
        overrides.entry("d3d12".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        overrides.entry("d3d12core".to_owned()).or_insert_with(|| "native,builtin".to_owned());
    }
    let override_spec: String =
        overrides.iter().map(|(dll, mode)| format!("{dll}={mode}")).collect::<Vec<_>>().join(";");
    env.insert("WINEDLLOVERRIDES".to_owned(), override_spec);

    // Respect PE `IMAGE_FILE_LARGE_ADDRESS_AWARE` on non-game desktop apps & installers (e.g.
    // 32-bit Inno Setup 6.4+ / Delphi FastMM4) so TkG LAA builds never force 4 GiB top-down
    // virtual allocations onto non-LAA 32-bit binaries.
    if !manifest.is_game {
        env.insert("WINE_LARGE_ADDRESS_AWARE".to_owned(), "0".to_owned());
    }

    if has_ntsync && manifest.enable_ntsync {
        env.insert("WINE_NTSYNC".to_owned(), "1".to_owned());
        env.insert("PROTON_USE_NTSYNC".to_owned(), "1".to_owned());
    } else {
        if manifest.enable_fsync {
            env.insert("WINEFSYNC".to_owned(), "1".to_owned());
        } else {
            env.insert("WINEFSYNC".to_owned(), "0".to_owned());
            env.insert("PROTON_NO_FSYNC".to_owned(), "1".to_owned());
        }
        if manifest.enable_esync {
            env.insert("WINEESYNC".to_owned(), "1".to_owned());
        } else {
            env.insert("WINEESYNC".to_owned(), "0".to_owned());
            env.insert("PROTON_NO_ESYNC".to_owned(), "1".to_owned());
        }
    }
    if !manifest.enable_dxvk {
        env.insert("PROTON_USE_WINED3D".to_owned(), "1".to_owned());
    }
    if !manifest.enable_vkd3d {
        env.insert("PROTON_NO_D3D12".to_owned(), "1".to_owned());
    } else if manifest
        .runtime_verbs
        .iter()
        .any(|v| v.eq_ignore_ascii_case("vkd3d") || v.eq_ignore_ascii_case("vkd3d-proton"))
        || overrides.contains_key("d3d12")
    {
        // Expose DirectX 12.1 feature level cleanly for creative/GPU probes (e.g. Adobe sniffer.exe).
        env.insert("VKD3D_FEATURE_LEVEL".to_owned(), "12_1".to_owned());
    }
    if manifest.enable_dxvk_nvapi {
        env.insert("PROTON_ENABLE_NVAPI".to_owned(), "1".to_owned());
        env.insert("DXVK_ENABLE_NVAPI".to_owned(), "1".to_owned());
    }
    // Upstream Neutron#76: when no NVIDIA GPU exposes a proprietary DRM node alongside an Intel/AMD
    // display GPU, pin Mesa EGL/GLX explicitly so installed `nvidia-utils` never hijacks OpenGL
    // initialization in After Effects, Premiere, Media Encoder, or CAD apps.
    if !gpu.has_nvidia_proprietary_drm && (gpu.has_intel_drm || gpu.has_amd_drm) && gpu.mesa_egl_icd_present {
        env.insert(
            "__EGL_VENDOR_LIBRARY_FILENAMES".to_owned(),
            "/usr/share/glvnd/egl_vendor.d/50_mesa.json".to_owned(),
        );
        env.insert("__GLX_VENDOR_LIBRARY_NAME".to_owned(), "mesa".to_owned());
    }
    // Upstream Neutron#78: on hybrid laptops with both an Intel/AMD iGPU and an active NVIDIA dGPU,
    // steer DXVK/VKD3D device selection to the discrete NVIDIA GPU so creative/gaming apps never
    // bind the iGPU or fail swapchain creation.
    if gpu.has_nvidia_proprietary_drm && (gpu.has_intel_drm || gpu.has_amd_drm) {
        env.insert("DXVK_FILTER_DEVICE_NAME".to_owned(), "NVIDIA".to_owned());
        env.insert("VKD3D_FILTER_DEVICE_NAME".to_owned(), "NVIDIA".to_owned());
    }
    // Upstream GE-Proton#1075 / vkd3d-proton#3583: disable VK_EXT_descriptor_heap by default on
    // proprietary NVIDIA drivers to prevent black DX12 scenes (HUD-only) and Xid 13 MMU faults
    // (overridable via `manifest.extra_env` VKD3D_CONFIG).
    if gpu.has_nvidia_proprietary_drm && manifest.enable_vkd3d {
        env.insert("VKD3D_CONFIG".to_owned(), "no_descriptor_heap".to_owned());
    }
    if manifest.show_fps_overlay {
        env.insert("MANGOHUD".to_owned(), "1".to_owned());
    }
    if manifest.driver == GraphicsDriver::Wayland {
        env.insert("DISPLAY".to_owned(), String::new());
        // Defense-in-depth for pure-WoW64 32-bit processes/installers: Neutron's a16-rdrnolk
        // SKIP_LOADER_INIT reader thread skips Wow64LdrpInitialize on 32-bit winewayland.drv.
        env.insert("NEUTRON_WAYLAND_READER_NOLOCK".to_owned(), "0".to_owned());
        // Qt6 Quick apps (Audacity 4, MuseScore 4, etc.) default to D3D11 RHI on Windows which
        // presents blank swapchain frames on Wine Wayland; OpenGL RHI renders full GPU-accelerated
        // Qt6 Quick UI crisply out of the box (overridable via `manifest.extra_env`).
        env.insert("QSG_RHI_BACKEND".to_owned(), "opengl".to_owned());
        // Enforce strict Windows/NVIDIA in-order Vulkan WSI presentation semantics on Mesa drivers
        // (prevents Mesa ANV unordered WSI submits from racing ahead of 2D UI overlay passes on
        // Intel Iris Xe apps such as Adobe Substance 3D Modeler, `H199`; zero stall overhead and
        // ignored by NVIDIA proprietary Vulkan; overridable via `manifest.extra_env`).
        env.insert("vk_wsi_disable_unordered_submits".to_owned(), "true".to_owned());
        // Required by wine-neodesk's cross-process DirectComposition WebView2 bridge so DXVK's
        // `CreateSwapChainForComposition` succeeds for embedded `msedgewebview2.exe` hosts
        // (Microsoft 365 OneAuth sign-in, Adobe Creative Cloud, FL Studio, etc.).
        if uses_dxvk {
            env.insert("DXVK_CONFIG".to_owned(), "dxgi.enableDummyCompositionSwapchain = True".to_owned());
        }
        if manifest.engine == WindowsEngine::GeProton {
            env.insert("PROTON_ENABLE_WAYLAND".to_owned(), "1".to_owned());
        }
    }
    if let Some(umu_id) = manifest.umu_id.as_deref().filter(|s| !s.is_empty()) {
        env.insert("GAMEID".to_owned(), umu_id.to_owned());
    }
    if manifest.realtime_audio {
        env.insert("PIPEWIRE_LATENCY".to_owned(), "128/48000".to_owned());
        env.insert("WINEASIO_NUMBER_INPUTS".to_owned(), "4".to_owned());
        env.insert("WINEASIO_NUMBER_OUTPUTS".to_owned(), "4".to_owned());
    }
    // Silence internal runtime debug spam & wait dialogs so apps launch fast and never expose
    // translation-layer popups or logs.
    env.insert("WINEBOOT_HIDE_DIALOG".to_owned(), "1".to_owned());
    env.insert("WINEDEBUG".to_owned(), "-all".to_owned());
    env.insert("DXVK_LOG_LEVEL".to_owned(), "none".to_owned());
    env.insert("VKD3D_DEBUG".to_owned(), "none".to_owned());
    // Apply per-game custom environment overrides last so user/script tweaks always win.
    for (k, v) in &manifest.extra_env {
        let key = k.trim();
        if !key.is_empty() && !key.contains('=') && !key.contains('\0') {
            env.insert(key.to_owned(), v.clone());
        }
    }
    env
}

/// Build `gamescope` wrapper arguments for `manifest` when Gamescope scaling is enabled.
#[must_use]
pub fn build_gamescope_args(manifest: &AppManifest) -> Vec<String> {
    if !manifest.gamescope_enabled {
        return Vec::new();
    }
    let mut args = Vec::new();
    if manifest.gamescope_width > 0 && manifest.gamescope_height > 0 {
        args.push("-W".to_owned());
        args.push(manifest.gamescope_width.to_string());
        args.push("-H".to_owned());
        args.push(manifest.gamescope_height.to_string());
    }
    if manifest.gamescope_fps_limit > 0 {
        args.push("-r".to_owned());
        args.push(manifest.gamescope_fps_limit.to_string());
    }
    match manifest.gamescope_upscaler.trim().to_ascii_lowercase().as_str() {
        "fsr" | "nis" | "integer" | "pixel" => {
            args.push("-F".to_owned());
            args.push(manifest.gamescope_upscaler.trim().to_ascii_lowercase());
        }
        _ => {}
    }
    if manifest.gamescope_hdr {
        args.push("--hdr-enabled".to_owned());
    }
    args.push("-f".to_owned());
    args.push("--".to_owned());
    args
}

/// RGB triple (`0..=255`) used to sync NeoDesk's active glass palette into Win32 `Control Panel\Colors`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    fn win32_spec(self) -> String {
        format!("{} {} {}", self.0, self.1, self.2)
    }
}

/// Palette subset synced into a Windows prefix's `Control Panel\Colors` registry key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Win32Palette {
    /// Window background color.
    pub window_bg: Rgb,
    /// Primary foreground text color.
    pub window_text: Rgb,
    /// Accent selection highlight color.
    pub highlight: Rgb,
    /// Highlighted text color.
    pub highlight_text: Rgb,
    /// Button/menu surface color.
    pub button_face: Rgb,
}

impl Win32Palette {
    /// Derive a Win32 `Control Panel\Colors` palette directly from the active NeoDesk [`theme_model::Theme`].
    #[must_use]
    pub fn from_theme(theme: &theme_model::Theme) -> Self {
        let to_rgb = |c: theme_model::Rgb| Rgb(c.r, c.g, c.b);
        let highlight_text =
            if theme_model::contrast(theme.accent, theme.bg) >= theme_model::contrast(theme.accent, theme.hi) {
                theme.bg
            } else {
                theme.hi
            };
        Self {
            window_bg: to_rgb(theme.bg),
            window_text: to_rgb(theme.light),
            highlight: to_rgb(theme.accent),
            highlight_text: to_rgb(highlight_text),
            button_face: to_rgb(theme.base),
        }
    }
}

fn format_reg_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Encode strings as a Windows `.reg` `REG_MULTI_SZ` UTF-16LE `hex(7):...` value.
fn encode_reg_multi_sz(entries: &[impl AsRef<str>]) -> String {
    let mut bytes = Vec::new();
    for entry in entries {
        for unit in entry.as_ref().encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0_u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0_u16.to_le_bytes());
    format!("hex(7):{}", format_reg_hex_bytes(&bytes))
}

/// Encode a 92-byte Win32 `LOGFONTW` struct as a `.reg` `REG_BINARY` `hex:...` value.
fn encode_reg_logfontw(face: &str, height_px: i32, font_weight: i32) -> String {
    let mut bytes = [0_u8; 92];
    bytes[0..4].copy_from_slice(&height_px.to_le_bytes());
    bytes[16..20].copy_from_slice(&font_weight.to_le_bytes());
    bytes[23] = 1; // DEFAULT_CHARSET
    for (idx, unit) in face.encode_utf16().take(31).enumerate() {
        let off = 28 + idx * 2;
        bytes[off..off + 2].copy_from_slice(&unit.to_le_bytes());
    }
    format!("hex:{}", format_reg_hex_bytes(&bytes))
}

/// Fonts that Windows apps take characters from which the font of the text does not have, in this order
/// (`FontLink\SystemLink`, `file,family`). [`linked_fonts`] adds the fonts for Han characters after `Noto Sans`, which is
/// first because it knows where accents go on Latin, Greek, and Cyrillic letters (#255). All but the last three come with
/// `noto-fonts`; `NeoDesk Emoji` follows them because some emoji are plain symbols in Noto (#194); `Plangothic P1` and `Plangothic P2`
/// (`plangothic-fonts-neodesk`) sit strictly last for CJK Unified Ideographs Extensions B–I (`U+20000`–`U+3FFFF`) so
/// they never shadow BMP CJK in Noto or emoji in `NeoDesk Emoji` (#200).
const LINKED_FONTS: [&str; 73] = [
    "NotoSans-Regular.ttf,Noto Sans",
    "NotoSansSymbols2-Regular.ttf,Noto Sans Symbols 2",
    "NotoSansDevanagari-Regular.ttf,Noto Sans Devanagari",
    "NotoSansThai-Regular.ttf,Noto Sans Thai",
    "NotoSansHebrew-Regular.ttf,Noto Sans Hebrew",
    "NotoSansSinhala-Regular.ttf,Noto Sans Sinhala",
    "NotoSerifTibetan-Regular.ttf,Noto Serif Tibetan",
    "NotoSansThaana-Regular.ttf,Noto Sans Thaana",
    "NotoSansMath-Regular.ttf,Noto Sans Math",
    "NotoSansYi-Regular.ttf,Noto Sans Yi",
    "NotoSansEgyptianHieroglyphs-Regular.ttf,Noto Sans EgyptHiero",
    "NotoSansCanadianAboriginal-Regular.ttf,Noto Sans Canadian Aboriginal",
    "NotoSansEthiopic-Regular.ttf,Noto Sans Ethiopic",
    "NotoSansSymbols-Regular.ttf,Noto Sans Symbols",
    "NotoSansVai-Regular.ttf,Noto Sans Vai",
    "NotoSansArabic-Regular.ttf,Noto Sans Arabic",
    "NotoSansMyanmar-Regular.ttf,Noto Sans Myanmar",
    "NotoSansGeorgian-Regular.ttf,Noto Sans Georgian",
    "NotoSansCherokee-Regular.ttf,Noto Sans Cherokee",
    "NotoSansMongolian-Regular.ttf,Noto Sans Mongolian",
    "NotoSansKhmer-Regular.ttf,Noto Sans Khmer",
    "NotoSansCoptic-Regular.ttf,Noto Sans Coptic",
    "NotoSansMalayalam-Regular.ttf,Noto Sans Malayalam",
    "NotoSansBrahmi-Regular.ttf,Noto Sans Brahmi",
    "NotoSansTelugu-Regular.ttf,Noto Sans Telugu",
    "NotoSansBengali-Regular.ttf,Noto Sans Bengali",
    "NotoSansArmenian-Regular.ttf,Noto Sans Armenian",
    "NotoSansGlagolitic-Regular.ttf,Noto Sans Glagolitic",
    "NotoSansOriya-Regular.ttf,Noto Sans Oriya",
    "NotoSansKannada-Regular.ttf,Noto Sans Kannada",
    "NotoSansGujarati-Regular.ttf,Noto Sans Gujarati",
    "NotoSansJavanese-Regular.ttf,Noto Sans Javanese",
    "NotoSansRunic-Regular.ttf,Noto Sans Runic",
    "NotoSansAdlam-Regular.ttf,Noto Sans Adlam",
    "NotoSansBamum-Regular.ttf,Noto Sans Bamum",
    "NotoSansLao-Regular.ttf,Noto Sans Lao",
    "NotoSansNewTaiLue-Regular.ttf,Noto Sans New Tai Lue",
    "NotoSansDeseret-Regular.ttf,Noto Sans Deseret",
    "NotoSansGurmukhi-Regular.ttf,Noto Sans Gurmukhi",
    "NotoSansSyriac-Regular.ttf,Noto Sans Syriac",
    "NotoSansOldTurkic-Regular.ttf,Noto Sans Old Turkic",
    "NotoSansOsage-Regular.ttf,Noto Sans Osage",
    "NotoSansTamil-Regular.ttf,Noto Sans Tamil",
    "NotoSansChakma-Regular.ttf,Noto Sans Chakma",
    "NotoSansKharoshthi-Regular.ttf,Noto Sans Kharoshthi",
    "NotoSansMeeteiMayek-Regular.ttf,Noto Sans Meetei Mayek",
    "NotoSansNKo-Regular.ttf,Noto Sans NKo",
    "NotoSansTifinagh-Regular.ttf,Noto Sans Tifinagh",
    "NotoSansPhagsPa-Regular.ttf,Noto Sans PhagsPa",
    "NotoSansLisu-Regular.ttf,Noto Sans Lisu",
    "NotoSansOlChiki-Regular.ttf,Noto Sans Ol Chiki",
    "NotoSansElbasan-Regular.ttf,Noto Sans Elbasan",
    "NotoSansOldItalic-Regular.ttf,Noto Sans Old Italic",
    "NotoSansTaiLe-Regular.ttf,Noto Sans Tai Le",
    "NotoSansSoraSompeng-Regular.ttf,Noto Sans Sora Sompeng",
    "NotoSansOldSouthArabian-Regular.ttf,Noto Sans Old South Arabian",
    "NotoSansImperialAramaic-Regular.ttf,Noto Sans ImpAramaic",
    "NotoSansOsmanya-Regular.ttf,Noto Sans Osmanya",
    "NotoSansBuginese-Regular.ttf,Noto Sans Buginese",
    "NotoSansInscriptionalParthian-Regular.ttf,Noto Sans Inscriptional Parthian",
    "NotoSansOgham-Regular.ttf,Noto Sans Ogham",
    "NotoSansGothic-Regular.ttf,Noto Sans Gothic",
    "NotoSansInscriptionalPahlavi-Regular.ttf,Noto Sans InsPahlavi",
    "NotoSansMeroitic-Regular.ttf,Noto Sans Meroitic",
    "NotoSansBalinese-Regular.ttf,Noto Sans Balinese",
    "NotoSansMono-Regular.ttf,Noto Sans Mono",
    "NotoSansTirhuta-Regular.ttf,Noto Sans Tirhuta",
    "NotoSansGrantha-Regular.ttf,Noto Sans Grantha",
    "NotoSansSiddham-Regular.ttf,Noto Sans Siddham",
    "NotoSerifDivesAkuru-Regular.ttf,Noto Serif Dives Akuru",
    "NeoDeskEmoji.ttf,NeoDesk Emoji",
    "PlangothicP1-Regular.ttf,Plangothic P1",
    "PlangothicP2-Regular.ttf,Plangothic P2",
];

/// The font that others take the frames of text from DOS from. As on Windows, it makes them have `OEM_CHARSET` (#310).
const DOS_FONT: &str = "msgothic.ttc,MS Gothic";

/// Which form of the Han characters a language uses, as in the names of the Noto CJK fonts. Windows goes by the language
/// of the system too, and uses the Japanese forms where the language has none of its own.
fn han_form(language: &str) -> &'static str {
    let language = language.replace('-', "_").to_ascii_lowercase();
    match language.split(['.', '@']).next().unwrap_or_default() {
        "zh_tw" => "TC",
        "zh_hk" | "zh_mo" => "HK",
        l if l == "zh" || l.starts_with("zh_") => "SC",
        l if l == "ko" || l.starts_with("ko_") => "KR",
        _ => "JP",
    }
}

/// The complete list of linked fonts, with the Han characters as `language` writes them.
fn linked_fonts(language: &str) -> Vec<String> {
    let own = han_form(language);
    let han = std::iter::once(own).chain(["JP", "SC", "KR", "TC"].into_iter().filter(|form| *form != own));
    let mut fonts: Vec<String> = LINKED_FONTS.iter().map(ToString::to_string).collect();
    fonts.splice(1..1, han.map(|form| format!("NotoSansCJK-Regular.ttc,Noto Sans CJK {form}")));
    fonts.push(DOS_FONT.to_owned());
    fonts
}

/// The language of the user's system, as programs started from here get it.
fn system_language() -> String {
    ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .unwrap_or_default()
}

/// Fonts for one country's writing take Han characters in the forms of that country, whatever the language of the system:
/// name on Windows, form, and whether the characters have serifs.
const HAN_FONTS: [(&str, &str, bool); 29] = [
    ("Microsoft YaHei", "SC", false),
    ("Microsoft YaHei Light", "SC", false),
    ("Microsoft YaHei UI", "SC", false),
    ("Microsoft YaHei UI Light", "SC", false),
    ("SimSun", "SC", true),
    ("NSimSun", "SC", true),
    ("SimSun-ExtB", "SC", true),
    ("SimSun-ExtG", "SC", true),
    ("Microsoft JhengHei", "TC", false),
    ("Microsoft JhengHei Light", "TC", false),
    ("Microsoft JhengHei UI", "TC", false),
    ("Microsoft JhengHei UI Light", "TC", false),
    ("MingLiU-ExtB", "TC", true),
    ("PMingLiU-ExtB", "TC", true),
    ("MingLiU_HKSCS-ExtB", "HK", true),
    ("MingLiU_MSCS-ExtB", "HK", true),
    ("Malgun Gothic", "KR", false),
    ("Malgun Gothic Semilight", "KR", false),
    ("Yu Gothic", "JP", false),
    ("Yu Gothic Light", "JP", false),
    ("Yu Gothic Medium", "JP", false),
    ("Yu Gothic UI", "JP", false),
    ("Yu Gothic UI Light", "JP", false),
    ("Yu Gothic UI Semilight", "JP", false),
    ("Yu Gothic UI Semibold", "JP", false),
    ("MS Gothic", "JP", false),
    ("MS PGothic", "JP", false),
    ("MS UI Gothic", "JP", false),
    ("MS Mincho", "JP", true),
];

/// A font of the package `app-fonts-neodesk`, which stands in for a font of Windows.
pub struct AppFont {
    /// The file in one of [`APP_FONTS_DIRS`].
    pub file: &'static str,
    /// The name of the family.
    pub family: &'static str,
    /// `Regular`, `Bold`, `Italic`, or `Bold Italic`.
    pub style: &'static str,
    /// The font that Windows apps ask for.
    pub stands_for: &'static str,
    /// Its name in the registry's list of fonts on Windows; empty if it is not the first font of its file there.
    pub listed_as: &'static str,
    /// Its file in `C:\Windows\Fonts` on Windows; empty if it is not the first font of that file.
    pub windows_file: &'static str,
    /// Its full name on Windows, with the style.
    pub full_name: &'static str,
    /// Its `PostScript` name on Windows.
    pub post_script_name: &'static str,
    /// The typographic family on Windows, `Segoe UI` for `Segoe UI Light`; empty if the font has none.
    pub typographic_family: &'static str,
    /// The style in that family, `Light` for `Segoe UI Light`; empty if the font has none.
    pub typographic_style: &'static str,
    /// The family that `DirectWrite` lists it under; empty if it derives that from the other names itself.
    pub listed_family: &'static str,
    /// The style in that family.
    pub listed_style: &'static str,
    /// The character sets that Windows takes it for although it has no letters for them: other fonts are linked to it.
    /// Flags as in the `OS/2` table of a font.
    pub linked_sets: u32,
}

impl AppFont {
    /// The name of the file in an app's `C:\Windows\Fonts`: programs open fonts there by their Windows file name (#263).
    #[must_use]
    pub fn file_for_apps(&self) -> &'static str {
        if self.windows_file.is_empty() { self.file } else { self.windows_file }
    }

    /// The fonts that are linked to it, for `FontLink\SystemLink`. When a program asks for a font together with a character
    /// set, GDI only takes the font if it or one of these has the set (#307), and what the font doesn't have comes from
    /// these first.
    fn links(&self, language: &str) -> Vec<String> {
        const LETTERS: u32 = 0x1FE;
        const THAI: u32 = 1 << 16;
        const SIMPLIFIED_CHINESE: u32 = 1 << 18;
        const TRADITIONAL_CHINESE: u32 = 1 << 20;
        const HAN: u32 = 0x1E_0000;
        const DOS: u32 = 1 << 30;

        let own = HAN_FONTS.iter().find(|(name, ..)| *name == self.stands_for);
        let (form, serif) = own.map_or_else(|| (han_form(language), false), |(_, form, serif)| (*form, *serif));
        let kind = if serif { "Serif" } else { "Sans" };
        let noto = |form| format!("Noto{kind}CJK-Regular.ttc,Noto {kind} CJK {form}");
        // each form of the Noto fonts only has one of the Chinese character sets
        let (other_set, other_form) =
            if matches!(form, "TC" | "HK") { (SIMPLIFIED_CHINESE, "SC") } else { (TRADITIONAL_CHINESE, "TC") };

        let mut links = Vec::new();
        if own.is_some() {
            links.push(noto(form));
        }
        if self.linked_sets & THAI != 0 {
            links.push("tahoma.ttf,Tahoma".into());
        } else if self.linked_sets & LETTERS != 0 {
            links.push("segoeui.ttf,Segoe UI".into());
        }
        if own.is_none() && self.linked_sets & HAN != 0 {
            links.extend([LINKED_FONTS[0].into(), noto(form)]);
        }
        if self.linked_sets & other_set != 0 {
            links.push(noto(other_form));
        }
        if self.linked_sets & DOS != 0 {
            links.push(DOS_FONT.into());
        }
        links
    }
}

/// Where the package `app-fonts-neodesk` has its fonts. Those in the second folder are only for Windows apps: Linux apps would
/// take the emoji from there instead of their own.
pub const APP_FONTS_DIRS: [&str; 2] = ["/usr/share/fonts/app-fonts-neodesk", "/usr/share/app-fonts-neodesk/wine"];

/// The list of the fonts in that package (`packaging/app-fonts/table.py` writes it).
pub const APP_FONTS: &str = include_str!("../../../packaging/app-fonts/fonts.txt");

/// All fonts that stand in for a font of Windows.
pub fn app_fonts() -> impl Iterator<Item = AppFont> {
    APP_FONTS.lines().filter_map(|line| {
        let mut part = line.split('|');
        Some(AppFont {
            file: part.next()?,
            family: part.next()?,
            style: part.next()?,
            stands_for: part.next()?,
            listed_as: part.next()?,
            windows_file: part.next()?,
            full_name: part.next()?,
            post_script_name: part.next()?,
            typographic_family: part.next()?,
            typographic_style: part.next()?,
            listed_family: part.next()?,
            listed_style: part.next()?,
            linked_sets: u32::from_str_radix(part.next()?, 16).unwrap_or_default(),
        })
    })
}

/// Names that NeoDesk up to 0.2.12 gave to other fonts, in `FontSubstitutes` and in Wine's `Replacements`. Windows has none of
/// them there, an app that brings its own font of that name got the stand-in instead (#261), and the fonts have these names
/// themselves now.
const FORMER_SUBSTITUTES: [&str; 17] = [
    "Segoe UI",
    "Segoe UI Light",
    "Segoe UI Semilight",
    "Segoe UI Semibold",
    "Microsoft Sans Serif",
    "Consolas",
    "Lucida Console",
    "Arial Black",
    "Arial Narrow",
    "Georgia",
    "Comic Sans MS",
    "Calibri",
    "Calibri Light",
    "Cambria",
    "Arial",
    "Times New Roman",
    "Courier New",
];

/// Fonts that NeoDesk up to 0.2.12 listed in the registry under its own names. Apps find them under the names of Windows now.
fn former_font_titles() -> impl Iterator<Item = String> {
    app_fonts().filter(|font| font.family.starts_with("NeoDesk ")).map(|font| {
        if font.style == "Regular" { font.family.into() } else { format!("{} {}", font.family, font.style) }
    })
}

/// The registry entries that give Windows apps their fonts: the list of files, and where characters come from that a font
/// doesn't have. The files have the names of Windows (`provision::name_app_fonts`), so no name leads to another font. A font
/// that is really there comes before its stand-in: Wine knows the stand-ins by the maker's mark in the file.
///
/// The entries begin with the language of the system. When that changes, Wine replaces some of them with its own, and they
/// have to be written again, also if they are the same as before (#309).
fn render_fonts(out: &mut String, language: &str) {
    let _ = write!(out, "; Fonts for the system language {}\r\n[{FONTS_KEY}]\r\n", language.escape_default());
    for title in former_font_titles() {
        let _ = write!(out, "\"{title} (TrueType)\"=-\r\n");
    }
    for font in app_fonts() {
        let title = if font.listed_as.is_empty() { font.full_name } else { font.listed_as };
        let _ = write!(out, "\"{title} (TrueType)\"=\"{}\"\r\n", font.file_for_apps());
    }
    for (title, file) in [
        ("NeoDesk Emoji (TrueType)", "NeoDeskEmoji.ttf"),
        ("Selawik (TrueType)", "selawk.ttf"),
        ("Selawik Bold (TrueType)", "selawkb.ttf"),
        ("Selawik Light (TrueType)", "selawkl.ttf"),
        ("Selawik Semibold (TrueType)", "selawksb.ttf"),
        ("Selawik Semilight (TrueType)", "selawksl.ttf"),
        ("Carlito (TrueType)", "Carlito-Regular.ttf"),
        ("Carlito Bold (TrueType)", "Carlito-Bold.ttf"),
        ("Carlito Italic (TrueType)", "Carlito-Italic.ttf"),
        ("Carlito Bold Italic (TrueType)", "Carlito-BoldItalic.ttf"),
        ("Caladea (TrueType)", "Caladea-Regular.ttf"),
        ("Caladea Bold (TrueType)", "Caladea-Bold.ttf"),
        ("Caladea Italic (TrueType)", "Caladea-Italic.ttf"),
        ("Caladea Bold Italic (TrueType)", "Caladea-BoldItalic.ttf"),
        ("EmojiOne (OpenType)", "EmojiOneColor.otf"),
    ] {
        let _ = write!(out, "\"{title}\"=\"{file}\"\r\n");
    }
    out.push_str("\r\n[HKEY_CURRENT_USER\\Software\\Wine\\Fonts\\Replacements]\r\n");
    out.push_str("\"MS Shell Dlg\"=-\r\n\"MS Shell Dlg 2\"=-\r\n\"Tahoma\"=-\r\n");
    for name in FORMER_SUBSTITUTES {
        let _ = write!(out, "\"{name}\"=-\r\n");
    }
    out.push_str("\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\FontSubstitutes]\r\n");
    out.push_str("\"MS Shell Dlg\"=\"Microsoft Sans Serif\"\r\n\"MS Shell Dlg 2\"=\"Tahoma\"\r\n\"Tahoma\"=-\r\n");
    for name in FORMER_SUBSTITUTES {
        let _ = write!(out, "\"{name}\"=-\r\n");
    }
    // Wine takes what a font doesn't have from its own list first, then from the list of Tahoma (#144).
    out.push_str("\r\n[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\FontLink\\SystemLink]\r\n");
    let _ = write!(out, "\"Tahoma\"={}\r\n", encode_reg_multi_sz(&linked_fonts(language)));
    for font in app_fonts().filter(|font| font.stands_for != "Tahoma") {
        let links = font.links(language);
        if !links.is_empty() {
            let _ = write!(out, "\"{}\"={}\r\n", font.full_name, encode_reg_multi_sz(&links));
        }
    }
    out.push_str("\r\n");
}

/// Generate a pure-text `.reg` file configuring graphics driver (`wayland`/`x11`), disabling
/// `winemenubuilder`, silencing crash popups, enabling `ClearType` font smoothing, setting DPI,
/// and syncing NeoDesk's active theme palette.
#[must_use]
#[allow(clippy::too_many_lines)] // full universal OS-wide Windows registry configuration (DPI, fonts, shims, HID, palette)
pub fn render_registry_patch_with_dpi(driver: GraphicsDriver, palette: Option<Win32Palette>, dpi: u32) -> String {
    let drv = match driver {
        // Prefer native Wayland (`winewayland.drv`), with automatic X11 (`XWayland`) fallback
        // for per-process X11 apps (such as Creative Cloud Desktop's CEF 116 shell) that share a
        // prefix with native Wayland creative apps.
        GraphicsDriver::Wayland => "wayland,x11",
        GraphicsDriver::X11 => "x11",
    };
    let clean_dpi = dpi.clamp(96, 288);
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    // Advertise Windows 11 24H2 (build 26100) in both 64-bit and Wow6432Node views so 32-bit and
    // 64-bit 2026-2027 Adobe Creative Cloud, Microsoft 365, and modern Win32 apps pass OS checks.
    // Delete HKCU\Software\Wine "Version" so ntdll reads CurrentBuild=26100 from HKLM rather
    // than overriding it with Wine's hardcoded Win11 21H2 build 22000.
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine]\r\n");
    out.push_str("\"Version\"=-\r\n\r\n");
    for nt_key in [
        "HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows NT\\CurrentVersion",
        "HKEY_LOCAL_MACHINE\\Software\\Wow6432Node\\Microsoft\\Windows NT\\CurrentVersion",
    ] {
        let _ = writeln!(out, "[{nt_key}]\r");
        out.push_str("\"CurrentBuild\"=\"26100\"\r\n");
        out.push_str("\"CurrentBuildNumber\"=\"26100\"\r\n");
        out.push_str("\"CurrentMajorVersionNumber\"=dword:0000000a\r\n");
        out.push_str("\"CurrentMinorVersionNumber\"=dword:00000000\r\n");
        out.push_str("\"DisplayVersion\"=\"24H2\"\r\n");
        out.push_str("\"ProductName\"=\"Windows 11 Pro\"\r\n");
        out.push_str("\"UBR\"=dword:00000dc4\r\n\r\n");
    }
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\Drivers]\r\n");
    let _ = write!(out, "\"Graphics\"=\"{drv}\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\DllOverrides]\r\n");
    out.push_str("\"winemenubuilder.exe\"=\"\"\r\n");
    out.push_str("\"dcomp\"=-\r\n");
    out.push_str("\"d3dcompiler_47\"=\"native,builtin\"\r\n");
    out.push_str("\"ole32\"=\"native,builtin\"\r\n");
    out.push_str("\"ole32_wine\"=\"native\"\r\n");
    out.push_str("\"sppc\"=\"native,builtin\"\r\n");
    out.push_str("\"libmfx64-gen\"=\"native\"\r\n");
    out.push_str("\"amfrt64\"=\"native\"\r\n");
    out.push_str("\"appxdeploymentclient\"=\"\"\r\n");
    out.push_str("\"hvsimanagementapi\"=\"\"\r\n");
    // Prefer NeoDesk's universally staged genuine Microsoft VC++ 2015-2022 & MFC 140 DLLs
    // (`native,builtin` safely falls back to Wine builtins if a DLL has not been staged yet).
    for dll in [
        "concrt140",
        "mfc140",
        "mfc140u",
        "mfcm140",
        "mfcm140u",
        "msvcp140",
        "msvcp140_1",
        "msvcp140_2",
        "msvcp140_atomic_wait",
        "vcomp140",
        "vcruntime140",
        "vcruntime140_1",
    ] {
        let _ = write!(out, "\"{dll}\"=\"native,builtin\"\r\n");
    }
    out.push_str("\r\n");
    // Universal VC++ 2015-2022 and .NET Framework 2.0-4.8 prerequisite registry markers in both
    // 64-bit and WOW6432Node views so installers (InstallAware, InstallShield, WiX, MSI, NSIS)
    // never hang on `dism.exe /FeatureName:NetFx3` or redundant vc_redist prerequisite checks (`H195`).
    for vc_root in [
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes",
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\VisualStudio\\14.0\\VC\\Runtimes",
    ] {
        for arch in ["x64", "x86"] {
            let _ = write!(
                out,
                "[{vc_root}\\{arch}]\r\n\
                 \"Installed\"=dword:00000001\r\n\
                 \"Major\"=dword:0000000e\r\n\
                 \"Minor\"=dword:0000002c\r\n\
                 \"Bld\"=dword:0000898b\r\n\
                 \"Version\"=\"v14.44.35211.00\"\r\n\r\n"
            );
        }
    }
    for ndp_root in [
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\NET Framework Setup\\NDP",
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\NET Framework Setup\\NDP",
    ] {
        let _ = write!(
            out,
            "[{ndp_root}\\v2.0.50727]\r\n\"Install\"=dword:00000001\r\n\"SP\"=dword:00000002\r\n\r\n\
             [{ndp_root}\\v3.0]\r\n\"Install\"=dword:00000001\r\n\"SP\"=dword:00000002\r\n\r\n\
             [{ndp_root}\\v3.5]\r\n\"Install\"=dword:00000001\r\n\"SP\"=dword:00000001\r\n\"Version\"=\"3.5.30729.4926\"\r\n\r\n\
             [{ndp_root}\\v4\\Full]\r\n\"Install\"=dword:00000001\r\n\"Release\"=dword:00080eb8\r\n\"Version\"=\"4.8.03761\"\r\n\r\n"
        );
    }
    if driver == GraphicsDriver::Wayland {
        // On native Wayland, wine-neodesk's DirectComposition bridge presents cross-process Edge
        // WebView2 surfaces directly into their host window (`OneAuthWebView2Browser`, Adobe
        // Creative Cloud, FL Studio, etc.). Keep `msedgewebview2.exe` on native Win10+ with
        // `dcomp` enabled and only disable Chromium's Wine-incompatible OS sandbox.
        out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\msedgewebview2.exe]\r\n");
        out.push_str("\"Version\"=-\r\n\r\n");
        out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\msedgewebview2.exe\\DllOverrides]\r\n");
        out.push_str("\"dcomp\"=-\r\n\r\n");
    } else {
        out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\msedgewebview2.exe]\r\n");
        out.push_str("\"Version\"=\"win7\"\r\n\r\n");
        // Disable DirectComposition ONLY inside embedded Chromium/WebView2 hosts on legacy X11.
        out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\msedgewebview2.exe\\DllOverrides]\r\n");
        out.push_str("\"dcomp\"=\"\"\r\n\r\n");
    }
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\Creative Cloud.exe\\DllOverrides]\r\n");
    out.push_str("\"dcomp\"=\"\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\Creative Cloud UI Helper.exe\\DllOverrides]\r\n");
    out.push_str("\"dcomp\"=\"\"\r\n");
    out.push_str("\"d3d11\"=\"builtin\"\r\n");
    out.push_str("\"dxgi\"=\"builtin\"\r\n\r\n");
    // Configure Microsoft Edge WebView2 browser arguments per display backend: Wayland uses
    // wine-neodesk's DirectComposition bridge (`--no-sandbox` only); legacy X11 falls back to
    // windowed software compositing.
    let wv_args = if driver == GraphicsDriver::Wayland {
        "--no-sandbox"
    } else {
        "--no-sandbox --disable-gpu --disable-gpu-compositing --disable-direct-composition"
    };
    for wv_key in [
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments",
        "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Policies\\Microsoft\\Edge\\WebView2\\AdditionalBrowserArguments",
    ] {
        let _ = write!(out, "[{wv_key}]\r\n\"*\"=\"{wv_args}\"\r\n\r\n");
    }
    // Ensure Adobe Acrobat DC launches directly without Windows AppContainer Protected Mode warning
    // dialogs (NeoDesk already isolates each Windows app in its own prefix/sandbox).
    out.push_str("[HKEY_LOCAL_MACHINE\\SOFTWARE\\Policies\\Adobe\\Adobe Acrobat\\DC\\FeatureLockDown]\r\n");
    out.push_str("\"bProtectedMode\"=dword:00000000\r\n");
    out.push_str("\"bEnableAppContainer\"=dword:00000000\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Adobe\\Adobe Acrobat\\DC\\Privileged]\r\n");
    out.push_str("\"bProtectedMode\"=dword:00000000\r\n");
    out.push_str("\"bEnableAppContainer\"=dword:00000000\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\WineDbg]\r\n");
    out.push_str("\"ShowCrashDialog\"=dword:00000000\r\n\r\n");
    // Disable automatic post-mortem `winedbg --auto` spawning so shutdown exceptions never leave
    // orphaned headless `wine winedbg` processes running after a Windows app exits (`H159`).
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows NT\\CurrentVersion\\AeDebug]\r\n");
    out.push_str("\"Auto\"=\"0\"\r\n\"Debugger\"=\"\"\r\n\r\n");
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Wow6432Node\\Microsoft\\Windows NT\\CurrentVersion\\AeDebug]\r\n");
    out.push_str("\"Auto\"=\"0\"\r\n\"Debugger\"=\"\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\X11 Driver]\r\n");
    out.push_str("\"Decorated\"=\"Y\"\r\n\"Managed\"=\"Y\"\r\n\r\n");
    // Enable direct Linux hidraw / SDL passthrough for USB MIDI controllers, Stream Decks,
    // headsets, flight sticks, racing wheels, and gamepads (`H56`/`H90`), plus glitch-free
    // DirectSound buffering.
    out.push_str("[HKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Services\\winebus]\r\n");
    out.push_str("\"Enable SDL\"=dword:00000001\r\n");
    out.push_str("\"EnableHidraw\"=dword:00000001\r\n");
    out.push_str("\"DisableHidraw\"=dword:00000000\r\n");
    out.push_str("\"DisableInput\"=dword:00000000\r\n");
    out.push_str("\"Map Controllers\"=dword:00000001\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\DirectSound]\r\n");
    out.push_str("\"HelBuflen\"=\"512\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Control Panel\\Desktop]\r\n");
    let _ = write!(out, "\"LogPixels\"=dword:{clean_dpi:08x}\r\n");
    out.push_str("\"FontSmoothing\"=\"2\"\r\n");
    // Use grayscale Retina antialiasing on HiDPI displays (>= 144 DPI) to avoid subpixel RGB
    // color fringing, and ClearType on standard 96 DPI displays; always set Windows' standard
    // 1400 (0x578) gamma instead of Wine's uninitialized 0x0.
    let smoothing_type = if clean_dpi >= 144 { 1_u32 } else { 2_u32 };
    let _ = write!(out, "\"FontSmoothingType\"=dword:{smoothing_type:08x}\r\n");
    out.push_str("\"FontSmoothingGamma\"=dword:00000578\r\n");
    out.push_str("\"FontSmoothingOrientation\"=dword:00000001\r\n");
    // Beat native Windows UI snappiness: eliminate Windows' legacy 400 ms menu hover delay and
    // sluggish minimize/restore animations, and tighten hung-app shutdown timeouts (`H146`).
    out.push_str("\"MenuShowDelay\"=\"0\"\r\n");
    out.push_str("\"DragFullWindows\"=\"1\"\r\n");
    out.push_str("\"HungAppTimeout\"=\"5000\"\r\n");
    out.push_str("\"WaitToKillAppTimeout\"=\"3000\"\r\n\r\n");
    // Exact Windows 11 non-client WindowMetrics (Segoe UI 9 pt = -12 px at 96 DPI, 22 px caption,
    // 36 px caption buttons, 19 px menu bar, 17 px scrollbar, 4 px padded border) so both fresh
    // and upgraded prefixes report Windows 11 system metrics (`#148`).
    let ui_font_hex = encode_reg_logfontw("Segoe UI", -12, 400);
    out.push_str("[HKEY_CURRENT_USER\\Control Panel\\Desktop\\WindowMetrics]\r\n");
    out.push_str("\"MinAnimate\"=\"0\"\r\n");
    out.push_str("\"BorderWidth\"=\"-15\"\r\n");
    out.push_str("\"PaddedBorderWidth\"=\"-60\"\r\n");
    out.push_str("\"ScrollWidth\"=\"-255\"\r\n");
    out.push_str("\"ScrollHeight\"=\"-255\"\r\n");
    out.push_str("\"CaptionHeight\"=\"-330\"\r\n");
    out.push_str("\"CaptionWidth\"=\"-540\"\r\n");
    out.push_str("\"SmCaptionHeight\"=\"-330\"\r\n");
    out.push_str("\"SmCaptionWidth\"=\"-330\"\r\n");
    out.push_str("\"MenuHeight\"=\"-285\"\r\n");
    out.push_str("\"MenuWidth\"=\"-285\"\r\n");
    for font_key in ["CaptionFont", "SmCaptionFont", "MenuFont", "StatusFont", "MessageFont", "IconFont"] {
        let _ = write!(out, "\"{font_key}\"={ui_font_hex}\r\n");
    }
    out.push_str("\r\n");
    // Seed Windows 10/11 User Profile language list so wxWidgets apps (VisualBoyAdvance-M,
    // Audacity, FileZilla, KiCad, etc.) never display a missing `International\User Profile` dialog.
    out.push_str("[HKEY_CURRENT_USER\\Control Panel\\International\\User Profile]\r\n");
    out.push_str("\"Languages\"=hex(7):65,00,6e,00,2d,00,55,00,53,00,00,00,00,00\r\n\r\n");
    // Disable Windows Error Reporting dumps & CEIP telemetry probes so apps never stall on WER
    // uploads or background diagnostics (`H146`).
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows\\Windows Error Reporting]\r\n");
    out.push_str("\"Disabled\"=dword:00000001\r\n");
    out.push_str("\"DontShowUI\"=dword:00000001\r\n\r\n");
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Policies\\Microsoft\\Windows\\DataCollection]\r\n");
    out.push_str("\"AllowTelemetry\"=dword:00000000\r\n\r\n");
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\SQMClient\\Windows]\r\n");
    out.push_str("\"CEIPEnable\"=dword:00000000\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\Fonts]\r\n");
    let _ = write!(out, "\"LogPixels\"=dword:{clean_dpi:08x}\r\n\r\n");
    out.push_str("[HKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Hardware Profiles\\Current\\Software\\Fonts]\r\n");
    let _ = write!(out, "\"LogPixels\"=dword:{clean_dpi:08x}\r\n\r\n");
    // Override Wine's 1999-era `C:\pagefile.sys 27 77` default with Windows 11's modern
    // system-managed `?:\pagefile.sys` (`REG_MULTI_SZ`, no fixed bounds — matching upstream
    // Nico-LaFoucate/neutron-wine#24) so 3D/creative apps such as Adobe Substance 3D Painter
    // report unbounded virtual memory and never emit spurious low-paging-file warnings.
    out.push_str("[HKEY_LOCAL_MACHINE\\System\\CurrentControlSet\\Control\\Session Manager\\Memory Management]\r\n");
    out.push_str(
        "\"PagingFiles\"=hex(7):3f,00,3a,00,5c,00,70,00,61,00,67,00,65,00,66,00,69,00,6c,00,65,00,2e,00,73,00,79,00,73,00,00,00,00,00\r\n\r\n",
    );
    // Universal NeoDesk Windows compatibility runtime (Direct2D 1.1+ effects, DirectWrite Selawik/
    // Carlito/Caladea font substitution, WinRT ProtectionPolicyManager/Web.Http/Language/Json, UIA).
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Windows NT\\CurrentVersion\\Windows]\r\n");
    out.push_str("\"AppInit_DLLs\"=\"neodesk_compat_shim.dll\"\r\n");
    out.push_str("\"LoadAppInit_DLLs\"=dword:00000001\r\n\r\n");
    render_fonts(&mut out, &system_language());
    for hive in ["HKEY_CURRENT_USER", "HKEY_LOCAL_MACHINE"] {
        let _ = write!(
            out,
            "[{hive}\\Software\\Classes\\CLSID\\{{6E29FABF-9977-42D1-8D0E-CA7E61AD87E6}}]\r\n\
             @=\"NeoDesk UIAutomationRegistrar\"\r\n\r\n\
             [{hive}\\Software\\Classes\\CLSID\\{{6E29FABF-9977-42D1-8D0E-CA7E61AD87E6}}\\InprocServer32]\r\n\
             @=\"C:\\\\windows\\\\system32\\\\neodesk_uia.dll\"\r\n\
             \"ThreadingModel\"=\"Both\"\r\n\r\n\
             [{hive}\\Software\\Classes\\CLSID\\{{937C1A34-151D-4610-9CA6-A8CC9BDB5D83}}]\r\n\
             @=\"NeoDesk InkDisp\"\r\n\r\n\
             [{hive}\\Software\\Classes\\CLSID\\{{937C1A34-151D-4610-9CA6-A8CC9BDB5D83}}\\InprocServer32]\r\n\
             @=\"C:\\\\windows\\\\system32\\\\neodesk_uia.dll\"\r\n\
             \"ThreadingModel\"=\"Both\"\r\n\r\n"
        );
    }
    for cls in [
        "Windows.Web.Http.Filters.HttpBaseProtocolFilter",
        "Windows.Web.Http.HttpClient",
        "Windows.Web.Http.HttpMethod",
        "Windows.Web.Http.HttpRequestMessage",
    ] {
        let _ = write!(
            out,
            "[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\WindowsRuntime\\ActivatableClassId\\{cls}]\r\n\
             \"DllPath\"=\"C:\\\\windows\\\\system32\\\\neodesk_compat_shim.dll\"\r\n\r\n"
        );
    }
    // Exact Windows 11 Control Panel\Colors (all 31 GetSysColor entries c0..c30 from Windows 11
    // reference) so disabled toolbar icons, text, window interiors, and separators match Windows 11
    // pixel-for-pixel, while keeping the active NeoDesk accent color in Hilight/MenuHilight (#148).
    let (hilight, hilight_text) = match palette {
        Some(p) => (p.highlight.win32_spec(), p.highlight_text.win32_spec()),
        None => ("0 120 212".to_owned(), "255 255 255".to_owned()),
    };
    out.push_str("[HKEY_CURRENT_USER\\Control Panel\\Colors]\r\n");
    out.push_str("\"Scrollbar\"=\"200 200 200\"\r\n");
    out.push_str("\"Background\"=\"0 0 0\"\r\n");
    out.push_str("\"ActiveTitle\"=\"153 180 209\"\r\n");
    out.push_str("\"InactiveTitle\"=\"191 205 219\"\r\n");
    out.push_str("\"Menu\"=\"240 240 240\"\r\n");
    out.push_str("\"Window\"=\"255 255 255\"\r\n");
    out.push_str("\"WindowFrame\"=\"100 100 100\"\r\n");
    out.push_str("\"MenuText\"=\"0 0 0\"\r\n");
    out.push_str("\"WindowText\"=\"0 0 0\"\r\n");
    out.push_str("\"TitleText\"=\"0 0 0\"\r\n");
    out.push_str("\"ActiveBorder\"=\"180 180 180\"\r\n");
    out.push_str("\"InactiveBorder\"=\"244 247 252\"\r\n");
    out.push_str("\"AppWorkSpace\"=\"171 171 171\"\r\n");
    let _ = write!(out, "\"Hilight\"=\"{hilight}\"\r\n");
    let _ = write!(out, "\"HilightText\"=\"{hilight_text}\"\r\n");
    out.push_str("\"ButtonFace\"=\"240 240 240\"\r\n");
    out.push_str("\"ButtonShadow\"=\"160 160 160\"\r\n");
    out.push_str("\"GrayText\"=\"109 109 109\"\r\n");
    out.push_str("\"ButtonText\"=\"0 0 0\"\r\n");
    out.push_str("\"InactiveTitleText\"=\"0 0 0\"\r\n");
    out.push_str("\"ButtonHilight\"=\"255 255 255\"\r\n");
    out.push_str("\"ButtonDkShadow\"=\"105 105 105\"\r\n");
    out.push_str("\"ButtonLight\"=\"227 227 227\"\r\n");
    out.push_str("\"InfoText\"=\"0 0 0\"\r\n");
    out.push_str("\"InfoWindow\"=\"255 255 225\"\r\n");
    out.push_str("\"ButtonAlternateFace\"=\"0 0 0\"\r\n");
    out.push_str("\"HotTrackingColor\"=\"0 102 204\"\r\n");
    out.push_str("\"GradientActiveTitle\"=\"185 209 234\"\r\n");
    out.push_str("\"GradientInactiveTitle\"=\"215 228 242\"\r\n");
    let _ = write!(out, "\"MenuHilight\"=\"{hilight}\"\r\n");
    out.push_str("\"MenuBar\"=\"240 240 240\"\r\n");
    out
}

/// Encode a Windows Registry Editor Version 5.00 `.reg` document as UTF-16LE with BOM (`0xFF, 0xFE`).
///
/// Wine's `regedit` only parses `hex(7):` (`REG_MULTI_SZ`) and `hex(2):` (`REG_EXPAND_SZ`) byte
/// payloads as UTF-16LE when the `.reg` file begins with a UTF-16LE BOM; without the BOM, `regedit`
/// treats each `0x00` byte as an ANSI NUL terminator and truncates `FontLink\SystemLink\Tahoma` and
/// `PagingFiles` into single-character strings (`#144`, `#154`).
#[must_use]
pub fn encode_reg_file_utf16le(content: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + content.len().saturating_mul(2));
    out.extend_from_slice(&[0xFF, 0xFE]);
    for unit in content.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Write a Windows Registry Editor Version 5.00 `.reg` file encoded as UTF-16LE with BOM.
///
/// # Errors
/// Returns an `io::Error` if writing `path` fails.
pub fn write_registry_patch(path: &Path, content: &str) -> std::io::Result<()> {
    fs::write(path, encode_reg_file_utf16le(content))
}

/// Read a `.reg` file written either in UTF-16LE with BOM (`0xFF, 0xFE`) or legacy UTF-8/ASCII.
///
/// # Errors
/// Returns an `io::Error` if reading `path` fails or the file is invalid UTF-16LE/UTF-8.
pub fn read_registry_patch(path: &Path) -> std::io::Result<String> {
    let raw = fs::read(path)?;
    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let (chunks, remainder) = rest.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "truncated UTF-16LE .reg file"));
        }
        let units: Vec<u16> = chunks.iter().copied().map(u16::from_le_bytes).collect();
        return String::from_utf16(&units).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err));
    }
    String::from_utf8(raw).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

/// Generate a pure-text `.reg` file at default 96 DPI (preserving existing API compatibility).
#[must_use]
pub fn render_registry_patch(driver: GraphicsDriver, palette: Option<Win32Palette>) -> String {
    render_registry_patch_with_dpi(driver, palette, 96)
}

/// The registry's list of installed fonts.
pub const FONTS_KEY: &str = "HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";

/// The name and the text of a line with a string value of a `.reg` file.
fn reg_string(line: &str) -> Option<(&str, String)> {
    let (name, text) = line.trim_end().strip_prefix('"')?.strip_suffix('"')?.split_once("\"=\"")?;
    Some((name, text.replace("\\\\", "\\").replace("\\\"", "\"")))
}

/// Take the fonts out of `patch` that are listed in `exported`, the app's present [`FONTS_KEY`], with a file of their own:
/// one for which `is_own` is true.
#[must_use]
pub fn without_own_fonts(patch: &str, exported: &str, is_own: impl Fn(&str) -> bool) -> String {
    let own: Vec<String> = exported
        .lines()
        .filter_map(reg_string)
        .filter(|(_, file)| is_own(file))
        .map(|(title, _)| title.to_lowercase())
        .collect();
    let mut in_fonts = false;
    let mut out = String::with_capacity(patch.len());
    for line in patch.split_inclusive('\n') {
        if let Some(key) = line.trim_end().strip_prefix('[') {
            in_fonts = key.strip_suffix(']').is_some_and(|key| key.eq_ignore_ascii_case(FONTS_KEY));
        }
        if !in_fonts || !reg_string(line).is_some_and(|(title, _)| own.contains(&title.to_lowercase())) {
            out.push_str(line);
        }
    }
    out
}

/// Resolve a Windows `C:\...` path inside `drive_c` case-insensitively on a case-sensitive Linux filesystem.
#[must_use]
pub fn resolve_windows_path_in_drive_c(drive_c: &Path, win_path: &str) -> Option<PathBuf> {
    let trimmed = win_path.trim().trim_matches('"');
    let rest = trimmed
        .strip_prefix("C:\\")
        .or_else(|| trimmed.strip_prefix("c:\\"))
        .or_else(|| trimmed.strip_prefix("C:/"))
        .or_else(|| trimmed.strip_prefix("c:/"))?;
    resolve_windows_path_in(drive_c, rest)
}

/// Resolve a Windows path without a drive inside `folder`, like [`resolve_windows_path_in_drive_c`].
#[must_use]
pub fn resolve_windows_path_in(folder: &Path, rest: &str) -> Option<PathBuf> {
    let mut current = folder.to_path_buf();
    for seg in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
        let direct = current.join(seg);
        if direct.exists() {
            current = direct;
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            return None;
        };
        let matched =
            entries.flatten().find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(seg)))?;
        current = matched.path();
    }
    Some(current)
}

fn is_noise_shortcut_or_exe(name_lower: &str) -> bool {
    let skip_tokens = [
        "unins",
        "uninstall",
        "remove ",
        "readme",
        "license",
        "website",
        "homepage",
        "manual",
        "help",
        "crashhandler",
        "crashreporter",
        "vc_redist",
        "vcredist",
        "dxsetup",
        "update.exe",
        "updater.exe",
        "elevate.exe",
        "createdump.exe",
    ];
    skip_tokens.iter().any(|tok| name_lower.contains(tok))
}

fn collect_files_recursive(root: &Path, ext: &str, max_depth: usize, out: &mut Vec<PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(&path, ext, max_depth - 1, out);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            out.push(path);
        }
    }
}

/// Whether the file was written, copied, or moved to its place at `since` or later.
fn arrived_since(path: &Path, since: SystemTime) -> bool {
    path.metadata().is_ok_and(|meta| {
        let seconds = u64::try_from(meta.ctime()).unwrap_or_default();
        let nanos = u32::try_from(meta.ctime_nsec()).unwrap_or_default();
        SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos) >= since
    })
}

/// Returns `true` when a shortcut label describes a maintenance or alternate launch mode (such as
/// VLC's "reset preferences and cache files" or "skinned" shortcuts) rather than the primary app.
#[must_use]
pub fn is_secondary_shortcut_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    ["reset", "safe mode", "troubleshoot", "repair", "skinned"].iter().any(|tok| low.contains(tok))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ShortcutPriority {
    secondary_name: bool,
    has_args: bool,
    arg_count: usize,
    name_len: usize,
    name_lower: String,
}

fn shortcut_priority_key(stem: &str, shortcut: &DiscoveredShortcut) -> ShortcutPriority {
    ShortcutPriority {
        secondary_name: is_secondary_shortcut_name(stem) || is_secondary_shortcut_name(&shortcut.name),
        has_args: !shortcut.args.is_empty(),
        arg_count: shortcut.args.len(),
        name_len: shortcut.name.len(),
        name_lower: shortcut.name.to_ascii_lowercase(),
    }
}

/// Scan an isolated prefix's Start Menu & Desktop `.lnk` files only (without falling back to
/// arbitrary `Program Files` executables).
///
/// When multiple shortcuts point to the same executable (e.g. VLC's main shortcut and its
/// `--reset-config` / `-Iskins` shortcuts), the plain no-argument shortcut deterministically wins.
///
/// Every app has its own `C:` drive, but the folders of the person in it, such as the desktop, are the real ones and
/// hold the shortcuts of all other apps as well. From there only a shortcut counts that arrived since `since`, the
/// start of the installation, and only when its program is on this app's own drive or arrived since then too.
#[must_use]
pub fn discover_shortcut_entries(prefix_path: &Path, since: SystemTime) -> Vec<DiscoveredShortcut> {
    let drive_c = prefix_path.join("pfx/drive_c");
    if !drive_c.is_dir() {
        return Vec::new();
    }

    let real_drive = drive_c.canonicalize().unwrap_or_else(|_| drive_c.clone());
    let on_own_drive = |path: &Path| path.canonicalize().is_ok_and(|real| real.starts_with(&real_drive));

    let mut lnk_files = Vec::new();
    collect_files_recursive(&drive_c.join("ProgramData/Microsoft/Windows/Start Menu"), "lnk", 5, &mut lnk_files);
    if let Ok(users) = fs::read_dir(drive_c.join("users")) {
        for user in users.flatten() {
            let u = user.path();
            collect_files_recursive(&u.join("AppData/Roaming/Microsoft/Windows/Start Menu"), "lnk", 5, &mut lnk_files);
            collect_files_recursive(&u.join("Desktop"), "lnk", 2, &mut lnk_files);
        }
    }
    lnk_files.sort();

    let mut seen_exes: BTreeMap<PathBuf, (ShortcutPriority, DiscoveredShortcut)> = BTreeMap::new();
    for lnk_path in lnk_files {
        let stem = lnk_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if stem.is_empty() || is_noise_shortcut_or_exe(&stem.to_ascii_lowercase()) {
            continue;
        }
        let shared = !on_own_drive(&lnk_path);
        if shared && !arrived_since(&lnk_path, since) {
            continue;
        }
        let Ok(bytes) = fs::read(&lnk_path) else {
            continue;
        };
        let Ok(parsed) = lnk::parse(&bytes) else {
            continue;
        };
        let Some(target) = parsed.target_path.as_deref() else {
            continue;
        };
        if !target.to_ascii_lowercase().ends_with(".exe") {
            continue;
        }
        let Some(resolved_exe) = resolve_windows_path_in_drive_c(&drive_c, target) else {
            continue;
        };
        if shared && !on_own_drive(&resolved_exe) && !arrived_since(&resolved_exe, since) {
            continue;
        }
        let exe_name = resolved_exe.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        if is_noise_shortcut_or_exe(&exe_name) {
            continue;
        }
        let name = parsed
            .description
            .filter(|d| !d.trim().is_empty() && !is_noise_shortcut_or_exe(&d.to_ascii_lowercase()))
            .unwrap_or_else(|| stem.to_owned());
        let args = parsed.arguments.map_or_default(|a| crate::pkgmgr::split_windows_args(&a));
        let working_dir = parsed
            .working_dir
            .as_deref()
            .and_then(|w| resolve_windows_path_in_drive_c(&drive_c, w))
            .or_else(|| resolved_exe.parent().map(Path::to_path_buf));

        let candidate = DiscoveredShortcut { name, executable: resolved_exe.clone(), args, working_dir };
        let key = shortcut_priority_key(stem, &candidate);
        match seen_exes.entry(resolved_exe) {
            std::collections::btree_map::Entry::Vacant(vacant) => {
                vacant.insert((key, candidate));
            }
            std::collections::btree_map::Entry::Occupied(mut occupied) => {
                if key < occupied.get().0 {
                    occupied.insert((key, candidate));
                }
            }
        }
    }

    let mut out: Vec<DiscoveredShortcut> = seen_exes.into_values().map(|(_, sc)| sc).collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// Scan an isolated prefix's Start Menu & Desktop `.lnk` files (and fall back to `Program Files`
/// executables) to discover newly installed Windows applications automatically after an installer finishes, which was
/// started at `since`.
#[must_use]
pub fn discover_installed_shortcuts(prefix_path: &Path, since: SystemTime) -> Vec<DiscoveredShortcut> {
    let from_links = discover_shortcut_entries(prefix_path, since);
    if !from_links.is_empty() {
        return from_links;
    }

    let drive_c = prefix_path.join("pfx/drive_c");
    if !drive_c.is_dir() {
        return Vec::new();
    }

    let mut seen_exes: BTreeMap<PathBuf, DiscoveredShortcut> = BTreeMap::new();
    // Fallback: if the installer wrote no Start Menu `.lnk` files, inspect newly created Program Files `.exe`s.
    let mut exes = Vec::new();
    for root in [drive_c.join("Program Files"), drive_c.join("Program Files (x86)")] {
        if let Ok(dirs) = fs::read_dir(&root) {
            for entry in dirs.flatten() {
                let p = entry.path();
                let folder_lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(
                    folder_lower.as_str(),
                    "common files" | "internet explorer" | "windows media player" | "windows nt"
                ) {
                    continue;
                }
                collect_files_recursive(&p, "exe", 3, &mut exes);
            }
        }
    }
    for exe in exes {
        let fname = exe.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let lower = fname.to_ascii_lowercase();
        if is_noise_shortcut_or_exe(&lower) {
            continue;
        }
        let stem = exe.file_stem().and_then(|s| s.to_str()).unwrap_or("App").replace(['_', '-'], " ");
        let working_dir = exe.parent().map(Path::to_path_buf);
        seen_exes.entry(exe.clone()).or_insert(DiscoveredShortcut {
            name: stem,
            executable: exe,
            args: Vec::new(),
            working_dir,
        });
    }

    let mut out: Vec<DiscoveredShortcut> = seen_exes.into_values().collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// Generate a standards-compliant Freedesktop `.desktop` file for an installed Windows app.
#[must_use]
pub fn render_desktop_entry(manifest: &AppManifest) -> String {
    let icon_line = manifest
        .icon_path
        .as_ref()
        .map_or_else(|| "application-x-ms-dos-executable".to_owned(), |p| p.to_string_lossy().into_owned());
    let sanitize_desktop_val =
        |raw: &str| -> String { raw.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned() };
    let clean_name = sanitize_desktop_val(&manifest.name);
    let wm_class_raw = Path::new(&manifest.executable).file_name().and_then(|n| n.to_str()).unwrap_or(&manifest.app_id);
    let wm_class = sanitize_desktop_val(wm_class_raw);
    let categories = if manifest.is_game { "Game;" } else { "Utility;" };
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec=neodesk compat launch {}\nIcon={}\nCategories={}\nStartupWMClass={}\nX-NeoDesk-Compat=windows\n",
        clean_name, manifest.app_id, icon_line, categories, wm_class
    );
    // any app can be chosen for a file, as on Windows, but a game only for what it registered
    if manifest.is_game && manifest.mime_types.is_empty() {
        return entry;
    }
    entry_with_types(&entry, &manifest.mime_types.iter().cloned().collect())
}

/// Atomically persist `manifest.toml` inside `prefix_path`.
///
/// # Errors
/// Returns an `io::Error` if the prefix directory cannot be created or written.
pub fn save_manifest(prefix_path: &Path, manifest: &AppManifest) -> std::io::Result<()> {
    fs::create_dir_all(prefix_path)?;
    let rendered = toml::to_string_pretty(manifest).map_err(std::io::Error::other)?;
    let tmp = prefix_path.join("manifest.toml.tmp");
    let final_path = prefix_path.join("manifest.toml");
    fs::write(&tmp, rendered)?;
    fs::rename(&tmp, final_path)?;
    Ok(())
}

/// Load `manifest.toml` from `prefix_path`.
///
/// # Errors
/// Returns an `io::Error` if the manifest cannot be read or parsed.
pub fn load_manifest(prefix_path: &Path) -> std::io::Result<AppManifest> {
    let raw = fs::read_to_string(prefix_path.join("manifest.toml"))?;
    toml::from_str(&raw).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
}

fn parse_existing_reg_dpi(reg_path: &Path) -> Option<u32> {
    let text = read_registry_patch(reg_path).ok()?;
    for line in text.lines() {
        if let Some(hex) = line.trim().strip_prefix("\"LogPixels\"=dword:")
            && let Ok(val) = u32::from_str_radix(hex.trim(), 16)
        {
            return Some(val.clamp(96, 288));
        }
    }
    None
}

/// Re-sync `neodesk.reg` for every installed application under `dirs` so switching NeoDesk themes
/// immediately updates installed app palettes on their next launch.
#[must_use]
pub fn sync_installed_app_palettes(dirs: &XdgDirs, theme: &theme_model::Theme) -> usize {
    let root = prefixes_root(dirs);
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let palette = Win32Palette::from_theme(theme);
    let mut updated = 0;
    for entry in entries.flatten() {
        let pfx = entry.path();
        if pfx.is_dir()
            && let Ok(manifest) = load_manifest(&pfx)
        {
            let dpi = if manifest.dpi == 0 {
                parse_existing_reg_dpi(&pfx.join("neodesk.reg")).unwrap_or(96)
            } else {
                manifest.dpi
            };
            let reg = render_registry_patch_with_dpi(manifest.driver, Some(palette), dpi);
            if write_registry_patch(&pfx.join("neodesk.reg"), &reg).is_ok() {
                updated += 1;
            }
        }
    }
    updated
}

/// The folder of an app that is being removed starts with this, in place of its name.
const REMOVED_MARK: &str = ".removed-";

/// For as long as the returned file lives, nobody else writes into an app's folder or removes it.
///
/// # Errors
/// If the folder isn't there.
pub fn lock_app(prefix_path: &Path) -> std::io::Result<fs::File> {
    let folder = fs::File::open(prefix_path)?;
    folder.lock()?;
    Ok(folder)
}

/// Atomically uninstall an isolated Windows app: deletes its tracked `.desktop` files, extracted
/// icons, and entire isolated prefix folder with zero leftover clutter.
///
/// # Errors
/// Returns an `io::Error` if removing the prefix directory fails.
pub fn uninstall_app(prefix_path: &Path) -> std::io::Result<()> {
    let lock = lock_app(prefix_path)?;
    let manifest = load_manifest(prefix_path).ok();
    let name = prefix_path.file_name().unwrap_or_default().to_string_lossy();
    let removed = prefix_path.with_file_name(format!("{REMOVED_MARK}{name}-{}", std::process::id()));
    // What still writes to the app's folder by its name doesn't keep it from being empty at the end.
    fs::rename(prefix_path, &removed)?;
    let _ = fs::remove_file(removed.join("manifest.toml")); // so that it isn't an app any more in any list
    if let Err(err) = paths::remove_tree(&removed) {
        fs::rename(&removed, prefix_path)?;
        if let Some(manifest) = &manifest {
            save_manifest(prefix_path, manifest)?;
        }
        return Err(err);
    }
    drop(lock);
    if let Some(manifest) = manifest {
        if let Some(desktop) = manifest.desktop_entry {
            let _ = fs::remove_file(desktop);
        }
        if let Some(icon) = manifest.icon_path {
            let _ = fs::remove_file(icon);
        }
        for extra in manifest.extra_desktop_entries {
            let _ = fs::remove_file(extra);
        }
        for extra_icon in manifest.extra_icons {
            let _ = fs::remove_file(extra_icon);
        }
    }
    finish_removals(prefix_path.parent().unwrap_or(prefix_path));
    Ok(())
}

/// Delete what is left of apps whose removal was cut off, by a power failure for example.
fn finish_removals(apps: &Path) {
    for entry in fs::read_dir(apps).into_iter().flatten().flatten() {
        let is_removed = entry.file_name().to_string_lossy().starts_with(REMOVED_MARK);
        // Whoever is still at it holds the lock.
        if is_removed && fs::File::open(entry.path()).is_ok_and(|folder| folder.try_lock().is_ok()) {
            let _ = paths::remove_tree(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_manifest(app_id: &str, name: &str, exe: &str, engine: WindowsEngine) -> AppManifest {
        AppManifest {
            app_id: app_id.to_owned(),
            name: name.to_owned(),
            executable: exe.to_owned(),
            engine,
            driver: GraphicsDriver::Wayland,
            ..AppManifest::default()
        }
    }

    #[test]
    fn sanitizes_app_ids_and_builds_wayland_ntsync_umu_env() {
        assert_eq!(sanitize_app_id("Notepad++ (64-bit)!"), "notepad-64-bit");
        assert_eq!(sanitize_app_id("   "), "windows-app");

        let mut manifest = sample_manifest(
            "notepad",
            "Notepad++",
            "C:\\Program Files\\Notepad++\\notepad++.exe",
            WindowsEngine::GeProton,
        );
        manifest.umu_id = Some("umu-battlenet".to_owned());
        let env = build_launch_env_with_system(&manifest, Path::new("/tmp/pfx-root"), true, false, false);
        assert_eq!(env.get("WINE_NTSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("WINEBOOT_HIDE_DIALOG").map(String::as_str), Some("1"));
        assert_eq!(env.get("PROTON_USE_NTSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("PROTON_ENABLE_WAYLAND").map(String::as_str), Some("1"));
        assert_eq!(env.get("GAMEID").map(String::as_str), Some("umu-battlenet"));
        assert_eq!(
            env.get("WINEDLLOVERRIDES").map(String::as_str),
            Some("d3dcompiler_47=native,builtin;mscoree=;mshtml=;winemenubuilder.exe=")
        );
        assert_eq!(env.get("DISPLAY").map(String::as_str), Some(""));

        let local_env = build_launch_env_with_system(&manifest, Path::new("/tmp/pfx-root"), true, true, true);
        assert_eq!(
            local_env.get("WINEDLLOVERRIDES").map(String::as_str),
            Some("d3dcompiler_47=native,builtin;winemenubuilder.exe=")
        );

        let fallback_env = build_launch_env_with_system(&manifest, Path::new("/tmp/pfx-root"), false, true, true);
        assert_eq!(fallback_env.get("WINEFSYNC").map(String::as_str), Some("1"));
        assert!(!fallback_env.contains_key("WINE_NTSYNC"));

        // Native .NET 4.8 apps automatically use Wine's builtin ole32.dll so clr.dll never
        // overflows its stack unloading the Office COM activation forwarder.
        let mut dotnet_manifest = sample_manifest("mtgo", "MTGO", "MTGO.exe", WindowsEngine::Wine11);
        dotnet_manifest.runtime_verbs = vec!["dotnet48".to_owned(), "dxvk".to_owned()];
        dotnet_manifest.dll_overrides.insert("mscoree".to_owned(), "native".to_owned());
        let dotnet_env = build_launch_env_with_system(&dotnet_manifest, Path::new("/tmp/pfx-root"), true, true, true);
        let overrides = dotnet_env.get("WINEDLLOVERRIDES").map_or("", String::as_str);
        assert!(overrides.contains("mscoree=native"), "expected mscoree=native in {overrides}");
        assert!(overrides.contains("ole32=builtin"), "expected ole32=builtin in {overrides}");
        assert!(overrides.contains("d3d9=native,builtin"), "expected d3d9=native,builtin in {overrides}");
        assert!(overrides.contains("dxgi=native,builtin"), "expected dxgi=native,builtin in {overrides}");
    }

    #[test]
    fn an_app_is_removed_as_a_whole_also_while_something_writes_to_it() {
        let apps = tempfile::tempdir().expect("folder");
        let app = apps.path().join("demo");
        save_manifest(&app, &sample_manifest("demo", "Demo", "demo.exe", WindowsEngine::Wine11)).expect("save");
        let cut_off = apps.path().join(".removed-other-1");
        fs::create_dir_all(cut_off.join("pfx/drive_c")).expect("folder");

        let writer = lock_app(&app).expect("lock");
        std::thread::scope(|scope| {
            let removal = scope.spawn(|| uninstall_app(&app));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!removal.is_finished() && load_manifest(&app).is_ok(), "it has to wait for who writes");
            fs::write(app.join(".file-types"), "late").expect("write");
            drop(writer);
            removal.join().expect("thread").expect("removed");
        });
        assert_eq!(fs::read_dir(apps.path()).expect("list").count(), 0, "nothing is left, also of earlier removals");
        assert!(uninstall_app(&app).is_err(), "there is no such app any more");
    }

    #[test]
    fn saves_manifests_generates_hidpi_reg_and_uninstalls_atomically() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pfx = tmp.path().join("demo");
        let desktop = tmp.path().join("demo.desktop");
        let icon = tmp.path().join("demo.png");
        fs::write(&desktop, "[Desktop Entry]\n").expect("write desktop");
        fs::write(&icon, b"png").expect("write icon");

        let mut manifest = sample_manifest("demo", "Demo App", "demo.exe", WindowsEngine::GeProton);
        manifest.args = vec!["--fast".to_owned()];
        manifest.desktop_entry = Some(desktop.clone());
        manifest.icon_path = Some(icon.clone());
        manifest.dpi = 192;
        save_manifest(&pfx, &manifest).expect("save manifest");
        assert_eq!(load_manifest(&pfx).expect("load manifest"), manifest);

        let reg = render_registry_patch_with_dpi(
            GraphicsDriver::Wayland,
            Some(Win32Palette {
                window_bg: Rgb(24, 15, 18),
                window_text: Rgb(243, 223, 217),
                highlight: Rgb(183, 110, 121),
                highlight_text: Rgb(255, 255, 255),
                button_face: Rgb(42, 26, 30),
            }),
            192,
        );
        assert!(reg.contains("\"Version\"=-"));
        assert!(reg.contains("\"CurrentBuildNumber\"=\"26100\""));
        assert!(reg.contains("Wow6432Node\\Microsoft\\Windows NT\\CurrentVersion]"));
        assert!(reg.contains("\"EmojiOne (OpenType)\"=\"EmojiOneColor.otf\""));
        assert!(reg.contains("\"Arial\"=-") && !reg.contains("NeoDesk Sans\"\r\n"));
        assert!(reg.contains("\"Segoe UI (TrueType)\"=\"segoeui.ttf\""));
        assert!(reg.contains("\"MS Shell Dlg\"=\"Microsoft Sans Serif\""));
        assert!(reg.contains("\"MS Shell Dlg 2\"=\"Tahoma\""));
        assert!(reg.contains("\"Tahoma\"=-"));
        assert!(reg.contains("FontLink\\SystemLink]\r\n\"Tahoma\"=hex(7):"));
        assert!(reg.contains("\"NeoDesk Emoji (TrueType)\"=\"NeoDeskEmoji.ttf\""));
        assert!(reg.contains("\"CaptionHeight\"=\"-330\""));
        assert!(reg.contains("\"CaptionWidth\"=\"-540\""));
        assert!(reg.contains("\"MenuHeight\"=\"-285\""));
        assert!(reg.contains("\"ButtonShadow\"=\"160 160 160\""));
        assert!(reg.contains("\"ButtonDkShadow\"=\"105 105 105\""));
        assert!(reg.contains("\"MenuBar\"=\"240 240 240\""));
        assert!(reg.contains("\"MenuShowDelay\"=\"0\""));
        assert!(reg.contains("\"MinAnimate\"=\"0\""));
        assert!(reg.contains("\"AllowTelemetry\"=dword:00000000"));
        assert!(reg.contains("\"Disabled\"=dword:00000001"));
        assert!(reg.contains("\"Graphics\"=\"wayland,x11\""));
        assert!(reg.contains("\"winemenubuilder.exe\"=\"\""));
        assert!(reg.contains("\"libmfx64-gen\"=\"native\""));
        assert!(reg.contains("\"mfc140u\"=\"native,builtin\""));
        assert!(reg.contains("\"vcruntime140\"=\"native,builtin\""));
        assert!(reg.contains("VisualStudio\\14.0\\VC\\Runtimes\\x64"));
        assert!(reg.contains("NET Framework Setup\\NDP\\v3.5"));
        assert!(reg.contains("AppDefaults\\msedgewebview2.exe]\r\n\"Version\"=-"));
        assert!(reg.contains("AppDefaults\\msedgewebview2.exe\\DllOverrides]\r\n\"dcomp\"=-"));
        assert!(reg.contains("AdditionalBrowserArguments]\r\n\"*\"=\"--no-sandbox\""));
        assert!(reg.contains("AppDefaults\\Creative Cloud UI Helper.exe\\DllOverrides"));
        assert!(reg.contains("\"bEnableAppContainer\"=dword:00000000"));
        assert!(reg.contains("\"ShowCrashDialog\"=dword:00000000"));
        assert!(reg.contains("Windows NT\\CurrentVersion\\AeDebug]\r\n\"Auto\"=\"0\"\r\n\"Debugger\"=\"\""));
        assert!(reg.contains("\"LogPixels\"=dword:000000c0"));
        assert!(reg.contains(
            "\"PagingFiles\"=hex(7):3f,00,3a,00,5c,00,70,00,61,00,67,00,65,00,66,00,69,00,6c,00,65,00,2e,00,73,00,79,00,73,00,00,00,00,00"
        ));
        assert!(reg.contains("\"Hilight\"=\"183 110 121\""));

        let x11_reg = render_registry_patch_with_dpi(GraphicsDriver::X11, None, 96);
        assert!(x11_reg.contains("AppDefaults\\msedgewebview2.exe]\r\n\"Version\"=\"win7\""));
        assert!(x11_reg.contains("AppDefaults\\msedgewebview2.exe\\DllOverrides]\r\n\"dcomp\"=\"\""));
        assert!(x11_reg.contains("--disable-direct-composition"));

        let mut dxvk_manifest = manifest.clone();
        dxvk_manifest.runtime_verbs.push("dxvk".to_owned());
        let wl_env = build_launch_env(&dxvk_manifest, &pfx, true);
        assert_eq!(wl_env.get("DXVK_CONFIG").map(String::as_str), Some("dxgi.enableDummyCompositionSwapchain = True"));

        let entry = render_desktop_entry(&manifest);
        assert_eq!(entry.contains("--files %U"), !manifest.is_game, "any app can be chosen for a file, no game");
        assert!(entry.contains("Exec=neodesk compat launch demo"));
        assert!(entry.contains("StartupWMClass=demo.exe"));

        uninstall_app(&pfx).expect("atomic uninstall");
        assert!(!pfx.exists());
        assert!(!desktop.exists());
        assert!(!icon.exists());
    }

    #[test]
    fn links_user_folders_and_discovers_installed_program_files_apps() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join("Documents")).expect("mkdir docs");
        fs::create_dir_all(home.join("Downloads")).expect("mkdir dl");
        let pfx = tmp.path().join("app");
        let app_dir = pfx.join("pfx/drive_c/Program Files/CoolEditor");
        fs::create_dir_all(&app_dir).expect("mkdir app");
        fs::write(app_dir.join("CoolEditor.exe"), b"MZ").expect("write exe");
        fs::write(app_dir.join("unins000.exe"), b"MZ").expect("write unins");

        sync_user_folder_links(&pfx, &home);
        let user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
        assert!(pfx.join(format!("pfx/drive_c/users/{user}/Documents")).symlink_metadata().is_ok());

        let found = discover_installed_shortcuts(&pfx, SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "CoolEditor");
        assert!(
            resolve_windows_path_in_drive_c(&pfx.join("pfx/drive_c"), "C:\\program files\\cooleditor\\COOLEDITOR.EXE")
                .is_some()
        );
    }

    #[test]
    fn palette_follows_every_builtin_neodesk_theme() {
        let sand = Win32Palette::from_theme(&theme_model::builtin("sand").expect("sand"));
        let rose = Win32Palette::from_theme(&theme_model::builtin("rose-gold").expect("rose-gold"));
        let forest = Win32Palette::from_theme(&theme_model::builtin("forest-green").expect("forest-green"));
        assert_ne!(sand.highlight, rose.highlight);
        assert_ne!(sand.highlight, forest.highlight);
        assert_ne!(rose.window_bg, forest.window_bg);
    }

    #[test]
    fn sync_installed_app_palettes_updates_every_prefix_reg_on_theme_switch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("config"),
            data_home: tmp.path().join("data"),
            state_home: tmp.path().join("state"),
            cache_home: tmp.path().join("cache"),
            runtime_dir: Some(tmp.path().join("run")),
        };
        let pfx = prefix_dir(&dirs, "studio-app");
        let manifest = sample_manifest("studio-app", "Studio App", "studio.exe", WindowsEngine::Wine11);
        save_manifest(&pfx, &manifest).expect("save manifest");

        let forest = theme_model::builtin("forest-green").expect("forest-green");
        assert_eq!(sync_installed_app_palettes(&dirs, &forest), 1);
        let raw = fs::read(pfx.join("neodesk.reg")).expect("read raw reg");
        assert!(raw.starts_with(&[0xFF, 0xFE]), "neodesk.reg must start with UTF-16LE BOM for regedit hex(7)");
        let reg = read_registry_patch(&pfx.join("neodesk.reg")).expect("read reg");
        let expected_hi = format!("\"Hilight\"=\"{} {} {}\"", forest.accent.r, forest.accent.g, forest.accent.b);
        assert!(reg.contains(&expected_hi), "missing active theme accent in reg:\n{reg}");
        assert_eq!(parse_existing_reg_dpi(&pfx.join("neodesk.reg")), Some(96));
    }

    #[test]
    fn repair_environment_rebuilds_runtime_without_deleting_downloaded_games() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx_root = td.path().join("battle-net");
        let manifest = sample_manifest("battle-net", "Battle.net", "Battle.net Launcher.exe", WindowsEngine::GeProton);
        save_manifest(&pfx_root, &manifest).expect("save manifest");
        let lib = ensure_isolated_library_link(&pfx_root).expect("link isolated library");
        let saved_game = lib.join("Diablo IV/Data.pak");
        fs::create_dir_all(saved_game.parent().expect("parent")).expect("mkdir");
        fs::write(&saved_game, b"100GB-game-data").expect("write game file");
        let corrupt_runtime = pfx_root.join("pfx/corrupt.reg");
        fs::write(&corrupt_runtime, b"broken").expect("write broken runtime");

        let preserved = repair_environment(&pfx_root).expect("repair environment");
        assert_eq!(preserved, lib);
        assert!(!corrupt_runtime.exists(), "stale runtime state must be wiped on repair");
        assert_eq!(fs::read(&saved_game).expect("game file survives repair"), b"100GB-game-data");
        assert!(pfx_root.join("pfx/drive_c/Games/Diablo IV/Data.pak").is_file());
        assert!(pfx_root.join("manifest.toml").is_file());
    }

    #[test]
    fn cloud_app_home_folders_link_directly_to_real_user_directories() {
        let td = tempfile::tempdir().expect("tempdir");
        let home = td.path().join("home");
        let pfx = td.path().join("icloud-pfx");
        for std_dir in STANDARD_USER_FOLDERS {
            fs::create_dir_all(home.join(std_dir)).expect("mkdir std dir");
        }
        fs::create_dir_all(home.join("OneDrive")).expect("mkdir onedrive");

        ensure_cloud_app_home_folders(&pfx, &home, "apple-icloud");

        let user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());
        let win_user = pfx.join("pfx/drive_c/users").join(user);
        // Writing through the Windows prefix iCloudDrive path must land directly in real $HOME/iCloudDrive.
        let win_file = win_user.join("iCloudDrive/budget.xlsx");
        fs::write(&win_file, b"real-cloud-file").expect("write through symlink");
        assert_eq!(fs::read(home.join("iCloudDrive/budget.xlsx")).expect("read real home"), b"real-cloud-file");
        // iCloud Photos and OneDrive are linked directly to real $HOME as well.
        assert!(
            win_user.join("Pictures/iCloud Photos").symlink_metadata().expect("icloud photos").file_type().is_symlink()
        );
        assert!(win_user.join("OneDrive").symlink_metadata().expect("onedrive").file_type().is_symlink());
        assert!(win_user.join("Documents").symlink_metadata().expect("documents").file_type().is_symlink());
    }

    #[test]
    fn resolves_auto_and_explicit_dpi_with_clamping() {
        assert_eq!(resolve_effective_dpi(0, 192), 192);
        assert_eq!(resolve_effective_dpi(0, 96), 96);
        assert_eq!(resolve_effective_dpi(0, 48), 96);
        assert_eq!(resolve_effective_dpi(0, 400), 288);
        assert_eq!(resolve_effective_dpi(144, 192), 144);
        assert_eq!(resolve_effective_dpi(192, 96), 192);
    }

    #[test]
    fn discovers_installed_exes_syncs_palettes_renders_desktop_and_uninstalls_readonly_trees() {
        use std::os::unix::fs::PermissionsExt as _;

        let td = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: td.path().join("home"),
            config_home: td.path().join("config"),
            data_home: td.path().join("data"),
            state_home: td.path().join("state"),
            cache_home: td.path().join("cache"),
            runtime_dir: Some(td.path().join("run")),
        };

        let pfx = prefixes_root(&dirs).join("demo-app");
        let prog = pfx.join("pfx/drive_c/Program Files/DemoApp");
        fs::create_dir_all(&prog).unwrap();
        let exe = prog.join("Demo_Studio.exe");
        fs::write(&exe, b"MZ").unwrap();
        // Noise binaries & standard Windows folders must be ignored
        fs::write(prog.join("unins000.exe"), b"MZ").unwrap();
        let ie_dir = pfx.join("pfx/drive_c/Program Files/Internet Explorer");
        fs::create_dir_all(&ie_dir).unwrap();
        fs::write(ie_dir.join("iexplore.exe"), b"MZ").unwrap();

        let found = discover_installed_shortcuts(&pfx, SystemTime::now());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Demo Studio");
        assert_eq!(found[0].executable, exe);

        let desktop_file = td.path().join("demo.desktop");
        let icon_file = td.path().join("demo.png");
        fs::write(&desktop_file, b"[Desktop Entry]\n").unwrap();
        fs::write(&icon_file, b"PNG").unwrap();

        let mut manifest =
            sample_manifest("demo-app", "Demo Studio", &exe.display().to_string(), WindowsEngine::Wine11);
        manifest.desktop_entry = Some(desktop_file.clone());
        manifest.icon_path = Some(icon_file.clone());
        manifest.mime_types = vec!["application/pdf".to_owned(), "text/plain".to_owned()];
        manifest.dpi = 0;

        let desktop_text = render_desktop_entry(&manifest);
        assert!(desktop_text.contains("MimeType=application/pdf;text/plain;"));
        assert!(desktop_text.contains("Exec=neodesk compat launch demo-app --files %U\n"));
        assert!(desktop_text.contains("StartupWMClass=Demo_Studio.exe"));

        save_manifest(&pfx, &manifest).expect("save manifest");
        let loaded = load_manifest(&pfx).expect("load manifest");
        assert_eq!(loaded.name, "Demo Studio");

        // Write existing neodesk.reg with 144 DPI (0x90) and sync palettes across installed apps.
        fs::write(pfx.join("neodesk.reg"), "\"LogPixels\"=dword:00000090\n").unwrap();
        assert_eq!(parse_existing_reg_dpi(&pfx.join("neodesk.reg")), Some(144));
        let theme = theme_model::builtin("slate").expect("slate theme");
        assert_eq!(sync_installed_app_palettes(&dirs, &theme), 1);

        // Make a file and subdir read-only to see that uninstalling deletes them too.
        let ro_dir = pfx.join("readonly_sub");
        fs::create_dir_all(&ro_dir).unwrap();
        let ro_file = ro_dir.join("locked.dat");
        fs::write(&ro_file, b"ro").unwrap();
        fs::set_permissions(&ro_file, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

        uninstall_app(&pfx).expect("uninstall read-only prefix");
        assert!(!pfx.exists());
        assert!(!desktop_file.exists());
        assert!(!icon_file.exists());
    }

    #[test]
    fn linked_fonts_have_a_file_and_a_name_that_gdi_can_use() {
        let mut seen = std::collections::HashSet::new();
        let fonts = linked_fonts("en_US.UTF-8");
        for entry in &fonts {
            let (file, family) = entry.split_once(',').expect("file,family");
            assert!(matches!(file.rsplit_once('.'), Some((_, "ttf" | "ttc"))), "{entry}");
            assert!(!family.is_empty() && !family.contains(',') && family.trim() == family, "{entry}");
            assert!(seen.insert(entry), "{entry} is listed twice");
        }
        assert_eq!(fonts[0], "NotoSans-Regular.ttf,Noto Sans", "accents (#255)");
        let last = [
            "NeoDeskEmoji.ttf,NeoDesk Emoji",
            "PlangothicP1-Regular.ttf,Plangothic P1",
            "PlangothicP2-Regular.ttf,Plangothic P2",
            DOS_FONT,
        ];
        assert_eq!(fonts[fonts.len() - last.len()..], last);
        for (language, forms) in [
            ("en_US.UTF-8", ["JP", "SC", "KR", "TC"].as_slice()),
            ("ja_JP.UTF-8", &["JP", "SC", "KR", "TC"]),
            ("zh_CN.UTF-8", &["SC", "JP", "KR", "TC"]),
            ("zh-Hans", &["SC", "JP", "KR", "TC"]),
            ("zh_TW.UTF-8", &["TC", "JP", "SC", "KR"]),
            ("zh_HK", &["HK", "JP", "SC", "KR", "TC"]),
            ("ko_KR.UTF-8@x", &["KR", "JP", "SC", "TC"]),
            ("kok_IN", &["JP", "SC", "KR", "TC"]),
            ("", &["JP", "SC", "KR", "TC"]),
        ] {
            let fonts = linked_fonts(language);
            for (n, form) in forms.iter().enumerate() {
                assert_eq!(fonts[n + 1], format!("NotoSansCJK-Regular.ttc,Noto Sans CJK {form}"), "{language}");
            }
            assert_eq!(fonts.len(), LINKED_FONTS.len() + forms.len() + 1, "{language}");
        }
    }

    #[test]
    fn fonts_are_written_again_for_another_language() {
        let fonts = |language| {
            let mut out = String::new();
            render_fonts(&mut out, language);
            out
        };
        assert_eq!(linked_fonts("en_US.UTF-8"), linked_fonts("ru_RU.UTF-8"));
        assert_ne!(
            fonts("en_US.UTF-8"),
            fonts("ru_RU.UTF-8"),
            "Wine has another code page now, and its own fonts for it"
        );
        assert_eq!(fonts("en_US.UTF-8"), fonts("en_US.UTF-8"));
    }

    #[test]
    fn fonts_with_a_file_of_their_own_keep_their_entry() {
        let patch = render_registry_patch_with_dpi(GraphicsDriver::Wayland, None, 96);
        let exported = format!(
            "Windows Registry Editor Version 5.00\r\n\r\n[{FONTS_KEY}]\r\n\
             \"ARIAL (TrueType)\"=\"C:\\\\App\\\\Fonts\\\\custom.ttf\"\r\n\
             \"Verdana (TrueType)\"=\"verdana.ttf\"\r\n\"Odd\"=dword:00000001\r\n\r\n"
        );
        let own = without_own_fonts(&patch, &exported, |file| file == "C:\\App\\Fonts\\custom.ttf");
        let line = "\"Arial (TrueType)\"=\"arial.ttf\"\r\n";
        assert!(patch.contains(line), "a stand-in for Arial is listed");
        assert_eq!(own, patch.replacen(line, "", 1), "only the entry of the installed Arial stays as it is");
        assert_eq!(without_own_fonts(&patch, &exported, |_| false), patch);
        assert_eq!(without_own_fonts(&patch, "", |_| true), patch);

        // The same name under another key is something else.
        let other = "[HKEY_CURRENT_USER\\Fonts]\r\n\"Arial (TrueType)\"=\"a.ttf\"\r\n";
        assert_eq!(without_own_fonts(other, &exported, |_| true), other);
    }

    #[test]
    fn windows_apps_get_a_font_for_every_windows_name() {
        let mut out = String::new();
        render_fonts(&mut out, "en_US.UTF-8");
        let section = |name: &str| {
            let start = out.find(&format!("{name}]\r\n")).expect(name) + name.len() + 3;
            let end = out[start..].find("\r\n\r\n").map_or(out.len(), |end| start + end);
            &out[start..end]
        };
        let (files, replaced) = (section("CurrentVersion\\Fonts"), section("Fonts\\Replacements"));
        let substitutes = section("CurrentVersion\\FontSubstitutes");
        let links = section("FontLink\\SystemLink");

        assert!(replaced.lines().all(|line| line.ends_with("=-")), "every font has its own name (#264)");
        assert!(FORMER_SUBSTITUTES.iter().all(|name| replaced.contains(&format!("\"{name}\"=-"))));
        assert_eq!(app_fonts().count(), APP_FONTS.lines().count());

        let mut seen = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for font in app_fonts() {
            assert!(Path::new(font.file).extension().is_some_and(|e| e == "ttf"), "{}", font.file);
            assert!(["Regular", "Bold", "Italic", "Bold Italic"].contains(&font.style), "{}", font.file);
            assert_eq!(font.listed_as.is_empty(), font.windows_file.is_empty(), "{}", font.file);
            assert!(seen.insert(font.file_for_apps().to_lowercase()), "{} is there twice", font.file_for_apps());
            assert!(files.contains(&format!("(TrueType)\"=\"{}\"", font.file_for_apps())), "{}", font.file);
            assert!(names.insert(("full", font.full_name)), "{}", font.full_name);
            assert!(names.insert(("PostScript", font.post_script_name)), "{}", font.post_script_name);
            // "Bahnschrift Bold Condensed" is the bold style of "Bahnschrift Condensed"
            let words = || font.stands_for.split(' ');
            assert!(words().all(|word| font.full_name.split(' ').any(|part| part == word)), "{}", font.full_name);
            assert!(font.post_script_name.is_ascii() && !font.post_script_name.is_empty(), "{}", font.full_name);
            assert_eq!(font.typographic_family.is_empty(), font.typographic_style.is_empty(), "{}", font.full_name);
            assert_eq!(font.listed_family.is_empty(), font.listed_style.is_empty(), "{}", font.full_name);
            // DirectWrite doesn't know this word, and would make it a part of the family
            let unknown = font.typographic_style.to_lowercase().contains("semilight");
            assert_eq!(font.listed_family.is_empty(), !unknown, "{}", font.full_name);
            assert!(!substitutes.contains(&format!("\"{}\"=\"", font.stands_for)), "{} (#261)", font.stands_for);
        }
        assert_eq!(app_fonts().count(), 272);
        // GDI cuts the name that a program asks for after 31 characters: two fonts must not become the same
        let cut: std::collections::HashSet<_> =
            app_fonts().map(|font| (font.stands_for.chars().take(31).collect::<String>(), font.style)).collect();
        assert_eq!(cut.len(), 272);
        for line in
            ["\"Arial Bold (TrueType)\"=\"arialbd.ttf\"", "\"Cambria & Cambria Math (TrueType)\"=\"cambria.ttc\""]
        {
            assert!(files.contains(line), "{line}");
        }
        assert!(files.contains("\"Cambria Math (TrueType)\"=\"NeoDeskPaperMath.ttf\""));
        assert!(files.contains("\"NeoDesk Sans Bold (TrueType)\"=-"), "the list of older versions goes");
        assert!(substitutes.contains("\"Segoe UI\"=-") && substitutes.contains("\"MS Shell Dlg 2\"=\"Tahoma\""));

        let link = |font: &str| format!("\"{font}\"=");
        for (name, form, _) in HAN_FONTS {
            let font = app_fonts().find(|font| font.stands_for == name).expect(name);
            assert!(links.contains(&link(font.full_name)), "{name}: {form}");
        }
        let japan = ["NotoSans-Regular.ttf,Noto Sans", "NotoSansCJK-Regular.ttc,Noto Sans CJK JP"];
        let taiwan = "NotoSansCJK-Regular.ttc,Noto Sans CJK TC";
        let semibold = encode_reg_multi_sz(&[japan[0], japan[1], taiwan, DOS_FONT]);
        assert!(links.contains(&format!("\"Segoe UI Semibold Italic\"={semibold}\r\n")));
        assert_eq!(links.matches("\"Tahoma").count(), 1, "it has the complete list, which is for all fonts");
    }

    #[test]
    fn a_font_is_taken_for_the_character_sets_that_it_has_on_windows() {
        let links = |name: &str, language: &str| {
            let font = app_fonts().find(|font| font.full_name == name).expect(name);
            font.links(language).iter().map(|link| link.split_once(',').unwrap().1.to_owned()).collect::<Vec<_>>()
        };
        let (noto, dos) = ("Noto Sans", "MS Gothic");
        for (name, language, linked) in [
            ("Segoe UI", "en_US.UTF-8", ["Tahoma", noto, "Noto Sans CJK JP", "Noto Sans CJK TC", dos].as_slice()),
            ("Segoe UI Bold", "zh_TW.UTF-8", &["Tahoma", noto, "Noto Sans CJK TC", "Noto Sans CJK SC", dos]),
            ("Microsoft Sans Serif", "ko_KR.UTF-8", &[noto, "Noto Sans CJK KR", "Noto Sans CJK TC", dos]),
            ("Ebrima", "en_US.UTF-8", &["Segoe UI", noto, "Noto Sans CJK JP", "Noto Sans CJK TC"]),
            ("SimSun", "ja_JP.UTF-8", &["Noto Serif CJK SC", "Tahoma", "Noto Serif CJK TC"]),
            ("Microsoft JhengHei", "en_US.UTF-8", &["Noto Sans CJK TC", "Segoe UI", "Noto Sans CJK SC"]),
            ("MS Gothic", "en_US.UTF-8", &["Noto Sans CJK JP", "Noto Sans CJK TC"]),
            // On Windows it has the characters itself.
            ("Microsoft JhengHei Light", "en_US.UTF-8", &["Noto Sans CJK TC"]),
            // A program that asks for it together with Chinese gets another font.
            ("Arial", "en_US.UTF-8", &[]),
        ] {
            assert_eq!(links(name, language), linked, "{name}, {language}");
        }
    }

    #[test]
    fn builds_full_launch_env_gamescope_args_and_start_menu_lnk_discovery() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx = td.path().join("pfx_test");
        let fonts = pfx.join("pfx/drive_c/windows/Fonts");
        fs::create_dir_all(&fonts).unwrap();
        // Cover every branch of build_launch_env & build_gamescope_args
        let mut m = sample_manifest("synth", "Synth", "/tmp/synth.exe", WindowsEngine::GeProton);
        m.is_game = true;
        m.runtime_verbs = vec!["vcrun2022".into(), "dxvk".into(), "vkd3d".into()];
        m.enable_ntsync = false;
        m.enable_fsync = false;
        m.enable_esync = false;
        m.enable_dxvk = true;
        m.enable_vkd3d = true;
        m.enable_dxvk_nvapi = true;
        m.show_fps_overlay = true;
        m.realtime_audio = true;
        m.umu_id = Some("umu-12345".into());
        m.extra_env.insert("CUSTOM_FLAG".into(), "1".into());
        m.gamescope_enabled = true;
        m.gamescope_width = 1920;
        m.gamescope_height = 1080;
        m.gamescope_fps_limit = 120;
        m.gamescope_upscaler = "fsr".into();
        m.gamescope_hdr = true;

        let env = build_launch_env(&m, &pfx, false);
        assert_eq!(env.get("WINEFSYNC").map(String::as_str), Some("0"));
        assert_eq!(env.get("PROTON_NO_ESYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("VKD3D_FEATURE_LEVEL").map(String::as_str), Some("12_1"));
        assert_eq!(env.get("DXVK_ENABLE_NVAPI").map(String::as_str), Some("1"));
        assert_eq!(env.get("MANGOHUD").map(String::as_str), Some("1"));
        assert_eq!(env.get("PROTON_ENABLE_WAYLAND").map(String::as_str), Some("1"));
        assert_eq!(env.get("vk_wsi_disable_unordered_submits").map(String::as_str), Some("true"));
        assert_eq!(env.get("GAMEID").map(String::as_str), Some("umu-12345"));
        assert_eq!(env.get("PIPEWIRE_LATENCY").map(String::as_str), Some("128/48000"));
        assert_eq!(env.get("CUSTOM_FLAG").map(String::as_str), Some("1"));
        assert!(env.get("WINEDLLOVERRIDES").unwrap().contains("vcruntime140=native,builtin"));
        assert!(env.get("WINEDLLOVERRIDES").unwrap().contains("d3d11=native,builtin"));

        let gs = build_gamescope_args(&m);
        assert_eq!(gs, vec!["-W", "1920", "-H", "1080", "-r", "120", "-F", "fsr", "--hdr-enabled", "-f", "--"]);

        m.enable_dxvk = false;
        m.enable_vkd3d = false;
        m.enable_fsync = true;
        m.enable_esync = true;
        m.gamescope_enabled = false;
        let env2 = build_launch_env(&m, &pfx, false);
        assert_eq!(env2.get("PROTON_USE_WINED3D").map(String::as_str), Some("1"));
        assert_eq!(env2.get("PROTON_NO_D3D12").map(String::as_str), Some("1"));
        assert_eq!(env2.get("WINEFSYNC").map(String::as_str), Some("1"));
        assert_eq!(env2.get("WINEESYNC").map(String::as_str), Some("1"));
        assert_eq!(build_gamescope_args(&m), Vec::<String>::new());

        // Start Menu .lnk discovery (builds a real minimal Windows Shell Link binary targeting C:\Apps\Tool.exe)
        let app_dir = pfx.join("pfx/drive_c/Apps");
        let sm_dir = pfx.join("pfx/drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&sm_dir).unwrap();
        let target_exe = app_dir.join("Tool.exe");
        fs::write(&target_exe, b"MZ").unwrap();

        fs::write(sm_dir.join("Super Tool.lnk"), shortcut_to("C:\\Apps\\Tool.exe")).unwrap();
        let shortcuts = discover_installed_shortcuts(&pfx, SystemTime::now());
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].name, "Super Tool");
        assert_eq!(shortcuts[0].executable, target_exe);
        assert_eq!(shortcuts[0].args, vec!["--fast"]);
    }

    #[test]
    fn shortcuts_of_other_apps_on_the_desktop_are_never_taken_for_the_new_app() {
        let td = tempfile::tempdir().unwrap();
        let home = td.path().join("home");
        let pfx = td.path().join("calculator");
        let desktop = home.join("Desktop");
        fs::create_dir_all(desktop.join("Crypt")).unwrap();
        fs::create_dir_all(home.join("Documents")).unwrap();
        for folder in ["windows", "Program Files/Calc"] {
            fs::create_dir_all(pfx.join("pfx/drive_c").join(folder)).unwrap();
        }
        sync_user_folder_links(&pfx, &home);
        let user = std::env::var("USER").unwrap_or_else(|_| "user".to_owned());

        // From days ago: a program in the real desktop folder, and one that every drive has.
        fs::write(desktop.join("Crypt/cryptsignup.exe"), b"MZ").unwrap();
        fs::write(pfx.join("pfx/drive_c/windows/notepad.exe"), b"MZ").unwrap();
        let old = format!("C:\\users\\{user}\\Desktop\\Crypt\\cryptsignup.exe");
        fs::write(desktop.join("Sign Up.lnk"), shortcut_to(&old)).unwrap();
        fs::write(desktop.join("Notepad.lnk"), shortcut_to("C:\\windows\\notepad.exe")).unwrap();
        std::thread::sleep(Duration::from_millis(20)); // file times are a little less precise than the clock
        let since = SystemTime::now();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(discover_installed_shortcuts(&pfx, since), []);

        // The installation: one program on the app's drive, one in the documents. Meanwhile another app's shortcut.
        let calculator = pfx.join("pfx/drive_c/Program Files/Calc/calc.exe");
        fs::write(&calculator, b"MZ").unwrap();
        fs::write(home.join("Documents/notes.exe"), b"MZ").unwrap();
        fs::write(desktop.join("Calculator.lnk"), shortcut_to("C:\\Program Files\\Calc\\calc.exe")).unwrap();
        let notes = format!("C:\\users\\{user}\\Documents\\notes.exe");
        fs::write(desktop.join("Notes.lnk"), shortcut_to(&notes)).unwrap();
        fs::write(desktop.join("Sign Up again.lnk"), shortcut_to(&old)).unwrap();
        let found: Vec<PathBuf> = discover_installed_shortcuts(&pfx, since).into_iter().map(|s| s.executable).collect();
        let in_documents = pfx.join(format!("pfx/drive_c/users/{user}/Documents/notes.exe"));
        assert_eq!(found, [calculator, in_documents]);
    }

    /// A shortcut file as Windows writes it, with the description "Super Tool" and the argument `--fast`.
    fn shortcut_to(target: &str) -> Vec<u8> {
        let mut lnk_bytes = vec![0_u8; 76];
        lnk_bytes[0..4].copy_from_slice(&0x4C_u32.to_le_bytes());
        lnk_bytes[4..20].copy_from_slice(&[
            0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ]);
        // LinkFlags: HasLinkInfo (0x02) | HasName (0x04) | HasWorkingDir (0x10) | HasArguments (0x20) | IsUnicode (0x80)
        lnk_bytes[20..24].copy_from_slice(&(0x02_u32 | 0x04 | 0x10 | 0x20 | 0x80).to_le_bytes());
        let local_path = format!("{target}\0");
        let mut info = vec![0_u8; 28 + local_path.len() + 1];
        let link_info_size = u32::try_from(info.len()).unwrap();
        info[0..4].copy_from_slice(&link_info_size.to_le_bytes());
        info[4..8].copy_from_slice(&28_u32.to_le_bytes());
        info[8..12].copy_from_slice(&1_u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        info[16..20].copy_from_slice(&28_u32.to_le_bytes()); // local base path off
        let suffix_off = u32::try_from(28 + local_path.len()).unwrap();
        info[24..28].copy_from_slice(&suffix_off.to_le_bytes()); // common path suffix off -> "\0"
        info[28..28 + local_path.len()].copy_from_slice(local_path.as_bytes());
        lnk_bytes.extend_from_slice(&info);
        for s in ["Super Tool", "C:\\Apps", "--fast"] {
            let units: Vec<u16> = s.encode_utf16().collect();
            lnk_bytes.extend_from_slice(&u16::try_from(units.len()).unwrap().to_le_bytes());
            for u in units {
                lnk_bytes.extend_from_slice(&u.to_le_bytes());
            }
        }
        lnk_bytes
    }

    fn make_test_lnk(target: &str, desc: &str, workdir: &str, args: Option<&str>) -> Vec<u8> {
        let mut flags = 0x02_u32 | 0x04 | 0x10 | 0x80;
        if args.is_some() {
            flags |= 0x20;
        }
        let mut bytes = vec![0_u8; 76];
        bytes[0..4].copy_from_slice(&0x4C_u32.to_le_bytes());
        bytes[4..20].copy_from_slice(&[
            0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
        ]);
        bytes[20..24].copy_from_slice(&flags.to_le_bytes());
        let mut local_path = target.as_bytes().to_vec();
        local_path.push(0);
        let mut info = vec![0_u8; 28 + local_path.len() + 1];
        let link_info_size = u32::try_from(info.len()).unwrap();
        info[0..4].copy_from_slice(&link_info_size.to_le_bytes());
        info[4..8].copy_from_slice(&28_u32.to_le_bytes());
        info[8..12].copy_from_slice(&1_u32.to_le_bytes());
        info[16..20].copy_from_slice(&28_u32.to_le_bytes());
        let suffix_off = u32::try_from(28 + local_path.len()).unwrap();
        info[24..28].copy_from_slice(&suffix_off.to_le_bytes());
        info[28..28 + local_path.len()].copy_from_slice(&local_path);
        bytes.extend_from_slice(&info);
        for s in [desc, workdir].into_iter().chain(args) {
            let units: Vec<u16> = s.encode_utf16().collect();
            bytes.extend_from_slice(&u16::try_from(units.len()).unwrap().to_le_bytes());
            for u in units {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
        }
        bytes
    }

    #[test]
    fn shortcut_discovery_prefers_plain_shortcut_and_preserves_quoted_args() {
        let td = tempfile::tempdir().unwrap();
        let pfx = td.path().join("pfx-root");
        let vlc_dir = pfx.join("pfx/drive_c/Program Files/VideoLAN/VLC");
        let py_dir = pfx.join("pfx/drive_c/Program Files/Python312");
        let sm_dir = pfx.join("pfx/drive_c/ProgramData/Microsoft/Windows/Start Menu/Programs");
        fs::create_dir_all(&vlc_dir).unwrap();
        fs::create_dir_all(&py_dir).unwrap();
        fs::create_dir_all(&sm_dir).unwrap();
        let vlc_exe = vlc_dir.join("vlc.exe");
        let pyw_exe = py_dir.join("pythonw.exe");
        let prof_exe = py_dir.join("browser.exe");
        fs::write(&vlc_exe, b"MZ").unwrap();
        fs::write(&pyw_exe, b"MZ").unwrap();
        fs::write(&prof_exe, b"MZ").unwrap();

        // Name the reset shortcut so it sorts alphabetically BEFORE the main VLC shortcut.
        fs::write(
            sm_dir.join("00 VLC media player - reset preferences and cache files.lnk"),
            make_test_lnk(
                r"C:\Program Files\VideoLAN\VLC\vlc.exe",
                "VLC media player",
                r"C:\Program Files\VideoLAN\VLC",
                Some("--reset-config --reset-plugins-cache vlc://quit"),
            ),
        )
        .unwrap();
        fs::write(
            sm_dir.join("01 VLC media player skinned.lnk"),
            make_test_lnk(
                r"C:\Program Files\VideoLAN\VLC\vlc.exe",
                "VLC media player skinned",
                r"C:\Program Files\VideoLAN\VLC",
                Some("-Iskins"),
            ),
        )
        .unwrap();
        fs::write(
            sm_dir.join("ZZ VLC media player.lnk"),
            make_test_lnk(
                r"C:\Program Files\VideoLAN\VLC\vlc.exe",
                "VLC media player",
                r"C:\Program Files\VideoLAN\VLC",
                None,
            ),
        )
        .unwrap();
        // Python IDLE shortcut passes a quoted script path with spaces.
        fs::write(
            sm_dir.join("IDLE (Python 3.12 64-bit).lnk"),
            make_test_lnk(
                r"C:\Program Files\Python312\pythonw.exe",
                "IDLE (Python 3.12 64-bit)",
                r"C:\Program Files\Python312",
                Some(r#""C:\Program Files\Python312\Lib\idlelib\idle.pyw""#),
            ),
        )
        .unwrap();
        // Shortcut arguments with an unquoted apostrophe keep the apostrophe literally (Windows rules).
        fs::write(
            sm_dir.join("Browser Profile.lnk"),
            make_test_lnk(
                r"C:\Program Files\Python312\browser.exe",
                "Browser Profile",
                r"C:\Program Files\Python312",
                Some(r"--profile C:\Users\O'Brien\profile --new-window"),
            ),
        )
        .unwrap();

        let shortcuts = discover_shortcut_entries(&pfx, SystemTime::now());
        assert_eq!(shortcuts.len(), 3);
        let vlc = shortcuts.iter().find(|s| s.executable == vlc_exe).expect("vlc shortcut");
        assert!(vlc.args.is_empty(), "plain VLC shortcut must beat --reset-config, got {:?}", vlc.args);
        let idle = shortcuts.iter().find(|s| s.executable == pyw_exe).expect("idle shortcut");
        assert_eq!(idle.args, vec![r"C:\Program Files\Python312\Lib\idlelib\idle.pyw"]);
        let prof = shortcuts.iter().find(|s| s.executable == prof_exe).expect("profile shortcut");
        assert_eq!(prof.args, vec!["--profile", r"C:\Users\O'Brien\profile", "--new-window"]);
    }

    #[test]
    fn host_gpu_profile_applies_upstream_mesa_hybrid_and_nvidia_guards() {
        let pfx = Path::new("/tmp/gpu-test-pfx");
        let manifest = sample_manifest("photoshop", "Photoshop", "Photoshop.exe", WindowsEngine::Wine11);

        // Intel-only / no-DRM-NVIDIA host with Mesa ICD pins Mesa EGL/GLX (Neutron#76).
        let intel = HostGpuProfile {
            has_intel_drm: true,
            has_amd_drm: false,
            has_nvidia_proprietary_drm: false,
            mesa_egl_icd_present: true,
        };
        let env_intel = build_launch_env_with_profile(&manifest, pfx, true, true, true, &intel);
        assert_eq!(
            env_intel.get("__EGL_VENDOR_LIBRARY_FILENAMES").map(String::as_str),
            Some("/usr/share/glvnd/egl_vendor.d/50_mesa.json")
        );
        assert_eq!(env_intel.get("__GLX_VENDOR_LIBRARY_NAME").map(String::as_str), Some("mesa"));
        assert!(!env_intel.contains_key("DXVK_FILTER_DEVICE_NAME"));
        assert!(!env_intel.contains_key("VKD3D_CONFIG"));

        // Hybrid Intel + active proprietary NVIDIA dGPU selects NVIDIA & guards descriptor_heap (Neutron#78, GE-Proton#1075).
        let hybrid = HostGpuProfile {
            has_intel_drm: true,
            has_amd_drm: false,
            has_nvidia_proprietary_drm: true,
            mesa_egl_icd_present: true,
        };
        let env_hybrid = build_launch_env_with_profile(&manifest, pfx, true, true, true, &hybrid);
        assert!(!env_hybrid.contains_key("__EGL_VENDOR_LIBRARY_FILENAMES"));
        assert_eq!(env_hybrid.get("DXVK_FILTER_DEVICE_NAME").map(String::as_str), Some("NVIDIA"));
        assert_eq!(env_hybrid.get("VKD3D_FILTER_DEVICE_NAME").map(String::as_str), Some("NVIDIA"));
        assert_eq!(env_hybrid.get("VKD3D_CONFIG").map(String::as_str), Some("no_descriptor_heap"));

        // Pure NVIDIA desktop guards descriptor_heap without forcing hybrid device filter.
        let nvidia_only = HostGpuProfile {
            has_intel_drm: false,
            has_amd_drm: false,
            has_nvidia_proprietary_drm: true,
            mesa_egl_icd_present: true,
        };
        let env_nv = build_launch_env_with_profile(&manifest, pfx, true, true, true, &nvidia_only);
        assert!(!env_nv.contains_key("DXVK_FILTER_DEVICE_NAME"));
        assert_eq!(env_nv.get("VKD3D_CONFIG").map(String::as_str), Some("no_descriptor_heap"));

        // Per-app extra_env always overrides defaults cleanly.
        let mut custom = manifest;
        custom.extra_env.insert("VKD3D_CONFIG".to_owned(), "descriptor_heap".to_owned());
        let env_custom = build_launch_env_with_profile(&custom, pfx, true, true, true, &nvidia_only);
        assert_eq!(env_custom.get("VKD3D_CONFIG").map(String::as_str), Some("descriptor_heap"));
    }

    #[test]
    fn write_and_read_registry_patch_handles_utf16le_bom_and_legacy_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let reg_path = dir.path().join("neodesk.reg");
        let content = "Windows Registry Editor Version 5.00\r\n\r\n\"LogPixels\"=dword:00000090\r\n";
        write_registry_patch(&reg_path, content).unwrap();
        let raw = fs::read(&reg_path).unwrap();
        assert!(raw.starts_with(&[0xFF, 0xFE]), "UTF-16LE BOM required for wine regedit hex(7) parsing");
        assert_eq!(read_registry_patch(&reg_path).unwrap(), content);

        // Legacy UTF-8 `.reg` files without BOM still read cleanly.
        let legacy_path = dir.path().join("legacy.reg");
        fs::write(&legacy_path, content.as_bytes()).unwrap();
        assert_eq!(read_registry_patch(&legacy_path).unwrap(), content);

        // Odd-byte truncated UTF-16LE file returns InvalidData instead of panicking.
        let bad_path = dir.path().join("bad.reg");
        fs::write(&bad_path, [0xFF, 0xFE, 0x57]).unwrap();
        assert!(read_registry_patch(&bad_path).is_err());
    }
}
