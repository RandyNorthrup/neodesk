// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Daily-driver & gaming Wayland server protocols for `neodesk-comp`:
//!
//! - `zwlr_screencopy_manager_v1` (v3): screen capture for `grim`, NeoDesk Screenshots, and bar thumbnails
//! - `zwlr_output_manager_v1` (v4): runtime display layout, modes, scale, rotation, and VRR (`wlr-randr` / Settings)
//! - `zwlr_output_power_manager_v1` (v1): DPMS output power state & broadcast (`Sight` / idle blanking)
//! - `zwlr_gamma_control_manager_v1` (v1): per-output 256-entry RGB gamma LUT control (Night Light)
//! - `wp_tearing_control_manager_v1` (v1): fullscreen game tearing / async page-flip hint

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::input::{Axis, AxisSource, InputTime};
use smithay::input::pointer::AxisFrame;
use smithay::output::{Mode as OutputMode, Output, Scale};
use smithay::reexports::wayland_server::backend::{GlobalId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_output::{self, WlOutput};
use smithay::reexports::wayland_server::protocol::wl_pointer;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::compositor::{self, Cacheable};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::shm::with_buffer_contents;
use wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1::{self, ExtForeignToplevelImageCaptureSourceManagerV1},
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
};
use wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, PresentationHint, WpTearingControlV1},
};
use wayland_protocols::xdg::toplevel_icon::v1::server::{
    xdg_toplevel_icon_manager_v1::{self, XdgToplevelIconManagerV1},
    xdg_toplevel_icon_v1::{self, XdgToplevelIconV1},
};
use wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};
use wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode as PowerMode, ZwlrOutputPowerV1},
};
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};
use wayland_protocols_wlr::virtual_pointer::v1::server::{
    zwlr_virtual_pointer_manager_v1::{self, ZwlrVirtualPointerManagerV1},
    zwlr_virtual_pointer_v1::{self, ZwlrVirtualPointerV1},
};

use crate::screens_off::{Held, Step};
use crate::smooth_scroll::{Turn, UNITS_PER_DETENT};
use crate::state::NeoDeskComp;

/// Standard 256-entry per-channel gamma ramp size advertised to Night Light clients.
pub const GAMMA_RAMP_SIZE: u32 = 256;
const BYTES_PER_PIXEL_XRGB: u32 = 4;

/// Captured region metadata attached to each `zwlr_screencopy_frame_v1` resource.
#[derive(Debug, Clone)]
pub struct ScreencopyFrameData {
    /// Width of the captured region in physical pixels.
    pub width: u32,
    /// Height of the captured region in physical pixels.
    pub height: u32,
    /// Byte stride per row (`width * 4`).
    pub stride: u32,
    /// Connector whose frame is captured (`None` for an output the compositor does not drive).
    pub output_name: Option<String>,
    /// Physical-pixel `(x, y)` origin of the captured region inside the output (`(0, 0)` for a whole output).
    pub origin: (i32, i32),
    /// Whether the client asked for the pointer to be drawn into the frame.
    pub overlay_cursor: bool,
}

/// One queued `zwlr_screencopy_frame_v1` copy awaiting its offscreen render in the backend.
pub struct PendingScreencopy {
    /// Frame resource to complete with `ready` or `failed`.
    pub frame: ZwlrScreencopyFrameV1,
    /// Client `wl_shm` buffer to fill with XRGB8888 pixels.
    pub buffer: WlBuffer,
    /// Connector to draw.
    pub output_name: String,
    /// Capture width in physical pixels.
    pub width: u32,
    /// Capture height in physical pixels.
    pub height: u32,
    /// Physical-pixel origin of the region inside the output.
    pub origin: (i32, i32),
    /// Whether the client requested the pointer cursor drawn into the frame.
    pub overlay_cursor: bool,
    /// Whether `copy_with_damage` was used (expects a `damage` event before `ready`).
    pub with_damage: bool,
}

/// Output name bound to a `zwlr_output_power_v1` handle.
#[derive(Debug, Clone)]
pub struct OutputPowerData {
    /// Output connector name (e.g. `eDP-1`, `HEADLESS-1`).
    pub output_name: String,
}

/// Output name bound to a `zwlr_gamma_control_v1` handle.
#[derive(Debug, Clone)]
pub struct GammaControlData {
    /// Output connector name.
    pub output_name: String,
}

/// Surface object ID bound to a `wp_tearing_control_v1` handle.
#[derive(Debug, Clone)]
pub struct TearingControlData {
    /// Owning `wl_surface` object ID.
    pub surface_id: ObjectId,
}

/// Head identifier attached to a `zwlr_output_head_v1` resource.
#[derive(Debug, Clone)]
pub struct OutputHeadData {
    /// Output connector name.
    pub output_name: String,
}

/// Mode metadata attached to a `zwlr_output_mode_v1` resource.
#[derive(Debug, Clone, Copy)]
pub struct OutputModeData {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Refresh rate in mHz.
    pub refresh: i32,
}

/// Staged per-head configuration changes collected before `test` / `apply`.
#[derive(Debug, Clone)]
pub struct PendingHeadConfig {
    /// Target output connector name.
    pub output_name: String,
    /// New mode if changed.
    pub mode: Option<OutputMode>,
    /// New logical position if changed.
    pub position: Option<Point<i32, smithay::utils::Logical>>,
    /// New transform if changed.
    pub transform: Option<Transform>,
    /// New scale factor if changed.
    pub scale: Option<f64>,
    /// New adaptive sync (VRR) setting if changed.
    pub adaptive_sync: Option<bool>,
}

/// Staged configuration transaction attached to `zwlr_output_configuration_v1`.
#[derive(Debug, Default)]
pub struct OutputConfigData {
    /// Serial expected to match [`ProtocolState::output_serial`].
    pub serial: u32,
    /// Heads enabled in this configuration with optional property overrides.
    pub enabled: Mutex<Vec<PendingHeadConfig>>,
    /// Heads explicitly disabled in this configuration.
    pub disabled: Mutex<Vec<String>>,
}

/// Reference to a single staged head inside a `zwlr_output_configuration_v1`.
#[derive(Debug, Clone)]
pub struct OutputConfigHeadData {
    /// Parent configuration resource.
    pub config: ZwlrOutputConfigurationV1,
    /// Index into `OutputConfigData::enabled`.
    pub index: usize,
}

/// One queued `ext-image-copy-capture-v1` frame awaiting its offscreen render in the backend.
pub struct PendingCapture {
    /// Frame resource to complete with `ready` or `failed`.
    pub frame: ExtImageCopyCaptureFrameV1,
    /// Client `wl_shm` buffer to fill with XRGB8888 pixels.
    pub buffer: WlBuffer,
    /// Foreign-toplevel identifier of the window to draw.
    pub stable_id: String,
    /// Capture width in physical pixels.
    pub width: i32,
    /// Capture height in physical pixels.
    pub height: i32,
    /// Output scale the capture size was computed with.
    pub scale: f64,
}

/// User data for an `ext_image_capture_source_v1` created from a foreign toplevel.
pub struct CaptureSourceData {
    /// Foreign-toplevel identifier of the source window, if it is still known.
    pub stable_id: Option<String>,
}

