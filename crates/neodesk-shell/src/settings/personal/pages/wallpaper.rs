// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Wallpaper page: image or colour and fit; per-monitor images, slideshow, lock and login images
//! (`neodesk.settings.pages.wallpaper_page`, with the choosing half of `neodesk.settings.backends.wallpaper`).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::LazyLock;

use fancy_regex::Regex;
use neodesk_core::config::{self, Value as ConfigValue, WallpaperConfig};
use neodesk_core::lock_config::{CONFIG_FILE as LOCK_CONFIG_FILE, LockConfig};
use neodesk_core::paths::APP_NAME;
use neodesk_core::pyrepr::strip;

use crate::settings::context::Desktop;
use crate::settings::controls::build::{action, choice, gallery, items, slider, text, toggle};
use crate::settings::controls::{
    GalleryItem, GalleryState, Options, PageSpec, Res, Section, SettingError, always, get, options, set,
};
use crate::settings::tools::{self, Helper};
use crate::wallpaper;
use crate::wallpaper_live;

/// How an image fits the screen.
pub const FITS: [(&str, &str); 4] =
    [("fill", "Fill the screen"), ("fit", "Fit inside"), ("centre", "Centre"), ("stretch", "Stretch")];

/// Preset slideshow intervals offered in the dropdown (in minutes).
pub const SLIDESHOW_INTERVALS: [(&str, &str); 7] = [
    ("1", "Every minute"),
    ("5", "Every 5 minutes"),
    ("15", "Every 15 minutes"),
    ("30", "Every 30 minutes"),
    ("60", "Every hour"),
    ("360", "Every 6 hours"),
    ("1440", "Once a day"),
];

#[allow(clippy::unwrap_used)] // literal pattern, checked by the tests
static COLOUR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap());

/// An existing image file, or why not.
///
/// # Errors
/// The value is not a home-relative or absolute path, or not an existing PNG, JPEG or WebP image.
pub fn check_image(value: &str, home: &Path) -> Res<PathBuf> {
    let path = config::expand_home(value, home).map_err(|err| SettingError(err.to_string()))?;
    if !path.is_file() || !wallpaper::is_image(&path) {
        return Err(SettingError(format!("{value} is not a PNG, JPEG or WebP image")));
    }
    Ok(path)
}

/// An existing static image OR live wallpaper (video, GIF, Wallpaper Engine, Lively, Hidamari folder), or why not.
///
/// # Errors
/// The value is not a supported image, video, GIF, or live wallpaper package.
pub fn check_wallpaper_source(value: &str, home: &Path) -> Res<PathBuf> {
    let path = config::expand_home(value, home).map_err(|err| SettingError(err.to_string()))?;
    if !wallpaper_live::is_supported_wallpaper_source(&path) {
        return Err(SettingError(format!(
            "{value} is not a PNG/JPEG/WebP image, video (MP4/WebM/MKV/GIF), or Wallpaper Engine/Lively/Hidamari package"
        )));
    }
    Ok(path)
}

/// A #rrggbb colour (in lower case), or why not.
///
/// # Errors
/// Not a colour like #0d0809.
pub fn check_colour(value: &str) -> Res<String> {
    if !COLOUR.is_match(strip(value)).unwrap_or(false) {
        return Err(SettingError(format!("{value} is not a colour like #0d0809")));
    }
    Ok(strip(value).to_lowercase())
}

/// The page's settings and their backends.
pub struct Wallpaper {
    desktop: Rc<Desktop>,
    helper: Helper,
}

