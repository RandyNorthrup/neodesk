// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! CSS for NeoDesk's own GTK 4 surfaces, from theme tokens.
//!
//! The glass panel opacities are not cosmetic: they are the lowest values at which every theme's body text and
//! accent text keep WCAG AA contrast (4.5:1) even over a pure white wallpaper (tested in this module and in
//! `tests/unit/test_theme_contrast.py`).

use crate::pyrepr;
use crate::theme::model::{Rgb, Theme, WHITE};

/// (token, opacity) stops of the glass panel gradient, top to bottom, at the lowest allowed glass opacity.
/// Kept high-contrast (`0.94–0.96`) alongside compositor Kawase blur so menus, flyouts, and overlays never
/// let underlying window text bleed through into foreground labels.
pub const GLASS_STOPS: [(&str, f64); 3] = [("glass", 0.94), ("deep", 0.94), ("bg", 0.96)];
const OPACITY_SLIDER_MIN: f64 = 0.88;
/// The default backdrop blur.
pub const DEFAULT_BLUR_PX: u32 = 22;
/// The default sheet corner radius.
pub const DEFAULT_RADIUS_PX: u32 = 24;
const GLASS_ANGLE_DEG: u32 = 170;
const RIM_ALPHA: f64 = 0.32;
const FIELD_ALPHA: f64 = 0.94;
const FOCUS_RING: Rgb = WHITE;
const FOCUS_ALPHA: f64 = 0.6; // a focused field's outline
const SELECTION_ALPHA: f64 = 0.45; // selected text in fields
const HOVER_ALPHA: f64 = 0.08; // a list row under the pointer
const SELECTED_ALPHA: f64 = 0.30; // the selected row, a pressed or toggled button (accent)
const CONTROL_ALPHA: f64 = 0.11; // a button's fill (body-text colour)
const CONTROL_HOVER_ALPHA: f64 = 0.18;
const CONTROL_RIM_ALPHA: f64 = 0.22; // a button's or field's edge
const TRACK_ALPHA: f64 = 0.20; // an off switch, a slider's or meter's empty track
const POPOVER_ALPHA: f64 = 0.99; // menus float over anything, so they are nearly opaque
const STOP_DIGITS: usize = 3;
const PERCENT: f64 = 100.0;

fn rgba(colour: Rgb, alpha: f64) -> String {
    format!("rgba({}, {})", colour.triplet(), pyrepr::format_g(alpha))
}

