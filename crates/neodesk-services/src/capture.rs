// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native Wayland window capture (`ext-image-copy-capture-v1` + `ext-foreign-toplevel-image-capture-source-v1`).
//!
//! Captures windows by their `ext-foreign-toplevel-list-v1` identifier (`stableId` on Hyprland — works on hidden
//! workspaces too) into an in-memory `memfd` buffer with zero subprocesses and zero `unsafe` code.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::memfd::{MFdFlags, memfd_create};
use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_output,
    wl_registry::{self, WlRegistry},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options as CaptureOptions},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

/// The in-memory file a capture is written to (its name shows only in `/proc`).
const CAPTURE_FILE: &str = "neodesk-capture";
/// A capture that never comes back must not block the rest.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(3);
/// Test-only override pointing at a fixture PPM file for headless Sway tests with synthetic Hyprland window IDs.
const TEST_CAPTURE_PPM_ENV: &str = "NEODESK_TEST_CAPTURE_PPM";
/// Test-only fixture directory (`<id>.ppm` or `default.ppm`, `<id>.fail`, and optional `requests.log`).
const TEST_CAPTURE_DIR_ENV: &str = "NEODESK_TEST_CAPTURE_DIR";
const BITS_PER_SAMPLE: i32 = 8;
const PPM_HEADER_FIELDS: usize = 4;
const MAX_CAPTURE_DIM: u32 = 16_384;

/// Supported `wl_shm` pixel formats ordered by preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShmPixelFormat {
    /// 32-bit little-endian `[B, G, R, X]`.
    Xrgb8888,
    /// 32-bit little-endian `[B, G, R, A]`.
    Argb8888,
    /// 32-bit little-endian `[R, G, B, X]`.
    Xbgr8888,
    /// 32-bit little-endian `[R, G, B, A]`.
    Abgr8888,
    /// 24-bit little-endian `[B, G, R]`.
    Rgb888,
    /// 24-bit little-endian `[R, G, B]`.
    Bgr888,
}

impl ShmPixelFormat {
    fn from_wl(format: wl_shm::Format) -> Option<Self> {
        match format {
            wl_shm::Format::Xrgb8888 => Some(Self::Xrgb8888),
            wl_shm::Format::Argb8888 => Some(Self::Argb8888),
            wl_shm::Format::Xbgr8888 => Some(Self::Xbgr8888),
            wl_shm::Format::Abgr8888 => Some(Self::Abgr8888),
            wl_shm::Format::Rgb888 => Some(Self::Rgb888),
            wl_shm::Format::Bgr888 => Some(Self::Bgr888),
            _ => None,
        }
    }

    fn to_wl(self) -> wl_shm::Format {
        match self {
            Self::Xrgb8888 => wl_shm::Format::Xrgb8888,
            Self::Argb8888 => wl_shm::Format::Argb8888,
            Self::Xbgr8888 => wl_shm::Format::Xbgr8888,
            Self::Abgr8888 => wl_shm::Format::Abgr8888,
            Self::Rgb888 => wl_shm::Format::Rgb888,
            Self::Bgr888 => wl_shm::Format::Bgr888,
        }
    }

    fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::Xrgb8888 | Self::Argb8888 | Self::Xbgr8888 | Self::Abgr8888 => 4,
            Self::Rgb888 | Self::Bgr888 => 3,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Xrgb8888 => 0,
            Self::Argb8888 => 1,
            Self::Xbgr8888 => 2,
            Self::Abgr8888 => 3,
            Self::Bgr888 => 4,
            Self::Rgb888 => 5,
        }
    }
}

/// Convert raw `wl_shm` pixel rows into a binary PPM (`P6`) `glib::Bytes` buffer.
#[must_use]
pub fn shm_to_ppm(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: ShmPixelFormat,
    flip_y: bool,
) -> Option<glib::Bytes> {
    if width == 0 || height == 0 || width > MAX_CAPTURE_DIM || height > MAX_CAPTURE_DIM {
        return None;
    }
    let bpp = usize::try_from(format.bytes_per_pixel()).ok()?;
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    let stride = usize::try_from(stride).ok()?;
    let row_bytes = w.checked_mul(bpp)?;
    if stride < row_bytes || stride.checked_mul(h)? > raw.len() {
        return None;
    }

    let mut header = String::new();
    let _ = write!(header, "P6\n{width} {height}\n255\n");
    let rgb_len = w.checked_mul(h)?.checked_mul(3)?;
    let mut out = Vec::with_capacity(header.len() + rgb_len);
    out.extend_from_slice(header.as_bytes());

    for y in 0..h {
        let src_y = if flip_y { h - 1 - y } else { y };
        let row = &raw[src_y * stride..src_y * stride + row_bytes];
        match format {
            ShmPixelFormat::Xrgb8888 | ShmPixelFormat::Argb8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0]]);
                }
            }
            ShmPixelFormat::Xbgr8888 | ShmPixelFormat::Abgr8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2]]);
                }
            }
            ShmPixelFormat::Rgb888 => {
                for px in row.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0]]);
                }
            }
            ShmPixelFormat::Bgr888 => {
                out.extend_from_slice(row);
            }
        }
    }
    Some(glib::Bytes::from_owned(out))
}

