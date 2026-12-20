// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The C libraries fuzzel draws with: fontconfig, FreeType, HarfBuzz and pixman (`neodesk.power_menu.native`).
//!
//! fuzzel renders its window in software: fcft (fontconfig to find the font, FreeType to rasterise glyphs, HarfBuzz
//! to shape text) and pixman to fill and composite. Drawing the same pixels means making the same calls, so this
//! module is the boundary around those libraries. They are not new dependencies: GTK, Pango and cairo already load
//! all four into the process. Only what the power menu uses is bound; every error code is checked here, and every
//! object made here is freed by its owner's `Drop`.

#![allow(unsafe_code, non_camel_case_types, non_snake_case)] // the libraries' own names and layouts

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_long, c_uint, c_ulong, c_ushort, c_void};
use std::ptr;

/// A C library reported a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeError(pub String);

impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NativeError {}

// --- fontconfig ------------------------------------------------------------------------------------------------------

const FC_RESULT_MATCH: c_int = 0;
const FC_MATCH_PATTERN: c_int = 0;
/// `FC_HINT_NONE`.
pub const FC_HINT_NONE: i64 = 0;
/// `FC_HINT_SLIGHT`.
pub const FC_HINT_SLIGHT: i64 = 1;
/// `FC_HINT_MEDIUM`.
pub const FC_HINT_MEDIUM: i64 = 2;
/// `FC_RGBA_RGB`.
pub const FC_RGBA_RGB: i64 = 1;
/// `FC_RGBA_BGR`.
pub const FC_RGBA_BGR: i64 = 2;
/// `FC_RGBA_VRGB`.
pub const FC_RGBA_VRGB: i64 = 3;
/// `FC_RGBA_VBGR`.
pub const FC_RGBA_VBGR: i64 = 4;

#[repr(C)]
struct FcFontSet {
    nfont: c_int,
    sfont: c_int,
    fonts: *mut *mut c_void,
}

#[repr(C)]
struct FcMatrix {
    xx: c_double,
    xy: c_double,
    yx: c_double,
    yy: c_double,
}

#[link(name = "fontconfig")]
unsafe extern "C" {
    fn FcNameParse(name: *const c_char) -> *mut c_void;
    fn FcPatternAddDouble(p: *mut c_void, object: *const c_char, d: c_double) -> c_int;
    fn FcConfigSubstitute(config: *mut c_void, p: *mut c_void, kind: c_int) -> c_int;
    fn FcDefaultSubstitute(p: *mut c_void);
    fn FcFontSort(
        config: *mut c_void,
        p: *mut c_void,
        trim: c_int,
        csp: *mut *mut c_void,
        result: *mut c_int,
    ) -> *mut FcFontSet;
    fn FcFontRenderPrepare(config: *mut c_void, pat: *mut c_void, font: *mut c_void) -> *mut c_void;
    fn FcFontSetDestroy(s: *mut FcFontSet);
    fn FcPatternDestroy(p: *mut c_void);
    fn FcPatternGetString(p: *mut c_void, object: *const c_char, n: c_int, s: *mut *const c_char) -> c_int;
    fn FcPatternGetDouble(p: *mut c_void, object: *const c_char, n: c_int, d: *mut c_double) -> c_int;
    fn FcPatternGetInteger(p: *mut c_void, object: *const c_char, n: c_int, i: *mut c_int) -> c_int;
    fn FcPatternGetBool(p: *mut c_void, object: *const c_char, n: c_int, b: *mut c_int) -> c_int;
    fn FcPatternGetMatrix(p: *mut c_void, object: *const c_char, n: c_int, m: *mut *const FcMatrix) -> c_int;
    fn FcPatternGetCharSet(p: *mut c_void, object: *const c_char, n: c_int, c: *mut *mut c_void) -> c_int;
    fn FcCharSetHasChar(fcs: *const c_void, ucs4: u32) -> c_int;
}

fn key(name: &str) -> CString {
    CString::new(name).unwrap_or_default()
}

/// A fontconfig pattern this process owns (destroyed when dropped).
#[derive(Debug)]
pub struct Pattern(*mut c_void);

/// What a font's rendering settings are read through: a fontconfig match, or a table in the tests.
pub trait Settings {
    /// A boolean property, or None.
    fn boolean(&self, key: &str) -> Option<bool>;
    /// An integer property, or None.
    fn integer(&self, key: &str) -> Option<i64>;
}

impl Pattern {
    /// A string property, or None when the pattern has none.
    #[must_use]
    pub fn string(&self, name: &str) -> Option<String> {
        self.string_at(name, 0)
    }

