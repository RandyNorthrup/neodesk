// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! CSS for NeoDesk's own GTK 4 surfaces, from theme tokens.
//!
//! The glass panel opacities are not cosmetic: they are the lowest values at which every theme's body text and
//! accent text keep WCAG AA contrast (4.5:1) even over a pure white wallpaper (tested in this module and in
//! `tests/unit/test_theme_contrast.py`).

use crate::pyrepr;
use crate::theme::model::{BLACK, Rgb, Theme, WHITE, contrast};

/// (token, opacity) stops of the glass panel gradient, top to bottom, at the lowest allowed glass opacity.
/// Kept high-contrast (`0.94–0.96`) alongside compositor Kawase blur so menus, flyouts, and overlays never
/// let underlying window text bleed through into foreground labels.
pub const GLASS_STOPS: [(&str, f64); 3] = [("glass", 0.94), ("deep", 0.94), ("bg", 0.96)];
/// (token, opacity) stops of themed GTK 4 tooltips, matching the bar's tooltip glass palette (`#389`).
pub const TOOLTIP_STOPS: [(&str, f64); 3] = [("glass", 0.94), ("deep", 0.95), ("bg", 0.97)];
const TOOLTIP_BORDER_ALPHA: f64 = 0.36;
const TOOLTIP_RADIUS_PX: u32 = 10;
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
/// The red of error messages; on a panel it is [`error_text`].
pub const ERROR_RED: Rgb = Rgb { r: 232, g: 115, b: 124 };
const AA_TEXT: f64 = 4.5;
const ERROR_STEPS: u8 = 10;
const PERCENT: f64 = 100.0;

fn rgba(colour: Rgb, alpha: f64) -> String {
    format!("rgba({}, {})", colour.triplet(), pyrepr::format_g(alpha))
}

