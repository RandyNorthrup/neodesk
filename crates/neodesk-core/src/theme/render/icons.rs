// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Recolour the default (blue) folder icons of Papirus into the theme's accent.
//!
//! Papirus draws its default folders with three blues; the explicit colour variants (`folder-red-…`) and every
//! non-folder icon are left alone. The 16 px set uses CSS colour classes instead of fixed fills.

use crate::theme::model::{BLACK, Theme, ThemeError};
use crate::theme::pattern::{PY_SPACE, Pattern, compile, group, sub};

const PAPIRUS_FACE: &str = "#5294e2";
const PAPIRUS_SHADE: &str = "#4877b1";
const PAPIRUS_DEEP: &str = "#1d344f";
const SHADE_TOWARDS_BLACK: f64 = 0.22;
const DEEP_TOWARDS_BLACK: f64 = 0.68;
const COLOUR_VARIANTS: [&str; 25] = [
    "adwaita",
    "black",
    "blue",
    "bluegrey",
    "breeze",
    "brown",
    "carmine",
    "cyan",
    "darkcyan",
    "deeporange",
    "green",
    "grey",
    "indigo",
    "magenta",
    "nordic",
    "orange",
    "palebrown",
    "paleorange",
    "pink",
    "red",
    "teal",
    "violet",
    "white",
    "yaru",
    "yellow",
];
const SMALL_SIZES: [&str; 4] = ["16x16", "16x16@2x", "18x18", "18x18@2x"];
static CLASS_COLOUR: Pattern = Pattern::new(|| {
    compile(&format!(r"(\.ColorScheme-(Text|Highlight){PY_SPACE}*\{{{PY_SPACE}*color:{PY_SPACE}*)#[0-9a-fA-F]{{6}}"))
});

/// Whether an icon name is one of Papirus's explicit colour variants (kept as they are).
#[must_use]
pub fn is_colour_variant(stem: &str) -> bool {
    stem.split('-').skip(1).any(|part| COLOUR_VARIANTS.contains(&part))
}

/// The recoloured SVG, or None when the icon has nothing to recolour.
///
/// # Errors
/// Only an internal pattern failure.
pub fn recolour(svg: &str, size_dir: &str, theme: &Theme) -> Result<Option<String>, ThemeError> {
    let result = if SMALL_SIZES.contains(&size_dir) {
        sub(&CLASS_COLOUR, svg, |caps| {
            let colour = if group(caps, 2) == "Text" { theme.light } else { theme.accent };
            Ok(format!("{}{}", group(caps, 1), colour.hex()))
        })?
    } else {
        let lowered = svg
            .replace(&PAPIRUS_FACE.to_uppercase(), PAPIRUS_FACE)
            .replace(&PAPIRUS_SHADE.to_uppercase(), PAPIRUS_SHADE);
        if !lowered.contains(PAPIRUS_FACE) {
            return Ok(None);
        }
        lowered
            .replace(PAPIRUS_FACE, &theme.accent.hex())
            .replace(PAPIRUS_SHADE, &theme.accent.mix(BLACK, SHADE_TOWARDS_BLACK).hex())
            .replace(PAPIRUS_DEEP, &theme.accent.mix(BLACK, DEEP_TOWARDS_BLACK).hex())
    };
    Ok((result != svg).then_some(result))
}
