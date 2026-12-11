// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Bare-metal multi-GPU DRM/KMS + GBM + EGL + `libinput` + `libseat` + `udev` backend for `neodesk-comp`.
//!
//! Runs directly on a Linux virtual terminal (launched from `neodesk-greeter` / TTY without root via
//! `systemd-logind` or `seatd`), providing:
//! - Multi-GPU `GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>` with `ContextPriority::High`
//!   and automatic `zwp-linux-dmabuf-v1` advertisement for zero-copy GTK 4 / Vulkan / video buffers.
//! - Atomic KMS modesetting and zero-copy Direct Scanout via Smithay's [`DrmOutputManager`].
//! - Dynamic monitor hotplug (`UdevBackend`) with preferred-mode selection and left-to-right layout.
//! - Hardware input via `libinput` (`LibinputInputBackend`) with `Ctrl+Alt+F1..F12` VT switching and
//!   seat pause/resume handling (`SessionEvent::PauseSession` / `SessionEvent::ActivateSession`).
//! - Atomic lock-screen isolation: when `NeoDeskComp::is_locked()` is true, normal desktop windows
//!   are never submitted to KMS planes — only `ext-session-lock-v1` lock surfaces or solid black.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;

use neodesk_core::shortcuts::Modifiers;
use smithay::backend::allocator::Fourcc;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::drm::compositor::FrameFlags;
use smithay::backend::drm::exporter::gbm::GbmFramebufferExporter;
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode};
use smithay::backend::egl::context::ContextPriority;
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement};
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::multigpu::gbm::GbmGlesBackend;
use smithay::backend::renderer::multigpu::{GpuManager, MultiRenderer};
use smithay::backend::renderer::{Color32F, ImportAll, ImportDma, ImportMem};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{self, UdevBackend, UdevEvent};
use smithay::desktop::layer_map_for_output;
use smithay::desktop::space::space_render_elements;
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::drm::control::connector::{Interface, State as ConnectorState};
use smithay::reexports::drm::control::{Device as ControlDevice, Mode as DrmMode, ModeTypeFlags, crtc};
use smithay::reexports::input::Libinput;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_server::Display;
use smithay::utils::{DeviceFd, Physical, Rectangle, Transform};
use smithay::wayland::shell::wlr_layer::Layer;

use crate::CompConfig;
use crate::backend::{LOCKED_BLACK_RGBA, bind_wayland, cleanup_sockets, dispatch_input, socket_paths};
use crate::ipc;
use crate::state::NeoDeskComp;

/// Supported primary scanout pixel formats (alpha-first, then opaque fallback).
const SUPPORTED_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];
/// Minimum EDID physical DPI at which bare-metal DRM automatically selects `2.0x` `HiDPI` scaling.
const HIDPI_THRESHOLD_DPI: f64 = 168.0;
/// Millimeters per inch for DPI calculation.
const MM_PER_INCH: f64 = 25.4;
/// Logical side length of the built-in crisp pointer cursor bitmap.
const CURSOR_PX: i32 = 20;

smithay::backend::renderer::element::render_elements! {
    /// Composite element enum rendered front-to-back on bare-metal DRM outputs.
    DrmElement<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Cursor = MemoryRenderBufferRenderElement<R>,
}

/// Choose an integer output scale from physical mode dimensions and EDID panel size in millimeters.
///
/// High-density laptop panels (e.g. 2560×1600 on a 13.3" panel ≈ 227 DPI) automatically receive `2.0x`.
#[must_use]
pub fn choose_output_scale(width: i32, _height: i32, phys_size_mm: Option<(u32, u32)>) -> f64 {
    if let Some((w_mm, _h_mm)) = phys_size_mm
        && w_mm > 0
    {
        let dpi = f64::from(width) * MM_PER_INCH / f64::from(w_mm);
        if dpi >= HIDPI_THRESHOLD_DPI {
            return 2.0;
        }
    }
    1.0
}

