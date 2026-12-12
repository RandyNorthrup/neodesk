// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust, zero-unsafe `Xcursor` theme loader and `HiDPI` cursor cache for `neodesk-comp`.
//!
//! Loads crisp system cursors (e.g. `Adwaita`, `Bibata`, or `$XCURSOR_THEME`) at exact physical
//! pixel resolution (`nominal_size * scale`, such as `48 px` on `2.0x` Retina panels) directly from
//! freedesktop `icons/<theme>/cursors/` directories, honouring `Inherits=` chains in `index.theme`
//! and caching `MemoryRenderBuffer` + physical hotspot offsets per `(CursorIcon, scale_int)`.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use neodesk_core::paths;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::input::pointer::CursorIcon;
use smithay::utils::Transform;

/// Standard freedesktop Xcursor file magic (`"Xcur"`).
const XCUR_MAGIC: &[u8; 4] = b"Xcur";
/// Xcursor TOC chunk type for ARGB32 cursor images (`0xfffd0002`).
const XCUR_IMAGE_TYPE: u32 = 0xfffd_0002;
/// Default logical cursor size in pixels when `$XCURSOR_SIZE` is unset.
const DEFAULT_CURSOR_SIZE: u32 = 24;
/// Maximum allowed cursor dimension in pixels (safety ceiling against malformed files).
const MAX_CURSOR_DIM: u32 = 512;
/// Maximum allowed Xcursor file size read into memory (4 MiB).
const MAX_XCURSOR_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum `Inherits=` theme chain depth to avoid cyclic `index.theme` loops.
const MAX_INHERIT_DEPTH: usize = 8;

/// Decoded single cursor image ready to upload as a Wayland/DRM `MemoryRenderBuffer`.
#[derive(Debug, Clone)]
pub struct DecodedCursor {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// Horizontal hotspot offset from the top-left corner in physical pixels.
    pub xhot: i32,
    /// Vertical hotspot offset from the top-left corner in physical pixels.
    pub yhot: i32,
    /// Premultiplied `ARGB8888` little-endian pixel bytes (`[B, G, R, A]` per pixel).
    pub pixels: Vec<u8>,
}

/// Cached GPU-uploadable cursor buffer paired with its physical-pixel hotspot offset.
pub struct CachedCursor {
    /// Smithay memory buffer uploaded once and reused every frame.
    pub buffer: MemoryRenderBuffer,
    /// Physical-pixel hotspot offset `(xhot, yhot)` subtracted from the pointer position.
    pub hotspot: (i32, i32),
}

