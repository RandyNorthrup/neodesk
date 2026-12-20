// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The power menu's pixels, drawn as fuzzel 1.15 draws its dmenu window (render.c), pixman call for pixman call
//! (`neodesk.power_menu.render`).
//!
//! The owner's menu is `fuzzel --dmenu --prompt "Power  " --lines 6 --width 18 --font sans:size=13 --no-icons` with
//! the rose gold colours below, a 2 px border with 14 px corners and 8 px selection corners, and fuzzel's defaults
//! for the rest (40 px side padding, 8 px top and bottom padding, rows as tall as the font). Every length is in
//! buffer pixels (logical pixels times the output scale), as fuzzel computes them; fuzzel's single-precision
//! arithmetic is kept where it rounds.
//!
//! The window: a rounded rectangle drawn at twice the size and sampled down bilinearly (fuzzel's antialiasing), the
//! border colour first and the background inset by the border width. Then the prompt row (the prompt in the prompt
//! colour, the typed text in the input colour, a bar cursor as wide as the font's underline and as tall as the
//! font), then one row per entry on the current page: the selected row gets a rounded selection behind it, the
//! characters the search matched take the match colour, and a title too long for the row ends in an ellipsis.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use neodesk_core::theme::model::Theme;
use neodesk_core::theme::recolour;

use super::font::{Font, FontError, Glyph};
use super::model::{LINES, Menu};
use super::native::{self, Image, NativeError, PixmanColor};

const FONT_FAMILY: &str = "sans";
const FONT_POINTS: f64 = 13.0;
const CHARS: i32 = 18;
const WIDTH_CHAR: char = 'o'; // fuzzel measures --width in advances of this character
const ELLIPSIS: char = '…';
const PAD_X: i32 = 40;
const PAD_Y: i32 = 8;
const PAD_INNER: i32 = 0;
const BORDER_WIDTH: i32 = 2;
/// The window's corner radius (logical pixels).
pub const BORDER_RADIUS: i32 = 14;
const SELECTION_RADIUS: i32 = 8;
const MSAA: i32 = 2; // fuzzel draws rounded rectangles at twice the size
const SEL_MARGIN_DIVISOR: i32 = 3; // the selection reaches a third of the side padding beyond the text
const BASE_DPI: f64 = 96.0;
const MM_PER_INCH: f64 = 25.4;
const CHANNEL_MAX: f64 = 255.0;
const COLOR_MAX: u32 = 0xFFFF;

/// A colour as fuzzel parses `rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u32);

impl Rgba {
    /// fuzzel's `rgba2pixman` (no gamma-correct blending): 16-bit channels, premultiplied by integer math.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // channels in 0..=0xFFFF
    pub fn pixman(self) -> PixmanColor {
        let channel = |shift: u32| {
            let c = f64::from((self.0 >> shift) & 0xFF) / CHANNEL_MAX;
            (c * f64::from(COLOR_MAX) + 0.5) as u32
        };
        let (red, green, blue, alpha) = (channel(24), channel(16), channel(8), channel(0));
        PixmanColor {
            red: (red * alpha / COLOR_MAX) as u16,
            green: (green * alpha / COLOR_MAX) as u16,
            blue: (blue * alpha / COLOR_MAX) as u16,
            alpha: alpha as u16,
        }
    }
}

/// The colours `~/.local/bin/power-menu` passed to fuzzel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colors {
    /// The window.
    pub background: Rgba,
    /// An entry.
    pub text: Rgba,
    /// The prompt.
    pub prompt: Rgba,
    /// The typed search.
    pub input: Rgba,
    /// The matched characters.
    pub matched: Rgba,
    /// The selected row.
    pub selection: Rgba,
    /// The selected row's text.
    pub selection_text: Rgba,
    /// The selected row's matched characters.
    pub selection_match: Rgba,
    /// The border.
    pub border: Rgba,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            background: Rgba(0x0D08_09F2),
            text: Rgba(0xE0BF_B8FF),
            prompt: Rgba(0xB76E_79FF),
            input: Rgba(0xE0BF_B8FF),
            matched: Rgba(0xB76E_79FF),
            selection: Rgba(0x2B1A_1EFF),
            selection_text: Rgba(0xFFFF_FFFF),
            selection_match: Rgba(0xB76E_79FF),
            border: Rgba(0xB76E_79FF),
        }
    }
}

