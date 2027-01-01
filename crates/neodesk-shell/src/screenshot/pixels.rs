// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pictures of the screen as the compositor hands them over, and the picture a capture makes of them.
//!
//! Everything here is plain arithmetic on pixels, so it runs on any thread and is tested case by case. A picture is
//! rows of four bytes a pixel, blue, green, red and alpha in memory (cairo's ARGB32 and Wayland's ARGB8888 on a
//! little-endian machine), with no padding between rows.

/// Bytes a pixel.
pub const BYTES: usize = 4;
const BLUE: usize = 0;
const RED: usize = 2;
const ALPHA: usize = 3;
const OPAQUE: u8 = 0xff;
/// Two scales closer than this are the same scale (output scales are multiples of 1/120).
const SAME_SCALE: f64 = 1e-6;
/// The 10-bit channels of a 2:10:10:10 pixel, from the lowest bit.
const TEN_BITS: u32 = 0x3ff;

/// A picture: `width` by `height` pixels, BGRA, rows top to bottom.
///
/// A capture of an output has no alpha of its own: its fourth byte is whatever the compositor left there, and only
/// [`compose`]'s result says which pixels are covered.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: Vec<u8>,
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pixels({}x{}, {} bytes)", self.width, self.height, self.data.len())
    }
}

impl Pixels {
    /// A picture of `width` by `height` pixels, all transparent black.
    #[must_use]
    pub fn transparent(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![0; px(width) * px(height) * BYTES] }
    }

    /// The bytes of pixel (x, y).
    #[must_use]
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let start = (px(y) * px(self.width) + px(x)) * BYTES;
        [self.data[start], self.data[start + 1], self.data[start + 2], self.data[start + 3]]
    }

    /// The picture as a [`Frame`] to compose from.
    #[must_use]
    pub fn frame(&self) -> Frame<'_> {
        Frame { width: self.width, height: self.height, data: &self.data, red_first: false }
    }

    fn row_len(&self) -> usize {
        px(self.width) * BYTES
    }
}

/// An output's picture as [`compose`] reads it: BGRX rows top to bottom, without padding (borrowed, so a picture
/// shared with GTK as a texture is not copied).
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: &'a [u8],
    /// The pixels are red first (RGBX), not BGRX.
    pub red_first: bool,
}

fn px(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// How the bytes of a buffer's pixel are laid out (the shared-memory formats compositors copy outputs into).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// XRGB8888 / ARGB8888: blue, green, red, unused (already a [`Pixels`] pixel).
    Bgrx,
    /// XBGR8888 / ABGR8888: red, green, blue, unused.
    Rgbx,
    /// XRGB2101010 / ARGB2101010: a little-endian word, blue in the lowest ten bits.
    Xrgb2101010,
    /// XBGR2101010 / ABGR2101010: a little-endian word, red in the lowest ten bits.
    Xbgr2101010,
}

/// How an output's buffer differs from what the monitor shows (`wl_output.transform`): the compositor draws the
/// desktop turned counter-clockwise by quarter turns, after a mirror image when `flipped`, because the monitor stands
/// turned the other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Transform {
    /// Quarter turns counter-clockwise (0 to 3).
    pub turns: u8,
    /// Mirrored left to right first.
    pub flipped: bool,
}

impl Transform {
    /// The transform `wl_output.transform` names (0 normal … 7 flipped-270), or None for another value.
    #[must_use]
    pub fn of_wayland(value: u32) -> Option<Self> {
        let turns = u8::try_from(value % 4).ok()?;
        match value {
            0..=3 => Some(Self { turns, flipped: false }),
            4..=7 => Some(Self { turns, flipped: true }),
            _ => None,
        }
    }

    fn is_identity(self) -> bool {
        self.turns == 0 && !self.flipped
    }

    /// The size of the picture shown for a buffer of `width` by `height`.
    #[must_use]
    pub fn shown_size(self, width: u32, height: u32) -> (u32, u32) {
        if self.turns % 2 == 1 { (height, width) } else { (width, height) }
    }