/// Parse an `Xcursor` binary blob and extract the image frame whose nominal size is closest to `target_px`.
///
/// Xcursor pixels are stored in premultiplied `ARGB32` host-endian (`[B, G, R, A]` in little-endian),
/// matching `Fourcc::Argb8888` directly with zero channel swizzling.
#[must_use]
pub fn parse_xcursor(bytes: &[u8], target_px: u32) -> Option<DecodedCursor> {
    if bytes.len() < 16 || &bytes[0..4] != XCUR_MAGIC {
        return None;
    }
    let header_len = usize::try_from(read_u32_le(bytes, 4)?).ok()?;
    let ntoc = usize::try_from(read_u32_le(bytes, 12)?).ok()?;
    if header_len < 16 || ntoc == 0 || bytes.len() < header_len.checked_add(ntoc.checked_mul(12)?)? {
        return None;
    }

    // Scan TOC entries for image chunks and choose the first frame of the size closest to `target_px`.
    let mut best_pos: Option<usize> = None;
    let mut best_dist = u32::MAX;
    for i in 0..ntoc {
        let entry = header_len + i * 12;
        let chunk_type = read_u32_le(bytes, entry)?;
        if chunk_type != XCUR_IMAGE_TYPE {
            continue;
        }
        let subtype_size = read_u32_le(bytes, entry + 4)?;
        let pos = usize::try_from(read_u32_le(bytes, entry + 8)?).ok()?;
        let dist = subtype_size.abs_diff(target_px);
        if best_pos.is_none() || dist < best_dist {
            best_dist = dist;
            best_pos = Some(pos);
        }
    }

    let pos = best_pos?;
    if bytes.len() < pos.checked_add(36)? {
        return None;
    }
    let img_header = read_u32_le(bytes, pos)?;
    let img_type = read_u32_le(bytes, pos + 4)?;
    if img_header < 36 || img_type != XCUR_IMAGE_TYPE {
        return None;
    }
    let width = read_u32_le(bytes, pos + 16)?;
    let height = read_u32_le(bytes, pos + 20)?;
    let xhot = i32::try_from(read_u32_le(bytes, pos + 24)?).ok()?;
    let yhot = i32::try_from(read_u32_le(bytes, pos + 28)?).ok()?;
    if width == 0 || height == 0 || width > MAX_CURSOR_DIM || height > MAX_CURSOR_DIM {
        return None;
    }
    let pixel_bytes = usize::try_from(width.checked_mul(height)?.checked_mul(4)?).ok()?;
    let data_start = pos.checked_add(usize::try_from(img_header).ok()?)?;
    let data_end = data_start.checked_add(pixel_bytes)?;
    let pixels = bytes.get(data_start..data_end)?.to_vec();

    Some(DecodedCursor { width, height, xhot, yhot, pixels })
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

/// Resolve the active cursor theme name from environment variables and `/usr/share/icons/default/index.theme`.
#[must_use]
pub fn detect_theme_name() -> String {
    if let Ok(theme) = env::var("XCURSOR_THEME") {
        let trimmed = theme.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Some(inherited) = parse_index_inherits(Path::new("/usr/share/icons/default/index.theme")).into_iter().next()
    {
        return inherited;
    }
    "Adwaita".to_owned()
}

/// Resolve the nominal logical cursor size in pixels (`$XCURSOR_SIZE` or `24`).
#[must_use]
pub fn detect_nominal_size() -> u32 {
    env::var("XCURSOR_SIZE")
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|&s| (12..=128).contains(&s))
        .unwrap_or(DEFAULT_CURSOR_SIZE)
}

fn icon_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(xdg) = paths::resolve() {
        dirs.push(xdg.data_home.join("icons"));
        dirs.push(xdg.home.join(".icons"));
    }
    if let Ok(data_dirs) = env::var("XDG_DATA_DIRS") {
        for raw in data_dirs.split(':').filter(|s| !s.is_empty()) {
            dirs.push(PathBuf::from(raw).join("icons"));
        }
    }
    for sys in ["/usr/share/icons", "/usr/local/share/icons"] {
        let path = PathBuf::from(sys);
        if !dirs.contains(&path) {
            dirs.push(path);
        }
    }
    dirs
}

fn parse_index_inherits(index_path: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(index_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Inherits=") {
            for item in rest.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()) {
                out.push(item.to_owned());
            }
        }
    }
    out
}

/// Expand a theme name through its `index.theme` `Inherits=` chain, always ending with `Adwaita` and `default`.
fn resolve_theme_chain(root_theme: &str, search_dirs: &[PathBuf]) -> Vec<String> {
    let mut chain = Vec::new();
    let mut queue = vec![root_theme.to_owned()];
    while let Some(theme) = queue.pop() {
        if chain.len() >= MAX_INHERIT_DEPTH || chain.iter().any(|t| t == &theme) {
            continue;
        }
        chain.push(theme.clone());
        for dir in search_dirs {
            let inherits = parse_index_inherits(&dir.join(&theme).join("index.theme"));
            for parent in inherits.into_iter().rev() {
                if !chain.contains(&parent) {
                    queue.push(parent);
                }
            }
        }
    }
    for fallback in ["Adwaita", "default"] {
        if !chain.iter().any(|t| t == fallback) {
            chain.push(fallback.to_owned());
        }
    }
    chain
}

/// Candidate Xcursor file names for a given Wayland [`CursorIcon`].
fn cursor_file_names(icon: CursorIcon) -> Vec<&'static str> {
    let mut names = Vec::with_capacity(8);
    names.push(icon.name());
    names.extend_from_slice(icon.alt_names());
    if icon == CursorIcon::Default {
        names.push("left_ptr");
        names.push("arrow");
    }
    names
}

