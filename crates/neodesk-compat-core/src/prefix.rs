// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Isolated per-app Windows prefix lifecycle, native Wayland (`winewayland.drv`) registry generation,
//! theme palette sync, `.desktop` desktop integration, and atomic 1-click uninstall.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::theme::model as theme_model;
use serde::{Deserialize, Serialize};

/// Relative subfolder under `$XDG_DATA_HOME/neodesk/` storing isolated Windows prefixes.
pub const WINDOWS_PREFIXES_SUBDIR: &str = "compat/windows";
/// Kernel NT synchronization device path (Linux >= 6.14).
pub const NTSYNC_DEVICE: &str = "/dev/ntsync";

/// Windows runtime engine chosen for a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowsEngine {
    /// Upstream Wine 11+ with native `winewayland.drv`.
    Wine11,
    /// GE-Proton executed cleanly via `umu-run`.
    GeProton,
}

/// Display driver backend configured inside the prefix's Wine registry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsDriver {
    /// Native Wayland surface integration (`winewayland.drv` — default).
    #[default]
    Wayland,
    /// Per-app opt-out to `X11` (`XWayland`) for legacy apps incompatible with Wayland.
    X11,
}

/// Persistent metadata for one installed Windows application (`manifest.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppManifest {
    /// Sanitized lowercase identifier (`[a-z0-9-]`), used as directory name and `StartupWMClass`.
    pub app_id: String,
    /// Human-readable application name shown in Launcher / All Applications.
    pub name: String,
    /// Relative or Windows path to the primary `.exe` inside `drive_c`.
    pub executable: String,
    /// Optional command-line arguments passed when launching the executable.
    #[serde(default)]
    pub args: Vec<String>,
    /// Runtime engine (`wine11` or `ge-proton`).
    pub engine: WindowsEngine,
    /// Graphics driver (`wayland` default, per-app `x11` opt-out).
    #[serde(default)]
    pub driver: GraphicsDriver,
    /// Explicit DLL overrides (`name -> mode`, e.g. `"winemenubuilder.exe" -> ""` to disable).
    #[serde(default)]
    pub dll_overrides: BTreeMap<String, String>,
    /// Generated `.desktop` file path tracked for clean 1-click uninstall.
    #[serde(default)]
    pub desktop_entry: Option<PathBuf>,
    /// Extracted PNG/ICO icon path tracked for clean 1-click uninstall.
    #[serde(default)]
    pub icon_path: Option<PathBuf>,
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
    if pfx.exists() {
        fs::remove_dir_all(&pfx)?;
    }
    ensure_isolated_library_link(prefix_path)?;
    let reg = render_registry_patch(manifest.driver, None);
    fs::write(prefix_path.join("neodesk.reg"), reg)?;
    Ok(lib)
}

/// Whether the host Linux kernel exposes `/dev/ntsync` for native NT synchronization.
#[must_use]
pub fn kernel_has_ntsync() -> bool {
    Path::new(NTSYNC_DEVICE).exists()
}

/// Build the launch environment variables for `manifest` inside `prefix_path`.
#[must_use]
pub fn build_launch_env(manifest: &AppManifest, prefix_path: &Path, has_ntsync: bool) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("WINEPREFIX".to_owned(), prefix_path.join("pfx").to_string_lossy().into_owned());
    // Always disable winemenubuilder.exe so Wine never pollutes ~/.local/share/applications.
    let mut overrides = manifest.dll_overrides.clone();
    overrides.entry("winemenubuilder.exe".to_owned()).or_default();
    let override_spec: String =
        overrides.iter().map(|(dll, mode)| format!("{dll}={mode}")).collect::<Vec<_>>().join(";");
    env.insert("WINEDLLOVERRIDES".to_owned(), override_spec);

    if has_ntsync {
        env.insert("WINE_NTSYNC".to_owned(), "1".to_owned());
        env.insert("PROTON_USE_NTSYNC".to_owned(), "1".to_owned());
    } else {
        env.insert("WINEFSYNC".to_owned(), "1".to_owned());
    }
    if manifest.driver == GraphicsDriver::Wayland {
        env.insert("DISPLAY".to_owned(), String::new());
    }
    // Silence internal runtime debug spam so apps launch fast and never expose abstraction logs.
    env.insert("WINEDEBUG".to_owned(), "-all".to_owned());
    env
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

