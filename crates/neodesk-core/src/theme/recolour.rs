// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! CSS written in Rose Gold, in another theme's colours: the bar's, its flyouts' and the warm host's recreations'.
//!
//! They were recreated in Rose Gold, so Rose Gold shows exactly what the owner's Waybar and desktop-menus showed. For
//! another theme every colour moves with the Rose Gold token nearest to it: a token colour becomes the other theme's
//! token, and a colour near one (a lighter or darker shade of it) keeps its offset from it. White, black and the
//! warning red mean the same in every theme and stay as they are (`neodesk.bar.theming`).

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use super::model::{self, Theme, ThemeError};

/// The theme the CSS is written in.
pub const SOURCE_THEME: &str = "rose-gold";
/// The tokens colours move with (the orb colours are not CSS).
const TOKENS: [&str; 8] = ["accent", "accent_text", "light", "hi", "deep", "base", "bg", "glass"];
/// White, black and the warning red.
const FIXED: [[u8; 3]; 3] = [[255, 255, 255], [0, 0, 0], [232, 115, 124]];
const CHANNEL_MAX: i32 = 255;
const HEX_RADIX: u32 = 16;

#[allow(clippy::expect_used)] // constant patterns, checked by the tests
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#([0-9a-fA-F]{6})(?![0-9a-fA-F])").expect("valid pattern"));
#[allow(clippy::expect_used)] // constant patterns, checked by the tests
static RGB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(rgba?)\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})").expect("valid pattern"));

type Palette = Vec<[i32; 3]>;

fn palette(theme: &Theme) -> Palette {
    TOKENS.iter().map(|name| theme.token(name).map_or([0; 3], |colour| colour.channels().map(i32::from))).collect()
}

fn shift(colour: [i32; 3], source: &Palette, target: &Palette) -> [i32; 3] {
    if FIXED.iter().any(|fixed| fixed.map(i32::from) == colour) {
        return colour;
    }
    let distance = |token: &[i32; 3]| -> i32 { token.iter().zip(colour).map(|(a, b)| (a - b) * (a - b)).sum() };
    // The first nearest token, as Python's min() picks it.
    let mut nearest = 0;
    for (index, token) in source.iter().enumerate() {
        if distance(token) < distance(&source[nearest]) {
            nearest = index;
        }
    }
    let mut moved = [0; 3];
    for channel in 0..3 {
        moved[channel] = (target[nearest][channel] + colour[channel] - source[nearest][channel]).clamp(0, CHANNEL_MAX);
    }
    moved
}

/// One colour (written in Rose Gold) in `theme`'s colours.
///
/// # Errors
/// Rose Gold's own theme file does not load (never for the built-in themes).
pub fn colour(rgb: [u8; 3], theme: &Theme) -> Result<[u8; 3], ThemeError> {
    if theme.key == SOURCE_THEME {
        return Ok(rgb);
    }
    let moved = shift(rgb.map(i32::from), &palette(&model::builtin(SOURCE_THEME)?), &palette(theme));
    Ok(moved.map(|c| u8::try_from(c).unwrap_or(u8::MAX)))
}

fn channel(captures: &Captures<'_, str>, group: usize) -> i32 {
    captures.get(group).and_then(|m| m.as_str().parse().ok()).unwrap_or(0)
}

/// `css` (written in Rose Gold) in `theme`'s colours; Rose Gold itself is returned unchanged.
///
/// # Errors
/// Rose Gold's own theme file does not load (never for the built-in themes).
pub fn recolour(css: &str, theme: &Theme) -> Result<String, ThemeError> {
    if theme.key == SOURCE_THEME {
        return Ok(css.to_owned());
    }
    let (source, target) = (palette(&model::builtin(SOURCE_THEME)?), palette(theme));
    let hexed = HEX.replace_all(css, |captures: &Captures<'_, str>| {
        let digits = captures.get(1).map_or("000000", |m| m.as_str());
        let part = |range: std::ops::Range<usize>| i32::from_str_radix(&digits[range], HEX_RADIX).unwrap_or(0);
        let [r, g, b] = shift([part(0..2), part(2..4), part(4..6)], &source, &target);
        format!("#{r:02x}{g:02x}{b:02x}")
    });
    let rgbed = RGB.replace_all(&hexed, |captures: &Captures<'_, str>| {
        let [r, g, b] = shift([channel(captures, 2), channel(captures, 3), channel(captures, 4)], &source, &target);
        let function = captures.get(1).map_or("rgb", |m| m.as_str());
        format!("{function}({r}, {g}, {b}")
    });
    Ok(rgbed.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(key: &str) -> Theme {
        model::builtin(key).unwrap()
    }

    #[test]
    fn rose_gold_is_left_as_written() {
        let css = "a { color: #b76e79; background: rgba(183, 110, 121, 0.5); }";
        assert_eq!(recolour(css, &theme("rose-gold")).unwrap(), css);
    }

    #[test]
    fn a_token_becomes_the_other_themes_token_and_fixed_colours_stay() {
        let slate = theme("slate");
        let accent = slate.accent.channels();
        let css = recolour("a { color: #B76E79; b: #ffffff; c: rgba(232, 115, 124, 1); }", &slate).unwrap();
        let expected = format!(
            "a {{ color: #{:02x}{:02x}{:02x}; b: #ffffff; c: rgba(232, 115, 124, 1); }}",
            accent[0], accent[1], accent[2]
        );
        assert_eq!(css, expected);
    }

    #[test]
    fn a_longer_hex_run_is_not_a_colour() {
        let slate = theme("slate");
        assert_eq!(recolour("#b76e7900", &slate).unwrap(), "#b76e7900");
    }
}
