// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's own icons (THEME-05, THEME-06): Files' `ThemedIcon` path data and the Fluent caption glyphs as
//! symbolic SVGs (`crates/neodesk-explorer/icons`, made by `tests/conformance/make_files_icons.py`), found through
//! the icon theme. Installed they live in `/usr/share/neodesk/explorer/icons`; a development build also looks in
//! the crate's own folder.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

use gtk::glib;
use neodesk_core::theme::model::Rgb;

/// The installed icons, relative to the program's folder (`/usr/bin` → `/usr/share/…`).
const INSTALLED: &str = "../share/neodesk/explorer/icons";

/// The theme name of Files' icon `key` (`App.ThemedIcons.<key>`, dots as dashes, lower case).
#[must_use]
pub fn name(key: &str) -> String {
    format!("explorer-{}-symbolic", key.replace('.', "-").to_lowercase())
}

/// Make the icons findable on `display`.
pub fn register(display: &gtk::gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let mut folders: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin) = exe.parent()
    {
        folders.push(bin.join(INSTALLED));
    }
    if cfg!(debug_assertions) {
        folders.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("icons"));
    }
    for folder in folders.into_iter().filter(|f| f.is_dir()) {
        theme.add_search_path(folder);
    }
}

/// The theme like `theme` made for the other shade of window, if it is named as one and `exists`: the folders, drives
/// and files of a theme made for dark windows (`Papirus-Dark`) are nearly white, and cannot be seen on a light one.
fn sibling(theme: &str, light: bool, exists: impl Fn(&str) -> bool) -> Option<String> {
    let (of, wanted) = if light { ("-Dark", "-Light") } else { ("-Light", "-Dark") };
    let stem = theme.strip_suffix(of).or_else(|| theme.strip_suffix(&of.to_lowercase()))?;
    let lower = format!("{stem}{}", wanted.to_lowercase());
    [format!("{stem}{wanted}"), lower, stem.to_owned()].into_iter().find(|name| exists(name))
}

/// A theme's `index.theme` inheriting the siblings of the themes it inherits (`Papirus-Light` for `Papirus-Dark`), or
/// None when none has one.
fn index_in_shade(index: &str, light: bool, exists: impl Fn(&str) -> bool) -> Option<String> {
    let mut changed = false;
    let lines: Vec<String> = index
        .lines()
        .map(|line| {
            let Some(inherits) = line.strip_prefix("Inherits=") else { return line.to_owned() };
            let names: Vec<String> = inherits
                .split(',')
                .map(|name| {
                    let found = sibling(name.trim(), light, &exists);
                    changed |= found.is_some();
                    found.unwrap_or_else(|| name.trim().to_owned())
                })
                .collect();
            format!("Inherits={}", names.join(","))
        })
        .collect();
    changed.then(|| lines.join("\n") + "\n")
}

/// Papirus's small icons are drawn in one colour, a CSS class of the SVG's: `svg` with it in `colour`, when it is one
/// too pale to be seen on light (None: the icon is not such a one).
fn small_icon_in(svg: &str, colour: Rgb) -> Option<String> {
    let at = svg.find(SMALL_ICON_COLOUR)?;
    let start = at + svg[at..].find('#')?;
    let end = start + HEX_COLOUR;
    let drawn = Rgb::parse(svg.get(start..end)?).ok()?;
    (contrast(drawn, LIGHT_WINDOW) < SEEN).then(|| format!("{}{}{}", &svg[..start], colour.hex(), &svg[end..]))
}

/// The class Papirus's one-colour icons are drawn in.
const SMALL_ICON_COLOUR: &str = ".ColorScheme-Text";
const HEX_COLOUR: usize = "#rrggbb".len();
/// WCAG 1.4.11: the contrast a graphic needs to be seen.
const SEEN: f64 = 3.0;
/// The darkest a light window's backdrop is (Mica over a dark wallpaper).
const LIGHT_WINDOW: Rgb = Rgb { r: 0xda, g: 0xda, b: 0xda };
const DARKER: f64 = 0.05;