/// High-resolution fallback arrow cursor (used only when no system Xcursor theme exists on disk).
fn fallback_cursor(target_px: u32) -> DecodedCursor {
    let size = target_px.clamp(24, 64);
    let w = size;
    let h = size;
    let mut pixels = vec![0_u8; usize::try_from(w * h * 4).unwrap_or(0)];
    let scale = f64::from(size) / 24.0;
    // Smooth macOS/Adwaita-proportioned pointer polygon with tail (vertices in 24x24 design space).
    let poly: [(f64, f64); 7] =
        [(2.0, 1.0), (2.0, 19.0), (6.5, 14.8), (10.0, 22.0), (12.6, 20.8), (9.1, 13.7), (15.0, 13.5)];
    let scaled: Vec<(f64, f64)> = poly.iter().map(|&(x, y)| (x * scale, y * scale)).collect();

    for py in 0..h {
        for px in 0..w {
            let x = f64::from(px) + 0.5;
            let y = f64::from(py) + 0.5;
            let inside = point_in_polygon(x, y, &scaled);
            let edge_dist = min_edge_distance(x, y, &scaled);
            let border_w = 1.35 * scale;
            let shadow_dist = min_edge_distance(x - 0.7 * scale, y - 1.1 * scale, &scaled);
            let in_shadow = point_in_polygon(x - 0.7 * scale, y - 1.1 * scale, &scaled);

            let bgra: [u8; 4] = if inside && edge_dist > border_w * 0.45 {
                [26, 20, 22, 255]
            } else if inside || edge_dist <= border_w {
                [255, 255, 255, 255]
            } else if in_shadow || shadow_dist <= border_w * 1.4 {
                [0, 0, 0, 72]
            } else {
                continue;
            };
            let idx = usize::try_from((py * w + px) * 4).unwrap_or(0);
            if idx + 4 <= pixels.len() {
                pixels[idx..idx + 4].copy_from_slice(&bgra);
            }
        }
    }
    #[allow(clippy::cast_possible_truncation)] // small positive pixel coord
    let xhot = (2.0 * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)] // small positive pixel coord
    let yhot = (1.0 * scale).round() as i32;
    DecodedCursor { width: w, height: h, xhot, yhot, pixels }
}

fn point_in_polygon(x: f64, y: f64, poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let crosses = ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi);
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn min_edge_distance(px: f64, py: f64, poly: &[(f64, f64)]) -> f64 {
    let n = poly.len();
    let mut best = f64::INFINITY;
    for i in 0..n {
        let (ax, ay) = poly[i];
        let (bx, by) = poly[(i + 1) % n];
        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 0.0 { (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0) } else { 0.0 };
        let cx = ax + t * dx;
        let cy = ay + t * dy;
        let dist = (px - cx).hypot(py - cy);
        if dist < best {
            best = dist;
        }
    }
    best
}

/// On-demand cache of system `Xcursor` `MemoryRenderBuffer`s indexed by `(CursorIcon, physical_size_px)`.
pub struct CursorThemeCache {
    themes: Vec<String>,
    search_dirs: Vec<PathBuf>,
    nominal_size: u32,
    cache: HashMap<(CursorIcon, u32), CachedCursor>,
}

impl Default for CursorThemeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorThemeCache {
    /// Initialise the cursor cache from `$XCURSOR_THEME` / system default theme and `$XCURSOR_SIZE`.
    #[must_use]
    pub fn new() -> Self {
        Self::themed(&detect_theme_name(), detect_nominal_size())
    }

    /// Initialise the cache with the `[compositor]` cursor settings: a configured theme wins over the
    /// environment and system defaults; the configured size is used as validated by the schema.
    #[must_use]
    pub fn with_preferences(configured_theme: &str, configured_size: i64) -> Self {
        let theme =
            if configured_theme.trim().is_empty() { detect_theme_name() } else { configured_theme.trim().to_owned() };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // schema limits the size to 12..=128
        let size = u32::try_from(configured_size).unwrap_or(DEFAULT_CURSOR_SIZE);
        Self::themed(&theme, size)
    }

    fn themed(theme: &str, nominal_size: u32) -> Self {
        let search_dirs = icon_search_dirs();
        let themes = resolve_theme_chain(theme, &search_dirs);
        Self { themes, search_dirs, nominal_size, cache: HashMap::new() }
    }

    /// Return the cached [`CachedCursor`] for `icon` rendered at `output_scale` (e.g. `2.0` -> `48 px`).
    pub fn get(&mut self, icon: CursorIcon, output_scale: f64) -> &CachedCursor {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped positive range
        let target_px = (f64::from(self.nominal_size) * output_scale.clamp(1.0, 4.0)).round() as u32;
        let key = (icon, target_px);
        if !self.cache.contains_key(&key) {
            let decoded = self
                .load_from_disk(icon, target_px)
                .or_else(|| {
                    (icon != CursorIcon::Default).then(|| self.load_from_disk(CursorIcon::Default, target_px))?
                })
                .unwrap_or_else(|| fallback_cursor(target_px));
            let w = i32::try_from(decoded.width).unwrap_or(24);
            let h = i32::try_from(decoded.height).unwrap_or(24);
            let buffer =
                MemoryRenderBuffer::from_slice(&decoded.pixels, Fourcc::Argb8888, (w, h), 1, Transform::Normal, None);
            self.cache.insert(key, CachedCursor { buffer, hotspot: (decoded.xhot, decoded.yhot) });
        }
        &self.cache[&key]
    }

