// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The look (THEME-01…04): Files' values as CSS custom properties for both palettes (`style/fluent.css`, generated
//! from the look spec), the `ThemedIcon` alt brush (`icons/palette.css`, generated), File Explorer's structure
//! (`style/explorer.css`, which only places those values), and the accent (Q3: the NeoDesk theme's accent, with
//! Fluent's lighter and darker accent shades derived from it).

use gio::prelude::SettingsExt;
use gtk::gdk;
use neodesk_core::theme::model::Rgb;

const FLUENT: &str = include_str!("style/fluent.css");
const PALETTE: &str = include_str!("../icons/palette.css");
const STRUCTURE: &str = include_str!("style/explorer.css");
const SETTINGS: &str = include_str!("style/settings.css");
/// How far each of Fluent's three lighter and darker accent shades moves toward white or black. Windows derives
/// its shades from the accent by luminosity steps; these steps reproduce Windows' default blue family
/// (#0078D4 → Light1 #429CE3 … Dark3 #002642) within a few levels.
const SHADE_STEPS: [f64; 3] = [0.25, 0.5, 0.75];
const WHITE: &str = "#FFFFFF";
const BLACK: &str = "#000000";

/// The accent family as CSS: `--SystemAccentColor` and its six shades, for both palettes.
#[must_use]
pub fn accent_css(accent: &str) -> String {
    let base = Rgb::parse(accent).or_else(|_| Rgb::parse("#0078D4"));
    let Ok(base) = base else { return String::new() };
    let (Ok(white), Ok(black)) = (Rgb::parse(WHITE), Rgb::parse(BLACK)) else { return String::new() };
    let mut lines = vec![format!("  --SystemAccentColor: {};", base.hex())];
    for (index, step) in SHADE_STEPS.iter().enumerate() {
        lines.push(format!("  --SystemAccentColorLight{}: {};", index + 1, base.mix(white, *step).hex()));
        lines.push(format!("  --SystemAccentColorDark{}: {};", index + 1, base.mix(black, *step).hex()));
    }
    format!(".fluent-dark, .fluent-light {{\n{}\n}}\n", lines.join("\n"))
}

/// GTK's text resolution at a text scale of 1, in its units (1/1024 of a dot per inch): GTK's Wayland back end makes
/// `gtk-xft-dpi` 96 × 1024 × the desktop's `text-scaling-factor` (GTK 4.24.1, `gdk/wayland/gdksettings-wayland.c`
/// lines 166-175).
const UNSCALED_XFT_DPI: f64 = 96.0 * 1024.0;

/// The text scale GTK has: `gtk-xft-dpi` over its unscaled value (1 when GTK has none, -1).
#[must_use]
pub fn text_scale(xft_dpi: i32) -> f64 {
    if xft_dpi > 0 { f64::from(xft_dpi) / UNSCALED_XFT_DPI } else { 1.0 }
}

/// The text size (A11Y-03): `WinUI`'s font scale `--TextScaleFactor` (Windows' "Text size") as GTK's text scale, for
/// both palettes. The generated sheet gives each font size `WinUI`'s scaled size at that factor (`GetScaledFontSize`,
/// `make_files_style.py`); lengths keep their pixels, so what is sized to its text grows with it, as in `WinUI`.
#[must_use]
pub fn text_scale_css(factor: f64) -> String {
    format!(".fluent-dark, .fluent-light {{\n  --TextScaleFactor: {factor:.4};\n}}\n")
}

/// The text scale's provider (above the generated sheet, whose `--TextScaleFactor` is 1), kept at GTK's text scale
/// while File Explorer runs: a change of the desktop's text size reaches every window at once.
pub fn follow_text_scale(display: &gdk::Display) {
    let provider = gtk::CssProvider::new();
    let settings = gtk::Settings::for_display(display);
    provider.load_from_string(&text_scale_css(text_scale(settings.gtk_xft_dpi())));
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + TEXT_SCALE);
    settings.connect_gtk_xft_dpi_notify(move |settings| {
        provider.load_from_string(&text_scale_css(text_scale(settings.gtk_xft_dpi())));
    });
}

/// Extract the primary font family from a GTK/Pango font specification like `"Selawik 10"` or `"Noto Serif Regular 11"`.
#[must_use]
pub fn font_family_from_spec(spec: &str) -> Option<String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let desc = gtk::pango::FontDescription::from_string(trimmed);
    let family = desc.family()?.trim().to_owned();
    if family.is_empty() { None } else { Some(family) }
}