/// The script's colours in `theme` (Rose Gold: exactly the script's); alpha is kept.
#[must_use]
pub fn themed(theme: Option<&Theme>) -> Colors {
    let moved = |rgba: Rgba| {
        let Some(theme) = theme else { return rgba };
        #[allow(clippy::cast_possible_truncation)] // bytes of the colour
        let rgb = [(rgba.0 >> 24) as u8, (rgba.0 >> 16) as u8, (rgba.0 >> 8) as u8];
        let [r, g, b] = recolour::colour(rgb, theme).unwrap_or(rgb);
        Rgba((u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | (rgba.0 & 0xFF))
    };
    let base = Colors::default();
    Colors {
        background: moved(base.background),
        text: moved(base.text),
        prompt: moved(base.prompt),
        input: moved(base.input),
        matched: moved(base.matched),
        selection: moved(base.selection),
        selection_text: moved(base.selection_text),
        selection_match: moved(base.selection_match),
        border: moved(base.border),
    }
}

/// `value` rounded to single precision (fuzzel's scale is a float), back in double.
#[allow(clippy::cast_possible_truncation)] // the point of it
fn f32_(value: f64) -> f64 {
    f64::from(value as f32)
}

/// C `roundf`: halves away from zero (on a value already in single precision).
#[must_use]
#[allow(clippy::cast_possible_truncation)] // window sizes
pub fn roundf(value: f64) -> i32 {
    let rounded = (value.abs() + 0.5).trunc() as i32;
    if value >= 0.0 { rounded } else { -rounded }
}

#[allow(clippy::cast_possible_truncation)] // lengths
fn int(value: f64) -> i32 {
    value.trunc() as i32
}

/// What fuzzel reads from an output to size its font: the integer scale and the physical size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// The integer scale.
    pub scale: i32,
    /// The mode's width in pixels.
    pub width_px: i32,
    /// The mode's height in pixels.
    pub height_px: i32,
    /// Physical width.
    pub width_mm: i32,
    /// Physical height.
    pub height_mm: i32,
}

impl Output {
    /// The output's physical DPI (fuzzel's `mon->dpi`), None when it reports no physical size.
    #[must_use]
    pub fn dpi(&self) -> Option<f64> {
        if self.width_mm == 0 || self.height_mm == 0 {
            return None;
        }
        let inches = f64::from(self.width_mm).hypot(f64::from(self.height_mm)) / MM_PER_INCH;
        Some(f64::from(self.width_px).hypot(f64::from(self.height_px)) / inches)
    }
}

/// The point size and DPI fuzzel asks fcft for (`dpi-aware=auto`).
///
/// With any output scaled above 1 the font is sized by the scale at 96 dpi; with none it is sized by the first
/// output's physical DPI (96 when it reports no size). A surface scaled above 1 is on such an output, whatever the
/// output list says at that moment.
#[must_use]
pub fn font_size(outputs: &[Output], scale: f64) -> (f64, f64) {
    if scale > 1.0 || outputs.iter().any(|o| o.scale > 1) || outputs.is_empty() {
        return (FONT_POINTS * scale, BASE_DPI);
    }
    (FONT_POINTS, outputs[0].dpi().unwrap_or(BASE_DPI))
}

/// fuzzel's `rounded_rectangle_region`: one box per corner row plus the middle, as (x1, y1, x2, y2).
#[must_use]
#[allow(clippy::cast_sign_loss)] // radii are not negative
pub fn rounded_rectangle_region(x: i32, y: i32, width: i32, height: i32, radius: i32) -> Vec<(i32, i32, i32, i32)> {
    let mut boxes = vec![(0, 0, 0, 0); (2 * radius + 1) as usize];
    for i in 0..=radius {
        let curve = int(f64::from(radius * radius - (radius - i) * (radius - i)).sqrt());
        boxes[i as usize] = (x + radius - curve, y + i, x + width - radius + curve, y + i + 1);
        boxes[(radius + i) as usize] =
            (x + radius - curve, y + height - i, x + width - radius + curve, y + height - i + 1);
    }
    boxes[(2 * radius) as usize] = (x, y + radius, x + width, y + height + 1 - radius);
    boxes
}