/// Generate a pure-text `.reg` file configuring graphics driver (`wayland`/`x11`), disabling
/// `winemenubuilder`, silencing crash popups, and syncing NeoDesk's active theme palette.
#[must_use]
pub fn render_registry_patch(driver: GraphicsDriver, palette: Option<Win32Palette>) -> String {
    let drv = match driver {
        GraphicsDriver::Wayland => "wayland",
        GraphicsDriver::X11 => "x11",
    };
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\Drivers]\r\n");
    let _ = write!(out, "\"Graphics\"=\"{drv}\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\DllOverrides]\r\n");
    out.push_str("\"winemenubuilder.exe\"=\"\"\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\WineDbg]\r\n");
    out.push_str("\"ShowCrashDialog\"=dword:00000000\r\n\r\n");
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\X11 Driver]\r\n");
    out.push_str("\"Decorated\"=\"Y\"\r\n\"Managed\"=\"Y\"\r\n\r\n");
    if let Some(p) = palette {
        out.push_str("[HKEY_CURRENT_USER\\Control Panel\\Colors]\r\n");
        let _ = write!(out, "\"Window\"=\"{}\"\r\n", p.window_bg.win32_spec());
        let _ = write!(out, "\"WindowText\"=\"{}\"\r\n", p.window_text.win32_spec());
        let _ = write!(out, "\"Hilight\"=\"{}\"\r\n", p.highlight.win32_spec());
        let _ = write!(out, "\"HilightText\"=\"{}\"\r\n", p.highlight_text.win32_spec());
        let _ = write!(out, "\"ButtonFace\"=\"{}\"\r\n", p.button_face.win32_spec());
        let _ = write!(out, "\"Menu\"=\"{}\"\r\n", p.button_face.win32_spec());
        let _ = write!(out, "\"MenuText\"=\"{}\"\r\n", p.window_text.win32_spec());
    }
    out
}

/// Generate a standards-compliant Freedesktop `.desktop` file for an installed Windows app.
#[must_use]
pub fn render_desktop_entry(manifest: &AppManifest) -> String {
    let icon_line = manifest
        .icon_path
        .as_ref()
        .map_or_else(|| "application-x-ms-dos-executable".to_owned(), |p| p.to_string_lossy().into_owned());
    let wm_class = Path::new(&manifest.executable).file_name().and_then(|n| n.to_str()).unwrap_or(&manifest.app_id);
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec=neodesk compat launch {}\nIcon={}\nCategories=Utility;\nStartupWMClass={}\nX-NeoDesk-Compat=windows\n",
        manifest.name, manifest.app_id, icon_line, wm_class
    )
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
            let reg = render_registry_patch(manifest.driver, Some(palette));
            if fs::write(pfx.join("neodesk.reg"), reg).is_ok() {
                updated += 1;
            }
        }
    }
    updated
}

