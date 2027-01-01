// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings, Bar page: NeoDesk's top bar, workspace hover thumbnails and custom item commands (`[bar]`).

use std::rc::Rc;

use neodesk_core::config::{BarConfig, Value as ConfigValue};
use neodesk_services::tray_prefs;

use crate::settings::context::Desktop;
use crate::settings::controls::build::{choice, file_text, items, slider, text, toggle};
use crate::settings::controls::{PageSpec, Res, Section, SettingError, always, get, options, set};

/// Preview wallpaper fit choices.
pub const FIT_LABELS: [(&str, &str); 4] =
    [("fill", "Fill"), ("fit", "Fit"), ("center", "Center"), ("stretch", "Stretch")];

const PREVIEW_MIN_PX: f64 = 80.0;
const PREVIEW_MAX_PX: f64 = 1280.0;
const PREVIEW_STEP_PX: f64 = 20.0;

fn valid_hex_colour(value: &str) -> bool {
    let hex = value.strip_prefix('#');
    hex.is_some_and(|h| (h.len() == 6 || h.len() == 8) && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The Bar page, bound to `[bar]` in `config.toml`.
pub struct BarPage {
    desktop: Rc<Desktop>,
}

impl BarPage {
    /// Bind the page to `desktop`.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Rc<Self> {
        Rc::new(Self { desktop: Rc::clone(desktop) })
    }

    /// Current `[bar]` settings.
    ///
    /// # Errors
    /// The config file is not valid.
    pub fn bar(&self) -> Res<BarConfig> {
        Ok(self.desktop.load()?.bar)
    }

    /// Save `[bar] preview_background` after checking `#rrggbb` or `#rrggbbaa`.
    ///
    /// # Errors
    /// Invalid hex colour or the config cannot be written.
    pub fn set_preview_background(&self, text: &str) -> Res<()> {
        let trimmed = neodesk_core::pyrepr::strip(text);
        if !valid_hex_colour(trimmed) {
            return Err(SettingError::new("enter a hex color like #0d0809 or #00000000"));
        }
        self.desktop.set_config("bar", "preview_background", &ConfigValue::Str(trimmed.to_owned()))
    }

    /// Pin one background tray identifier directly visible on the top bar (`H251`).
    ///
    /// # Errors
    /// The input is empty or `tray-visibility.toml` cannot be written.
    pub fn add_pinned_tray_icon(&self, raw: &str) -> Res<()> {
        let trimmed = neodesk_core::pyrepr::strip(raw);
        if trimmed.is_empty() {
            return Ok(());
        }
        tray_prefs::set_pinned(&self.desktop.dirs, trimmed, "", true).map_err(SettingError::new)?;
        Ok(())
    }

    fn basic(self: &Rc<Self>) -> Vec<Section> {
        let p = || Rc::clone(self);
        let (p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13) =
            (p(), p(), p(), p(), p(), p(), p(), p(), p(), p(), p(), p(), p());
        vec![
            Section {
                title: "Top bar".to_owned(),
                controls: vec![toggle(
                    "Show NeoDesk's bar",
                    get(move || Ok(p1.bar()?.enabled)),
                    set(move |v| p2.desktop.set_config("bar", "enabled", &ConfigValue::Bool(v))),
                    "Show the top bar across the top of the screen",
                )],
            },
            Section {
                title: "Background tray icons".to_owned(),
                controls: vec![
                    items(
                        "Pinned bar icons",
                        get(move || Ok(tray_prefs::load_pinned(&p11.desktop.dirs))),
                        set(move |list: Vec<String>| {
                            tray_prefs::save_pinned(&p12.desktop.dirs, &list).map_err(SettingError::new)
                        }),
                        None,
                        false,
                        "Background tray apps default inside the bar's chevron hidden-icons drawer; pinned apps stay visible directly on the bar",
                    ),
                    text(
                        "Pin a tray icon",
                        always(String::new),
                        set(move |v: String| p13.add_pinned_tray_icon(&v)),
                        "Stream Deck or app name",
                        "Type a tray app ID or title and press Enter to pin it visible directly on the top bar",
                    ),
                ],
            },
            Section {
                title: "Workspace previews".to_owned(),
                controls: vec![
                    slider(
                        "Preview width",
                        PREVIEW_MIN_PX,
                        PREVIEW_MAX_PX,
                        PREVIEW_STEP_PX,
                        #[allow(clippy::cast_precision_loss)] // 80..=1280 fits exactly in f64
                        get(move || Ok(p3.bar()?.preview_width as f64)),
                        #[allow(clippy::cast_possible_truncation)] // clamped 80..=1280
                        set(move |v: f64| {
                            p4.desktop.set_config("bar", "preview_width", &ConfigValue::Int(v.round() as i64))
                        }),
                        " px",
                        "Width of workspace hover thumbnails",
                    ),
                    file_text(
                        "Preview wallpaper",
                        get(move || Ok(p5.bar()?.preview_wallpaper)),
                        set(move |v: String| {
                            p6.desktop.set_config(
                                "bar",
                                "preview_wallpaper",
                                &ConfigValue::Str(neodesk_core::pyrepr::strip(&v).to_owned()),
                            )
                        }),
                        "Empty for none",
                        "Image drawn behind windows in thumbnails",
                        "Choose Preview Wallpaper",
                        &["*.png", "*.jpg", "*.jpeg", "*.webp", "*.svg"],
                    ),
                    choice(
                        "Preview wallpaper fit",
                        always(|| options(&FIT_LABELS)),
                        get(move || Ok(p7.bar()?.preview_wallpaper_fit)),
                        set(move |v: String| {
                            p8.desktop.set_config("bar", "preview_wallpaper_fit", &ConfigValue::Str(v))
                        }),
                        "",
                    ),
                    text(
                        "Preview background color",
                        get(move || Ok(p9.bar()?.preview_background)),
                        set(move |v: String| p10.set_preview_background(&v)),
                        "#00000000",
                        "Hex color behind thumbnails (#rrggbb or #rrggbbaa)",
                    ),
                ],
            },
        ]
    }

    fn advanced(self: &Rc<Self>) -> Vec<Section> {
        let cmd = |label: &'static str, key: &'static str, read: fn(&BarConfig) -> String| {
            let p_get = Rc::clone(self);
            let p_set = Rc::clone(self);
            text(
                label,
                get(move || Ok(read(&p_get.bar()?))),
                set(move |v: String| {
                    p_set.desktop.set_config("bar", key, &ConfigValue::Str(neodesk_core::pyrepr::strip(&v).to_owned()))
                }),
                "Built-in flyout",
                "Leave empty to use NeoDesk's built-in flyout",
            )
        };
        vec![Section {
            title: "Custom item commands".to_owned(),
            controls: vec![
                cmd("Clock click", "clock_click", |b| b.clock_click.clone()),
                cmd("Bluetooth click", "bluetooth_click", |b| b.bluetooth_click.clone()),
                cmd("Bluetooth right-click", "bluetooth_right_click", |b| b.bluetooth_right_click.clone()),
                cmd("Network click", "network_click", |b| b.network_click.clone()),
                cmd("Network right-click", "network_right_click", |b| b.network_right_click.clone()),
                cmd("Volume click", "volume_click", |b| b.volume_click.clone()),
                cmd("Battery click", "battery_click", |b| b.battery_click.clone()),
            ],
        }]
    }

    /// The page specification.
    #[must_use]
    pub fn spec(self: &Rc<Self>) -> PageSpec {
        let (basic, advanced) = (Rc::clone(self), Rc::clone(self));
        PageSpec {
            id: "bar".to_owned(),
            title: "Bar".to_owned(),
            icon: "focus-top-bar-symbolic".to_owned(),
            basic: Rc::new(move || basic.basic()),
            advanced: Rc::new(move || advanced.advanced()),
            on_leave: None,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::settings::connected::fakes::{change, control};
    use crate::settings::structure;

    #[test]
    fn bar_settings_round_trip_and_reject_bad_colours() {
        let (desktop, _dir) = structure::desktop();
        let page = BarPage::new(&desktop);
        let spec = page.spec();

        change(&control(&spec, "Show NeoDesk's bar"), "true").unwrap();
        assert!(page.bar().unwrap().enabled);

        change(&control(&spec, "Preview width"), "480").unwrap();
        assert_eq!(page.bar().unwrap().preview_width, 480);

        change(&control(&spec, "Preview wallpaper fit"), "center").unwrap();
        assert_eq!(page.bar().unwrap().preview_wallpaper_fit, "center");

        change(&control(&spec, "Preview background color"), "#1a1012ff").unwrap();
        assert_eq!(page.bar().unwrap().preview_background, "#1a1012ff");

        assert!(change(&control(&spec, "Preview background color"), "red").is_err());

        change(&control(&spec, "Clock click"), "kitty").unwrap();
        assert_eq!(page.bar().unwrap().clock_click, "kitty");

        change(&control(&spec, "Pin a tray icon"), tray_prefs::ONEDRIVE_TRAY_ID).unwrap();
        assert_eq!(tray_prefs::load_pinned(&desktop.dirs), vec![tray_prefs::ONEDRIVE_TRAY_ID.to_owned()]);
    }
}
