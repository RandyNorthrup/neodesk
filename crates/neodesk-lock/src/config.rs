//! Lock screen backdrop and theme resolution built on [`neodesk_core::lock_config::LockConfig`].

use std::path::{Path, PathBuf};

use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::monitors::MonitorStore;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_core::config::{self as app_config, Config};
pub use neodesk_core::lock_config::{CONFIG_FILE, LockConfig};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::model::{self, Theme};

/// Resolved visual backdrop for the lock screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backdrop {
    /// Full-bleed wallpaper image.
    Image(PathBuf),
    /// Solid `#rrggbb` background colour.
    Colour(String),
}

/// Resolved runtime presentation settings for `neodesk-lock`.
#[derive(Debug, Clone)]
pub struct ResolvedLock {
    /// Active desktop theme palette.
    pub theme: Theme,
    /// Wallpaper image or solid colour behind the lock screen.
    pub backdrop: Backdrop,
    /// Background colour behind a letterboxed/fitted backdrop image (e.g. `#000000`).
    pub backdrop_colour: String,
    /// Wallpaper fit mode (`"fill"`, `"fit"`, `"centre"`, `"stretch"`).
    pub wallpaper_fit: String,
    /// Explicit primary display connector name (from running compositor IPC or `monitors.json`), if any.
    pub primary_monitor: Option<String>,
    /// Whether `fprintd` fingerprint verification should run alongside password entry.
    pub fingerprint: bool,
    /// Corner radius in pixels for the input pill (clamped to lock-screen proportions).
    pub input_radius: i64,
}

/// Expand leading `~/` against `home` and verify the path is a readable file.
fn existing_image(raw: &str, home: &Path) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = app_config::expand_home(trimmed, home).ok()?;
    path.is_file().then_some(path)
}

/// Resolve lock backdrop: explicit `lock.toml` image → desktop `[wallpaper]` image → desktop colour / theme `bg`.
#[must_use]
pub fn resolve_backdrop(lock: &LockConfig, desktop: &Config, theme: &Theme, home: &Path) -> Backdrop {
    if let Some(path) = existing_image(&lock.image, home) {
        return Backdrop::Image(path);
    }
    if desktop.wallpaper.mode == "image"
        && let Some(path) = existing_image(&desktop.wallpaper.image, home)
    {
        return Backdrop::Image(path);
    }
    if desktop.wallpaper.mode == "colour" && desktop.wallpaper.colour.starts_with('#') {
        return Backdrop::Colour(desktop.wallpaper.colour.clone());
    }
    Backdrop::Colour(theme.bg.hex())
}

/// Resolve the preferred primary monitor connector from the running native compositor IPC, else `monitors.json`.
fn resolve_primary_monitor(dirs: &XdgDirs) -> Option<String> {
    if let Some(comp) = NeoDeskComp::from_env()
        && let Ok(monitors) = comp.monitors()
        && let Some(primary) = monitors.into_iter().find(|m| m.enabled && m.primary)
    {
        return Some(primary.name);
    }
    MonitorStore::load(&dirs.monitors_file()).ok().and_then(|store| store.preferred_primary().map(str::to_owned))
}

/// Load `lock.toml` and `config.toml` from `dirs` and resolve theme + backdrop safely (never fails on bad config).
#[must_use]
pub fn load(dirs: &XdgDirs) -> ResolvedLock {
    let desktop = app_config::load(&dirs.config_file()).unwrap_or_default();
    let lock_path = dirs.config_home.join("neodesk").join(CONFIG_FILE);
    let lock = LockConfig::read_file(&lock_path).unwrap_or_default();
    let theme = model::builtin(&desktop.appearance.theme)
        .or_else(|_| model::builtin("rose-gold"))
        .unwrap_or_else(|_| fallback_theme());
    let backdrop = resolve_backdrop(&lock, &desktop, &theme, &dirs.home);
    let backdrop_colour =
        if desktop.wallpaper.colour.starts_with('#') { desktop.wallpaper.colour.clone() } else { theme.bg.hex() };
    let wallpaper_fit = desktop.wallpaper.fit.clone();
    let primary_monitor = resolve_primary_monitor(dirs);
    let input_radius = desktop.appearance.corner_radius.clamp(10, 18);
    ResolvedLock {
        theme,
        backdrop,
        backdrop_colour,
        wallpaper_fit,
        primary_monitor,
        fingerprint: lock.fingerprint,
        input_radius,
    }
}

fn fallback_theme() -> Theme {
    let rgb = |r, g, b| model::Rgb { r, g, b };
    Theme {
        key: "rose-gold".to_owned(),
        name: "Rose Gold".to_owned(),
        accent: rgb(0xb7, 0x6e, 0x79),
        accent_text: rgb(0xd4, 0x89, 0x94),
        light: rgb(0xe0, 0xbf, 0xb8),
        hi: rgb(0x5a, 0x36, 0x3d),
        deep: rgb(0x2a, 0x18, 0x1c),
        base: rgb(0x1a, 0x10, 0x13),
        bg: rgb(0x0d, 0x08, 0x09),
        glass: rgb(0x12, 0x0b, 0x0d),
        orb: [rgb(0xb7, 0x6e, 0x79), rgb(0xd4, 0x89, 0x94), rgb(0xe0, 0xbf, 0xb8), rgb(0x5a, 0x36, 0x3d)],
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn backdrop_prefers_lock_image_then_desktop_wallpaper_then_colour() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let lock_img = dir.path().join("lock.png");
        let desk_img = dir.path().join("desk.png");
        fs::write(&lock_img, b"png").unwrap_or_else(|e| panic!("{e}"));
        fs::write(&desk_img, b"png").unwrap_or_else(|e| panic!("{e}"));

        let theme = fallback_theme();
        let mut desktop = Config::default();
        desktop.wallpaper.mode = "image".to_owned();
        desktop.wallpaper.image = desk_img.to_string_lossy().into_owned();

        let lock_explicit = LockConfig { image: lock_img.to_string_lossy().into_owned(), fingerprint: true };
        assert_eq!(resolve_backdrop(&lock_explicit, &desktop, &theme, dir.path()), Backdrop::Image(lock_img));

        let lock_inherit = LockConfig::default();
        assert_eq!(resolve_backdrop(&lock_inherit, &desktop, &theme, dir.path()), Backdrop::Image(desk_img));

        desktop.wallpaper.mode = "colour".to_owned();
        desktop.wallpaper.colour = "#112233".to_owned();
        assert_eq!(
            resolve_backdrop(&lock_inherit, &desktop, &theme, dir.path()),
            Backdrop::Colour("#112233".to_owned())
        );
    }
}
