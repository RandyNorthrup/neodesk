// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Theme tokens and the colour arithmetic every renderer shares.
//!
//! A theme is a small TOML file (the built-in ones are `src/theme/builtin/*.toml` in this crate, read at build time) with
//! eight named colours and four orb colours. Renderers only ever see a validated [`Theme`]; nothing else in NeoDesk
//! hard-codes a palette.

use std::fmt;

use crate::{config, pyrepr};

/// The named colours in their documented order (the first name wins when two tokens share a value).
pub const TOKEN_NAMES: [&str; 8] = ["accent", "accent_text", "light", "hi", "deep", "base", "bg", "glass"];
/// How many orb colours a theme has.
pub const ORB_COUNT: usize = 4;
const CHANNEL_MAX: u8 = 255;
// WCAG 2.x relative luminance constants.
const LINEAR_THRESHOLD: f64 = 0.04045;
const LINEAR_SCALE: f64 = 12.92;
const GAMMA_OFFSET: f64 = 0.055;
const GAMMA_SCALE: f64 = 1.055;
const GAMMA: f64 = 2.4;
const LUMA: [f64; 3] = [0.2126, 0.7152, 0.0722];
const CONTRAST_OFFSET: f64 = 0.05;
/// Backgrounds above this luminance make a light theme.
const LIGHT_BACKGROUND: f64 = 0.4;

/// The built-in theme files, by key, in [`config::THEME_NAMES`] order.
const BUILTIN: [(&str, &str); 5] = [
    ("rose-gold", include_str!("builtin/rose-gold.toml")),
    ("slate", include_str!("builtin/slate.toml")),
    ("powder-blue", include_str!("builtin/powder-blue.toml")),
    ("forest-green", include_str!("builtin/forest-green.toml")),
    ("sand", include_str!("builtin/sand.toml")),
];

/// A theme file is missing, malformed or has an invalid colour; the message is the Python reference's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

/// An opaque sRGB colour with 0-255 channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

/// Black.
pub const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
/// White.
pub const WHITE: Rgb = Rgb { r: CHANNEL_MAX, g: CHANNEL_MAX, b: CHANNEL_MAX };

impl Rgb {
    /// Parse `#rrggbb` (either case).
    ///
    /// # Errors
    /// Anything else, with the reference's message.
    pub fn parse(text: &str) -> Result<Self, ThemeError> {
        let digits = text.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        let channel = |d: &str, i: usize| u8::from_str_radix(&d[i..i + 2], 16).unwrap_or_default();
        match digits {
            Some(d) => Ok(Self { r: channel(d, 0), g: channel(d, 2), b: channel(d, 4) }),
            None => Err(ThemeError(format!("expected a colour like #b76e79, got {}", pyrepr::string(text)))),
        }
    }

