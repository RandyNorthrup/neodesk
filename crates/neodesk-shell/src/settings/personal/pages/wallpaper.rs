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
use crate::settings::controls::build::{action, choice, items, slider, text};
use crate::settings::controls::{PageSpec, Res, Section, SettingError, always, get, options, set};
use crate::settings::tools::{self, Helper};
use crate::wallpaper;

/// How an image fits the screen.
pub const FITS: [(&str, &str); 4] =
    [("fill", "Fill the screen"), ("fit", "Fit inside"), ("centre", "Centre"), ("stretch", "Stretch")];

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
    if !crate::wallpaper_live::is_supported_wallpaper_source(&path) {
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

    /// Add OUTPUT=path.
    ///
    /// # Errors
    /// Not written as OUTPUT=path, not an image, or the config cannot be saved.
    pub fn add_monitor_image(&self, entry: &str) -> Res<()> {
        let (output, value) = entry.split_once('=').unwrap_or((entry, ""));
        let (output, value) = (strip(output), strip(value));
        if output.is_empty() || value.is_empty() {
            return Err(SettingError::new("write it as OUTPUT=path, e.g. HDMI-A-1=~/Pictures/wide.png"));
        }
        check_image(value, self.home())?;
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

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let (s1, s2, s3, s4, s5) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![Section::new(
            "Desktop",
            vec![
                choice(
                    "Show",
                    always(|| options(&[("image", "An image"), ("colour", "A colour")])),
                    get(move || Ok(s1.settings()?.mode)),
                    self.desktop.text_setter("wallpaper", "mode"),
                    "",
                ),
                text(
                    "Image",
                    get(move || Ok(s2.settings()?.image)),
                    set(move |value: String| s3.set_image(&value)),
                    "~/Pictures/wallpaper.png",
                    "",
                ),
                text(
                    "Colour",
                    get(move || Ok(s4.settings()?.colour)),
                    set(move |value: String| s5.set_colour(&value)),
                    "#0d0809",
                    "",
                ),
                choice(
                    "Fit",
                    always(|| options(&FITS)),
                    {
                        let page = Rc::clone(self);
                        get(move || Ok(page.settings()?.fit))
                    },
                    self.desktop.text_setter("wallpaper", "fit"),
                    "",
                ),
            ],
        )]
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let (s1, s2, s3, s4, s5, s6) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (saving, minutes) = (Rc::clone(&self.desktop), Rc::clone(&self.desktop));
        vec![
            Section::new(
                "Monitors",
                vec![
                    items(
                        "Per-monitor images",
                        get(move || Ok(s1.settings()?.per_monitor)),
                        set(move |entries: Vec<String>| {
                            saving.set_config("wallpaper", "per_monitor", &ConfigValue::List(entries))
                        }),
                        None,
                        false,
                        "",
                    ),
                    text(
                        "Add a monitor image",
                        always(String::new),
                        set(move |entry: String| s2.add_monitor_image(&entry)),
                        "HDMI-A-1=~/Pictures/wide.png",
                        "",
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
                    slider(
                        "Change every",
                        1.0,
                        240.0,
                        1.0,
                        #[allow(clippy::cast_precision_loss)] // minutes
                        get(move || Ok(s5.settings()?.slideshow_minutes as f64)),
                        set(move |value: f64| {
                            #[allow(clippy::cast_possible_truncation)] // Python's int(): toward zero
                            let whole = value.trunc() as i64;
                            minutes.set_config("wallpaper", "slideshow_minutes", &ConfigValue::Int(whole))
                        }),
                        " min",
                        "",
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