/// The gradient stops at glass `opacity`: maps the configured `0.88..=1.0` range smoothly onto
/// `[GLASS_STOPS..=1.0]` so every panel stays crisp and legible over dense text while still honouring
/// higher opacity preferences up to 1.0 (completely solid).
#[must_use]
pub fn stops_for(opacity: f64) -> [(&'static str, f64); 3] {
    let t = ((opacity - OPACITY_SLIDER_MIN) / (1.0 - OPACITY_SLIDER_MIN)).clamp(0.0, 1.0);
    GLASS_STOPS.map(|(name, base)| {
        let alpha = base + (1.0 - base) * t;
        (name, pyrepr::round_digits(alpha, STOP_DIGITS).min(1.0))
    })
}

/// The stylesheet: theme colours as CSS custom properties plus the shared glass classes.
#[must_use]
#[allow(clippy::too_many_lines)] // one stylesheet, kept in one piece as in the reference
pub fn render(theme: &Theme, opacity: f64, blur_px: u32, radius_px: u32) -> String {
    let glass = stops_for(opacity);
    let last = f64::from(u32::try_from(glass.len() - 1).unwrap_or(1));
    let stops = glass
        .iter()
        .zip(0u32..)
        .map(|((name, alpha), i)| {
            let colour = theme.token(name).unwrap_or(theme.glass);
            format!("{} {}%", rgba(colour, *alpha), (f64::from(i) * PERCENT / last).round_ties_even())
        })
        .collect::<Vec<_>>()
        .join(", ");
    let blur = if blur_px == 0 { String::new() } else { format!("\n  backdrop-filter: blur({blur_px}px);") };
    let variables = theme
        .tokens()
        .iter()
        .map(|(name, colour)| format!("  --neodesk-{}: {};", name.replace('_', "-"), colour.hex()))
        .collect::<Vec<_>>()
        .join("\n");
    let (light, hi, accent, base, deep, bg) =
        (theme.light.hex(), theme.hi.hex(), theme.accent.hex(), theme.base, theme.deep, theme.bg.hex());
    let accent_text = theme.accent_text.hex();
    let rim = rgba(theme.light, RIM_ALPHA);
    let field = rgba(base, FIELD_ALPHA);
    let focus = FOCUS_RING.hex();
    let hover = rgba(theme.light, HOVER_ALPHA);
    let selected = rgba(theme.accent, SELECTED_ALPHA);
    let control = rgba(theme.light, CONTROL_ALPHA);
    let control_rim = rgba(theme.light, CONTROL_RIM_ALPHA);
    let control_hover = rgba(theme.light, CONTROL_HOVER_ALPHA);
    let popover = rgba(deep, POPOVER_ALPHA);
    let track = rgba(theme.light, TRACK_ALPHA);
    let focus_outline = rgba(theme.accent, FOCUS_ALPHA);
    let selection = rgba(theme.accent, SELECTION_ALPHA);
    let name = &theme.name;
    format!(
        r"/* NeoDesk — {name} */
window {{
{variables}
}}

.neodesk-glass {{
  background: linear-gradient({GLASS_ANGLE_DEG}deg, {stops});{blur}
  border: 1px solid {rim};
  color: {light};
}}

.neodesk-glass .heading {{ color: {hi}; font-weight: bold; }}
.neodesk-glass .accent-text {{ color: {accent_text}; }}
.neodesk-sheet {{ border-radius: {radius_px}px; }}
.neodesk-field {{ background: {field}; color: {hi}; }}
/* The keyboard focus ring, on the controls one tabs between only. On every widget (`*`) it also outlined
   containers, flickering around the whole sheet as GTK redrew the text caret, and a text field shows its focus
   with the caret anyway. */
.neodesk-glass button:focus-visible, .neodesk-glass switch:focus-visible, .neodesk-glass check:focus-visible,
.neodesk-glass radio:focus-visible, .neodesk-glass scale:focus-visible {{
  outline: 2px solid {focus}; outline-offset: 2px;
}}

/* GTK's built-in style paints its own greys and blue on every control; on NeoDesk's glass the controls are tints
   of the theme instead, so nothing reads as a grey block. */
.neodesk-glass list, .neodesk-glass listview, .neodesk-glass gridview, .neodesk-glass scrolledwindow,
.neodesk-glass viewport {{ background: transparent; color: inherit; }}
.neodesk-glass row {{ background: transparent; }}
.neodesk-glass row:hover {{ background: {hover}; }}
.neodesk-glass row:selected {{ background: {selected}; color: {hi}; }}
.neodesk-glass button {{
  background: {control}; border: 1px solid {control_rim};
  color: {light}; box-shadow: none; text-shadow: none;
}}
.neodesk-glass button:hover {{ background: {control_hover}; }}
.neodesk-glass button:active, .neodesk-glass button:checked {{ background: {selected}; }}
.neodesk-glass button:disabled {{ opacity: 0.5; }}
.neodesk-glass entry, .neodesk-glass spinbutton {{
  background: {field}; border: 1px solid {control_rim};
  color: {hi}; box-shadow: none;
}}
.neodesk-glass entry image {{ color: {light}; }}
.neodesk-glass popover > contents, .neodesk-glass popover > arrow {{
  background: {popover}; border: 1px solid {rim};
  color: {light}; box-shadow: none;
}}
.neodesk-glass popover modelbutton:hover, .neodesk-glass popover row:hover {{
  background: {control_hover};
}}
.neodesk-glass switch {{ background: {track}; border-color: transparent; }}
.neodesk-glass switch slider {{ background: {hi}; border-color: transparent; box-shadow: none; }}
.neodesk-glass scale trough, .neodesk-glass progressbar trough, .neodesk-glass levelbar trough {{
  background: {track}; border-color: transparent;
}}
.neodesk-glass levelbar block.empty {{ background: transparent; }}
.neodesk-glass scale slider {{  /* GTK sizes the track from the knob: keep its border, only hide it */
  background: {hi}; border-color: transparent; box-shadow: none;
}}
.neodesk-glass separator {{ background: {control_rim}; }}

/* GTK's built-in style hard-codes its blue for active controls; on NeoDesk's glass they take the theme accent. */
.neodesk-glass switch:checked {{ background-color: {accent}; border-color: {accent}; }}
.neodesk-glass scale highlight, .neodesk-glass progressbar progress, .neodesk-glass levelbar block.filled {{
  background-color: {accent}; border-color: {accent};
}}
.neodesk-glass check:checked, .neodesk-glass radio:checked {{
  background-color: {accent}; border-color: {accent}; color: {bg};
  background-image: none;  /* GTK paints its checked boxes with a gradient image over the colour */
}}
.neodesk-glass entry:focus-within {{ outline-color: {focus_outline}; }}
.neodesk-glass selection {{ background-color: {selection}; color: {hi}; }}
"
    )
}

/// The stylesheet at the defaults (lowest glass opacity, default blur and radius).
#[must_use]
pub fn render_default(theme: &Theme) -> String {
    render(theme, GLASS_STOPS[0].1, DEFAULT_BLUR_PX, DEFAULT_RADIUS_PX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::model::{self, BLACK, contrast};

    const AA_TEXT: f64 = 4.5;

    #[test]
    fn text_meets_aa_on_every_glass_stop_over_any_wallpaper() {
        let backdrops = [WHITE, BLACK, Rgb { r: 128, g: 128, b: 128 }];
        for theme in model::all_builtin().unwrap_or_default() {
            for text in [theme.light, theme.accent_text, theme.hi] {
                for (stop, alpha) in GLASS_STOPS {
                    for backdrop in backdrops {
                        let panel = theme.token(stop).unwrap_or(BLACK).over(backdrop, alpha);
                        assert!(contrast(text, panel) >= AA_TEXT, "{} {stop} over {backdrop:?}", theme.key);
                    }
                }
            }
        }
        let rose = model::builtin("rose-gold").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(contrast(rose.light, rose.glass.over(WHITE, 0.70)) < AA_TEXT, "the check catches a thin panel");
    }

    #[test]
    fn raising_the_opacity_keeps_every_stop_at_or_above_the_minimum() {
        let mut prev = 0.0;
        for opacity in [0.88, 0.93, 1.0] {
            let stops = stops_for(opacity);
            assert!(stops[0].1 >= prev, "stops must be monotonic with opacity");
            prev = stops[0].1;
            assert!(stops.iter().zip(GLASS_STOPS).all(|((_, a), (_, b))| *a >= b && *a <= 1.0));
        }
        assert!((stops_for(1.0)[0].1 - 1.0).abs() < 1e-9);
    }
}