    fn string_at(&self, name: &str, n: c_int) -> Option<String> {
        let mut value: *const c_char = ptr::null();
        // SAFETY: a live pattern, a NUL-terminated key and an out pointer; the string belongs to the pattern.
        let found = unsafe { FcPatternGetString(self.0, key(name).as_ptr(), n, &raw mut value) };
        if found != FC_RESULT_MATCH || value.is_null() {
            return None;
        }
        // SAFETY: fontconfig returned a NUL-terminated string that lives as long as the pattern.
        Some(unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
    }

    /// Every value of a string property (fontfeatures has one per feature).
    #[must_use]
    pub fn strings(&self, name: &str) -> Vec<String> {
        let mut found = Vec::new();
        while let Some(value) = self.string_at(name, c_int::try_from(found.len()).unwrap_or(c_int::MAX)) {
            found.push(value);
        }
        found
    }

    /// A double property, or None.
    #[must_use]
    pub fn double(&self, name: &str) -> Option<f64> {
        let mut value: c_double = 0.0;
        // SAFETY: a live pattern, a key and an out pointer.
        let found = unsafe { FcPatternGetDouble(self.0, key(name).as_ptr(), 0, &raw mut value) };
        (found == FC_RESULT_MATCH).then_some(value)
    }

    /// A matrix property (xx, xy, yx, yy), or None.
    #[must_use]
    pub fn matrix(&self, name: &str) -> Option<(f64, f64, f64, f64)> {
        let mut value: *const FcMatrix = ptr::null();
        // SAFETY: a live pattern, a key and an out pointer; the matrix belongs to the pattern.
        let found = unsafe { FcPatternGetMatrix(self.0, key(name).as_ptr(), 0, &raw mut value) };
        if found != FC_RESULT_MATCH {
            return None;
        }
        // SAFETY: fontconfig returned a matrix that lives as long as the pattern (or null, handled by as_ref).
        unsafe { value.as_ref() }.map(|m| (m.xx, m.xy, m.yx, m.yy))
    }

    /// Whether the charset property `name` holds `codepoint` (false when there is no charset).
    #[must_use]
    pub fn has_char(&self, name: &str, codepoint: u32) -> bool {
        let mut charset: *mut c_void = ptr::null_mut();
        // SAFETY: a live pattern, a key and an out pointer; the charset belongs to the pattern.
        let found = unsafe { FcPatternGetCharSet(self.0, key(name).as_ptr(), 0, &raw mut charset) };
        // SAFETY: a charset fontconfig returned.
        found == FC_RESULT_MATCH && unsafe { FcCharSetHasChar(charset, codepoint) } != 0
    }
}

impl Settings for Pattern {
    fn boolean(&self, name: &str) -> Option<bool> {
        let mut value: c_int = 0;
        // SAFETY: a live pattern, a key and an out pointer.
        let found = unsafe { FcPatternGetBool(self.0, key(name).as_ptr(), 0, &raw mut value) };
        (found == FC_RESULT_MATCH).then_some(value != 0)
    }

