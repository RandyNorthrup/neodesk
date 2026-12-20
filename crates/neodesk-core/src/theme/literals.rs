// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Turn the theme's colour literals in a config file into references NeoDesk can re-render.
//!
//! "Adopting" a file means finding every place it spells one of the current theme's colours and replacing it with a
//! reference to the token, so a later theme change rewrites only colours and keeps the user's layout. Three
//! reference styles exist, matching what each format can express:
//!
//! * template placeholders `{{accent}}` (bare `rrggbb`) and `{{accent_rgb}}` (`r, g, b`), re-rendered into a copy of
//!   the file — for formats without variables (mako, hyprlock, hyprtoolkit, SDDM's QML);
//! * GTK CSS colour names `@neodesk_accent` / `alpha(@neodesk_accent, a)` with an `@import` of generated
//!   `@define-color` lines — for Waybar;
//! * Lua expressions `NEODESK.accent` with a `dofile` of a generated table — for Hyprland's `hyprland.lua`.
//!
//! When two tokens share a value (Rose Gold's accent is also its second orb colour), the first name in
//! [`TOKEN_NAMES`](super::model::TOKEN_NAMES) order wins.

use std::collections::HashMap;

use fancy_regex::Captures;

use super::model::{BLACK, Rgb, Theme, ThemeError, WHITE};
use super::pattern::{PY_SPACE, PY_WORD, Pattern, compile, group, sub};
use crate::pyrepr;

/// The suffix of a placeholder that wants `r, g, b` instead of `rrggbb`.
pub const RGB_SUFFIX: &str = "_rgb";
/// The prefix of NeoDesk's GTK CSS colour names.
pub const CSS_PREFIX: &str = "neodesk_";
/// The Lua table hyprland.lua reads the colours from.
pub const LUA_TABLE: &str = "NEODESK";

static PLACEHOLDER: Pattern = Pattern::new(|| compile(r"\{\{([a-z0-9_]+?(?:~[a-z0-9_]+:[0-9.]+)?(?:_rgb)?)\}\}"));
// A derived colour: `{{base~bg:0.44}}` is `base` moved 44% of the way towards `bg` (also `black`/`white`).
static DERIVED: Pattern = Pattern::new(|| compile(r"\A([a-z0-9_]+)~([a-z0-9_]+):([0-9.]+)\z"));
// Hex colours with six or eight digits (RGBA order for CSS and hyprlang, ARGB order for QML), optionally written
// with hyprlang's escaped double hash.
static HASH_HEX: Pattern =
    Pattern::new(|| compile(r"(?<![0-9A-Za-z])(#{1,2})([0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![0-9a-fA-F])"));
// hyprlang rgba(rrggbbaa) / rgb(rrggbb)
static HYPR_FUNC: Pattern =
    Pattern::new(|| compile(&format!(r"(?<!{PY_WORD})(rgba?)\(([0-9a-fA-F]{{6}})([0-9a-fA-F]{{2}})?\)")));
