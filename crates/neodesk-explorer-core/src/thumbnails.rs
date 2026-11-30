// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The shared thumbnail cache (VIEW-12), as the freedesktop Thumbnail Managing Standard has it: a thumbnail of the
//! file at a URI is `$XDG_CACHE_HOME/thumbnails/<size>/<md5 of the URI>.png`, at most 128 (normal), 256 (large),
//! 512 (x-large) or 1024 (xx-large) pixels on its longer side, and says in two PNG text chunks which file it shows
//! (`Thumb::URI`) and that file's modification time when it was made (`Thumb::MTime`): a thumbnail whose file has
//! changed since is stale. A file that could not be thumbnailed is recorded under `fail/<program>/` the same way,
//! so it is not tried again until it changes.
//!
//! GIO already reads this cache for a file (the `thumbnail::` attributes, which also check the text chunks), so a
//! thumbnail is looked up through it; this module is what is needed to write the cache: the paths, the size that
//! fits, and turning a thumbnailer's PNG into the cache's (its image kept, its text replaced by the standard's).
//! Files gets its thumbnails from the Windows shell, which keeps such a cache itself (`FileThumbnailHelper.cs`).

use std::path::{Path, PathBuf};

/// The cache's folder in `$XDG_CACHE_HOME`.
pub const CACHE_FOLDER: &str = "thumbnails";
/// Where failures are recorded, per program, in the cache's folder.
pub const FAIL_FOLDER: &str = "fail";
/// The program's folder under [`FAIL_FOLDER`]: its name and version, as the standard asks (another program, or a
/// later version, may succeed where this one failed).
pub const FAIL_PROGRAM: &str = concat!("neodesk-explorer-", env!("CARGO_PKG_VERSION"));
/// The `Thumb::URI` key.
pub const URI_KEY: &str = "Thumb::URI";
/// The `Thumb::MTime` key.
pub const MTIME_KEY: &str = "Thumb::MTime";
/// The `Software` key: what made the thumbnail.
pub const SOFTWARE_KEY: &str = "Software";
/// What [`SOFTWARE_KEY`] says.
pub const SOFTWARE: &str = "NeoDesk File Explorer";

/// The standard's thumbnail sizes, smallest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bucket {
    /// 128 pixels.
    Normal,
    /// 256 pixels.
    Large,
    /// 512 pixels.
    XLarge,
    /// 1024 pixels.
    XxLarge,
}

/// Every bucket, smallest first.
pub const BUCKETS: [Bucket; 4] = [Bucket::Normal, Bucket::Large, Bucket::XLarge, Bucket::XxLarge];

impl Bucket {
    /// The most pixels a thumbnail of this size has on its longer side.
    #[must_use]
    pub const fn pixels(self) -> u32 {
        match self {
            Self::Normal => 128,
            Self::Large => 256,
            Self::XLarge => 512,
            Self::XxLarge => 1024,
        }
    }

    /// Its folder in the cache.
    #[must_use]
    pub const fn folder(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
            Self::XLarge => "x-large",
            Self::XxLarge => "xx-large",
        }
    }

    /// Its name in GIO's size-specific `thumbnail::` attributes (`thumbnail::path-xlarge`).
    #[must_use]
    pub const fn attribute_suffix(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
            Self::XLarge => "xlarge",
            Self::XxLarge => "xxlarge",
        }
    }

    /// The smallest bucket holding a picture drawn `drawn` logical pixels wide on a display of scale `scale`, or the
    /// largest (Files' `FileThumbnailHelper.GetIconAsync` snaps the scaled size up to the next size the shell keeps, so
    /// a thumbnail is only ever made smaller to be drawn).
    #[must_use]
    pub fn fitting(drawn: i32, scale: i32) -> Self {
        let wanted = i64::from(drawn.max(1)) * i64::from(scale.max(1));
        BUCKETS.into_iter().find(|bucket| i64::from(bucket.pixels()) >= wanted).unwrap_or(Bucket::XxLarge)
    }
}

