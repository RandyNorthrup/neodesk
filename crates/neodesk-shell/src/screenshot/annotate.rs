// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Inline frosted-glass Screenshot Annotate & Crop editor opened directly from the floating screenshot thumbnail.
//!
//! Supports interactive Crop, Freehand Pen, Arrow, Highlight Box, Pixelate/Redact mosaic, 4 ink swatches, Undo
//! (`Ctrl+Z`), Copy to clipboard, and atomic Save directly over the captured PNG without external dependencies.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{cairo, gdk};

use super::pixels::{self, Pixels};
use super::save;
use crate::ui::style;

const CSS: &str = "
.neodesk-annotate-shell {
  padding: 10px 12px 12px 12px;
  border-radius: 16px;
  border: 1px solid var(--neodesk-border);
}
.neodesk-annotate-bar {
  margin-bottom: 8px;
}
.neodesk-glass .neodesk-annotate-btn {
  min-height: 26px;
  padding: 2px 7px;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 600;
}
.neodesk-glass .neodesk-annotate-btn:checked,
.neodesk-glass .neodesk-annotate-btn.neodesk-annotate-primary {
  background: var(--neodesk-accent);
  color: var(--neodesk-bg);
  border-color: var(--neodesk-accent);
  font-weight: 700;
}
.neodesk-glass .neodesk-annotate-swatch {
  min-width: 20px;
  min-height: 20px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid transparent;
}
.neodesk-glass .neodesk-annotate-swatch:checked {
  border-color: var(--neodesk-hi);
}
.neodesk-glass .neodesk-annotate-swatch-0 { background: #ef4444; }
.neodesk-glass .neodesk-annotate-swatch-1 { background: #f59e0b; }
.neodesk-glass .neodesk-annotate-swatch-2 { background: #22c55e; }
.neodesk-glass .neodesk-annotate-swatch-3 { background: #38bdf8; }
.neodesk-annotate-canvas {
  border-radius: 10px;
  background: rgba(0, 0, 0, 0.35);
}
";

/// Active annotation/crop tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    /// Freehand pen stroke.
    #[default]
    Pen,
    /// Directional pointer arrow.
    Arrow,
    /// Highlighted bounding box.
    Rect,
    /// Block-pixelated privacy redaction box.
    Redact,
    /// Crop selection rectangle.
    Crop,
}

/// RGB ink color (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkColor {
    /// Red channel.
    pub r: f64,
    /// Green channel.
    pub g: f64,
    /// Blue channel.
    pub b: f64,
}

/// Four high-contrast annotation palette swatches (Crimson, Amber, Emerald, Sky).
pub const SWATCHES: [InkColor; 4] = [
    InkColor { r: 0.937, g: 0.267, b: 0.267 },
    InkColor { r: 0.961, g: 0.620, b: 0.043 },
    InkColor { r: 0.133, g: 0.773, b: 0.369 },
    InkColor { r: 0.220, g: 0.741, b: 0.973 },
];

/// A single completed markup stroke or region in image-pixel coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    /// Freehand polyline stroke.
    Pen {
        /// Stroke points `(x, y)` in image pixels.
        points: Vec<(f64, f64)>,
        /// Ink color.
        color: InkColor,
        /// Line width in image pixels.
        width: f64,
    },
    /// Arrow from `(x0, y0)` to `(x1, y1)`.
    Arrow {
        /// Tail point.
        start: (f64, f64),
        /// Tip point.
        end: (f64, f64),
        /// Ink color.
        color: InkColor,
        /// Line width in image pixels.
        width: f64,
    },
    /// Unfilled highlight rectangle.
    Rect {
        /// Rectangle `(x, y, w, h)` in image pixels.
        rect: (f64, f64, f64, f64),
        /// Ink color.
        color: InkColor,
        /// Line width in image pixels.
        width: f64,
    },
    /// Mosaic-pixelated redaction box.
    Redact {
        /// Rectangle `(x, y, w, h)` in image pixels.
        rect: (f64, f64, f64, f64),
        /// Mosaic block size in image pixels.
        block: u32,
    },
}

/// Pure, UI-independent state for screenshot crop & markup editing.
#[derive(Debug, Clone)]
pub struct AnnotateState {
    /// Base BGRA image pixels (`pixels::BYTES = 4`).
    pub image: Pixels,
    /// Active editing tool.
    pub tool: Tool,
    /// Selected ink color.
    pub color: InkColor,
    /// Committed markup items (oldest first).
    pub marks: Vec<Mark>,
    /// Live in-progress drag markup preview.
    pub active: Option<Mark>,
    /// Active crop rectangle `(x, y, w, h)` in image pixels (if any).
    pub crop: Option<(f64, f64, f64, f64)>,
    /// Live drag start in image pixels.
    drag_start: Option<(f64, f64)>,
}

impl AnnotateState {
    /// Create a fresh editor state over `image`.
    #[must_use]
    pub const fn new(image: Pixels) -> Self {
        Self {
            image,
            tool: Tool::Pen,
            color: SWATCHES[0],
            marks: Vec::new(),
            active: None,
            crop: None,
            drag_start: None,
        }
    }

    /// Stroke thickness scaled proportionally to the image resolution.
    #[must_use]
    pub fn stroke_width(&self) -> f64 {
        (f64::from(self.image.width.max(self.image.height)) / 260.0).clamp(3.0, 12.0)
    }

    /// Begin a pointer drag at image-pixel point `(x, y)`.
    pub fn begin_drag(&mut self, x: f64, y: f64) {
        let p = self.clamp_point(x, y);
        self.drag_start = Some(p);
        let width = self.stroke_width();
        match self.tool {
            Tool::Pen => {
                self.active = Some(Mark::Pen { points: vec![p], color: self.color, width });
            }
            Tool::Arrow => {
                self.active = Some(Mark::Arrow { start: p, end: p, color: self.color, width });
            }
            Tool::Rect => {
                self.active = Some(Mark::Rect { rect: (p.0, p.1, 0.0, 0.0), color: self.color, width });
            }
            Tool::Redact => {
                self.active = Some(Mark::Redact { rect: (p.0, p.1, 0.0, 0.0), block: 12 });
            }
            Tool::Crop => {
                self.crop = Some((p.0, p.1, 0.0, 0.0));
            }
        }
    }

    /// Update the active drag with current image-pixel point `(x, y)`.
    pub fn update_drag(&mut self, x: f64, y: f64) {
        let Some(start) = self.drag_start else { return };
        let p = self.clamp_point(x, y);
        let rect = normalized_rect(start, p);
        match self.tool {
            Tool::Pen => {
                if let Some(Mark::Pen { points, .. }) = &mut self.active {
                    points.push(p);
                }
            }
            Tool::Arrow => {
                if let Some(Mark::Arrow { end, .. }) = &mut self.active {
                    *end = p;
                }
            }
            Tool::Rect => {
                if let Some(Mark::Rect { rect: r, .. }) = &mut self.active {
                    *r = rect;
                }
            }
            Tool::Redact => {
                if let Some(Mark::Redact { rect: r, .. }) = &mut self.active {
                    *r = rect;
                }
            }
            Tool::Crop => {
                self.crop = Some(rect);
            }
        }
    }

    /// Commit the active drag to the markup stack (or retain valid crop box).
    pub fn finish_drag(&mut self) {
        self.drag_start = None;
        if self.tool == Tool::Crop {
            if let Some((_, _, w, h)) = self.crop
                && (w < 8.0 || h < 8.0)
            {
                self.crop = None;
            }
            return;
        }
        if let Some(mark) = self.active.take() {
            let keep = match &mark {
                Mark::Pen { points, .. } => points.len() >= 2,
                Mark::Arrow { start, end, .. } => (end.0 - start.0).hypot(end.1 - start.1) >= 4.0,
                Mark::Rect { rect: (_, _, w, h), .. } | Mark::Redact { rect: (_, _, w, h), .. } => {
                    *w >= 4.0 && *h >= 4.0
                }
            };
            if keep {
                self.marks.push(mark);
            }
        }
    }

    /// Undo the active crop selection first, else pop the most recent committed markup item.
    pub fn undo(&mut self) -> bool {
        if self.crop.take().is_some() {
            return true;
        }
        self.marks.pop().is_some()
    }

    fn clamp_point(&self, x: f64, y: f64) -> (f64, f64) {
        (x.clamp(0.0, f64::from(self.image.width)), y.clamp(0.0, f64::from(self.image.height)))
    }

    /// Render the base image + all redact & vector marks + optional crop into a final BGRA [`Pixels`] buffer.
    ///
    /// # Errors
    /// Fails if Cairo image surface allocation fails.
    pub fn export_pixels(&self) -> Result<Pixels, String> {
        let mut working = self.image.clone();
        for mark in self.marks.iter().chain(self.active.iter()) {
            if let Mark::Redact { rect, block } = mark {
                apply_pixelate(&mut working, *rect, *block);
            }
        }
        let width = i32::try_from(working.width).map_err(|_| "image too wide".to_owned())?;
        let height = i32::try_from(working.height).map_err(|_| "image too tall".to_owned())?;
        let stride = width.checked_mul(4).ok_or_else(|| "stride overflow".to_owned())?;
        let surface = cairo::ImageSurface::create_for_data(working.data, cairo::Format::ARgb32, width, height, stride)
            .map_err(|err| format!("create cairo surface: {err}"))?;
        {
            let cr = cairo::Context::new(&surface).map_err(|err| format!("create cairo context: {err}"))?;
            for mark in self.marks.iter().chain(self.active.iter()) {
                draw_vector_mark(&cr, mark);
            }
        }
        surface.flush();
        let data = surface.take_data().map_err(|err| format!("extract surface data: {err}"))?.to_vec();
        let rendered = Pixels { width: self.image.width, height: self.image.height, data };
        if let Some(rect) = self.crop { Ok(crop_pixels(&rendered, rect)) } else { Ok(rendered) }
    }
}

fn normalized_rect(a: (f64, f64), b: (f64, f64)) -> (f64, f64, f64, f64) {
    let x = a.0.min(b.0);
    let y = a.1.min(b.1);
    (x, y, (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// Apply block-averaged pixelation mosaic inside `rect` directly on BGRA [`Pixels`].
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn apply_pixelate(pixels: &mut Pixels, rect: (f64, f64, f64, f64), block: u32) {
    let blk = block.max(4) as usize;
    let x0 = (rect.0.floor().max(0.0) as usize).min(pixels.width as usize);
    let y0 = (rect.1.floor().max(0.0) as usize).min(pixels.height as usize);
    let x1 = ((rect.0 + rect.2).ceil().max(0.0) as usize).min(pixels.width as usize);
    let y1 = ((rect.1 + rect.3).ceil().max(0.0) as usize).min(pixels.height as usize);
    let stride = pixels.width as usize * pixels::BYTES;

    let mut row_start = y0;
    while row_start < y1 {
        let row_end = (row_start + blk).min(y1);
        let mut col_start = x0;
        while col_start < x1 {
            let col_end = (col_start + blk).min(x1);
            let (mut sb, mut sg, mut sr, mut sa, mut count) = (0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
            for y in row_start..row_end {
                let row = y * stride;
                for x in col_start..col_end {
                    let i = row + x * pixels::BYTES;
                    sb += u64::from(pixels.data[i]);
                    sg += u64::from(pixels.data[i + 1]);
                    sr += u64::from(pixels.data[i + 2]);
                    sa += u64::from(pixels.data[i + 3]);
                    count += 1;
                }
            }
            if let (Some(b), Some(g), Some(r), Some(a)) =
                (sb.checked_div(count), sg.checked_div(count), sr.checked_div(count), sa.checked_div(count))
            {
                let avg = [b as u8, g as u8, r as u8, a as u8];
                for y in row_start..row_end {
                    let row = y * stride;
                    for x in col_start..col_end {
                        let i = row + x * pixels::BYTES;
                        pixels.data[i..i + 4].copy_from_slice(&avg);
                    }
                }
            }
            col_start = col_end;
        }
        row_start = row_end;
    }
}

/// Crop `src` cleanly to `rect`, clamping bounds to `[1..=width, 1..=height]`.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn crop_pixels(src: &Pixels, rect: (f64, f64, f64, f64)) -> Pixels {
    let x0 = (rect.0.floor().max(0.0) as u32).min(src.width.saturating_sub(1));
    let y0 = (rect.1.floor().max(0.0) as u32).min(src.height.saturating_sub(1));
    let x1 = ((rect.0 + rect.2).ceil().max(f64::from(x0 + 1)) as u32).min(src.width);
    let y1 = ((rect.1 + rect.3).ceil().max(f64::from(y0 + 1)) as u32).min(src.height);
    let w = (x1 - x0).max(1);
    let h = (y1 - y0).max(1);
    let mut out = vec![0_u8; w as usize * h as usize * pixels::BYTES];
    let src_stride = src.width as usize * pixels::BYTES;
    let dst_stride = w as usize * pixels::BYTES;
    for row in 0..h as usize {
        let s_off = (y0 as usize + row) * src_stride + x0 as usize * pixels::BYTES;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src.data[s_off..s_off + dst_stride]);
    }
    Pixels { width: w, height: h, data: out }
}

fn draw_vector_mark(cr: &cairo::Context, mark: &Mark) {
    match mark {
        Mark::Pen { points, color, width } => {
            if points.len() < 2 {
                return;
            }
            cr.set_source_rgb(color.r, color.g, color.b);
            cr.set_line_width(*width);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.move_to(points[0].0, points[0].1);
            for &(x, y) in &points[1..] {
                cr.line_to(x, y);
            }
            let _ = cr.stroke();
        }
        Mark::Arrow { start, end, color, width } => {
            let dx = end.0 - start.0;
            let dy = end.1 - start.1;
            let len = dx.hypot(dy);
            if len < 2.0 {
                return;
            }
            cr.set_source_rgb(color.r, color.g, color.b);
            cr.set_line_width(*width);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.move_to(start.0, start.1);
            cr.line_to(end.0, end.1);
            let _ = cr.stroke();
            let head = (*width * 3.2).min(len * 0.45);
            let angle = dy.atan2(dx);
            let spread = 0.52;
            cr.move_to(end.0, end.1);
            cr.line_to(end.0 - head * (angle - spread).cos(), end.1 - head * (angle - spread).sin());
            cr.line_to(end.0 - head * (angle + spread).cos(), end.1 - head * (angle + spread).sin());
            cr.close_path();
            let _ = cr.fill();
        }
        Mark::Rect { rect: (x, y, w, h), color, width } => {
            if *w < 2.0 || *h < 2.0 {
                return;
            }
            cr.set_source_rgb(color.r, color.g, color.b);
            cr.set_line_width(*width);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.rectangle(*x, *y, *w, *h);
            let _ = cr.stroke();
        }
        Mark::Redact { .. } => {}
    }
}

fn load_png_pixels(path: &Path) -> Result<Pixels, String> {
    let raw = std::fs::read(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let tex = gdk::Texture::from_bytes(&glib::Bytes::from_owned(raw))
        .map_err(|err| format!("decode {}: {err}", path.display()))?;
    let width = u32::try_from(tex.width()).map_err(|_| "invalid screenshot width".to_owned())?;
    let height = u32::try_from(tex.height()).map_err(|_| "invalid screenshot height".to_owned())?;
    let mut dl = gdk::TextureDownloader::new(&tex);
    dl.set_format(gdk::MemoryFormat::B8g8r8a8);
    let (bytes, stride) = dl.download_bytes();
    let row_bytes = width as usize * pixels::BYTES;
    let mut data = vec![0_u8; row_bytes * height as usize];
    for row in 0..height as usize {
        let src = &bytes[row * stride..row * stride + row_bytes];
        data[row * row_bytes..(row + 1) * row_bytes].copy_from_slice(src);
    }
    Ok(Pixels { width, height, data })
}

fn canvas_transform(canvas_w: f64, canvas_h: f64, img_w: f64, img_h: f64) -> (f64, f64, f64) {
    let scale = (canvas_w / img_w.max(1.0)).min(canvas_h / img_h.max(1.0)).min(1.0);
    let ox = (canvas_w - img_w * scale) * 0.5;
    let oy = (canvas_h - img_h * scale) * 0.5;
    (scale, ox, oy)
}

/// Callback invoked when the user saves or copies edited screenshot PNG bytes.
pub type OnSaved = Rc<dyn Fn(&Path, glib::Bytes)>;

/// Open the inline frosted-glass Annotate & Crop editor window for a saved PNG screenshot.
///
/// `on_saved` is called with `(path, png_bytes)` whenever the user clicks Save or Copy so the caller can refresh the
/// Wayland clipboard offer cleanly.
pub fn open_editor(path: &Path, on_saved: OnSaved) {
    let pixels = match load_png_pixels(path) {
        Ok(p) => p,
        Err(err) => {
            super::warn(&format!("annotate editor could not open {}: {err}", path.display()));
            return;
        }
    };
    let _css = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 12);
    let i18n = neodesk_core::i18n::current_strings();

    let state = Rc::new(RefCell::new(AnnotateState::new(pixels)));
    let file_path = PathBuf::from(path);

    let window = gtk::Window::builder()
        .title(i18n.screenshot_annotate)
        .default_width(940)
        .default_height(660)
        .decorated(false)
        .build();
    window.add_css_class("neodesk-surface");

    let shell = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(0)
        .css_classes(["neodesk-glass", "neodesk-annotate-shell"])
        .build();

    let canvas =
        gtk::DrawingArea::builder().hexpand(true).vexpand(true).css_classes(["neodesk-annotate-canvas"]).build();

    let bar = build_toolbar(&window, &canvas, &state, &file_path, on_saved);
    shell.append(&bar);
    shell.append(&canvas);
    window.set_child(Some(&shell));

    wire_canvas(&canvas, &state);
    wire_shortcuts(&window, &canvas, &state);
    window.present();
}

fn build_toolbar(
    window: &gtk::Window,
    canvas: &gtk::DrawingArea,
    state: &Rc<RefCell<AnnotateState>>,
    file_path: &Path,
    on_saved: OnSaved,
) -> gtk::Box {
    let i18n = neodesk_core::i18n::current_strings();
    let bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(4)
        .css_classes(["neodesk-annotate-bar"])
        .build();

    let mut head: Option<gtk::ToggleButton> = None;
    for (tool, label) in [
        (Tool::Pen, i18n.tool_pen),
        (Tool::Arrow, i18n.tool_arrow),
        (Tool::Rect, i18n.tool_rect),
        (Tool::Redact, i18n.tool_redact),
        (Tool::Crop, i18n.tool_crop),
    ] {
        let btn = gtk::ToggleButton::builder()
            .label(label)
            .active(tool == Tool::Pen)
            .css_classes(["neodesk-annotate-btn"])
            .build();
        if let Some(h) = &head {
            btn.set_group(Some(h));
        } else {
            head = Some(btn.clone());
        }
        let st = Rc::clone(state);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                st.borrow_mut().tool = tool;
            }
        });
        bar.append(&btn);
    }

    let mut sw_head: Option<gtk::ToggleButton> = None;
    for (idx, color) in SWATCHES.into_iter().enumerate() {
        let btn = gtk::ToggleButton::builder()
            .active(idx == 0)
            .valign(gtk::Align::Center)
            .halign(gtk::Align::Center)
            .css_classes(["neodesk-annotate-swatch", &format!("neodesk-annotate-swatch-{idx}")])
            .build();
        if let Some(h) = &sw_head {
            btn.set_group(Some(h));
        } else {
            sw_head = Some(btn.clone());
        }
        let st = Rc::clone(state);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                st.borrow_mut().color = color;
            }
        });
        bar.append(&btn);
    }

    let spacer = gtk::Box::builder().hexpand(true).build();
    bar.append(&spacer);

    let undo_btn = gtk::Button::builder().label(i18n.action_undo).css_classes(["neodesk-annotate-btn"]).build();
    let (st_u, cv_u) = (Rc::clone(state), canvas.clone());
    undo_btn.connect_clicked(move |_| {
        if st_u.borrow_mut().undo() {
            cv_u.queue_draw();
        }
    });
    bar.append(&undo_btn);

    let copy_btn = gtk::Button::builder().label(i18n.action_copy).css_classes(["neodesk-annotate-btn"]).build();
    let (st_c, p_c, cb_c) = (Rc::clone(state), file_path.to_path_buf(), Rc::clone(&on_saved));
    copy_btn.connect_clicked(move |_| {
        if let Ok(px) = st_c.borrow().export_pixels()
            && let Ok(png) = save::png(px)
        {
            cb_c(&p_c, png);
        }
    });
    bar.append(&copy_btn);

    let save_btn = gtk::Button::builder()
        .label(i18n.action_save)
        .css_classes(["neodesk-annotate-btn", "neodesk-annotate-primary"])
        .build();
    let (st_s, p_s, cb_s, win_s) = (Rc::clone(state), file_path.to_path_buf(), on_saved, window.clone());
    save_btn.connect_clicked(move |_| {
        if let Ok(px) = st_s.borrow().export_pixels()
            && let Ok(png) = save::png(px)
            && save::write_new(&p_s, &png).is_ok()
        {
            cb_s(&p_s, png);
            win_s.close();
        }
    });
    bar.append(&save_btn);

    let cancel_btn = gtk::Button::builder().label(i18n.action_cancel).css_classes(["neodesk-annotate-btn"]).build();
    let win_x = window.clone();
    cancel_btn.connect_clicked(move |_| win_x.close());
    bar.append(&cancel_btn);

    bar
}