// Decimal colour triplets such as the three numbers inside a CSS rgba() call.
static TRIPLET: Pattern = Pattern::new(|| {
    compile(&format!(
        r"(?<![0-9.])([0-9]{{1,3}}){PY_SPACE}*,{PY_SPACE}*([0-9]{{1,3}}){PY_SPACE}*,{PY_SPACE}*([0-9]{{1,3}})(?![0-9.])"
    ))
});
static CSS_HEX: Pattern = Pattern::new(|| compile(r"(?<![0-9A-Za-z#])#([0-9a-fA-F]{6})(?![0-9a-fA-F])"));
static CSS_RGBA: Pattern = Pattern::new(|| {
    let s = PY_SPACE;
    compile(&format!(
        r"(?<!{PY_WORD})rgba?\({s}*([0-9]{{1,3}}){s}*,{s}*([0-9]{{1,3}}){s}*,{s}*([0-9]{{1,3}}){s}*(?:,{s}*([0-9.]+){s}*)?\)"
    ))
});
static LUA_STRING: Pattern = Pattern::new(|| compile(r#""(rgba?)\(([0-9a-fA-F]{6})([0-9a-fA-F]{2})?\)""#));

fn by_hex(theme: &Theme) -> HashMap<String, String> {
    let mut mapping = HashMap::new();
    for (name, colour) in theme.tokens() {
        mapping.entry(colour.bare()).or_insert(name);
    }
    mapping
}

fn by_triplet(theme: &Theme) -> HashMap<[u8; 3], String> {
    let mut mapping = HashMap::new();
    for (name, colour) in theme.tokens() {
        mapping.entry(colour.channels()).or_insert(name);
    }
    mapping
}

fn triplet_name<'m>(mapping: &'m HashMap<[u8; 3], String>, caps: &Captures<'_, str>) -> Option<&'m String> {
    let channel = |i| group(caps, i).parse::<u8>().ok();
    mapping.get(&[channel(1)?, channel(2)?, channel(3)?])
}

/// `text` with the theme's colour literals replaced by template placeholders.
///
/// # Errors
/// Only an internal pattern failure.
pub fn adopt_template(text: &str, theme: &Theme) -> Result<String, ThemeError> {
    let (hexes, triplets) = (by_hex(theme), by_triplet(theme));
    let hashed = sub(&HASH_HEX, text, |caps| {
        let (hashes, digits) = (group(caps, 1), group(caps, 2).to_lowercase());
        if digits.len() == "rrggbb".len() {
            return Ok(hexes
                .get(&digits)
                .map_or_else(|| group(caps, 0).to_owned(), |n| format!("{hashes}{{{{{n}}}}}")));
        }
        if let Some(name) = hexes.get(&digits[..6]) {
            return Ok(format!("{hashes}{{{{{name}}}}}{}", &digits[6..]));
        }
        if let Some(name) = hexes.get(&digits[2..]) {
            return Ok(format!("{hashes}{}{{{{{name}}}}}", &digits[..2]));
        }
        Ok(group(caps, 0).to_owned())
    })?;
    let functions = sub(&HYPR_FUNC, &hashed, |caps| {
        Ok(match hexes.get(&group(caps, 2).to_lowercase()) {
            Some(name) => format!("{}({{{{{name}}}}}{})", group(caps, 1), group(caps, 3)),
            None => group(caps, 0).to_owned(),
        })
    })?;
    sub(&TRIPLET, &functions, |caps| {
        Ok(triplet_name(&triplets, caps)
            .map_or_else(|| group(caps, 0).to_owned(), |name| format!("{{{{{name}{RGB_SUFFIX}}}}}")))
    })
}

/// Fill a template's placeholders from `theme`.
///
/// # Errors
/// An unknown placeholder or colour, or a mix amount that is not a number from 0 to 1.
pub fn render_template(template: &str, theme: &Theme) -> Result<String, ThemeError> {
    let tokens = theme.tokens();
    let known = tokens.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
    let colour_of = |name: &str| -> Result<Rgb, ThemeError> {
        match (theme.token(name), name) {
            (Some(colour), _) => Ok(colour),
            (None, "black") => Ok(BLACK),
            (None, "white") => Ok(WHITE),
            (None, _) => Err(ThemeError(format!(
                "unknown colour {} in a placeholder (known: {known}, black, white)",
                pyrepr::string(name)
            ))),
        }
    };
    let derived_pattern = DERIVED.get()?;
    sub(&PLACEHOLDER, template, |caps| {
        let key = group(caps, 1);
        let spec = key.strip_suffix(RGB_SUFFIX).unwrap_or(key);
        let derived = derived_pattern.captures(spec).map_err(|err| ThemeError(format!("pattern error: {err}")))?;
        let colour = if let Some(derived) = derived {
            let amount = parse_amount(group(&derived, 3))
                .filter(|a| (0.0..=1.0).contains(a))
                .ok_or_else(|| ThemeError(format!("mix amount must be 0-1 in {{{{{key}}}}}")))?;
            colour_of(group(&derived, 1))?.mix(colour_of(group(&derived, 2))?, amount)
        } else if let Some(colour) = theme.token(spec) {
            colour
        } else {
            return Err(ThemeError(format!("unknown placeholder {{{{{key}}}}} (known: {known})")));
        };
        Ok(if key.ends_with(RGB_SUFFIX) { colour.triplet() } else { colour.bare() })
    })
}

/// A mix amount: digits with at most one dot, as Python's `float()` reads them (`1.`, `.5`); None otherwise.
fn parse_amount(text: &str) -> Option<f64> {
    text.parse().ok()
}

/// Every placeholder name used in `template`.
///
/// # Errors
/// Only an internal pattern failure.
pub fn placeholders(template: &str) -> Result<std::collections::BTreeSet<String>, ThemeError> {
    let regex = PLACEHOLDER.get()?;
    let mut names = std::collections::BTreeSet::new();
    for caps in regex.captures_iter(template) {
        let caps = caps.map_err(|err| ThemeError(format!("pattern error: {err}")))?;
        names.insert(group(&caps, 1).to_owned());
    }
    Ok(names)
}

/// GTK CSS with the theme's colours replaced by `@neodesk_*` names.
///
/// # Errors
/// Only an internal pattern failure.
pub fn adopt_css(text: &str, theme: &Theme) -> Result<String, ThemeError> {
    let (hexes, triplets) = (by_hex(theme), by_triplet(theme));
    let named = sub(&CSS_HEX, text, |caps| {
        Ok(hexes
            .get(&group(caps, 1).to_lowercase())
            .map_or_else(|| group(caps, 0).to_owned(), |name| format!("@{CSS_PREFIX}{name}")))
    })?;
    sub(&CSS_RGBA, &named, |caps| {
        Ok(match (triplet_name(&triplets, caps), caps.get(4)) {
            (None, _) => group(caps, 0).to_owned(),
            (Some(name), Some(alpha)) => format!("alpha(@{CSS_PREFIX}{name}, {})", alpha.as_str()),
            (Some(name), None) => format!("@{CSS_PREFIX}{name}"),
        })
    })
}

/// `@define-color` lines for every token.
#[must_use]
pub fn css_definitions(theme: &Theme) -> String {
    let mut lines = vec![format!(
        "/* Generated by NeoDesk for the {} theme. Do not edit: run `neodesk theme apply`. */",
        theme.name
    )];
    lines.extend(
        theme.tokens().iter().map(|(name, colour)| format!("@define-color {CSS_PREFIX}{name} {};", colour.hex())),
    );
    lines.join("\n") + "\n"
}

/// Lua with quoted hyprlang colours of the theme replaced by expressions over `NEODESK`.
///
/// # Errors
/// Only an internal pattern failure.
pub fn adopt_lua(text: &str, theme: &Theme) -> Result<String, ThemeError> {
    let hexes = by_hex(theme);
    sub(&LUA_STRING, text, |caps| {
        Ok(match hexes.get(&group(caps, 2).to_lowercase()) {
            None => group(caps, 0).to_owned(),
            Some(name) => format!("(\"{}(\" .. {LUA_TABLE}.{name} .. \"{})\")", group(caps, 1), group(caps, 3)),
        })
    })
}

/// A Lua chunk returning `{token = "rrggbb", …}`.
#[must_use]
pub fn lua_table(theme: &Theme) -> String {
    let mut lines = vec![
        format!("-- Generated by NeoDesk for the {} theme. Do not edit: run `neodesk theme apply`.", theme.name),
        "return {".to_owned(),
    ];
    lines.extend(theme.tokens().iter().map(|(name, colour)| format!("  {name} = \"{}\",", colour.bare())));
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

/// The token `name` of `theme`.
///
/// # Errors
/// An unknown token.
pub fn rgb_of(theme: &Theme, name: &str) -> Result<Rgb, ThemeError> {
    theme.token(name).ok_or_else(|| ThemeError(format!("unknown token {}", pyrepr::string(name))))
}