/// User data for an `ext_image_copy_capture_session_v1`.
pub struct CaptureSessionData {
    /// Foreign-toplevel identifier of the captured window.
    pub stable_id: Option<String>,
    /// Capture width in physical pixels.
    pub width: u32,
    /// Capture height in physical pixels.
    pub height: u32,
    /// Output scale the capture size was computed with.
    pub scale: f64,
}

/// User data for an `ext_image_copy_capture_frame_v1`.
pub struct CaptureFrameData {
    /// Foreign-toplevel identifier of the captured window.
    pub stable_id: Option<String>,
    /// Capture width in physical pixels.
    pub width: u32,
    /// Capture height in physical pixels.
    pub height: u32,
    /// Output scale the capture size was computed with.
    pub scale: f64,
    /// Buffer attached by the client, waiting for `capture`.
    pub buffer: Option<WlBuffer>,
}

/// User data attached to an `xdg_toplevel_icon_v1` resource.
///
/// Replaces Smithay 0.7.0's built-in `XdgToplevelIconManager` to prevent a fatal compositor panic in
/// `wayland-backend 0.3.17` (`client_id_from_ptr(client).unwrap()` inside `post_error`) when a disconnecting
/// client's `wl_buffer` is destroyed before its `xdg_toplevel_icon_v1` during `wl_client_destroy`.
#[derive(Debug, Default)]
pub struct ToplevelIconData {
    immutable: AtomicBool,
    icon_name: Mutex<Option<String>>,
    buffers: Mutex<Vec<(WlBuffer, i32, i32)>>,
}

impl ToplevelIconData {
    fn freeze(&self) {
        self.immutable.store(true, Ordering::Release);
    }

    fn is_immutable(&self) -> bool {
        self.immutable.load(Ordering::Acquire)
    }
}

/// Double-buffered `xdg_toplevel_icon_v1` attachment stored on `wl_surface`.
#[derive(Debug, Clone, Default)]
pub struct ToplevelIconSurfaceState {
    /// Currently attached icon resource, if any.
    pub icon: Option<XdgToplevelIconV1>,
}

impl Cacheable for ToplevelIconSurfaceState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// Central compositor state for screencopy, output management, output power, gamma, tearing, and toplevel icons.
pub struct ProtocolState {
    _screencopy_global: GlobalId,
    _output_manager_global: GlobalId,
    _output_power_global: GlobalId,
    _gamma_control_global: GlobalId,
    _tearing_control_global: GlobalId,
    _toplevel_capture_source_global: GlobalId,
    _image_copy_capture_global: GlobalId,
    _virtual_pointer_global: GlobalId,
    _toplevel_icon_global: GlobalId,
    /// Capture frames queued for the backend's next render.
    pub pending_captures: Vec<PendingCapture>,
    /// Physical capture size and scale per live capture session, keyed by session resource.
    pub capture_session_sizes: HashMap<ObjectId, (u32, u32, f64)>,
    /// Buffers attached to capture frames, keyed by frame resource, consumed by `capture`.
    pub capture_frame_buffers: HashMap<ObjectId, WlBuffer>,
    /// Screencopy copies queued for the backend's next render.
    pub pending_screencopies: Vec<PendingScreencopy>,
    /// Monotonic configuration serial advertised by `zwlr_output_manager_v1`.
    pub output_serial: u32,
    /// Connected `zwlr_output_manager_v1` clients to notify on output hotplug/changes.
    output_managers: Vec<ZwlrOutputManagerV1>,
    /// Per-output DPMS power state (`true` = powered on, `false` = powered off / blanked).
    pub output_power_on: HashMap<String, bool>,
    /// Active `zwlr_output_power_v1` clients for live DPMS mode broadcast.
    power_clients: Vec<(String, ZwlrOutputPowerV1)>,
    /// Per-output active VRR / adaptive sync preference set via `zwlr_output_manager_v1`.
    pub output_vrr: HashMap<String, bool>,
    /// Per-output active Night Light gamma LUT (256 × 3 `u16` channels).
    pub output_gamma: HashMap<String, Vec<u16>>,
    /// Monotonic counter bumped whenever any output's Night Light gamma LUT is updated or cleared.
    pub gamma_generation: u64,
    /// Active exclusive `zwlr_gamma_control_v1` owner per output.
    gamma_owners: HashMap<String, ZwlrGammaControlV1>,
    /// Surfaces currently requesting `wp_tearing_control_v1::PresentationHint::Async`.
    tearing_surfaces: HashSet<ObjectId>,
}

impl ProtocolState {
    /// Register all five Wayland server globals on `display_handle`.
    #[must_use]
    pub fn register(display_handle: &DisplayHandle) -> Self {
        Self {
            _screencopy_global: display_handle.create_global::<NeoDeskComp, ZwlrScreencopyManagerV1, ()>(3, ()),
            _output_manager_global: display_handle.create_global::<NeoDeskComp, ZwlrOutputManagerV1, ()>(4, ()),
            _output_power_global: display_handle.create_global::<NeoDeskComp, ZwlrOutputPowerManagerV1, ()>(1, ()),
            _gamma_control_global: display_handle.create_global::<NeoDeskComp, ZwlrGammaControlManagerV1, ()>(1, ()),
            _tearing_control_global: display_handle.create_global::<NeoDeskComp, WpTearingControlManagerV1, ()>(1, ()),
            _toplevel_capture_source_global: display_handle
                .create_global::<NeoDeskComp, ExtForeignToplevelImageCaptureSourceManagerV1, ()>(1, ()),
            _image_copy_capture_global: display_handle
                .create_global::<NeoDeskComp, ExtImageCopyCaptureManagerV1, ()>(1, ()),
            _virtual_pointer_global: display_handle
                .create_global::<NeoDeskComp, ZwlrVirtualPointerManagerV1, ()>(2, ()),
            _toplevel_icon_global: display_handle.create_global::<NeoDeskComp, XdgToplevelIconManagerV1, ()>(1, ()),
            pending_captures: Vec::new(),
            capture_session_sizes: HashMap::new(),
            capture_frame_buffers: HashMap::new(),
            pending_screencopies: Vec::new(),
            output_serial: 1,
            output_managers: Vec::new(),
            output_power_on: HashMap::new(),
            power_clients: Vec::new(),
            output_vrr: HashMap::new(),
            output_gamma: HashMap::new(),
            gamma_generation: 0,
            gamma_owners: HashMap::new(),
            tearing_surfaces: HashSet::new(),
        }
    }

    /// Whether `output_name` is currently powered off via DPMS (`zwlr_output_power_manager_v1`).
    #[must_use]
    pub fn is_output_powered_off(&self, output_name: &str) -> bool {
        self.output_power_on.get(output_name).is_some_and(|&on| !on)
    }

    /// Turn `output_name` on or off, and tell every program that follows it.
    pub(crate) fn set_output_power(&mut self, output_name: &str, on: bool) {
        self.output_power_on.insert(output_name.to_owned(), on);
        self.power_clients.retain(|(_, client)| client.is_alive());
        let mode = if on { PowerMode::On } else { PowerMode::Off };
        for (_, client) in self.power_clients.iter().filter(|(name, _)| name == output_name) {
            client.mode(mode);
        }
    }

    /// Whether any live surface requested `wp_tearing_control_v1::PresentationHint::Async`.
    #[must_use]
    pub fn any_tearing_hint(&self) -> bool {
        !self.tearing_surfaces.is_empty()
    }