fn wire_canvas(canvas: &gtk::DrawingArea, state: &Rc<RefCell<AnnotateState>>) {
    let st_draw = Rc::clone(state);
    canvas.set_draw_func(move |_, cr, w, h| {
        let st = st_draw.borrow();
        let (img_w, img_h) = (f64::from(st.image.width), f64::from(st.image.height));
        let (scale, ox, oy) = canvas_transform(f64::from(w), f64::from(h), img_w, img_h);

        let mut preview = st.image.clone();
        for mark in st.marks.iter().chain(st.active.iter()) {
            if let Mark::Redact { rect, block } = mark {
                apply_pixelate(&mut preview, *rect, *block);
            }
        }
        if let (Ok(iw), Ok(ih)) = (i32::try_from(preview.width), i32::try_from(preview.height))
            && let Ok(surf) = cairo::ImageSurface::create_for_data(preview.data, cairo::Format::ARgb32, iw, ih, iw * 4)
        {
            cr.save().ok();
            cr.translate(ox, oy);
            cr.scale(scale, scale);
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            let _ = cr.paint();
            for mark in st.marks.iter().chain(st.active.iter()) {
                draw_vector_mark(cr, mark);
            }
            if let Some((cx, cy, cw, ch)) = st.crop {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.48);
                cr.rectangle(0.0, 0.0, img_w, cy);
                cr.rectangle(0.0, cy + ch, img_w, (img_h - (cy + ch)).max(0.0));
                cr.rectangle(0.0, cy, cx, ch);
                cr.rectangle(cx + cw, cy, (img_w - (cx + cw)).max(0.0), ch);
                let _ = cr.fill();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.set_line_width(2.0 / scale.max(0.1));
                cr.rectangle(cx, cy, cw, ch);
                let _ = cr.stroke();
            }
            cr.restore().ok();
        }
    });

    let drag = gtk::GestureDrag::new();
    let (st_b, cv_b) = (Rc::clone(state), canvas.clone());
    drag.connect_drag_begin(move |_, x, y| {
        let (scale, ox, oy) = {
            let st = st_b.borrow();
            canvas_transform(
                f64::from(cv_b.width()),
                f64::from(cv_b.height()),
                f64::from(st.image.width),
                f64::from(st.image.height),
            )
        };
        st_b.borrow_mut().begin_drag((x - ox) / scale, (y - oy) / scale);
        cv_b.queue_draw();
    });
    let (st_u, cv_u) = (Rc::clone(state), canvas.clone());
    drag.connect_drag_update(move |gesture, dx, dy| {
        if let Some((sx, sy)) = gesture.start_point() {
            let (scale, ox, oy) = {
                let st = st_u.borrow();
                canvas_transform(
                    f64::from(cv_u.width()),
                    f64::from(cv_u.height()),
                    f64::from(st.image.width),
                    f64::from(st.image.height),
                )
            };
            st_u.borrow_mut().update_drag((sx + dx - ox) / scale, (sy + dy - oy) / scale);
            cv_u.queue_draw();
        }
    });
    let (st_e, cv_e) = (Rc::clone(state), canvas.clone());
    drag.connect_drag_end(move |_, _, _| {
        st_e.borrow_mut().finish_drag();
        cv_e.queue_draw();
    });
    canvas.add_controller(drag);
}