/// fuzzel's `render_rounded_rectangle` (radius above 0): `colors` are (background, border).
///
/// # Errors
/// pixman could not make the supersampled image.
pub fn rounded_rectangle(
    dest: &Image,
    colors: (Rgba, Rgba),
    radius: i32,
    border: i32,
    area: (i32, i32, i32, i32),
) -> Result<(), NativeError> {
    let (x, y, width, height) = area;
    let (border_scaled, radius_scaled) = (border * MSAA, radius * MSAA);
    let ratio = f32_(f32_(f64::from(border_scaled)) / f32_(f64::from(radius_scaled)));
    let inner_radius = int(f64::from(radius_scaled) * (1.0 - ratio));
    let big = Image::new(native::PIXMAN_A8R8G8B8, width * MSAA, height * MSAA)?;
    native::fill_boxes(
        native::PIXMAN_OP_SRC,
        &big,
        colors.1.pixman(),
        &rounded_rectangle_region(0, 0, width * MSAA, height * MSAA, radius_scaled),
    );
    native::fill_boxes(
        native::PIXMAN_OP_SRC,
        &big,
        colors.0.pixman(),
        &rounded_rectangle_region(
            border_scaled,
            border_scaled,
            width * MSAA - 2 * border_scaled,
            height * MSAA - 2 * border_scaled,
            inner_radius,
        ),
    );
    big.scale_down(MSAA);
    native::composite(native::PIXMAN_OP_SRC, &big, None, dest, (x, y, width, height));
    Ok(())
}

/// The typed search's glyphs as the prompt row draws them: code points, glyphs and the kerning before each.
struct Typed {
    text: Vec<u32>,
    glyphs: Vec<Option<Rc<Glyph>>>,
    kerning: Vec<i32>,
}

/// Draws a Menu at one output scale; keeps fuzzel's per-window state (the input's scroll offset).
pub struct Renderer {
    /// The output scale it draws for.
    pub scale: f64,
    colors: Colors,
    font: Font,
    x_margin: i32,
    y_margin: i32,
    inner_pad: i32,
    border: i32,
    border_radius: i32,
    selection_radius: i32,
    /// A row's height.
    pub row_height: i32,
    /// The window in buffer pixels.
    pub width: i32,
    /// The window in buffer pixels.
    pub height: i32,
    /// The first character of the search shown (it scrolls when the search is long).
    pub input_offset: Cell<usize>,
    selection: RefCell<Option<Image>>,
}

impl Renderer {
    /// Load the font (points, dpi; see [`font_size`]) and work out the window's size at `scale`.
    ///
    /// # Errors
    /// The font cannot be found or opened.
    pub fn new(scale: f64, font: (f64, f64), colors: Colors) -> Result<Self, FontError> {
        let font = Font::new(FONT_FAMILY, font.0, font.1)?;
        let metrics = font.metrics;
        let scale32 = f32_(scale);
        let scaled = |length: i32| int(f32_(f64::from(length) * scale32));
        let (x_margin, y_margin, inner_pad) = (scaled(PAD_X), scaled(PAD_Y), scaled(PAD_INNER));
        let (border, border_radius, selection_radius) =
            (scaled(BORDER_WIDTH), scaled(BORDER_RADIUS), scaled(SELECTION_RADIUS));
        let row_height = metrics.height.max(metrics.ascent + metrics.descent);
        let advance = font.char(u32::from(WIDTH_CHAR)).map_or(metrics.max_advance, |o| o.advance);
        let height = 2 * (border + y_margin) + row_height + inner_pad + i32::try_from(LINES).unwrap_or(0) * row_height;
        let width = 2 * (border + x_margin) + advance.max(0) * CHARS;
        let whole = |length: i32| roundf(f32_(f64::from(roundf(f32_(f64::from(length) / scale32))) * scale32));
        Ok(Self {
            scale,
            colors,
            font,
            x_margin,
            y_margin,
            inner_pad,
            border,
            border_radius,
            selection_radius,
            row_height,
            width: whole(width),
            height: whole(height),
            input_offset: Cell::new(0),
            selection: RefCell::new(None),
        })
    }

    /// The layer surface's size in logical pixels.
    #[must_use]
    pub fn logical_size(&self) -> (i32, i32) {
        let scale = f32_(self.scale);
        (roundf(f32_(f64::from(self.width) / scale)), roundf(f32_(f64::from(self.height) / scale)))
    }

    fn baseline(&self) -> i32 {
        self.row_height - self.font.metrics.descent
    }

    /// Where a row's background starts: a third of the side padding left of the text.
    #[must_use]
    pub fn row_x(&self) -> i32 {
        self.border + self.x_margin - self.x_margin / SEL_MARGIN_DIVISOR
    }

    fn first_row_y(&self) -> i32 {
        self.border + self.y_margin + self.row_height + self.inner_pad
    }

