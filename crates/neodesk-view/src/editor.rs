// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust built-in image markup, crop, and atomic-save engine for `neodesk-view`.
//!
//! All annotations and crop rectangles are stored in normalized image coordinates (`0.0..=1.0`) so overlays align
//! identically across every window size, zoom factor, and `HiDPI` scale, and bake at full native pixel resolution.

use std::fs;
use std::path::{Path, PathBuf};

use cairo::{Context, Format, ImageSurface, LineCap, LineJoin};
use gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::glib;

/// Active interactive editing tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTool {
    /// Freehand pen stroke.
    Pen,
    /// Straight vector arrow with arrowhead.
    Arrow,
    /// Rounded callout highlight box.
    Rect,
    /// Solid dark redaction block for hiding sensitive content.
    Redact,
    /// Interactive drag-to-crop rectangle.
    Crop,
}

/// Optional crop aspect-ratio constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropAspect {
    /// Unconstrained freeform rectangle.
    Free,
    /// 1:1 square.
    Square,
    /// 16:9 widescreen.
    Wide16x9,
    /// 4:3 classic photo.
    Photo4x3,
}

impl CropAspect {
    /// Display label shown in the crop toolbar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Square => "1:1",
            Self::Wide16x9 => "16:9",
            Self::Photo4x3 => "4:3",
        }
    }

    /// Target width/height ratio in image pixels, or `None` for freeform.
    #[must_use]
    pub const fn ratio(self) -> Option<f64> {
        match self {
            Self::Free => None,
            Self::Square => Some(1.0),
            Self::Wide16x9 => Some(16.0 / 9.0),
            Self::Photo4x3 => Some(4.0 / 3.0),
        }
    }
}

/// Curated frosted-glass markup colour swatch `(name, r, g, b)`.
pub const MARKUP_COLORS: [(&str, f64, f64, f64); 6] = [
    ("Rose Gold", 0.831, 0.580, 0.624),
    ("Crimson", 0.910, 0.365, 0.424),
    ("Amber", 0.949, 0.725, 0.314),
    ("Emerald", 0.361, 0.788, 0.561),
    ("Sky", 0.345, 0.651, 1.000),
    ("White", 0.973, 0.957, 0.949),
];

/// Stroke thickness presets `(label, normalized_thickness_at_1000px)`.
pub const STROKE_SIZES: [(&str, f64); 3] = [("Thin", 3.5), ("Medium", 7.0), ("Bold", 13.0)];

const MIN_CROP_FRAC: f64 = 0.03;

/// Normalized rectangle in `0.0..=1.0` image space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormRect {
    /// Left edge (`0.0..=1.0`).
    pub x: f64,
    /// Top edge (`0.0..=1.0`).
    pub y: f64,
    /// Width (`0.0..=1.0`).
    pub w: f64,
    /// Height (`0.0..=1.0`).
    pub h: f64,
}

impl NormRect {
    /// Build a clamped normalized rectangle from two drag endpoints `(x0, y0)` and `(x1, y1)`, optionally enforcing
    /// `aspect` on an image of pixel dimensions `(img_w, img_h)`.
    #[must_use]
    pub fn from_drag(x0: f64, y0: f64, x1: f64, y1: f64, aspect: CropAspect, img_w: f64, img_h: f64) -> Self {
        let sx = x0.clamp(0.0, 1.0);
        let sy = y0.clamp(0.0, 1.0);
        let mut ex = x1.clamp(0.0, 1.0);
        let mut ey = y1.clamp(0.0, 1.0);

        if let Some(ratio) = aspect.ratio()
            && img_w > 0.0
            && img_h > 0.0
        {
            let span_x = (ex - sx) * img_w;
            let span_y = (ey - sy) * img_h;
            let sign_x = if span_x < 0.0 { -1.0 } else { 1.0 };
            let sign_y = if span_y < 0.0 { -1.0 } else { 1.0 };
            let target_height = span_x.abs() / ratio;
            let target_width = span_y.abs() * ratio;
            if target_height <= span_y.abs() {
                ey = (sy + sign_y * (target_height / img_h)).clamp(0.0, 1.0);
            } else {
                ex = (sx + sign_x * (target_width / img_w)).clamp(0.0, 1.0);
            }
        }

        let x = sx.min(ex);
        let y = sy.min(ey);
        let w = (ex - sx).abs();
        let h = (ey - sy).abs();
        Self { x, y, w, h }
    }