    /// Whether VRR / adaptive sync is explicitly enabled on `output_name`.
    #[must_use]
    pub fn vrr_for(&self, output_name: &str) -> bool {
        self.output_vrr.get(output_name).copied().unwrap_or(false)
    }

    /// Broadcast updated output-management serial after hotplug or display configuration changes.
    pub fn notify_outputs_changed(&mut self, outputs: &[Output]) {
        self.output_serial = self.output_serial.wrapping_add(1).max(1);
        self.output_managers.retain(Resource::is_alive);
        for mgr in &self.output_managers {
            mgr.done(self.output_serial);
        }
        for output in outputs {
            self.output_power_on.entry(output.name()).or_insert(true);
        }
    }

    /// Notify gamma-control clients when an output leaves the layout so the owner can re-acquire gamma if the output
    /// returns later.
    pub fn output_removed(&mut self, output_name: &str) {
        if let Some(owner) = self.gamma_owners.remove(output_name)
            && owner.is_alive()
        {
            owner.failed();
        }
        if self.output_gamma.remove(output_name).is_some() {
            self.gamma_generation = self.gamma_generation.wrapping_add(1).max(1);
        }
    }
}

/// Convert `wl_output::Transform` to Smithay's [`Transform`].
#[must_use]
pub fn wl_to_smithay_transform(t: wl_output::Transform) -> Transform {
    match t {
        wl_output::Transform::_90 => Transform::_90,
        wl_output::Transform::_180 => Transform::_180,
        wl_output::Transform::_270 => Transform::_270,
        wl_output::Transform::Flipped => Transform::Flipped,
        wl_output::Transform::Flipped90 => Transform::Flipped90,
        wl_output::Transform::Flipped180 => Transform::Flipped180,
        wl_output::Transform::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

/// Convert Smithay's [`Transform`] to `wl_output::Transform`.
#[must_use]
pub const fn smithay_to_wl_transform(t: Transform) -> wl_output::Transform {
    match t {
        Transform::Normal => wl_output::Transform::Normal,
        Transform::_90 => wl_output::Transform::_90,
        Transform::_180 => wl_output::Transform::_180,
        Transform::_270 => wl_output::Transform::_270,
        Transform::Flipped => wl_output::Transform::Flipped,
        Transform::Flipped90 => wl_output::Transform::Flipped90,
        Transform::Flipped180 => wl_output::Transform::Flipped180,
        Transform::Flipped270 => wl_output::Transform::Flipped270,
    }
}

/// Whether a Wayland client is unsandboxed (not wrapped by `wp_security_context_manager_v1`) and thus
/// permitted to bind privileged compositor protocols (`H1`).
fn is_unsandboxed_client(client: &Client) -> bool {
    client.get_data::<crate::state::ClientState>().is_none_or(|d| !d.is_sandboxed())
}

/// Parse a raw gamma LUT file descriptor (expected exact length `GAMMA_RAMP_SIZE * 3 * 2` bytes).
///
/// Validates that the descriptor refers to a regular file or `memfd` (rejecting pipes/sockets/char
/// devices that could block or grow unboundedly), rewinds to offset 0, and reads at most
/// `expected_bytes + 1` bytes (`H2`).
///
/// # Errors
/// Returns an error if the descriptor is not a regular file/memfd, cannot be sought/read, or does not
/// match the exact 16-bit RGB LUT byte length.
pub fn read_gamma_lut(fd: OwnedFd, expected_size: u32) -> Result<Vec<u16>, String> {
    let expected_entries = usize::try_from(expected_size).unwrap_or(0).saturating_mul(3);
    let expected_bytes = expected_entries.saturating_mul(2);
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata().map_err(|err| format!("stat gamma LUT fd: {err}"))?;
    if !meta.file_type().is_file() {
        return Err("gamma LUT fd must be a regular file or memfd".to_owned());
    }
    file.seek(SeekFrom::Start(0)).map_err(|err| format!("seek gamma LUT: {err}"))?;
    let max_read = u64::try_from(expected_bytes.saturating_add(1)).unwrap_or(u64::MAX);
    let mut raw = Vec::with_capacity(expected_bytes.min(1024 * 1024));
    file.take(max_read).read_to_end(&mut raw).map_err(|err| format!("read gamma LUT: {err}"))?;
    if raw.len() != expected_bytes {
        return Err(format!("invalid gamma LUT length {} (expected {expected_bytes})", raw.len()));
    }
    let mut out = Vec::with_capacity(expected_entries);
    for &[lo, hi] in raw.as_chunks::<2>().0 {
        out.push(u16::from_ne_bytes([lo, hi]));
    }
    Ok(out)
}

/// Resample a 3-channel packed `zwlr_gamma_control_v1` LUT (`[R..., G..., B...]`) into three
/// separate `target_len`-entry 16-bit ramps matching a DRM CRTC's native `gamma_length()`.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn resample_gamma_lut(lut: &[u16], target_len: usize) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    if target_len == 0 || lut.len() < 6 || !lut.len().is_multiple_of(3) {
        return identity_gamma_lut(target_len);
    }
    let src_len = lut.len() / 3;
    let resample_channel = |ch: &[u16]| -> Vec<u16> {
        if src_len == target_len {
            return ch.to_vec();
        }
        let denom = target_len.saturating_sub(1).max(1) as f64;
        let max_src = (src_len - 1) as f64;
        (0..target_len)
            .map(|i| {
                let pos = (i as f64) * max_src / denom;
                let lo = (pos.floor() as usize).min(src_len - 1);
                let hi = (lo + 1).min(src_len - 1);
                let frac = pos - (lo as f64);
                let val = f64::from(ch[lo]) * (1.0 - frac) + f64::from(ch[hi]) * frac;
                val.round().clamp(0.0, f64::from(u16::MAX)) as u16
            })
            .collect()
    };
    (
        resample_channel(&lut[0..src_len]),
        resample_channel(&lut[src_len..src_len * 2]),
        resample_channel(&lut[src_len * 2..src_len * 3]),
    )
}

/// Build an identity (linear neutral 6500 K) 16-bit RGB gamma ramp of `target_len` entries per channel.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn identity_gamma_lut(target_len: usize) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    if target_len == 0 {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let denom = target_len.saturating_sub(1).max(1) as f64;
    let ramp: Vec<u16> = (0..target_len)
        .map(|i| ((i as f64) * f64::from(u16::MAX) / denom).round().clamp(0.0, f64::from(u16::MAX)) as u16)
        .collect();
    (ramp.clone(), ramp.clone(), ramp)
}

/// Compute a gentle warm overlay RGBA (`[r, g, b, a]`) approximating a Night Light LUT for display-only
/// outputs (`DisplayLink` `evdi`, virtual CRTCs) whose DRM driver lacks hardware CRTC gamma LUT support.
/// Returns `None` when the LUT is effectively neutral/identity.
#[must_use]
pub fn gamma_fallback_tint_rgba(lut: &[u16]) -> Option<[f32; 4]> {
    if lut.len() < 6 || !lut.len().is_multiple_of(3) {
        return None;
    }
    let n = lut.len() / 3;
    let r_end = f32::from(lut[n - 1]) / f32::from(u16::MAX);
    let g_end = f32::from(lut[2 * n - 1]) / f32::from(u16::MAX);
    let b_end = f32::from(lut[3 * n - 1]) / f32::from(u16::MAX);
    let warmth = (r_end - b_end).clamp(0.0, 1.0);
    if warmth < 0.03 {
        return None;
    }
    let alpha = (warmth * 0.28).clamp(0.04, 0.24);
    let g_tint = (0.35 + 0.35 * g_end).clamp(0.35, 0.72);
    Some([1.0, g_tint, 0.0, alpha])
}

