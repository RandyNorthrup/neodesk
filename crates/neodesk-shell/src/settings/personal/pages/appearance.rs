// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Appearance page: theme, icons, text, animations; glass, cursor and which programs are themed
//! (`neodesk.settings.pages.appearance`).

use std::cell::RefCell;
use std::rc::Rc;

use neodesk_core::compositor::hyprland_settings::Store;
use neodesk_core::compositor::neodesk::{NeoDeskComp, Request};
use neodesk_core::config::{self, AppearanceConfig, CompositorConfig, THEMED_SURFACES, Value as ConfigValue};
use neodesk_core::paths::XdgDirs;
use neodesk_core::pyrepr::{self, strip};
use neodesk_core::theme::{apply, model, model::Theme};

use crate::settings::context::Desktop;
use crate::settings::controls::build::{choice, items, slider, toggle};
use crate::settings::controls::{
    Options, PageSpec, Res, Section, SettingError, always, fmt_g, get, options, round_to, set,
};
use crate::settings::interface::{Interface, cursor_themes, icon_themes};

/// Text sizes for GTK apps: (scale, label).
pub const TEXT_SCALES: [(&str, &str); 5] =
    [("0.9", "Small"), ("1.0", "Default"), ("1.15", "Large"), ("1.3", "Larger"), ("1.5", "Largest")];
/// The text size shown when the scale is none of [`TEXT_SCALES`].
pub const DEFAULT_TEXT_SCALE: &str = "1.0";
/// Cursor sizes in pixels.
pub const CURSOR_SIZES: [i32; 5] = [16, 24, 32, 48, 64];
/// What a size outside [`CURSOR_SIZES`] is told.
pub const CURSOR_SIZE_HINT: &str = "the cursor size is one of 16, 24, 32, 48, 64 px";
/// The programs NeoDesk can theme, as people know them.
pub const SURFACE_LABELS: [(&str, &str); 9] = [
    ("waybar", "Top bar"),
    ("gtk", "GTK 3 apps"),
    ("icons", "Folder icons"),
    ("hyprland", "Window borders"),
    ("mako", "Notifications"),
    ("kitty", "kitty terminal"),
    ("hyprlock", "Lock screen"),
    ("hyprtoolkit", "System dialogs"),
    ("sddm", "Login screen (asks for the administrator password)"),
];
/// Glass opacity is kept to this many decimals.
pub const OPACITY_DIGITS: usize = 2;
/// The empty choice of a menu that adds something.
pub const NOTHING: (&str, &str) = ("", "—");

/// Restyles NeoDesk's own surfaces in a theme with a glass look.
pub type Restyle = Rc<dyn Fn(Theme, AppearanceConfig)>;
/// Themes the other programs: the new theme, and the theme whose colours their files have now.
pub type ApplyTheme = Rc<dyn Fn(Theme, Theme)>;

/// Popular installed UI fonts offered in the Appearance > Interface font dropdown.
const UI_FONTS: [&str; 9] = [
    "Adwaita Sans 11",
    "Inter 11",
    "Cantarell 11",
    "Noto Sans 11",
    "DejaVu Sans 11",
    "Ubuntu 11",
    "IBM Plex Sans 11",
    "Roboto 11",
    "Sans 11",
];

fn font_options(current: &str) -> Options {
    let mut opts: Options = UI_FONTS.iter().map(|f| ((*f).to_owned(), (*f).to_owned())).collect();
    let cur = strip(current);
    if !cur.is_empty() && !opts.iter().any(|(v, _)| v == cur) {
        opts.insert(0, (cur.to_owned(), cur.to_owned()));
    }
    opts
}

/// A program's label (the program itself when it has none).
#[must_use]
pub fn surface_label(name: &str) -> String {
    SURFACE_LABELS.iter().find(|(key, _)| *key == name).map_or(name, |(_, label)| label).to_owned()
}