/// Append all mapped layer surfaces on `target` in physical coordinates to `out`.
fn push_layer_elements<R>(
    layer_map: &smithay::desktop::LayerMap,
    target: Layer,
    scale: f64,
    renderer: &mut R,
    out: &mut Vec<DrmElement<R>>,
) where
    R: ImportAll + ImportMem,
    R::TextureId: Clone + 'static,
{
    for layer in layer_map.layers_on(target) {
        if let Some(geo) = layer_map.layer_geometry(layer) {
            #[allow(clippy::cast_possible_truncation)] // physical pixel origin fits in i32
            let loc = ((f64::from(geo.loc.x) * scale).round() as i32, (f64::from(geo.loc.y) * scale).round() as i32);
            out.extend(
                render_elements_from_surface_tree(
                    renderer,
                    layer.layer_surface().wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(DrmElement::Surface),
            );
        }
    }
}

/// Build the strict front-to-back render list for one active DRM output:
/// 1. Pointer cursor (topmost)
/// 2. `Layer::Overlay` (open dock, launcher, OSD, notifications, settings)
/// 3. `Layer::Top` (bar, resting dock)
/// 4. App windows (`space_render_elements`)
/// 5. `Layer::Bottom`
/// 6. `Layer::Background` (wallpaper)
fn build_output_elements<'a>(
    state: &NeoDeskComp,
    output: &Output,
    default_cursor: &MemoryRenderBuffer,
    renderer: &mut MultiRenderer<'a, 'a, GbmMultiBackend, GbmMultiBackend>,
) -> Vec<DrmElement<MultiRenderer<'a, 'a, GbmMultiBackend, GbmMultiBackend>>> {
    let scale = output.current_scale().fractional_scale();
    if state.is_locked() {
        // Atomic lock-screen isolation: NEVER draw normal desktop windows while locked.
        return state
            .lock_surfaces
            .get(&output.name())
            .map_or_default(|ls| {
                render_elements_from_surface_tree(renderer, ls.wl_surface(), (0, 0), scale, 1.0, Kind::Unspecified)
            })
            .into_iter()
            .map(DrmElement::Surface)
            .collect();
    }

    let out_geo =
        state.space.output_geometry(output).unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
    let mut out_elements: Vec<DrmElement<MultiRenderer<'a, 'a, GbmMultiBackend, GbmMultiBackend>>> = Vec::new();

    // 1. Cursor element (if pointer is inside this output and not hidden).
    if out_geo.to_f64().contains(state.pointer_location) {
        let local = state.pointer_location - out_geo.loc.to_f64();
        #[allow(clippy::cast_possible_truncation)] // physical pixel coords fit in i32
        let cursor_phys = ((local.x * scale).round() as i32, (local.y * scale).round() as i32);
        match &state.cursor_status {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(surf) => {
                out_elements.extend(
                    render_elements_from_surface_tree(renderer, surf, cursor_phys, scale, 1.0, Kind::Cursor)
                        .into_iter()
                        .map(DrmElement::Surface),
                );
            }
            CursorImageStatus::Named(_) => {
                if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (local.x * scale, local.y * scale),
                    default_cursor,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    out_elements.push(DrmElement::Cursor(elem));
                }
            }
        }
    }

    let layer_map = layer_map_for_output(output);
    // 2 & 3. Overlay and Top layers above normal windows.
    push_layer_elements(&layer_map, Layer::Overlay, scale, renderer, &mut out_elements);
    push_layer_elements(&layer_map, Layer::Top, scale, renderer, &mut out_elements);

    // 4. Normal desktop windows.
    if let Ok(space_elems) = space_render_elements(renderer, [&state.space], output, 1.0) {
        for elem in space_elems {
            if let smithay::desktop::space::SpaceRenderElements::Surface(surf_elem) = elem {
                out_elements.push(DrmElement::Surface(surf_elem));
            }
        }
    }

    // 5 & 6. Bottom and Background (wallpaper) layers beneath windows.
    push_layer_elements(&layer_map, Layer::Bottom, scale, renderer, &mut out_elements);
    push_layer_elements(&layer_map, Layer::Background, scale, renderer, &mut out_elements);
    out_elements
}

/// Build a crisp white-outlined obsidian arrow pointer bitmap for bare-metal DRM rendering.
fn build_default_cursor() -> MemoryRenderBuffer {
    const W: usize = 20;
    const H: usize = 20;
    let mut pixels = vec![0u8; W * H * 4];
    let set = |buf: &mut [u8], x: usize, y: usize, rgba: [u8; 4]| {
        let idx = (y * W + x) * 4;
        buf[idx..idx + 4].copy_from_slice(&rgba);
    };
    // Classic clean arrow silhouette: solid dark body with crisp white 1 px outline.
    for y in 0..17_usize {
        let max_x = if y < 12 { y } else { 11_usize.saturating_sub((y - 11) * 2) };
        for x in 0..=max_x.min(W - 1) {
            let border = x == 0 || x == max_x || y == 16;
            let colour = if border { [255, 255, 255, 255] } else { [20, 14, 18, 255] };
            set(&mut pixels, x, y, colour);
        }
    }
    MemoryRenderBuffer::from_slice(&pixels, Fourcc::Abgr8888, (CURSOR_PX, CURSOR_PX), 1, Transform::Normal, None)
}