fn find_output_by_wl(outputs: &[Output], wl: &WlOutput) -> Option<Output> {
    outputs.iter().find(|o| o.owns(wl)).cloned()
}

fn send_output_head(manager: &ZwlrOutputManagerV1, output: &Output, vrr: bool, client: &Client, dh: &DisplayHandle) {
    let Ok(head) = client.create_resource::<ZwlrOutputHeadV1, _, NeoDeskComp>(
        dh,
        manager.version(),
        OutputHeadData { output_name: output.name() },
    ) else {
        return;
    };
    manager.head(&head);
    head.name(output.name());
    head.description(output.description());
    let phys = output.physical_properties().size;
    if phys.w > 0 && phys.h > 0 {
        head.physical_size(phys.w, phys.h);
    }
    let current = output.current_mode().unwrap_or(OutputMode { size: (1280, 800).into(), refresh: 60_000 });
    let mut current_mode_res = None;
    for mode in output.modes() {
        if let Ok(mode_res) = client.create_resource::<ZwlrOutputModeV1, _, NeoDeskComp>(
            dh,
            manager.version(),
            OutputModeData { width: mode.size.w, height: mode.size.h, refresh: mode.refresh },
        ) {
            head.mode(&mode_res);
            mode_res.size(mode.size.w, mode.size.h);
            mode_res.refresh(mode.refresh);
            if mode == current {
                mode_res.preferred();
                current_mode_res = Some(mode_res);
            }
        }
    }
    head.enabled(1);
    if let Some(m) = current_mode_res {
        head.current_mode(&m);
    }
    let loc = output.current_location();
    head.position(loc.x, loc.y);
    head.transform(smithay_to_wl_transform(output.current_transform()));
    head.scale(output.current_scale().fractional_scale());
    if head.version() >= 4 {
        head.adaptive_sync(if vrr { AdaptiveSyncState::Enabled } else { AdaptiveSyncState::Disabled });
    }
}

// 1. zwlr_screencopy_manager_v1 --------------------------------------------------------------------------------------

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput { frame, overlay_cursor, output } => {
                let found = find_output_by_wl(&state.outputs, &output);
                let (w, h) = found
                    .as_ref()
                    .and_then(Output::current_mode)
                    .map_or((1, 1), |m| (m.size.w.max(1), m.size.h.max(1)));
                let width = u32::try_from(w).unwrap_or(1);
                let height = u32::try_from(h).unwrap_or(1);
                let stride = width.saturating_mul(BYTES_PER_PIXEL_XRGB);
                let f = data_init.init(
                    frame,
                    ScreencopyFrameData {
                        width,
                        height,
                        stride,
                        output_name: found.map(|o| o.name()),
                        origin: (0, 0),
                        overlay_cursor: overlay_cursor != 0,
                    },
                );
                f.buffer(wl_shm::Format::Xrgb8888, width, height, stride);
                if f.version() >= 3 {
                    f.buffer_done();
                }
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => {
                // The region is in the output's logical coordinates, upright; the buffer is in the physical pixels of
                // the panel, which is turned when the monitor is.
                let found = find_output_by_wl(&state.outputs, &output);
                let scale = found.as_ref().map_or(1.0, |o| o.current_scale().fractional_scale());
                let transform = found.as_ref().map_or(Transform::Normal, Output::current_transform);
                let upright = found
                    .as_ref()
                    .and_then(crate::state::upright_output_size)
                    .map_or_else(|| (1, 1).into(), |size| Size::from((size.w.max(1), size.h.max(1))));
                #[allow(clippy::cast_possible_truncation)] // physical pixel coordinates fit in i32
                let to_px = |v: i32| (f64::from(v) * scale).round() as i32;
                let x1 = to_px(x).clamp(0, upright.w);
                let y1 = to_px(y).clamp(0, upright.h);
                let x2 = to_px(x.saturating_add(width)).clamp(0, upright.w);
                let y2 = to_px(y.saturating_add(height)).clamp(0, upright.h);
                let valid = found.is_some() && width > 0 && height > 0 && x2 > x1 && y2 > y1;
                let region = if valid {
                    let picked: Rectangle<i32, Physical> = Rectangle::new((x1, y1).into(), (x2 - x1, y2 - y1).into());
                    transform.invert().transform_rect_in(picked, &upright)
                } else {
                    Rectangle::from_size((1, 1).into())
                };
                let w = u32::try_from(region.size.w).unwrap_or(1);
                let h = u32::try_from(region.size.h).unwrap_or(1);
                let stride = w.saturating_mul(BYTES_PER_PIXEL_XRGB);
                let f = data_init.init(
                    frame,
                    ScreencopyFrameData {
                        width: w,
                        height: h,
                        stride,
                        output_name: if valid { found.map(|o| o.name()) } else { None },
                        origin: (region.loc.x, region.loc.y),
                        overlay_cursor: overlay_cursor != 0,
                    },
                );
                f.buffer(wl_shm::Format::Xrgb8888, w, h, stride);
                if f.version() >= 3 {
                    f.buffer_done();
                }
            }
            zwlr_screencopy_manager_v1::Request::Destroy | _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &ScreencopyFrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                queue_screencopy(state, resource, data, buffer, false);
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                queue_screencopy(state, resource, data, buffer, true);
            }
            zwlr_screencopy_frame_v1::Request::Destroy | _ => {}
        }
    }
}

fn queue_screencopy(
    state: &mut NeoDeskComp,
    resource: &ZwlrScreencopyFrameV1,
    data: &ScreencopyFrameData,
    buffer: WlBuffer,
    with_damage: bool,
) {
    let Some(output_name) = data.output_name.clone() else {
        resource.failed(); // not an output this compositor drives or empty region
        return;
    };
    // Filled by the backend after its next render of that output (real pixels, or `failed`).
    state.protocols.pending_screencopies.push(PendingScreencopy {
        frame: resource.clone(),
        buffer,
        output_name,
        width: data.width,
        height: data.height,
        origin: data.origin,
        overlay_cursor: data.overlay_cursor,
        with_damage,
    });
    state.needs_redraw = true;
}

// 1b. ext-image-copy-capture-v1 (window thumbnails) ------------------------------------------------------------------