    /// The buffer pixel shown at (x, y) of the shown picture, for a buffer of `width` by `height`.
    fn source(self, x: u32, y: u32, width: u32, height: u32) -> (u32, u32) {
        // As the compositor drew it: the mirror image first, then the turn.
        let x = if self.flipped { self.shown_size(width, height).0 - 1 - x } else { x };
        match self.turns {
            0 => (x, y),
            1 => (y, height - 1 - x),
            2 => (width - 1 - x, height - 1 - y),
            _ => (width - 1 - y, x),
        }
    }
}

/// What the compositor said about a copied buffer: its size, row length, layout, and how it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    /// The pixel layout.
    pub layout: Layout,
    /// The rows are bottom to top.
    pub y_invert: bool,
    /// How the output shows the buffer.
    pub transform: Transform,
}

/// The picture the output showed, from the buffer's bytes: rows top to bottom as shown; and whether its pixels are
/// red first (RGBX, the compositor's XBGR8888) rather than BGRX.
///
/// The common cases (8-bit rows top to bottom, no padding, not turned, in either order) are the buffer itself, not
/// copied or converted: a key waits for none of it (converting 2560 x 1600 pixels took 81 ms). GTK shows either order,
/// and [`compose`] puts red-first pixels in order as it cuts, off the key's path.
///
/// # Errors
/// The bytes are fewer than the buffer's rows need, or the sizes are nonsense.
pub fn shown(raw: Vec<u8>, buffer: Buffer) -> Result<(Pixels, bool), String> {
    let Buffer { width, height, stride, layout, y_invert, transform } = buffer;
    let row = px(width) * BYTES;
    if width == 0 || height == 0 || px(stride) < row || raw.len() < px(stride) * (px(height) - 1) + row {
        return Err(format!("the compositor's picture is not {width}x{height} with rows of {stride} bytes"));
    }
    let eight_bit = matches!(layout, Layout::Bgrx | Layout::Rgbx);
    if eight_bit && !y_invert && transform.is_identity() && px(stride) == row {
        let mut data = raw;
        data.truncate(row * px(height));
        return Ok((Pixels { width, height, data }, layout == Layout::Rgbx));
    }
    let (shown_w, shown_h) = transform.shown_size(width, height);
    let mut out = Pixels::transparent(shown_w, shown_h);
    for y in 0..shown_h {
        for x in 0..shown_w {
            let (sx, sy) = transform.source(x, y, width, height);
            let sy = if y_invert { height - 1 - sy } else { sy };
            let start = px(sy) * px(stride) + px(sx) * BYTES;
            let pixel = bgrx(&raw[start..start + BYTES], layout);
            let at = (px(y) * px(shown_w) + px(x)) * BYTES;
            out.data[at..at + BYTES].copy_from_slice(&pixel);
        }
    }
    Ok((out, false))
}

/// A whole picture as copied (`red_first`: RGBX) made a [`Pixels`] picture: blue first, every pixel opaque (a copy's
/// fourth byte is whatever the compositor left there).
#[must_use]
pub fn opaque(mut picture: Pixels, red_first: bool) -> Pixels {
    for pixel in picture.data.as_chunks_mut::<BYTES>().0 {
        if red_first {
            pixel.swap(BLUE, RED);
        }
        pixel[ALPHA] = OPAQUE;
    }
    picture
}

/// One pixel of `layout` as BGRX.
fn bgrx(pixel: &[u8], layout: Layout) -> [u8; 4] {
    let word = || u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
    let eight = |shift: u32| -> u8 {
        // the top eight of the channel's ten bits, rounded: 1023 is 255
        let ten = (word() >> shift) & TEN_BITS;
        u8::try_from((ten * 255 + TEN_BITS / 2) / TEN_BITS).unwrap_or(u8::MAX)
    };
    match layout {
        Layout::Bgrx => [pixel[0], pixel[1], pixel[2], OPAQUE],
        Layout::Rgbx => [pixel[2], pixel[1], pixel[0], OPAQUE],
        Layout::Xrgb2101010 => [eight(0), eight(10), eight(20), OPAQUE],
        Layout::Xbgr2101010 => [eight(20), eight(10), eight(0), OPAQUE],
    }
}