    fn load_from_disk(&self, icon: CursorIcon, target_px: u32) -> Option<DecodedCursor> {
        let names = cursor_file_names(icon);
        for theme in &self.themes {
            for dir in &self.search_dirs {
                let cursor_dir = dir.join(theme).join("cursors");
                if !cursor_dir.is_dir() {
                    continue;
                }
                for name in &names {
                    let candidate = cursor_dir.join(name);
                    let Ok(meta) = fs::metadata(&candidate) else {
                        continue;
                    };
                    if !meta.is_file() || meta.len() > MAX_XCURSOR_BYTES {
                        continue;
                    }
                    if let Ok(bytes) = fs::read(&candidate)
                        && let Some(decoded) = parse_xcursor(&bytes, target_px)
                    {
                        return Some(decoded);
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_fake_xcursor(entries: &[(u32, u32, u32, u32, u32)]) -> Vec<u8> {
        // Header (16 bytes) + TOC (12 * n bytes) + Image chunks (36 + 4*w*h bytes each)
        let header_len = 16_u32;
        let ntoc = u32::try_from(entries.len()).expect("len");
        let mut out = Vec::new();
        out.extend_from_slice(XCUR_MAGIC);
        out.extend_from_slice(&header_len.to_le_bytes());
        out.extend_from_slice(&0x0001_0000_u32.to_le_bytes());
        out.extend_from_slice(&ntoc.to_le_bytes());

        let mut offset = header_len + ntoc * 12;
        let mut chunks = Vec::new();
        for &(nominal, w, h, xhot, yhot) in entries {
            out.extend_from_slice(&XCUR_IMAGE_TYPE.to_le_bytes());
            out.extend_from_slice(&nominal.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());

            let chunk_start = chunks.len();
            chunks.extend_from_slice(&36_u32.to_le_bytes());
            chunks.extend_from_slice(&XCUR_IMAGE_TYPE.to_le_bytes());
            chunks.extend_from_slice(&nominal.to_le_bytes());
            chunks.extend_from_slice(&1_u32.to_le_bytes());
            chunks.extend_from_slice(&w.to_le_bytes());
            chunks.extend_from_slice(&h.to_le_bytes());
            chunks.extend_from_slice(&xhot.to_le_bytes());
            chunks.extend_from_slice(&yhot.to_le_bytes());
            chunks.extend_from_slice(&0_u32.to_le_bytes());
            let px_count = usize::try_from(w * h).expect("px");
            for _ in 0..px_count {
                chunks.extend_from_slice(&[0xaa, 0xbb, 0xcc, 0xff]);
            }
            offset += u32::try_from(chunks.len() - chunk_start).expect("chunk");
        }
        out.extend_from_slice(&chunks);
        out
    }

    #[test]
    fn parses_xcursor_and_picks_closest_hidpi_size() {
        let blob = build_fake_xcursor(&[(24, 24, 24, 4, 3), (48, 48, 48, 8, 6)]);
        let cur_1x = parse_xcursor(&blob, 24).expect("24px cursor");
        assert_eq!((cur_1x.width, cur_1x.height, cur_1x.xhot, cur_1x.yhot), (24, 24, 4, 3));
        assert_eq!(cur_1x.pixels.len(), 24 * 24 * 4);

        let cur_2x = parse_xcursor(&blob, 48).expect("48px cursor");
        assert_eq!((cur_2x.width, cur_2x.height, cur_2x.xhot, cur_2x.yhot), (48, 48, 8, 6));
        assert_eq!(cur_2x.pixels.len(), 48 * 48 * 4);
    }

    #[test]
    fn rejects_corrupt_and_truncated_xcursor_blobs() {
        assert!(parse_xcursor(b"not-xcur", 24).is_none());
        let mut truncated = build_fake_xcursor(&[(24, 24, 24, 4, 3)]);
        truncated.truncate(40);
        assert!(parse_xcursor(&truncated, 24).is_none());
    }

    #[test]
    fn loads_real_system_adwaita_cursor_when_installed() {
        let path = Path::new("/usr/share/icons/Adwaita/cursors/default");
        if path.is_file() {
            let bytes = fs::read(path).expect("read Adwaita default cursor");
            let cur = parse_xcursor(&bytes, 48).expect("decode Adwaita 48px cursor");
            assert!(cur.width >= 24 && cur.height >= 24);
            assert!(cur.pixels.iter().any(|&b| b != 0));
        }
    }
}