type GbmMultiBackend = GbmGlesBackend<GlesRenderer, DrmDeviceFd>;
type DrmOutMgr = DrmOutputManager<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;
type ManagedDrmOutput = DrmOutput<GbmAllocator<DrmDeviceFd>, GbmFramebufferExporter<DrmDeviceFd>, (), DrmDeviceFd>;

/// Mode candidate summary used for deterministic, testable preferred-mode selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeSummary {
    /// Horizontal physical resolution in pixels.
    pub width: u16,
    /// Vertical physical resolution in pixels.
    pub height: u16,
    /// Vertical refresh rate in Hz.
    pub vrefresh_hz: u32,
    /// Whether the monitor's EDID marked this as the preferred mode.
    pub preferred: bool,
}

/// Choose the best display mode from a connector's EDID list:
/// 1. EDID `PREFERRED` mode (if multiple, highest resolution then highest refresh rate).
/// 2. Otherwise highest pixel area, breaking ties by highest refresh rate.
#[must_use]
pub fn choose_preferred_mode(modes: &[ModeSummary]) -> Option<usize> {
    modes
        .iter()
        .enumerate()
        .max_by_key(|&(_, m)| (m.preferred, u64::from(m.width) * u64::from(m.height), m.vrefresh_hz))
        .map(|(idx, _)| idx)
}

/// Format a Linux DRM connector into standard Wayland output naming (`eDP-1`, `HDMI-A-1`, `DP-2`, ...).
#[must_use]
pub fn connector_name(interface: Interface, interface_id: u32) -> String {
    format!("{}-{interface_id}", interface.as_str())
}

/// Check if a key press corresponds to a bare-metal VT switch (`Ctrl+Alt+F1..F12` or `XF86Switch_VT_1..12`).
#[must_use]
pub fn parse_vt_switch_keysym(modifiers: Modifiers, keysym_name: &str) -> Option<i32> {
    if let Some(num) = keysym_name.strip_prefix("XF86Switch_VT_") {
        let vt = num.parse::<i32>().ok()?;
        return (1..=12).contains(&vt).then_some(vt);
    }
    if modifiers.contains(Modifiers::CTRL | Modifiers::ALT)
        && let Some(num) = keysym_name.strip_prefix('F')
    {
        let vt = num.parse::<i32>().ok()?;
        return (1..=12).contains(&vt).then_some(vt);
    }
    None
}

/// Per-CRTC live scanout surface attached to a physical DRM connector and Smithay [`Output`].
struct ActiveCrtc {
    connector_name: String,
    output: Output,
    drm_output: ManagedDrmOutput,
    waiting_vblank: bool,
}

/// One physical DRM GPU card managed by the bare-metal backend.
struct GpuDevice {
    render_node: DrmNode,
    output_manager: DrmOutMgr,
    crtcs: HashMap<crtc::Handle, ActiveCrtc>,
}

/// Runtime state shared across `calloop` callbacks inside [`run_drm`].
struct DrmRuntime {
    session: LibSeatSession,
    gpu_manager: GpuManager<GbmMultiBackend>,
    devices: HashMap<u64, GpuDevice>,
    default_cursor: MemoryRenderBuffer,
    active: bool,
}

impl DrmRuntime {
    fn open_gpu(&mut self, dev_id: u64, path: &Path, state: &mut NeoDeskComp) -> Result<(), String> {
        if self.devices.contains_key(&dev_id) {
            return Ok(());
        }
        let node = DrmNode::from_path(path).map_err(|err| format!("DRM node {}: {err}", path.display()))?;
        let raw_fd = self
            .session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|err| format!("libseat open {}: {err}", path.display()))?;
        let device_fd = DrmDeviceFd::new(DeviceFd::from(raw_fd));
        let (drm_device, notifier) =
            DrmDevice::new(device_fd.clone(), true).map_err(|err| format!("DrmDevice {}: {err}", path.display()))?;
        let gbm = GbmDevice::new(device_fd).map_err(|err| format!("GbmDevice {}: {err}", path.display()))?;

        let render_node =
            node.node_with_type(smithay::backend::drm::NodeType::Render).and_then(Result::ok).unwrap_or(node);
        self.gpu_manager
            .as_mut()
            .add_node(render_node, gbm.clone())
            .map_err(|err| format!("EGL add_node {}: {err}", path.display()))?;