/// The name of the cache file of the file at `uri`: the MD5 of its URI, in hex, `.png`.
#[must_use]
pub fn file_name(uri: &str) -> String {
    format!("{}.png", glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).unwrap_or_default())
}

/// Where the thumbnail of `uri` at `bucket` is, in the cache in `cache_home` (`$XDG_CACHE_HOME`).
#[must_use]
pub fn cache_path(cache_home: &Path, bucket: Bucket, uri: &str) -> PathBuf {
    cache_home.join(CACHE_FOLDER).join(bucket.folder()).join(file_name(uri))
}

/// Where this program's failure to thumbnail `uri` is recorded.
#[must_use]
pub fn fail_path(cache_home: &Path, uri: &str) -> PathBuf {
    cache_home.join(CACHE_FOLDER).join(FAIL_FOLDER).join(FAIL_PROGRAM).join(file_name(uri))
}

/// GIO's attributes for `bucket` and every larger one: where a thumbnail is, whether it is still valid, and whether
/// GNOME's thumbnailer failed on the file (it runs the same thumbnailers).
#[must_use]
pub fn attributes(bucket: Bucket) -> String {
    BUCKETS
        .into_iter()
        .filter(|b| *b >= bucket)
        .flat_map(|b| {
            let suffix = b.attribute_suffix();
            [
                format!("thumbnail::path-{suffix}"),
                format!("thumbnail::is-valid-{suffix}"),
                format!("thumbnail::failed-{suffix}"),
            ]
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// What GIO says of the cache for a file, asked with [`attributes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cached {
    /// A valid thumbnail at least as large as asked: the smallest such.
    Thumbnail(PathBuf),
    /// GNOME's thumbnailer failed on the file as it is now.
    Failed,
    /// None yet (or only a stale one): one is to be made.
    Missing,
}

/// Read [`attributes`]`(bucket)` from `info`.
#[must_use]
pub fn cached(info: &gio::FileInfo, bucket: Bucket) -> Cached {
    let mut failed = false;
    for b in BUCKETS.into_iter().filter(|b| *b >= bucket) {
        let suffix = b.attribute_suffix();
        let valid = info.boolean(&format!("thumbnail::is-valid-{suffix}"));
        if let Some(path) = info.attribute_byte_string(&format!("thumbnail::path-{suffix}"))
            && valid
        {
            return Cached::Thumbnail(PathBuf::from(path.as_str()));
        }
        failed |= info.boolean(&format!("thumbnail::failed-{suffix}")) && valid;
    }
    if failed { Cached::Failed } else { Cached::Missing }
}

/// Why a thumbnailer's output was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PngError {
    /// It does not start with the PNG signature.
    NotPng,
    /// A chunk runs past the end, or there is no `IEND`.
    Truncated,
    /// A chunk's CRC is wrong.
    BadCrc,
    /// It does not start with a well-formed `IHDR`, or has no `IDAT`.
    BadHeader,
    /// Larger than the bucket it was made for (width, height).
    TooLarge(u32, u32),
    /// A text to write is not Latin-1 (a URI is always ASCII, escaped).
    BadText,
}

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotPng => f.write_str("not a PNG"),
            Self::Truncated => f.write_str("a truncated PNG"),
            Self::BadCrc => f.write_str("a PNG chunk with a wrong CRC"),
            Self::BadHeader => f.write_str("a PNG without a valid header or image data"),
            Self::TooLarge(w, h) => write!(f, "a {w}x{h} picture, larger than its size"),
            Self::BadText => f.write_str("a text that is not Latin-1"),
        }
    }
}

impl std::error::Error for PngError {}

/// The 8 bytes every PNG starts with.
const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
/// A chunk's length, type and CRC fields.
const LENGTH_BYTES: usize = 4;
const TYPE_BYTES: usize = 4;
const CRC_BYTES: usize = 4;
/// `IHDR`'s data: width, height, bit depth, colour type, compression, filter, interlace.
const IHDR_BYTES: usize = 13;
const HEADER: [u8; 4] = *b"IHDR";
const IMAGE_DATA: [u8; 4] = *b"IDAT";
const END: [u8; 4] = *b"IEND";
const TEXT: [u8; 4] = *b"tEXt";
/// The chunks of a thumbnailer's PNG that are kept: those the picture is drawn from (its palette, transparency and
/// colour space) besides the header, data and end. Any other (its own text above all) is dropped.
const KEPT: [[u8; 4]; 6] = [*b"PLTE", *b"tRNS", *b"gAMA", *b"cHRM", *b"sRGB", *b"iCCP"];

