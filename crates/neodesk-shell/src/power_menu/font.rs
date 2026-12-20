// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fonts as fcft, fuzzel's font library (3.3), finds, measures and rasterises them (`neodesk.power_menu.font`).
//!
//! A font is fontconfig's sorted list for a name: the first entry is the primary face, the rest are fallbacks for
//! code points it lacks. Each face is opened at fontconfig's pixel size with `FT_Set_Char_Size` at 72 dpi (so
//! fractional pixel sizes stay fractional), and glyphs are loaded with the load flags fontconfig's hinting, hint
//! style, antialias, autohint and embedded-bitmap settings select, then rendered in grey (fuzzel's colours are
//! translucent, so it never asks for subpixel rendering). Metrics are FreeType's size metrics rounded up; the
//! underline (the text cursor's width) comes from the face's underline thickness.
//!
//! Two ways to place text, as fuzzel uses them: single characters with FreeType's hinted advances and kern-table
//! kerning (the typed text), and shaped runs from HarfBuzz's FreeType font (the prompt and the entries), whose
//! advances and offsets are truncated to whole pixels as fcft stores them in ints.
//!
//! Not recreated (as in the reference): colour (emoji) fonts are never used as fallbacks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::native::{self, FtFaceHandle, Image, NativeError, Pattern, Settings, Shaper};

const F26DOT6: f64 = 64.0;
const FIXED_16_16: f64 = 65536.0;
const MATRIX_ONE: f64 = 65536.0;

/// No usable font, or FreeType could not load one of its glyphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontError(pub String);

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FontError {}

impl From<NativeError> for FontError {
    fn from(err: NativeError) -> Self {
        Self(err.0)
    }
}

/// A rasterised glyph: its alpha mask, where it sits against the pen position, and how far it moves the pen.
#[derive(Clone)]
pub struct Glyph {
    /// None for a glyph with no pixels (a space).
    pub mask: Option<Rc<Image>>,
    /// Left edge relative to the pen.
    pub x: i32,
    /// Top edge above the baseline.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// How far it moves the pen.
    pub advance: i32,
    /// Index of the character it came from (shaped runs).
    pub cluster: usize,
}

/// A font's whole-pixel metrics, as fcft rounds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metrics {
    /// The line height.
    pub height: i32,
    /// Above the baseline.
    pub ascent: i32,
    /// Below it.
    pub descent: i32,
    /// The widest advance.
    pub max_advance: i32,
    /// The underline's offset.
    pub underline_position: i32,
    /// The underline's thickness (the text cursor's width).
    pub underline_thickness: i32,
}

/// C's `round`: halves away from zero.
#[allow(clippy::cast_possible_truncation)] // metrics are small
fn c_round(value: f64) -> i32 {
    value.round() as i32
}

#[allow(clippy::cast_possible_truncation)] // metrics are small
fn ceil(value: f64) -> i32 {
    value.ceil() as i32
}

#[allow(clippy::cast_possible_truncation)] // positions are small
fn trunc(value: f64) -> i32 {
    value.trunc() as i32
}