    /// True if the rectangle is large enough to represent a meaningful crop or shape.
    #[must_use]
    pub fn is_valid(self) -> bool {
        self.w >= MIN_CROP_FRAC && self.h >= MIN_CROP_FRAC
    }

    /// Convert to integer pixel bounds `(x, y, width, height)` clamped safely inside `(img_w, img_h)`.
    #[must_use]
    pub fn to_pixels(self, img_w: i32, img_h: i32) -> (i32, i32, i32, i32) {
        let iw = f64::from(img_w.max(1));
        let ih = f64::from(img_h.max(1));
        #[allow(clippy::cast_possible_truncation)]
        let x = (self.x * iw).round().clamp(0.0, iw - 1.0) as i32;
        #[allow(clippy::cast_possible_truncation)]
        let y = (self.y * ih).round().clamp(0.0, ih - 1.0) as i32;
        #[allow(clippy::cast_possible_truncation)]
        let w = (self.w * iw).round().clamp(1.0, iw - f64::from(x)) as i32;
        #[allow(clippy::cast_possible_truncation)]
        let h = (self.h * ih).round().clamp(1.0, ih - f64::from(y)) as i32;
        (x, y, w, h)
    }
}

/// One vector annotation drawn onto the image in normalized `(0.0..=1.0)` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum Annotation {
    /// Freehand pen polyline.
    Pen {
        /// Ordered normalized points.
        points: Vec<(f64, f64)>,
        /// RGB colour `(0.0..=1.0)`.
        color: (f64, f64, f64),
        /// Stroke width in reference 1000px pixels.
        width: f64,
    },
    /// Straight vector arrow.
    Arrow {
        /// Start point.
        start: (f64, f64),
        /// End point (tip of arrowhead).
        end: (f64, f64),
        /// RGB colour.
        color: (f64, f64, f64),
        /// Stroke width in reference 1000px pixels.
        width: f64,
    },
    /// Callout rectangle.
    Rect {
        /// Normalized bounds.
        rect: NormRect,
        /// RGB colour.
        color: (f64, f64, f64),
        /// Stroke width in reference 1000px pixels.
        width: f64,
    },
    /// Solid opaque privacy redaction rectangle.
    Redact {
        /// Normalized bounds.
        rect: NormRect,
    },
}

/// Mutable in-memory editing session for the currently open image.
#[derive(Debug, Clone)]
pub struct EditorState {
    /// Whether the inline Markup & Crop toolbar is open.
    pub active: bool,
    /// Selected interactive tool.
    pub tool: EditTool,
    /// Active colour swatch index into [`MARKUP_COLORS`].
    pub color_idx: usize,
    /// Active stroke preset index into [`STROKE_SIZES`].
    pub stroke_idx: usize,
    /// Crop aspect ratio constraint.
    pub aspect: CropAspect,
    /// Committed annotations in draw order.
    pub annotations: Vec<Annotation>,
    /// Undone annotations available for redo.
    pub redo_stack: Vec<Annotation>,
    /// In-progress annotation while the user is dragging.
    pub draft: Option<Annotation>,
    /// Pending crop selection rectangle (applied when user clicks Apply Crop).
    pub crop: Option<NormRect>,
    /// Whether a crop or markup bake has modified the in-memory image since load/save.
    pub dirty: bool,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            active: false,
            tool: EditTool::Pen,
            color_idx: 0,
            stroke_idx: 1,
            aspect: CropAspect::Free,
            annotations: Vec::new(),
            redo_stack: Vec::new(),
            draft: None,
            crop: None,
            dirty: false,
        }
    }
}