/// CSS overriding Fluent's `--ContentControlThemeFontFamily` so File Explorer immediately follows the desktop's
/// `gtk-font-name` setting (chosen in Settings → Appearance) while preserving Selawik/Segoe/sans-serif fallbacks.
#[must_use]
pub fn font_family_css(font_spec: Option<&str>) -> String {
    let Some(family) = font_spec.and_then(font_family_from_spec) else {
        return String::new();
    };
    let escaped = family.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        ".fluent-dark, .fluent-light {{\n  --ContentControlThemeFontFamily: \"{escaped}\", \"Selawik\", \"Segoe UI Variable Text\", \"Segoe UI\", sans-serif;\n}}\n"
    )
}

fn has_explicit_desktop_font_config() -> bool {
    if let Some(schema) =
        gio::SettingsSchemaSource::default().and_then(|s| s.lookup("org.gnome.desktop.interface", true))
        && schema.has_key("font-name")
        && gio::Settings::new("org.gnome.desktop.interface").user_value("font-name").is_some()
    {
        return true;
    }
    let cfg_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
    cfg_home.is_some_and(|dir| {
        std::fs::read_to_string(dir.join("gtk-4.0/settings.ini"))
            .is_ok_and(|s| s.lines().any(|l| l.trim_start().starts_with("gtk-font-name")))
    })
}

/// Keep File Explorer's `--ContentControlThemeFontFamily` synchronized with `gtk-font-name` at startup and on live changes (`#163`).
///
/// Leaves Fluent's bundled `"Selawik"` default untouched when neither the user's `GSettings` nor
/// `gtk-4.0/settings.ini` explicitly configured a desktop font (`THEME-10`, Q5).
pub fn follow_font_family(display: &gdk::Display) {
    let provider = gtk::CssProvider::new();
    let settings = gtk::Settings::for_display(display);
    if has_explicit_desktop_font_config() {
        provider.load_from_string(&font_family_css(settings.gtk_font_name().as_deref()));
    }
    gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + TEXT_SCALE);
    settings.connect_gtk_font_name_notify(move |settings| {
        provider.load_from_string(&font_family_css(settings.gtk_font_name().as_deref()));
    });
}

/// The text scale's priority over the user's own: above the generated sheet (1) and the structure (2).
const TEXT_SCALE: u32 = 3;

const WIN11_DRIVE_BAR_CSS: &str = "\
.fluent-dark {
  --win11-drive-bar-track: #262626;
  --win11-drive-bar-border: #535353;
  --win11-drive-bar-fill: var(--SystemAccentColor);
  --win11-drive-bar-full: #DA2626;
  --explorer-quicklook-scrim: rgba(0, 0, 0, 0.52);
}
.fluent-light {
  --win11-drive-bar-track: #E6E6E6;
  --win11-drive-bar-border: #BCBCBC;
  --win11-drive-bar-fill: var(--SystemAccentColor);
  --win11-drive-bar-full: #DA2626;
  --explorer-quicklook-scrim: rgba(0, 0, 0, 0.28);
}
";