/// fcft's FreeType load flags and grey render mode for these settings, and whether it antialiases.
#[must_use]
pub fn load_flags(pattern: &impl Settings) -> (i64, i64, bool) {
    let antialias = pattern.boolean("antialias") != Some(false);
    let hinting = pattern.boolean("hinting") != Some(false);
    let hintstyle = pattern.integer("hintstyle").unwrap_or(native::FC_HINT_SLIGHT);
    let mut flags = native::FT_LOAD_DEFAULT;
    let mut target = native::ft_load_target(native::FT_RENDER_MODE_NORMAL);
    if !antialias {
        if !hinting || hintstyle == native::FC_HINT_NONE {
            flags |= native::FT_LOAD_NO_HINTING;
        } else {
            target = native::ft_load_target(native::FT_RENDER_MODE_MONO);
        }
        flags |= native::FT_LOAD_MONOCHROME;
    } else if !hinting || hintstyle == native::FC_HINT_NONE {
        flags |= native::FT_LOAD_NO_HINTING;
    } else if hintstyle == native::FC_HINT_SLIGHT {
        target = native::ft_load_target(native::FT_RENDER_MODE_LIGHT);
    } else if hintstyle != native::FC_HINT_MEDIUM {
        // full hinting targets the subpixel layout fontconfig names
        match pattern.integer("rgba") {
            Some(native::FC_RGBA_RGB | native::FC_RGBA_BGR) => {
                target = native::ft_load_target(native::FT_RENDER_MODE_LCD);
            }
            Some(native::FC_RGBA_VRGB | native::FC_RGBA_VBGR) => {
                target = native::ft_load_target(native::FT_RENDER_MODE_LCD_V);
            }
            _ => {}
        }
    }
    let outline = pattern.boolean("outline") != Some(false);
    if pattern.boolean("embeddedbitmap") == Some(false) && outline {
        flags |= native::FT_LOAD_NO_BITMAP;
    }
    if pattern.boolean("autohint") == Some(true) {
        flags |= native::FT_LOAD_FORCE_AUTOHINT;
    }
    let render = if antialias { native::FT_RENDER_MODE_NORMAL } else { native::FT_RENDER_MODE_MONO };
    (target | flags | native::FT_LOAD_COLOR, render, antialias)
}

/// One FreeType face of a font, opened as fcft's `instantiate_pattern` opens it.
pub struct Face {
    ft: FtFaceHandle,
    shaper: Shaper,
    /// The FreeType load flags.
    pub load_flags: i64,
    /// The FreeType render mode.
    pub render_mode: i64,
    embolden: bool,
    features: Vec<String>,
    glyphs: RefCell<HashMap<u32, Rc<Glyph>>>,
}

impl Face {
    /// Open the face `pattern` (a render-prepared fontconfig match) names.
    ///
    /// # Errors
    /// The match has no file or size, or FreeType or HarfBuzz cannot open it.
    pub fn new(pattern: &Pattern) -> Result<Self, FontError> {
        let (Some(path), Some(pixel_size)) = (pattern.string("file"), pattern.double("pixelsize")) else {
            return Err(FontError("fontconfig's match has no file or pixel size".to_owned()));
        };
        let ft = FtFaceHandle::open(&path, pattern.integer("index").unwrap_or(0), pixel_size)?;
        let (load_flags, render_mode, _antialias) = load_flags(pattern);
        if let Some((xx, xy, yx, yy)) = pattern.matrix("matrix") {
            #[allow(clippy::cast_possible_truncation)] // 16.16, as Python's int() truncates
            let fixed = |v: f64| (v * MATRIX_ONE) as i64;
            ft.set_transform((fixed(xx), fixed(xy), fixed(yx), fixed(yy)));
        }
        let shaper = Shaper::new(&ft, &path)?;
        Ok(Self {
            ft,
            shaper,
            load_flags,
            render_mode,
            embolden: pattern.boolean("embolden") == Some(true),
            features: pattern.strings("fontfeatures"),
            glyphs: RefCell::new(HashMap::new()),
        })
    }

    /// fcft's metrics for this face.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // FreeType's metrics are small
    pub fn metrics(&self) -> Metrics {
        let found = self.ft.metrics();
        let y_scale = found.y_scale as f64 / FIXED_16_16;
        let descent = found.descender as f64 / F26DOT6;
        let mut position = found.underline_position as f64 * y_scale / F26DOT6;
        let mut thickness = found.underline_thickness as f64 * y_scale / F26DOT6;
        if position == 0.0 {
            // no underline in the font: fcft's estimate
            thickness = (descent / 5.0).abs();
            position = -2.0 * thickness;
        }
        Metrics {
            height: ceil(found.height as f64 / F26DOT6),
            ascent: ceil(found.ascender as f64 / F26DOT6),
            descent: ceil(-descent),
            max_advance: ceil(found.max_advance as f64 / F26DOT6),
            underline_position: trunc(position + thickness / 2.0),
            underline_thickness: c_round(thickness.max(1.0)),
        }
    }