impl Wallpaper {
    /// The page of `desktop`, asking `helper` for the login screen.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>, helper: Helper) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop), helper })
    }

    fn home(&self) -> &Path {
        &self.desktop.dirs.home
    }

    fn settings(&self) -> Res<WallpaperConfig> {
        Ok(self.desktop.load()?.wallpaper)
    }

    /// Show `value` on every monitor (empty string clears the custom image and returns to the automatic
    /// NeoDesk theme wallpaper; accepts static images, videos, GIFs, and Wallpaper Engine / Lively / Hidamari packages).
    ///
    /// # Errors
    /// Not a supported image or live wallpaper, or the config cannot be saved.
    pub fn set_image(&self, value: &str) -> Res<()> {
        let trimmed = strip(value);
        if trimmed.is_empty() {
            self.desktop.set_config("wallpaper", "image", &ConfigValue::Str(String::new()))?;
            return self.desktop.set_config("wallpaper", "mode", &ConfigValue::Str("image".to_owned()));
        }
        check_wallpaper_source(trimmed, self.home())?;
        self.desktop.set_config("wallpaper", "image", &ConfigValue::Str(trimmed.to_owned()))?;
        self.desktop.set_config("wallpaper", "mode", &ConfigValue::Str("image".to_owned()))
    }

    /// Background colour.
    ///
    /// # Errors
    /// Not a colour, or the config cannot be saved.
    pub fn set_colour(&self, value: &str) -> Res<()> {
        self.desktop.set_config("wallpaper", "colour", &ConfigValue::Str(check_colour(value)?))
    }

    /// Add OUTPUT=path (accepts static images, live videos, GIFs, Wallpaper Engine, Lively, and Hidamari packages).
    ///
    /// # Errors
    /// Not written as OUTPUT=path, not a supported wallpaper source, or the config cannot be saved.
    pub fn add_monitor_image(&self, entry: &str) -> Res<()> {
        let (output, value) = entry.split_once('=').unwrap_or((entry, ""));
        let (output, value) = (strip(output), strip(value));
        if output.is_empty() || value.is_empty() {
            return Err(SettingError::new("write it as OUTPUT=path, e.g. HDMI-A-1=~/Pictures/wide.png"));
        }
        check_wallpaper_source(value, self.home())?;
        let mut entries: Vec<String> = self
            .settings()?
            .per_monitor
            .into_iter()
            .filter(|e| e.split_once('=').map_or(e.as_str(), |(o, _)| o) != output)
            .collect();
        entries.push(format!("{output}={value}"));
        self.desktop.set_config("wallpaper", "per_monitor", &ConfigValue::List(entries))
    }

    /// Cycle through the images of `folder` ("" turns the slideshow off).
    ///
    /// # Errors
    /// The folder has no images, or the config cannot be saved.
    pub fn set_slideshow(&self, folder: &str) -> Res<()> {
        let folder_stripped = strip(folder);
        if !folder_stripped.is_empty() && wallpaper::slideshow(folder_stripped, self.home()).is_empty() {
            return Err(SettingError(format!("{folder} has no PNG, JPEG or WebP images")));
        }
        self.desktop.set_config("wallpaper", "slideshow_folder", &ConfigValue::Str(folder_stripped.to_owned()))
    }

    // Lock screen ----------------------------------------------------------------------------------------------

    fn lock_config_path(&self) -> PathBuf {
        self.desktop.dirs.config_home.join(APP_NAME).join(LOCK_CONFIG_FILE)
    }

    /// The lock screen's image (stored in `$XDG_CONFIG_HOME/neodesk/lock.toml`).
    ///
    /// # Errors
    /// `lock.toml` exists but cannot be read or parsed.
    pub fn lock_image(&self) -> Res<String> {
        Ok(LockConfig::read_file(&self.lock_config_path()).map_err(SettingError)?.image)
    }

    /// Show `value` behind NeoDesk's native lock screen (`neodesk-lock`); empty clears the override and follows the
    /// desktop / active theme wallpaper.
    ///
    /// # Errors
    /// Not a PNG/JPEG/WebP image, or `lock.toml` cannot be written.
    pub fn set_lock_image(&self, value: &str) -> Res<()> {
        let trimmed = strip(value);
        let path = self.lock_config_path();
        let mut cfg = LockConfig::read_file(&path).map_err(SettingError)?;
        if trimmed.is_empty() {
            cfg.image.clear();
        } else {
            let image = check_image(trimmed, self.home())?;
            cfg.image = image.display().to_string();
        }
        LockConfig::write_file(&path, &cfg).map_err(SettingError)
    }

    /// Copy `value` into the login screen theme (asks for the administrator password).
    ///
    /// # Errors
    /// Not an image, or the helper refused.
    pub fn set_login_image(&self, value: &str) -> Res<String> {
        let image = check_image(value, self.home())?;
        let image = image.display().to_string();
        tools::ask_helper(&self.helper, &["sddm-background", &image], "the login background was not changed")?;
        Ok("The login screen shows the new image from the next login".to_owned())
    }

    /// Build the visual Wallpaper & Live Wallpaper Preview Gallery state (hero preview + built-in 4K + discovered
    /// static/live wallpapers + currently selected custom wallpaper).
    ///
    /// # Errors
    /// The desktop config cannot be loaded.
    pub fn gallery_state(&self) -> Res<GalleryState> {
        let full = self.desktop.load()?;
        let cfg = full.wallpaper;
        let theme_key = full.appearance.theme;
        let cache_dir = &self.desktop.dirs.cache_home;
        let mut discovered = wallpaper_live::discover_wallpapers(self.home(), cache_dir, &theme_key);

        let current_raw = cfg.image.trim().to_owned();
        let current_expanded =
            (!current_raw.is_empty()).then(|| config::expand_home(&current_raw, self.home()).ok()).flatten();

        // If the user browsed a custom static or live wallpaper outside the scanned library folders, include it too.
        if let Some(ref cur_path) = current_expanded
            && !discovered.iter().any(|d| d.value == current_raw || Path::new(&d.value) == cur_path.as_path())
            && let Some(extra) = wallpaper_live::describe_wallpaper(cur_path, cache_dir)
        {
            discovered.insert(1.min(discovered.len()), extra);
        }

        let is_colour_mode = cfg.mode == "colour";
        let fit_label = FITS.iter().find(|(k, _)| *k == cfg.fit).map_or("Fill", |(_, l)| *l);

        let mut active_title = "Match Active Theme".to_owned();
        let mut active_subtitle = format!("4K Built-in · {fit_label}");
        let mut active_preview =
            neodesk_core::theme::builtin_wallpaper_path(&theme_key).map(|p| p.display().to_string());
        let mut active_media = active_preview.clone();
        let mut active_is_live = false;

        if is_colour_mode {
            active_title = format!("Solid Colour ({})", cfg.colour);
            "0% GPU static colour backdrop".clone_into(&mut active_subtitle);
            active_preview = None;
            active_media = None;
        } else if let Some(ref cur_path) = current_expanded
            && let Some(desc) = wallpaper_live::describe_wallpaper(cur_path, cache_dir)
        {
            active_title = desc.title;
            active_subtitle = if desc.is_live {
                let state = if cfg.live_playing { "Playing" } else { "Paused" };
                format!("{} · {state} · {fit_label}", desc.subtitle)
            } else {
                format!("{} · {fit_label}", desc.subtitle)
            };
            active_preview = desc.preview_path.map(|p| p.display().to_string());
            active_media = desc.media_path.map(|p| p.display().to_string());
            active_is_live = desc.is_live;
        }

        let items: Vec<GalleryItem> = discovered
            .into_iter()
            .map(|d| {
                let selected = !is_colour_mode
                    && ((d.value.is_empty() && current_raw.is_empty())
                        || (!d.value.is_empty()
                            && (d.value == current_raw
                                || current_expanded.as_ref().is_some_and(|p| Path::new(&d.value) == p.as_path()))));
                GalleryItem {
                    value: d.value,
                    title: d.title,
                    subtitle: d.subtitle,
                    preview_path: d.preview_path.map(|p| p.display().to_string()),
                    is_live: d.is_live,
                    selected,
                }
            })
            .collect();

        Ok(GalleryState {
            active_title,
            active_subtitle,
            active_preview,
            active_media,
            active_is_live,
            active_colour: cfg.colour,
            is_colour_mode,
            fit: cfg.fit,
            items,
        })
    }

    fn slideshow_interval_options(&self) -> Res<Options> {
        let mut opts = options(&SLIDESHOW_INTERVALS);
        let cur = self.settings()?.slideshow_minutes.to_string();
        if !opts.iter().any(|(v, _)| v == &cur) {
            opts.push((cur.clone(), format!("{cur} minutes")));
        }
        Ok(opts)
    }

    /// Basic settings: Visual Wallpaper & Live Wallpaper Gallery, Display Mode/Fit, and Live Wallpaper controls.
    #[must_use]
    #[allow(clippy::too_many_lines)] // declarative settings section builder
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (sg1, sg2) = (Rc::clone(self), Rc::clone(self));
        let (s1, s2, s3, s4, s5, s6) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (sl1, sl2, sl3, sl4, sl5) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (d1, d2, d3, d4, d5) = (
            Rc::clone(&self.desktop),
            Rc::clone(&self.desktop),
            Rc::clone(&self.desktop),
            Rc::clone(&self.desktop),
            Rc::clone(&self.desktop),
        );
        vec![
            Section::new(
                "Wallpaper & Live Gallery",
                vec![gallery(
                    "Choose wallpaper",
                    get(move || sg1.gallery_state()),
                    set(move |value: String| sg2.set_image(&value)),
                    "Select any 4K built-in wallpaper, static photo, looping video (MP4/WebM/MKV/GIF), or Wallpaper Engine / Lively package",
                )],
            ),
            Section::new(
                "Display",
                vec![
                    choice(
                        "Show",
                        always(|| options(&[("image", "Image or live wallpaper"), ("colour", "Solid colour")])),
                        get(move || Ok(s1.settings()?.mode)),
                        self.desktop.text_setter("wallpaper", "mode"),
                        "Switch between wallpaper media and a pure static colour backdrop",
                    ),
                    choice(
                        "Fit",
                        always(|| options(&FITS)),
                        get(move || Ok(s6.settings()?.fit)),
                        self.desktop.text_setter("wallpaper", "fit"),
                        "How static images and live videos scale to your display",
                    ),
                    text(
                        "Custom path",
                        get(move || Ok(s2.settings()?.image)),
                        set(move |value: String| s3.set_image(&value)),
                        "~/Pictures/Wallpapers/loop.mp4 (empty: match active theme)",
                        "Direct file or Wallpaper Engine / Lively folder path",
                    ),
                    text(
                        "Backdrop colour",
                        get(move || Ok(s4.settings()?.colour)),
                        set(move |value: String| s5.set_colour(&value)),
                        "#0d0809",
                        "Used in Solid colour mode and behind letterboxed wallpapers",
                    ),
                ],
            ),
            Section::new(
                "Live wallpaper playback",
                vec![
                    toggle(
                        "Play live wallpaper",
                        get(move || Ok(sl1.settings()?.live_playing)),
                        set(move |on: bool| d1.set_config("wallpaper", "live_playing", &ConfigValue::Bool(on))),
                        "Pause or resume animated video, GIF, Wallpaper Engine, and Lively wallpapers",
                    ),
                    toggle(
                        "Mute live wallpaper audio",
                        get(move || Ok(sl2.settings()?.live_muted)),
                        set(move |on: bool| d2.set_config("wallpaper", "live_muted", &ConfigValue::Bool(on))),
                        "Keep desktop videos silent by default",
                    ),
                    slider(
                        "Live wallpaper volume",
                        0.0,
                        100.0,
                        5.0,
                        get(move || Ok((sl3.settings()?.live_volume * 100.0).round())),
                        set(move |pct: f64| {
                            d3.set_config(
                                "wallpaper",
                                "live_volume",
                                &ConfigValue::Float((pct / 100.0).clamp(0.0, 1.0)),
                            )
                        }),
                        " %",
                        "Ambient volume when live wallpaper audio is unmuted",
                    ),
                    toggle(
                        "Pause during games & fullscreen",
                        get(move || Ok(sl4.settings()?.live_pause_fullscreen)),
                        set(move |on: bool| {
                            d4.set_config("wallpaper", "live_pause_fullscreen", &ConfigValue::Bool(on))
                        }),
                        "Freeze live wallpaper at 0% CPU/GPU whenever Game Mode or a fullscreen window is active",
                    ),
                    toggle(
                        "Pause on battery power",
                        get(move || Ok(sl5.settings()?.live_pause_battery)),
                        set(move |on: bool| d5.set_config("wallpaper", "live_pause_battery", &ConfigValue::Bool(on))),
                        "Automatically pause live video decoding while unplugged to maximize battery life",
                    ),
                ],
            ),
        ]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (s1, s2, s3, s4, s5, s6, s7) = (
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
            Rc::clone(self),
        );
        let (saving, minutes) = (Rc::clone(&self.desktop), Rc::clone(&self.desktop));
        vec![
            Section::new(
                "Monitors",
                vec![
                    items(
                        "Per-monitor wallpapers",
                        get(move || Ok(s1.settings()?.per_monitor)),
                        set(move |entries: Vec<String>| {
                            saving.set_config("wallpaper", "per_monitor", &ConfigValue::List(entries))
                        }),
                        None,
                        false,
                        "Assign different static or live wallpapers to individual displays",
                    ),
                    text(
                        "Add a monitor wallpaper",
                        always(String::new),
                        set(move |entry: String| s2.add_monitor_image(&entry)),
                        "DP-5=~/Pictures/Wallpapers/loop.mp4",
                        "Format: OUTPUT=path (supports images, videos, GIFs, and live packages)",
                    ),
                ],
            ),
            Section::new(
                "Slideshow",
                vec![
                    text(
                        "Slideshow folder",
                        get(move || Ok(s3.settings()?.slideshow_folder)),
                        set(move |folder: String| s4.set_slideshow(&folder)),
                        "~/Pictures/Wallpapers",
                        "Empty turns the slideshow off",
                    ),
                    choice(
                        "Change every",
                        get(move || s7.slideshow_interval_options()),
                        get(move || Ok(s5.settings()?.slideshow_minutes.to_string())),
                        set(move |val: String| {
                            let whole = val.parse::<i64>().map_err(|_| SettingError::new("invalid interval"))?;
                            minutes.set_config("wallpaper", "slideshow_minutes", &ConfigValue::Int(whole))
                        }),
                        "How often to advance to the next wallpaper in the slideshow folder",
                    ),
                ],
            ),
            lock_and_login(&s6),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "wallpaper",
            "Wallpaper",
            "preferences-desktop-wallpaper-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

/// Lock and login screen images (also shown on the Lock & login page).
#[must_use]
pub fn lock_and_login(page: &Rc<Wallpaper>) -> Section {
    let (reading, writing, login) = (Rc::clone(page), Rc::clone(page), Rc::clone(page));
    Section::new(
        "Lock and login",
        vec![
            text(
                "Lock screen image",
                get(move || reading.lock_image()),
                set(move |value: String| writing.set_lock_image(&value)),
                "~/Pictures/lock.png",
                "",
            ),
            action(
                "Use the lock screen image at login",
                get(move || login.set_login_image(&login.lock_image()?).map(Some)),
                "Copies it into the login screen theme; asks for the administrator password",
                false,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::structure;

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        let page = Wallpaper::new(&desktop, tools::helper());
        assert_eq!(structure::render(&page.spec()), structure::golden("wallpaper"));
    }

    #[test]
    fn colours_are_checked_and_lowered() {
        assert_eq!(check_colour(" #0D0809 "), Ok("#0d0809".to_owned()));
        assert_eq!(check_colour("#0d080"), Err(SettingError::new("#0d080 is not a colour like #0d0809")));
    }

    #[test]
    fn the_lock_image_round_trips_through_lock_toml() {
        let (desktop, home) = structure::desktop();
        let image = home.path().join("lock.png");
        std::fs::write(&image, b"\x89PNG\r\n\x1a\n").unwrap();
        let page = Wallpaper::new(&desktop, tools::helper());
        assert_eq!(page.lock_image().unwrap(), "");
        page.set_lock_image(&image.display().to_string()).unwrap();
        assert_eq!(page.lock_image().unwrap(), image.display().to_string());
    }
}