impl GlobalDispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelImageCaptureSourceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: ext_foreign_toplevel_image_capture_source_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_foreign_toplevel_image_capture_source_manager_v1::Request::CreateSource { source, toplevel_handle } =
            request
        {
            let stable_id = ForeignToplevelHandle::from_resource(&toplevel_handle).map(|handle| handle.identifier());
            data_init.init(source, CaptureSourceData { stable_id });
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, CaptureSourceData> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ExtImageCaptureSourceV1,
        _request: ext_image_capture_source_v1::Request,
        _data: &CaptureSourceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<ExtImageCopyCaptureManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_manager_v1::Request::CreateSession { session, source, .. } => {
                let stable_id = source.data::<CaptureSourceData>().and_then(|data| data.stable_id.clone());
                let found = stable_id.as_ref().and_then(|id| {
                    state.windows.iter().find(|window| &window.stable_id == id).map(|window| {
                        let scale = state
                            .space
                            .outputs_for_element(&window.window)
                            .first()
                            .map(|output| output.current_scale().fractional_scale())
                            .or_else(|| {
                                // Parked/hidden workspace windows are unmapped from `space`; use the
                                // sharpest active output scale so their thumbnails stay crisp on HiDPI panels.
                                state
                                    .outputs
                                    .iter()
                                    .map(|o| o.current_scale().fractional_scale())
                                    .fold(None, |acc: Option<f64>, s| Some(acc.map_or(s, |a| a.max(s))))
                            })
                            .unwrap_or(1.0);
                        let geo = window.window.geometry();
                        (geo.size.w, geo.size.h, scale)
                    })
                });
                let session_res = data_init.init(
                    session,
                    CaptureSessionData { stable_id: stable_id.clone(), width: 0, height: 0, scale: 1.0 },
                );
                match found {
                    Some((logical_w, logical_h, scale)) if logical_w > 0 && logical_h > 0 => {
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // physical sizes fit
                        let width = (f64::from(logical_w) * scale).round() as u32;
                        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // physical sizes fit
                        let height = (f64::from(logical_h) * scale).round() as u32;
                        session_res.buffer_size(width.max(1), height.max(1));
                        session_res.shm_format(wl_shm::Format::Xrgb8888);
                        session_res.done();
                        state
                            .protocols
                            .capture_session_sizes
                            .insert(session_res.id(), (width.max(1), height.max(1), scale));
                    }
                    _ => session_res.stopped(),
                }
            }
            ext_image_copy_capture_manager_v1::Request::CreatePointerCursorSession { session, .. } => {
                // Cursor capture is not offered; any capture session asked for through it is stopped.
                data_init.init(session, ());
            }
            ext_image_copy_capture_manager_v1::Request::Destroy | _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_cursor_session_v1::Request::GetCaptureSession { session } = request {
            let res = data_init.init(session, CaptureSessionData { stable_id: None, width: 0, height: 0, scale: 1.0 });
            res.stopped();
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, CaptureSessionData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        data: &CaptureSessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                let (width, height, scale) = state
                    .protocols
                    .capture_session_sizes
                    .get(&resource.id())
                    .copied()
                    .unwrap_or((data.width, data.height, data.scale));
                data_init.init(
                    frame,
                    CaptureFrameData { stable_id: data.stable_id.clone(), width, height, scale, buffer: None },
                );
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {
                state.protocols.capture_session_sizes.remove(&resource.id());
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ExtImageCopyCaptureSessionV1,
        _data: &CaptureSessionData,
    ) {
        state.protocols.capture_session_sizes.remove(&resource.id());
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, CaptureFrameData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &CaptureFrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                // Frame data cannot be mutated after init, so the buffer rides on the pending queue at capture.
                state.protocols.capture_frame_buffers.insert(resource.id(), buffer);
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                let Some(stable_id) = data.stable_id.clone() else {
                    resource.failed(FailureReason::Unknown);
                    return;
                };
                let Some(buffer) = state.protocols.capture_frame_buffers.remove(&resource.id()) else {
                    resource.failed(FailureReason::Unknown);
                    return;
                };
                let (width, height) = (data.width.cast_signed(), data.height.cast_signed());
                if width <= 0 || height <= 0 {
                    resource.failed(FailureReason::Unknown);
                    return;
                }
                state.protocols.pending_captures.push(PendingCapture {
                    frame: resource.clone(),
                    buffer,
                    stable_id,
                    width,
                    height,
                    scale: data.scale,
                });
                state.needs_redraw = true;
            }
            ext_image_copy_capture_frame_v1::Request::Destroy => {
                state.protocols.capture_frame_buffers.remove(&resource.id());
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ExtImageCopyCaptureFrameV1,
        _data: &CaptureFrameData,
    ) {
        state.protocols.capture_frame_buffers.remove(&resource.id());
    }
}

// 2. zwlr_output_manager_v1 ------------------------------------------------------------------------------------------

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for NeoDeskComp {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        for output in &state.outputs {
            let vrr = state.protocols.vrr_for(&output.name());
            send_output_head(&mgr, output, vrr, client, dh);
        }
        mgr.done(state.protocols.output_serial);
        state.protocols.output_managers.push(mgr);
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                let _ = data_init.init(id, OutputConfigData { serial, ..OutputConfigData::default() });
            }
            zwlr_output_manager_v1::Request::Stop => {
                state.protocols.output_managers.retain(|m| m != resource);
                resource.finished();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, OutputHeadData> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _data: &OutputHeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, OutputModeData> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _data: &OutputModeData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, OutputConfigData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &OutputConfigData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let output_name = head.data::<OutputHeadData>().map_or_default(|d| d.output_name.clone());
                let index = if let Ok(mut guard) = data.enabled.lock() {
                    let idx = guard.len();
                    guard.push(PendingHeadConfig {
                        output_name,
                        mode: None,
                        position: None,
                        transform: None,
                        scale: None,
                        adaptive_sync: None,
                    });
                    idx
                } else {
                    0
                };
                let _ = data_init.init(id, OutputConfigHeadData { config: resource.clone(), index });
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                if let Some(d) = head.data::<OutputHeadData>()
                    && let Ok(mut guard) = data.disabled.lock()
                {
                    guard.push(d.output_name.clone());
                }
            }
            zwlr_output_configuration_v1::Request::Test => {
                if data.serial == state.protocols.output_serial {
                    resource.succeeded();
                } else {
                    resource.cancelled();
                }
            }
            zwlr_output_configuration_v1::Request::Apply => {
                if data.serial != state.protocols.output_serial {
                    resource.cancelled();
                    return;
                }
                if let Ok(guard) = data.enabled.lock() {
                    for cfg in guard.iter() {
                        if let Some(out) = state.outputs.iter().find(|o| o.name() == cfg.output_name) {
                            let scale = cfg.scale.map(Scale::Fractional);
                            out.change_current_state(cfg.mode, cfg.transform, scale, cfg.position);
                        }
                        if let Some(vrr) = cfg.adaptive_sync {
                            state.protocols.output_vrr.insert(cfg.output_name.clone(), vrr);
                        }
                        state.set_screen_power(&cfg.output_name, true);
                    }
                }
                if let Ok(guard) = data.disabled.lock() {
                    for name in guard.iter() {
                        state.set_screen_power(name, false);
                    }
                }
                state.arrange_layers();
                state.relayout_workspace();
                state.needs_redraw = true;
                resource.succeeded();
            }
            zwlr_output_configuration_v1::Request::Destroy | _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, OutputConfigHeadData> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &OutputConfigHeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let Some(cfg_data) = data.config.data::<OutputConfigData>() else { return };
        let Ok(mut guard) = cfg_data.enabled.lock() else { return };
        let Some(entry) = guard.get_mut(data.index) else { return };
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                if let Some(md) = mode.data::<OutputModeData>() {
                    entry.mode = Some(OutputMode { size: (md.width, md.height).into(), refresh: md.refresh });
                }
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode { width, height, refresh } => {
                let r = if refresh > 0 { refresh } else { 60_000 };
                entry.mode = Some(OutputMode { size: (width.max(1), height.max(1)).into(), refresh: r });
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                entry.position = Some(Point::from((x, y)));
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform: WEnum::Value(t) } => {
                entry.transform = Some(wl_to_smithay_transform(t));
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => {
                if scale > 0.0 {
                    entry.scale = Some(scale);
                }
            }
            zwlr_output_configuration_head_v1::Request::SetAdaptiveSync { state: WEnum::Value(s) } => {
                entry.adaptive_sync = Some(matches!(s, AdaptiveSyncState::Enabled));
            }
            _ => {}
        }
    }
}