        let render_formats: Vec<_> = {
            let renderer = self
                .gpu_manager
                .single_renderer(&render_node)
                .map_err(|err| format!("GPU renderer {}: {err}", path.display()))?;
            let formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();
            if state.dmabuf_global.is_none() && !formats.is_empty() {
                let global = state.dmabuf_state.create_global::<NeoDeskComp>(&state.display_handle, formats.clone());
                state.dmabuf_global = Some(global);
            }
            formats
        };

        let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
        let exporter = GbmFramebufferExporter::new(gbm.clone(), Some(render_node));
        let output_manager =
            DrmOutputManager::new(drm_device, allocator, exporter, Some(gbm), SUPPORTED_FORMATS, render_formats);

        let gpu = GpuDevice { render_node, output_manager, crtcs: HashMap::new() };
        self.devices.insert(dev_id, gpu);
        self.scan_connectors(dev_id, state);

        // Register VBlank page-flip completion handler on the main calloop.
        let _ = state.loop_handle.insert_source(notifier, move |event, _meta, comp| {
            if matches!(event, DrmEvent::VBlank(_) | DrmEvent::Error(_)) {
                comp.needs_redraw = true;
            }
        });
        Ok(())
    }

    fn scan_connectors(&mut self, dev_id: u64, state: &mut NeoDeskComp) {
        let Some(gpu) = self.devices.get_mut(&dev_id) else {
            return;
        };
        let Ok(res) = gpu.output_manager.device().resource_handles() else {
            return;
        };

        let mut connected_crtcs = HashSet::new();
        let mut used_crtcs: HashSet<crtc::Handle> = gpu.crtcs.keys().copied().collect();

        for &conn_handle in res.connectors() {
            let Ok(info) = gpu.output_manager.device().get_connector(conn_handle, true) else {
                continue;
            };
            if info.state() != ConnectorState::Connected {
                continue;
            }
            let modes = info.modes();
            let summaries: Vec<ModeSummary> = modes
                .iter()
                .map(|m| ModeSummary {
                    width: m.size().0,
                    height: m.size().1,
                    vrefresh_hz: m.vrefresh(),
                    preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
                })
                .collect();
            let Some(best_idx) = choose_preferred_mode(&summaries) else {
                continue;
            };
            let drm_mode: DrmMode = modes[best_idx];

            // Reuse existing CRTC if already bound to this connector, otherwise pick first free compatible CRTC.
            let current_crtc = info
                .current_encoder()
                .and_then(|enc| gpu.output_manager.device().get_encoder(enc).ok())
                .and_then(|enc| enc.crtc());

            let chosen_crtc =
                current_crtc.filter(|c| !used_crtcs.contains(c) || gpu.crtcs.contains_key(c)).or_else(|| {
                    info.encoders().iter().find_map(|&enc_handle| {
                        let enc = gpu.output_manager.device().get_encoder(enc_handle).ok()?;
                        res.filter_crtcs(enc.possible_crtcs()).into_iter().find(|c| !used_crtcs.contains(c))
                    })
                });

            let Some(crtc_handle) = chosen_crtc else {
                continue;
            };
            connected_crtcs.insert(crtc_handle);

            if gpu.crtcs.contains_key(&crtc_handle) {
                continue;
            }

            let name = connector_name(info.interface(), info.interface_id());
            let width = i32::from(drm_mode.size().0);
            let height = i32::from(drm_mode.size().1);
            let refresh_mhz = i32::try_from(drm_mode.vrefresh().saturating_mul(1000)).unwrap_or(60_000);
            let scale = choose_output_scale(width, height, info.size());
            let output = state.add_output(&name, "DRM/KMS Display", width, height, refresh_mhz, scale);

            let Ok(mut renderer) = self.gpu_manager.single_renderer(&gpu.render_node) else {
                state.remove_output(&name);
                continue;
            };
            let empty_elements: DrmOutputRenderElements<
                MultiRenderer<'_, '_, GbmMultiBackend, GbmMultiBackend>,
                DrmElement<MultiRenderer<'_, '_, GbmMultiBackend, GbmMultiBackend>>,
            > = DrmOutputRenderElements::new();

            match gpu.output_manager.initialize_output(
                crtc_handle,
                drm_mode,
                &[conn_handle],
                &output,
                None,
                &mut renderer,
                &empty_elements,
            ) {
                Ok(drm_output) => {
                    used_crtcs.insert(crtc_handle);
                    gpu.crtcs.insert(
                        crtc_handle,
                        ActiveCrtc { connector_name: name, output, drm_output, waiting_vblank: false },
                    );
                }
                Err(_) => {
                    state.remove_output(&name);
                }
            }
        }

        // Remove outputs whose connectors were physically unplugged.
        let unplugged: Vec<crtc::Handle> = gpu.crtcs.keys().copied().filter(|c| !connected_crtcs.contains(c)).collect();
        for crtc_handle in unplugged {
            if let Some(removed) = gpu.crtcs.remove(&crtc_handle) {
                state.remove_output(&removed.connector_name);
            }
        }
    }

    fn render_all(&mut self, state: &mut NeoDeskComp) {
        if !self.active || !state.needs_redraw {
            return;
        }
        state.needs_redraw = false;
        state.game_mode.vrr_active = false;

        for gpu in self.devices.values_mut() {
            let Ok(mut renderer) = self.gpu_manager.single_renderer(&gpu.render_node) else {
                continue;
            };
            for active in gpu.crtcs.values_mut() {
                if active.waiting_vblank || state.protocols.is_output_powered_off(&active.output.name()) {
                    continue;
                }
                let elements = build_output_elements(state, &active.output, &self.default_cursor, &mut renderer);

                let clear =
                    Color32F::from(if state.is_locked() { LOCKED_BLACK_RGBA } else { state.effects.backdrop_rgba });
                let want_vrr = state.game_mode.enabled
                    || state.protocols.vrr_for(&active.output.name())
                    || state.protocols.any_tearing_hint();
                let vrr_ok = active.drm_output.with_compositor(|c| {
                    let _ = c.use_vrr(want_vrr);
                    c.vrr_enabled()
                });
                if vrr_ok {
                    state.game_mode.vrr_active = true;
                }
                let frame_flags = if state.game_mode.enabled || state.protocols.any_tearing_hint() {
                    FrameFlags::DEFAULT | FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
                } else {
                    FrameFlags::DEFAULT
                };
                if let Ok(res) = active.drm_output.render_frame(&mut renderer, &elements, clear, frame_flags)
                    && !res.is_empty
                    && active.drm_output.queue_frame(()).is_ok()
                {
                    active.waiting_vblank = true;
                }
                let time = state.start_time.elapsed();
                for window in state.space.elements() {
                    window.send_frame(&active.output, time, Some(std::time::Duration::from_millis(16)), |_, _| {
                        Some(active.output.clone())
                    });
                }
                let layer_map = layer_map_for_output(&active.output);
                for layer in layer_map.layers() {
                    layer.send_frame(&active.output, time, Some(std::time::Duration::from_millis(16)), |_, _| {
                        Some(active.output.clone())
                    });
                }
            }
        }
    }

    fn clear_vblank_flags(&mut self) {
        for gpu in self.devices.values_mut() {
            for active in gpu.crtcs.values_mut() {
                let _ = active.drm_output.frame_submitted();
                active.waiting_vblank = false;
            }
        }
    }

    fn pause(&mut self) {
        self.active = false;
        for gpu in self.devices.values_mut() {
            gpu.output_manager.pause();
        }
    }

    fn activate(&mut self, state: &mut NeoDeskComp) {
        self.active = true;
        for gpu in self.devices.values_mut() {
            let _ = gpu.output_manager.activate(true);
            for active in gpu.crtcs.values_mut() {
                active.waiting_vblank = false;
            }
        }
        state.needs_redraw = true;
    }
}