/// Atomically uninstall an isolated Windows app: deletes its tracked `.desktop` file, extracted icon,
/// and entire isolated prefix folder with zero leftover clutter.
///
/// # Errors
/// Returns an `io::Error` if removing the prefix directory fails.
pub fn uninstall_app(prefix_path: &Path) -> std::io::Result<()> {
    if let Ok(manifest) = load_manifest(prefix_path) {
        if let Some(desktop) = manifest.desktop_entry {
            let _ = fs::remove_file(desktop);
        }
        if let Some(icon) = manifest.icon_path {
            let _ = fs::remove_file(icon);
        }
    }
    if prefix_path.exists() {
        fs::remove_dir_all(prefix_path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_app_ids_and_builds_wayland_ntsync_env() {
        assert_eq!(sanitize_app_id("Notepad++ (64-bit)!"), "notepad-64-bit");
        assert_eq!(sanitize_app_id("   "), "windows-app");

        let manifest = AppManifest {
            app_id: "notepad".to_owned(),
            name: "Notepad++".to_owned(),
            executable: "C:\\Program Files\\Notepad++\\notepad++.exe".to_owned(),
            args: Vec::new(),
            engine: WindowsEngine::Wine11,
            driver: GraphicsDriver::Wayland,
            dll_overrides: BTreeMap::new(),
            desktop_entry: None,
            icon_path: None,
        };
        let env = build_launch_env(&manifest, Path::new("/tmp/pfx-root"), true);
        assert_eq!(env.get("WINE_NTSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("PROTON_USE_NTSYNC").map(String::as_str), Some("1"));
        assert_eq!(env.get("WINEDLLOVERRIDES").map(String::as_str), Some("winemenubuilder.exe="));
        assert_eq!(env.get("DISPLAY").map(String::as_str), Some(""));

        let fallback_env = build_launch_env(&manifest, Path::new("/tmp/pfx-root"), false);
        assert_eq!(fallback_env.get("WINEFSYNC").map(String::as_str), Some("1"));
        assert!(!fallback_env.contains_key("WINE_NTSYNC"));
    }

    #[test]
    fn saves_manifests_generates_reg_and_uninstalls_atomically() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pfx = tmp.path().join("demo");
        let desktop = tmp.path().join("demo.desktop");
        let icon = tmp.path().join("demo.png");
        fs::write(&desktop, "[Desktop Entry]\n").expect("write desktop");
        fs::write(&icon, b"png").expect("write icon");

        let manifest = AppManifest {
            app_id: "demo".to_owned(),
            name: "Demo App".to_owned(),
            executable: "demo.exe".to_owned(),
            args: vec!["--fast".to_owned()],
            engine: WindowsEngine::GeProton,
            driver: GraphicsDriver::Wayland,
            dll_overrides: BTreeMap::new(),
            desktop_entry: Some(desktop.clone()),
            icon_path: Some(icon.clone()),
        };
        save_manifest(&pfx, &manifest).expect("save manifest");
        assert_eq!(load_manifest(&pfx).expect("load manifest"), manifest);

        let reg = render_registry_patch(
            GraphicsDriver::Wayland,
            Some(Win32Palette {
                window_bg: Rgb(24, 15, 18),
                window_text: Rgb(243, 223, 217),
                highlight: Rgb(183, 110, 121),
                highlight_text: Rgb(255, 255, 255),
                button_face: Rgb(42, 26, 30),
            }),
        );
        assert!(reg.contains("\"Graphics\"=\"wayland\""));
        assert!(reg.contains("\"winemenubuilder.exe\"=\"\""));
        assert!(reg.contains("\"ShowCrashDialog\"=dword:00000000"));
        assert!(reg.contains("\"Hilight\"=\"183 110 121\""));

        let entry = render_desktop_entry(&manifest);
        assert!(entry.contains("Exec=neodesk compat launch demo"));
        assert!(entry.contains("StartupWMClass=demo.exe"));

        uninstall_app(&pfx).expect("atomic uninstall");
        assert!(!pfx.exists());
        assert!(!desktop.exists());
        assert!(!icon.exists());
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
        let manifest = AppManifest {
            app_id: "studio-app".to_owned(),
            name: "Studio App".to_owned(),
            executable: "studio.exe".to_owned(),
            args: Vec::new(),
            engine: WindowsEngine::Wine11,
            driver: GraphicsDriver::Wayland,
            dll_overrides: BTreeMap::new(),
            desktop_entry: None,
            icon_path: None,
        };
        save_manifest(&pfx, &manifest).expect("save manifest");

        let forest = theme_model::builtin("forest-green").expect("forest-green");
        assert_eq!(sync_installed_app_palettes(&dirs, &forest), 1);
        let reg = fs::read_to_string(pfx.join("neodesk.reg")).expect("read reg");
        let expected_hi = format!("\"Hilight\"=\"{} {} {}\"", forest.accent.r, forest.accent.g, forest.accent.b);
        assert!(reg.contains(&expected_hi), "missing active theme accent in reg:\n{reg}");
    }

    #[test]
    fn repair_environment_rebuilds_runtime_without_deleting_downloaded_games() {
        let td = tempfile::tempdir().expect("tempdir");
        let pfx_root = td.path().join("battle-net");
        let manifest = AppManifest {
            app_id: "battle-net".to_owned(),
            name: "Battle.net".to_owned(),
            executable: "Battle.net Launcher.exe".to_owned(),
            args: Vec::new(),
            engine: WindowsEngine::GeProton,
            driver: GraphicsDriver::Wayland,
            dll_overrides: BTreeMap::new(),
            desktop_entry: None,
            icon_path: None,
        };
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
}