/// One chunk: its type and data.
struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
}

/// The PNG's chunks, checked (signature, lengths, CRCs, up to `IEND`).
fn chunks(png: &[u8]) -> Result<Vec<Chunk<'_>>, PngError> {
    let mut rest = png.strip_prefix(&SIGNATURE).ok_or(PngError::NotPng)?;
    let mut found = Vec::new();
    loop {
        let (length, after) = rest.split_at_checked(LENGTH_BYTES).ok_or(PngError::Truncated)?;
        let length = usize::try_from(u32::from_be_bytes(length.try_into().map_err(|_| PngError::Truncated)?))
            .map_err(|_| PngError::Truncated)?;
        let (typed, after) = after.split_at_checked(TYPE_BYTES + length).ok_or(PngError::Truncated)?;
        let (crc, after) = after.split_at_checked(CRC_BYTES).ok_or(PngError::Truncated)?;
        if crc32(typed).to_be_bytes() != crc {
            return Err(PngError::BadCrc);
        }
        let (kind, data) = typed.split_at(TYPE_BYTES);
        let kind: [u8; 4] = kind.try_into().map_err(|_| PngError::Truncated)?;
        found.push(Chunk { kind, data });
        if kind == END {
            return Ok(found);
        }
        rest = after;
    }
}

/// The `tEXt` chunks of `png`, key and text (Latin-1).
///
/// # Errors
/// When `png` is not a well-formed PNG.
pub fn text_chunks(png: &[u8]) -> Result<Vec<(String, String)>, PngError> {
    Ok(chunks(png)?
        .into_iter()
        .filter(|chunk| chunk.kind == TEXT)
        .filter_map(|chunk| {
            let split = chunk.data.iter().position(|b| *b == 0)?;
            let latin1 = |bytes: &[u8]| bytes.iter().map(|b| char::from(*b)).collect::<String>();
            Some((latin1(&chunk.data[..split]), latin1(&chunk.data[split + 1..])))
        })
        .collect())
}

/// Whether `png` (a thumbnail or a failure record) is of the file at `uri` modified at `mtime` (Unix seconds).
#[must_use]
pub fn is_valid(png: &[u8], uri: &str, mtime: i64) -> bool {
    let Ok(texts) = text_chunks(png) else { return false };
    let said = |key: &str| texts.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    said(URI_KEY) == Some(uri) && said(MTIME_KEY) == Some(mtime.to_string().as_str())
}

/// The cache's thumbnail from a thumbnailer's PNG `png` made for `bucket`: its picture as it is (header, palette,
/// transparency, colour space and data), its text replaced by the standard's, of the file at `uri` modified at
/// `mtime`.
///
/// # Errors
/// When `png` is not a well-formed PNG, has no picture, or is larger than `bucket`.
pub fn thumbnail_png(png: &[u8], bucket: Bucket, uri: &str, mtime: i64) -> Result<Vec<u8>, PngError> {
    let found = chunks(png)?;
    let header = found.first().filter(|c| c.kind == HEADER && c.data.len() == IHDR_BYTES).ok_or(PngError::BadHeader)?;
    let dimension =
        |at: usize| header.data.get(at..at + LENGTH_BYTES).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    let (width, height) = (dimension(0).unwrap_or(0), dimension(LENGTH_BYTES).unwrap_or(0));
    if width == 0 || height == 0 {
        return Err(PngError::BadHeader);
    }
    if width.max(height) > bucket.pixels() {
        return Err(PngError::TooLarge(width, height));
    }
    if !found.iter().any(|c| c.kind == IMAGE_DATA) {
        return Err(PngError::BadHeader);
    }
    let mut out = SIGNATURE.to_vec();
    push_chunk(&mut out, HEADER, header.data);
    push_texts(&mut out, uri, mtime)?;
    for chunk in &found[1..] {
        if chunk.kind == IMAGE_DATA || chunk.kind == END || KEPT.contains(&chunk.kind) {
            push_chunk(&mut out, chunk.kind, chunk.data);
        }
    }
    Ok(out)
}