struct DrmSources {
    session: LibSeatSession,
    session_notifier: smithay::backend::session::libseat::LibSeatSessionNotifier,
    udev_backend: UdevBackend,
    libinput_ctx: Libinput,
    libinput_backend: LibinputInputBackend,
}

/// Register libseat, udev hotplug, libinput, and Wayland display poll sources on `event_loop`.
fn register_drm_sources(
    event_loop: &EventLoop<'static, NeoDeskComp>,
    display: &mut Display<NeoDeskComp>,
    sources: DrmSources,
    runtime: &Rc<RefCell<DrmRuntime>>,
) -> Result<(), String> {
    let DrmSources { session, session_notifier, udev_backend, mut libinput_ctx, libinput_backend } = sources;
    let rt_session = Rc::clone(runtime);
    event_loop
        .handle()
        .insert_source(session_notifier, move |event, (), comp| match event {
            SessionEvent::PauseSession => {
                libinput_ctx.suspend();
                rt_session.borrow_mut().pause();
            }
            SessionEvent::ActivateSession => {
                let _ = libinput_ctx.resume();
                rt_session.borrow_mut().activate(comp);
            }
        })
        .map_err(|err| format!("failed registering libseat notifier: {err}"))?;

    let rt_udev = Rc::clone(runtime);
    event_loop
        .handle()
        .insert_source(udev_backend, move |event, (), comp| {
            let mut rt = rt_udev.borrow_mut();
            match event {
                UdevEvent::Added { device_id, path } => {
                    let _ = rt.open_gpu(device_id, &path, comp);
                }
                UdevEvent::Changed { device_id } => {
                    rt.scan_connectors(device_id, comp);
                }
                UdevEvent::Removed { device_id } => {
                    if let Some(removed) = rt.devices.remove(&device_id) {
                        for active in removed.crtcs.into_values() {
                            comp.remove_output(&active.connector_name);
                        }
                    }
                }
            }
        })
        .map_err(|err| format!("failed registering udev source: {err}"))?;

    let mut vt_session = session;
    event_loop
        .handle()
        .insert_source(libinput_backend, move |mut event, (), comp| {
            if let InputEvent::DeviceAdded { device } = &mut event
                && device.config_tap_finger_count() > 0
            {
                let _ = device.config_tap_set_enabled(true);
                let _ = device.config_scroll_set_natural_scroll_enabled(true);
            }
            dispatch_input(comp, event, |vt| {
                let _ = vt_session.change_vt(vt);
            });
        })
        .map_err(|err| format!("failed registering libinput source: {err}"))?;

    let display_fd = display
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .map_err(|err| format!("could not clone display poll fd: {err}"))?;
    event_loop
        .handle()
        .insert_source(Generic::new(display_fd, Interest::READ, Mode::Level), |_, _, comp| {
            comp.needs_redraw = true;
            Ok(PostAction::Continue)
        })
        .map_err(|err| format!("failed registering display fd: {err}"))?;
    Ok(())
}