    fn integer(&self, name: &str) -> Option<i64> {
        let mut value: c_int = 0;
        // SAFETY: a live pattern, a key and an out pointer.
        let found = unsafe { FcPatternGetInteger(self.0, key(name).as_ptr(), 0, &raw mut value) };
        (found == FC_RESULT_MATCH).then_some(i64::from(value))
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        // SAFETY: this process owns the pattern and frees it once.
        unsafe { FcPatternDestroy(self.0) };
    }
}

/// Find fonts as fcft does: parse `family`, add `doubles`, substitute, sort; the candidates, best first.
///
/// Each candidate is already render-prepared against the base pattern (`FcFontRenderPrepare`), as fcft does.
///
/// # Errors
/// fontconfig cannot parse the name, substitute it, or match it.
pub fn sorted_fonts(family: &str, doubles: &[(&str, f64)]) -> Result<Vec<Pattern>, NativeError> {
    let name = CString::new(family).map_err(|_| NativeError(format!("a font name has a NUL: {family:?}")))?;
    // SAFETY: a NUL-terminated name; the pattern returned is owned here.
    let base = unsafe { FcNameParse(name.as_ptr()) };
    if base.is_null() {
        return Err(NativeError(format!(
            "fontconfig cannot parse the font name {}",
            neodesk_core::pyrepr::string(family)
        )));
    }
    let base = Pattern(base);
    for (name, value) in doubles {
        // SAFETY: the live base pattern and a key.
        unsafe { FcPatternAddDouble(base.0, key(name).as_ptr(), *value) };
    }
    // SAFETY: the default configuration and the live base pattern.
    if unsafe { FcConfigSubstitute(ptr::null_mut(), base.0, FC_MATCH_PATTERN) } == 0 {
        return Err(NativeError(format!("fontconfig could not substitute {}", neodesk_core::pyrepr::string(family))));
    }
    // SAFETY: the live base pattern.
    unsafe { FcDefaultSubstitute(base.0) };
    let mut result: c_int = 0;
    // SAFETY: the default configuration, the live base pattern, no charset wanted, an out pointer.
    let found = unsafe { FcFontSort(ptr::null_mut(), base.0, 1, ptr::null_mut(), &raw mut result) };
    if result != FC_RESULT_MATCH || found.is_null() {
        return Err(NativeError(format!("no font matches {}", neodesk_core::pyrepr::string(family))));
    }
    // SAFETY: fontconfig returned a font set of `nfont` patterns; it is destroyed below, after preparing each.
    let fonts = unsafe { &*found };
    let mut prepared = Vec::new();
    for i in 0..usize::try_from(fonts.nfont).unwrap_or(0) {
        // SAFETY: `i` is within the set; the prepared pattern is a new one owned here.
        let pattern = unsafe { FcFontRenderPrepare(ptr::null_mut(), base.0, *fonts.fonts.add(i)) };
        if !pattern.is_null() {
            prepared.push(Pattern(pattern));
        }
    }
    // SAFETY: the set fontconfig returned, freed once.
    unsafe { FcFontSetDestroy(found) };
    Ok(prepared)
}

// --- FreeType --------------------------------------------------------------------------------------------------------

/// `FT_LOAD_DEFAULT`.
pub const FT_LOAD_DEFAULT: i64 = 0;
/// `FT_LOAD_NO_HINTING`.
pub const FT_LOAD_NO_HINTING: i64 = 1 << 1;
/// `FT_LOAD_NO_BITMAP`.
pub const FT_LOAD_NO_BITMAP: i64 = 1 << 3;
/// `FT_LOAD_FORCE_AUTOHINT`.
pub const FT_LOAD_FORCE_AUTOHINT: i64 = 1 << 5;
/// `FT_LOAD_MONOCHROME`.
pub const FT_LOAD_MONOCHROME: i64 = 1 << 12;
/// `FT_LOAD_COLOR`.
pub const FT_LOAD_COLOR: i64 = 1 << 20;
/// `FT_RENDER_MODE_NORMAL`.
pub const FT_RENDER_MODE_NORMAL: i64 = 0;
/// `FT_RENDER_MODE_LIGHT`.
pub const FT_RENDER_MODE_LIGHT: i64 = 1;
/// `FT_RENDER_MODE_MONO`.
pub const FT_RENDER_MODE_MONO: i64 = 2;
/// `FT_RENDER_MODE_LCD`.
pub const FT_RENDER_MODE_LCD: i64 = 3;
/// `FT_RENDER_MODE_LCD_V`.
pub const FT_RENDER_MODE_LCD_V: i64 = 4;
const FT_FACE_FLAG_KERNING: c_long = 1 << 6;
const FT_KERNING_DEFAULT: c_uint = 0;
const FT_PIXEL_MODE_MONO: u8 = 1;
const FT_PIXEL_MODE_GRAY: u8 = 2;
const FT_GLYPH_FORMAT_BITMAP: c_int = i32::from_be_bytes(*b"bits");
/// fcft sets char sizes in pixels by giving FreeType 72 dpi, so a point is a pixel.
const TT_DPI: c_uint = 72;

/// `FT_LOAD_TARGET_(mode)`.
#[must_use]
pub const fn ft_load_target(mode: i64) -> i64 {
    (mode & 15) << 16
}

#[repr(C)]
struct FtGeneric {
    data: *mut c_void,
    finalizer: *mut c_void,
}

#[repr(C)]
struct FtVector {
    x: c_long,
    y: c_long,
}

#[repr(C)]
struct FtBBox {
    x_min: c_long,
    y_min: c_long,
    x_max: c_long,
    y_max: c_long,
}

#[repr(C)]
struct FtMatrix {
    xx: c_long,
    xy: c_long,
    yx: c_long,
    yy: c_long,
}

#[repr(C)]
struct FtBitmap {
    rows: c_uint,
    width: c_uint,
    pitch: c_int,
    buffer: *mut u8,
    num_grays: c_ushort,
    pixel_mode: u8,
    palette_mode: u8,
    palette: *mut c_void,
}

#[repr(C)]
struct FtGlyphMetrics {
    width: c_long,
    height: c_long,
    hori_bearing_x: c_long,
    hori_bearing_y: c_long,
    hori_advance: c_long,
    vert_bearing_x: c_long,
    vert_bearing_y: c_long,
    vert_advance: c_long,
}

/// The public head of `FT_GlyphSlotRec` (read only).
#[repr(C)]
struct FtGlyphSlot {
    library: *mut c_void,
    face: *mut c_void,
    next: *mut c_void,
    glyph_index: c_uint,
    generic: FtGeneric,
    metrics: FtGlyphMetrics,
    linear_hori_advance: c_long,
    linear_vert_advance: c_long,
    advance: FtVector,
    format: c_int,
    bitmap: FtBitmap,
    bitmap_left: c_int,
    bitmap_top: c_int,
}

#[repr(C)]
struct FtSizeMetrics {
    x_ppem: c_ushort,
    y_ppem: c_ushort,
    x_scale: c_long,
    y_scale: c_long,
    ascender: c_long,
    descender: c_long,
    height: c_long,
    max_advance: c_long,
}

#[repr(C)]
struct FtSize {
    face: *mut c_void,
    generic: FtGeneric,
    metrics: FtSizeMetrics,
}

/// The public head of `FT_FaceRec` (read only).
#[repr(C)]
struct FtFace {
    num_faces: c_long,
    face_index: c_long,
    face_flags: c_long,
    style_flags: c_long,
    num_glyphs: c_long,
    family_name: *const c_char,
    style_name: *const c_char,
    num_fixed_sizes: c_int,
    available_sizes: *mut c_void,
    num_charmaps: c_int,
    charmaps: *mut c_void,
    generic: FtGeneric,
    bbox: FtBBox,
    units_per_em: c_ushort,
    ascender: i16,
    descender: i16,
    height: i16,
    max_advance_width: i16,
    max_advance_height: i16,
    underline_position: i16,
    underline_thickness: i16,
    glyph: *mut FtGlyphSlot,
    size: *mut FtSize,
}

#[link(name = "freetype")]
unsafe extern "C" {
    fn FT_Init_FreeType(library: *mut *mut c_void) -> c_int;
    fn FT_New_Face(library: *mut c_void, path: *const c_char, index: c_long, face: *mut *mut FtFace) -> c_int;
    fn FT_Done_Face(face: *mut FtFace) -> c_int;
    fn FT_Set_Char_Size(face: *mut FtFace, width: c_long, height: c_long, h_dpi: c_uint, v_dpi: c_uint) -> c_int;
    fn FT_Set_Transform(face: *mut FtFace, matrix: *const FtMatrix, delta: *const c_void);
    fn FT_Load_Glyph(face: *mut FtFace, index: c_uint, flags: i32) -> c_int;
    fn FT_Render_Glyph(slot: *mut FtGlyphSlot, mode: c_int) -> c_int;
    fn FT_GlyphSlot_Embolden(slot: *mut FtGlyphSlot);
    fn FT_Get_Char_Index(face: *mut FtFace, code: c_ulong) -> c_uint;
    fn FT_Get_Kerning(face: *mut FtFace, left: c_uint, right: c_uint, mode: c_uint, kerning: *mut FtVector) -> c_int;
}

thread_local! {
    /// FreeType's library, started on first use (the power menu draws on the main thread only).
    static FT_LIBRARY: Cell<*mut c_void> = const { Cell::new(ptr::null_mut()) };
}

fn ft_check(error: c_int, what: &str) -> Result<(), NativeError> {
    if error == 0 { Ok(()) } else { Err(NativeError(format!("FreeType could not {what} (error {error})"))) }
}

/// A rendered glyph's bitmap as FreeType left it in the face's slot.
pub struct SlotBitmap {
    /// Its rows of coverage, `pitch` bytes apart (gray: a byte per pixel; mono: a bit per pixel).
    pub rows: Vec<Vec<u8>>,
    /// Width and height in pixels.
    pub size: (u32, u32),
    /// Gray or mono.
    pub mono: bool,
    /// Left edge relative to the pen, top edge above the baseline.
    pub left_top: (i32, i32),
    /// The pen's advance (26.6).
    pub advance_x: i64,
}

/// FreeType's size metrics and the face's underline, as fcft reads them.
#[derive(Debug, Clone, Copy)]
pub struct FaceMetrics {
    /// 16.16.
    pub y_scale: i64,
    /// 26.6 (each).
    pub ascender: i64,
    /// 26.6.
    pub descender: i64,
    /// 26.6.
    pub height: i64,
    /// 26.6.
    pub max_advance: i64,
    /// Font units.
    pub underline_position: i64,
    /// Font units.
    pub underline_thickness: i64,
}

/// One FreeType face (closed when dropped).
pub struct FtFaceHandle(*mut FtFace);

impl FtFaceHandle {
    /// Open face `index` of the font file at `path`, at `pixel_size` pixels (FreeType is started on first use).
    ///
    /// # Errors
    /// FreeType cannot start, open the file or size it.
    pub fn open(path: &str, index: i64, pixel_size: f64) -> Result<Self, NativeError> {
        let library = FT_LIBRARY.with(|cell| {
            if cell.get().is_null() {
                let mut library: *mut c_void = ptr::null_mut();
                // SAFETY: an out pointer; the library is kept for the life of the process.
                ft_check(unsafe { FT_Init_FreeType(&raw mut library) }, "start")?;
                cell.set(library);
            }
            Ok::<_, NativeError>(cell.get())
        })?;
        let file = CString::new(path).map_err(|_| NativeError(format!("a font path has a NUL: {path}")))?;
        let mut face: *mut FtFace = ptr::null_mut();
        // SAFETY: the started library, a NUL-terminated path and an out pointer; the face is owned here.
        ft_check(
            unsafe { FT_New_Face(library, file.as_ptr(), c_long::try_from(index).unwrap_or(0), &raw mut face) },
            &format!("open {path}"),
        )?;
        let opened = Self(face);
        #[allow(clippy::cast_possible_truncation)] // a pixel size in 26.6, as fcft truncates it
        let width = (pixel_size * 64.0) as c_long;
        // SAFETY: the open face.
        ft_check(unsafe { FT_Set_Char_Size(face, width, 0, TT_DPI, TT_DPI) }, &format!("size {path}"))?;
        Ok(opened)
    }