/// The failure record of the file at `uri` modified at `mtime`: as GNOME writes it, a 1x1 transparent PNG with the
/// standard's text.
///
/// # Errors
/// When `uri` is not Latin-1 (a URI never is: it is escaped).
pub fn failure_png(uri: &str, mtime: i64) -> Result<Vec<u8>, PngError> {
    /// 1x1, 8 bits a channel, RGBA (colour type 6), deflate, adaptive filtering, not interlaced.
    const HEADER_DATA: [u8; IHDR_BYTES] = [0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0];
    /// The one row: no filter, then a transparent pixel.
    const ROW: [u8; 5] = [0; 5];
    let mut out = SIGNATURE.to_vec();
    push_chunk(&mut out, HEADER, &HEADER_DATA);
    push_texts(&mut out, uri, mtime)?;
    push_chunk(&mut out, IMAGE_DATA, &stored_zlib(&ROW));
    push_chunk(&mut out, END, &[]);
    Ok(out)
}

fn push_texts(out: &mut Vec<u8>, uri: &str, mtime: i64) -> Result<(), PngError> {
    for (key, text) in [(URI_KEY, uri), (MTIME_KEY, &mtime.to_string()), (SOFTWARE_KEY, SOFTWARE)] {
        let mut data = latin1(key)?;
        data.push(0);
        data.extend(latin1(text)?);
        push_chunk(out, TEXT, &data);
    }
    Ok(())
}

fn latin1(text: &str) -> Result<Vec<u8>, PngError> {
    text.chars().map(|c| u8::try_from(u32::from(c)).map_err(|_| PngError::BadText)).collect()
}

fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend(u32::try_from(data.len()).unwrap_or(u32::MAX).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc32(&out[start..]);
    out.extend(crc.to_be_bytes());
}