/// A binary PPM capture (`P6\nW H\n255\n` + raw RGB) as a `Pixbuf` sharing the pixels, or `None`.
#[must_use]
pub fn decode_ppm(raw: &glib::Bytes) -> Option<Pixbuf> {
    let bytes: &[u8] = raw;
    let mut fields: Vec<&[u8]> = Vec::new();
    let mut offset = 0;
    while fields.len() < PPM_HEADER_FIELDS {
        while offset < bytes.len() && bytes[offset].is_ascii_whitespace() {
            offset += 1;
        }
        if bytes.get(offset) == Some(&b'#') {
            offset = bytes[offset..].iter().position(|b| *b == b'\n').map_or(bytes.len(), |p| offset + p + 1);
            continue;
        }
        let end = bytes[offset..].iter().position(u8::is_ascii_whitespace).map_or(bytes.len(), |p| offset + p);
        if end == offset {
            return None;
        }
        fields.push(&bytes[offset..end]);
        offset = end;
    }
    offset += 1;
    let digits = |field: &[u8]| -> Option<i32> {
        (!field.is_empty() && field.iter().all(u8::is_ascii_digit))
            .then(|| std::str::from_utf8(field).ok()?.parse().ok())
            .flatten()
    };
    if fields[0] != b"P6" || fields[3] != b"255" {
        return None;
    }
    let (width, height) = (digits(fields[1])?, digits(fields[2])?);
    let size = usize::try_from(width).ok()? * usize::try_from(height).ok()? * 3;
    if width <= 0 || height <= 0 || offset + size > bytes.len() {
        return None;
    }
    let pixels = glib::Bytes::from_bytes(raw, offset..offset + size);
    Some(Pixbuf::from_bytes(&pixels, Colorspace::Rgb, false, BITS_PER_SAMPLE, width, height, width * 3))
}

/// Capture one window's pixels natively via Wayland `ext-image-copy-capture-v1`, returning binary PPM `glib::Bytes`.
///
/// Blocking: call off the main loop.
#[must_use]
pub fn capture_window(stable_id: &str) -> Option<glib::Bytes> {
    capture_windows(&[stable_id]).into_iter().next().flatten()
}

/// Capture a batch of windows over a single Wayland connection, returning one optional PPM buffer per `stable_id`.
///
/// Blocking: call off the main loop.
#[must_use]
pub fn capture_windows(stable_ids: &[&str]) -> Vec<Option<glib::Bytes>> {
    if stable_ids.is_empty() {
        return Vec::new();
    }
    if let Some(dir) = std::env::var_os(TEST_CAPTURE_DIR_ENV) {
        return capture_from_test_dir(std::path::Path::new(&dir), stable_ids);
    }
    if let Some(path) = std::env::var_os(TEST_CAPTURE_PPM_ENV) {
        let fixture = std::fs::read(&path).ok().map(glib::Bytes::from_owned);
        return stable_ids.iter().map(|id| (!id.is_empty()).then(|| fixture.clone()).flatten()).collect();
    }
    capture_wayland_batch(stable_ids).unwrap_or_else(|| vec![None; stable_ids.len()])
}