impl EditorState {
    /// Active `(r, g, b)` markup colour.
    #[must_use]
    pub fn color(&self) -> (f64, f64, f64) {
        let (_, r, g, b) = MARKUP_COLORS[self.color_idx.min(MARKUP_COLORS.len() - 1)];
        (r, g, b)
    }

    /// Active reference stroke width.
    #[must_use]
    pub fn stroke_width(&self) -> f64 {
        STROKE_SIZES[self.stroke_idx.min(STROKE_SIZES.len() - 1)].1
    }

    /// Clear all edits when switching to another image.
    pub fn reset_for_new_image(&mut self) {
        self.annotations.clear();
        self.redo_stack.clear();
        self.draft = None;
        self.crop = None;
        self.dirty = false;
    }

    /// Commit `annotation` and clear redo history.
    pub fn push_annotation(&mut self, annotation: Annotation) {
        self.annotations.push(annotation);
        self.redo_stack.clear();
        self.dirty = true;
    }

    /// Undo the last committed annotation.
    pub fn undo(&mut self) -> bool {
        if let Some(last) = self.annotations.pop() {
            self.redo_stack.push(last);
            true
        } else {
            false
        }
    }

    /// Redo the most recently undone annotation.
    pub fn redo(&mut self) -> bool {
        if let Some(item) = self.redo_stack.pop() {
            self.annotations.push(item);
            self.dirty = true;
            true
        } else {
            false
        }
    }

    /// Clear all uncommitted markup and pending crop.
    pub fn clear_markup(&mut self) {
        self.annotations.clear();
        self.redo_stack.clear();
        self.draft = None;
        self.crop = None;
    }

    /// True if there are annotations or unsaved edits ready to bake/save.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.dirty || !self.annotations.is_empty() || self.crop.is_some_and(NormRect::is_valid)
    }
}

/// Compute the rendered fitted image rectangle `(x, y, w, h)` inside a viewport of `(view_w, view_h)` for an image of
/// intrinsic dimensions `(img_w, img_h)` when `ContentFit::ScaleDown` is active (or explicit `zoom`).
#[must_use]
pub fn image_rect_in_viewport(
    view_w: f64,
    view_h: f64,
    img_w: f64,
    img_h: f64,
    zoom: Option<f64>,
) -> (f64, f64, f64, f64) {
    if view_w <= 0.0 || view_h <= 0.0 || img_w <= 0.0 || img_h <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let scale = zoom.unwrap_or_else(|| (view_w / img_w).min(view_h / img_h).min(1.0));
    let w = img_w * scale;
    let h = img_h * scale;
    let x = ((view_w - w) / 2.0).max(0.0);
    let y = ((view_h - h) / 2.0).max(0.0);
    (x, y, w, h)
}

