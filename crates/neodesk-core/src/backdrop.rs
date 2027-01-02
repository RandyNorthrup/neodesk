// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The image behind the desktop, the lock screen and the login screen, no larger than its screen shows it.
//!
//! GTK keeps an image at its full size, in memory and on the graphics card, and makes smaller copies of it there to draw
//! it at less than half its size. A 3840x2400 wallpaper took 82 MB of graphics memory on a 1920x1080 screen that way. An
//! image that is larger than the screen shows it is made smaller once, when it is decoded, and the rest is let go.

use std::path::Path;

use gtk::gdk;
use gtk::prelude::*;

/// So many threads make an image smaller.
const WORKERS: usize = 4;

/// An image's pixels: rows of `stride` bytes, one byte a channel.
#[derive(Debug, Clone)]
pub struct Pixels {
    /// The rows.
    pub bytes: glib::Bytes,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// `R8g8b8` or `R8g8b8a8Premultiplied` from [`load`].
    pub format: gdk::MemoryFormat,
}

impl Pixels {
    /// A texture that keeps them in memory.
    #[must_use]
    pub fn texture(&self) -> gdk::Texture {
        gdk::MemoryTexture::new(self.width, self.height, self.format, &self.bytes, self.stride).upcast()
    }
}

/// A decoded image.
#[derive(Debug)]
pub enum Image {
    /// One byte a channel, no larger than the screen shows it.
    Pixels(Pixels),
    /// Any other format, as decoded, so that its precision is kept.
    Texture(gdk::Texture),
}

impl Image {
    /// What a widget shows.
    #[must_use]
    pub fn into_texture(self) -> gdk::Texture {
        match self {
            Self::Pixels(pixels) => pixels.texture(),
            Self::Texture(texture) => texture,
        }
    }
}

/// How the settings' `fit` places an image on the screen.
#[must_use]
pub fn content_fit(fit: &str) -> gtk::ContentFit {
    match fit {
        "fit" => gtk::ContentFit::Contain,
        "centre" => gtk::ContentFit::ScaleDown,
        "stretch" => gtk::ContentFit::Fill,
        _ => gtk::ContentFit::Cover,
    }
}

/// The pixels of `monitor`.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // a screen's size
pub fn screen_size(monitor: &gdk::Monitor) -> (i32, i32) {
    let (geometry, scale) = (monitor.geometry(), monitor.scale());
    let pixels = |length: i32| (f64::from(length) * scale).round() as i32;
    (pixels(geometry.width()), pixels(geometry.height()))
}

/// Decode the image `path` for a screen of `screen` pixels that shows it as `fit`. Eight-bit RGB stays as it is and
/// eight-bit RGBA becomes premultiplied, as GTK's renderer converts it for its own copy.
///
/// # Errors
/// GTK's message when the image can't be read.
pub fn load(path: &Path, fit: gtk::ContentFit, screen: (i32, i32)) -> Result<Image, String> {
    use gdk::MemoryFormat as F;
    let texture = gdk::Texture::from_filename(path).map_err(|e| e.message().to_owned())?;
    let format = match texture.format() {
        F::R8g8b8 => F::R8g8b8,
        F::R8g8b8a8
        | F::R8g8b8a8Premultiplied
        | F::B8g8r8a8
        | F::B8g8r8a8Premultiplied
        | F::A8r8g8b8
        | F::A8r8g8b8Premultiplied
        | F::A8b8g8r8 => F::R8g8b8a8Premultiplied,
        _ => return Ok(Image::Texture(texture)),
    };
    let mut downloader = gdk::TextureDownloader::new(&texture);
    downloader.set_format(format);
    let (bytes, stride) = downloader.download_bytes();
    let pixels = Pixels { bytes, width: texture.width(), height: texture.height(), stride, format };
    let shown = shown_size((pixels.width, pixels.height), fit, screen);
    Ok(Image::Pixels(smaller(&pixels, shown).unwrap_or(pixels)))
}