/// `data` as a zlib stream of one stored (uncompressed) block (RFC 1950/1951): enough for a 1x1 picture.
fn stored_zlib(data: &[u8]) -> Vec<u8> {
    /// Deflate, 32 KiB window, no dictionary, check bits making the header a multiple of 31.
    const ZLIB_HEADER: [u8; 2] = [0x78, 0x01];
    /// The final block, stored.
    const FINAL_STORED: u8 = 1;
    let length = u16::try_from(data.len()).unwrap_or(u16::MAX);
    let mut out = ZLIB_HEADER.to_vec();
    out.push(FINAL_STORED);
    out.extend(length.to_le_bytes());
    out.extend((!length).to_le_bytes());
    out.extend(data);
    out.extend(adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    /// The largest prime below 2^16 (RFC 1950).
    const MODULUS: u32 = 65_521;
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in data {
        a = (a + u32::from(*byte)) % MODULUS;
        b = (b + a) % MODULUS;
    }
    (b << 16) | a
}

/// PNG's CRC-32 (ISO 3309, the reflected polynomial `0xEDB88320`), of a chunk's type and data.
fn crc32(bytes: &[u8]) -> u32 {
    const POLYNOMIAL: u32 = 0xEDB8_8320;
    const TABLE: [u32; 256] = {
        let mut table = [0_u32; 256];
        let mut n = 0;
        while n < table.len() {
            #[allow(clippy::cast_possible_truncation)] // n < 256
            let mut c = n as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 == 1 { POLYNOMIAL ^ (c >> 1) } else { c >> 1 };
                bit += 1;
            }
            table[n] = c;
            n += 1;
        }
        table
    };
    !bytes.iter().fold(u32::MAX, |c, b| TABLE[usize::from(c.to_le_bytes()[0] ^ b)] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG written by hand (a 2x1 grey picture, `IDAT` from `stored_zlib`), with `extra` chunks after the header.
    fn png(width: u32, height: u32, extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut header = width.to_be_bytes().to_vec();
        header.extend(height.to_be_bytes());
        header.extend([8, 0, 0, 0, 0]);
        let mut out = SIGNATURE.to_vec();
        push_chunk(&mut out, HEADER, &header);
        for (kind, data) in extra {
            push_chunk(&mut out, **kind, data);
        }
        push_chunk(&mut out, IMAGE_DATA, &stored_zlib(&[0, 0x80, 0x80]));
        push_chunk(&mut out, END, &[]);
        out
    }

    #[test]
    fn the_cache_is_where_the_standard_says() {
        // the standard's own example: file:///home/jens/photos/me.png -> c6ee772d9e49320e97ec29a7eb5b1697.png
        let uri = "file:///home/jens/photos/me.png";
        assert_eq!(file_name(uri), "c6ee772d9e49320e97ec29a7eb5b1697.png");
        let cache = Path::new("/c");
        assert_eq!(
            cache_path(cache, Bucket::Large, uri),
            Path::new("/c/thumbnails/large/c6ee772d9e49320e97ec29a7eb5b1697.png")
        );
        assert_eq!(
            cache_path(cache, Bucket::XxLarge, uri),
            Path::new("/c/thumbnails/xx-large/c6ee772d9e49320e97ec29a7eb5b1697.png")
        );
        let fail = fail_path(cache, uri);
        assert!(fail.to_string_lossy().starts_with("/c/thumbnails/fail/neodesk-explorer-"), "{}", fail.display());
        assert!(fail.ends_with("c6ee772d9e49320e97ec29a7eb5b1697.png"));
    }

    #[test]
    fn the_bucket_fits_the_drawn_size_at_the_scale() {
        assert_eq!(Bucket::fitting(56, 1), Bucket::Normal);
        assert_eq!(Bucket::fitting(128, 1), Bucket::Normal);
        assert_eq!(Bucket::fitting(129, 1), Bucket::Large);
        assert_eq!(Bucket::fitting(128, 2), Bucket::Large);
        assert_eq!(Bucket::fitting(256, 2), Bucket::XLarge);
        assert_eq!(Bucket::fitting(256, 3), Bucket::XxLarge);
        assert_eq!(Bucket::fitting(1000, 4), Bucket::XxLarge, "the largest when none holds it");
        assert_eq!(Bucket::fitting(0, 0), Bucket::Normal);
        assert_eq!(BUCKETS.map(Bucket::pixels), [128, 256, 512, 1024]);
    }

    #[test]
    fn gio_is_asked_for_the_bucket_and_the_larger_ones() {
        assert_eq!(
            attributes(Bucket::XLarge),
            "thumbnail::path-xlarge,thumbnail::is-valid-xlarge,thumbnail::failed-xlarge,\
thumbnail::path-xxlarge,thumbnail::is-valid-xxlarge,thumbnail::failed-xxlarge"
        );
        let info = gio::FileInfo::new();
        assert_eq!(cached(&info, Bucket::Normal), Cached::Missing);
        info.set_attribute_byte_string("thumbnail::path-xxlarge", "/c/xx.png");
        info.set_attribute_boolean("thumbnail::is-valid-xxlarge", true);
        info.set_attribute_byte_string("thumbnail::path-large", "/c/l.png");
        info.set_attribute_boolean("thumbnail::is-valid-large", false);
        assert_eq!(cached(&info, Bucket::Normal), Cached::Thumbnail("/c/xx.png".into()), "a stale one is passed over");
        info.set_attribute_boolean("thumbnail::is-valid-large", true);
        assert_eq!(cached(&info, Bucket::Normal), Cached::Thumbnail("/c/l.png".into()), "the smallest valid one");
        let failed = gio::FileInfo::new();
        failed.set_attribute_boolean("thumbnail::failed-normal", true);
        assert_eq!(cached(&failed, Bucket::Normal), Cached::Missing, "a failure on a file since changed");
        failed.set_attribute_boolean("thumbnail::is-valid-normal", true);
        assert_eq!(cached(&failed, Bucket::Normal), Cached::Failed);
    }

    #[test]
    fn a_thumbnail_says_its_file_and_its_time_and_keeps_its_picture() {
        let uri = "file:///home/u/a%20b.png";
        let made = png(256, 160, &[(b"tEXt", b"Thumb::URI\0file:///elsewhere"), (b"tRNS", &[0, 1]), (b"zzZz", b"x")]);
        let cached = thumbnail_png(&made, Bucket::Large, uri, 1_700_000_000).expect("a thumbnail");
        assert_eq!(
            text_chunks(&cached).expect("chunks"),
            [
                ("Thumb::URI".to_owned(), uri.to_owned()),
                ("Thumb::MTime".to_owned(), "1700000000".to_owned()),
                ("Software".to_owned(), SOFTWARE.to_owned()),
            ],
            "the thumbnailer's own text replaced"
        );
        let kinds: Vec<[u8; 4]> = chunks(&cached).expect("chunks").iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [*b"IHDR", *b"tEXt", *b"tEXt", *b"tEXt", *b"tRNS", *b"IDAT", *b"IEND"],
            "unknown chunks dropped"
        );
        assert!(is_valid(&cached, uri, 1_700_000_000));
        assert!(!is_valid(&cached, uri, 1_700_000_001), "stale once the file changed");
        assert!(!is_valid(&cached, "file:///home/u/other.png", 1_700_000_000));
        // the picture itself is the thumbnailer's, byte for byte
        let data =
            |png: &[u8]| chunks(png).expect("chunks").iter().find(|c| &c.kind == b"IDAT").map(|c| c.data.to_vec());
        assert_eq!(data(&cached), data(&made));
    }

    #[test]
    fn a_bad_thumbnailer_output_is_refused() {
        let good = png(128, 128, &[]);
        assert!(thumbnail_png(&good, Bucket::Normal, "file:///a", 1).is_ok());
        assert_eq!(thumbnail_png(&good[1..], Bucket::Normal, "file:///a", 1), Err(PngError::NotPng));
        assert_eq!(thumbnail_png(&good[..good.len() - 3], Bucket::Normal, "file:///a", 1), Err(PngError::Truncated));
        let mut corrupt = good.clone();
        corrupt[SIGNATURE.len() + LENGTH_BYTES + TYPE_BYTES] ^= 1; // the width, not the CRC
        assert_eq!(thumbnail_png(&corrupt, Bucket::Normal, "file:///a", 1), Err(PngError::BadCrc));
        assert_eq!(thumbnail_png(&png(129, 10, &[]), Bucket::Normal, "file:///a", 1), Err(PngError::TooLarge(129, 10)));
        assert_eq!(thumbnail_png(&png(0, 10, &[]), Bucket::Normal, "file:///a", 1), Err(PngError::BadHeader));
        assert_eq!(thumbnail_png(&good, Bucket::Normal, "file:///ä€", 1), Err(PngError::BadText));
        // a huge declared length is a truncation, not an allocation
        let mut lying = SIGNATURE.to_vec();
        lying.extend(u32::MAX.to_be_bytes());
        assert_eq!(text_chunks(&lying), Err(PngError::Truncated));
    }

    #[test]
    fn a_failure_is_recorded_as_gnome_records_it() {
        let record = failure_png("file:///a.pdf", 42).expect("a record");
        assert!(is_valid(&record, "file:///a.pdf", 42));
        let kinds: Vec<[u8; 4]> = chunks(&record).expect("chunks").iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [*b"IHDR", *b"tEXt", *b"tEXt", *b"tEXt", *b"IDAT", *b"IEND"]);
        // the picture is a real 1x1 one: zlib's check of the one row
        assert_eq!(adler32(&[0; 5]), 0x0005_0001);
        assert_eq!(crc32(b"IEND"), 0xAE42_6082, "PNG's CRC of an empty IEND");
    }
}