    /// fuzzel's `render_get_row_num`: the entry row under buffer pixel (x, y), None outside the rows.
    #[must_use]
    pub fn row_at(&self, x: i32, y: i32, count: usize) -> Option<u128> {
        let first = self.first_row_y();
        let last = first + i32::try_from(count).unwrap_or(0) * self.row_height;
        if (first..last).contains(&y) && self.row_x() <= x && x < self.width - self.row_x() {
            return u128::try_from((y - first) / self.row_height).ok();
        }
        None
    }

    /// The window for `menu` as fuzzel draws one frame (background, prompt, entries).
    ///
    /// # Errors
    /// pixman could not make an image.
    pub fn render(&self, menu: &Menu) -> Result<Image, NativeError> {
        let image = Image::new(native::PIXMAN_A8R8G8B8, self.width, self.height)?;
        let radius = self.border_radius.min(self.x_margin.max(self.y_margin));
        rounded_rectangle(
            &image,
            (self.colors.background, self.colors.border),
            radius,
            self.border,
            (0, 0, self.width, self.height),
        )?;
        self.prompt(&image, menu)?;
        self.entries(&image, menu)?;
        Ok(image)
    }

    fn glyph(image: &Image, glyph: &Glyph, at: (i32, i32), color: Rgba) -> Result<(), NativeError> {
        let Some(mask) = &glyph.mask else { return Ok(()) };
        let solid = Image::solid(color.pixman())?;
        let area = (at.0 + glyph.x, at.1 - glyph.y, glyph.width, glyph.height);
        native::composite(native::PIXMAN_OP_OVER, &solid, Some(mask), image, area);
        Ok(())
    }

    fn cursor(&self, image: &Image, x: i32, baseline: i32) {
        let metrics = self.font.metrics;
        let height = (metrics.ascent + metrics.descent).min(self.row_height);
        let rect = (x, baseline + metrics.descent - height, metrics.underline_thickness, height);
        native::fill_rectangle(native::PIXMAN_OP_SRC, image, self.colors.input.pixman(), rect);
    }

    fn prompt(&self, image: &Image, menu: &Menu) -> Result<(), NativeError> {
        let text: Vec<u32> = menu.text.iter().map(|c| u32::from(*c)).collect();
        let glyphs: Vec<Option<Rc<Glyph>>> = text.iter().map(|c| self.font.char(*c)).collect();
        let kerning: Vec<i32> =
            (0..text.len()).map(|i| if i == 0 { 0 } else { self.font.kerning(text[i - 1], text[i]) }).collect();
        let top = self.border + self.y_margin;
        let (mut x, y) = (self.border + self.x_margin, top + self.baseline());
        native::fill_rectangle(
            native::PIXMAN_OP_SRC,
            image,
            self.colors.background.pixman(),
            (self.row_x(), top, self.width - 2 * self.row_x(), self.row_height),
        );
        let max_x = self.width - self.border - self.x_margin;
        for shaped in self.font.run(&menu.prompt) {
            if x + (shaped.x + shaped.width).max(shaped.advance) > max_x {
                return Ok(());
            }
            Self::glyph(image, &shaped, (x, y), self.colors.prompt)?;
            x += shaped.advance;
        }
        let typed = Typed { text, glyphs, kerning };
        self.scroll_input(menu.cursor, &typed, (x, max_x));
        let offset = self.input_offset.get();
        if menu.cursor == offset {
            self.cursor(image, x, y);
        }
        let mut previous = 0;
        for i in offset..typed.glyphs.len() {
            let Some(glyph) = &typed.glyphs[i] else {
                previous = 0;
                continue;
            };
            if previous != 0 {
                x += self.font.kerning(previous, typed.text[i]);
            }
            if x + (glyph.x + glyph.width).max(glyph.advance) > max_x {
                return Ok(());
            }
            Self::glyph(image, glyph, (x, y), self.colors.input)?;
            x += glyph.advance;
            if menu.cursor > 0 && menu.cursor - 1 == i {
                self.cursor(image, x, y);
            }
            previous = typed.text[i];
        }
        Ok(())
    }