// 3. zwlr_output_power_manager_v1 ------------------------------------------------------------------------------------

impl GlobalDispatch<ZwlrOutputPowerManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request {
            let output_name = find_output_by_wl(&state.outputs, &output).map_or_default(|o| o.name());
            let power = data_init.init(id, OutputPowerData { output_name: output_name.clone() });
            if output_name.is_empty() {
                power.failed();
                return;
            }
            let on = !state.protocols.is_output_powered_off(&output_name);
            power.mode(if on { PowerMode::On } else { PowerMode::Off });
            state.protocols.power_clients.push((output_name, power));
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, OutputPowerData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        data: &OutputPowerData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_power_v1::Request::SetMode { mode } => {
                state.set_screen_power(&data.output_name, matches!(mode, WEnum::Value(PowerMode::On)));
            }
            zwlr_output_power_v1::Request::Destroy => {
                state.protocols.power_clients.retain(|(_, p)| p != resource);
            }
            _ => {}
        }
    }
}

// 4. zwlr_gamma_control_manager_v1 -----------------------------------------------------------------------------------

impl GlobalDispatch<ZwlrGammaControlManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request {
            let output_name = find_output_by_wl(&state.outputs, &output).map_or_default(|o| o.name());
            let ctrl = data_init.init(id, GammaControlData { output_name: output_name.clone() });
            if output_name.is_empty() {
                ctrl.failed();
                return;
            }
            state.protocols.gamma_owners.retain(|_, owner| owner.is_alive());
            if state.protocols.gamma_owners.contains_key(&output_name) {
                ctrl.failed();
                return;
            }
            ctrl.gamma_size(GAMMA_RAMP_SIZE);
            state.protocols.gamma_owners.insert(output_name, ctrl);
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, GammaControlData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        data: &GammaControlData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                if let Ok(lut) = read_gamma_lut(fd, GAMMA_RAMP_SIZE) {
                    let n = GAMMA_RAMP_SIZE as usize;
                    let (r_max, g_max, b_max) = (lut[n - 1], lut[2 * n - 1], lut[3 * n - 1]);
                    crate::log_line(&format!(
                        "gamma LUT applied for {} (peaks R={r_max}, G={g_max}, B={b_max})",
                        data.output_name
                    ));
                    state.protocols.output_gamma.insert(data.output_name.clone(), lut);
                    state.protocols.gamma_generation = state.protocols.gamma_generation.wrapping_add(1).max(1);
                    state.needs_redraw = true;
                } else {
                    crate::log_line(&format!("gamma LUT read failed for {}", data.output_name));
                    state.protocols.gamma_owners.remove(&data.output_name);
                    resource.failed();
                }
            }
            zwlr_gamma_control_v1::Request::Destroy
                if state.protocols.gamma_owners.get(&data.output_name).is_some_and(|o| o == resource) =>
            {
                crate::log_line(&format!("gamma LUT cleared for {}", data.output_name));
                state.protocols.gamma_owners.remove(&data.output_name);
                state.protocols.output_gamma.remove(&data.output_name);
                state.protocols.gamma_generation = state.protocols.gamma_generation.wrapping_add(1).max(1);
                state.needs_redraw = true;
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &ZwlrGammaControlV1,
        data: &GammaControlData,
    ) {
        if state.protocols.gamma_owners.get(&data.output_name).is_some_and(|o| o == resource) {
            state.protocols.gamma_owners.remove(&data.output_name);
            state.protocols.output_gamma.remove(&data.output_name);
            state.protocols.gamma_generation = state.protocols.gamma_generation.wrapping_add(1).max(1);
            state.needs_redraw = true;
        }
    }
}

// 5. wp_tearing_control_manager_v1 -----------------------------------------------------------------------------------

impl GlobalDispatch<WpTearingControlManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, ()> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } = request {
            let _ = data_init.init(id, TearingControlData { surface_id: surface.id() });
        }
    }
}

impl Dispatch<WpTearingControlV1, TearingControlData> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        data: &TearingControlData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wp_tearing_control_v1::Request::SetPresentationHint { hint } => match hint {
                WEnum::Value(PresentationHint::Async) => {
                    state.protocols.tearing_surfaces.insert(data.surface_id.clone());
                }
                _ => {
                    state.protocols.tearing_surfaces.remove(&data.surface_id);
                }
            },
            wp_tearing_control_v1::Request::Destroy => {
                state.protocols.tearing_surfaces.remove(&data.surface_id);
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: smithay::reexports::wayland_server::backend::ClientId,
        _resource: &WpTearingControlV1,
        data: &TearingControlData,
    ) {
        state.protocols.tearing_surfaces.remove(&data.surface_id);
    }
}

// 6. zwlr_virtual_pointer_manager_v1 ---------------------------------------------------------------------------------

impl GlobalDispatch<ZwlrVirtualPointerManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrVirtualPointerManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_unsandboxed_client(&client)
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrVirtualPointerManagerV1,
        request: zwlr_virtual_pointer_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointer { id, .. }
            | zwlr_virtual_pointer_manager_v1::Request::CreateVirtualPointerWithOutput { id, .. } => {
                let _ = data_init.init(id, VirtualPointerData::default());
            }
            _ => {}
        }
    }
}

/// What a program said about scrolling with its virtual pointer since the last `frame`.
#[derive(Debug, Default)]
pub struct VirtualPointerData {
    scroll: Mutex<VirtualScroll>,
}

impl VirtualPointerData {
    fn scroll(&self) -> std::sync::MutexGuard<'_, VirtualScroll> {
        self.scroll.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Debug, Default)]
struct VirtualScroll {
    source: Option<AxisSource>,
    time: Option<InputTime>,
    x: VirtualAxis,
    y: VirtualAxis,
}

#[derive(Debug, Default)]
struct VirtualAxis {
    px: f64,
    clicks: i32,
    stopped: bool,
}

impl VirtualScroll {
    fn axis(&mut self, axis: WEnum<wl_pointer::Axis>) -> &mut VirtualAxis {
        match axis {
            WEnum::Value(wl_pointer::Axis::HorizontalScroll) => &mut self.x,
            _ => &mut self.y,
        }
    }

