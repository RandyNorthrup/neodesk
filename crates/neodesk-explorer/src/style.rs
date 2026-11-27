// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The look (THEME-01…04): Files' values as CSS custom properties for both palettes (`style/fluent.css`, generated
//! from the look spec), the `ThemedIcon` alt brush (`icons/palette.css`, generated), File Explorer's structure
//! (`style/explorer.css`, which only places those values), and the accent (Q3: the NeoDesk theme's accent, with
//! Fluent's lighter and darker accent shades derived from it).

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

/// Install the stylesheets for `display` (once per process); returns the accent's provider to update it later.
pub fn install(display: &gdk::Display, accent: &str) -> gtk::CssProvider {
    // Above the user's own gtk.css (NeoDesk's theme writes one): File Explorer looks like Files, whatever the theme.
    for (sheet, priority) in [(FLUENT, 1), (PALETTE, 1), (STRUCTURE, 2), (SETTINGS, 2)] {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(sheet);
        gtk::style_context_add_provider_for_display(display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER + priority);
    }
    let accent_provider = gtk::CssProvider::new();
    accent_provider.load_from_string(&accent_css(accent));
    gtk::style_context_add_provider_for_display(display, &accent_provider, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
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
    fn the_structure_only_places_generated_values() {
        // every var() the structure uses is defined by the generated sheets or the accent
        let defined: String = [FLUENT, PALETTE, &accent_css("#0078D4")].concat();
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
}
