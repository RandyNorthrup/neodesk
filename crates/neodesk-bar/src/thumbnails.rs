// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Workspace hover thumbnails, ported from the owner's waybar-workspace-preview plugin with the same behaviour
//! (`neodesk.bar.thumbnails`).
//!
//! Every window on a workspace is captured (`grim -T <stableId>`, which also works on hidden workspaces) and drawn,
//! bottom to top, where it sits on the monitor, over the wallpaper. Every workspace is captured once at the start so
//! the first hover already has a picture; a workspace is captured again 250 ms after it is left, and on hover when its
//! picture is older than 1.5 s (the last picture shows at once; the fresh one replaces it).
//!
//! Capturing, decoding and composing run on one worker thread: the bar's main loop only turns the finished picture
//! into a texture. The preview is the hovered button's tooltip (tooltip.rs).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use futures_channel::mpsc as async_mpsc;
use futures_util::StreamExt;
use gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use gtk4::{gdk, glib};
use neodesk_core::compositor::Backend;
use neodesk_core::compositor::neodesk::{Event as CompEvent, WireWindow, WireWorkspace};
use neodesk_core::config::{self, BarConfig, Config, WallpaperConfig};
use neodesk_core::theme;
use serde_json::Value;

use crate::sources::{self, Hyprland, NeoDeskClient, py_int, py_str};
use crate::tooltip::{Query, Tooltip};
use crate::{dbus, log, theming};

/// The plugin's default width (logical pixels).
pub const WIDTH_PX: i64 = 320;
/// Multiplier applied to workspace hover previews while holding `Shift` (`H186`).
pub const SHIFT_ZOOM_FACTOR: f64 = 2.4;
/// Maximum fraction of monitor width/height an enlarged Shift-hover preview may occupy.
const MAX_ZOOM_WIDTH_FRAC: f64 = 0.75;
const MAX_ZOOM_HEIGHT_FRAC: f64 = 0.72;
/// After switching away from a workspace, before capturing it.
const LEAVE_DELAY: Duration = Duration::from_millis(250);
/// On hover, re-capture a picture older than this.
const REFRESH_AGE: Duration = Duration::from_millis(1500);
const DEFAULT_ASPECT: f64 = 10.0 / 16.0;
const BITS_PER_SAMPLE: i32 = 8;
/// Hyprland's focusHistoryID is -1 or small; unknown windows go to the bottom.
const NO_FOCUS_HISTORY: i64 = 1000;
const FULLSCREEN: i64 = 2;
const FLOATING: i64 = 1;
const TILED: i64 = 0;
/// Hyprland monitor transforms that turn the output sideways.
const TRANSFORMS_ROTATED: [i64; 4] = [1, 3, 5, 7];
const CSS: &str = "
.workspace-preview-image { border: 1px solid rgba(224, 191, 184, 0.22); border-radius: 8px; }
";

/// How the wallpaper fills the thumbnail (the plugin's `wallpaper-fit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Cover.
    Fill,
    /// Contain.
    Fit,
    /// Centred, never enlarged.
    Center,
    /// Distorted to fill.
    Stretch,
}

impl Fit {
    fn of(name: &str) -> Self {
        match name {
            "fit" => Fit::Fit,
            "center" | "centre" => Fit::Center,
            "stretch" => Fit::Stretch,
            _ => Fit::Fill,
        }
    }
}

/// What the thumbnails look like.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    /// Width in logical pixels.
    pub width: i64,
    /// RGBA.
    pub background: [u8; 4],
    /// Drawn behind the windows.
    pub wallpaper: Option<PathBuf>,
    /// Per-monitor wallpaper overrides (`OUTPUT` → image path).
    pub per_monitor_wallpapers: HashMap<String, PathBuf>,
    /// How it fills the thumbnail.
    pub fit: Fit,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            width: WIDTH_PX,
            background: [0, 0, 0, 255],
            wallpaper: None,
            per_monitor_wallpapers: HashMap::new(),
            fit: Fit::Fill,
        }
    }
}

fn parse_rgba(text: &str, fallback: gdk::RGBA) -> [u8; 4] {
    let rgba = gdk::RGBA::parse(text).unwrap_or(fallback);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped into range first
    let channel = |c: f32| (f64::from(c).clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
    [channel(rgba.red()), channel(rgba.green()), channel(rgba.blue()), channel(rgba.alpha())]
}

fn is_static_image(path: &Path) -> bool {
    path.is_file()
        && path.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
            matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "svg")
        })
}