fn wire_shortcuts(window: &gtk::Window, canvas: &gtk::DrawingArea, state: &Rc<RefCell<AnnotateState>>) {
    let keys = gtk::EventControllerKey::new();
    let (win, cv, st) = (window.clone(), canvas.clone(), Rc::clone(state));
    keys.connect_key_pressed(move |_, key, _, mods| {
        if key == gdk::Key::Escape {
            win.close();
            return glib::Propagation::Stop;
        }
        if mods.contains(gdk::ModifierType::CONTROL_MASK) && (key == gdk::Key::z || key == gdk::Key::Z) {
            if st.borrow_mut().undo() {
                cv.queue_draw();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(width: u32, height: u32, px: [u8; 4]) -> Pixels {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width * height) {
            data.extend_from_slice(&px);
        }
        Pixels { width, height, data }
    }

    #[test]
    fn pen_arrow_rect_redact_crop_and_undo_render_cleanly() {
        let mut st = AnnotateState::new(solid_bgra(100, 80, [20, 20, 20, 255]));
        // Draw a pen stroke
        st.tool = Tool::Pen;
        st.begin_drag(10.0, 10.0);
        st.update_drag(50.0, 10.0);
        st.finish_drag();
        assert_eq!(st.marks.len(), 1);

        // Draw an arrow
        st.tool = Tool::Arrow;
        st.color = SWATCHES[2];
        st.begin_drag(10.0, 30.0);
        st.update_drag(60.0, 30.0);
        st.finish_drag();
        assert_eq!(st.marks.len(), 2);

        // Draw a highlight box
        st.tool = Tool::Rect;
        st.begin_drag(15.0, 40.0);
        st.update_drag(45.0, 70.0);
        st.finish_drag();
        assert_eq!(st.marks.len(), 3);

        // Pixelate a region with contrasting pixels
        let mut checkered = solid_bgra(40, 40, [0, 0, 0, 255]);
        for y in 0..20 {
            for x in 0..20 {
                let i = (y * 40 + x) * 4;
                checkered.data[i..i + 4].copy_from_slice(&[200, 100, 50, 255]);
            }
        }
        apply_pixelate(&mut checkered, (0.0, 0.0, 24.0, 24.0), 12);
        // Inside top-left 12x12 block all pixels were [200, 100, 50, 255]
        assert_eq!(&checkered.data[0..4], &[200, 100, 50, 255]);
        // At (16, 16) inside block [12..24, 12..24], averaging mixes [200,100,50] and [0,0,0]
        let idx = (16 * 40 + 16) * 4;
        assert!(checkered.data[idx] > 0 && checkered.data[idx] < 200);

        // Apply crop and export
        st.tool = Tool::Crop;
        st.begin_drag(10.0, 10.0);
        st.update_drag(70.0, 60.0);
        st.finish_drag();
        assert_eq!(st.crop, Some((10.0, 10.0, 60.0, 50.0)));
        let exported = st.export_pixels().expect("export");
        assert_eq!((exported.width, exported.height), (60, 50));

        // Undo removes crop first, then last mark
        assert!(st.undo());
        assert_eq!(st.crop, None);
        assert_eq!(st.marks.len(), 3);
        assert!(st.undo());
        assert_eq!(st.marks.len(), 2);
    }
}
