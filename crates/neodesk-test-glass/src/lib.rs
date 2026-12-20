// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The glass audit's eyes (`tests/ui/glass.py`, `tests/ui/test_glass.py`): what six screenshots say about the panels
//! on screen. For the UI tests only; nothing of it is packaged.
//!
//! The screenshots are of the resting desktop and of the state being audited, each over three wallpapers: the light
//! test pattern, plain white and plain black. Over white and black, the wallpaper's share of each pixel shows how much
//! of it is covered by what is drawn over it (coverage 1: nothing of the wallpaper comes through; 0: nothing is drawn
//! there). The wallpaper as seen through what is drawn is (over the pattern - over black) / (over white - over black),
//! pixel by pixel: what the panels draw themselves, and how much of the wallpaper they let through (less where their
//! own text is), both cancel out. In it the pattern's fine detail (its high-pass: each pixel less the mean of the 5x5
//! pixels around it) is either as sharp as at rest (seen through clear glass) or gone (frosted: blurred away). Where
//! almost nothing comes through ([`THROUGH_MIN`]) nothing can be seen, and the pixel is left out, with the high-pass
//! of its neighbours.
//!
//! [`measure`] gives, per square block of the screen: the state's mean coverage, the resting desktop's, the share of
//! the block's pixels that differ from the resting desktop over white or black (by more than [`CHANGED`]), the two
//! sums the sharpness of what is seen through is worked out from, over any region: the state's high-pass times the
//! resting desktop's, and the resting desktop's squared (sharp share = the first over the second, summed over the
//! region: 1 for clear glass or bare wallpaper, about 0 behind frost), and the share of the block's pixels that are
//! blurred where nothing covers them: the wallpaper seen there differs from the resting wallpaper by more than
//! [`BLURRED`] while less of it is hidden than the caller's `covered` (frost alone hides about 0.1: the compositor
//! darkens what it blurs; a panel's border or antialiased edge hides more). Behind frosted glass the wallpaper is
//! blurred and covered; clear glass leaves it as it was (only dimmed, which is divided out); frost reaching past what
//! a panel draws (blur past its rounded corners, a blurred box beside it) is blurred and uncovered.

use std::fmt;

/// A pixel differs from the resting desktop by more than this (of 255) on some channel.
pub const CHANGED: f64 = 8.0;
/// Less of the wallpaper than this (of 255, over white less over black) comes through: nothing can be seen there.
pub const THROUGH_MIN: f64 = 6.0;
/// The wallpaper seen through a pixel is blurred when it differs from the resting wallpaper by more than this (of 255).
pub const BLURRED: f64 = 16.0;
/// Something is drawn on a pixel that hides at least this share of the wallpaper (frost alone hides about 0.1) above
/// what dims the whole screen.
pub const COVERED: f64 = 0.2;
const HIGH_PASS_RADIUS: usize = 2;
const MAX_LEVEL: f64 = 255.0;
const LUMA: [f64; 3] = [0.299, 0.587, 0.114];
const PPM_FIELDS: usize = 4;

/// A screenshot: RGB bytes, row by row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    /// Pixels across.
    pub width: usize,
    /// Pixels down.
    pub height: usize,
    /// Three bytes a pixel.
    pub rgb: Vec<u8>,
}

/// Why screenshots cannot be measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not an 8-bit binary PPM (as grim writes them).
    NotPpm(String),
    /// The screenshots are not all the same size.
    Sizes,
    /// A block size of 0, or larger than the screen.
    Block(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotPpm(why) => write!(f, "not an 8-bit binary PPM: {why}"),
            Self::Sizes => write!(f, "the screenshots differ in size"),
            Self::Block(size) => write!(f, "a block of {size} pixels does not fit the screen"),
        }
    }
}

impl std::error::Error for Error {}