/// WCAG's contrast ratio of two colours.
fn contrast(a: Rgb, b: Rgb) -> f64 {
    let luminance = |c: Rgb| {
        let part = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `colour`, darker until it can be seen on a light window.
fn seen_on_light(colour: Rgb) -> Rgb {
    let mut darker = colour;
    for _ in 0..=20 {
        if contrast(darker, LIGHT_WINDOW) >= SEEN {
            break;
        }
        darker = darker.mix(Rgb { r: 0, g: 0, b: 0 }, DARKER);
    }
    darker
}

/// Make in `folder` the theme at `source` (its `index.theme` as `index`), its own icons kept, those too pale for a light
/// window in `colour`.
fn make_for_light(source: &Path, folder: &Path, index: &str, colour: Rgb) -> io::Result<()> {
    let staging = folder.with_extension("new");
    let _ = fs::remove_dir_all(&staging); // of a run that was cut short
    fs::create_dir_all(&staging)?;
    for size in fs::read_dir(source)? {
        let size = size?.path();
        if !size.is_dir() {
            continue;
        }
        for context in fs::read_dir(&size)? {
            let context = context?.path();
            let out = staging.join(size.file_name().unwrap_or_default()).join(context.file_name().unwrap_or_default());
            fs::create_dir_all(&out)?;
            for icon in fs::read_dir(&context)? {
                let icon = icon?.path();
                let made = out.join(icon.file_name().unwrap_or_default());
                match fs::read_to_string(&icon).ok().and_then(|svg| small_icon_in(&svg, colour)) {
                    Some(svg) => fs::write(&made, svg)?,
                    None => symlink(&icon, &made)?,
                }
            }
        }
    }
    fs::write(staging.join(INDEX), index)?;
    let _ = fs::remove_dir_all(folder); // an older one
    fs::rename(&staging, folder)
}

const INDEX: &str = "index.theme";
/// The folder of themes made here, in the cache.
const MADE: &str = "explorer/icons";

/// Show the desktop's icons in the shades for a light or dark window (File Explorer's palette is its own choice).
/// A theme that inherits one made for dark windows (NeoDesk's own: Papirus-Dark with the folders recoloured) gets a
/// theme of its own in `cache`: its icons, the inherited theme's light sibling, and the small folders, which it draws
/// in a pale colour, in `accent`, the colour it draws the large ones in.
pub fn follow_palette(display: &gtk::gdk::Display, light: bool, cache: &Path, accent: &str) {
    let settings = gtk::Settings::for_display(display);
    settings.reset_property("gtk-icon-theme-name"); // the desktop's own choice again
    let Some(desktop) = settings.gtk_icon_theme_name() else { return };
    let icons = gtk::IconTheme::for_display(display);
    let folders = icons.search_path();
    let at = |name: &str| folders.iter().map(|f| f.join(name)).find(|theme| theme.join(INDEX).is_file());
    let exists = |name: &str| at(name).is_some();
    if let Some(shade) = sibling(&desktop, light, exists) {
        settings.set_gtk_icon_theme_name(Some(&shade));
        return;
    }
    let Some(source) = at(&desktop).filter(|_| light) else { return };
    let Some(index) =
        fs::read_to_string(source.join(INDEX)).ok().and_then(|index| index_in_shade(&index, light, exists))
    else {
        return;
    };
    let colour = seen_on_light(Rgb::parse(accent).unwrap_or(LIGHT_WINDOW));
    let made = cache.join(MADE);
    // named after what it is made of: another accent or a changed theme is another one
    let changed = fs::metadata(source.join(INDEX)).and_then(|m| m.modified()).ok();
    let stamp = changed.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let name = format!("{desktop}-on-light-{stamp}-{}", colour.hex().trim_start_matches('#'));
    if !made.join(&name).join(INDEX).is_file() {
        let _ = fs::remove_dir_all(&made); // those made of an earlier theme or accent
        if let Err(err) = make_for_light(&source, &made.join(&name), &index, colour) {
            glib::g_warning!("neodesk-explorer", "the icons for the light palette could not be made: {err}");
            return;
        }
    }
    if !folders.contains(&made) {
        icons.add_search_path(&made);
    }
    settings.set_gtk_icon_theme_name(Some(&name));
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_theme_made_for_the_other_shade_gives_way_to_its_sibling() {
        let installed = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
        let papirus = installed(&["Papirus", "Papirus-Dark", "Papirus-Light"]);
        assert_eq!(super::sibling("Papirus-Dark", true, papirus).as_deref(), Some("Papirus-Light"));
        assert_eq!(super::sibling("Papirus-Light", false, papirus).as_deref(), Some("Papirus-Dark"));
        assert_eq!(super::sibling("Papirus-Dark", false, papirus), None);
        assert_eq!(super::sibling("Adwaita", true, papirus), None);
        assert_eq!(super::sibling("breeze-dark", true, installed(&["breeze"])).as_deref(), Some("breeze"));
        assert_eq!(super::sibling("Only-Dark", true, installed(&["Only-Dark"])), None);
        let index = "[Icon Theme]\nName=RoseGold\nInherits=Papirus-Dark,Adwaita,hicolor\n";
        let light = super::index_in_shade(index, true, papirus).unwrap();
        assert_eq!(light, "[Icon Theme]\nName=RoseGold\nInherits=Papirus-Light,Adwaita,hicolor\n");
        assert_eq!(super::index_in_shade(index, false, papirus), None);
    }

    #[test]
    fn pale_small_icons_are_drawn_in_a_colour_that_can_be_seen() {
        let svg = |colour: &str| format!("<style>.ColorScheme-Text {{ color:{colour}; }}</style>");
        let colour = super::seen_on_light(super::Rgb::parse("#b76e79").unwrap());
        assert!(super::contrast(colour, super::LIGHT_WINDOW) >= super::SEEN);
        assert_eq!(super::small_icon_in(&svg("#e3c0ba"), colour), Some(svg(&colour.hex())));
        assert_eq!(super::small_icon_in(&svg("#444444"), colour), None, "it can be seen already");
        assert_eq!(super::small_icon_in("<svg/>", colour), None);
        let dark = super::Rgb::parse("#333333").unwrap();
        assert_eq!(super::seen_on_light(dark), dark);
    }

    #[test]
    fn keys_become_theme_names() {
        assert_eq!(super::name("NavBack"), "explorer-navback-symbolic");
        assert_eq!(super::name("New.Folder"), "explorer-new-folder-symbolic");
    }
}