/// Install the stylesheets for `display` (once per process); returns the accent's provider to update it later.
pub fn install(display: &gdk::Display, accent: &str) -> gtk::CssProvider {
    // Above the user's own gtk.css (NeoDesk's theme writes one): File Explorer looks like Files, whatever the theme.
    for (sheet, priority) in [(FLUENT, 1), (PALETTE, 1), (WIN11_DRIVE_BAR_CSS, 1), (STRUCTURE, 2), (SETTINGS, 2)] {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(sheet);
        gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + priority);
    }
    let accent_provider = gtk::CssProvider::new();
    accent_provider.load_from_string(&accent_css(accent));
    gtk::style_context_add_provider_for_display(display, &accent_provider, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
    follow_text_scale(display);
    follow_font_family(display);
    accent_provider
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_family_is_defined_for_both_palettes() {
        let css = accent_css("#D4A373");
        assert!(css.starts_with(".fluent-dark, .fluent-light {"));
        for name in ["SystemAccentColor:", "Light1", "Light2", "Light3", "Dark1", "Dark2", "Dark3"] {
            assert!(css.contains(name), "{name} missing from {css}");
        }
        assert!(css.contains("--SystemAccentColor: #d4a373;"), "{css}");
        assert!(
            accent_css("not a colour").contains("--SystemAccentColor: #0078d4;"),
            "a bad accent falls back to Windows' blue"
        );
    }

    #[test]
    fn the_text_scale_is_gtk_s_resolution_over_its_unscaled_one() {
        // gdksettings-wayland.c: gtk-xft-dpi = 96 × 1024 × text-scaling-factor
        assert!((text_scale(98_304) - 1.0).abs() < f64::EPSILON);
        assert!((text_scale(147_456) - 1.5).abs() < f64::EPSILON);
        assert!((text_scale(196_608) - 2.0).abs() < f64::EPSILON);
        assert!((text_scale(-1) - 1.0).abs() < f64::EPSILON, "GTK has no resolution: unscaled");
        assert!((text_scale(0) - 1.0).abs() < f64::EPSILON);
        assert_eq!(text_scale_css(1.5), ".fluent-dark, .fluent-light {\n  --TextScaleFactor: 1.5000;\n}\n");
    }

    /// The value of every `property:` declaration in `sheet`, comments left out.
    fn values_of<'a>(sheet: &'a str, property: &str) -> Vec<&'a str> {
        sheet
            .lines()
            .filter_map(|line| line.trim().strip_prefix(property)?.strip_prefix(':'))
            .map(|value| value.trim().trim_end_matches(';'))
            .collect()
    }

    #[test]
    fn text_follows_the_text_scale_and_icons_do_not() {
        // A11Y-03: WinUI scales the font size of text (GetScaledFontSize), never a length or an icon's glyph
        let sheets = [STRUCTURE, SETTINGS].concat();
        let sizes = values_of(&sheets, "font-size");
        assert!(sizes.len() > 30, "the structure sizes its text: {}", sizes.len());
        for size in sizes {
            let scaled = size.strip_prefix("var(--").and_then(|rest| rest.strip_suffix("-scaled)"));
            assert!(scaled.is_some(), "font-size: {size} does not follow the text scale (a -scaled token)");
        }
        for size in values_of(&sheets, "-gtk-icon-size") {
            assert!(!size.contains("-scaled"), "-gtk-icon-size: {size} grows with text, which icons never do");
        }
        assert!(FLUENT.contains("--TextScaleFactor: 1;"), "the generated sheet is unscaled until it is set");
    }

    #[test]
    fn the_structure_only_places_generated_values() {
        // every var() the structure uses is defined by the generated sheets or the accent
        let defined: String = [FLUENT, PALETTE, WIN11_DRIVE_BAR_CSS, &accent_css("#0078D4")].concat();
        for used in [STRUCTURE, SETTINGS].concat().split("var(--").skip(1) {
            let name: String = used.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
            assert!(
                defined.contains(&format!("--{name}:")),
                "explorer.css uses --{name}, which no generated sheet defines"
            );
        }
        // and it types no colour of its own
        let sheets = [STRUCTURE, SETTINGS].concat();
        let without_comments: String =
            sheets.split("/*").map(|part| part.split_once("*/").map_or(part, |(_, rest)| rest)).collect();
        let hex_colour = without_comments
            .match_indices('#')
            .any(|(at, _)| without_comments[at + 1..].chars().take_while(char::is_ascii_hexdigit).count() >= 3);
        assert!(!hex_colour, "a hex colour typed into explorer.css");
        assert!(!without_comments.contains("rgb"), "an rgb() colour typed into explorer.css");
    }

    #[test]
    fn font_family_css_follows_gtk_font_name_and_escapes_quotes() {
        assert_eq!(font_family_from_spec("Selawik 10").as_deref(), Some("Selawik"));
        assert_eq!(font_family_from_spec("Noto Serif Bold 11").as_deref(), Some("Noto Serif"));
        assert_eq!(font_family_from_spec("   "), None);
        let css = font_family_css(Some("Noto Serif 10"));
        assert!(css.contains("--ContentControlThemeFontFamily: \"Noto Serif\", \"Selawik\""), "{css}");
        let quoted = font_family_css(Some("My \"Custom\" Font 10"));
        assert!(quoted.contains("My \\\"Custom\\\" Font"), "{quoted}");
        assert_eq!(font_family_css(None), "");
    }
}