    /// Send it to the program under the pointer. A wheel glides like a real one. A finger, or anything else that
    /// moves without clicks, has done that already and tells when it stops.
    fn send(self, state: &mut NeoDeskComp) {
        let Some(time) = self.time else { return };
        let mut frame = AxisFrame::new(time);
        if let Some(source @ (AxisSource::Finger | AxisSource::Continuous)) = self.source {
            frame = frame.source(source);
            for (axis, said) in [(Axis::Horizontal, &self.x), (Axis::Vertical, &self.y)] {
                if said.px != 0.0 {
                    frame = frame.value(axis, said.px);
                }
                if said.stopped {
                    frame = frame.stop(axis);
                }
            }
        } else {
            let turn = |said: &VirtualAxis| Turn::new(said.px, f64::from(said.clicks) * UNITS_PER_DETENT);
            let (x, y) = (turn(&self.x), turn(&self.y));
            if x.is_zero() && y.is_zero() {
                return;
            }
            if state.input_prefs.smooth_scroll {
                crate::backend::enqueue_smooth_wheel(state, x, y, time);
                return;
            }
            frame = frame.source(AxisSource::Wheel);
            for (axis, turn) in [(Axis::Horizontal, x), (Axis::Vertical, y)] {
                if !turn.is_zero() {
                    #[allow(clippy::cast_possible_truncation)] // some clicks, far from the limits
                    let units = turn.units.round() as i32;
                    frame = frame.value(axis, turn.px).v120(axis, units);
                }
            }
        }
        if let Some(pointer) = state.seat.get_pointer() {
            pointer.axis(state, frame);
        }
    }
}

impl Dispatch<ZwlrVirtualPointerV1, VirtualPointerData> for NeoDeskComp {
    #[allow(clippy::too_many_lines)] // single match over all virtual pointer request kinds
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrVirtualPointerV1,
        request: zwlr_virtual_pointer_v1::Request,
        data: &VirtualPointerData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use smithay::backend::input::ButtonState;
        use smithay::input::pointer::{ButtonEvent, MotionEvent};
        use smithay::utils::{Rectangle, SERIAL_COUNTER};

        match &request {
            zwlr_virtual_pointer_v1::Request::Button { button, state: step, .. } => {
                let pressed = matches!(step, WEnum::Value(wl_pointer::ButtonState::Pressed));
                let step = if pressed { Step::Begins } else { Step::Ends };
                if state.only_wakes_with(Held::Button(*button), step) {
                    return;
                }
            }
            zwlr_virtual_pointer_v1::Request::Motion { .. }
            | zwlr_virtual_pointer_v1::Request::MotionAbsolute { .. }
            | zwlr_virtual_pointer_v1::Request::Axis { .. }
            | zwlr_virtual_pointer_v1::Request::AxisDiscrete { .. } => state.notify_user_activity(),
            _ => {}
        }
        match request {
            zwlr_virtual_pointer_v1::Request::Motion { time, dx, dy } => {
                let time = InputTime::from_millis(time);
                let prev_output = state.output_at_point(state.pointer_location);
                let pos = crate::backend::clamp_pointer(state, state.pointer_location + Point::from((dx, dy)));
                state.pointer_location = pos;
                if state.output_at_point(pos) != prev_output {
                    state.sync_cursor_surface_output();
                }
                if state.active_grab.is_some() {
                    state.update_window_grab();
                    return;
                }
                state.update_border_hover_cursor();
                let serial = SERIAL_COUNTER.next_serial();
                let under = crate::backend::surface_under(state, pos);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                }
                state.needs_redraw = true;
            }
            zwlr_virtual_pointer_v1::Request::MotionAbsolute { time, x, y, x_extent, y_extent } => {
                let time = InputTime::from_millis(time);
                let geo = state
                    .outputs
                    .first()
                    .and_then(|o| state.space.output_geometry(o))
                    .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
                let nx = if x_extent > 0 { f64::from(x) * f64::from(geo.size.w) / f64::from(x_extent) } else { 0.0 };
                let ny = if y_extent > 0 { f64::from(y) * f64::from(geo.size.h) / f64::from(y_extent) } else { 0.0 };
                let prev_output = state.output_at_point(state.pointer_location);
                let pos = crate::backend::clamp_pointer(
                    state,
                    Point::from((f64::from(geo.loc.x) + nx, f64::from(geo.loc.y) + ny)),
                );
                state.pointer_location = pos;
                if state.output_at_point(pos) != prev_output {
                    state.sync_cursor_surface_output();
                }
                if state.active_grab.is_some() {
                    state.update_window_grab();
                    return;
                }
                state.update_border_hover_cursor();
                let serial = SERIAL_COUNTER.next_serial();
                let under = crate::backend::surface_under(state, pos);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                }
                state.needs_redraw = true;
            }
            zwlr_virtual_pointer_v1::Request::Button { time, button, state: btn_state } => {
                let time = InputTime::from_millis(time);
                let bstate = match btn_state {
                    WEnum::Value(wl_pointer::ButtonState::Pressed) => ButtonState::Pressed,
                    _ => ButtonState::Released,
                };
                let serial = SERIAL_COUNTER.next_serial();
                if bstate == ButtonState::Released
                    && state.active_grab.as_ref().is_some_and(|g| g.button.is_none_or(|b| b == button))
                {
                    state.end_window_grab();
                    return;
                }
                if bstate == ButtonState::Pressed {
                    let pos = state.pointer_location;
                    if state.try_begin_pointer_grab(button) {
                        return;
                    }
                    crate::handlers::focus_at(state, pos);
                    let under = crate::backend::surface_under(state, pos);
                    if let Some(pointer) = state.seat.get_pointer() {
                        pointer.motion(state, under, &MotionEvent { location: pos, serial, time });
                    }
                }
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.button(state, &ButtonEvent { button, state: bstate, serial, time });
                }
                state.needs_redraw = true;
            }
            zwlr_virtual_pointer_v1::Request::AxisSource { axis_source } => {
                data.scroll().source = match axis_source {
                    WEnum::Value(wl_pointer::AxisSource::Finger) => Some(AxisSource::Finger),
                    WEnum::Value(wl_pointer::AxisSource::Continuous) => Some(AxisSource::Continuous),
                    _ => Some(AxisSource::Wheel),
                };
            }
            zwlr_virtual_pointer_v1::Request::Axis { time, axis, value } => {
                let mut scroll = data.scroll();
                scroll.time = Some(InputTime::from_millis(time));
                scroll.axis(axis).px += value;
            }
            zwlr_virtual_pointer_v1::Request::AxisDiscrete { time, axis, value, discrete } => {
                let mut scroll = data.scroll();
                scroll.time = Some(InputTime::from_millis(time));
                let axis = scroll.axis(axis);
                axis.px += value;
                axis.clicks = axis.clicks.saturating_add(discrete);
            }
            zwlr_virtual_pointer_v1::Request::AxisStop { time, axis } => {
                let mut scroll = data.scroll();
                scroll.time = Some(InputTime::from_millis(time));
                scroll.axis(axis).stopped = true;
            }
            zwlr_virtual_pointer_v1::Request::Frame => {
                let scroll = std::mem::take(&mut *data.scroll());
                scroll.send(state);
                if let Some(pointer) = state.seat.get_pointer() {
                    pointer.frame(state);
                }
            }
            _ => {}
        }
    }
}

// 7. xdg_toplevel_icon_v1 (disconnect-safe) --------------------------------------------------------------------------

const TOPLEVEL_ICON_SIZES: [i32; 6] = [16, 24, 32, 48, 64, 128];