/// An output in the layout: its place and size in logical pixels and its scale.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// The output's name (eDP-1).
    pub name: String,
    /// Left edge, logical pixels.
    pub x: f64,
    /// Top edge, logical pixels.
    pub y: f64,
    /// Width, logical pixels.
    pub width: f64,
    /// Height, logical pixels.
    pub height: f64,
    /// Device pixels per logical pixel.
    pub scale: f64,
}

impl Screen {
    /// This output with the scale of its picture, which is `width` by `height` pixels.
    ///
    /// GTK (4.24) works out a monitor's scale from its mode without the rotation: 1.78 instead of 1 for a
    /// 1920 × 1080 monitor in portrait.
    #[must_use]
    pub fn with_picture(self, (width, height): (u32, u32)) -> Self {
        let scale = f64::max(f64::from(width) / self.width, f64::from(height) / self.height);
        Self { scale, ..self }
    }

    /// Whether the logical point (x, y) is on this output.
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    /// Whether `area` and this output overlap.
    #[must_use]
    pub fn overlaps(&self, area: &Area) -> bool {
        area.x < self.x + self.width
            && area.x + area.width > self.x
            && area.y < self.y + self.height
            && area.y + area.height > self.y
    }

    /// `value` (a logical coordinate along x when `along_x`) moved onto this output's nearest pixel edge.
    #[must_use]
    pub fn snap(&self, value: f64, along_x: bool) -> f64 {
        let origin = if along_x { self.x } else { self.y };
        origin + ((value - origin) * self.scale).round() / self.scale
    }
}

/// A rectangle in the layout's logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Area {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl Area {
    /// The rectangle with corners (x0, y0) and (x1, y1), in either order.
    #[must_use]
    pub fn between(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { x: x0.min(x1), y: y0.min(y1), width: (x1 - x0).abs(), height: (y1 - y0).abs() }
    }

    /// The smallest rectangle around `points`; None for no points.
    #[must_use]
    pub fn around(points: &[(f64, f64)]) -> Option<Self> {
        let (first, rest) = points.split_first()?;
        let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0, first.1);
        for &(x, y) in rest {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        Some(Self::between(x0, y0, x1, y1))
    }

    /// Whether the logical point (x, y) is inside.
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// The scale a capture of `area` is made at: the highest of the outputs it is on, so no output loses pixels.
#[must_use]
pub fn scale_for(screens: &[Screen], area: &Area) -> Option<f64> {
    screens.iter().filter(|s| s.overlaps(area)).map(|s| s.scale).reduce(f64::max)
}

/// The size in pixels of a capture of `area` at `scale`.
#[must_use]
pub fn size_at(area: &Area, scale: f64) -> (u32, u32) {
    let pixels = |logical: f64| {
        let value = (logical * scale).round();
        if value <= 0.0 {
            0
        } else if value >= f64::from(u32::MAX) {
            u32::MAX
        } else {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // in range, checked above
            let whole = value as u32;
            whole
        }
    };
    (pixels(area.width), pixels(area.height))
}