    /// Transform every glyph by a 16.16 matrix (synthetic oblique).
    pub fn set_transform(&self, matrix: (i64, i64, i64, i64)) {
        let (xx, xy, yx, yy) = matrix;
        let native = FtMatrix {
            xx: c_long::try_from(xx).unwrap_or(0),
            xy: c_long::try_from(xy).unwrap_or(0),
            yx: c_long::try_from(yx).unwrap_or(0),
            yy: c_long::try_from(yy).unwrap_or(0),
        };
        // SAFETY: the open face and a matrix FreeType copies.
        unsafe { FT_Set_Transform(self.0, &raw const native, ptr::null()) };
    }

    /// The face's size metrics and underline.
    #[must_use]
    #[allow(clippy::useless_conversion)] // `c_long` is 32 bits on some targets
    pub fn metrics(&self) -> FaceMetrics {
        // SAFETY: the open face; FreeType keeps its size object for as long as the face.
        let face = unsafe { &*self.0 };
        // SAFETY: a sized face has a size object.
        let size = unsafe { &(*face.size).metrics };
        FaceMetrics {
            y_scale: i64::from(size.y_scale),
            ascender: i64::from(size.ascender),
            descender: i64::from(size.descender),
            height: i64::from(size.height),
            max_advance: i64::from(size.max_advance),
            underline_position: i64::from(face.underline_position),
            underline_thickness: i64::from(face.underline_thickness),
        }
    }

