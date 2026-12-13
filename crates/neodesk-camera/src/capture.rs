// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Camera device discovery, live RGB24 viewfinder streaming, Photo Booth filters, selfie PNG capture, and
//! self-video MP4 recording with simultaneous live preview.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::glib;
use neodesk_core::paths::XdgDirs;
use neodesk_core::text::format_device_name;

/// Viewfinder frame width in pixels.
pub const FRAME_W: usize = 640;
/// Viewfinder frame height in pixels.
pub const FRAME_H: usize = 480;
/// Bytes per raw RGB24 viewfinder frame.
pub const FRAME_BYTES: usize = FRAME_W * FRAME_H * 3;
/// Preview frame rate.
const PREVIEW_FPS: &str = "24";
/// Interval between synthesized demo frames (about 15 frames per second).
const DEMO_FRAME_INTERVAL: Duration = Duration::from_millis(66);
/// How long to wait for the capture child to exit after being asked to stop.
const CHILD_STOP_TIMEOUT: Duration = Duration::from_secs(3);
/// How often the capture child's exit is polled while stopping.
const CHILD_STOP_POLL: Duration = Duration::from_millis(40);

/// Discovered V4L2 camera device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    /// Device node path (e.g. `/dev/video0`).
    pub path: PathBuf,
    /// Human-readable device label (Title Case).
    pub label: String,
}

/// Real-time Photo Booth colour filter applied in safe Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhotoFilter {
    /// Unmodified natural colour.
    Normal,
    /// Warm rose-gold frosted tint.
    RoseGlass,
    /// Crisp high-contrast monochrome.
    Noir,
    /// Warm amber film look.
    Vintage,
    /// Cool studio daylight.
    Cool,
    /// Boosted saturation and contrast.
    Vivid,
}

impl PhotoFilter {
    /// All filters in display order.
    pub const ALL: [Self; 6] = [Self::Normal, Self::RoseGlass, Self::Noir, Self::Vintage, Self::Cool, Self::Vivid];

    /// Display label for the filter pill.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::RoseGlass => "Rose Glass",
            Self::Noir => "Noir B&W",
            Self::Vintage => "Vintage",
            Self::Cool => "Cool",
            Self::Vivid => "Vivid",
        }
    }
}

/// Captured media item shown in the bottom filmstrip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedMedia {
    /// Full path on disk.
    pub path: PathBuf,
    /// True for MP4/WebM video clips; false for PNG/JPEG photos.
    pub is_video: bool,
    /// Modification time for newest-first sorting.
    pub modified: SystemTime,
}

/// Discover usable V4L2 capture cameras from `/sys/class/video4linux`.
#[must_use]
pub fn discover_cameras() -> Vec<CameraDevice> {
    discover_cameras_in(Path::new("/sys/class/video4linux"), Path::new("/dev"))
}

/// Discover V4L2 devices under `sys_root` / `dev_root` (injectable for unit testing).
#[must_use]
pub fn discover_cameras_in(sys_root: &Path, dev_root: &Path) -> Vec<CameraDevice> {
    let Ok(entries) = fs::read_dir(sys_root) else {
        return Vec::new();
    };
    let mut nodes: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("video"))
        .collect();
    nodes.sort();

    let mut out = Vec::new();
    for node in nodes {
        let index_path = sys_root.join(&node).join("index");
        if let Ok(idx_txt) = fs::read_to_string(&index_path)
            && idx_txt.trim() != "0"
        {
            // Non-zero index nodes on V4L2 devices (e.g. /dev/video1) are metadata nodes, not capture streams.
            continue;
        }
        let dev_path = dev_root.join(&node);
        if !dev_path.exists() {
            continue;
        }
        let raw_name = fs::read_to_string(sys_root.join(&node).join("name"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| node.clone());
        let label = format_device_name(&raw_name);
        out.push(CameraDevice { path: dev_path, label });
    }
    out
}

/// Apply optional horizontal mirror and [`PhotoFilter`] to an RGB24 frame (`FRAME_W` × `FRAME_H`).
#[must_use]
pub fn process_frame(src: &[u8], width: usize, height: usize, mirror: bool, filter: PhotoFilter) -> Vec<u8> {
    let total = width.saturating_mul(height).saturating_mul(3);
    if src.len() < total {
        return vec![0_u8; total];
    }
    let mut out = vec![0_u8; total];
    let row_bytes = width * 3;
    for y in 0..height {
        let row_off = y * row_bytes;
        for x in 0..width {
            let sx = if mirror { width - 1 - x } else { x };
            let si = row_off + sx * 3;
            let di = row_off + x * 3;
            let (r, g, b) = apply_filter_rgb(src[si], src[si + 1], src[si + 2], filter);
            out[di] = r;
            out[di + 1] = g;
            out[di + 2] = b;
        }
    }
    out
}