fn find_live_wallpaper_poster(path: &Path) -> Option<PathBuf> {
    let dir = if path.is_dir() { path } else { path.parent()? };
    for name in ["preview.png", "preview.jpg", "preview.jpeg", "preview.gif", "thumbnail.png", "thumbnail.jpg"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn resolve_static_wallpaper(
    raw: &str,
    home: &Path,
    active_theme: &str,
    wallpaper_dirs: &[PathBuf],
) -> Option<(PathBuf, bool)> {
    let path = config::expand_home(raw, home).ok()?;
    if theme::is_builtin_theme_wallpaper(&path) {
        let themed = theme::builtin_wallpaper_in(active_theme, wallpaper_dirs).unwrap_or(path);
        return themed.is_file().then_some((themed, true));
    }
    if is_static_image(&path) {
        return Some((path, false));
    }
    if path.exists()
        && let Some(poster) = find_live_wallpaper_poster(&path)
    {
        return Some((poster, false));
    }
    None
}

fn first_slideshow_image(folder: &str, home: &Path) -> Option<PathBuf> {
    if folder.is_empty() {
        return None;
    }
    let root = config::expand_home(folder, home).ok()?;
    let mut images: Vec<PathBuf> =
        std::fs::read_dir(root).ok()?.filter_map(Result::ok).map(|e| e.path()).filter(|p| is_static_image(p)).collect();
    images.sort();
    images.into_iter().next()
}

fn per_monitor_wallpapers(
    wallpaper: &WallpaperConfig,
    home: &Path,
    active_theme: &str,
    wallpaper_dirs: &[PathBuf],
) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for entry in &wallpaper.per_monitor {
        let Some((output, value)) = entry.split_once('=') else { continue };
        let output = neodesk_core::pyrepr::strip(output);
        let value = neodesk_core::pyrepr::strip(value);
        if !output.is_empty()
            && !value.is_empty()
            && let Some((path, _)) = resolve_static_wallpaper(value, home, active_theme, wallpaper_dirs)
        {
            map.insert(output.to_owned(), path);
        }
    }
    map
}

/// The thumbnail options set in `[bar]` alone (explicit `[bar] preview_wallpaper` without desktop fallback).
#[must_use]
pub fn options_of(settings: &BarConfig, home: &Path) -> Options {
    // the plugin's default, transparent, when the colour does not parse
    let background = parse_rgba(settings.preview_background.as_str(), gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
    let wallpaper = if settings.preview_wallpaper.is_empty() {
        None
    } else {
        let path = config::expand_home(&settings.preview_wallpaper, home).ok();
        if path.is_none() {
            log::warn("the thumbnails' wallpaper must be an absolute path or start with ~/");
        }
        path
    };
    Options {
        width: settings.preview_width,
        background,
        wallpaper,
        per_monitor_wallpapers: HashMap::new(),
        fit: Fit::of(&settings.preview_wallpaper_fit),
    }
}

/// The thumbnail options resolved from the full NeoDesk config: respects an explicit existing `[bar] preview_wallpaper`
/// override, and otherwise mirrors the active desktop `[wallpaper]` and `[appearance].theme` wallpaper live.
#[must_use]
pub fn options_of_config(settings: &Config, home: &Path) -> Options {
    options_of_config_in(settings, home, &theme::builtin_wallpaper_dirs())
}

fn options_of_config_in(settings: &Config, home: &Path, wallpaper_dirs: &[PathBuf]) -> Options {
    let active_theme = settings.appearance.theme.as_str();
    let width = settings.bar.preview_width;
    let bar_bg = parse_rgba(settings.bar.preview_background.as_str(), gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
    let builtin_bg = parse_rgba(theme::BUILTIN_WALLPAPER_BACKDROP, gdk::RGBA::new(0.0, 0.0, 0.0, 1.0));

    if !settings.bar.preview_wallpaper.is_empty() {
        match config::expand_home(&settings.bar.preview_wallpaper, home) {
            Ok(path) if theme::is_builtin_theme_wallpaper(&path) => {
                if let Some(themed) = theme::builtin_wallpaper_in(active_theme, wallpaper_dirs).filter(|p| p.is_file())
                {
                    return Options {
                        width,
                        background: builtin_bg,
                        wallpaper: Some(themed),
                        per_monitor_wallpapers: HashMap::new(),
                        fit: Fit::Fit,
                    };
                }
            }
            Ok(path) if path.is_file() => {
                return Options {
                    width,
                    background: bar_bg,
                    wallpaper: Some(path),
                    per_monitor_wallpapers: HashMap::new(),
                    fit: Fit::of(&settings.bar.preview_wallpaper_fit),
                };
            }
            Ok(_) => {} // stale override path: fall through to the active desktop wallpaper
            Err(_) => {
                log::warn("the thumbnails' wallpaper must be an absolute path or start with ~/");
            }
        }
    }

    let wp = &settings.wallpaper;
    let wp_bg = parse_rgba(wp.colour.as_str(), gdk::RGBA::new(0.0, 0.0, 0.0, 1.0));
    if wp.mode == "colour" {
        return Options {
            width,
            background: wp_bg,
            wallpaper: None,
            per_monitor_wallpapers: HashMap::new(),
            fit: Fit::Fill,
        };
    }

    let per_monitor = per_monitor_wallpapers(wp, home, active_theme, wallpaper_dirs);
    if let Some(slide) = first_slideshow_image(&wp.slideshow_folder, home) {
        return Options {
            width,
            background: wp_bg,
            wallpaper: Some(slide),
            per_monitor_wallpapers: per_monitor,
            fit: Fit::of(&wp.fit),
        };
    }
    if !wp.image.is_empty()
        && let Some((resolved, is_builtin)) = resolve_static_wallpaper(&wp.image, home, active_theme, wallpaper_dirs)
    {
        return Options {
            width,
            background: if is_builtin { builtin_bg } else { wp_bg },
            wallpaper: Some(resolved),
            per_monitor_wallpapers: per_monitor,
            fit: if is_builtin { Fit::Fit } else { Fit::of(&wp.fit) },
        };
    }
    if let Some(themed) = theme::builtin_wallpaper_in(active_theme, wallpaper_dirs).filter(|p| p.is_file()) {
        return Options {
            width,
            background: builtin_bg,
            wallpaper: Some(themed),
            per_monitor_wallpapers: per_monitor,
            fit: Fit::Fit,
        };
    }
    Options { width, background: wp_bg, wallpaper: None, per_monitor_wallpapers: per_monitor, fit: Fit::of(&wp.fit) }
}

/// A window to draw: where it is on its monitor (logical pixels) and how to capture it.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// grim's window id.
    pub stable_id: String,
    /// Left.
    pub x: f64,
    /// Top.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
    /// Tiled, floating, fullscreen: drawn in that order.
    pub layer: i64,
    /// 0 is the most recently focused.
    pub focus_history: i64,
}

/// The monitor a workspace is on, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
    /// Scale.
    pub scale: f64,
}

/// A workspace to draw: its monitor and its windows, bottom to top.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// Its monitor's connector name (e.g. `eDP-1`, for per-monitor wallpaper matching).
    pub monitor_name: String,
    /// Its monitor.
    pub monitor: Monitor,
    /// Its windows, bottom to top.
    pub windows: Vec<Window>,
}

/// The thumbnail's size in pixels: `width_px` wide, the monitor's proportions.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // pixel sizes, rounded on purpose
pub fn thumbnail_size(monitor: Monitor, width_px: i64) -> (i32, i32) {
    let aspect = if monitor.width > 0.0 { monitor.height / monitor.width } else { DEFAULT_ASPECT };
    let height = (width_px as f64 * aspect).round_ties_even() as i64;
    (i32::try_from(width_px.max(1)).unwrap_or(i32::MAX), i32::try_from(height.max(1)).unwrap_or(i32::MAX))
}

/// Bottom to top: tiled, then floating, then fullscreen; within a layer, least recently focused first.
#[must_use]
pub fn drawing_order(mut windows: Vec<Window>) -> Vec<Window> {
    windows.sort_by_key(|w| (w.layer, -w.focus_history));
    windows
}

fn number(value: Option<&Value>, default: f64) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => default,
    }
}

fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(neodesk_core::pyvalue::truthy)
}