/// Draw a single [`Annotation`] onto Cairo context `cr` mapped into target rect `(ox, oy, rw, rh)`.
pub fn draw_annotation(cr: &Context, ann: &Annotation, ox: f64, oy: f64, rw: f64, rh: f64) {
    let scale = (rw.max(rh) / 1000.0).max(0.4);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    match ann {
        Annotation::Pen { points, color, width } => {
            let Some(&(fx, fy)) = points.first() else { return };
            cr.set_source_rgb(color.0, color.1, color.2);
            cr.set_line_width(width * scale);
            cr.move_to(ox + fx * rw, oy + fy * rh);
            if points.len() == 1 {
                cr.line_to(ox + fx * rw + 0.5, oy + fy * rh + 0.5);
            } else {
                for &(px, py) in points.iter().skip(1) {
                    cr.line_to(ox + px * rw, oy + py * rh);
                }
            }
            let _ = cr.stroke();
        }
        Annotation::Arrow { start, end, color, width } => {
            let x0 = ox + start.0 * rw;
            let y0 = oy + start.1 * rh;
            let x1 = ox + end.0 * rw;
            let y1 = oy + end.1 * rh;
            let lw = width * scale;
            cr.set_source_rgb(color.0, color.1, color.2);
            cr.set_line_width(lw);
            cr.move_to(x0, y0);
            cr.line_to(x1, y1);
            let _ = cr.stroke();

            let angle = (y1 - y0).atan2(x1 - x0);
            let head_len = (lw * 3.4).max(12.0);
            let spread = 0.52_f64;
            cr.move_to(x1, y1);
            cr.line_to(x1 - head_len * (angle - spread).cos(), y1 - head_len * (angle - spread).sin());
            cr.move_to(x1, y1);
            cr.line_to(x1 - head_len * (angle + spread).cos(), y1 - head_len * (angle + spread).sin());
            let _ = cr.stroke();
        }
        Annotation::Rect { rect, color, width } => {
            cr.set_source_rgb(color.0, color.1, color.2);
            cr.set_line_width(width * scale);
            cr.rectangle(ox + rect.x * rw, oy + rect.y * rh, rect.w * rw, rect.h * rh);
            let _ = cr.stroke();
        }
        Annotation::Redact { rect } => {
            cr.set_source_rgb(0.06, 0.04, 0.05);
            cr.rectangle(ox + rect.x * rw, oy + rect.y * rh, rect.w * rw, rect.h * rh);
            let _ = cr.fill();
        }
    }
}

/// Draw the live interactive markup & crop overlay on top of the displayed image rectangle `(ox, oy, rw, rh)`.
pub fn draw_overlay(cr: &Context, state: &EditorState, ox: f64, oy: f64, rw: f64, rh: f64) {
    if rw <= 0.0 || rh <= 0.0 {
        return;
    }
    for ann in &state.annotations {
        draw_annotation(cr, ann, ox, oy, rw, rh);
    }
    if let Some(draft) = &state.draft {
        draw_annotation(cr, draft, ox, oy, rw, rh);
    }
    if let Some(crop) = state.crop
        && crop.w > 0.0
        && crop.h > 0.0
    {
        let cx = ox + crop.x * rw;
        let cy = oy + crop.y * rh;
        let cw = crop.w * rw;
        let ch = crop.h * rh;

        // Dim area outside the crop selection.
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.58);
        cr.rectangle(ox, oy, rw, (cy - oy).max(0.0));
        cr.rectangle(ox, cy + ch, rw, ((oy + rh) - (cy + ch)).max(0.0));
        cr.rectangle(ox, cy, (cx - ox).max(0.0), ch);
        cr.rectangle(cx + cw, cy, ((ox + rw) - (cx + cw)).max(0.0), ch);
        let _ = cr.fill();

        // Rule-of-thirds guides.
        cr.set_source_rgba(0.95, 0.88, 0.86, 0.35);
        cr.set_line_width(1.0);
        for i in 1..=2 {
            let frac = f64::from(i) / 3.0;
            cr.move_to(cx + cw * frac, cy);
            cr.line_to(cx + cw * frac, cy + ch);
            cr.move_to(cx, cy + ch * frac);
            cr.line_to(cx + cw, cy + ch * frac);
        }
        let _ = cr.stroke();

        // Crisp Rose Gold crop frame.
        cr.set_source_rgba(0.831, 0.580, 0.624, 0.96);
        cr.set_line_width(2.0);
        cr.rectangle(cx, cy, cw, ch);
        let _ = cr.stroke();
    }
}