    /// FreeType's glyph index for `codepoint` (0: none).
    #[must_use]
    pub fn char_index(&self, codepoint: u32) -> u32 {
        // SAFETY: the open face.
        unsafe { FT_Get_Char_Index(self.0, c_ulong::from(codepoint)) }
    }

    /// The kern-table adjustment between two glyphs (26.6; 0 without kerning or on an error).
    #[must_use]
    #[allow(clippy::useless_conversion)] // `c_long` is 32 bits on some targets
    pub fn kerning(&self, left: u32, right: u32) -> i64 {
        // SAFETY: the open face.
        if unsafe { (*self.0).face_flags } & FT_FACE_FLAG_KERNING == 0 {
            return 0;
        }
        let mut vector = FtVector { x: 0, y: 0 };
        // SAFETY: the open face and an out vector.
        if unsafe { FT_Get_Kerning(self.0, left, right, FT_KERNING_DEFAULT, &raw mut vector) } != 0 {
            return 0;
        }
        i64::from(vector.x)
    }

    /// Load glyph `index` with `flags`, embolden it if asked, render it in `mode` unless it is a bitmap already.
    ///
    /// # Errors
    /// FreeType cannot load or render it, or left a bitmap in a mode fcft does not draw.
    #[allow(clippy::useless_conversion)] // `c_long` is 32 bits on some targets
    pub fn render(&self, index: u32, flags: i64, mode: i64, embolden: bool) -> Result<SlotBitmap, NativeError> {
        #[allow(clippy::cast_possible_truncation)] // load flags fit in 32 bits
        // SAFETY: the open face.
        ft_check(unsafe { FT_Load_Glyph(self.0, index, flags as i32) }, &format!("load glyph {index}"))?;
        // SAFETY: a loaded face has its glyph slot.
        let slot = unsafe { (*self.0).glyph };
        if embolden {
            // SAFETY: the face's slot, holding the glyph just loaded.
            unsafe { FT_GlyphSlot_Embolden(slot) };
        }
        // SAFETY: as above.
        if unsafe { (*slot).format } != FT_GLYPH_FORMAT_BITMAP {
            #[allow(clippy::cast_possible_truncation)] // a render mode
            // SAFETY: the face's slot.
            ft_check(unsafe { FT_Render_Glyph(slot, mode as c_int) }, &format!("render glyph {index}"))?;
        }
        // SAFETY: the slot holds a rendered bitmap now.
        let found = unsafe { &*slot };
        let bitmap = &found.bitmap;
        let pitch = bitmap.pitch.unsigned_abs() as usize;
        let rows: Vec<Vec<u8>> = (0..bitmap.rows as usize)
            .map(|row| {
                // SAFETY: FreeType's buffer holds `rows` rows of `|pitch|` bytes (from the top: fcft reads it so).
                unsafe { std::slice::from_raw_parts(bitmap.buffer.add(row * pitch), pitch) }.to_vec()
            })
            .collect();
        let mono = match bitmap.pixel_mode {
            FT_PIXEL_MODE_GRAY => false,
            FT_PIXEL_MODE_MONO => true,
            _ if bitmap.width == 0 || bitmap.rows == 0 => false,
            other => return Err(NativeError(format!("unexpected glyph bitmap mode {other}"))),
        };
        Ok(SlotBitmap {
            rows,
            size: (bitmap.width, bitmap.rows),
            mono,
            left_top: (found.bitmap_left, found.bitmap_top),
            advance_x: i64::from(found.advance.x),
        })
    }
}

impl Drop for FtFaceHandle {
    fn drop(&mut self) {
        // SAFETY: the face is owned here (HarfBuzz holds its own reference) and closed once.
        unsafe { FT_Done_Face(self.0) };
    }
}

// --- HarfBuzz --------------------------------------------------------------------------------------------------------

#[repr(C)]
struct HbGlyphInfo {
    codepoint: u32,
    mask: u32,
    cluster: u32,
    var1: u32,
    var2: u32,
}

#[repr(C)]
struct HbGlyphPosition {
    x_advance: i32,
    y_advance: i32,
    x_offset: i32,
    y_offset: i32,
    var: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct HbFeature {
    tag: u32,
    value: u32,
    start: c_uint,
    end: c_uint,
}

#[link(name = "harfbuzz")]
unsafe extern "C" {
    fn hb_ft_font_create_referenced(face: *mut FtFace) -> *mut c_void;
    fn hb_font_destroy(font: *mut c_void);
    fn hb_buffer_create() -> *mut c_void;
    fn hb_buffer_destroy(buffer: *mut c_void);
    fn hb_buffer_add_utf32(buffer: *mut c_void, text: *const u32, length: c_int, offset: c_uint, item: c_int);
    fn hb_buffer_guess_segment_properties(buffer: *mut c_void);
    fn hb_buffer_get_script(buffer: *mut c_void) -> u32;
    fn hb_buffer_clear_contents(buffer: *mut c_void);
    fn hb_buffer_get_length(buffer: *mut c_void) -> c_uint;
    fn hb_buffer_get_glyph_infos(buffer: *mut c_void, length: *mut c_uint) -> *const HbGlyphInfo;
    fn hb_buffer_get_glyph_positions(buffer: *mut c_void, length: *mut c_uint) -> *const HbGlyphPosition;
    fn hb_shape(font: *mut c_void, buffer: *mut c_void, features: *const HbFeature, count: c_uint);
    fn hb_feature_from_string(text: *const c_char, length: c_int, feature: *mut HbFeature) -> c_int;
}

/// One glyph HarfBuzz placed: its glyph index, the text index it came from, and its 26.6 position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shaped {
    /// The glyph index.
    pub index: u32,
    /// The index of the character it came from.
    pub cluster: u32,
    /// 26.6.
    pub x_advance: i32,
    /// 26.6.
    pub y_advance: i32,
    /// 26.6.
    pub x_offset: i32,
    /// 26.6.
    pub y_offset: i32,
}

/// A face's HarfBuzz font and a buffer to shape with (freed when dropped).
pub struct Shaper {
    font: *mut c_void,
    buffer: *mut c_void,
}

fn length(text: &[u32]) -> c_int {
    c_int::try_from(text.len()).unwrap_or(c_int::MAX)
}

impl Shaper {
    /// HarfBuzz's FreeType font for `face` (which it keeps a reference to) and a buffer.
    ///
    /// # Errors
    /// HarfBuzz could not make them.
    pub fn new(face: &FtFaceHandle, path: &str) -> Result<Self, NativeError> {
        // SAFETY: the open face; HarfBuzz takes its own reference to it.
        let font = unsafe { hb_ft_font_create_referenced(face.0) };
        // SAFETY: no arguments.
        let buffer = unsafe { hb_buffer_create() };
        let shaper = Self { font, buffer };
        if font.is_null() || buffer.is_null() {
            return Err(NativeError(format!("HarfBuzz could not open {path}")));
        }
        Ok(shaper)
    }