/// NeoDesk's surfaces restyled on GTK's thread.
#[must_use]
pub fn restyle_desktop(desktop: &Rc<Desktop>) -> Restyle {
    let desktop = Rc::clone(desktop);
    Rc::new(move |theme, look| desktop.restyle(theme, look))
}

/// Theme every enabled program without holding up Settings (SDDM may wait for the administrator password).
#[must_use]
pub fn apply_in_background(desktop: &Desktop) -> ApplyTheme {
    let dirs = desktop.dirs.clone();
    Rc::new(move |theme, previous| {
        let dirs = dirs.clone();
        let started = std::thread::Builder::new().name("neodesk-theme".to_owned()).spawn(move || {
            if let Err(err) = apply_all(&dirs, &theme, &previous) {
                glib::g_warning!("neodesk-shell", "the other programs were not themed: {err}");
            }
        });
        if let Err(err) = started {
            glib::g_warning!("neodesk-shell", "the other programs were not themed: {err}");
        }
    })
}

fn apply_all(dirs: &XdgDirs, theme: &Theme, previous: &Theme) -> Result<(), String> {
    let mut ctx = apply::Context::new(dirs.clone(), apply::load_state(dirs).map_err(|err| err.to_string())?);
    let enabled = config::load(&dirs.config_file()).map_err(|err| err.to_string())?.appearance.themed_surfaces;
    let res = apply::apply_theme(theme, &enabled, &mut ctx, previous).map(|_| ()).map_err(|err| err.to_string());
    // Sync Plymouth boot/shutdown animation theme cleanly in the background (Polkit rule allows wheel users).
    if std::path::Path::new(apply::HELPER).is_file() {
        match std::process::Command::new(apply::PKEXEC)
            .args([apply::HELPER, "plymouth-theme", &theme.key])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
        {
            Ok(s) if s.success() => {}
            Ok(s) => glib::g_warning!("neodesk-shell", "plymouth-theme sync exited with status {:?}", s.code()),
            Err(err) => glib::g_warning!("neodesk-shell", "failed to run plymouth-theme sync: {err}"),
        }
    }
    res
}

fn failed(err: impl std::fmt::Display) -> SettingError {
    SettingError(err.to_string())
}

fn builtin(key: &str) -> Res<Theme> {
    model::builtin(key).map_err(failed)
}

fn reload_native_compositor() {
    if let Some(comp) = NeoDeskComp::from_env() {
        let _ = comp.reload_config();
    }
}

/// The page's settings and their backends.
pub struct Appearance {
    desktop: Rc<Desktop>,
    interface: Rc<Interface>,
    hypr: Rc<RefCell<Store>>,
    restyle: Restyle,
    apply_theme: ApplyTheme,
}