/// Pick the candidate foreground achieving the highest minimum WCAG contrast across `backdrops`.
fn best_contrast_fg(backdrops: &[Rgb], candidates: &[Rgb]) -> Rgb {
    candidates
        .iter()
        .copied()
        .max_by(|&a, &b| {
            let min_a = backdrops.iter().map(|&bg| contrast(a, bg)).fold(f64::INFINITY, f64::min);
            let min_b = backdrops.iter().map(|&bg| contrast(b, bg)).fold(f64::INFINITY, f64::min);
            min_a.total_cmp(&min_b)
        })
        .unwrap_or(WHITE)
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

/// CSS class attached to every first-party NeoDesk GTK 4 application window for unified compact
/// chrome (`32px` `HeaderBar`, compact window controls, theme-matched widgets & scrollbars — `H294`).
pub const APP_CHROME_CLASS: &str = "neodesk-app";

/// What a panel with these gradient stops looks like over a white, a black and a gray wallpaper.
fn surfaces(theme: &Theme, stops: &[(&str, f64)]) -> Vec<Rgb> {
    let gray = Rgb { r: 128, g: 128, b: 128 };
    let over = |base: Rgb, alpha: f64| [WHITE, BLACK, gray].map(|wallpaper| base.over(wallpaper, alpha));
    stops.iter().flat_map(|(stop, alpha)| over(theme.token(stop).unwrap_or(theme.deep), *alpha)).collect()
}

/// The color of an error message on `theme`'s glass: [`ERROR_RED`] with as much of the theme's strongest text color
/// as it takes to be readable over any wallpaper.
#[must_use]
pub fn error_text(theme: &Theme) -> Rgb {
    let panel = surfaces(theme, &GLASS_STOPS);
    (0..ERROR_STEPS)
        .map(|step| ERROR_RED.mix(theme.hi, f64::from(step) / f64::from(ERROR_STEPS)))
        .find(|red| panel.iter().all(|surface| contrast(*red, *surface) >= AA_TEXT))
        .unwrap_or(theme.hi)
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
.neodesk-glass dropdown > button row:hover {{ background: transparent; }}  /* the text in a drop-down's button is a row */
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
.neodesk-glass levelbar trough {{ border-radius: 5px; }}  /* as GTK's blocks inside it */
.neodesk-glass levelbar block.empty {{ background: transparent; border-color: transparent; }}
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

/// Top-level GTK 4 tooltip stylesheet for `theme`, matching the bar's themed tooltip look (`#389`).
///
/// GTK 4 renders tooltips inside a separate top-level `GtkTooltipWindow` (`tooltip.background.csd`), outside
/// `window.neodesk-app`, so these rules are intentionally top-level and can be embedded both in
/// [`render_app_chrome`] and in apps that supply their own window CSS (Settings, Terminal, Greeter, Installer).
#[must_use]
pub fn render_tooltip_css(theme: &Theme) -> String {
    let tooltip_top = rgba(theme.glass, TOOLTIP_STOPS[0].1);
    let tooltip_mid = rgba(theme.deep, TOOLTIP_STOPS[1].1);
    let tooltip_bot = rgba(theme.bg, TOOLTIP_STOPS[2].1);
    let tooltip_border = rgba(theme.light, TOOLTIP_BORDER_ALPHA);
    let background = theme.deep.hex();
    let foreground = best_contrast_fg(&surfaces(theme, &TOOLTIP_STOPS), &[theme.light, theme.hi, BLACK, WHITE]).hex();
    format!(
        r"/* Tooltips (top-level GtkTooltipWindow, outside window.neodesk-app — #389) */
tooltip,
tooltip.background,
tooltip.background.csd {{
  background-color: {background};
  background-image: linear-gradient({GLASS_ANGLE_DEG}deg, {tooltip_top} 0%, {tooltip_mid} 45%, {tooltip_bot} 100%);
  color: {foreground};
  border: 1px solid {tooltip_border};
  border-radius: {TOOLTIP_RADIUS_PX}px;
  padding: 6px 10px;
  box-shadow: 0 4px 14px rgba(0, 0, 0, 0.35);
  text-shadow: none;
}}
tooltip > box,
tooltip label {{
  background: transparent;
  color: {foreground};
  text-shadow: none;
}}
"
    )
}

/// Unified first-party NeoDesk GTK 4 application chrome (`window.neodesk-app`), generated directly
/// from `theme` tokens so every standalone app and shell tool shares one sleek `32px` compact
/// titlebar, compact window controls, and theme-matched native controls (zero Adwaita blue bleed).
#[must_use]
#[allow(clippy::too_many_lines)] // single cohesive theme stylesheet for first-party apps
pub fn render_app_chrome(theme: &Theme) -> String {
    let variables = theme
        .tokens()
        .iter()
        .map(|(name, colour)| format!("  --neodesk-{}: {};", name.replace('_', "-"), colour.hex()))
        .collect::<Vec<_>>()
        .join("\n");
    let (bg, base, deep, light, hi, accent, accent_text) = (
        theme.bg.hex(),
        theme.base.hex(),
        theme.deep.hex(),
        theme.light.hex(),
        theme.hi.hex(),
        theme.accent.hex(),
        theme.accent_text.hex(),
    );
    let accent_24 = rgba(theme.accent, 0.24);
    let accent_30 = rgba(theme.accent, 0.30);
    let accent_36 = rgba(theme.accent, 0.36);
    let accent_42 = rgba(theme.accent, 0.42);
    let accent_55 = rgba(theme.accent, 0.55);
    let accent_70 = rgba(theme.accent, 0.70);
    let light_08 = rgba(theme.light, 0.08);
    let light_12 = rgba(theme.light, 0.12);
    let light_18 = rgba(theme.light, 0.18);
    let light_20 = rgba(theme.light, 0.20);
    let light_28 = rgba(theme.light, 0.28);
    let light_32 = rgba(theme.light, 0.32);
    let light_44 = rgba(theme.light, 0.44);
    let light_75 = rgba(theme.light, 0.75);
    let field = rgba(theme.base, FIELD_ALPHA);
    let popover = rgba(theme.deep, POPOVER_ALPHA);
    let checked_text = best_contrast_fg(&[theme.accent], &[theme.bg, theme.hi, BLACK, WHITE]).hex();
    let flat_surface = theme.accent.over(theme.bg, 0.24);
    let flat_hover_surface = theme.accent.over(theme.bg, 0.36);
    let flat_checked_text =
        best_contrast_fg(&[flat_surface, flat_hover_surface], &[theme.hi, theme.light, theme.bg, WHITE, BLACK]).hex();
    let destructive_surface = Rgb { r: 232, g: 115, b: 124 }.over(theme.bg, 0.22);
    let destructive_text = best_contrast_fg(
        &[destructive_surface],
        &[Rgb { r: 255, g: 214, b: 214 }, theme.hi, Rgb { r: 120, g: 16, b: 24 }, BLACK, WHITE],
    )
    .hex();
    let tooltip_css = render_tooltip_css(theme);
    let name = &theme.name;
    format!(
        r"/* NeoDesk Unified First-Party App Chrome — {name} */
window.{APP_CHROME_CLASS} {{
{variables}
  --nd-ok: #76e09e;
  --nd-warn: #f0c274;
  --nd-danger: #e8737c;
  background: {bg};
  color: {light};
}}

/* 1. Sleek unified 32px HeaderBar / Titlebar (matches Terminal gold standard) */
window.{APP_CHROME_CLASS} headerbar {{
  background: linear-gradient(180deg, {deep} 0%, {bg} 100%);
  color: {light};
  border-bottom: 1px solid {accent_24};
  box-shadow: none;
  min-height: 32px;
  padding: 0 6px;
}}
window.{APP_CHROME_CLASS} headerbar:backdrop {{
  background: {bg};
  color: {light_75};
}}
window.{APP_CHROME_CLASS} headerbar .title,
window.{APP_CHROME_CLASS} headerbar label.title {{
  font-size: 11.5px;
  font-weight: 600;
  color: {hi};
}}
window.{APP_CHROME_CLASS} headerbar button,
window.{APP_CHROME_CLASS} headerbar button.toggle,
window.{APP_CHROME_CLASS} headerbar menubutton > button,
window.{APP_CHROME_CLASS} headerbar dropdown > button {{
  background: transparent;
  color: {light};
  border: 1px solid transparent;
  border-radius: 6px;
  box-shadow: none;
  min-height: 24px;
  min-width: 24px;
  padding: 0 6px;
  margin: 2px 0;
}}
window.{APP_CHROME_CLASS} headerbar button:hover,
window.{APP_CHROME_CLASS} headerbar button.toggle:hover,
window.{APP_CHROME_CLASS} headerbar menubutton > button:hover,
window.{APP_CHROME_CLASS} headerbar dropdown > button:hover {{
  background: {light_12};
  color: {hi};
}}
window.{APP_CHROME_CLASS} headerbar button.toggle:checked,
window.{APP_CHROME_CLASS} headerbar button:checked {{
  background: {accent_36};
  border-color: {accent_55};
  color: {flat_checked_text};
}}

/* Compact CSD window buttons matching Terminal's slim controls */
window.{APP_CHROME_CLASS} headerbar windowcontrols {{
  border-spacing: 2px;
  margin: 0;
  padding: 0;
}}
window.{APP_CHROME_CLASS} headerbar windowcontrols > button {{
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  margin: 0 1px;
  border-radius: 5px;
  background: transparent;
  border: none;
  box-shadow: none;
  color: {light_75};
}}
window.{APP_CHROME_CLASS} headerbar windowcontrols > button:hover {{
  background: {light_18};
  color: {hi};
}}
window.{APP_CHROME_CLASS} headerbar windowcontrols > button.close:hover {{
  background: rgba(232, 115, 124, 0.36);
  color: #ffffff;
}}

/* 2. Theme-matched Buttons */
window.{APP_CHROME_CLASS} button,
window.{APP_CHROME_CLASS} button.toggle {{
  background: {light_08};
  color: {light};
  border: 1px solid {light_18};
  border-radius: 8px;
  box-shadow: none;
  text-shadow: none;
  min-height: 28px;
  padding: 3px 10px;
}}
window.{APP_CHROME_CLASS} button:hover,
window.{APP_CHROME_CLASS} button.toggle:hover {{
  background: {accent_24};
  border-color: {light_32};
  color: {hi};
}}
window.{APP_CHROME_CLASS} button:checked,
window.{APP_CHROME_CLASS} button.toggle:checked,
window.{APP_CHROME_CLASS} button.suggested-action {{
  background: {accent};
  border-color: {accent};
  color: {checked_text};
  font-weight: 700;
}}
window.{APP_CHROME_CLASS} button.flat,
window.{APP_CHROME_CLASS} button.toggle.flat {{
  background: transparent;
  border-color: transparent;
}}
window.{APP_CHROME_CLASS} button.flat:hover,
window.{APP_CHROME_CLASS} button.toggle.flat:hover {{
  background: {light_12};
}}
window.{APP_CHROME_CLASS} button.flat:checked,
window.{APP_CHROME_CLASS} button.toggle.flat:checked {{
  background: {accent_24};
  border-color: {accent_55};
  color: {flat_checked_text};
  font-weight: 700;
}}
window.{APP_CHROME_CLASS} button.flat:checked:hover,
window.{APP_CHROME_CLASS} button.toggle.flat:checked:hover {{
  background: {accent_36};
  border-color: {accent_70};
  color: {flat_checked_text};
}}
window.{APP_CHROME_CLASS} button.destructive-action {{
  background: rgba(232, 115, 124, 0.22);
  border-color: rgba(232, 115, 124, 0.45);
  color: {destructive_text};
}}
window.{APP_CHROME_CLASS} button:disabled,
window.{APP_CHROME_CLASS} button.toggle:disabled {{ opacity: 0.45; }}
window.{APP_CHROME_CLASS} .question-title {{
  color: {hi};
  font-size: 15px;
  font-weight: 700;
}}

/* 3. Switches (theme accent, zero Adwaita blue) */
window.{APP_CHROME_CLASS} switch {{
  background: {light_20};
  border: none;
  border-radius: 999px;
  box-shadow: none;
  min-width: 40px;
  min-height: 22px;
}}
window.{APP_CHROME_CLASS} switch:checked {{
  background: {accent};
}}
window.{APP_CHROME_CLASS} switch > slider {{
  background: {hi};
  border: none;
  border-radius: 999px;
  min-width: 18px;
  min-height: 18px;
  box-shadow: none;
}}

/* 4. CheckButtons & Radios */
window.{APP_CHROME_CLASS} checkbutton {{ color: {light}; }}
window.{APP_CHROME_CLASS} checkbutton > check,
window.{APP_CHROME_CLASS} checkbutton > radio {{
  background: {field};
  border: 1px solid {accent_55};
  border-radius: 5px;
  box-shadow: none;
  background-image: none;
}}
window.{APP_CHROME_CLASS} checkbutton:checked > check,
window.{APP_CHROME_CLASS} checkbutton:checked > radio {{
  background: {accent};
  border-color: {accent};
  color: {bg};
  background-image: none;
}}

/* 5. DropDowns & Popovers */
window.{APP_CHROME_CLASS} dropdown > button {{
  background: {field};
  color: {light};
  border: 1px solid {accent_42};
  border-radius: 8px;
  min-height: 28px;
  padding: 2px 8px;
  box-shadow: none;
}}
window.{APP_CHROME_CLASS} dropdown > button:hover {{ border-color: {light}; color: {hi}; }}
window.{APP_CHROME_CLASS} popover > contents,
window.{APP_CHROME_CLASS} popover > arrow {{
  background: {popover};
  color: {light};
  border: 1px solid {accent_42};
  border-radius: 10px;
  box-shadow: 0 12px 32px rgba(0, 0, 0, 0.50);
}}
window.{APP_CHROME_CLASS} popover listview,
window.{APP_CHROME_CLASS} dropdown popover listview {{
  background: transparent;
  color: {light};
}}
window.{APP_CHROME_CLASS} popover listview > row,
window.{APP_CHROME_CLASS} popover modelbutton {{
  border-radius: 6px;
  padding: 4px 8px;
  color: {light};
}}
window.{APP_CHROME_CLASS} popover listview > row:hover,
window.{APP_CHROME_CLASS} popover listview > row:selected,
window.{APP_CHROME_CLASS} popover modelbutton:hover {{
  background: {accent_30};
  color: {hi};
}}

/* 6. Entries, SearchEntries, PasswordEntries, SpinButtons */
window.{APP_CHROME_CLASS} entry,
window.{APP_CHROME_CLASS} entry.search,
window.{APP_CHROME_CLASS} entry.password,
window.{APP_CHROME_CLASS} spinbutton {{
  background: {field};
  color: {hi};
  border: 1px solid {accent_42};
  border-radius: 8px;
  min-height: 28px;
  caret-color: {accent};
  box-shadow: none;
}}
window.{APP_CHROME_CLASS} entry:focus-within,
window.{APP_CHROME_CLASS} entry.search:focus-within,
window.{APP_CHROME_CLASS} entry.password:focus-within,
window.{APP_CHROME_CLASS} spinbutton:focus-within {{
  border-color: {accent};
  outline: 1px solid {accent_42};
  outline-offset: 0;
}}
window.{APP_CHROME_CLASS} entry image,
window.{APP_CHROME_CLASS} entry.search image,
window.{APP_CHROME_CLASS} entry.password image {{ color: {accent_text}; }}

/* 7. Scales, ProgressBars, LevelBars, Scrollbars, Selection & Focus Rings */
window.{APP_CHROME_CLASS} scale trough,
window.{APP_CHROME_CLASS} progressbar trough,
window.{APP_CHROME_CLASS} levelbar trough {{
  background: {light_18};
  border: none;
  border-radius: 999px;
  min-height: 5px;
}}
window.{APP_CHROME_CLASS} scale highlight,
window.{APP_CHROME_CLASS} progressbar progress,
window.{APP_CHROME_CLASS} levelbar block.filled {{
  background: {accent};
  border-color: {accent};
  border-radius: 999px;
}}
window.{APP_CHROME_CLASS} scale slider {{
  background: {hi};
  border-color: transparent;
  box-shadow: none;
}}
window.{APP_CHROME_CLASS} scrolledwindow,
window.{APP_CHROME_CLASS} viewport {{ background: transparent; }}
window.{APP_CHROME_CLASS} scrollbar {{ background: transparent; }}
window.{APP_CHROME_CLASS} scrollbar slider {{
  background: {light_28};
  border-radius: 999px;
  min-width: 6px;
  min-height: 6px;
}}
window.{APP_CHROME_CLASS} scrollbar slider:hover {{ background: {light_44}; }}
window.{APP_CHROME_CLASS} separator {{ background: {light_18}; }}
window.{APP_CHROME_CLASS} selection {{ background: {accent_42}; color: {hi}; }}
/* GTK sets :focus-visible on what has the keyboard and on every box it is in; :focus is that control alone. A text
   field shows its focus on its own border (6.), a text page with its caret. */
window.{APP_CHROME_CLASS} button:focus:focus-visible,
window.{APP_CHROME_CLASS} switch:focus:focus-visible,
window.{APP_CHROME_CLASS} checkbutton:focus:focus-visible,
window.{APP_CHROME_CLASS} scale:focus:focus-visible,
window.{APP_CHROME_CLASS} tab:focus:focus-visible,
window.{APP_CHROME_CLASS} label:focus:focus-visible,
window.{APP_CHROME_CLASS} expander-widget:focus:focus-visible > box > title,
window.{APP_CHROME_CLASS} row:focus:focus-visible,
window.{APP_CHROME_CLASS} flowboxchild:focus:focus-visible,
window.{APP_CHROME_CLASS} gridview > child:focus:focus-visible {{
  outline: 2px solid {accent_70};
  outline-offset: 1px;
}}
window.{APP_CHROME_CLASS} expander-widget:focus:focus-visible {{ outline: none; }}
/* A list cuts off what its rows and tiles draw outside of themselves. */
window.{APP_CHROME_CLASS} row:focus:focus-visible,
window.{APP_CHROME_CLASS} flowboxchild:focus:focus-visible,
window.{APP_CHROME_CLASS} gridview > child:focus:focus-visible {{ outline-offset: -2px; }}
window.{APP_CHROME_CLASS} .nd-surface {{ background: {base}; border: 1px solid {light_18}; border-radius: 12px; }}

{tooltip_css}"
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

    #[test]
    fn app_chrome_renders_compact_headerbar_and_theme_matched_controls() {
        let slate = model::builtin("slate").expect("slate theme");
        let css = render_app_chrome(&slate);
        assert!(css.contains("window.neodesk-app headerbar"), "missing compact headerbar selector");
        assert!(css.contains("min-height: 32px;"), "headerbar must be compact 32px");
        assert!(css.contains("windowcontrols > button"), "missing compact window controls");
        assert!(css.contains("switch:checked"), "missing themed switch rule");
        assert!(css.contains("dropdown popover listview"), "missing themed dropdown popover rule");
        assert!(css.contains("button.toggle"), "must use real GTK 4 button.toggle selector");
        assert!(css.contains("entry.search"), "must use real GTK 4 entry.search selector");
        assert!(css.contains("entry.password"), "must use real GTK 4 entry.password selector");
        assert!(css.contains("button.flat:checked"), "must explicitly style flat:checked contrast");
        assert!(!css.contains("togglebutton"), "togglebutton is not a GTK 4 CSS node name");
        assert!(!css.contains("searchentry"), "searchentry is not a GTK 4 CSS node name");
        assert!(!css.contains("passwordentry"), "passwordentry is not a GTK 4 CSS node name");
        assert!(css.contains(&slate.accent.hex()), "must use active theme accent");
        assert!(!css.contains("#b76e79"), "slate chrome must not leak Rose Gold hex");

        let glass = render_default(&slate);
        assert!(glass.contains(".neodesk-glass"), "glass CSS must remain intact for conformance");
        assert!(!glass.contains("searchentry"), "glass CSS must not contain non-GTK4 searchentry");
        assert!(!glass.contains("passwordentry"), "glass CSS must not contain non-GTK4 passwordentry");
    }

    #[test]
    fn the_focus_frame_is_only_around_the_control_with_the_keyboard() {
        let css = render_app_chrome(&model::builtin("sand").expect("sand theme"));
        let framed: Vec<&str> =
            css.lines().filter(|l| l.starts_with("window.") && l.contains(":focus-visible")).collect();
        assert!(framed.iter().any(|l| l.contains(" button:")), "buttons show the keyboard's place: {framed:?}");
        for line in framed {
            assert!(line.contains(":focus:focus-visible"), "also matches every box around the control: {line}");
        }
    }

    #[test]
    fn flat_checked_and_checked_buttons_meet_aa_contrast_on_dark_and_light_themes() {
        let mut themes = model::all_builtin().unwrap_or_default();
        let orb = themes.first().map_or([WHITE; 4], |t| t.orb);
        // Add a synthetic light theme to guarantee legibility on both dark and light palettes.
        themes.push(Theme {
            key: "daylight".to_owned(),
            name: "Daylight".to_owned(),
            accent: Rgb { r: 42, g: 98, b: 168 },
            accent_text: Rgb { r: 28, g: 76, b: 140 },
            light: Rgb { r: 28, g: 34, b: 44 },
            hi: Rgb { r: 10, g: 14, b: 22 },
            deep: Rgb { r: 234, g: 238, b: 245 },
            base: Rgb { r: 244, g: 247, b: 252 },
            bg: Rgb { r: 248, g: 250, b: 253 },
            glass: Rgb { r: 242, g: 246, b: 252 },
            orb,
        });
        for theme in &themes {
            let flat_surface = theme.accent.over(theme.bg, 0.24);
            let flat_hover_surface = theme.accent.over(theme.bg, 0.36);
            let flat_text =
                best_contrast_fg(&[flat_surface, flat_hover_surface], &[theme.hi, theme.light, theme.bg, WHITE, BLACK]);
            assert!(
                contrast(flat_text, flat_surface) >= AA_TEXT,
                "{}: flat:checked fg contrast {:.2} < {AA_TEXT}",
                theme.key,
                contrast(flat_text, flat_surface)
            );
            assert!(
                contrast(flat_text, flat_hover_surface) >= AA_TEXT,
                "{}: flat:checked:hover fg contrast {:.2} < {AA_TEXT}",
                theme.key,
                contrast(flat_text, flat_hover_surface)
            );

            let checked_text = best_contrast_fg(&[theme.accent], &[theme.bg, theme.hi, BLACK, WHITE]);
            assert!(
                contrast(checked_text, theme.accent) >= AA_TEXT,
                "{}: button:checked fg contrast {:.2} < {AA_TEXT}",
                theme.key,
                contrast(checked_text, theme.accent)
            );

            let css = render_app_chrome(theme);
            let flat_rule = format!(
                "window.{APP_CHROME_CLASS} button.flat:checked,\nwindow.{APP_CHROME_CLASS} button.toggle.flat:checked {{"
            );
            let pos = css.find(&flat_rule).expect("flat:checked rule present");
            let block = &css[pos..css.len().min(pos + 240)];
            assert!(block.contains(&format!("color: {};", flat_text.hex())), "{}: flat:checked missing fg", theme.key);
        }
    }

    #[test]
    fn error_messages_are_red_and_readable_on_the_glass_of_every_theme() {
        for theme in every_theme() {
            let red = error_text(&theme);
            assert!(red.r > red.g && red.r > red.b, "{}: {} is not red", theme.key, red.hex());
            for surface in surfaces(&theme, &GLASS_STOPS) {
                let ratio = contrast(red, surface);
                assert!(ratio >= AA_TEXT, "{}: {} on {}: {ratio:.2}", theme.key, red.hex(), surface.hex());
            }
        }
    }

    /// The built-in themes and a light one.
    fn every_theme() -> Vec<Theme> {
        let mut themes = model::all_builtin().unwrap_or_default();
        assert!(!themes.is_empty(), "expected builtin themes");
        let orb = themes.first().map_or([WHITE; 4], |t| t.orb);
        themes.push(Theme {
            key: "daylight".to_owned(),
            name: "Daylight".to_owned(),
            accent: Rgb { r: 42, g: 98, b: 168 },
            accent_text: Rgb { r: 28, g: 76, b: 140 },
            light: Rgb { r: 28, g: 34, b: 44 },
            hi: Rgb { r: 10, g: 14, b: 22 },
            deep: Rgb { r: 234, g: 238, b: 245 },
            base: Rgb { r: 244, g: 247, b: 252 },
            bg: Rgb { r: 248, g: 250, b: 253 },
            glass: Rgb { r: 242, g: 246, b: 252 },
            orb,
        });
        themes
    }

    #[test]
    fn tooltips_use_top_level_theme_rules_and_meet_aa_contrast_in_every_theme() {
        for theme in &every_theme() {
            let surfaces = surfaces(theme, &TOOLTIP_STOPS);
            let fg = best_contrast_fg(&surfaces, &[theme.light, theme.hi, BLACK, WHITE]);
            for surface in &surfaces {
                assert!(
                    contrast(fg, *surface) >= AA_TEXT,
                    "{}: tooltip contrast {:.2} < {AA_TEXT}",
                    theme.key,
                    contrast(fg, *surface)
                );
            }

            let css = render_app_chrome(theme);
            let tooltip_pos = css
                .find("\ntooltip,\ntooltip.background,\ntooltip.background.csd {")
                .unwrap_or_else(|| panic!("{}: top-level tooltip selector missing from render_app_chrome", theme.key));
            let block = &css[tooltip_pos..];
            assert!(
                !block.contains("window.neodesk-app tooltip"),
                "{}: tooltip must not be scoped under window.neodesk-app",
                theme.key
            );
            assert!(block.contains(&format!("background-color: {};", theme.deep.hex())), "{}: tooltip bg", theme.key);
            assert!(block.contains(&format!("color: {};", fg.hex())), "{}: tooltip fg", theme.key);
            assert!(block.contains(&rgba(theme.light, TOOLTIP_BORDER_ALPHA)), "{}: tooltip border", theme.key);
            assert!(block.contains(&format!("border-radius: {TOOLTIP_RADIUS_PX}px;")), "{}: tooltip radius", theme.key);
        }
    }
}