    /// FreeType's glyph index for `codepoint` (0: none), through HarfBuzz when the font has features.
    #[must_use]
    pub fn char_index(&self, codepoint: u32) -> u32 {
        if !self.features.is_empty() {
            let shaped = self.shaper.shape(&[codepoint], 0, 1, &self.features);
            if let [only] = shaped.as_slice() {
                return only.index;
            }
        }
        self.ft.char_index(codepoint)
    }

    /// Load and render glyph `index` as fcft's `glyph_for_index` does (once; fcft caches them too).
    ///
    /// # Errors
    /// FreeType could not load or render it.
    pub fn glyph(&self, index: u32) -> Result<Rc<Glyph>, FontError> {
        if let Some(found) = self.glyphs.borrow().get(&index) {
            return Ok(Rc::clone(found));
        }
        let glyph = Rc::new(self.render(index)?);
        self.glyphs.borrow_mut().insert(index, Rc::clone(&glyph));
        Ok(glyph)
    }

    fn render(&self, index: u32) -> Result<Glyph, FontError> {
        let found = self.ft.render(index, self.load_flags, self.render_mode, self.embolden)?;
        let (width, rows) = found.size;
        let (width, rows) = (i32::try_from(width).unwrap_or(0), i32::try_from(rows).unwrap_or(0));
        let mask = if width > 0 && rows > 0 { Some(Rc::new(mask(&found)?)) } else { None };
        #[allow(clippy::cast_precision_loss)] // an advance in 26.6
        let advance = trunc(found.advance_x as f64 / F26DOT6);
        Ok(Glyph { mask, x: found.left_top.0, y: found.left_top.1, width, height: rows, advance, cluster: 0 })
    }
}

/// The glyph's coverage as a pixman A8 image (a 1-bit bitmap becomes 0 or 255, which pixman treats alike).
fn mask(bitmap: &native::SlotBitmap) -> Result<Image, FontError> {
    let (width, rows) = (bitmap.size.0 as usize, bitmap.size.1 as usize);
    let stride = (width + 3) & !3;
    let mut data = vec![0_u8; stride * rows];
    for (row, line) in bitmap.rows.iter().enumerate() {
        let out = &mut data[row * stride..row * stride + width];
        if bitmap.mono {
            for (column, pixel) in out.iter_mut().enumerate() {
                *pixel = if line[column / 8] & (0x80 >> (column % 8)) == 0 { 0 } else { 0xFF };
            }
        } else {
            out.copy_from_slice(&line[..width]);
        }
    }
    let (w, h) = (i32::try_from(width).unwrap_or(0), i32::try_from(rows).unwrap_or(0));
    Ok(Image::a8(&data, w, h, stride)?)
}

/// A font by fontconfig name and point size, with its fallbacks, as fcft's `fcft_from_name2` builds it.
pub struct Font {
    patterns: Vec<Pattern>,
    faces: RefCell<HashMap<usize, Rc<Face>>>,
    /// The primary face's metrics.
    pub metrics: Metrics,
    chars: RefCell<HashMap<u32, Option<Rc<Glyph>>>>,
}

/// A size written as fuzzel writes it ("%.2f") and read back.
fn two_decimals(value: f64) -> f64 {
    format!("{value:.2}").parse().unwrap_or(value)
}

impl Font {
    /// Find `family` at `points` for `dpi` (fuzzel passes the size already scaled, as "%.2f").
    ///
    /// # Errors
    /// No font matches, or the primary face cannot be opened.
    pub fn new(family: &str, points: f64, dpi: f64) -> Result<Self, FontError> {
        let candidates = native::sorted_fonts(family, &[("size", two_decimals(points)), ("dpi", two_decimals(dpi))])?;
        let mut usable = Vec::new();
        for (position, pattern) in candidates.into_iter().enumerate() {
            if position == 0 || pattern.boolean("color") != Some(true) {
                usable.push(pattern);
            }
        }
        let Some(first) = usable.first() else {
            return Err(FontError(format!("no font for {}", neodesk_core::pyrepr::string(family))));
        };
        let primary = Rc::new(Face::new(first)?);
        let metrics = primary.metrics();
        Ok(Self {
            patterns: usable,
            faces: RefCell::new(HashMap::from([(0, primary)])),
            metrics,
            chars: RefCell::new(HashMap::new()),
        })
    }