/// Resident NeoDesk systemd user units started automatically when entering a bare-metal DRM session.
pub const SESSION_USER_SERVICES: [&str; 4] =
    ["neodesk-warm.service", "neodesk-bar.service", "neodesk-indexer.service", "neodesk-explorer.service"];

/// Build the session environment key/value pairs exported to `systemd --user` and D-Bus activation
/// when `neodesk-comp` runs as the primary bare-metal Wayland desktop session.
#[must_use]
pub fn session_env_pairs(
    wayland_display: &str,
    x11_display: Option<&str>,
    control_socket: &Path,
    events_socket: &Path,
) -> Vec<(&'static str, String)> {
    let mut pairs = vec![
        ("WAYLAND_DISPLAY", wayland_display.to_owned()),
        // Colon-separated per XDG spec: `neodesk` selects `neodesk-portals.conf` first while `GNOME` lets
        // Chromium/Electron apps (VS Code, Cursor, Chrome, Slack) auto-detect the unlocked `gnome-keyring`.
        ("XDG_CURRENT_DESKTOP", "neodesk:GNOME".to_owned()),
        ("XDG_SESSION_TYPE", "wayland".to_owned()),
        ("XDG_SESSION_DESKTOP", "neodesk".to_owned()),
        ("NEODESK_COMP_SOCKET", control_socket.to_string_lossy().into_owned()),
        ("NEODESK_COMP_EVENTS_SOCKET", events_socket.to_string_lossy().into_owned()),
    ];
    if let Some(disp) = x11_display.filter(|d| !d.is_empty()) {
        pairs.push(("DISPLAY", disp.to_owned()));
    }
    pairs
}