#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn clamp_u8(v: f32) -> u8 {
    v.clamp(0.0, 255.0).round() as u8
}

#[inline]
fn apply_filter_rgb(r: u8, g: u8, b: u8, filter: PhotoFilter) -> (u8, u8, u8) {
    let rf = f32::from(r);
    let gf = f32::from(g);
    let bf = f32::from(b);
    match filter {
        PhotoFilter::Normal => (r, g, b),
        PhotoFilter::RoseGlass => (clamp_u8(rf * 1.08 + 10.0), clamp_u8(gf * 0.94 + 4.0), clamp_u8(bf * 0.99 + 6.0)),
        PhotoFilter::Noir => {
            let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
            let c = clamp_u8((luma - 128.0) * 1.22 + 128.0);
            (c, c, c)
        }
        PhotoFilter::Vintage => (
            clamp_u8(rf * 0.88 + gf * 0.24 + bf * 0.08 + 10.0),
            clamp_u8(rf * 0.18 + gf * 0.80 + bf * 0.08 + 4.0),
            clamp_u8(rf * 0.10 + gf * 0.22 + bf * 0.62),
        ),
        PhotoFilter::Cool => (clamp_u8(rf * 0.92), clamp_u8(gf * 1.02 + 2.0), clamp_u8(bf * 1.12 + 8.0)),
        PhotoFilter::Vivid => {
            let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
            let boost = |ch: f32| clamp_u8((luma + (ch - luma) * 1.38 - 128.0) * 1.08 + 128.0);
            (boost(rf), boost(gf), boost(bf))
        }
    }
}

/// Generate a smooth animated frosted-glass studio test frame (used in `--demo` mode and headless CI).
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn synthesize_demo_frame(width: usize, height: usize, tick: u32) -> Vec<u8> {
    let mut buf = vec![0_u8; width * height * 3];
    let phase = f32::from((tick % 360) as u16) * 0.05;
    let cx = width as f32 * 0.5 + phase.sin() * 28.0;
    let cy = height as f32 * 0.48 + phase.cos() * 14.0;
    let max_d = (width.min(height) as f32) * 0.42;

    for y in 0..height {
        let yf = y as f32;
        for x in 0..width {
            let xf = x as f32;
            let dist = ((xf - cx).powi(2) + (yf - cy).powi(2)).sqrt();
            let glow = (1.0 - (dist / max_d)).clamp(0.0, 1.0).powi(2);
            let grad = yf / (height.max(1) as f32);
            let r = clamp_u8(28.0 + grad * 30.0 + glow * 175.0);
            let g = clamp_u8(18.0 + grad * 16.0 + glow * 112.0);
            let b = clamp_u8(24.0 + grad * 22.0 + glow * 124.0);
            let idx = (y * width + x) * 3;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
        }
    }
    buf
}

/// Resolve the Camera photos directory (`$XDG_PICTURES_DIR/Camera` or `~/Pictures/Camera`).
#[must_use]
pub fn photos_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.home.join("Pictures").join("Camera")
}

/// Resolve the Camera videos directory (`$XDG_VIDEOS_DIR/Camera` or `~/Videos/Camera`).
#[must_use]
pub fn videos_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.home.join("Videos").join("Camera")
}