impl Shot {
    /// A binary PPM (P6, 8 bits): four header fields, one white space byte, then the pixels.
    ///
    /// # Errors
    /// The data is not such a PPM, or is short.
    pub fn from_ppm(data: &[u8]) -> Result<Self, Error> {
        let mut at = 0;
        let mut fields = Vec::with_capacity(PPM_FIELDS);
        while fields.len() < PPM_FIELDS {
            while data.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            let start = at;
            while data.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
                at += 1;
            }
            if start == at {
                return Err(Error::NotPpm("its header is cut short".to_owned()));
            }
            fields.push(String::from_utf8_lossy(&data[start..at]).into_owned());
        }
        if fields[0] != "P6" || fields[3] != "255" {
            return Err(Error::NotPpm(format!("its header is {fields:?}")));
        }
        let size = |field: &str| field.parse::<usize>().map_err(|_| Error::NotPpm(format!("its size is {field:?}")));
        let (width, height) = (size(&fields[1])?, size(&fields[2])?);
        let start = at + 1;
        let rgb = data
            .get(start..start + width * height * 3)
            .ok_or_else(|| Error::NotPpm("its pixels are cut short".to_owned()))?
            .to_vec();
        Ok(Self { width, height, rgb })
    }

    fn channel(&self, pixel: usize, c: usize) -> f64 {
        f64::from(self.rgb[pixel * 3 + c])
    }

    fn luminance(&self, pixel: usize) -> f64 {
        (0..3).map(|c| LUMA[c] * self.channel(pixel, c)).sum()
    }
}

/// What one block of the screen shows (see the crate's description).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    /// The state's mean coverage.
    pub coverage: f64,
    /// The resting desktop's mean coverage.
    pub rest_coverage: f64,
    /// The share of the block's pixels that differ from the resting desktop.
    pub changed: f64,
    /// The state's high-pass times the resting desktop's, summed.
    pub cross: f64,
    /// The resting desktop's high-pass squared, summed.
    pub detail: f64,
    /// The share of the block's pixels blurred where nothing covers them.
    pub blurred_bare: f64,
}

/// One wallpaper's screenshots, of one moment: over the pattern, over white, over black.
pub type Trio<'a> = [&'a Shot; 3];

/// The wallpaper as seen through what is drawn (0 to 255), or None where too little of it comes through.
fn seen([pattern, white, black]: Trio<'_>) -> Vec<Option<f64>> {
    (0..pattern.width * pattern.height)
        .map(|p| {
            let through = white.luminance(p) - black.luminance(p);
            (through >= THROUGH_MIN).then(|| (pattern.luminance(p) - black.luminance(p)) / through * MAX_LEVEL)
        })
        .collect()
}

/// Each pixel less the mean of the (2r+1)^2 pixels around it, where it and all of them are seen (else None).
fn high_pass(values: &[Option<f64>], width: usize, height: usize) -> Vec<Option<f64>> {
    let stride = width + 1;
    let (mut sums, mut counts) = (vec![0.0; stride * (height + 1)], vec![0usize; stride * (height + 1)]);
    for y in 0..height {
        let (mut row, mut row_count) = (0.0, 0);
        for x in 0..width {
            if let Some(value) = values[y * width + x] {
                row += value;
                row_count += 1;
            }
            sums[(y + 1) * stride + x + 1] = sums[y * stride + x + 1] + row;
            counts[(y + 1) * stride + x + 1] = counts[y * stride + x + 1] + row_count;
        }
    }
    let r = HIGH_PASS_RADIUS;
    let full = (2 * r + 1) * (2 * r + 1);
    let mut out = vec![None; width * height];
    for y in r..height.saturating_sub(r) {
        for x in r..width.saturating_sub(r) {
            let Some(value) = values[y * width + x] else { continue };
            let (top, bottom, left, right) = ((y - r) * stride, (y + r + 1) * stride, x - r, x + r + 1);
            let count = counts[bottom + right] + counts[top + left] - counts[top + right] - counts[bottom + left];
            if count == full {
                let sum = sums[bottom + right] + sums[top + left] - sums[top + right] - sums[bottom + left];
                #[allow(clippy::cast_precision_loss)] // 25 pixels
                let mean = sum / full as f64;
                out[y * width + x] = Some(value - mean);
            }
        }
    }
    out
}

fn coverage(white: &Shot, black: &Shot, pixel: usize) -> f64 {
    let through: f64 = (0..3).map(|c| white.channel(pixel, c) - black.channel(pixel, c)).sum::<f64>() / 3.0;
    (1.0 - through / MAX_LEVEL).clamp(0.0, 1.0)
}