/// The monitor and windows of workspace `name` from Hyprland's JSON, or None when it does not exist.
#[must_use]
pub fn workspace_layout(name: &str, listed: &Value, monitors: &Value, clients: &Value) -> Option<Layout> {
    let as_list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let workspace = as_list(listed).into_iter().find(|w| w.get("name").and_then(Value::as_str) == Some(name))?;
    let found = as_list(monitors).into_iter().find(|m| m.get("name") == workspace.get("monitor"))?;
    let scale = Some(number(found.get("scale"), 1.0)).filter(|s| *s != 0.0).unwrap_or(1.0);
    let (mut width, mut height) = (number(found.get("width"), 0.0) / scale, number(found.get("height"), 0.0) / scale);
    if TRANSFORMS_ROTATED.contains(&found.get("transform").and_then(py_int).unwrap_or(0)) {
        (width, height) = (height, width);
    }
    let (origin_x, origin_y) = (number(found.get("x"), 0.0), number(found.get("y"), 0.0));
    let mut windows = Vec::new();
    for client in as_list(clients) {
        let on = client.get("workspace").and_then(|w| w.get("name")).and_then(Value::as_str) == Some(name);
        let mapped = client.get("mapped").is_none_or(neodesk_core::pyvalue::truthy);
        if !on || !mapped {
            continue;
        }
        let pair = |key: &str| {
            let items = client.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
            (number(items.first(), 0.0), number(items.get(1), 0.0))
        };
        let ((x, y), (w, h)) = (pair("at"), pair("size"));
        let layer = if truthy(client.get("fullscreen")) {
            FULLSCREEN
        } else if truthy(client.get("floating")) {
            FLOATING
        } else {
            TILED
        };
        windows.push(Window {
            stable_id: client.get("stableId").map_or_default(py_str),
            x: x - origin_x,
            y: y - origin_y,
            width: w,
            height: h,
            layer,
            focus_history: client.get("focusHistoryID").and_then(py_int).unwrap_or(NO_FOCUS_HISTORY),
        });
    }
    let monitor_name = found.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
    Some(Layout { monitor_name, monitor: Monitor { width, height, scale }, windows: drawing_order(windows) })
}

/// The monitor and windows of workspace `name` from `neodesk-comp`'s IPC state, or None when it does not exist.
#[must_use]
#[allow(clippy::cast_precision_loss)] // logical monitor/window coordinates fit exactly in f64
pub fn neodesk_workspace_layout(
    name: &str,
    workspaces: &[WireWorkspace],
    monitors: &[neodesk_core::compositor::Monitor],
    clients: &[WireWindow],
) -> Option<Layout> {
    let workspace = workspaces.iter().find(|w| w.name == name)?;
    let found = monitors
        .iter()
        .find(|m| !workspace.monitor.is_empty() && m.name == workspace.monitor)
        .or_else(|| {
            let sample = clients.iter().find(|c| c.workspace == name && c.width > 0 && c.height > 0)?;
            let cx = i64::from(sample.x) + i64::from(sample.width) / 2;
            let cy = i64::from(sample.y) + i64::from(sample.height) / 2;
            monitors.iter().find(|m| {
                let (lw, lh) = m.logical_size();
                cx >= m.x && cx < m.x + lw && cy >= m.y && cy < m.y + lh
            })
        })
        .or_else(|| monitors.first())?;
    let scale = if found.scale > 0.0 { found.scale } else { 1.0 };
    let (lw, lh) = found.logical_size();
    let (origin_x, origin_y) = (found.x as f64, found.y as f64);
    let mut windows = Vec::new();
    for (idx, client) in clients.iter().enumerate() {
        if client.workspace != name || client.width <= 0 || client.height <= 0 {
            continue;
        }
        let layer = if client.fullscreen {
            FULLSCREEN
        } else if client.floating {
            FLOATING
        } else {
            TILED
        };
        windows.push(Window {
            stable_id: client.stable_id.clone(),
            x: f64::from(client.x) - origin_x,
            y: f64::from(client.y) - origin_y,
            width: f64::from(client.width),
            height: f64::from(client.height),
            layer,
            focus_history: i64::try_from(idx).unwrap_or(NO_FOCUS_HISTORY),
        });
    }
    Some(Layout {
        monitor_name: found.name.clone(),
        monitor: Monitor { width: lw as f64, height: lh as f64, scale },
        windows: drawing_order(windows),
    })
}