/// Timestamped unique capture filename inside `dir` (e.g. `Photo 2026-12-06 at 08.30.15.png`).
#[must_use]
pub fn unique_capture_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let stamp = glib::DateTime::now_local()
        .and_then(|dt| dt.format("%Y-%m-%d at %H.%M.%S"))
        .map_or_else(|_| "capture".to_owned(), |g| g.to_string());
    let first = dir.join(format!("{prefix} {stamp}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..10_000_u32 {
        let candidate = dir.join(format!("{prefix} {stamp} ({n}).{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

/// Save an RGB24 frame (`width` × `height`) atomically as PNG in `dir` and return its saved path.
///
/// # Errors
/// Returns an error if directory creation, PNG encoding, or atomic rename fails.
pub fn save_photo(frame_rgb: &[u8], width: usize, height: usize, dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let target = unique_capture_path(dir, "Photo", "png");
    let w = i32::try_from(width).map_err(|_| "frame width overflow".to_owned())?;
    let h = i32::try_from(height).map_err(|_| "frame height overflow".to_owned())?;
    let stride = w.checked_mul(3).ok_or_else(|| "stride overflow".to_owned())?;
    let bytes = glib::Bytes::from(frame_rgb);
    let pixbuf = Pixbuf::from_bytes(&bytes, Colorspace::Rgb, false, 8, w, h, stride);
    let tmp =
        dir.join(format!(".neodesk-camera-{}.tmp", target.file_name().and_then(|n| n.to_str()).unwrap_or("photo")));
    pixbuf.savev(&tmp, "png", &[]).map_err(|e| format!("could not encode PNG: {e}"))?;
    fs::rename(&tmp, &target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("could not save photo: {e}")
    })?;
    Ok(target)
}

/// List recent camera photos and videos sorted newest-first (capped to `limit`).
#[must_use]
pub fn list_captures(photos: &Path, videos: &Path, limit: usize) -> Vec<CapturedMedia> {
    let mut items = Vec::new();
    for (dir, is_video) in [(photos, false), (videos, true)] {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for entry in rd.filter_map(Result::ok) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else {
                continue;
            };
            let matches = if is_video {
                matches!(ext.as_str(), "mp4" | "webm" | "mkv")
            } else {
                matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp")
            };
            if !matches {
                continue;
            }
            let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            items.push(CapturedMedia { path, is_video, modified });
        }
    }
    items.sort_by_key(|a| std::cmp::Reverse(a.modified));
    items.truncate(limit);
    items
}

/// Active background viewfinder stream (either real V4L2 via `ffmpeg` or synthetic `--demo` studio frames),
/// optionally recording self-video to disk simultaneously from the same `ffmpeg` pipeline!
pub struct CameraStream {
    stop: Arc<AtomicBool>,
    child_stdin: Option<std::process::ChildStdin>,
    child: Option<Child>,
    reader: Option<JoinHandle<()>>,
    /// Receiver delivering latest raw RGB24 frames (`FRAME_BYTES`).
    pub rx: Receiver<Vec<u8>>,
    /// Output MP4 path if this stream is also recording video.
    pub recording_path: Option<PathBuf>,
}

impl CameraStream {
    /// Start a synthetic studio preview stream (`--demo` or headless testing).
    #[must_use]
    pub fn start_demo() -> Self {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let reader = thread::Builder::new().name("neodesk-camera-demo".to_owned()).spawn(move || {
            let mut tick = 0_u32;
            while !flag.load(Ordering::Relaxed) {
                let frame = synthesize_demo_frame(FRAME_W, FRAME_H, tick);
                let _ = tx.try_send(frame);
                tick = tick.wrapping_add(1);
                thread::sleep(DEMO_FRAME_INTERVAL);
            }
        });
        Self { stop, child_stdin: None, child: None, reader: reader.ok(), rx, recording_path: None }
    }

    /// Start live V4L2 camera streaming via `ffmpeg`, optionally simultaneously recording self-video to `record_to`.
    ///
    /// # Errors
    /// Returns an error if `ffmpeg` cannot be spawned or its stdout pipe is unavailable.
    pub fn start_v4l2(device: &Path, record_to: Option<&Path>, mirror_recording: bool) -> Result<Self, String> {
        let dev_str = device.to_string_lossy().into_owned();
        let scale_vf = format!(
            "scale={FRAME_W}:{FRAME_H}:force_original_aspect_ratio=decrease,pad={FRAME_W}:{FRAME_H}:(ow-iw)/2:(oh-ih)/2"
        );
        let mut args: Vec<String> = vec![
            "-hide_banner".to_owned(),
            "-loglevel".to_owned(),
            "error".to_owned(),
            "-f".to_owned(),
            "v4l2".to_owned(),
            "-i".to_owned(),
            dev_str,
        ];
        if let Some(out_path) = record_to {
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Add default PulseAudio/PipeWire mic capture for self-videos.
            args.extend([
                "-f".to_owned(),
                "pulse".to_owned(),
                "-i".to_owned(),
                "default".to_owned(),
                "-map".to_owned(),
                "0:v".to_owned(),
                "-map".to_owned(),
                "1:a?".to_owned(),
            ]);
            if mirror_recording {
                args.extend(["-vf".to_owned(), "hflip".to_owned()]);
            }
            args.extend([
                "-c:v".to_owned(),
                "libx264".to_owned(),
                "-preset".to_owned(),
                "ultrafast".to_owned(),
                "-pix_fmt".to_owned(),
                "yuv420p".to_owned(),
                "-c:a".to_owned(),
                "aac".to_owned(),
                "-movflags".to_owned(),
                "+faststart".to_owned(),
                "-y".to_owned(),
                out_path.to_string_lossy().into_owned(),
            ]);
        }
        // Always output raw RGB24 preview stream on stdout (`pipe:1`) so the live viewfinder stays active even while
        // recording video!
        args.extend([
            "-map".to_owned(),
            "0:v".to_owned(),
            "-vf".to_owned(),
            scale_vf,
            "-r".to_owned(),
            PREVIEW_FPS.to_owned(),
            "-pix_fmt".to_owned(),
            "rgb24".to_owned(),
            "-f".to_owned(),
            "rawvideo".to_owned(),
            "pipe:1".to_owned(),
        ]);

        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not start ffmpeg camera stream: {e}"))?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| "camera stdout pipe unavailable".to_owned())?;
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = spawn_pipe_reader(stdout, tx, Arc::clone(&stop));
        Ok(Self {
            stop,
            child_stdin: stdin,
            child: Some(child),
            reader,
            rx,
            recording_path: record_to.map(Path::to_path_buf),
        })
    }

    /// Gracefully finalize any recording (`q\n` to ffmpeg stdin) and stop the camera child cleanly.
    pub fn stop_gracefully(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut stdin) = self.child_stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        if let Some(mut child) = self.child.take() {
            let deadline = std::time::Instant::now() + CHILD_STOP_TIMEOUT;
            while std::time::Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                thread::sleep(CHILD_STOP_POLL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        self.stop_gracefully();
    }
}

fn spawn_pipe_reader(
    mut stdout: std::process::ChildStdout,
    tx: SyncSender<Vec<u8>>,
    stop: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    thread::Builder::new()
        .name("neodesk-camera-reader".to_owned())
        .spawn(move || {
            let mut buf = vec![0_u8; FRAME_BYTES];
            while !stop.load(Ordering::Relaxed) {
                if stdout.read_exact(&mut buf).is_err() {
                    break;
                }
                let _ = tx.try_send(buf.clone());
            }
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_cameras_skips_metadata_nodes_and_formats_names() {
        let tmp = tempfile::tempdir().unwrap();
        let sys = tmp.path().join("sys");
        let dev = tmp.path().join("dev");
        fs::create_dir_all(sys.join("video0")).unwrap();
        fs::create_dir_all(sys.join("video1")).unwrap();
        fs::create_dir_all(&dev).unwrap();
        fs::write(sys.join("video0/index"), "0\n").unwrap();
        fs::write(sys.join("video0/name"), "FaceTime HD Camera (Built-in): \n").unwrap();
        fs::write(sys.join("video1/index"), "1\n").unwrap();
        fs::write(sys.join("video1/name"), "FaceTime HD Camera (Built-in): \n").unwrap();
        fs::write(dev.join("video0"), "").unwrap();
        fs::write(dev.join("video1"), "").unwrap();

        let found = discover_cameras_in(&sys, &dev);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, dev.join("video0"));
        assert_eq!(found[0].label, "Built-in HD Camera");
        assert!(!found[0].label.to_ascii_lowercase().contains("facetime"));
    }

    #[test]
    fn mirror_and_filters_transform_pixels_deterministically() {
        let src = vec![200, 100, 50, 10, 20, 30]; // 2x1 RGB
        let mirrored = process_frame(&src, 2, 1, true, PhotoFilter::Normal);
        assert_eq!(mirrored, vec![10, 20, 30, 200, 100, 50]);

        let noir = process_frame(&src, 2, 1, false, PhotoFilter::Noir);
        assert_eq!(noir[0], noir[1]);
        assert_eq!(noir[1], noir[2]);
    }

    #[test]
    fn save_photo_and_list_captures_round_trip_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("Pictures/Camera");
        let videos = tmp.path().join("Videos/Camera");
        let frame = synthesize_demo_frame(64, 48, 3);
        let saved = save_photo(&frame, 64, 48, &photos).unwrap();
        assert!(saved.is_file());
        let loaded = Pixbuf::from_file(&saved).unwrap();
        assert_eq!((loaded.width(), loaded.height()), (64, 48));

        let listed = list_captures(&photos, &videos, 10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, saved);
        assert!(!listed[0].is_video);
    }
}