/// The picture of `area` from the outputs' pictures (`frames`, in the order of `screens`), at the highest scale of
/// the outputs it is on: an output at that scale gives its own pixels, one at a lower scale is enlarged (each of
/// its pixels repeated). With an `outline`, only the pixels whose centre is inside it (non-zero winding) are kept;
/// every other pixel, and any pixel on no output, is transparent. None when `area` is on no output or has no pixel.
#[must_use]
pub fn compose(
    screens: &[Screen],
    frames: &[Frame<'_>],
    area: &Area,
    outline: Option<&[(f64, f64)]>,
) -> Option<Pixels> {
    let scale = scale_for(screens, area)?;
    let (width, height) = size_at(area, scale);
    if width == 0 || height == 0 {
        return None;
    }
    let mut out = Pixels::transparent(width, height);
    for (screen, frame) in screens.iter().zip(frames) {
        if screen.overlaps(area) {
            copy_from(&mut out, area, scale, screen, frame);
        }
    }
    if let Some(points) = outline {
        cut_to(&mut out, area, scale, points);
    }
    Some(out)
}

/// The output pixels of a capture of `area` at `scale` whose centres are on `screen`: a range of columns and rows.
fn covered(area: &Area, scale: f64, screen: &Screen, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let first = |edge: f64, start: f64, size: u32| -> u32 {
        // the first pixel whose centre start + (i + 0.5) / scale is at or past `edge`
        let index = ((edge - start) * scale - 0.5).ceil();
        clamp_index(index, size)
    };
    let x0 = first(screen.x, area.x, width);
    let x1 = first(screen.x + screen.width, area.x, width);
    let y0 = first(screen.y, area.y, height);
    let y1 = first(screen.y + screen.height, area.y, height);
    (x0, x1, y0, y1)
}

fn clamp_index(index: f64, size: u32) -> u32 {
    if index <= 0.0 {
        0
    } else if index >= f64::from(size) {
        size
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // in range, checked above
        let whole = index as u32;
        whole
    }
}

/// The source pixel under the centre of output pixel `index`, along one axis (clamped to the frame).
fn source_index(index: u32, area_start: f64, scale: f64, screen_start: f64, screen_scale: f64, size: u32) -> u32 {
    let centre = area_start + (f64::from(index) + 0.5) / scale;
    let pixel = ((centre - screen_start) * screen_scale).floor();
    clamp_index(pixel, size).min(size.saturating_sub(1))
}

fn copy_from(out: &mut Pixels, area: &Area, scale: f64, screen: &Screen, frame: &Frame<'_>) {
    let (x0, x1, y0, y1) = covered(area, scale, screen, out.width, out.height);
    let frame_row = px(frame.width) * BYTES;
    if x0 >= x1 || y0 >= y1 || frame.width == 0 || frame.data.len() < px(frame.height) * frame_row {
        return;
    }
    let out_row = out.row_len();
    let column = |x: u32| source_index(x, area.x, scale, screen.x, screen.scale, frame.width);
    let line = |y: u32| source_index(y, area.y, scale, screen.y, screen.scale, frame.height);
    // At the output's own scale each output pixel is one source pixel, in a run: copy the run.
    let run = (screen.scale - scale).abs() < SAME_SCALE && px(column(x1 - 1) - column(x0)) == px(x1 - x0 - 1);
    for y in y0..y1 {
        let target = px(y) * out_row;
        let source = px(line(y)) * frame_row;
        if run {
            let (from, to) = (source + px(column(x0)) * BYTES, target + px(x0) * BYTES);
            let len = px(x1 - x0) * BYTES;
            out.data[to..to + len].copy_from_slice(&frame.data[from..from + len]);
        } else {
            for x in x0..x1 {
                let from = source + px(column(x)) * BYTES;
                let to = target + px(x) * BYTES;
                out.data[to..to + BYTES].copy_from_slice(&frame.data[from..from + BYTES]);
            }
        }
        for x in x0..x1 {
            let at = target + px(x) * BYTES;
            if frame.red_first {
                out.data.swap(at + BLUE, at + RED);
            }
            out.data[at + ALPHA] = OPAQUE;
        }
    }
}

/// Make every pixel of `out` (a capture of `area` at `scale`) whose centre is outside `points` transparent.
fn cut_to(out: &mut Pixels, area: &Area, scale: f64, points: &[(f64, f64)]) {
    let row = out.row_len();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    for y in 0..out.height {
        let centre_y = area.y + (f64::from(y) + 0.5) / scale;
        crossings.clear();
        for (index, &(ax, ay)) in points.iter().enumerate() {
            let (bx, by) = points[(index + 1) % points.len()];
            // an edge counts where it crosses the row's centre line, its lower end in and its upper end out
            let (going_down, crosses) = (ay <= centre_y && by > centre_y, by <= centre_y && ay > centre_y);
            if going_down || crosses {
                let x = ax + (centre_y - ay) * (bx - ax) / (by - ay);
                crossings.push((x, if going_down { 1 } else { -1 }));
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let start = px(y) * row;
        let mut winding = 0;
        let mut edge = 0;
        for x in 0..out.width {
            let centre_x = area.x + (f64::from(x) + 0.5) / scale;
            while edge < crossings.len() && crossings[edge].0 <= centre_x {
                winding += crossings[edge].1;
                edge += 1;
            }
            if winding == 0 {
                let at = start + px(x) * BYTES;
                out.data[at..at + BYTES].fill(0);
            }
        }
    }
}

/// `image` made `width` by `height` (a thumbnail), each pixel the average of the pixels it covers; alpha is kept and
/// the colours weighted by it.
#[must_use]
pub fn resize(image: &Pixels, width: u32, height: u32) -> Pixels {
    let (width, height) = (width.max(1), height.max(1));
    let mut out = Pixels::transparent(width, height);
    let span = |index: u32, size: u32, total: u32| -> (u32, u32) {
        let from = u64::from(index) * u64::from(total) / u64::from(size);
        let to = (u64::from(index + 1) * u64::from(total)).div_ceil(u64::from(size));
        (u32::try_from(from).unwrap_or(total), u32::try_from(to).unwrap_or(total).max(1))
    };
    for y in 0..height {
        let (sy0, sy1) = span(y, height, image.height);
        for x in 0..width {
            let (sx0, sx1) = span(x, width, image.width);
            let mut sums = [0u64; 4];
            let mut count = 0u64;
            for sy in sy0..sy1.min(image.height) {
                for sx in sx0..sx1.min(image.width) {
                    let pixel = image.at(sx, sy);
                    let alpha = u64::from(pixel[ALPHA]);
                    for channel in BLUE..=RED {
                        sums[channel] += u64::from(pixel[channel]) * alpha;
                    }
                    sums[ALPHA] += alpha;
                    count += 1;
                }
            }
            let at = (px(y) * px(width) + px(x)) * BYTES;
            // a pixel over only transparent ones stays transparent
            for channel in BLUE..=RED {
                if let Some(mean) = sums[channel].checked_div(sums[ALPHA]) {
                    out.data[at + channel] = u8::try_from(mean).unwrap_or(u8::MAX);
                }
            }
            if let Some(mean) = sums[ALPHA].checked_div(count) {
                out.data[at + ALPHA] = u8::try_from(mean).unwrap_or(u8::MAX);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture whose every pixel says where it is: blue x, green y, red 7.
    fn numbered(width: u32, height: u32) -> Pixels {
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                data.extend_from_slice(&[u8::try_from(x).unwrap(), u8::try_from(y).unwrap(), 7, 0]);
            }
        }
        Pixels { width, height, data }
    }

    fn screen(name: &str, x: f64, y: f64, width: f64, height: f64, scale: f64) -> Screen {
        Screen { name: name.to_owned(), x, y, width, height, scale }
    }

    fn buffer(width: u32, height: u32, layout: Layout) -> Buffer {
        Buffer { width, height, stride: width * 4, layout, y_invert: false, transform: Transform::default() }
    }

    /// The picture only (the cases below are blue first, or converted to it).
    fn shown(raw: Vec<u8>, buffer: Buffer) -> Result<Pixels, String> {
        super::shown(raw, buffer).map(|(picture, _red_first)| picture)
    }

    #[test]
    fn an_upright_red_first_buffer_is_kept_as_it_is_and_put_in_order_when_cut() {
        let mut raw = numbered(3, 2).data;
        for pixel in raw.chunks_mut(4) {
            pixel.swap(0, 2); // as the compositor wrote it: red (7) first, blue (x) third
        }
        let pointer = raw.as_ptr();
        let (picture, red_first) = super::shown(raw, buffer(3, 2, Layout::Rgbx)).unwrap();
        assert!(red_first);
        assert_eq!(picture.data.as_ptr(), pointer, "not copied or converted on the key's path");
        let screens = [screen("A", 0.0, 0.0, 3.0, 2.0, 1.0)];
        let frame = Frame { red_first, ..picture.frame() };
        let cut = compose(&screens, &[frame], &Area { x: 1.0, y: 0.0, width: 2.0, height: 2.0 }, None).unwrap();
        assert_eq!(cut.at(0, 0), [1, 0, 7, 255], "blue first again in the picture saved");
        assert_eq!(cut.at(1, 1), [2, 1, 7, 255]);
    }

    #[test]
    fn an_upright_bgrx_buffer_is_the_picture_itself() {
        let raw = numbered(3, 2).data;
        let pointer = raw.as_ptr();
        let shown = shown(raw, buffer(3, 2, Layout::Bgrx)).unwrap();
        assert_eq!(shown.data.as_ptr(), pointer, "not copied");
        assert_eq!(shown.at(2, 1), [2, 1, 7, 0]);
    }

    #[test]
    fn padded_upside_down_and_other_orders_are_put_right() {
        // two pixels a row, 12 bytes a row (4 of padding), red first
        let raw = vec![1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, 10, 11, 12, 0, 13, 14, 15, 0, 9, 9, 9, 9];
        let mut info = Buffer { stride: 12, ..buffer(2, 2, Layout::Rgbx) };
        let upright = shown(raw.clone(), info).unwrap();
        assert_eq!(upright.data, vec![3, 2, 1, 255, 6, 5, 4, 255, 12, 11, 10, 255, 15, 14, 13, 255]);
        info.y_invert = true;
        let flipped = shown(raw, info).unwrap();
        assert_eq!(flipped.data, vec![12, 11, 10, 255, 15, 14, 13, 255, 3, 2, 1, 255, 6, 5, 4, 255]);
    }

    #[test]
    fn ten_bit_pixels_become_eight_bit() {
        // blue 1023, green 512, red 0 in the low-to-high order of XRGB2101010
        let word: u32 = 1023 | (512 << 10);
        let raw = word.to_le_bytes().to_vec();
        assert_eq!(shown(raw.clone(), buffer(1, 1, Layout::Xrgb2101010)).unwrap().data, vec![255, 128, 0, 255]);
        assert_eq!(shown(raw, buffer(1, 1, Layout::Xbgr2101010)).unwrap().data, vec![0, 128, 255, 255]);
    }

    #[test]
    fn a_turned_outputs_buffer_is_shown_upright() {
        // The desktop, 3 wide and 2 high, as the compositor draws it into the buffer for each transform:
        //   a b c
        //   d e f
        let buffers = [
            (0, 3, "abcdef"),
            (1, 2, "cfbead"),
            (2, 3, "fedcba"),
            (3, 2, "daebfc"),
            (4, 3, "cbafed"),
            (5, 2, "adbecf"),
            (6, 3, "defabc"),
            (7, 2, "fcebda"),
        ];
        let pixels = |text: &str| text.bytes().flat_map(|letter| [letter, 0, 0, 0]).collect::<Vec<u8>>();
        for (transform, width, drawn) in buffers {
            let transform = Transform::of_wayland(transform).unwrap();
            let picture = Buffer { transform, ..buffer(width, 6 / width, Layout::Bgrx) };
            let upright = shown(pixels(drawn), picture).unwrap();
            assert_eq!((upright.width, upright.height), (3, 2), "{transform:?}");
            let letters: String = upright.data.iter().step_by(BYTES).map(|&b| char::from(b)).collect();
            assert_eq!(letters, "abcdef", "{transform:?}");
        }
        assert_eq!(Transform::of_wayland(8), None);
    }

    #[test]
    fn a_screens_scale_is_that_of_its_picture() {
        // what GTK says about a 1920 x 1080 monitor in portrait
        let portrait = screen("A", 0.0, 0.0, 1080.0, 1920.0, 1920.0 / 1080.0).with_picture((1080, 1920));
        assert_eq!(portrait, screen("A", 0.0, 0.0, 1080.0, 1920.0, 1.0));
        // the logical size is rounded: 1920 / 1.75 is 1097.14
        let rounded = screen("B", 0.0, 0.0, 1097.0, 617.0, 1.75).with_picture((1920, 1080));
        assert!((rounded.scale - 1.75).abs() < 0.001, "{}", rounded.scale);
    }

    #[test]
    fn a_copied_picture_is_made_blue_first_and_opaque() {
        let copied = Pixels { width: 2, height: 1, data: vec![10, 20, 30, 0, 40, 50, 60, 7] };
        assert_eq!(opaque(copied.clone(), false).data, [10, 20, 30, 255, 40, 50, 60, 255]);
        assert_eq!(opaque(copied, true).data, [30, 20, 10, 255, 60, 50, 40, 255], "red first: red and blue swap");
    }

    #[test]
    fn too_few_bytes_are_refused() {
        assert!(shown(vec![0; 15], buffer(2, 2, Layout::Bgrx)).is_err());
        assert!(shown(vec![0; 16], Buffer { stride: 4, ..buffer(2, 2, Layout::Bgrx) }).is_err());
        assert!(shown(Vec::new(), buffer(0, 2, Layout::Bgrx)).is_err());
    }

    #[test]
    fn a_region_is_exactly_its_pixels_at_any_scale() {
        for scale in [1.0, 1.5, 2.0] {
            let screens = [screen("A", 0.0, 0.0, 100.0, 80.0, scale)];
            let frame = numbered(size_at(&Area { width: 100.0, height: 80.0, ..Area::default() }, scale).0, 120);
            // device pixels 7 to 30 across and 9 to 20 down, as logical pixels at this scale
            let (left, top, right, bottom) = (7u32, 9u32, 31u32, 21u32);
            let logical = |px: u32| f64::from(px) / scale;
            let area = Area {
                x: logical(left),
                y: logical(top),
                width: logical(right) - logical(left),
                height: logical(bottom) - logical(top),
            };
            let picture = compose(&screens, &[frame.frame()], &area, None).unwrap();
            assert_eq!((picture.width, picture.height), (right - left, bottom - top), "scale {scale}");
            for y in 0..picture.height {
                for x in 0..picture.width {
                    let mut expected = frame.at(left + x, top + y);
                    expected[3] = 255;
                    assert_eq!(picture.at(x, y), expected, "scale {scale} pixel {x},{y}");
                }
            }
        }
    }

    #[test]
    fn across_two_outputs_each_gives_its_own_pixels_and_a_gap_is_transparent() {
        // A at 0..4, B at 6..10 (a gap of 2 between), both scale 1, B one row lower
        let screens = [screen("A", 0.0, 0.0, 4.0, 3.0, 1.0), screen("B", 6.0, 1.0, 4.0, 3.0, 1.0)];
        let (a, mut b) = (numbered(4, 3), numbered(4, 3));
        for pixel in b.data.chunks_mut(4) {
            pixel[2] = 9; // red 9 marks B
        }
        let picture =
            compose(&screens, &[a.frame(), b.frame()], &Area { x: 2.0, y: 0.0, width: 6.0, height: 2.0 }, None)
                .unwrap();
        assert_eq!((picture.width, picture.height), (6, 2));
        assert_eq!(picture.at(0, 0), [2, 0, 7, 255], "A's (2, 0)");
        assert_eq!(picture.at(1, 1), [3, 1, 7, 255], "A's (3, 1)");
        assert_eq!(picture.at(2, 0), [0, 0, 0, 0], "between the outputs");
        assert_eq!(picture.at(4, 0), [0, 0, 0, 0], "above B");
        assert_eq!(picture.at(4, 1), [0, 0, 9, 255], "B's (0, 0)");
        assert_eq!(picture.at(5, 1), [1, 0, 9, 255], "B's (1, 0)");
    }

    #[test]
    fn a_lower_scale_output_is_enlarged_to_the_highest_scale_of_the_capture() {
        let screens = [screen("A", 0.0, 0.0, 2.0, 1.0, 2.0), screen("B", 2.0, 0.0, 2.0, 1.0, 1.0)];
        let (a, b) = (numbered(4, 2), numbered(2, 1));
        let picture =
            compose(&screens, &[a.frame(), b.frame()], &Area { x: 0.0, y: 0.0, width: 4.0, height: 1.0 }, None)
                .unwrap();
        assert_eq!((picture.width, picture.height), (8, 2));
        assert_eq!(&picture.at(3, 1)[..2], &[3, 1], "A's own pixels");
        assert_eq!(&picture.at(4, 0)[..2], &[0, 0], "B's first pixel, twice as large");
        assert_eq!(&picture.at(5, 1)[..2], &[0, 0]);
        assert_eq!(&picture.at(6, 0)[..2], &[1, 0]);
    }

    #[test]
    fn a_lasso_keeps_the_pixels_whose_centres_are_inside_and_clears_the_rest() {
        let screens = [screen("A", 0.0, 0.0, 10.0, 10.0, 1.0)];
        let frame = numbered(10, 10);
        // a triangle: (0,0), (8,0), (0,8); a pixel is inside when x + y + 1 < 8 (its centre below the diagonal)
        let outline = [(0.0, 0.0), (8.0, 0.0), (0.0, 8.0)];
        let area = Area::around(&outline).unwrap();
        let picture = compose(&screens, &[frame.frame()], &area, Some(&outline)).unwrap();
        assert_eq!((picture.width, picture.height), (8, 8));
        for y in 0..8 {
            for x in 0..8 {
                let inside = x + y + 1 < 8;
                let expected =
                    if inside { [u8::try_from(x).unwrap(), u8::try_from(y).unwrap(), 7, 255] } else { [0; 4] };
                assert_eq!(picture.at(x, y), expected, "{x},{y}");
            }
        }
    }

    #[test]
    fn a_lasso_that_crosses_itself_keeps_every_enclosed_part() {
        // a figure of eight around (1,1)-(3,3) and (5,5)-(7,7): both loops are kept, the corners between are not
        let outline = [
            (1.0, 1.0),
            (3.0, 1.0),
            (3.0, 3.0),
            (5.0, 5.0),
            (7.0, 5.0),
            (7.0, 7.0),
            (5.0, 7.0),
            (5.0, 5.0),
            (3.0, 3.0),
            (1.0, 3.0),
        ];
        let screens = [screen("A", 0.0, 0.0, 10.0, 10.0, 1.0)];
        let frame = numbered(10, 10);
        let area = Area::around(&outline).unwrap();
        let picture = compose(&screens, &[frame.frame()], &area, Some(&outline)).unwrap();
        assert_eq!(picture.at(0, 0)[3], 255, "the first loop");
        assert_eq!(picture.at(5, 5)[3], 255, "the second loop");
        assert_eq!(picture.at(5, 0)[3], 0, "outside both");
    }

    #[test]
    fn nothing_is_made_of_an_area_off_every_output_or_of_no_size() {
        let screens = [screen("A", 0.0, 0.0, 10.0, 10.0, 1.0)];
        let frame = numbered(10, 10);
        assert_eq!(compose(&screens, &[frame.frame()], &Area { x: 20.0, y: 0.0, width: 5.0, height: 5.0 }, None), None);
        assert_eq!(compose(&screens, &[frame.frame()], &Area { x: 2.0, y: 2.0, width: 0.0, height: 5.0 }, None), None);
    }

    #[test]
    fn a_point_snaps_to_the_nearest_device_pixel_edge_of_its_output() {
        let at = screen("A", 100.0, 0.0, 100.0, 100.0, 1.5);
        assert_eq!(at.snap(100.5, true), 100.0 + 1.0 / 1.5);
        assert_eq!(at.snap(101.0, true), 100.0 + 2.0 / 1.5);
        assert_eq!(at.snap(7.2, false), 7.0 + 1.0 / 3.0);
    }

    #[test]
    fn resizing_averages_the_pixels_each_covers_weighted_by_their_alpha() {
        let mut image = Pixels::transparent(4, 2);
        for (index, pixel) in image.data.chunks_mut(4).enumerate() {
            let value = if index % 2 == 0 { 0 } else { 200 };
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        let small = resize(&image, 2, 1);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.at(0, 0), [100, 100, 100, 255]);
        assert_eq!(resize(&image, 4, 2), image, "at its own size it is itself");
        // half of it transparent: the colour is the opaque half's, the alpha half
        let mut half = Pixels::transparent(2, 1);
        half.data[..4].copy_from_slice(&[40, 80, 120, 255]);
        assert_eq!(resize(&half, 1, 1).at(0, 0), [40, 80, 120, 127]);
    }
}