/// `src` scaled by `factor` with its top-left at `origin`, drawn onto `dest` and clipped to it.
#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
fn draw_scaled(src: &Pixbuf, dest: &Pixbuf, origin: (f64, f64), factor: (f64, f64)) {
    let ((ox, oy), (sx, sy)) = (origin, factor);
    let (dw, dh) = (dest.width(), dest.height());
    let x0 = (ox.floor() as i32).max(0);
    let y0 = (oy.floor() as i32).max(0);
    let x1 = ((ox + f64::from(src.width()) * sx).ceil() as i32).min(dw);
    let y1 = ((oy + f64::from(src.height()) * sy).ceil() as i32).min(dh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    src.composite(dest, x0, y0, x1 - x0, y1 - y0, ox, oy, sx, sy, InterpType::Hyper, 255);
}

/// What every thumbnail of this size starts from: the background colour and the wallpaper over it.
fn backdrop(size: (i32, i32), options: &Options, wallpaper: Option<&Pixbuf>) -> Option<Pixbuf> {
    let (tw, th) = size;
    let canvas = Pixbuf::new(Colorspace::Rgb, true, BITS_PER_SAMPLE, tw, th)?;
    let [red, green, blue, alpha] = options.background.map(u32::from);
    canvas.fill((red << 24) | (green << 16) | (blue << 8) | alpha);
    if let Some(wallpaper) = wallpaper {
        let (iw, ih) = (f64::from(wallpaper.width()), f64::from(wallpaper.height()));
        let (mut sx, mut sy) = (f64::from(tw) / iw, f64::from(th) / ih);
        match options.fit {
            Fit::Fit => (sx, sy) = (sx.min(sy), sx.min(sy)),
            Fit::Center => {
                let s = sx.max(sy).min(1.0);
                (sx, sy) = (s, s);
            }
            Fit::Fill => (sx, sy) = (sx.max(sy), sx.max(sy)),
            Fit::Stretch => {}
        }
        draw_scaled(wallpaper, &canvas, ((f64::from(tw) - iw * sx) / 2.0, (f64::from(th) - ih * sy) / 2.0), (sx, sy));
    }
    Some(canvas)
}

/// The thumbnail: `under` (the backdrop, left untouched), then every captured window where it sits.
fn compose(layout: &Layout, shots: &[Option<Pixbuf>], under: &Pixbuf) -> Option<Pixbuf> {
    let canvas = under.copy()?;
    let factor = if layout.monitor.width > 0.0 { f64::from(canvas.width()) / layout.monitor.width } else { 1.0 };
    for (window, shot) in layout.windows.iter().zip(shots) {
        let Some(shot) = shot else { continue };
        let (x, y, w, h) = (window.x * factor, window.y * factor, window.width * factor, window.height * factor);
        draw_scaled(shot, &canvas, (x, y), (w / f64::from(shot.width()), h / f64::from(shot.height())));
    }
    Some(canvas)
}

pub use neodesk_services::capture::decode_ppm;

/// Capture every window on a workspace natively over one Wayland connection (`ext-image-copy-capture-v1`).
fn capture_windows(windows: &[Window]) -> Vec<Option<glib::Bytes>> {
    let ids: Vec<&str> = windows.iter().map(|w| w.stable_id.as_str()).collect();
    neodesk_services::capture::capture_windows(&ids)
}

/// The image drawn behind the windows, or None (none set, or unreadable: logged).
fn load_wallpaper(path: Option<&Path>) -> Option<Pixbuf> {
    let path = path.filter(|p| p.is_file())?;
    let pixbuf = Pixbuf::from_file(path).ok();
    if pixbuf.is_none() {
        log::warn(&format!("the thumbnails' wallpaper {} could not be read", path.display()));
    }
    pixbuf
}

/// A finished picture's pixels, sent from the worker to the main loop.
struct Composed {
    name: String,
    zoomed: bool,
    picture: Option<(glib::Bytes, i32, i32, usize, bool)>,
}

enum Job {
    Compose { name: String, layout: Layout, width_px: i64, zoomed: bool },
    ClearBackdrops,
}

fn worker(jobs: &mpsc::Receiver<Job>, options: &Arc<Mutex<Options>>, done: &async_mpsc::UnboundedSender<Composed>) {
    let mut backdrops: HashMap<((i32, i32), Option<PathBuf>), Pixbuf> = HashMap::new();
    while let Ok(job) = jobs.recv() {
        let (name, layout, width_px, zoomed) = match job {
            Job::ClearBackdrops => {
                backdrops.clear();
                continue;
            }
            Job::Compose { name, layout, width_px, zoomed } => (name, layout, width_px, zoomed),
        };
        let shots: Vec<Option<Pixbuf>> =
            capture_windows(&layout.windows).into_iter().map(|shot| shot.and_then(|s| decode_ppm(&s))).collect();
        let size = thumbnail_size(layout.monitor, width_px);
        let current = options.lock().map_or_default(|o| o.clone());
        let wp_path =
            current.per_monitor_wallpapers.get(&layout.monitor_name).cloned().or_else(|| current.wallpaper.clone());
        let cache_key = (size, wp_path.clone());
        if let std::collections::hash_map::Entry::Vacant(slot) = backdrops.entry(cache_key.clone()) {
            // The full-size wallpaper is read only to make a backdrop for a new size, then let go.
            let wallpaper = load_wallpaper(wp_path.as_deref());
            if let Some(made) = backdrop(size, &current, wallpaper.as_ref()) {
                slot.insert(made);
            }
        }
        let picture = backdrops.get(&cache_key).and_then(|under| compose(&layout, &shots, under)).map(|canvas| {
            let stride = usize::try_from(canvas.rowstride()).unwrap_or(0);
            (canvas.read_pixel_bytes(), canvas.width(), canvas.height(), stride, canvas.has_alpha())
        });
        if done.unbounded_send(Composed { name, zoomed, picture }).is_err() {
            return;
        }
    }
}

/// Told which workspace got a new picture.
pub type Captured = Rc<dyn Fn(&str)>;

/// A workspace's last thumbnail.
#[derive(Clone)]
pub struct Picture {
    /// The picture.
    pub texture: gdk::Texture,
    /// When it was captured.
    pub captured_at: Instant,
    /// The output scale it was captured at.
    pub scale: i32,
}

enum PreviewSource {
    NeoDesk(NeoDeskClient),
    Hyprland(Hyprland),
}

/// One thumbnail per workspace, kept fresh (shared by every bar).
pub struct Store {
    source: PreviewSource,
    options: Arc<Mutex<Options>>,
    scale: Cell<i32>,
    /// The pictures, by workspace name.
    pub pictures: RefCell<HashMap<String, Picture>>,
    /// High-resolution enlarged previews captured for Shift-hover zoom (`H186`), by workspace name.
    zoomed_pictures: RefCell<HashMap<String, Picture>>,
    capturing: RefCell<HashSet<String>>,
    capturing_zoomed: RefCell<HashSet<String>>,
    listeners: RefCell<Vec<(u64, Captured)>>,
    next_listener: Cell<u64>,
    active: RefCell<String>,
    leaving: RefCell<Vec<String>>,
    leave_source: RefCell<Option<glib::SourceId>>,
    jobs: mpsc::Sender<Job>,
    results: RefCell<Option<glib::JoinHandle<()>>>,
}

impl Store {
    /// A store capturing at `scale` (the sharpest monitor's) from `hyprland`, with the worker thread started.
    #[must_use]
    pub fn new(hyprland: Hyprland, options: Options, scale: i32) -> Rc<Self> {
        Self::with_source(PreviewSource::Hyprland(hyprland), options, scale)
    }

    /// A store capturing at `scale` (the sharpest monitor's) from `neodesk-comp`, with the worker thread started.
    #[must_use]
    pub fn new_neodesk(comp: NeoDeskClient, options: Options, scale: i32) -> Rc<Self> {
        Self::with_source(PreviewSource::NeoDesk(comp), options, scale)
    }

    fn with_source(source: PreviewSource, options: Options, scale: i32) -> Rc<Self> {
        let (jobs, received) = mpsc::channel();
        let (done, mut results) = async_mpsc::unbounded();
        let shared = Arc::new(Mutex::new(options));
        let worker_options = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("thumbnails".to_owned())
            .spawn(move || worker(&received, &worker_options, &done));
        if spawned.is_err() {
            log::warn("the thumbnails' worker could not be started: no workspace previews");
        }
        let store = Rc::new(Self {
            source,
            options: shared,
            scale: Cell::new(scale.max(2)),
            pictures: RefCell::new(HashMap::new()),
            zoomed_pictures: RefCell::new(HashMap::new()),
            capturing: RefCell::new(HashSet::new()),
            capturing_zoomed: RefCell::new(HashSet::new()),
            listeners: RefCell::new(Vec::new()),
            next_listener: Cell::new(0),
            active: RefCell::new(String::new()),
            leaving: RefCell::new(Vec::new()),
            leave_source: RefCell::new(None),
            jobs,
            results: RefCell::new(None),
        });
        let weak = Rc::downgrade(&store);
        let handle = dbus::spawn(async move {
            while let Some(composed) = results.next().await {
                let Some(store) = weak.upgrade() else { return };
                store.show_composed(composed);
            }
        });
        store.results.replace(Some(handle));
        store
    }

    /// Update the sharpest output scale when monitors connect or change scale; re-captures existing thumbnails.
    pub fn set_scale(&self, scale: i32) {
        let scale = scale.max(2);
        if self.scale.get() == scale {
            return;
        }
        self.scale.set(scale);
        let _ = self.jobs.send(Job::ClearBackdrops);
        self.zoomed_pictures.borrow_mut().clear();
        let names: Vec<String> = self.pictures.borrow().keys().cloned().collect();
        for name in names {
            self.capture(&name);
        }
    }

    /// Start telling `listener` which workspace got a new picture; the returned key stops it.
    pub fn listen(&self, listener: Captured) -> u64 {
        let key = self.next_listener.get();
        self.next_listener.set(key + 1);
        self.listeners.borrow_mut().push((key, listener));
        key
    }

    /// Stop telling the listener `key`.
    pub fn unlisten(&self, key: u64) {
        self.listeners.borrow_mut().retain(|(k, _)| *k != key);
    }

    /// Capture every workspace, then follow compositor workspace switches.
    pub fn start(self: &Rc<Self>) {
        let names = match &self.source {
            PreviewSource::NeoDesk(comp) => comp
                .workspaces()
                .map(|(list, active)| {
                    let names =
                        list.into_iter().map(|w| w.name).filter(|n| !n.starts_with(sources::SPECIAL_PREFIX)).collect();
                    (active, names)
                })
                .map_err(|e| e.to_string()),
            PreviewSource::Hyprland(hyprland) => (|| -> Result<(String, Vec<String>), String> {
                let active: Value =
                    serde_json::from_str(&hyprland.request("j/activeworkspace").map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                let listed: Value = serde_json::from_str(&hyprland.request("j/workspaces").map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
                let names = listed
                    .as_array()
                    .map_or_default(Vec::as_slice)
                    .iter()
                    .filter_map(|w| w.get("name").map(py_str))
                    .filter(|n| !n.starts_with(sources::SPECIAL_PREFIX))
                    .collect();
                Ok((active.get("name").map_or_default(py_str), names))
            })(),
        };
        let names = match names {
            Ok((active, names)) => {
                self.active.replace(active);
                names
            }
            Err(err) => {
                log::warn(&format!("could not list the workspaces to capture\n{err}"));
                Vec::new()
            }
        };
        for name in names {
            self.capture(&name);
        }
        let weak = Rc::downgrade(self);
        match &self.source {
            PreviewSource::NeoDesk(comp) => {
                comp.listen(Rc::new(move |event| {
                    let Some(store) = weak.upgrade() else { return };
                    match event {
                        CompEvent::WorkspaceChanged { workspace, .. } => {
                            store.workspace_switched(workspace);
                        }
                        CompEvent::WindowClosed { .. } => {
                            let active = store.active.borrow().clone();
                            if !active.is_empty() {
                                store.capture(&active);
                            }
                        }
                        _ => {}
                    }
                }));
            }
            PreviewSource::Hyprland(hyprland) => {
                hyprland.listen(Rc::new(move |event, data| {
                    if let Some(store) = weak.upgrade() {
                        store.event(event, data);
                    }
                }));
            }
        }
    }

    /// New thumbnail settings: the backdrops are made again and every workspace is captured again.
    pub fn use_options(&self, options: Options) {
        let Ok(mut current) = self.options.lock() else { return };
        if *current == options {
            return;
        }
        *current = options; // captures asked for from now on use the new width
        drop(current);
        let _ = self.jobs.send(Job::ClearBackdrops); // between two captures: none uses the old backdrops after it
        self.zoomed_pictures.borrow_mut().clear();
        let names: Vec<String> = self.pictures.borrow().keys().cloned().collect();
        for name in names {
            self.capture(&name);
        }
    }

    fn event(self: &Rc<Self>, event: &str, data: &str) {
        if event != "workspacev2" {
            return;
        }
        let name = data.split_once(',').map_or(data, |(_, name)| name);
        self.workspace_switched(name);
    }

    fn workspace_switched(self: &Rc<Self>, name: &str) {
        let left = self.active.replace(name.to_owned());
        if !name.is_empty() && !self.pictures.borrow().contains_key(name) {
            self.capture(name);
        }
        if !left.is_empty() && left != name {
            if !self.leaving.borrow().contains(&left) {
                self.leaving.borrow_mut().push(left);
            }
            if let Some(source) = self.leave_source.borrow_mut().take() {
                source.remove();
            }
            let weak = Rc::downgrade(self);
            let source = glib::timeout_add_local_once(LEAVE_DELAY, move || {
                let Some(store) = weak.upgrade() else { return };
                store.leave_source.replace(None);
                let active = store.active.borrow().clone();
                let leaving: Vec<String> = store.leaving.borrow_mut().drain(..).collect();
                for name in leaving.into_iter().filter(|n| *n != active) {
                    store.capture(&name);
                }
            });
            self.leave_source.replace(Some(source));
        }
    }

    /// Re-capture `name` if its picture is older than 1.5 s (on hover).
    pub fn refresh(&self, name: &str) {
        let output_scale = self.scale.get();
        let stale = self
            .pictures
            .borrow()
            .get(name)
            .is_none_or(|p| p.scale < output_scale || p.captured_at.elapsed() >= REFRESH_AGE);
        if stale {
            self.capture(name);
        }
    }

    /// Capture every window of workspace `name` and compose its thumbnail (asynchronously).
    pub fn capture(&self, name: &str) {
        let width = self.options.lock().map_or(WIDTH_PX, |o| o.width);
        self.capture_sized(name, width, false);
    }

    /// Capture an enlarged `HiDPI` preview of workspace `name` for Shift-hover zoom (`H186`).
    pub fn refresh_zoomed(&self, name: &str, logical_width: i64) {
        let output_scale = self.scale.get();
        let target_phys = logical_width * i64::from(output_scale);
        let fresh = self.zoomed_pictures.borrow().get(name).is_some_and(|p| {
            p.scale >= output_scale
                && i64::from(p.texture.width()) >= target_phys - 4
                && p.captured_at.elapsed() < REFRESH_AGE
        });
        if !fresh {
            self.capture_sized(name, logical_width, true);
        }
    }

    fn capture_sized(&self, name: &str, logical_width: i64, zoomed: bool) {
        let inflight = if zoomed { &self.capturing_zoomed } else { &self.capturing };
        if inflight.borrow().contains(name) {
            return;
        }
        let read = || -> Result<Option<Layout>, String> {
            match &self.source {
                PreviewSource::NeoDesk(comp) => {
                    let (workspaces, _) = comp.workspaces().map_err(|e| e.to_string())?;
                    let monitors = comp.backend().monitors().map_err(|e| e.to_string())?;
                    let clients = comp.wire_windows().map_err(|e| e.to_string())?;
                    Ok(neodesk_workspace_layout(name, &workspaces, &monitors, &clients))
                }
                PreviewSource::Hyprland(hyprland) => {
                    let ask = |what: &str| -> Result<Value, String> {
                        serde_json::from_str(&hyprland.request(what).map_err(|e| e.to_string())?)
                            .map_err(|e| e.to_string())
                    };
                    Ok(workspace_layout(name, &ask("j/workspaces")?, &ask("j/monitors")?, &ask("j/clients")?))
                }
            }
        };
        let layout = match read() {
            Ok(Some(layout)) => layout,
            Ok(None) => return,
            Err(err) => {
                log::warn(&format!("could not read workspace {name}\n{err}"));
                return;
            }
        };
        let job = Job::Compose {
            name: name.to_owned(),
            layout,
            width_px: logical_width.max(WIDTH_PX) * i64::from(self.scale.get()),
            zoomed,
        };
        if self.jobs.send(job).is_ok() {
            inflight.borrow_mut().insert(name.to_owned());
        }
    }

    fn show_composed(&self, composed: Composed) {
        if composed.zoomed {
            self.capturing_zoomed.borrow_mut().remove(&composed.name);
        } else {
            self.capturing.borrow_mut().remove(&composed.name);
        }
        let Some((bytes, width, height, stride, alpha)) = composed.picture else {
            log::warn(&format!("the thumbnail of workspace {} could not be drawn", composed.name));
            return;
        };
        let format = if alpha { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
        let texture = gdk::MemoryTexture::new(width, height, format, &bytes, stride).upcast();
        let picture = Picture { texture, captured_at: Instant::now(), scale: self.scale.get() };
        if composed.zoomed {
            self.zoomed_pictures.borrow_mut().insert(composed.name.clone(), picture);
        } else {
            self.pictures.borrow_mut().insert(composed.name.clone(), picture);
        }
        let listeners: Vec<Captured> = self.listeners.borrow().iter().map(|(_, l)| Rc::clone(l)).collect();
        for listener in listeners {
            listener(&composed.name);
        }
    }

    /// A picture placed in the store as if captured (for showing fixed states).
    pub fn put(&self, name: &str, picture: Picture) {
        self.pictures.borrow_mut().insert(name.to_owned(), picture);
    }
}

// The thumbnail widget ----------------------------------------------------------------------------------------------

mod thumbnail {
    use std::cell::{Cell, RefCell};

    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;
    use gtk4::{glib, graphene, gsk};

    use super::{Picture, logical_size};

    #[derive(Default)]
    pub struct Thumbnail {
        pub picture: RefCell<Option<Picture>>,
        pub target_size: Cell<Option<(i32, i32)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Thumbnail {
        const NAME: &'static str = "NeodeskWorkspaceThumbnail";
        type Type = super::Thumbnail;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for Thumbnail {}

    impl WidgetImpl for Thumbnail {
        fn measure(&self, orientation: gtk4::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let Some(picture) = self.picture.borrow().clone() else { return (0, 0, -1, -1) };
            let (width, height) = self.target_size.get().unwrap_or_else(|| logical_size(&picture));
            let size = if orientation == gtk4::Orientation::Horizontal { width } else { height };
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let Some(picture) = self.picture.borrow().clone() else { return };
            let widget = self.obj();
            #[allow(clippy::cast_precision_loss)] // pixel sizes and counts: exact as floats
            let bounds = graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            let filter = if widget.scale_factor() >= picture.scale {
                gsk::ScalingFilter::Linear
            } else {
                gsk::ScalingFilter::Trilinear
            };
            snapshot.append_scaled_texture(&picture.texture, filter, &bounds);
        }
    }
}

glib::wrapper! {
    /// A picture captured at the output's scale, drawn at its logical size (so it stays sharp).
    pub struct Thumbnail(ObjectSubclass<thumbnail::Thumbnail>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

#[allow(clippy::cast_possible_truncation)] // rounded on purpose, as the Python did
fn logical_size(picture: &Picture) -> (i32, i32) {
    let scale = f64::from(picture.scale.max(1));
    (
        (f64::from(picture.texture.width()) / scale).round_ties_even() as i32,
        (f64::from(picture.texture.height()) / scale).round_ties_even() as i32,
    )
}

/// Compute the enlarged logical preview dimensions for Shift-hover zoom (`H186`), preserving aspect
/// ratio while fitting comfortably inside the monitor's logical bounds.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn enlarged_size(base: (i32, i32), monitor: (i32, i32)) -> (i32, i32) {
    let (bw, bh) = (base.0.max(1), base.1.max(1));
    let max_w = (f64::from(monitor.0.max(bw)) * MAX_ZOOM_WIDTH_FRAC).round_ties_even() as i32;
    let max_h = (f64::from(monitor.1.max(bh)) * MAX_ZOOM_HEIGHT_FRAC).round_ties_even() as i32;
    let max_scale = (f64::from(max_w) / f64::from(bw)).min(f64::from(max_h) / f64::from(bh)).max(1.0);
    let factor = SHIFT_ZOOM_FACTOR.min(max_scale);
    ((f64::from(bw) * factor).round_ties_even() as i32, (f64::from(bh) * factor).round_ties_even() as i32)
}

impl Thumbnail {
    fn new() -> Self {
        glib::Object::builder()
            .property("css-classes", vec!["workspace-preview-image".to_owned()])
            .property("overflow", gtk4::Overflow::Hidden)
            .build()
    }

    /// Draw `picture` (resizing when its logical size changed).
    pub fn show_picture(&self, picture: &Picture) {
        self.show_picture_sized(picture, None);
    }

    /// Draw `picture` at `override_size` (or its natural logical size when `None`).
    pub fn show_picture_sized(&self, picture: &Picture, override_size: Option<(i32, i32)>) {
        let (width, height) = override_size.unwrap_or_else(|| logical_size(picture));
        let old_size = self.imp().target_size.replace(override_size);
        let old = self.imp().picture.replace(Some(picture.clone()));
        let prev = old_size.or_else(|| old.as_ref().map(logical_size));
        if prev != Some((width, height)) {
            self.set_size_request(width, height);
            self.queue_resize();
        }
        self.queue_draw();
    }
}

/// A bar's workspace previews: the thumbnail shown as the hovered button's tooltip.
pub struct Preview {
    store: Rc<Store>,
    tooltip: Tooltip,
    thumbnail: Thumbnail,
    name: RefCell<String>,
    monitor_size: Cell<(i32, i32)>,
    zoomed: Cell<bool>,
    listener: Cell<u64>,
}

impl Preview {
    /// Previews from `store`, shown in the bar's `tooltip`.
    #[must_use]
    pub fn new(store: &Rc<Store>, tooltip: Tooltip) -> Rc<Self> {
        Self::with_monitor_size(store, tooltip, (1280, 800))
    }

    /// Previews from `store`, clamping Shift-enlarged previews inside `monitor_size`.
    #[must_use]
    pub fn with_monitor_size(store: &Rc<Store>, tooltip: Tooltip, monitor_size: (i32, i32)) -> Rc<Self> {
        let preview = Rc::new(Self {
            store: Rc::clone(store),
            tooltip,
            thumbnail: Thumbnail::new(),
            name: RefCell::new(String::new()),
            monitor_size: Cell::new((monitor_size.0.max(320), monitor_size.1.max(200))),
            zoomed: Cell::new(false),
            listener: Cell::new(0),
        });
        let weak = Rc::downgrade(&preview);
        let key = store.listen(Rc::new(move |name| {
            if let Some(preview) = weak.upgrade() {
                preview.captured(name);
            }
        }));
        preview.listener.set(key);
        preview
    }

    /// Enable or disable Shift-hold enlarged preview mode (`H186`).
    pub fn set_zoomed(&self, zoomed: bool) {
        if self.zoomed.replace(zoomed) == zoomed {
            return;
        }
        if zoomed {
            self.tooltip.flush_pending_under();
        }
        let name = self.showing();
        if !name.is_empty() {
            self.apply_picture(&name);
            self.tooltip.resize_to_content();
        }
    }

    /// The workspace whose preview is on screen ("" when none is).
    #[must_use]
    pub fn showing(&self) -> String {
        let shown = self.tooltip.content().is_some_and(|c| c == *self.thumbnail.upcast_ref::<gtk4::Widget>());
        if shown { self.name.borrow().clone() } else { String::new() }
    }

    /// The thumbnail widget.
    #[must_use]
    pub fn thumbnail(&self) -> &Thumbnail {
        &self.thumbnail
    }

    /// Stop following the store (the bar is going away).
    pub fn close(&self) {
        self.store.unlisten(self.listener.get());
    }

    /// The pointer entered or moved on `name`'s button: (re)start the wait before its preview shows.
    pub fn hover(self: &Rc<Self>, name: &str, button: &gtk4::Widget, x: f64) {
        let (weak, name) = (Rc::downgrade(self), name.to_owned());
        let query: Query = Rc::new(move || weak.upgrade().and_then(|preview| preview.query(&name)));
        self.tooltip.hover_under(button, x, query);
    }

    /// The preview of `name` when it shows (a stale picture is captured again), or None before any capture.
    fn query(&self, name: &str) -> Option<gtk4::Widget> {
        self.store.refresh(name);
        if !self.store.pictures.borrow().contains_key(name) {
            return None; // nothing captured yet: no preview
        }
        self.name.replace(name.to_owned());
        self.apply_picture(name);
        Some(self.thumbnail.clone().upcast())
    }

    fn apply_picture(&self, name: &str) {
        let Some(base_pic) = self.store.pictures.borrow().get(name).cloned() else { return };
        if self.zoomed.get() {
            let target = enlarged_size(logical_size(&base_pic), self.monitor_size.get());
            self.store.refresh_zoomed(name, i64::from(target.0));
            let sharp = self.store.zoomed_pictures.borrow().get(name).cloned();
            let chosen = sharp.as_ref().unwrap_or(&base_pic);
            self.thumbnail.show_picture_sized(chosen, Some(target));
        } else {
            self.thumbnail.show_picture(&base_pic);
        }
    }

    fn captured(&self, name: &str) {
        if name == self.showing() {
            self.apply_picture(name); // the fresh normal or zoomed capture replaces the last one
            self.tooltip.resize_to_content();
        }
    }
}

/// The thumbnail's look (its frame is the tooltip's), in the bar's theme.
pub fn install_css(display: &gdk::Display) {
    theming::install(display, "thumbnails", CSS, theming::ABOVE_APPLICATION);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_layout_puts_windows_where_they_sit() {
        let listed = serde_json::json!([{"name": "1", "monitor": "eDP-1"}]);
        let monitors =
            serde_json::json!([{"name": "eDP-1", "width": 2560, "height": 1600, "scale": 2.0, "x": 0, "y": 0}]);
        let clients = serde_json::json!([
            {"workspace": {"name": "1"}, "at": [10, 40], "size": [600, 400], "stableId": "a", "floating": true, "focusHistoryID": 0},
            {"workspace": {"name": "1"}, "at": [0, 30], "size": [1280, 770], "stableId": "b", "focusHistoryID": 1},
            {"workspace": {"name": "2"}, "at": [0, 0], "size": [1, 1], "stableId": "c"}
        ]);
        let layout = workspace_layout("1", &listed, &monitors, &clients).unwrap();
        assert_eq!(layout.monitor, Monitor { width: 1280.0, height: 800.0, scale: 2.0 });
        let ids: Vec<&str> = layout.windows.iter().map(|w| w.stable_id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]); // tiled under floating
        assert_eq!(thumbnail_size(layout.monitor, 640), (640, 400));
        assert!(workspace_layout("9", &listed, &monitors, &clients).is_none());
    }

    #[test]
    fn neodesk_workspace_layout_positions_windows_in_logical_pixels() {
        let workspaces = vec![WireWorkspace {
            id: 1,
            name: "1".to_owned(),
            monitor: "eDP-1".to_owned(),
            windows: 1,
            active: true,
            urgent: false,
        }];
        let monitors = vec![neodesk_core::compositor::Monitor {
            name: "eDP-1".to_owned(),
            description: "Built-in Display".to_owned(),
            mode: neodesk_core::compositor::Mode { width: 2560, height: 1600, refresh_hz: 60.0 },
            available_modes: Vec::new(),
            x: 0,
            y: 0,
            scale: 2.0,
            transform: 0,
            focused: true,
            enabled: true,
            vrr: false,
            mirror_of: None,
            primary: false,
        }];
        let clients = vec![
            WireWindow {
                address: "1".to_owned(),
                stable_id: "win-1".to_owned(),
                wm_class: "app".to_owned(),
                initial_class: "app".to_owned(),
                title: "Main".to_owned(),
                workspace: "1".to_owned(),
                blocked: false,
                auxiliary: false,
                pid: Some(100),
                monitor: "eDP-1".to_owned(),
                x: 10,
                y: 40,
                width: 1260,
                height: 750,
                floating: false,
                fullscreen: false,
            },
            WireWindow {
                address: "2".to_owned(),
                stable_id: "win-hidden".to_owned(),
                wm_class: "app".to_owned(),
                initial_class: "app".to_owned(),
                title: "Hidden".to_owned(),
                workspace: "special:minimised".to_owned(),
                blocked: false,
                auxiliary: false,
                pid: Some(101),
                monitor: "eDP-1".to_owned(),
                x: 0,
                y: 0,
                width: 600,
                height: 400,
                floating: true,
                fullscreen: false,
            },
        ];
        let layout = neodesk_workspace_layout("1", &workspaces, &monitors, &clients).unwrap();
        assert_eq!(layout.monitor, Monitor { width: 1280.0, height: 800.0, scale: 2.0 });
        assert_eq!(layout.windows.len(), 1);
        assert_eq!(layout.windows[0].stable_id, "win-1");
        assert_eq!((layout.windows[0].x, layout.windows[0].y), (10.0, 40.0));
        assert!(neodesk_workspace_layout("9", &workspaces, &monitors, &clients).is_none());
    }

    #[test]
    fn neodesk_workspace_layout_uses_window_monitor_for_parked_workspace() {
        let workspaces = vec![WireWorkspace {
            id: 5,
            name: "5".to_owned(),
            monitor: String::new(),
            windows: 1,
            active: false,
            urgent: false,
        }];
        let monitors = vec![
            neodesk_core::compositor::Monitor {
                name: "eDP-1".to_owned(),
                description: "Built-in".to_owned(),
                mode: neodesk_core::compositor::Mode { width: 2560, height: 1600, refresh_hz: 60.0 },
                available_modes: Vec::new(),
                x: 0,
                y: 0,
                scale: 2.0,
                transform: 0,
                focused: true,
                enabled: true,
                vrr: false,
                mirror_of: None,
                primary: true,
            },
            neodesk_core::compositor::Monitor {
                name: "DP-3".to_owned(),
                description: "Ultrawide".to_owned(),
                mode: neodesk_core::compositor::Mode { width: 3440, height: 1440, refresh_hz: 100.0 },
                available_modes: Vec::new(),
                x: 1280,
                y: 0,
                scale: 1.0,
                transform: 0,
                focused: false,
                enabled: true,
                vrr: false,
                mirror_of: None,
                primary: false,
            },
        ];
        let clients = vec![WireWindow {
            address: "5".to_owned(),
            stable_id: "win-parked".to_owned(),
            wm_class: "app".to_owned(),
            initial_class: "app".to_owned(),
            title: "Parked".to_owned(),
            workspace: "5".to_owned(),
            blocked: false,
            auxiliary: false,
            pid: Some(500),
            monitor: String::new(),
            x: 1290,
            y: 40,
            width: 3420,
            height: 1390,
            floating: false,
            fullscreen: false,
        }];
        let layout = neodesk_workspace_layout("5", &workspaces, &monitors, &clients).unwrap();
        assert_eq!(layout.monitor, Monitor { width: 3440.0, height: 1440.0, scale: 1.0 });
        assert_eq!((layout.windows[0].x, layout.windows[0].y), (10.0, 40.0));
    }

    #[test]
    fn a_ppm_decodes_without_a_decoder() {
        let mut data = b"P6\n# grim\n2 1\n255\n".to_vec();
        data.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
        let pixbuf = decode_ppm(&glib::Bytes::from_owned(data)).unwrap();
        assert_eq!((pixbuf.width(), pixbuf.height(), pixbuf.has_alpha()), (2, 1, false));
        assert!(decode_ppm(&glib::Bytes::from_static(b"P5\n1 1\n255\n\0")).is_none());
        assert!(decode_ppm(&glib::Bytes::from_static(b"P6\n2 2\n255\n\0\0\0")).is_none());
    }

    #[test]
    fn options_of_config_mirrors_desktop_and_theme_wallpapers() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let custom = home.join("custom.png");
        let per_mon = home.join("hdmi.png");
        let explicit = home.join("explicit.png");
        std::fs::write(&custom, b"fake").unwrap();
        std::fs::write(&per_mon, b"fake").unwrap();
        std::fs::write(&explicit, b"fake").unwrap();

        // 1. Plain colour mode uses [wallpaper] colour and no image
        let mut cfg = Config::default();
        cfg.wallpaper.mode = "colour".to_owned();
        cfg.wallpaper.colour = "#112233".to_owned();
        let opts = options_of_config(&cfg, home);
        assert_eq!(opts.wallpaper, None);
        assert_eq!(opts.background, [0x11, 0x22, 0x33, 0xff]);

        // 2. Custom desktop image + British "centre" fit + per-monitor override
        cfg.wallpaper.mode = "image".to_owned();
        cfg.wallpaper.image = custom.display().to_string();
        cfg.wallpaper.fit = "centre".to_owned();
        cfg.wallpaper.per_monitor = vec![format!("HDMI-A-1={}", per_mon.display())];
        let opts = options_of_config(&cfg, home);
        assert_eq!(opts.wallpaper.as_deref(), Some(custom.as_path()));
        assert_eq!(opts.fit, Fit::Center);
        assert_eq!(opts.per_monitor_wallpapers.get("HDMI-A-1").map(PathBuf::as_path), Some(per_mon.as_path()));

        // 3. Stale nonexistent [bar] preview_wallpaper falls back to active desktop wallpaper
        cfg.bar.preview_wallpaper = "~/Pictures/Wallpapers/deleted.png".to_owned();
        let opts = options_of_config(&cfg, home);
        assert_eq!(opts.wallpaper.as_deref(), Some(custom.as_path()));

        // 4. Explicit existing [bar] preview_wallpaper overrides desktop wallpaper
        cfg.bar.preview_wallpaper = explicit.display().to_string();
        cfg.bar.preview_wallpaper_fit = "stretch".to_owned();
        let opts = options_of_config(&cfg, home);
        assert_eq!(opts.wallpaper.as_deref(), Some(explicit.as_path()));
        assert_eq!(opts.fit, Fit::Stretch);
    }

    #[test]
    fn options_of_config_follows_builtin_theme_wallpaper_when_theme_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let wp_dir = tmp.path().join("wallpapers");
        std::fs::create_dir_all(&wp_dir).unwrap();
        let rose = wp_dir.join("neodesk-rose-gold.png");
        let slate = wp_dir.join("neodesk-slate.png");
        std::fs::write(&rose, b"fake").unwrap();
        std::fs::write(&slate, b"fake").unwrap();

        let mut cfg = Config::default();
        cfg.appearance.theme = "slate".to_owned();
        cfg.wallpaper.mode = "image".to_owned();
        cfg.wallpaper.image = rose.display().to_string();
        let opts = options_of_config_in(&cfg, tmp.path(), std::slice::from_ref(&wp_dir));

        assert_eq!(opts.wallpaper.as_deref(), Some(slate.as_path()));
        assert_eq!(opts.fit, Fit::Fit);
        assert_eq!(opts.background, [0, 0, 0, 255]);

        // Empty [wallpaper] image also automatically picks up the active theme's built-in wallpaper
        cfg.wallpaper.image.clear();
        cfg.appearance.theme = "rose-gold".to_owned();
        let opts = options_of_config_in(&cfg, tmp.path(), std::slice::from_ref(&wp_dir));
        assert_eq!(opts.wallpaper.as_deref(), Some(rose.as_path()));
    }

    #[test]
    fn shift_hover_enlarged_size_scales_aspect_cleanly_and_clamps_to_monitor() {
        // 1280x800 Retina logical display: 320x200 scales 2.4x -> 768x480 (fits within 75%x72% = 960x576).
        assert_eq!(enlarged_size((320, 200), (1280, 800)), (768, 480));
        // 1920x1080 display: 320x180 scales 2.4x -> 768x432.
        assert_eq!(enlarged_size((320, 180), (1920, 1080)), (768, 432));
        // Compact 800x600 display: clamped to 75% width = 600x450 preserving 4:3 aspect ratio.
        assert_eq!(enlarged_size((320, 240), (800, 600)), (576, 432));
    }
}