fn capture_from_test_dir(dir: &std::path::Path, stable_ids: &[&str]) -> Vec<Option<glib::Bytes>> {
    use std::io::Write as _;
    let log_path = dir.join("requests.log");
    stable_ids
        .iter()
        .map(|id| {
            if id.is_empty() {
                return None;
            }
            if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
                let _ = writeln!(log, "{id}");
            }
            if dir.join(format!("{id}.fail")).exists() {
                return None;
            }
            let exact = dir.join(format!("{id}.ppm"));
            let path = if exact.is_file() { exact } else { dir.join("default.ppm") };
            std::fs::read(&path).ok().map(glib::Bytes::from_owned)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionPhase {
    Waiting,
    Done,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FramePhase {
    Waiting,
    Ready,
    Failed,
}

struct CaptureState {
    shm: Option<WlShm>,
    toplevel_list: Option<ExtForeignToplevelListV1>,
    source_manager: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    capture_manager: Option<ExtImageCopyCaptureManagerV1>,
    handles: Vec<ExtForeignToplevelHandleV1>,
    identifiers: HashMap<u32, String>,
    width: u32,
    height: u32,
    formats: Vec<ShmPixelFormat>,
    session_phase: SessionPhase,
    frame_phase: FramePhase,
    flip_y: bool,
}

impl CaptureState {
    fn new() -> Self {
        Self {
            shm: None,
            toplevel_list: None,
            source_manager: None,
            capture_manager: None,
            handles: Vec::new(),
            identifiers: HashMap::new(),
            width: 0,
            height: 0,
            formats: Vec::new(),
            session_phase: SessionPhase::Waiting,
            frame_phase: FramePhase::Waiting,
            flip_y: false,
        }
    }

    fn reset_capture(&mut self) {
        self.width = 0;
        self.height = 0;
        self.formats.clear();
        self.session_phase = SessionPhase::Waiting;
        self.frame_phase = FramePhase::Waiting;
        self.flip_y = false;
    }

    fn handle_for(&self, stable_id: &str) -> Option<&ExtForeignToplevelHandleV1> {
        self.handles
            .iter()
            .find(|handle| self.identifiers.get(&handle.id().protocol_id()).is_some_and(|id| id == stable_id))
    }
}

impl Dispatch<WlRegistry, ()> for CaptureState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(name, version.min(1), qh, ())),
                "ext_foreign_toplevel_list_v1" => {
                    state.toplevel_list = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                    state.source_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.capture_manager = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlShm, ()> for CaptureState {
    fn event(_: &mut Self, _: &WlShm, _: wl_shm::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShmPool, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: <WlShmPool as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: <WlBuffer as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.handles.push(toplevel);
        }
    }

    wayland_client::event_created_child!(CaptureState, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } = event {
            state.identifiers.insert(handle.id().protocol_id(), identifier);
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        _: <ExtForeignToplevelImageCaptureSourceManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &ExtImageCaptureSourceV1,
        _: <ExtImageCaptureSourceV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for CaptureState {
    fn event(
        _: &mut Self,
        _: &ExtImageCopyCaptureManagerV1,
        _: <ExtImageCopyCaptureManagerV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format: WEnum::Value(wl_fmt) } => {
                if let Some(fmt) = ShmPixelFormat::from_wl(wl_fmt) {
                    state.formats.push(fmt);
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => state.session_phase = SessionPhase::Done,
            ext_image_copy_capture_session_v1::Event::Stopped => state.session_phase = SessionPhase::Stopped,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for CaptureState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform: WEnum::Value(tf) } => {
                state.flip_y = matches!(tf, wl_output::Transform::Flipped180);
            }
            ext_image_copy_capture_frame_v1::Event::Ready => state.frame_phase = FramePhase::Ready,
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => state.frame_phase = FramePhase::Failed,
            _ => {}
        }
    }
}

fn dispatch_until(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    state: &mut CaptureState,
    deadline: Instant,
    done: impl Fn(&CaptureState) -> bool,
) -> bool {
    loop {
        if done(state) {
            return true;
        }
        if queue.dispatch_pending(state).is_err() {
            return false;
        }
        if done(state) {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if conn.flush().is_err() {
            return false;
        }
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        let timeout_ms = u16::try_from(remaining.as_millis().min(u128::from(u16::MAX))).unwrap_or(u16::MAX);
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(fd, PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(timeout_ms)) {
            Ok(0) | Err(_) => return false,
            Ok(_) => {
                if guard.read().is_err() {
                    return false;
                }
            }
        }
    }
}

fn capture_one_handle(
    conn: &Connection,
    queue: &mut EventQueue<CaptureState>,
    qh: &QueueHandle<CaptureState>,
    state: &mut CaptureState,
    handle: &ExtForeignToplevelHandleV1,
) -> Option<glib::Bytes> {
    let shm = state.shm.clone()?;
    let source_mgr = state.source_manager.clone()?;
    let capture_mgr = state.capture_manager.clone()?;

    state.reset_capture();
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let source = source_mgr.create_source(handle, qh, ());
    let session = capture_mgr.create_session(&source, CaptureOptions::empty(), qh, ());

    let ready_constraints = dispatch_until(conn, queue, state, deadline, |s| s.session_phase != SessionPhase::Waiting);
    if !ready_constraints || state.session_phase != SessionPhase::Done || state.width == 0 || state.height == 0 {
        session.destroy();
        source.destroy();
        return None;
    }

    let format = state.formats.iter().copied().min_by_key(|f| f.rank());
    let Some(format) = format else {
        session.destroy();
        source.destroy();
        return None;
    };

    let (width, height) = (state.width, state.height);
    let stride = width.checked_mul(format.bytes_per_pixel())?;
    let byte_len = usize::try_from(stride).ok()?.checked_mul(usize::try_from(height).ok()?)?;
    let i32_len = i32::try_from(byte_len).ok()?;
    let (i32_w, i32_h, i32_stride) =
        (i32::try_from(width).ok()?, i32::try_from(height).ok()?, i32::try_from(stride).ok()?);

    let file = File::from(memfd_create(CAPTURE_FILE, MFdFlags::MFD_CLOEXEC).ok()?);
    file.set_len(u64::try_from(byte_len).ok()?).ok()?;
    let pool = shm.create_pool(file.as_fd(), i32_len, qh, ());
    let buffer = pool.create_buffer(0, i32_w, i32_h, i32_stride, format.to_wl(), qh, ());

    let frame = session.create_frame(qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, i32_w, i32_h);
    frame.capture();

    let got_frame = dispatch_until(conn, queue, state, deadline, |s| {
        s.frame_phase != FramePhase::Waiting || s.session_phase == SessionPhase::Stopped
    });
    let flip_y = state.flip_y;

    let result = if got_frame && state.frame_phase == FramePhase::Ready {
        let mut raw = vec![0u8; byte_len];
        file.read_exact_at(&mut raw, 0).ok().and_then(|()| shm_to_ppm(&raw, width, height, stride, format, flip_y))
    } else {
        None
    };

    frame.destroy();
    buffer.destroy();
    pool.destroy();
    session.destroy();
    source.destroy();
    let _ = file.as_raw_fd();
    result
}

fn capture_wayland_batch(stable_ids: &[&str]) -> Option<Vec<Option<glib::Bytes>>> {
    let conn = Connection::connect_to_env().ok()?;
    let mut queue = conn.new_event_queue::<CaptureState>();
    let qh = queue.handle();
    let mut state = CaptureState::new();
    let _registry = conn.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).ok()?;

    if state.shm.is_none()
        || state.toplevel_list.is_none()
        || state.source_manager.is_none()
        || state.capture_manager.is_none()
    {
        return None;
    }

    // Second roundtrip populates ext_foreign_toplevel_handle_v1 identifiers.
    queue.roundtrip(&mut state).ok()?;

    let mut out = Vec::with_capacity(stable_ids.len());
    for stable_id in stable_ids {
        if stable_id.is_empty() {
            out.push(None);
            continue;
        }
        let handle = state.handle_for(stable_id).cloned();
        let shot = handle.and_then(|h| capture_one_handle(&conn, &mut queue, &qh, &mut state, &h));
        out.push(shot);
    }

    for handle in state.handles.drain(..) {
        handle.destroy();
    }
    if let Some(list) = state.toplevel_list.take() {
        list.stop();
        list.destroy();
    }
    if let Some(mgr) = state.source_manager.take() {
        mgr.destroy();
    }
    if let Some(mgr) = state.capture_manager.take() {
        mgr.destroy();
    }
    let _ = conn.flush();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shm_to_ppm_converts_xrgb_xbgr_and_flips_y_cleanly() {
        // 2x2 XRGB8888 (little-endian BGRA): row 0 = red, green; row 1 = blue, white
        let raw = vec![
            0, 0, 255, 255, 0, 255, 0, 255, // row 0
            255, 0, 0, 255, 255, 255, 255, 255, // row 1
        ];
        let ppm = shm_to_ppm(&raw, 2, 2, 8, ShmPixelFormat::Xrgb8888, false).expect("valid ppm");
        assert!(ppm.starts_with(b"P6\n2 2\n255\n"));
        assert_eq!(&ppm[11..], &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]);
        let pic = decode_ppm(&ppm).expect("decoded pixbuf");
        assert_eq!((pic.width(), pic.height()), (2, 2));

        let flipped = shm_to_ppm(&raw, 2, 2, 8, ShmPixelFormat::Xrgb8888, true).expect("flipped ppm");
        assert_eq!(&flipped[11..], &[0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 0]);

        let xbgr = vec![10, 20, 30, 255];
        let ppm_xbgr = shm_to_ppm(&xbgr, 1, 1, 4, ShmPixelFormat::Xbgr8888, false).expect("xbgr ppm");
        assert_eq!(&ppm_xbgr[11..], &[10, 20, 30]);
    }

    #[test]
    fn shm_to_ppm_rejects_zero_or_truncated_buffers() {
        assert_eq!(shm_to_ppm(&[], 0, 10, 0, ShmPixelFormat::Xrgb8888, false), None);
        assert_eq!(shm_to_ppm(&[0; 4], 2, 2, 8, ShmPixelFormat::Xrgb8888, false), None);
        assert_eq!(decode_ppm(&glib::Bytes::from_static(b"P5\n1 1\n255\nA")), None);
    }

    #[test]
    fn empty_stable_id_returns_none() {
        assert_eq!(capture_window(""), None);
        assert_eq!(capture_windows(&[]), Vec::<Option<glib::Bytes>>::new());
    }
}