/// Bake `annotations` and optional `crop` onto `source` at full pixel resolution using pure-safe Cairo/Pixbuf blitting.
///
/// # Errors
/// Returns an error if Cairo surface allocation or pixbuf conversion fails.
pub fn bake_pixbuf(source: &Pixbuf, annotations: &[Annotation], crop: Option<NormRect>) -> Result<Pixbuf, String> {
    let width = source.width().max(1);
    let height = source.height().max(1);

    let mut surface =
        ImageSurface::create(Format::ARgb32, width, height).map_err(|e| format!("surface create failed: {e}"))?;
    {
        let stride = usize::try_from(surface.stride()).unwrap_or(0);
        let src_stride = usize::try_from(source.rowstride()).unwrap_or(0);
        let src_n_ch = usize::try_from(source.n_channels()).unwrap_or(3);
        let src_bytes = source.read_pixel_bytes();
        let src_slice = src_bytes.as_ref();
        let uw = usize::try_from(width).unwrap_or(0);
        let uh = usize::try_from(height).unwrap_or(0);

        let mut dst_data = surface.data().map_err(|e| format!("surface lock failed: {e}"))?;
        for row in 0..uh {
            let src_row = row * src_stride;
            let dst_row = row * stride;
            for col in 0..uw {
                let sp = src_row + col * src_n_ch;
                let dp = dst_row + col * 4;
                if sp + 2 >= src_slice.len() || dp + 3 >= dst_data.len() {
                    continue;
                }
                let red = u16::from(src_slice[sp]);
                let green = u16::from(src_slice[sp + 1]);
                let blue = u16::from(src_slice[sp + 2]);
                let alpha = if src_n_ch >= 4 { u16::from(src_slice[sp + 3]) } else { 255 };
                // Cairo ARgb32 on little-endian stores premultiplied [B, G, R, A].
                dst_data[dp] = u8::try_from((blue * alpha + 127) / 255).unwrap_or(0);
                dst_data[dp + 1] = u8::try_from((green * alpha + 127) / 255).unwrap_or(0);
                dst_data[dp + 2] = u8::try_from((red * alpha + 127) / 255).unwrap_or(0);
                dst_data[dp + 3] = u8::try_from(alpha).unwrap_or(255);
            }
        }
    }

    if !annotations.is_empty() {
        let cr = Context::new(&surface).map_err(|e| format!("cairo context failed: {e}"))?;
        for ann in annotations {
            draw_annotation(&cr, ann, 0.0, 0.0, f64::from(width), f64::from(height));
        }
    }

    surface.flush();
    let stride = usize::try_from(surface.stride()).unwrap_or(0);
    let uw = usize::try_from(width).unwrap_or(0);
    let uh = usize::try_from(height).unwrap_or(0);
    let mut out_rgba = vec![0_u8; uw * uh * 4];
    {
        let data = surface.data().map_err(|e| format!("surface read failed: {e}"))?;
        for row in 0..uh {
            let src_row = row * stride;
            let dst_row = row * uw * 4;
            for col in 0..uw {
                let sp = src_row + col * 4;
                let dp = dst_row + col * 4;
                if sp + 3 >= data.len() || dp + 3 >= out_rgba.len() {
                    continue;
                }
                let blue = data[sp];
                let green = data[sp + 1];
                let red = data[sp + 2];
                let alpha = data[sp + 3];
                let (ur, ug, ub) = if alpha == 0 {
                    (0, 0, 0)
                } else if alpha == 255 {
                    (red, green, blue)
                } else {
                    let af = u16::from(alpha);
                    (
                        u8::try_from((u16::from(red) * 255 / af).min(255)).unwrap_or(255),
                        u8::try_from((u16::from(green) * 255 / af).min(255)).unwrap_or(255),
                        u8::try_from((u16::from(blue) * 255 / af).min(255)).unwrap_or(255),
                    )
                };
                out_rgba[dp] = ur;
                out_rgba[dp + 1] = ug;
                out_rgba[dp + 2] = ub;
                out_rgba[dp + 3] = alpha;
            }
        }
    }

    let bytes = glib::Bytes::from_owned(out_rgba);
    let rowstride = width.checked_mul(4).ok_or_else(|| "image rowstride overflow".to_owned())?;
    let baked = Pixbuf::from_bytes(&bytes, Colorspace::Rgb, true, 8, width, height, rowstride);

    if let Some(rect) = crop
        && rect.is_valid()
    {
        let (cx, cy, cw, ch) = rect.to_pixels(width, height);
        return Ok(baked.new_subpixbuf(cx, cy, cw, ch));
    }
    Ok(baked)
}