    /// fuzzel's `adjust_input_glyph_offset`: keep the cursor's part of a long search visible.
    ///
    /// The loop runs over the glyphs from where the offset was when it began, while the offset moves on (as in
    /// fuzzel and the reference).
    #[allow(clippy::mut_range_bound)]
    fn scroll_input(&self, cursor: usize, typed: &Typed, span: (i32, i32)) {
        let (start_x, max_x) = span;
        let count = typed.glyphs.len();
        let mut offset = self.input_offset.get();
        if cursor == 0 {
            offset = 0;
        }
        if count > 0 {
            offset = offset.min(count - 1);
        }
        if cursor > 0 && cursor - 1 < offset {
            offset = cursor;
        }
        let mut position = start_x;
        for i in offset..count {
            let Some(glyph) = &typed.glyphs[i] else { continue };
            let needed_px = (glyph.x + glyph.width).max(glyph.advance);
            if cursor == i + 1 && position + typed.kerning[i] + needed_px > max_x {
                let mut needed = position + typed.kerning[i] + needed_px - max_x;
                while needed > 0 && offset + 1 < count {
                    let Some(first) = &typed.glyphs[offset] else { break };
                    let gained = self.font.kerning(typed.text[offset], typed.text[offset + 1]) + first.advance;
                    needed -= gained;
                    position -= gained;
                    offset += 1;
                }
            }
            position += typed.kerning[i] + glyph.advance;
        }
        self.input_offset.set(offset);
        self.pull_in(typed, span, position);
    }

    fn pull_in(&self, typed: &Typed, span: (i32, i32), mut position: i32) {
        let (start_x, max_x) = span;
        let count = typed.glyphs.len();
        let mut offset = self.input_offset.get();
        while offset > 0 && max_x > position {
            let mut total = start_x;
            for i in offset..count {
                let Some(glyph) = &typed.glyphs[i] else { continue };
                let width = glyph.width.max(glyph.advance);
                if total + typed.kerning[i] + width > max_x {
                    break;
                }
                total += typed.kerning[i] + if i + 1 == count { width } else { glyph.advance };
            }
            let Some(before) = &typed.glyphs[offset - 1] else { break };
            let kern = typed.kerning[offset];
            if kern + (before.x + before.width).max(before.advance) > max_x - total {
                break;
            }
            offset -= 1;
            position += kern + before.advance;
        }
        self.input_offset.set(offset);
    }

    fn entries(&self, image: &Image, menu: &Menu) -> Result<(), NativeError> {
        let (page, selected) = menu.page(LINES);
        let background = self.colors.background.pixman();
        let width = self.width - 2 * self.row_x();
        let shown = i32::try_from(page.len()).unwrap_or(0);
        let empty_rows = i32::try_from(LINES).unwrap_or(0) - shown;
        native::fill_rectangle(
            native::PIXMAN_OP_SRC,
            image,
            background,
            (self.row_x(), self.first_row_y() + shown * self.row_height, width, empty_rows * self.row_height),
        );
        let ellipsis = self.font.char(u32::from(ELLIPSIS));
        let max_x = self.width - self.border - self.x_margin - ellipsis.as_ref().map_or(0, |e| e.width);
        for (row, found) in page.iter().enumerate() {
            let top = self.first_row_y() + i32::try_from(row).unwrap_or(0) * self.row_height;
            native::fill_rectangle(
                native::PIXMAN_OP_SRC,
                image,
                background,
                (self.row_x(), top, width, self.row_height),
            );
            let chosen = row as u128 == selected;
            if chosen {
                self.with_selection(|selection| {
                    native::composite(
                        native::PIXMAN_OP_OVER,
                        selection,
                        None,
                        image,
                        (self.row_x(), top, width, self.row_height),
                    );
                })?;
            }
            let (text, highlight) = if chosen {
                (self.colors.selection_text, self.colors.selection_match)
            } else {
                (self.colors.text, self.colors.matched)
            };
            let (mut x, y) = (self.border + self.x_margin, top + self.baseline());
            for glyph in self.font.run(&found.entry.title) {
                if x + glyph.advance > max_x {
                    if let Some(ellipsis) = &ellipsis {
                        Self::glyph(image, ellipsis, (x, y), text)?;
                    }
                    break;
                }
                let matched =
                    found.spans.iter().any(|&(start, length)| (start..start + length).contains(&glyph.cluster));
                Self::glyph(image, &glyph, (x, y), if matched { highlight } else { text })?;
                x += glyph.advance;
            }
        }
        Ok(())
    }

    fn with_selection(&self, draw: impl FnOnce(&Image)) -> Result<(), NativeError> {
        if self.selection.borrow().is_none() {
            let (width, height) = (self.width - 2 * self.row_x(), self.row_height);
            let radius = self.selection_radius.min(height / 2).min(self.x_margin);
            let image = Image::new(native::PIXMAN_A8R8G8B8, width, height)?;
            let selection = self.colors.selection;
            rounded_rectangle(&image, (selection, selection), radius, 0, (0, 0, width, height))?;
            self.selection.replace(Some(image));
        }
        if let Some(selection) = self.selection.borrow().as_ref() {
            draw(selection);
        }
        Ok(())
    }
}