/// The size that `image` has on a screen of `screen` pixels, as far as it is smaller than its own.
#[allow(clippy::cast_possible_truncation)] // no larger than the image
fn shown_size(image: (i32, i32), fit: gtk::ContentFit, screen: (i32, i32)) -> (i32, i32) {
    if screen.0 <= 0 || screen.1 <= 0 {
        return image; // not known yet
    }
    let (across, down) = (f64::from(screen.0) / f64::from(image.0), f64::from(screen.1) / f64::from(image.1));
    let (across, down) = match fit {
        gtk::ContentFit::Fill => (across, down),
        gtk::ContentFit::Cover => (across.max(down), across.max(down)),
        _ => (across.min(down), across.min(down)),
    };
    let size = |length: i32, factor: f64| ((f64::from(length) * factor.min(1.0)).round() as i32).max(1);
    (size(image.0, across), size(image.1, down))
}

/// Which of `from` pixels in a row each of `to` pixels covers: the first one, and how much of each.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // parts of a pixel
fn covered(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    (0..to)
        .map(|i| {
            let (start, end) = (i * from, (i + 1) * from); // in parts of 1/to
            let first = start / to;
            let parts = first..end.div_ceil(to);
            let part = |at: usize| (end.min((at + 1) * to) - start.max(at * to)) as f32 / from as f32;
            (first, parts.map(part).collect())
        })
        .collect()
}

/// `pixels` at the smaller size `to`: each pixel is the mean of what it covers. None when they have that size already, or
/// when there are fewer bytes than the rows need. The rows are shared out among [`WORKERS`], because the lock screen
/// waits for this.
fn smaller(pixels: &Pixels, to: (i32, i32)) -> Option<Pixels> {
    if to == (pixels.width, pixels.height) {
        return None;
    }
    let size = |length: i32| usize::try_from(length).ok().filter(|length| *length > 0);
    let (width, height, to_width, to_height) = (size(pixels.width)?, size(pixels.height)?, size(to.0)?, size(to.1)?);
    let channels = if pixels.format == gdk::MemoryFormat::R8g8b8 { 3 } else { 4 };
    let row_size = width * channels;
    if pixels.bytes.len() < (height - 1) * pixels.stride + row_size {
        return None;
    }
    let (columns, rows) = (covered(width, to_width), covered(height, to_height));
    let stride = to_width * channels;
    let mut made = vec![0; to_height * stride];
    let share = to_height.div_ceil(WORKERS);
    std::thread::scope(|scope| {
        for (rows, made) in rows.chunks(share).zip(made.chunks_mut(share * stride)) {
            let (columns, pixels) = (&columns, pixels);
            scope.spawn(move || {
                let mut means = vec![0.0; row_size];
                for ((first, parts), made) in rows.iter().zip(made.chunks_exact_mut(stride)) {
                    let covered = pixels.bytes[first * pixels.stride..].chunks(pixels.stride);
                    mean_row(covered.map(|row| &row[..row_size]).zip(parts), &mut means);
                    if channels == 3 {
                        mean_pixels::<3>(&means, columns, made);
                    } else {
                        mean_pixels::<4>(&means, columns, made);
                    }
                }
            });
        }
    });
    let bytes = glib::Bytes::from_owned(made);
    Some(Pixels { bytes, width: to.0, height: to.1, stride, format: pixels.format })
}

/// The mean of `rows`, each counted for its part.
fn mean_row<'a>(rows: impl Iterator<Item = (&'a [u8], &'a f32)>, means: &mut [f32]) {
    means.fill(0.0);
    for (row, part) in rows {
        for (mean, byte) in means.iter_mut().zip(row) {
            *mean += f32::from(*byte) * part;
        }
    }
}

/// The pixels of one row of `made`: the means of the pixels in `row` that each of them covers.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a mean of bytes is one
fn mean_pixels<const CHANNELS: usize>(row: &[f32], columns: &[(usize, Vec<f32>)], made: &mut [u8]) {
    let (row, _) = row.as_chunks::<CHANNELS>();
    let (made, _) = made.as_chunks_mut::<CHANNELS>();
    for ((first, parts), made) in columns.iter().zip(made) {
        let mut mean = [0.5; CHANNELS]; // rounded
        for (pixel, part) in row[*first..].iter().zip(parts) {
            for (mean, channel) in mean.iter_mut().zip(pixel) {
                *mean += channel * part;
            }
        }
        *made = mean.map(|channel| channel as u8);
    }
}