    /// `#rrggbb` (lower case).
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// `rrggbb` without the `#` (hyprlang `rgba(rrggbbaa)`, QML `#aarrggbb`).
    #[must_use]
    pub fn bare(self) -> String {
        format!("{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// `r, g, b` as used inside CSS `rgba()`.
    #[must_use]
    pub fn triplet(self) -> String {
        format!("{}, {}, {}", self.r, self.g, self.b)
    }

    /// (r, g, b).
    #[must_use]
    pub fn channels(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    /// This colour moved `amount` (0-1) of the way towards `other` (each channel rounded half to even).
    #[must_use]
    pub fn mix(self, other: Self, amount: f64) -> Self {
        let [r, g, b] = [0, 1, 2].map(|i| {
            let (a, b) = (f64::from(self.channels()[i]), f64::from(other.channels()[i]));
            channel_of((a + (b - a) * amount).round_ties_even())
        });
        Self { r, g, b }
    }

    /// This colour at `alpha` composited over an opaque `backdrop`.
    #[must_use]
    pub fn over(self, backdrop: Self, alpha: f64) -> Self {
        backdrop.mix(self, alpha)
    }

    /// WCAG relative luminance (summed as Python's `sum` sums floats: compensated, Neumaier).
    #[must_use]
    pub fn luminance(self) -> f64 {
        let linear = |channel: u8| {
            let c = f64::from(channel) / f64::from(CHANNEL_MAX);
            if c <= LINEAR_THRESHOLD { c / LINEAR_SCALE } else { ((c + GAMMA_OFFSET) / GAMMA_SCALE).powf(GAMMA) }
        };
        python_sum(&[LUMA[0] * linear(self.r), LUMA[1] * linear(self.g), LUMA[2] * linear(self.b)])
    }
}

/// A channel value already rounded to a whole number, kept to 0-255.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0-255 and already whole
fn channel_of(value: f64) -> u8 {
    value.clamp(0.0, f64::from(CHANNEL_MAX)) as u8
}

/// `CPython`'s `sum()` of floats (3.12+): Neumaier's compensated summation, the compensation added at the end.
fn python_sum(items: &[f64]) -> f64 {
    let Some((&first, rest)) = items.split_first() else { return 0.0 };
    let (mut total, mut compensation) = (first, 0.0);
    for &x in rest {
        let t = total + x;
        compensation += if total.abs() >= x.abs() { (total - t) + x } else { (x - t) + total };
        total = t;
    }
    if compensation != 0.0 && compensation.is_finite() { total + compensation } else { total }
}

/// WCAG contrast ratio between two opaque colours (1-21).
#[must_use]
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
    (light + CONTRAST_OFFSET) / (dark + CONTRAST_OFFSET)
}

/// A validated theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Its key (`rose-gold`).
    pub key: String,
    /// Its display name (`Rose Gold`).
    pub name: String,
    /// Borders, highlights, active controls.
    pub accent: Rgb,
    /// Accent-coloured text on dark glass.
    pub accent_text: Rgb,
    /// Body text.
    pub light: Rgb,
    /// Headings, strongest text, selection tint.
    pub hi: Rgb,
    /// Deep tint.
    pub deep: Rgb,
    /// Fields and raised surfaces.
    pub base: Rgb,
    /// Darkest background.
    pub bg: Rgb,
    /// Glass tint (top of the panel gradient).
    pub glass: Rgb,
    /// The resting orb's colours.
    pub orb: [Rgb; ORB_COUNT],
}

impl Theme {
    /// Whether the background is bright: programs then draw dark text on light surfaces.
    #[must_use]
    pub fn is_light(&self) -> bool {
        self.bg.luminance() > LIGHT_BACKGROUND
    }

    /// Every named colour in order, then the orb colours as `orb1`-`orb4`.
    #[must_use]
    pub fn tokens(&self) -> Vec<(String, Rgb)> {
        let named = [self.accent, self.accent_text, self.light, self.hi, self.deep, self.base, self.bg, self.glass];
        let mut tokens: Vec<(String, Rgb)> =
            TOKEN_NAMES.iter().zip(named).map(|(name, colour)| ((*name).to_owned(), colour)).collect();
        tokens.extend(self.orb.iter().enumerate().map(|(i, colour)| (format!("orb{}", i + 1), *colour)));
        tokens
    }