impl GlobalDispatch<XdgToplevelIconManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<XdgToplevelIconManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        for size in TOPLEVEL_ICON_SIZES {
            manager.icon_size(size);
        }
        manager.done();
    }
}

impl Dispatch<XdgToplevelIconManagerV1, ()> for NeoDeskComp {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &XdgToplevelIconManagerV1,
        request: xdg_toplevel_icon_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_toplevel_icon_manager_v1::Request::CreateIcon { id } => {
                data_init.init(id, ToplevelIconData::default());
            }
            xdg_toplevel_icon_manager_v1::Request::SetIcon { toplevel, icon } => {
                let Some(wl_surface) = state
                    .xdg_shell_state
                    .toplevel_surfaces()
                    .iter()
                    .find(|t| t.xdg_toplevel() == &toplevel)
                    .map(|t| t.wl_surface().clone())
                else {
                    return;
                };
                compositor::with_states(&wl_surface, |states| {
                    let mut cached = states.cached_state.get::<ToplevelIconSurfaceState>();
                    let pending = cached.pending();
                    match icon {
                        Some(icon_res) => {
                            if let Some(icon_data) = icon_res.data::<ToplevelIconData>() {
                                icon_data.freeze();
                            }
                            pending.icon = Some(icon_res);
                        }
                        None => {
                            pending.icon = None;
                        }
                    }
                });
            }
            xdg_toplevel_icon_manager_v1::Request::Destroy | _ => {}
        }
    }
}

impl Dispatch<XdgToplevelIconV1, ToplevelIconData> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        icon: &XdgToplevelIconV1,
        request: xdg_toplevel_icon_v1::Request,
        data: &ToplevelIconData,
        dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_toplevel_icon_v1::Request::SetName { icon_name } => {
                if data.is_immutable() {
                    if icon.client().is_some() {
                        dh.post_error(
                            icon,
                            xdg_toplevel_icon_v1::Error::Immutable as u32,
                            "Request made after the icon has been assigned to a toplevel via 'set_icon'".to_owned(),
                        );
                    }
                    return;
                }
                if let Ok(mut name) = data.icon_name.lock() {
                    *name = Some(icon_name);
                }
            }
            xdg_toplevel_icon_v1::Request::AddBuffer { buffer, scale } => {
                if data.is_immutable() {
                    if icon.client().is_some() {
                        dh.post_error(
                            icon,
                            xdg_toplevel_icon_v1::Error::Immutable as u32,
                            "Request made after the icon has been assigned to a toplevel via 'set_icon'".to_owned(),
                        );
                    }
                    return;
                }
                let Ok((width, height)) = with_buffer_contents(&buffer, |_, _, spec| (spec.width, spec.height)) else {
                    if icon.client().is_some() {
                        dh.post_error(
                            icon,
                            xdg_toplevel_icon_v1::Error::InvalidBuffer as u32,
                            "The wl_buffer must be backed by wl_shm".to_owned(),
                        );
                    }
                    return;
                };
                if width != height || width <= 0 {
                    if icon.client().is_some() {
                        dh.post_error(
                            icon,
                            xdg_toplevel_icon_v1::Error::InvalidBuffer as u32,
                            "The wl_buffer must be a non-empty square".to_owned(),
                        );
                    }
                    return;
                }

                // Store the validated (buffer, side, scale) entry without attaching a `post_error`
                // destruction hook on `wl_buffer` (which panics `wayland-backend 0.3.17` during
                // `wl_client_destroy` when `wl_buffer` hashes before `xdg_toplevel_icon_v1`).
                if let Ok(mut list) = data.buffers.lock() {
                    if let Some((existing_buf, _, _)) = list
                        .iter_mut()
                        .find(|(_, existing_side, existing_scale)| *existing_side == width && *existing_scale == scale)
                    {
                        *existing_buf = buffer;
                    } else {
                        list.push((buffer, width, scale));
                    }
                }
            }
            xdg_toplevel_icon_v1::Request::Destroy | _ => {}
        }
    }
}

/// The rows of a GPU read-back in top-down order (top row first, as `wl_shm` clients expect).
///
/// `flipped` is what Smithay's `TextureMapping::flipped()` reported: `true` means the rows are already top-down
/// (flipped against GL's lower-left origin), `false` means GL order, bottom row first. Rows past the end of
/// `bytes` are left out, so a short read-back yields fewer rows (callers check the length first).
#[must_use]
pub fn rows_top_down(bytes: &[u8], row_bytes: usize, rows: usize, flipped: bool) -> Vec<&[u8]> {
    let mut ordered: Vec<&[u8]> = bytes.chunks_exact(row_bytes.max(1)).take(rows).collect();
    if !flipped {
        ordered.reverse();
    }
    ordered
}

#[cfg(test)]
mod tests {
    use std::io::{Seek, Write};
    use std::os::fd::OwnedFd;

    use super::*;

    #[test]
    fn transform_conversions_round_trip_every_orientation() {
        for wl in [
            wl_output::Transform::Normal,
            wl_output::Transform::_90,
            wl_output::Transform::_180,
            wl_output::Transform::_270,
            wl_output::Transform::Flipped,
            wl_output::Transform::Flipped90,
            wl_output::Transform::Flipped180,
            wl_output::Transform::Flipped270,
        ] {
            assert_eq!(smithay_to_wl_transform(wl_to_smithay_transform(wl)), wl);
        }
    }

    #[test]
    fn read_gamma_lut_validates_exact_length() {
        let mut good = tempfile::tempfile().expect("tempfile");
        let bytes = vec![0x80_u8; usize::try_from(GAMMA_RAMP_SIZE).expect("size") * 3 * 2];
        good.write_all(&bytes).expect("write");
        let reopened = good.try_clone().expect("clone");
        let mut seekable = reopened;
        seekable.rewind().expect("rewind");
        let lut = read_gamma_lut(OwnedFd::from(seekable), GAMMA_RAMP_SIZE).expect("valid LUT");
        assert_eq!(lut.len(), usize::try_from(GAMMA_RAMP_SIZE).expect("size") * 3);

        let mut short = tempfile::tempfile().expect("tempfile");
        short.write_all(&[1, 2, 3, 4]).expect("write");
        short.rewind().expect("rewind");
        assert!(read_gamma_lut(OwnedFd::from(short), GAMMA_RAMP_SIZE).is_err());
    }

    #[test]
    fn gpu_readback_rows_come_out_top_down() {
        const RED: [u8; 4] = [255, 0, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        const SIDE: i32 = 8;
        let mut renderer = crate::gpu_test::renderer();
        let size = (SIDE, SIDE).into();
        let src = crate::gpu_test::upload(&mut renderer, SIDE, SIDE, |_, y| if y < SIDE / 2 { RED } else { BLUE });
        let mut drawn = crate::gpu_test::draw_into(&mut renderer, &src, size, size, None, &[]);
        let rows = crate::gpu_test::read_top_down(&mut renderer, &mut drawn, size);
        assert_eq!(crate::gpu_test::pixel(&rows, SIDE, 0, 0), RED, "the client's top row reads back first");
        assert_eq!(crate::gpu_test::pixel(&rows, SIDE, 0, SIDE - 1), BLUE, "the client's bottom row reads back last");
    }
}