fn differs(state: &Trio<'_>, rest: &Trio<'_>, pixel: usize) -> bool {
    (1..3).any(|i| (0..3).any(|c| (state[i].channel(pixel, c) - rest[i].channel(pixel, c)).abs() > CHANGED))
}

/// The blocks of `block` x `block` pixels, row by row, and how many there are across and down.
///
/// # Errors
/// The screenshots differ in size, or the block does not fit them.
pub fn measure(
    block: usize,
    covered: f64,
    rest: Trio<'_>,
    state: Trio<'_>,
) -> Result<(usize, usize, Vec<Block>), Error> {
    let (width, height) = (rest[0].width, rest[0].height);
    if rest.iter().chain(state.iter()).any(|s| s.width != width || s.height != height) {
        return Err(Error::Sizes);
    }
    if block == 0 || block > width || block > height {
        return Err(Error::Block(block));
    }
    let (rest_seen, state_seen) = (seen(rest), seen(state));
    let rest_detail = high_pass(&rest_seen, width, height);
    let state_detail = high_pass(&state_seen, width, height);
    let (columns, rows) = (width / block, height / block);
    #[allow(clippy::cast_precision_loss)] // a block's pixel count
    let pixels = (block * block) as f64;
    let mut blocks = Vec::with_capacity(columns * rows);
    for row in 0..rows {
        for column in 0..columns {
            let mut found =
                Block { coverage: 0.0, rest_coverage: 0.0, changed: 0.0, cross: 0.0, detail: 0.0, blurred_bare: 0.0 };
            for y in row * block..(row + 1) * block {
                for x in column * block..(column + 1) * block {
                    let p = y * width + x;
                    let hidden = coverage(state[1], state[2], p);
                    found.coverage += hidden;
                    if hidden < covered
                        && let (Some(now), Some(then)) = (state_seen[p], rest_seen[p])
                        && (now - then).abs() > BLURRED
                    {
                        found.blurred_bare += 1.0;
                    }
                    found.rest_coverage += coverage(rest[1], rest[2], p);
                    if differs(&state, &rest, p) {
                        found.changed += 1.0;
                    }
                    if let (Some(now), Some(then)) = (state_detail[p], rest_detail[p]) {
                        found.cross += now * then;
                        found.detail += then * then;
                    }
                }
            }
            found.coverage /= pixels;
            found.rest_coverage /= pixels;
            found.changed /= pixels;
            found.blurred_bare /= pixels;
            blocks.push(found);
        }
    }
    Ok((columns, rows, blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: usize = 64;

    fn shot(colour: impl Fn(usize, usize) -> [u8; 3]) -> Shot {
        let rgb = (0..SIZE * SIZE).flat_map(|p| colour(p % SIZE, p / SIZE)).collect();
        Shot { width: SIZE, height: SIZE, rgb }
    }

    fn checks(x: usize, y: usize) -> [u8; 3] {
        if (x / 2 + y / 3).is_multiple_of(2) { [255, 255, 255] } else { [20, 20, 20] }
    }

    /// A panel of `alpha` and colour 40 over `wallpaper`, the wallpaper first passed through `behind`.
    fn panel(alpha: f64, wallpaper: impl Fn(usize, usize) -> [u8; 3], behind: impl Fn(f64) -> f64) -> Shot {
        shot(|x, y| {
            let under = behind(f64::from(wallpaper(x, y)[0]));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 255
            let level = (alpha * 40.0 + (1.0 - alpha) * under).round() as u8;
            [level; 3]
        })
    }

    fn share(blocks: &[Block]) -> f64 {
        blocks.iter().map(|b| b.cross).sum::<f64>() / blocks.iter().map(|b| b.detail).sum::<f64>()
    }

    fn rest() -> [Shot; 3] {
        [shot(checks), shot(|_, _| [255; 3]), shot(|_, _| [0; 3])]
    }

    fn measured(state: &[Shot; 3]) -> Vec<Block> {
        let rest = rest();
        measure(16, COVERED, [&rest[0], &rest[1], &rest[2]], [&state[0], &state[1], &state[2]])
            .map_or_default(|(_, _, b)| b)
    }

    #[test]
    fn clear_glass_shows_the_wallpaper_as_sharp_as_at_rest() {
        let clear = |level: f64| level;
        let state = [panel(0.9, checks, clear), panel(0.9, |_, _| [255; 3], clear), panel(0.9, |_, _| [0; 3], clear)];
        let blocks = measured(&state);
        assert!((share(&blocks) - 1.0).abs() < 0.05, "{}", share(&blocks));
        assert!(blocks.iter().all(|b| (b.coverage - 0.9).abs() < 0.01 && (b.changed - 1.0).abs() < f64::EPSILON));
    }

    #[test]
    fn frosted_glass_blurs_the_wallpaper_away() {
        let mean = f64::midpoint(255.0, 20.0); // the checks, blurred flat
        let state =
            [panel(0.9, checks, |_| mean), panel(0.9, |_, _| [255; 3], |l| l), panel(0.9, |_, _| [0; 3], |l| l)];
        assert!(share(&measured(&state)).abs() < 0.01);
    }

    #[test]
    fn the_wallpaper_at_rest_is_its_own_reference() {
        let rest = rest();
        let (columns, rows, blocks) =
            measure(16, COVERED, [&rest[0], &rest[1], &rest[2]], [&rest[0], &rest[1], &rest[2]]).unwrap_or((
                0,
                0,
                Vec::new(),
            ));
        assert_eq!((columns, rows), (4, 4));
        assert!((share(&blocks) - 1.0).abs() < 1e-9);
        assert!(blocks.iter().all(|b| b.coverage.abs() < f64::EPSILON && b.changed.abs() < f64::EPSILON));
    }

    #[test]
    fn frost_where_nothing_is_drawn_is_found_and_an_edge_or_clear_glass_is_not() {
        let mean = f64::midpoint(255.0, 20.0);
        // Blurred and uncovered: the compositor blurred a box the panel does not draw on (brightness kept).
        let blurred = [panel(0.0, checks, |_| mean), shot(|_, _| [255; 3]), shot(|_, _| [0; 3])];
        assert!(measured(&blurred).iter().all(|b| b.blurred_bare > 0.4), "frost past the panel");
        // A thin antialiased edge (coverage 0.3) and clear glass: as sharp as at rest.
        let clear = |level: f64| level;
        for alpha in [0.3, 0.9] {
            let state =
                [panel(alpha, checks, clear), panel(alpha, |_, _| [255; 3], clear), panel(alpha, |_, _| [0; 3], clear)];
            assert!(measured(&state).iter().all(|b| b.blurred_bare.abs() < f64::EPSILON), "{alpha}");
        }
        // Frosted glass that covers what it blurs.
        let frosted =
            [panel(0.9, checks, |_| mean), panel(0.9, |_, _| [255; 3], |l| l), panel(0.9, |_, _| [0; 3], |l| l)];
        assert!(measured(&frosted).iter().all(|b| b.blurred_bare.abs() < f64::EPSILON));
    }

    #[test]
    fn where_nothing_comes_through_nothing_is_judged() {
        let state = [shot(|_, _| [40; 3]), shot(|_, _| [40; 3]), shot(|_, _| [40; 3])];
        let blocks = measured(&state);
        assert!(
            blocks.iter().all(|b| b.detail.abs() < f64::EPSILON && b.cross.abs() < f64::EPSILON && b.coverage > 0.99)
        );
    }

    #[test]
    fn bad_input_is_refused() {
        assert!(matches!(Shot::from_ppm(b"P5 2 2 255 abcd"), Err(Error::NotPpm(_))));
        assert!(matches!(Shot::from_ppm(b"P6 2 2 255 abc"), Err(Error::NotPpm(_))));
        let good = Shot::from_ppm(b"P6 1 1 255 \x01\x02\x03").unwrap_or_else(|_| shot(|_, _| [0; 3]));
        assert_eq!(good.rgb, vec![1, 2, 3]);
        let rest = rest();
        assert_eq!(
            measure(16, COVERED, [&good, &rest[1], &rest[2]], [&rest[0], &rest[1], &rest[2]]),
            Err(Error::Sizes)
        );
        assert_eq!(
            measure(0, COVERED, [&rest[0], &rest[1], &rest[2]], [&rest[0], &rest[1], &rest[2]]),
            Err(Error::Block(0))
        );
    }
}