    /// The token `name`, if the theme has one.
    #[must_use]
    pub fn token(&self, name: &str) -> Option<Rgb> {
        self.tokens().into_iter().find(|(token, _)| token == name).map(|(_, colour)| colour)
    }
}

fn not_valid(key: &str, detail: &str) -> ThemeError {
    ThemeError(format!("theme {}: {detail}", pyrepr::string(key)))
}

/// Build a Theme from TOML `text`.
///
/// # Errors
/// The text is not TOML, lacks a name or colours, or has a missing, unknown or invalid colour.
pub fn parse(key: &str, text: &str) -> Result<Theme, ThemeError> {
    let raw: toml::Table = toml::from_str(text).map_err(|err| not_valid(key, &format!("not valid TOML: {err}")))?;
    let (Some(toml::Value::String(name)), Some(toml::Value::Table(colors))) = (raw.get("name"), raw.get("colors"))
    else {
        return Err(not_valid(key, "needs a name and a [colors] table"));
    };
    let missing: Vec<String> =
        TOKEN_NAMES.iter().chain(&["orb"]).filter(|t| !colors.contains_key(**t)).map(|t| (*t).to_owned()).collect();
    let mut unknown: Vec<String> =
        colors.keys().filter(|k| !TOKEN_NAMES.contains(&k.as_str()) && *k != "orb").cloned().collect();
    unknown.sort();
    if !missing.is_empty() || !unknown.is_empty() {
        let detail = format!(
            "missing colours {}, unknown colours {}",
            pyrepr::string_list(&missing),
            pyrepr::string_list(&unknown)
        );
        return Err(not_valid(key, &detail));
    }
    let orb = match &colors["orb"] {
        toml::Value::Array(items) if items.len() == ORB_COUNT => items,
        _ => return Err(not_valid(key, &format!("orb needs exactly {ORB_COUNT} colours"))),
    };
    let colour = |value: &toml::Value| match value {
        toml::Value::String(s) => Rgb::parse(s).map_err(|err| not_valid(key, &err.0)),
        // What Python's re.fullmatch says when given something other than a string.
        other => Err(not_valid(key, &format!("expected string or bytes-like object, got '{}'", python_type(other)))),
    };
    let mut named = [BLACK; TOKEN_NAMES.len()];
    for (slot, token) in named.iter_mut().zip(TOKEN_NAMES) {
        *slot = colour(&colors[token])?;
    }
    let mut orb_colours = [BLACK; ORB_COUNT];
    for (slot, value) in orb_colours.iter_mut().zip(orb) {
        *slot = colour(value)?;
    }
    let [accent, accent_text, light, hi, deep, base, bg, glass] = named;
    Ok(Theme {
        key: key.to_owned(),
        name: name.clone(),
        accent,
        accent_text,
        light,
        hi,
        deep,
        base,
        bg,
        glass,
        orb: orb_colours,
    })
}

/// The Python type name `tomllib` gives a TOML value.
fn python_type(value: &toml::Value) -> &'static str {
    match value {
        toml::Value::String(_) => "str",
        toml::Value::Integer(_) => "int",
        toml::Value::Float(_) => "float",
        toml::Value::Boolean(_) => "bool",
        toml::Value::Datetime(d) if d.date.is_some() && d.time.is_some() => "datetime.datetime",
        toml::Value::Datetime(d) if d.date.is_some() => "datetime.date",
        toml::Value::Datetime(_) => "datetime.time",
        toml::Value::Array(_) => "list",
        toml::Value::Table(_) => "dict",
    }
}

/// One of the built-in themes by key (`rose-gold`, `slate`, …).
///
/// # Errors
/// An unknown key, with the known ones listed.
pub fn builtin(key: &str) -> Result<Theme, ThemeError> {
    match BUILTIN.iter().find(|(k, _)| *k == key && config::THEME_NAMES.contains(k)) {
        Some((_, text)) => parse(key, text),
        None => Err(ThemeError(format!(
            "unknown theme {} (known: {})",
            pyrepr::string(key),
            config::THEME_NAMES.join(", ")
        ))),
    }
}

/// Every built-in theme in their documented order.
///
/// # Errors
/// A built-in file is invalid (a build defect the tests catch).
pub fn all_builtin() -> Result<Vec<Theme>, ThemeError> {
    config::THEME_NAMES.iter().map(|key| builtin(key)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colour_arithmetic_matches_known_values() {
        assert!((contrast(BLACK, WHITE) - 21.0).abs() < 1e-9);
        assert!((contrast(WHITE, WHITE) - 1.0).abs() < 1e-12);
        assert!((Rgb { r: 0x77, g: 0x77, b: 0x77 }.luminance() - 0.1844).abs() < 1e-4);
        assert_eq!(BLACK.mix(WHITE, 0.5), Rgb { r: 128, g: 128, b: 128 }, "127.5 rounds to the even 128");
        assert_eq!(WHITE.over(BLACK, 0.25), Rgb { r: 64, g: 64, b: 64 });
        assert_eq!(Rgb::parse("#B76E79").map(Rgb::bare), Ok("b76e79".to_owned()));
        assert_eq!(Rgb { r: 1, g: 2, b: 3 }.triplet(), "1, 2, 3");
    }

    #[test]
    fn neumaier_summation_keeps_what_naive_addition_loses() {
        assert!((python_sum(&[1e16, 1.0, -1e16]) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn unknown_themes_are_rejected() {
        assert_eq!(
            builtin("pink"),
            Err(ThemeError(
                "unknown theme 'pink' (known: rose-gold, slate, powder-blue, forest-green, sand)".to_owned()
            ))
        );
    }
}