impl Appearance {
    /// The page, bound to its backends.
    #[must_use]
    pub fn new(
        desktop: &Rc<Desktop>,
        interface: Rc<Interface>,
        hypr: &Rc<RefCell<Store>>,
        restyle: Restyle,
        apply_theme: ApplyTheme,
    ) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop), interface, hypr: Rc::clone(hypr), restyle, apply_theme })
    }

    /// The [appearance] settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn appearance(&self) -> Res<AppearanceConfig> {
        Ok(self.desktop.load()?.appearance)
    }

    /// The [compositor] settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn compositor(&self) -> Res<CompositorConfig> {
        Ok(self.desktop.load()?.compositor)
    }

    /// Which compositor runs the desktop.
    ///
    /// # Errors
    /// Not a backend, or the config cannot be saved.
    pub fn set_compositor_backend(&self, value: &str) -> Res<()> {
        self.desktop.set_config("compositor", "backend", &ConfigValue::Str(value.to_owned()))
    }

    /// A window gap (`gaps_in` or `gaps_out`) in logical pixels.
    ///
    /// # Errors
    /// Out of range, or the config cannot be saved.
    pub fn set_compositor_gap(&self, key: &str, value: f64) -> Res<()> {
        #[allow(clippy::cast_possible_truncation)] // the slider's step is one pixel
        let saved = ConfigValue::Int(value.trunc() as i64);
        self.desktop.set_config("compositor", key, &saved)?;
        reload_native_compositor();
        Ok(())
    }

    /// Game Mode, saved and told to the running native compositor at once.
    ///
    /// # Errors
    /// The config cannot be saved, or the compositor refused it.
    pub fn set_game_mode(&self, enabled: bool) -> Res<()> {
        self.desktop.set_config("compositor", "game_mode", &ConfigValue::Bool(enabled))?;
        if let Some(comp) = NeoDeskComp::from_env() {
            comp.send(&Request::SetGameMode { enabled }).map_err(failed)?;
        }
        Ok(())
    }

    /// Switch the desktop theme: NeoDesk at once, the other programs in the background.
    ///
    /// # Errors
    /// Not a theme, or the config cannot be saved.
    pub fn set_theme(&self, key: &str) -> Res<()> {
        let theme = builtin(key)?;
        let previous = builtin(&self.appearance()?.theme)?;
        self.desktop.set_config("appearance", "theme", &ConfigValue::Str(key.to_owned()))?;
        reload_native_compositor();
        (self.restyle)(theme.clone(), self.appearance()?);
        (self.apply_theme)(theme, previous);
        Ok(())
    }

    /// Animation level for NeoDesk and GTK apps.
    ///
    /// # Errors
    /// Not a level, or it cannot be saved.
    pub fn set_animations(&self, level: &str) -> Res<()> {
        self.desktop.set_config("appearance", "animations", &ConfigValue::Str(level.to_owned()))?;
        reload_native_compositor();
        self.interface.set_bool("enable-animations", level == "full")
    }

    /// Glass opacity, blur or corner radius.
    ///
    /// # Errors
    /// Out of range, or it cannot be saved.
    pub fn set_look(&self, key: &str, value: f64) -> Res<()> {
        let saved = if key == "glass_opacity" {
            ConfigValue::Float(round_to(value, OPACITY_DIGITS))
        } else {
            #[allow(clippy::cast_possible_truncation)] // Python's int(): toward zero
            ConfigValue::Int(value.trunc() as i64)
        };
        self.desktop.set_config("appearance", key, &saved)?;
        reload_native_compositor();
        let look = self.appearance()?;
        (self.restyle)(builtin(&look.theme)?, look);
        Ok(())
    }

    fn dirs(&self) -> &XdgDirs {
        &self.desktop.dirs
    }

    fn sync_existing_gtk4_ini_key(&self, key: &str, value: &str) {
        let ini_path = self.dirs().config_home.join("gtk-4.0/settings.ini");
        let Ok(existing) = std::fs::read_to_string(&ini_path) else {
            return;
        };
        let prefix = format!("{key}=");
        let mut out = String::with_capacity(existing.len() + prefix.len() + value.len() + 2);
        let mut replaced = false;
        let mut in_settings = false;
        for line in existing.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                if in_settings && !replaced {
                    out.push_str(&prefix);
                    out.push_str(value);
                    out.push('\n');
                    replaced = true;
                }
                in_settings = trimmed == "[Settings]";
                out.push_str(line);
                out.push('\n');
            } else if in_settings && line.trim_start().starts_with(&prefix) {
                if !replaced {
                    out.push_str(&prefix);
                    out.push_str(value);
                    out.push('\n');
                    replaced = true;
                }
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !replaced {
            if !in_settings {
                out.push_str("[Settings]\n");
            }
            out.push_str(&prefix);
            out.push_str(value);
            out.push('\n');
        }
        let _ = neodesk_core::paths::write_atomic(&ini_path, &out);
    }

    /// Icon theme for GTK apps (only an installed one).
    ///
    /// # Errors
    /// Not an installed icon theme, or GTK's setting cannot be changed.
    pub fn set_icon_theme(&self, name: &str) -> Res<()> {
        if !icon_themes(&self.dirs().data_home, &self.dirs().home).iter().any(|t| t == name) {
            return Err(SettingError(format!("{} is not an installed icon theme", pyrepr::string(name))));
        }
        self.interface.set("icon-theme", name)?;
        self.sync_existing_gtk4_ini_key("gtk-icon-theme-name", name);
        Ok(())
    }

    /// Interface font for GTK apps, as family and size (e.g. Inter 11).
    ///
    /// # Errors
    /// Empty, or GTK's setting cannot be changed.
    pub fn set_font(&self, value: &str) -> Res<()> {
        let clean = strip(value);
        if clean.is_empty() {
            return Err(SettingError::new("type a font family and size, e.g. Inter 11"));
        }
        self.interface.set("font-name", clean)?;
        self.sync_existing_gtk4_ini_key("gtk-font-name", clean);
        Ok(())
    }

    /// Text size for GTK apps (one of [`TEXT_SCALES`]).
    ///
    /// # Errors
    /// Not one of them, or GTK's setting cannot be changed.
    pub fn set_text_scale(&self, value: &str) -> Res<()> {
        let Some(scale) = TEXT_SCALES.iter().find(|(v, _)| *v == value).and_then(|(v, _)| v.parse().ok()) else {
            return Err(SettingError(format!("{} is not a text size here", pyrepr::string(value))));
        };
        self.interface.set_number("text-scaling-factor", scale)
    }

    /// Cursor theme and size for GTK apps and Hyprland (new windows use it).
    ///
    /// # Errors
    /// Not an installed cursor theme or not a cursor size, or GTK or Hyprland refused it.
    pub fn set_cursor(&self, theme: Option<&str>, size: Option<i32>) -> Res<()> {
        if let Some(theme) = theme
            && !cursor_themes(&self.dirs().data_home, &self.dirs().home).iter().any(|t| t == theme)
        {
            return Err(SettingError(format!("{} is not an installed cursor theme", pyrepr::string(theme))));
        }
        if size.is_some_and(|px| !CURSOR_SIZES.contains(&px)) {
            return Err(SettingError::new(CURSOR_SIZE_HINT));
        }
        let name = match theme {
            Some(theme) => theme.to_owned(),
            None => self.interface.get("cursor-theme")?,
        };
        let px = match size {
            Some(px) => px,
            None => self.interface.get_int("cursor-size")?,
        };
        self.interface.set("cursor-theme", &name)?;
        self.interface.set_int("cursor-size", px)?;
        let mut hypr = self.hypr.borrow_mut();
        hypr.set_env("XCURSOR_THEME", &name).map_err(failed)?;
        hypr.set_env("XCURSOR_SIZE", &px.to_string()).map_err(failed)?;
        self.desktop.set_config("compositor", "cursor_theme", &ConfigValue::Str(name))?;
        self.desktop.set_config("compositor", "cursor_size", &ConfigValue::Int(i64::from(px)))
    }

    /// Cursor size as the menu gives it (pixels, as text).
    ///
    /// # Errors
    /// Not a cursor size, or as [`Self::set_cursor`].
    pub fn set_cursor_size(&self, value: &str) -> Res<()> {
        let Some(px) = CURSOR_SIZES.iter().copied().find(|px| px.to_string() == value) else {
            return Err(SettingError::new(CURSOR_SIZE_HINT));
        };
        self.set_cursor(None, Some(px))
    }

    /// The text size option nearest the current scale.
    ///
    /// # Errors
    /// GTK's settings cannot be read.
    pub fn text_scale(&self) -> Res<String> {
        let current = fmt_g(self.interface.get_number("text-scaling-factor")?);
        Ok(if TEXT_SCALES.iter().any(|(v, _)| *v == current) { current } else { DEFAULT_TEXT_SCALE.to_owned() })
    }

    /// Programs NeoDesk themes.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn themed(&self) -> Res<Vec<String>> {
        Ok(self.appearance()?.themed_surfaces)
    }

    /// Change which programs NeoDesk themes.
    ///
    /// # Errors
    /// Not programs NeoDesk themes, or it cannot be saved.
    pub fn set_themed(&self, values: Vec<String>) -> Res<()> {
        self.desktop.set_config("appearance", "themed_surfaces", &ConfigValue::List(values))
    }

    /// Theme one more program.
    ///
    /// # Errors
    /// As [`Self::set_themed`].
    pub fn add_themed(&self, value: &str) -> Res<()> {
        if value.is_empty() {
            return Ok(());
        }
        let mut themed = self.themed()?;
        themed.push(value.to_owned());
        self.set_themed(themed)
    }

    /// The programs that can be themed again.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn add_back_options(&self) -> Res<Options> {
        let themed = self.themed()?;
        let mut found = options(&[NOTHING]);
        found.extend(
            THEMED_SURFACES
                .iter()
                .filter(|s| !themed.iter().any(|t| t == *s))
                .map(|s| ((*s).to_owned(), surface_label(s))),
        );
        Ok(found)
    }

    /// Basic settings.
    #[must_use]
    pub fn basic(self: &Rc<Self>) -> Vec<Section> {
        let page = |f: fn(&Self) -> Res<String>| {
            let page = Rc::clone(self);
            get(move || f(&page))
        };
        let setter = |f: fn(&Self, &str) -> Res<()>| {
            let page = Rc::clone(self);
            set(move |value: String| f(&page, &value))
        };
        let dirs = self.dirs().clone();
        vec![
            Section::new(
                "Theme",
                vec![
                    choice(
                        "Theme",
                        get(|| {
                            Ok(model::all_builtin().map_err(failed)?.into_iter().map(|t| (t.key, t.name)).collect())
                        }),
                        page(|p| Ok(p.appearance()?.theme)),
                        setter(Self::set_theme),
                        "Recolors the whole desktop: NeoDesk, the bar, apps, borders, lock and login",
                    ),
                    choice(
                        "Icons",
                        always(move || {
                            icon_themes(&dirs.data_home, &dirs.home).into_iter().map(|n| (n.clone(), n)).collect()
                        }),
                        page(|p| p.interface.get("icon-theme")),
                        setter(Self::set_icon_theme),
                        "",
                    ),
                ],
            ),
            Section::new(
                "Text",
                vec![
                    choice(
                        "Interface font",
                        {
                            let p = Rc::clone(self);
                            get(move || Ok(font_options(&p.interface.get("font-name").unwrap_or_default())))
                        },
                        page(|p| p.interface.get("font-name")),
                        setter(Self::set_font),
                        "System UI font family and size",
                    ),
                    choice(
                        "Text size",
                        always(|| options(&TEXT_SCALES)),
                        page(Self::text_scale),
                        setter(Self::set_text_scale),
                        "",
                    ),
                ],
            ),
            Section::new(
                "Motion",
                vec![choice(
                    "Animations",
                    always(|| options(&[("full", "Full"), ("reduced", "Reduced"), ("off", "Off")])),
                    page(|p| Ok(p.appearance()?.animations)),
                    setter(Self::set_animations),
                    "Reduced and Off also turn animations off in GTK apps",
                )],
            ),
        ]
    }

    fn look_slider(
        self: &Rc<Self>,
        label: &str,
        range: (f64, f64, f64),
        key: &'static str,
        unit: &str,
        description: &str,
    ) -> crate::settings::controls::Control {
        let (reading, saving) = (Rc::clone(self), Rc::clone(self));
        slider(
            label,
            range.0,
            range.1,
            range.2,
            get(move || {
                let look = reading.appearance()?;
                #[allow(clippy::cast_precision_loss)] // pixels
                Ok(match key {
                    "glass_blur" => look.glass_blur as f64,
                    "corner_radius" => look.corner_radius as f64,
                    _ => look.glass_opacity,
                })
            }),
            set(move |value: f64| saving.set_look(key, value)),
            unit,
            description,
        )
    }

    fn windows_section(self: &Rc<Self>) -> Section {
        let (gap_reader, gap_writer, edge_reader, edge_writer, mode_reader, mode_writer) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (backend_reader, backend_writer) = (Rc::clone(self), Rc::clone(self));
        Section::new(
            "Windows",
            vec![
                choice(
                    "Compositor",
                    always(|| {
                        options(&[
                            ("auto", "Automatic"),
                            ("native", "NeoDesk (native)"),
                            ("hyprland", "Hyprland (legacy)"),
                        ])
                    }),
                    get(move || Ok(backend_reader.compositor()?.backend)),
                    set(move |value: String| backend_writer.set_compositor_backend(&value)),
                    "Which compositor runs the desktop; Automatic uses the native one when it is running",
                ),
                slider(
                    "Gap between windows",
                    0.0,
                    16.0,
                    1.0,
                    get(move || {
                        let gaps = gap_reader.compositor()?;
                        #[allow(clippy::cast_precision_loss)] // pixels
                        let value = gaps.gaps_in as f64;
                        Ok(value)
                    }),
                    set(move |value: f64| gap_writer.set_compositor_gap("gaps_in", value)),
                    " px",
                    "",
                ),
                slider(
                    "Gap at screen edges",
                    0.0,
                    32.0,
                    1.0,
                    get(move || {
                        let gaps = edge_reader.compositor()?;
                        #[allow(clippy::cast_precision_loss)] // pixels
                        let value = gaps.gaps_out as f64;
                        Ok(value)
                    }),
                    set(move |value: f64| edge_writer.set_compositor_gap("gaps_out", value)),
                    " px",
                    "",
                ),
                toggle(
                    "Game Mode",
                    get(move || Ok(mode_reader.compositor()?.game_mode)),
                    set(move |enabled: bool| mode_writer.set_game_mode(enabled)),
                    "Variable refresh and direct scanout for the focused game",
                ),
            ],
        )
    }

    /// Advanced settings.
    #[must_use]
    pub fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let dirs = self.dirs().clone();
        let (theme_reader, theme_setter, size_reader, size_setter) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let (themed, set_themed, add_options, add) =
            (Rc::clone(self), Rc::clone(self), Rc::clone(self), Rc::clone(self));
        vec![
            Section::new(
                "Glass",
                vec![
                    self.look_slider(
                        "Glass opacity",
                        (0.88, 1.0, 0.01),
                        "glass_opacity",
                        "",
                        "Can only go up from the level that keeps text readable",
                    ),
                    #[allow(clippy::cast_precision_loss)] // the schema's small bounds
                    self.look_slider(
                        "Blur",
                        (config::GLASS_BLUR_MIN as f64, config::GLASS_BLUR_MAX as f64, 1.0),
                        "glass_blur",
                        " px",
                        "",
                    ),
                    self.look_slider("Corner radius", (6.0, 36.0, 1.0), "corner_radius", " px", ""),
                ],
            ),
            Section::new(
                "Cursor",
                vec![
                    choice(
                        "Cursor theme",
                        always(move || {
                            cursor_themes(&dirs.data_home, &dirs.home).into_iter().map(|n| (n.clone(), n)).collect()
                        }),
                        get(move || theme_reader.interface.get("cursor-theme")),
                        set(move |value: String| theme_setter.set_cursor(Some(&value), None)),
                        "",
                    ),
                    choice(
                        "Cursor size",
                        always(|| CURSOR_SIZES.iter().map(|s| (s.to_string(), format!("{s} px"))).collect()),
                        get(move || Ok(size_reader.interface.get_int("cursor-size")?.to_string())),
                        set(move |value: String| size_setter.set_cursor_size(&value)),
                        "",
                    ),
                ],
            ),
            self.windows_section(),
            Section::new(
                "Themed programs",
                vec![
                    items(
                        "Programs NeoDesk themes",
                        get(move || themed.themed()),
                        set(move |values: Vec<String>| set_themed.set_themed(values)),
                        Some(Rc::new(|s: &str| Ok(surface_label(s)))),
                        false,
                        "Remove a program to keep its colors",
                    ),
                    choice(
                        "Add a program back",
                        get(move || add_options.add_back_options()),
                        always(String::new),
                        set(move |value: String| add.add_themed(&value)),
                        "",
                    ),
                ],
            ),
        ]
    }

    /// The page.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec::new(
            "appearance",
            "Appearance",
            "preferences-desktop-appearance-symbolic",
            move || basic.basic(),
            move || advanced.advanced(),
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::settings::controls::Control;
    use crate::settings::interface::SCHEMA;
    use crate::settings::structure;

    /// What the fake Hyprland was told.
    pub(crate) type Told = Arc<std::sync::Mutex<Vec<String>>>;

    /// NeoDesk's Hyprland settings in `dirs` (an existing hyprland.lua), Hyprland faked: what it was told, and how
    /// often it reloaded.
    pub(crate) fn hypr(dirs: &XdgDirs) -> (Rc<RefCell<Store>>, Told, Arc<AtomicUsize>) {
        let lua = dirs.config_home.join("hypr").join("hyprland.lua");
        std::fs::create_dir_all(lua.parent().unwrap_or(&dirs.config_home)).unwrap_or_else(|err| panic!("{err}"));
        std::fs::write(&lua, "-- mine\n").unwrap_or_else(|err| panic!("{err}"));
        let (told, reloads) = (Arc::new(std::sync::Mutex::new(Vec::new())), Arc::new(AtomicUsize::new(0)));
        let (telling, reloading) = (Arc::clone(&told), Arc::clone(&reloads));
        let store = Store::new(
            dirs.clone(),
            Box::new(move |code| {
                telling.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(code.to_owned());
                Ok(())
            }),
            Box::new(move || {
                reloading.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        (Rc::new(RefCell::new(store)), told, reloads)
    }

    type Seen = Rc<RefCell<Vec<(String, f64)>>>;

    fn page(desktop: &Rc<Desktop>) -> (Rc<Appearance>, Seen, Seen) {
        let (store, _told, _reloads) = hypr(&desktop.dirs);
        let (restyled, applied): (Seen, Seen) = (Rc::default(), Rc::default());
        let (r, a) = (Rc::clone(&restyled), Rc::clone(&applied));
        let page = Appearance::new(
            desktop,
            Rc::new(Interface::in_memory(SCHEMA)),
            &store,
            Rc::new(move |theme, look| r.borrow_mut().push((theme.key, look.glass_opacity))),
            Rc::new(move |theme, previous| {
                a.borrow_mut().push((format!("{}<{}", theme.key, previous.key), 0.0));
            }),
        );
        (page, restyled, applied)
    }

    pub(crate) fn controls(spec: &PageSpec) -> std::collections::HashMap<String, Control> {
        (spec.basic)()
            .into_iter()
            .chain((spec.advanced)())
            .flat_map(|s| s.controls)
            .map(|c| (c.label().to_owned(), c))
            .collect()
    }

    #[test]
    fn the_page_matches_its_reviewed_structure() {
        let (desktop, _home) = structure::desktop();
        let (page, _, _) = page(&desktop);
        assert_eq!(structure::render(&page.spec()), structure::golden("appearance"));
    }

    #[test]
    fn a_theme_restyles_neodesk_at_once_and_themes_the_rest_from_the_old_colours() {
        let (desktop, _home) = structure::desktop();
        let (page, restyled, applied) = page(&desktop);
        let found = controls(&page.spec());
        let Some(Control::Choice(theme)) = found.get("Theme") else { panic!("no Theme") };
        assert_eq!((theme.set)("rose-gold".to_owned()), Ok(()));
        assert_eq!(restyled.borrow().last(), Some(&("rose-gold".to_owned(), 0.88)));
        assert_eq!(applied.borrow().as_slice(), [("rose-gold<slate".to_owned(), 0.0)]);
        let Some(Control::Slider(opacity)) = found.get("Glass opacity") else { panic!("no slider") };
        assert_eq!((opacity.set)(0.951), Ok(()));
        assert_eq!(desktop.load().map(|c| c.appearance.glass_opacity), Ok(0.95));
        assert!((opacity.set)(0.5).is_err_and(|err| err.0.contains("from 0.88")));
        assert_eq!(restyled.borrow().len(), 2, "a rejected value restyles nothing");
    }

    #[test]
    fn cursor_sizes_reach_gtk_and_hyprland_and_others_are_refused() {
        let (desktop, _home) = structure::desktop();
        let (store, told, _reloads) = hypr(&desktop.dirs);
        let page = Appearance::new(
            &desktop,
            Rc::new(Interface::in_memory(SCHEMA)),
            &store,
            Rc::new(|_, _| {}),
            Rc::new(|_, _| {}),
        );
        assert_eq!(page.set_cursor_size("48"), Ok(()));
        assert_eq!(page.interface.get_int("cursor-size"), Ok(48));
        assert_eq!(store.borrow().settings.env.get("XCURSOR_SIZE").map(String::as_str), Some("48"));
        assert!(
            told.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&"hl.env(\"XCURSOR_SIZE\", \"48\")".to_owned())
        );
        assert_eq!(page.set_cursor_size("20"), Err(SettingError::new(CURSOR_SIZE_HINT)));
        assert_eq!(
            page.set_cursor(Some("Missing"), None),
            Err(SettingError::new("'Missing' is not an installed cursor theme"))
        );
    }

    #[test]
    fn hyprland_refusing_the_cursor_is_the_settings_message() {
        let (desktop, _home) = structure::desktop();
        let store = Store::new(
            desktop.dirs.clone(),
            Box::new(|_| Err(neodesk_core::compositor::CompositorError("hyprctl is not running".to_owned()))),
            Box::new(|| Ok(())),
        );
        let page = Appearance::new(
            &desktop,
            Rc::new(Interface::in_memory(SCHEMA)),
            &Rc::new(RefCell::new(store)),
            Rc::new(|_, _| {}),
            Rc::new(|_, _| {}),
        );
        assert_eq!(page.set_cursor_size("32"), Err(SettingError::new("hyprctl is not running")));
    }

    #[test]
    fn windows_controls_write_the_compositor_settings() {
        let (desktop, _home) = structure::desktop();
        let (page, _, _) = page(&desktop);
        let found = controls(&page.spec());
        let Some(Control::Slider(gap)) = found.get("Gap between windows") else { panic!("no gap slider") };
        assert_eq!((gap.set)(5.0), Ok(()));
        assert_eq!(desktop.load().map(|c| c.compositor.gaps_in), Ok(5));
        let Some(Control::Slider(edge)) = found.get("Gap at screen edges") else { panic!("no edge slider") };
        assert_eq!((edge.set)(9.0), Ok(()));
        assert_eq!(desktop.load().map(|c| c.compositor.gaps_out), Ok(9));
        let Some(Control::Choice(backend)) = found.get("Compositor") else { panic!("no Compositor") };
        assert_eq!((backend.set)("native".to_owned()), Ok(()));
        assert_eq!(desktop.load().map(|c| c.compositor.backend), Ok("native".to_owned()));
        assert_eq!(page.set_game_mode(true), Ok(()));
        assert_eq!(desktop.load().map(|c| c.compositor.game_mode), Ok(true));
        assert_eq!(page.set_cursor_size("48"), Ok(()));
        assert_eq!(desktop.load().map(|c| c.compositor.cursor_size), Ok(48));
    }
}
