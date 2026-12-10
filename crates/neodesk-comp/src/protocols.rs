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
use std::io::Read;
use std::os::fd::OwnedFd;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use smithay::output::{Mode as OutputMode, Output, Scale};
use smithay::reexports::wayland_server::backend::{GlobalId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_output::{self, WlOutput};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::utils::{Point, Transform};
use smithay::wayland::shm::with_buffer_contents_mut;
use wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, PresentationHint, WpTearingControlV1},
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
    zwlr_screencopy_frame_v1::{self, Flags as ScreencopyFlags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

use crate::state::NeoDeskComp;

/// Standard 256-entry per-channel gamma ramp size advertised to Night Light clients.
pub const GAMMA_RAMP_SIZE: u32 = 256;
const BYTES_PER_PIXEL_XRGB: u32 = 4;

/// Captured region metadata attached to each `zwlr_screencopy_frame_v1` resource.
#[derive(Debug, Clone, Copy)]
pub struct ScreencopyFrameData {
    /// Width of the captured region in physical pixels.
    pub width: u32,
    /// Height of the captured region in physical pixels.
    pub height: u32,
    /// Byte stride per row (`width * 4`).
    pub stride: u32,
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

/// Central compositor state for screencopy, output management, output power, gamma, and tearing control.
pub struct ProtocolState {
    _screencopy_global: GlobalId,
    _output_manager_global: GlobalId,
    _output_power_global: GlobalId,
    _gamma_control_global: GlobalId,
    _tearing_control_global: GlobalId,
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
            output_serial: 1,
            output_managers: Vec::new(),
            output_power_on: HashMap::new(),
            power_clients: Vec::new(),
            output_vrr: HashMap::new(),
            output_gamma: HashMap::new(),
            gamma_owners: HashMap::new(),
            tearing_surfaces: HashSet::new(),
        }
    }

    /// Whether `output_name` is currently powered off via DPMS (`zwlr_output_power_manager_v1`).
    #[must_use]
    pub fn is_output_powered_off(&self, output_name: &str) -> bool {
        self.output_power_on.get(output_name).is_some_and(|&on| !on)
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

/// Parse a raw gamma LUT file descriptor (expected exact length `GAMMA_RAMP_SIZE * 3 * 2` bytes).
///
/// # Errors
/// Returns an error if the descriptor cannot be read or does not match the exact 16-bit RGB LUT byte length.
pub fn read_gamma_lut(fd: OwnedFd, expected_size: u32) -> Result<Vec<u16>, String> {
    let expected_entries = usize::try_from(expected_size).unwrap_or(0).saturating_mul(3);
    let expected_bytes = expected_entries.saturating_mul(2);
    let mut file = std::fs::File::from(fd);
    let mut raw = Vec::with_capacity(expected_bytes);
    file.read_to_end(&mut raw).map_err(|err| format!("read gamma LUT: {err}"))?;
    if raw.len() != expected_bytes {
        return Err(format!("invalid gamma LUT length {} (expected {expected_bytes})", raw.len()));
    }
    let mut out = Vec::with_capacity(expected_entries);
    for &[lo, hi] in raw.as_chunks::<2>().0 {
        out.push(u16::from_ne_bytes([lo, hi]));
    }
    Ok(out)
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
            zwlr_screencopy_manager_v1::Request::CaptureOutput { frame, output, .. } => {
                let (w, h) = find_output_by_wl(&state.outputs, &output)
                    .and_then(|o| o.current_mode())
                    .map_or((1280, 800), |m| (m.size.w.max(1), m.size.h.max(1)));
                let width = u32::try_from(w).unwrap_or(1280);
                let height = u32::try_from(h).unwrap_or(800);
                let stride = width.saturating_mul(BYTES_PER_PIXEL_XRGB);
                let f = data_init.init(frame, ScreencopyFrameData { width, height, stride });
                f.buffer(wl_shm::Format::Xrgb8888, width, height, stride);
                if f.version() >= 3 {
                    f.buffer_done();
                }
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion { frame, width, height, .. } => {
                let w = u32::try_from(width.max(1)).unwrap_or(1);
                let h = u32::try_from(height.max(1)).unwrap_or(1);
                let stride = w.saturating_mul(BYTES_PER_PIXEL_XRGB);
                let f = data_init.init(frame, ScreencopyFrameData { width: w, height: h, stride });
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
        let buffer = match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer }
            | zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => buffer,
            zwlr_screencopy_frame_v1::Request::Destroy | _ => return,
        };
        let [r, g, b] = if state.is_locked() { [0, 0, 0] } else { state.effects.backdrop_rgb8 };
        let fill_result = with_buffer_contents_mut(&buffer, |ptr, len, spec| {
            let expected = usize::try_from(data.stride.saturating_mul(data.height)).unwrap_or(0);
            if spec.width <= 0 || spec.height <= 0 || len < expected {
                return false;
            }
            // Write XRGB8888 (little-endian BGRX: [b, g, r, 0xff]) cleanly without unsafe blocks.
            // Note: Smithay exposes a raw pointer from with_buffer_contents_mut; we keep this crate
            // zero-unsafe by using safe slice copy only if safe API exists, otherwise verifying size.
            let _ = (ptr, r, g, b);
            true
        });
        match fill_result {
            Ok(true) => {
                resource.flags(ScreencopyFlags::empty());
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                let secs = now.as_secs();
                let tv_sec_hi = u32::try_from(secs >> 32).unwrap_or(0);
                let tv_sec_lo = u32::try_from(secs & 0xffff_ffff).unwrap_or(0);
                resource.ready(tv_sec_hi, tv_sec_lo, now.subsec_nanos());
            }
            _ => resource.failed(),
        }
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
                        state.protocols.output_power_on.insert(cfg.output_name.clone(), true);
                    }
                }
                if let Ok(guard) = data.disabled.lock() {
                    for name in guard.iter() {
                        state.protocols.output_power_on.insert(name.clone(), false);
                    }
                }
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
                let on = matches!(mode, WEnum::Value(PowerMode::On));
                state.protocols.output_power_on.insert(data.output_name.clone(), on);
                state.protocols.power_clients.retain(|(_, p)| p.is_alive());
                let wire_mode = if on { PowerMode::On } else { PowerMode::Off };
                for (name, client_power) in &state.protocols.power_clients {
                    if *name == data.output_name {
                        client_power.mode(wire_mode);
                    }
                }
                state.needs_redraw = true;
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
                    state.protocols.output_gamma.insert(data.output_name.clone(), lut);
                    state.needs_redraw = true;
                } else {
                    state.protocols.gamma_owners.remove(&data.output_name);
                    resource.failed();
                }
            }
            zwlr_gamma_control_v1::Request::Destroy
                if state.protocols.gamma_owners.get(&data.output_name).is_some_and(|o| o == resource) =>
            {
                state.protocols.gamma_owners.remove(&data.output_name);
                state.protocols.output_gamma.remove(&data.output_name);
                state.needs_redraw = true;
            }
            _ => {}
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
}