    /// The first face (kerning and the fallback of last resort).
    #[must_use]
    pub fn primary(&self) -> Rc<Face> {
        self.face(0).unwrap_or_else(|_| unreachable!("the primary face was opened with the font"))
    }

    fn face(&self, position: usize) -> Result<Rc<Face>, FontError> {
        if let Some(face) = self.faces.borrow().get(&position) {
            return Ok(Rc::clone(face));
        }
        let face = Rc::new(Face::new(&self.patterns[position])?);
        self.faces.borrow_mut().insert(position, Rc::clone(&face));
        Ok(face)
    }

    /// The first face whose charset has `codepoint`; the primary face when none has it.
    ///
    /// # Errors
    /// That face cannot be opened.
    pub fn face_for(&self, codepoint: u32) -> Result<Rc<Face>, FontError> {
        match self.patterns.iter().position(|p| p.has_char("charset", codepoint)) {
            Some(position) => self.face(position),
            None => Ok(self.primary()),
        }
    }

    /// `fcft_rasterize_char_utf32`: the glyph for one code point (None when FreeType cannot load it).
    #[must_use]
    pub fn char(&self, codepoint: u32) -> Option<Rc<Glyph>> {
        if let Some(found) = self.chars.borrow().get(&codepoint) {
            return found.clone();
        }
        let glyph = self.face_for(codepoint).ok().and_then(|face| face.glyph(face.char_index(codepoint)).ok());
        self.chars.borrow_mut().insert(codepoint, glyph.clone());
        glyph
    }

    /// `fcft_kerning`: the primary face's kern-table adjustment between two code points, in whole pixels.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // 26.6
    pub fn kerning(&self, left: u32, right: u32) -> i32 {
        let face = self.primary();
        let (left, right) = (face.ft.char_index(left), face.ft.char_index(right));
        if left == 0 || right == 0 {
            return 0;
        }
        trunc(face.ft.kerning(left, right) as f64 / F26DOT6)
    }

    /// `fcft_rasterize_text_run_utf32`: `text` shaped by HarfBuzz, one run per script and face.
    ///
    /// fcft splits text into graphemes with utf8proc; the strings shaped here are NeoDesk's own (the prompt and the
    /// entries), where every character is its own grapheme.
    #[must_use]
    pub fn run(&self, text: &str) -> Vec<Glyph> {
        let codepoints: Vec<u32> = text.chars().map(u32::from).collect();
        let mut runs: Vec<(usize, usize, Rc<Face>, u32)> = Vec::new(); // start, length, face, script
        for (start, &codepoint) in codepoints.iter().enumerate() {
            let Ok(face) = self.face_for(codepoint) else { continue };
            let script = face.shaper.script(&codepoints, start);
            match runs.last_mut() {
                Some(last) if Rc::ptr_eq(&last.2, &face) && last.3 == script => last.1 += 1,
                _ => runs.push((start, 1, face, script)),
            }
        }
        let mut glyphs = Vec::new();
        for (start, length, face, _script) in &runs {
            for shaped in face.shaper.shape(&codepoints, *start, *length, &face.features) {
                let Ok(glyph) = face.glyph(shaped.index) else { continue };
                glyphs.push(Glyph {
                    mask: glyph.mask.clone(),
                    x: trunc(f64::from(glyph.x) + f64::from(shaped.x_offset) / F26DOT6),
                    y: trunc(f64::from(glyph.y) + f64::from(shaped.y_offset) / F26DOT6),
                    width: glyph.width,
                    height: glyph.height,
                    advance: trunc(f64::from(shaped.x_advance) / F26DOT6),
                    cluster: shaped.cluster as usize,
                });
            }
        }
        glyphs
    }
}