/// Choose a unique sibling `<stem>-edited.<ext>` path for Save Copy without overwriting existing files.
#[must_use]
pub fn save_copy_path(original: &Path) -> PathBuf {
    let parent = original.parent().unwrap_or_else(|| Path::new("."));
    let stem = original.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let ext = match original.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "jpg",
        _ => "png",
    };
    let first = parent.join(format!("{stem}-edited.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..10_000_u32 {
        let candidate = parent.join(format!("{stem}-edited-{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

/// Save `pixbuf` atomically to `target` as PNG or JPEG based on file extension.
///
/// # Errors
/// Returns an error if encoding or atomic rename fails.
pub fn save_pixbuf_atomic(pixbuf: &Pixbuf, target: &Path) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let ext = target.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let (fmt, opts): (&str, &[(&str, &str)]) = match ext.as_deref() {
        Some("jpg" | "jpeg") => ("jpeg", &[("quality", "92")]),
        _ => ("png", &[]),
    };
    let tmp =
        parent.join(format!(".neodesk-view-save-{}.tmp", target.file_name().and_then(|n| n.to_str()).unwrap_or("img")));
    pixbuf.savev(&tmp, fmt, opts).map_err(|e| format!("could not save image: {e}"))?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("could not replace {}: {e}", target.display())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_rect_respects_square_aspect_and_pixel_bounds() {
        let rect = NormRect::from_drag(0.1, 0.1, 0.9, 0.5, CropAspect::Square, 1000.0, 500.0);
        let (x, y, w, h) = rect.to_pixels(1000, 500);
        assert_eq!((x, y), (100, 50));
        assert!((w - h).abs() <= 2, "square aspect expected: {w}x{h}");
        assert!(rect.is_valid());
    }

    #[test]
    fn undo_redo_and_clear_track_dirty_state() {
        let mut st = EditorState::default();
        assert!(!st.has_changes());
        st.push_annotation(Annotation::Redact { rect: NormRect { x: 0.1, y: 0.1, w: 0.3, h: 0.2 } });
        assert!(st.has_changes());
        assert!(st.undo());
        assert_eq!(st.annotations.len(), 0);
        assert!(st.redo());
        assert_eq!(st.annotations.len(), 1);
        st.clear_markup();
        assert_eq!(st.annotations.len(), 0);
    }

    #[test]
    fn bake_pixbuf_applies_markup_crop_and_atomic_png_save() {
        let dir = tempfile::tempdir().unwrap();
        let src = Pixbuf::new(Colorspace::Rgb, false, 8, 120, 80).unwrap();
        src.fill(0x2040_60FF);
        let anns = vec![
            Annotation::Rect { rect: NormRect { x: 0.1, y: 0.1, w: 0.8, h: 0.8 }, color: (1.0, 0.0, 0.0), width: 6.0 },
            Annotation::Redact { rect: NormRect { x: 0.25, y: 0.25, w: 0.5, h: 0.5 } },
        ];
        let crop = Some(NormRect { x: 0.0, y: 0.0, w: 0.5, h: 0.5 });
        let baked = bake_pixbuf(&src, &anns, crop).unwrap();
        assert_eq!((baked.width(), baked.height()), (60, 40));

        let target = dir.path().join("photo.png");
        save_pixbuf_atomic(&baked, &target).unwrap();
        let reloaded = Pixbuf::from_file(&target).unwrap();
        assert_eq!((reloaded.width(), reloaded.height()), (60, 40));

        let copy1 = save_copy_path(&target);
        assert!(copy1.ends_with("photo-edited.png"));
        fs::write(&copy1, b"x").unwrap();
        let copy2 = save_copy_path(&target);
        assert!(copy2.ends_with("photo-edited-2.png"));
    }
}
