//! Colour math (`#RRGGBB`, `rgb()`, `hsl()`), BGRA pixel sampling, and persistent recent-swatch history.

use std::fs;
use std::path::{Path, PathBuf};

use crate::screenshot::pixels::{Pixels, Screen};

/// Maximum number of recently picked swatches retained on disk.
pub const MAX_SWATCHES: usize = 12;

/// Output string format copied to the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColourFormat {
    /// Uppercase 6-digit hex (`#RRGGBB`).
    #[default]
    Hex,
    /// CSS `rgb(r, g, b)`.
    Rgb,
    /// CSS `hsl(h, s%, l%)`.
    Hsl,
}

impl ColourFormat {
    /// Parse a CLI/IPC format argument (`hex`, `rgb`, `hsl`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "hex" => Some(Self::Hex),
            "rgb" => Some(Self::Rgb),
            "hsl" => Some(Self::Hsl),
            _ => None,
        }
    }

    /// Cycle `Hex -> Rgb -> Hsl -> Hex`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    /// Short uppercase label shown in the loupe pill.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
        }
    }
}

/// 8-bit sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    /// Red channel (0..=255).
    pub r: u8,
    /// Green channel (0..=255).
    pub g: u8,
    /// Blue channel (0..=255).
    pub b: u8,
}

impl Rgb {
    /// Decode a Wayland/Cairo BGRA pixel (`[blue, green, red, alpha]`) into sRGB.
    #[must_use]
    pub const fn from_bgra(pixel: [u8; 4]) -> Self {
        Self { r: pixel[2], g: pixel[1], b: pixel[0] }
    }

    /// Parse `#RRGGBB` hex string.
    #[must_use]
    pub fn from_hex(raw: &str) -> Option<Self> {
        let s = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
        if s.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&s[0..2], 16).ok()?;
        let g = u8::from_str_radix(&s[2..4], 16).ok()?;
        let b = u8::from_str_radix(&s[4..6], 16).ok()?;
        Some(Self { r, g, b })
    }

    /// Uppercase `#RRGGBB`.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// CSS `rgb(r, g, b)`.
    #[must_use]
    pub fn rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    /// Standard sRGB to HSL conversion `(hue_deg 0..360, sat_pct 0..=100, light_pct 0..=100)`.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn to_hsl(self) -> (u16, u8, u8) {
        let rf = f64::from(self.r) / 255.0;
        let gf = f64::from(self.g) / 255.0;
        let bf = f64::from(self.b) / 255.0;
        let max = rf.max(gf).max(bf);
        let min = rf.min(gf).min(bf);
        let delta = max - min;
        let light = f64::midpoint(max, min);

        let sat = if delta <= f64::EPSILON {
            0.0
        } else {
            delta / (1.0 - (2.0 * light - 1.0).abs())
        };

        let mut hue = if delta <= f64::EPSILON {
            0.0
        } else if (max - rf).abs() <= f64::EPSILON {
            60.0 * (((gf - bf) / delta) % 6.0)
        } else if (max - gf).abs() <= f64::EPSILON {
            60.0 * (((bf - rf) / delta) + 2.0)
        } else {
            60.0 * (((rf - gf) / delta) + 4.0)
        };
        if hue < 0.0 {
            hue += 360.0;
        }
        let h_deg = (hue.round() as u16) % 360;
        let s_pct = (sat * 100.0).round().clamp(0.0, 100.0) as u8;
        let l_pct = (light * 100.0).round().clamp(0.0, 100.0) as u8;
        (h_deg, s_pct, l_pct)
    }

    /// CSS `hsl(h, s%, l%)`.
    #[must_use]
    pub fn hsl_css(self) -> String {
        let (h, s, l) = self.to_hsl();
        format!("hsl({h}, {s}%, {l}%)")
    }

    /// Format according to `fmt`.
    #[must_use]
    pub fn format(self, fmt: ColourFormat) -> String {
        match fmt {
            ColourFormat::Hex => self.hex(),
            ColourFormat::Rgb => self.rgb_css(),
            ColourFormat::Hsl => self.hsl_css(),
        }
    }

    /// Normalized `(r, g, b)` channels in `0.0..=1.0` for Cairo drawing.
    #[must_use]
    pub fn normalized(self) -> (f64, f64, f64) {
        (f64::from(self.r) / 255.0, f64::from(self.g) / 255.0, f64::from(self.b) / 255.0)
    }
}