#[cfg(test)]
mod tests {
    use gdk::MemoryFormat;
    use gtk::ContentFit;

    use super::*;

    fn rgb(width: i32, height: i32, stride: usize, bytes: &[u8]) -> Pixels {
        Pixels { bytes: glib::Bytes::from(bytes), width, height, stride, format: MemoryFormat::R8g8b8 }
    }

    #[test]
    fn an_image_has_the_size_that_its_screen_shows() {
        let (screen, image) = ((1920, 1080), (3840, 2400));
        assert_eq!(shown_size(image, ContentFit::Cover, screen), (1920, 1200));
        assert_eq!(shown_size(image, ContentFit::Contain, screen), (1728, 1080));
        assert_eq!(shown_size(image, ContentFit::ScaleDown, screen), (1728, 1080));
        assert_eq!(shown_size(image, ContentFit::Fill, screen), screen);
        assert_eq!(shown_size((1000, 2400), ContentFit::Fill, screen), (1000, 1080), "never wider than it is");
        assert_eq!(shown_size((1280, 720), ContentFit::Cover, screen), (1280, 720), "a small one stays as it is");
        assert_eq!(shown_size((3840, 800), ContentFit::Cover, screen), (3840, 800), "its height has to grow");
        assert_eq!(shown_size((9000, 2), ContentFit::Contain, screen), (1920, 1), "never nothing");
        assert_eq!(shown_size(image, ContentFit::Cover, (0, 0)), image, "the screen isn't known yet");
    }

    #[test]
    fn a_smaller_image_has_the_means_of_what_it_covers() {
        let halved = smaller(&rgb(2, 2, 8, &[0, 10, 20, 100, 30, 40, 9, 9, 50, 50, 60, 50, 30, 41]), (1, 1)).unwrap();
        assert_eq!((halved.width, halved.height, halved.stride), (1, 1, 3));
        assert_eq!(*halved.bytes, [50, 30, 40], "and nothing of what lies between the rows");
        let thirds = smaller(&rgb(3, 1, 9, &[0, 0, 0, 90, 90, 90, 255, 255, 255]), (2, 1)).unwrap();
        assert_eq!(*thirds.bytes, [30, 30, 30, 200, 200, 200], "the middle one counts half for each");
        let see_through =
            Pixels { format: MemoryFormat::R8g8b8a8Premultiplied, ..rgb(1, 2, 4, &[8, 6, 4, 255, 0, 0, 0, 1]) };
        assert_eq!(*smaller(&see_through, (1, 1)).unwrap().bytes, [4, 3, 2, 128]);
        assert!(smaller(&see_through, (1, 2)).is_none(), "it has that size");
        assert!(smaller(&rgb(2, 2, 6, &[0; 11]), (1, 1)).is_none(), "a byte short");
        let even = smaller(&rgb(1000, 7, 3000, &vec![255; 21_000]), (333, 5)).unwrap();
        assert!(even.bytes.iter().all(|byte| *byte == 255), "white stays white");
        assert_eq!(even.bytes.len(), 333 * 5 * 3);
    }

    #[test]
    fn an_image_file_is_loaded_no_larger_than_it_is_shown() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("wallpaper.png");
        rgb(40, 20, 120, &[77; 2400]).texture().save_to_png(&path).unwrap();
        let size = |fit, screen| {
            let texture = load(&path, fit, screen).unwrap().into_texture();
            (texture.width(), texture.height())
        };
        assert_eq!(size(ContentFit::Contain, (10, 10)), (10, 5));
        assert_eq!(size(ContentFit::Cover, (10, 10)), (20, 10));
        assert_eq!(size(ContentFit::Cover, (400, 400)), (40, 20), "GTK makes it larger when it draws it");
        assert!(load(&folder.path().join("none.png"), ContentFit::Cover, (10, 10)).is_err());
    }

    #[test]
    fn an_image_with_more_than_a_byte_a_channel_keeps_its_precision() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("deep.png");
        let deep = Pixels { format: MemoryFormat::R16g16b16, ..rgb(4, 2, 24, &[1; 48]) };
        deep.texture().save_to_png(&path).unwrap();
        assert!(matches!(load(&path, ContentFit::Cover, (2, 1)), Ok(Image::Texture(texture)) if texture.width() == 4));
    }
}