    /// HarfBuzz's guess of the script of `text[start]` (fcft merges graphemes by it).
    #[must_use]
    pub fn script(&self, text: &[u32], start: usize) -> u32 {
        let offset = c_uint::try_from(start).unwrap_or(c_uint::MAX);
        // SAFETY: the live buffer and the text, which HarfBuzz copies.
        unsafe {
            hb_buffer_add_utf32(self.buffer, text.as_ptr(), length(text), offset, 1);
            hb_buffer_guess_segment_properties(self.buffer);
            let script = hb_buffer_get_script(self.buffer);
            hb_buffer_clear_contents(self.buffer);
            script
        }
    }

    /// Shape `text[start..start + count]` in its context, as fcft shapes a partial run, with `features`.
    #[must_use]
    pub fn shape(&self, text: &[u32], start: usize, count: usize, features: &[String]) -> Vec<Shaped> {
        let mut parsed: Vec<HbFeature> = Vec::with_capacity(features.len());
        for feature in features {
            let mut found = HbFeature::default();
            let Ok(name) = CString::new(feature.as_str()) else { continue };
            // SAFETY: a NUL-terminated feature string (length -1) and an out feature.
            if unsafe { hb_feature_from_string(name.as_ptr(), -1, &raw mut found) } != 0 {
                parsed.push(found);
            }
        }
        let offset = c_uint::try_from(start).unwrap_or(c_uint::MAX);
        let item = c_int::try_from(count).unwrap_or(c_int::MAX);
        // SAFETY: the live font and buffer; HarfBuzz copies the text and the features; the glyph arrays it returns
        // hold `total` entries and live until the buffer is cleared, after they are copied.
        unsafe {
            hb_buffer_add_utf32(self.buffer, text.as_ptr(), length(text), offset, item);
            hb_buffer_guess_segment_properties(self.buffer);
            hb_shape(self.font, self.buffer, parsed.as_ptr(), c_uint::try_from(parsed.len()).unwrap_or(0));
            let total = hb_buffer_get_length(self.buffer) as usize;
            let infos = hb_buffer_get_glyph_infos(self.buffer, ptr::null_mut());
            let positions = hb_buffer_get_glyph_positions(self.buffer, ptr::null_mut());
            let shaped = (0..total)
                .map(|i| {
                    let (info, position) = (&*infos.add(i), &*positions.add(i));
                    Shaped {
                        index: info.codepoint,
                        cluster: info.cluster,
                        x_advance: position.x_advance,
                        y_advance: position.y_advance,
                        x_offset: position.x_offset,
                        y_offset: position.y_offset,
                    }
                })
                .collect();
            hb_buffer_clear_contents(self.buffer);
            shaped
        }
    }
}

impl Drop for Shaper {
    fn drop(&mut self) {
        // SAFETY: both were made here (or are null) and are freed once; HarfBuzz accepts null.
        unsafe {
            hb_buffer_destroy(self.buffer);
            hb_font_destroy(self.font);
        }
    }
}

// --- pixman ----------------------------------------------------------------------------------------------------------

/// `PIXMAN_a8r8g8b8`.
pub const PIXMAN_A8R8G8B8: u32 = 0x2002_8888;
/// `PIXMAN_a8`.
pub const PIXMAN_A8: u32 = 0x0801_8000;
/// `PIXMAN_OP_SRC`.
pub const PIXMAN_OP_SRC: c_int = 1;
/// `PIXMAN_OP_OVER`.
pub const PIXMAN_OP_OVER: c_int = 3;
const PIXMAN_FILTER_BILINEAR: c_int = 4;

/// `pixman_color_t`: 16-bit premultiplied channels.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixmanColor {
    /// Red.
    pub red: u16,
    /// Green.
    pub green: u16,
    /// Blue.
    pub blue: u16,
    /// Alpha.
    pub alpha: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PixmanBox32 {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

#[repr(C)]
struct PixmanRectangle16 {
    x: i16,
    y: i16,
    width: u16,
    height: u16,
}

#[repr(C)]
struct PixmanRegion32 {
    extents: PixmanBox32,
    data: *mut c_void,
}

#[repr(C)]
struct PixmanTransform {
    matrix: [[i32; 3]; 3],
}

#[repr(C)]
struct PixmanFTransform {
    m: [[c_double; 3]; 3],
}

#[link(name = "pixman-1")]
unsafe extern "C" {
    fn pixman_image_create_bits(format: u32, width: c_int, height: c_int, bits: *mut u32, stride: c_int)
    -> *mut c_void;
    fn pixman_image_create_solid_fill(color: *const PixmanColor) -> *mut c_void;
    fn pixman_image_unref(image: *mut c_void) -> c_int;
    fn pixman_image_get_data(image: *mut c_void) -> *mut u32;
    fn pixman_image_get_stride(image: *mut c_void) -> c_int;
    fn pixman_image_fill_boxes(
        op: c_int,
        dest: *mut c_void,
        color: *const PixmanColor,
        count: c_int,
        boxes: *const PixmanBox32,
    ) -> c_int;
    fn pixman_image_fill_rectangles(
        op: c_int,
        dest: *mut c_void,
        color: *const PixmanColor,
        count: c_int,
        rects: *const PixmanRectangle16,
    ) -> c_int;
    fn pixman_image_composite32(
        op: c_int,
        src: *mut c_void,
        mask: *mut c_void,
        dest: *mut c_void,
        src_x: i32,
        src_y: i32,
        mask_x: i32,
        mask_y: i32,
        dest_x: i32,
        dest_y: i32,
        width: i32,
        height: i32,
    );
    fn pixman_image_set_transform(image: *mut c_void, transform: *const PixmanTransform) -> c_int;
    fn pixman_image_set_filter(image: *mut c_void, filter: c_int, params: *const c_void, count: c_int) -> c_int;
    fn pixman_f_transform_init_scale(t: *mut PixmanFTransform, sx: c_double, sy: c_double);
    fn pixman_transform_from_pixman_f_transform(t: *mut PixmanTransform, ft: *const PixmanFTransform) -> c_int;
    fn pixman_region32_init_rects(region: *mut PixmanRegion32, boxes: *const PixmanBox32, count: c_int) -> c_int;
    fn pixman_region32_rectangles(region: *mut PixmanRegion32, count: *mut c_int) -> *const PixmanBox32;
    fn pixman_region32_fini(region: *mut PixmanRegion32);
}

/// A pixman image this process owns; its pixels live in `memory` (or in pixman's own zeroed buffer).
pub struct Image {
    handle: *mut c_void,
    /// Width in pixels (0 for a solid fill).
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    _memory: Option<Vec<u32>>,
}

impl Image {
    /// A `width` x `height` image, cleared (as fuzzel's are).
    ///
    /// # Errors
    /// pixman could not make it.
    pub fn new(format: u32, width: i32, height: i32) -> Result<Self, NativeError> {
        // SAFETY: pixman allocates and owns the pixels.
        let handle = unsafe { pixman_image_create_bits(format, width, height, ptr::null_mut(), 0) };
        Self::made(handle, width, height, None)
    }

    /// An A8 image over `bytes`, `stride` bytes a row (a multiple of 4).
    ///
    /// # Errors
    /// pixman could not make it.
    pub fn a8(bytes: &[u8], width: i32, height: i32, stride: usize) -> Result<Self, NativeError> {
        let mut memory = vec![0_u32; bytes.len().div_ceil(4)];
        for (i, chunk) in bytes.chunks(4).enumerate() {
            let mut word = [0_u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            memory[i] = u32::from_ne_bytes(word);
        }
        let stride = c_int::try_from(stride).unwrap_or(0);
        // SAFETY: `memory` holds `height` rows of `stride` bytes and lives as long as the image (it is kept with it).
        let handle = unsafe { pixman_image_create_bits(PIXMAN_A8, width, height, memory.as_mut_ptr(), stride) };
        Self::made(handle, width, height, Some(memory))
    }

    fn made(handle: *mut c_void, width: i32, height: i32, memory: Option<Vec<u32>>) -> Result<Self, NativeError> {
        if handle.is_null() {
            return Err(NativeError(format!("pixman could not create a {width}x{height} image")));
        }
        Ok(Self { handle, width, height, _memory: memory })
    }

    /// A solid-fill source image.
    ///
    /// # Errors
    /// pixman could not make it.
    pub fn solid(color: PixmanColor) -> Result<Self, NativeError> {
        // SAFETY: pixman copies the colour.
        let handle = unsafe { pixman_image_create_solid_fill(&raw const color) };
        if handle.is_null() {
            return Err(NativeError("pixman could not create a solid fill".to_owned()));
        }
        Ok(Self { handle, width: 0, height: 0, _memory: None })
    }

    /// Bytes per row.
    #[must_use]
    pub fn stride(&self) -> usize {
        // SAFETY: the live image.
        usize::try_from(unsafe { pixman_image_get_stride(self.handle) }).unwrap_or(0)
    }

    /// The image's rows, `stride` bytes each.
    #[must_use]
    pub fn pixels(&self) -> Vec<u8> {
        let length = self.stride() * usize::try_from(self.height).unwrap_or(0);
        // SAFETY: the live image's buffer holds `height` rows of `stride` bytes.
        unsafe { std::slice::from_raw_parts(pixman_image_get_data(self.handle).cast::<u8>(), length) }.to_vec()
    }

    /// Sample this image `factor` times smaller, bilinearly (fuzzel's 2x supersampled rounded corners).
    pub fn scale_down(&self, factor: i32) {
        let mut f_transform = PixmanFTransform { m: [[0.0; 3]; 3] };
        let mut transform = PixmanTransform { matrix: [[0; 3]; 3] };
        // SAFETY: out structures and the live image; pixman copies the transform.
        unsafe {
            pixman_f_transform_init_scale(&raw mut f_transform, f64::from(factor), f64::from(factor));
            pixman_transform_from_pixman_f_transform(&raw mut transform, &raw const f_transform);
            pixman_image_set_transform(self.handle, &raw const transform);
            pixman_image_set_filter(self.handle, PIXMAN_FILTER_BILINEAR, ptr::null(), 0);
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: this process holds one reference, dropped once.
        unsafe { pixman_image_unref(self.handle) };
    }
}

/// `fill_region32`: fill the union of `boxes` (x1, y1, x2, y2), through a pixman region as fuzzel does.
pub fn fill_boxes(op: c_int, dest: &Image, color: PixmanColor, boxes: &[(i32, i32, i32, i32)]) {
    let native: Vec<PixmanBox32> = boxes.iter().map(|&(x1, y1, x2, y2)| PixmanBox32 { x1, y1, x2, y2 }).collect();
    let mut region = PixmanRegion32 { extents: PixmanBox32::default(), data: ptr::null_mut() };
    let mut count: c_int = 0;
    // SAFETY: the boxes are copied into the region, whose rectangles are read before it is finished.
    unsafe {
        pixman_region32_init_rects(&raw mut region, native.as_ptr(), c_int::try_from(native.len()).unwrap_or(0));
        let rects = pixman_region32_rectangles(&raw mut region, &raw mut count);
        pixman_image_fill_boxes(op, dest.handle, &raw const color, count, rects);
        pixman_region32_fini(&raw mut region);
    }
}

/// `pixman_image_fill_rectangles` with one (x, y, width, height) rectangle (16-bit, as fuzzel passes it).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // C's conversions to the 16-bit rectangle
pub fn fill_rectangle(op: c_int, dest: &Image, color: PixmanColor, rect: (i32, i32, i32, i32)) {
    let (x, y, width, height) = rect;
    let native = PixmanRectangle16 { x: x as i16, y: y as i16, width: width as u16, height: height as u16 };
    // SAFETY: the live image; pixman reads the colour and the rectangle.
    unsafe { pixman_image_fill_rectangles(op, dest.handle, &raw const color, 1, &raw const native) };
}

/// `pixman_image_composite32` from the sources' origin into `box` (x, y, width, height) of `dest`.
pub fn composite(op: c_int, source: &Image, mask: Option<&Image>, dest: &Image, area: (i32, i32, i32, i32)) {
    let (x, y, width, height) = area;
    let mask = mask.map_or(ptr::null_mut(), |m| m.handle);
    // SAFETY: live images.
    unsafe { pixman_image_composite32(op, source.handle, mask, dest.handle, 0, 0, 0, 0, x, y, width, height) };
}