/// Sample the pixel in `pixels` corresponding to logical coordinates `(logical_x, logical_y)` on `screen`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn sample_pixel(pixels: &Pixels, logical_x: f64, logical_y: f64, screen: &Screen) -> Option<Rgb> {
    if pixels.width == 0 || pixels.height == 0 || screen.width <= 0.0 || screen.height <= 0.0 {
        return None;
    }
    let scale_x = f64::from(pixels.width) / screen.width;
    let scale_y = f64::from(pixels.height) / screen.height;
    let px = (logical_x * scale_x).floor().clamp(0.0, f64::from(pixels.width - 1)) as u32;
    let py = (logical_y * scale_y).floor().clamp(0.0, f64::from(pixels.height - 1)) as u32;
    Some(Rgb::from_bgra(pixels.at(px, py)))
}

/// Persistent MRU swatch history stored under `$XDG_STATE_HOME/neodesk/colour-history.json`.
#[derive(Debug, Clone)]
pub struct SwatchHistory {
    path: PathBuf,
    swatches: Vec<String>,
}

impl SwatchHistory {
    /// Load saved hex swatches from `state_dir/colour-history.json`.
    #[must_use]
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join("colour-history.json");
        let swatches = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .map(|items| {
                items
                    .into_iter()
                    .filter_map(|s| Rgb::from_hex(&s).map(Rgb::hex))
                    .take(MAX_SWATCHES)
                    .collect()
            })
            .unwrap_or_default();
        Self { path, swatches }
    }

    /// Current swatches (`#RRGGBB`, newest first).
    #[must_use]
    pub fn items(&self) -> &[String] {
        &self.swatches
    }

    /// Record `colour` at the front, deduplicating and capping at [`MAX_SWATCHES`], and persist to disk.
    pub fn record(&mut self, colour: Rgb) {
        let hex = colour.hex();
        self.swatches.retain(|existing| existing != &hex);
        self.swatches.insert(0, hex);
        self.swatches.truncate(MAX_SWATCHES);
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string(&self.swatches) {
            let _ = fs::write(&self.path, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_rgb_hsl_formatting_matches_known_colours() {
        let red = Rgb { r: 255, g: 0, b: 0 };
        assert_eq!(red.hex(), "#FF0000");
        assert_eq!(red.rgb_css(), "rgb(255, 0, 0)");
        assert_eq!(red.hsl_css(), "hsl(0, 100%, 50%)");

        let rose = Rgb { r: 226, g: 169, b: 161 };
        assert_eq!(rose.hex(), "#E2A9A1");
        assert_eq!(Rgb::from_hex("#e2a9a1"), Some(rose));
        assert_eq!(rose.to_hsl(), (7, 53, 76));

        let blue = Rgb { r: 0, g: 0, b: 255 };
        assert_eq!(blue.hsl_css(), "hsl(240, 100%, 50%)");

        let gray = Rgb { r: 128, g: 128, b: 128 };
        assert_eq!(gray.hsl_css(), "hsl(0, 0%, 50%)");
    }

    #[test]
    fn sample_pixel_decodes_bgra_scales_and_clamps() {
        let mut pixels = Pixels::transparent(4, 4);
        // Pixel (2, 2) in BGRA = [blue=0x11, green=0x22, red=0x33, alpha=0xff]
        let idx = (2 * 4 + 2) * 4;
        pixels.data[idx..idx + 4].copy_from_slice(&[0x11, 0x22, 0x33, 0xff]);
        let screen = Screen { name: "eDP-1".to_owned(), x: 0.0, y: 0.0, width: 2.0, height: 2.0, scale: 2.0 };
        // Logical (1.0, 1.0) on a 2x HiDPI output maps to physical (2, 2).
        assert_eq!(sample_pixel(&pixels, 1.0, 1.0, &screen), Some(Rgb { r: 0x33, g: 0x22, b: 0x11 }));
        // Out-of-bounds negative / huge coordinates clamp safely without panicking.
        assert_eq!(sample_pixel(&pixels, -5.0, -5.0, &screen), Some(Rgb { r: 0, g: 0, b: 0 }));
        assert_eq!(sample_pixel(&pixels, 999.0, 999.0, &screen), Some(Rgb { r: 0, g: 0, b: 0 }));
    }

    #[test]
    fn swatch_history_deduplicates_persists_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let mut hist = SwatchHistory::load(dir.path());
        for i in 0..u8::try_from(MAX_SWATCHES + 4).unwrap() {
            hist.record(Rgb { r: i, g: 10, b: 20 });
        }
        assert_eq!(hist.items().len(), MAX_SWATCHES);
        let repeat = Rgb { r: 6, g: 10, b: 20 };
        hist.record(repeat);
        assert_eq!(hist.items()[0], repeat.hex());
        assert_eq!(hist.items().iter().filter(|h| **h == repeat.hex()).count(), 1);
        assert_eq!(SwatchHistory::load(dir.path()).items(), hist.items());
    }
}