fn export_env_pairs(pairs: &[(&'static str, String)]) {
    let mut dbus = Command::new("dbus-update-activation-environment");
    dbus.arg("--systemd");
    for (k, v) in pairs {
        dbus.arg(format!("{k}={v}"));
    }
    let _ = dbus.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();

    let mut systemctl = Command::new("systemctl");
    systemctl.args(["--user", "import-environment"]);
    for (k, v) in pairs {
        systemctl.arg(k);
        systemctl.env(k, v);
    }
    let _ = systemctl.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

fn start_bare_metal_session_services(wayland_display: &str, control_socket: &Path, events_socket: &Path) {
    let pairs = session_env_pairs(wayland_display, None, control_socket, events_socket);
    export_env_pairs(&pairs);

    let mut start = Command::new("systemctl");
    start.args(["--user", "--no-block", "start"]).args(SESSION_USER_SERVICES);
    for (k, v) in &pairs {
        start.env(k, v);
    }
    let _ = start.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Run `neodesk-comp` directly on bare-metal hardware (DRM/KMS + GBM + EGL + `libinput` + `libseat` + `udev`).
///
/// # Errors
/// Returns a descriptive error string if the TTY seat, `udev`, `libinput`, DRM/EGL, or IPC sockets fail.
pub fn run_drm(config: &CompConfig) -> Result<(), String> {
    let mut event_loop: EventLoop<'static, NeoDeskComp> =
        EventLoop::try_new().map_err(|err| format!("calloop init failed: {err}"))?;
    let display: Display<NeoDeskComp> = Display::new().map_err(|err| format!("Wayland display init failed: {err}"))?;
    let display_handle = display.handle();

    let (session, session_notifier) = LibSeatSession::new()
        .map_err(|err| format!("libseat session init failed (are you on a VT with logind/seatd?): {err}"))?;
    let seat_name = session.seat();

    let udev_backend = UdevBackend::new(&seat_name).map_err(|err| format!("udev init failed: {err}"))?;
    let initial_gpus: Vec<(u64, std::path::PathBuf)> =
        udev_backend.device_list().map(|(id, path)| (id, path.to_path_buf())).collect();
    let primary_gpu = udev::primary_gpu(&seat_name).ok().flatten();

    let mut libinput_ctx = Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput_ctx.udev_assign_seat(&seat_name).map_err(|()| format!("libinput failed to assign seat '{seat_name}'"))?;
    let libinput_backend = LibinputInputBackend::new(libinput_ctx.clone());

    let (wayland_socket_name, mut display) = bind_wayland(config, display, &event_loop)?;
    let (control_path, events_path) = socket_paths(config)?;
    ipc::register_sockets(&event_loop.handle(), &control_path, &events_path)
        .map_err(|err| format!("IPC socket init failed: {err}"))?;

    let mut state = NeoDeskComp::new(
        display_handle,
        event_loop.handle(),
        event_loop.get_signal(),
        wayland_socket_name,
        control_path.clone(),
        events_path.clone(),
    );

    let gpu_manager = GpuManager::new(GbmMultiBackend::with_context_priority(ContextPriority::High))
        .map_err(|err| format!("multi-GPU EGL manager init failed: {err}"))?;

    let runtime = Rc::new(RefCell::new(DrmRuntime {
        session: session.clone(),
        gpu_manager,
        devices: HashMap::new(),
        default_cursor: build_default_cursor(),
        active: session.is_active(),
    }));

    // Open primary boot GPU first so its render node owns the default DmabufGlobal.
    if let Some(primary) = &primary_gpu
        && let Some((dev_id, path)) = initial_gpus.iter().find(|(_, p)| p == primary)
    {
        let _ = runtime.borrow_mut().open_gpu(*dev_id, path, &mut state);
    }
    for (dev_id, path) in &initial_gpus {
        let _ = runtime.borrow_mut().open_gpu(*dev_id, path, &mut state);
    }

    register_drm_sources(
        &event_loop,
        &mut display,
        DrmSources { session, session_notifier, udev_backend, libinput_ctx, libinput_backend },
        &runtime,
    )?;

    let _ = crate::xwayland::start_xwayland(&mut state);
    start_bare_metal_session_services(&state.wayland_socket_name, &control_path, &events_path);

    if !config.startup_command.is_empty() {
        state.spawn_client(&config.startup_command);
    }

    let mut exported_x11_display: Option<String> = None;
    while !state.should_quit {
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
        if state.xwayland_display != exported_x11_display {
            exported_x11_display.clone_from(&state.xwayland_display);
            if let Some(disp) = &exported_x11_display {
                export_env_pairs(&[("DISPLAY", disp.clone())]);
            }
        }
        state.space.refresh();
        state.popups.cleanup();
        state.prune_closed_windows();
        {
            let mut rt = runtime.borrow_mut();
            rt.clear_vblank_flags();
            rt.render_all(&mut state);
        }
        let _ = event_loop.dispatch(None, &mut state);
    }

    cleanup_sockets(&control_path, &events_path);
    Ok(())
}

/// Physical output bounds helper used by input clamping and multi-monitor layout tests.
#[must_use]
pub fn combined_output_bounds(rects: &[Rectangle<i32, Physical>]) -> Rectangle<i32, Physical> {
    let Some(first) = rects.first() else {
        return Rectangle::new((0, 0).into(), (1280, 800).into());
    };
    let mut min_x = first.loc.x;
    let mut min_y = first.loc.y;
    let mut max_x = first.loc.x + first.size.w;
    let mut max_y = first.loc.y + first.size.h;
    for r in &rects[1..] {
        min_x = min_x.min(r.loc.x);
        min_y = min_y.min(r.loc.y);
        max_x = max_x.max(r.loc.x + r.size.w);
        max_y = max_y.max(r.loc.y + r.size.h);
    }
    Rectangle::new((min_x, min_y).into(), ((max_x - min_x).max(1), (max_y - min_y).max(1)).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_edid_preferred_mode_then_highest_resolution_and_refresh() {
        let modes = [
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 60, preferred: false },
            ModeSummary { width: 2560, height: 1600, vrefresh_hz: 60, preferred: true },
            ModeSummary { width: 3840, height: 2160, vrefresh_hz: 30, preferred: false },
        ];
        assert_eq!(choose_preferred_mode(&modes), Some(1));

        let no_preferred = [
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 60, preferred: false },
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 144, preferred: false },
            ModeSummary { width: 1280, height: 720, vrefresh_hz: 240, preferred: false },
        ];
        assert_eq!(choose_preferred_mode(&no_preferred), Some(1));
        assert_eq!(choose_preferred_mode(&[]), None);
    }

    #[test]
    fn parses_vt_switch_keysyms_for_bare_metal_ttys() {
        assert_eq!(parse_vt_switch_keysym(Modifiers::NONE, "XF86Switch_VT_3"), Some(3));
        assert_eq!(parse_vt_switch_keysym(Modifiers::CTRL | Modifiers::ALT, "F2"), Some(2));
        assert_eq!(parse_vt_switch_keysym(Modifiers::CTRL, "F2"), None);
        assert_eq!(parse_vt_switch_keysym(Modifiers::CTRL | Modifiers::ALT, "F13"), None);
    }

    #[test]
    fn formats_standard_drm_connector_names() {
        assert_eq!(connector_name(Interface::EmbeddedDisplayPort, 1), "eDP-1");
        assert_eq!(connector_name(Interface::HDMIA, 1), "HDMI-A-1");
        assert_eq!(connector_name(Interface::DisplayPort, 2), "DP-2");
    }

    #[test]
    fn chooses_hidpi_scale_for_retina_panels() {
        // 13.3" 2560x1600 MacBook Air (~286x179 mm ≈ 227 DPI) -> 2.0x
        assert!((choose_output_scale(2560, 1600, Some((286, 179))) - 2.0).abs() < f64::EPSILON);
        // 24" 1920x1080 desktop monitor (~527x296 mm ≈ 92 DPI) -> 1.0x
        assert!((choose_output_scale(1920, 1080, Some((527, 296))) - 1.0).abs() < f64::EPSILON);
        // Missing EDID physical size -> safe 1.0x default
        assert!((choose_output_scale(1920, 1080, None) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn computes_multi_monitor_combined_bounds() {
        let left = Rectangle::new((0, 0).into(), (1440, 900).into());
        let right = Rectangle::new((1440, 0).into(), (2560, 1440).into());
        assert_eq!(combined_output_bounds(&[left, right]), Rectangle::new((0, 0).into(), (4000, 1440).into()));
    }

    #[test]
    fn session_env_pairs_exports_neodesk_wayland_and_optional_x11_display() {
        let ctrl = Path::new("/run/user/1000/neodesk-comp.sock");
        let ev = Path::new("/run/user/1000/neodesk-comp.events.sock");
        let base = session_env_pairs("wayland-1", None, ctrl, ev);
        assert!(base.contains(&("WAYLAND_DISPLAY", "wayland-1".to_owned())));
        assert!(base.contains(&("XDG_CURRENT_DESKTOP", "neodesk:GNOME".to_owned())));
        assert!(base.contains(&("XDG_SESSION_TYPE", "wayland".to_owned())));
        assert!(base.contains(&("NEODESK_COMP_SOCKET", ctrl.display().to_string())));
        assert!(base.contains(&("NEODESK_COMP_EVENTS_SOCKET", ev.display().to_string())));
        assert!(!base.iter().any(|(k, _)| *k == "DISPLAY"));

        let with_x11 = session_env_pairs("wayland-1", Some(":0"), ctrl, ev);
        assert!(with_x11.contains(&("DISPLAY", ":0".to_owned())));
        assert_eq!(SESSION_USER_SERVICES.len(), 4);
        assert!(SESSION_USER_SERVICES.contains(&"neodesk-bar.service"));
    }
}
