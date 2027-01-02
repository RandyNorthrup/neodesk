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

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};

use neodesk_core::compositor::monitors::{EdidInfo, MonitorStore, parse_edid};
use neodesk_core::compositor::neodesk::WireMode;
use neodesk_core::shortcuts::Modifiers;
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Format, Fourcc, Modifier};
use smithay::backend::drm::compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement};
use smithay::backend::drm::exporter::gbm::{GbmFramebufferExporter, NodeFilter};
use smithay::backend::drm::output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements};
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode};
use smithay::backend::egl::context::ContextPriority;
use smithay::backend::input::InputEvent;
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::Bind;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::{SolidColorBuffer, SolidColorRenderElement};
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::{Kind, RenderElementStates, default_primary_scanout_output_compare};
use smithay::backend::renderer::multigpu::GpuManager;
use smithay::backend::renderer::{Color32F, ImportDma, Offscreen};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev::{self, UdevBackend, UdevEvent};
use smithay::desktop::utils::{
    OutputPresentationFeedback, surface_presentation_feedback_flags_from_states, surface_primary_scanout_output,
    take_presentation_feedback_surface_tree, update_surface_primary_scanout_output,
};
use smithay::desktop::{Window, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::input::tablet::{TabletDescriptor, TabletSeatTrait};
use smithay::output::Output;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::drm::control::connector::{self, Interface, State as ConnectorState};
use smithay::reexports::drm::control::{Device as ControlDevice, Mode as DrmMode, ModeTypeFlags, crtc};
use smithay::reexports::input::{AccelProfile, ClickMethod, Device as InputDevice, DeviceCapability, Led, Libinput};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::{Display, Resource};
use smithay::utils::{Clock, DeviceFd, Monotonic, Physical, Rectangle, Scale, Size, Transform};
use smithay::wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder};
use smithay::wayland::drm_lease::{DrmLeaseBuilder, DrmLeaseRequest, DrmLeaseState, LeaseRejected};
use smithay::wayland::presentation::Refresh;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;

use crate::CompConfig;
use crate::backend::{
    LOCKED_BLACK_RGBA, LayerPart, bind_wayland, cleanup_sockets, dispatch_input, greeter_child_exited, socket_paths,
    spawn_greeter_child, stop_greeter_child, surface_cursor_hotspot,
};
use crate::cursor::CursorThemeCache;
use crate::decor::{
    self, Decoration, DecorationLook, DrmRenderer, GbmMultiBackend, RoundedSurface, Shaders, SnapshotSurface,
    premultiplied,
};
use crate::ipc;
use crate::state::{DrmMonitorChange, NeoDeskComp, OutputMeta};
use crate::takeover::{keep_screens_on, property_of};
use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement, select_dmabuf_feedback};
use smithay::backend::renderer::element::{Element, Id};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

/// Supported primary scanout pixel formats (alpha-first, then opaque fallback).
const SUPPORTED_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];
/// Minimum EDID physical DPI at which bare-metal DRM automatically selects `2.0x` `HiDPI` scaling.
const HIDPI_THRESHOLD_DPI: f64 = 168.0;
/// Millimeters per inch for DPI calculation.
const MM_PER_INCH: f64 = 25.4;

smithay::backend::renderer::element::render_elements! {
    /// Composite element enum rendered front-to-back on bare-metal DRM outputs.
    DrmElement<='a, DrmRenderer<'a>>;
    Surface = WaylandSurfaceRenderElement<DrmRenderer<'a>>,
    Cursor = MemoryRenderBufferRenderElement<DrmRenderer<'a>>,
    Rounded = RoundedSurface<'a>,
    Snapshot = SnapshotSurface,
    Decoration = Decoration,
    Blur = crate::blur::BlurElement,
    Solid = SolidColorRenderElement,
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

use crate::blur::{BlurMarker, layer_uses_fullscreen_glass_blur};

/// Push one surface tree at `origin` (output physical pixels) and, when it asks for blur, a marker under it.
fn push_surface_tree<'a>(
    surface: &WlSurface,
    origin: smithay::utils::Point<i32, Physical>,
    scale: f64,
    renderer: &mut DrmRenderer<'a>,
    out: &mut Vec<DrmElement<'a>>,
    markers: &mut Vec<BlurMarker>,
) {
    let start = out.len();
    out.extend(
        render_elements_from_surface_tree(renderer, surface, origin, scale, 1.0, Kind::Unspecified)
            .into_iter()
            .map(DrmElement::Surface),
    );
    let rects: Vec<Rectangle<i32, Physical>> = crate::blur::blur_rects(surface)
        .into_iter()
        .map(|r| {
            Rectangle::new(origin + r.loc.to_physical_precise_round(scale), r.size.to_physical_precise_round(scale))
        })
        .collect();
    if !rects.is_empty() && out.len() > start {
        markers.push(BlurMarker { start, index: out.len(), surface: surface.id(), rects, masked: true });
    }
}

/// Append all mapped layer surfaces (and their popups) on `target` in physical coordinates to `out`, recording
/// where each one that asked for a frosted-glass backdrop needs it.
fn push_layer_elements<'a>(
    layer_map: &smithay::desktop::LayerMap,
    target: Layer,
    scale: f64,
    renderer: &mut DrmRenderer<'a>,
    out: &mut Vec<DrmElement<'a>>,
    markers: &mut Vec<BlurMarker>,
) {
    for (layer, part) in crate::backend::layer_parts_front_to_back(layer_map, target) {
        let Some(geo) = layer_map.layer_geometry(layer) else { continue };
        let origin: smithay::utils::Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
        let surface = layer.wl_surface();
        if part == LayerPart::Popups {
            for (popup, popup_offset) in smithay::desktop::PopupManager::popups_for_surface(surface) {
                let offset: smithay::utils::Point<i32, Physical> =
                    (popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
                push_surface_tree(popup.wl_surface(), origin + offset, scale, renderer, out, markers);
            }
            continue;
        }
        let before = markers.len();
        let surf_start = out.len();
        push_surface_tree(surface, origin, scale, renderer, out, markers);
        if layer_uses_fullscreen_glass_blur(layer.namespace()) {
            if let Some(m) = markers.get_mut(before) {
                m.masked = false;
            } else {
                let lsize = geo.size.to_physical_precise_round(scale);
                if lsize.w > 0 && lsize.h > 0 {
                    markers.push(BlurMarker {
                        start: surf_start,
                        index: out.len(),
                        surface: surface.id(),
                        rects: vec![Rectangle::new(origin, lsize)],
                        masked: false,
                    });
                }
            }
        }
    }
}

/// A surface's cached blurred backdrop, rebuilt only when what lies behind or on top of it changes.
pub(crate) struct BlurCacheEntry {
    id: Id,
    commit: CommitCounter,
    bbox: Rectangle<i32, Physical>,
    masked: bool,
    bg_signature: Vec<(Id, CommitCounter, Rectangle<i32, Physical>)>,
    fg_signature: Vec<(Id, CommitCounter, Rectangle<i32, Physical>)>,
    texture: smithay::backend::renderer::gles::GlesTexture,
}

/// Insert a blurred backdrop under every surface in `markers` (deepest first, so a panel over another panel blurs
/// the lower panel together with its own backdrop, as Hyprland does).
#[allow(clippy::too_many_arguments)] // one call site in the frame builder
#[allow(clippy::mutable_key_type)] // ObjectId hashes by its immutable protocol id; interior state is not hashed
fn apply_blur<'a>(
    elements: &mut Vec<DrmElement<'a>>,
    markers: Vec<BlurMarker>,
    output_size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    shaders: &Shaders,
    cache: &mut HashMap<ObjectId, BlurCacheEntry>,
    renderer: &mut DrmRenderer<'a>,
) {
    let output_rect = Rectangle::from_size(output_size);
    for marker in markers.into_iter().rev() {
        let Some(raw_bbox) = marker.rects.iter().copied().reduce(Rectangle::merge) else { continue };
        let Some(bbox) = raw_bbox.intersection(output_rect) else { continue };
        let pad = crate::blur::BLUR_REACH_PX;
        let grown = Rectangle::new(
            (bbox.loc.x - pad, bbox.loc.y - pad).into(),
            (bbox.size.w + 2 * pad, bbox.size.h + 2 * pad).into(),
        );
        let Some(area) = grown.intersection(output_rect) else { continue };
        let scale_f = Scale::from(scale);
        let bg_signature: Vec<(Id, CommitCounter, Rectangle<i32, Physical>)> = elements[marker.index..]
            .iter()
            .map(|e| (e.id().clone(), e.current_commit(), e.geometry(scale_f)))
            .filter(|(_, _, geo)| geo.overlaps(area))
            .collect();
        let fg_signature: Vec<(Id, CommitCounter, Rectangle<i32, Physical>)> = if marker.masked {
            elements[marker.start..marker.index]
                .iter()
                .map(|e| (e.id().clone(), e.current_commit(), e.geometry(scale_f)))
                .filter(|(_, _, geo)| geo.overlaps(bbox))
                .collect()
        } else {
            Vec::new()
        };
        let reusable = cache.get(&marker.surface).is_some_and(|c| {
            c.bbox == bbox
                && c.masked == marker.masked
                && c.bg_signature == bg_signature
                && c.fg_signature == fg_signature
        });
        if !reusable {
            let Some(blurred) = render_backdrop(&elements[marker.index..], area, scale, clear, shaders, renderer)
            else {
                continue;
            };
            let fg_mask = if marker.masked && marker.start < marker.index {
                render_foreground_mask(&elements[marker.start..marker.index], bbox, scale, renderer)
            } else {
                None
            };
            let Ok(texture) =
                crate::blur::finish_blur(renderer.as_mut(), &shaders.blur, &blurred, area, bbox, fg_mask.as_ref())
            else {
                continue;
            };
            let entry = cache.entry(marker.surface.clone()).or_insert_with(|| BlurCacheEntry {
                id: Id::new(),
                commit: CommitCounter::default(),
                bbox,
                masked: marker.masked,
                bg_signature: Vec::new(),
                fg_signature: Vec::new(),
                texture: texture.clone(),
            });
            entry.commit.increment();
            entry.bbox = bbox;
            entry.masked = marker.masked;
            entry.bg_signature = bg_signature;
            entry.fg_signature = fg_signature;
            entry.texture = texture;
        }
        let Some(entry) = cache.get(&marker.surface) else { continue };
        let blur =
            crate::blur::BlurElement::new(entry.id.clone(), entry.commit, entry.texture.clone(), bbox, &marker.rects);
        elements.insert(marker.index, DrmElement::Blur(blur));
    }
}

/// Render `foreground` (output-positioned elements of one blurred surface) inside `bbox` over transparent black
/// so [`crate::blur::finish_blur`] can mask blur strictly to opaque/frosted card pixels and leave rounded corners
/// and translucent CSS drop shadows completely unobstructed.
fn render_foreground_mask<'a>(
    foreground: &[DrmElement<'a>],
    bbox: Rectangle<i32, Physical>,
    scale: f64,
    renderer: &mut DrmRenderer<'a>,
) -> Option<smithay::backend::renderer::gles::GlesTexture> {
    let relocated: Vec<RelocateRenderElement<&DrmElement<'a>>> = foreground
        .iter()
        .map(|e| RelocateRenderElement::from_element(e, (-bbox.loc.x, -bbox.loc.y), Relocate::Relative))
        .collect();
    let mut texture: smithay::backend::renderer::gles::GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (bbox.size.w, bbox.size.h).into()).ok()?;
    {
        let mut framebuffer = renderer.bind(&mut texture).ok()?;
        let mut tracker = OutputDamageTracker::new(bbox.size, scale, Transform::Normal);
        tracker.render_output(renderer, &mut framebuffer, 0, &relocated, Color32F::TRANSPARENT).ok()?;
    }
    Some(texture)
}

/// Render `behind` (output-positioned elements) inside `area` offscreen, then blur it.
fn render_backdrop<'a>(
    behind: &[DrmElement<'a>],
    area: Rectangle<i32, Physical>,
    scale: f64,
    clear: Color32F,
    shaders: &Shaders,
    renderer: &mut DrmRenderer<'a>,
) -> Option<smithay::backend::renderer::gles::GlesTexture> {
    let relocated: Vec<RelocateRenderElement<&DrmElement<'a>>> = behind
        .iter()
        .map(|e| RelocateRenderElement::from_element(e, (-area.loc.x, -area.loc.y), Relocate::Relative))
        .collect();
    let mut texture: smithay::backend::renderer::gles::GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (area.size.w, area.size.h).into()).ok()?;
    {
        let mut framebuffer = renderer.bind(&mut texture).ok()?;
        let mut tracker = OutputDamageTracker::new(area.size, scale, Transform::Normal);
        tracker.render_output(renderer, &mut framebuffer, 0, &relocated, clear).ok()?;
    }
    crate::blur::kawase(renderer.as_mut(), &shaders.blur, texture, area.size).ok()
}

/// A window's stable decoration identity, so the damage tracker redraws its border only when it changes.
pub(crate) struct DecorCacheEntry {
    id: Id,
    commit: CommitCounter,
    look: Option<DecorationLook>,
}

/// Pre-resize GPU snapshot held solely for the duration of one smooth [`crate::effects::WindowTransition`] (`H190`).
pub(crate) struct ResizeSnapshotEntry {
    generation: u64,
    id: Id,
    commit: CommitCounter,
    texture: smithay::backend::renderer::gles::GlesTexture,
}

/// Capture a window's pre-resize surfaces into an offscreen GPU texture for smooth morphing & cross-dissolve (`H190`).
fn capture_window_snapshot<'a>(
    surfaces: &[WaylandSurfaceRenderElement<DrmRenderer<'a>>],
    bbox: Rectangle<i32, Physical>,
    scale: f64,
    renderer: &mut DrmRenderer<'a>,
) -> Option<smithay::backend::renderer::gles::GlesTexture> {
    if bbox.size.w <= 0 || bbox.size.h <= 0 || surfaces.is_empty() {
        return None;
    }
    let relocated: Vec<RelocateRenderElement<&WaylandSurfaceRenderElement<DrmRenderer<'a>>>> = surfaces
        .iter()
        .map(|e| RelocateRenderElement::from_element(e, (-bbox.loc.x, -bbox.loc.y), Relocate::Relative))
        .collect();
    let mut texture: smithay::backend::renderer::gles::GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (bbox.size.w, bbox.size.h).into()).ok()?;
    {
        let mut framebuffer = renderer.bind(&mut texture).ok()?;
        let mut tracker = OutputDamageTracker::new(bbox.size, scale, Transform::Normal);
        tracker.render_output(renderer, &mut framebuffer, 0, &relocated, Color32F::TRANSPARENT).ok()?;
    }
    Some(texture)
}

/// Whether a window should receive compositor rounded corners, border ring, and focus glow (`H299`).
///
/// Non-fullscreen tiled/floating desktop windows always keep their visible theme border even when
/// Game Mode is enabled; fullscreen games bypass decorations via `fullscreen == true` and take
/// direct primary-plane scanout with VRR.
const fn should_draw_window_decorations(fullscreen: bool, undecorated_popup: bool, has_address: bool) -> bool {
    !fullscreen && !undecorated_popup && has_address
}

/// True when a fullscreen window sits unobstructed at native output scale covering the entire
/// output, making it eligible for zero-copy primary-plane direct scanout (#521).
fn is_direct_scanout_candidate(
    fullscreen: bool,
    unobstructed_native: bool,
    win_rect: Rectangle<i32, smithay::utils::Logical>,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
) -> bool {
    fullscreen && unobstructed_native && win_rect == out_geo
}

/// Select Smithay `FrameFlags` for a DRM output frame (#521).
///
/// Fullscreen windows on real GPUs opt into `ALLOW_PRIMARY_PLANE_SCANOUT_ANY` so client `XR24`
/// buffers can scan out directly even when the compositor swapchain uses `AR24`. Display-only
/// drivers (`DisplayLink` `evdi`, USB `udl`, software fallback) and software-gamma overlays always
/// stay composited.
const fn drm_frame_flags(display_only: bool, sw_gamma_overlay: bool, allow_any_scanout: bool) -> FrameFlags {
    if display_only {
        FrameFlags::empty()
    } else if !sw_gamma_overlay && allow_any_scanout {
        FrameFlags::DEFAULT.union(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY)
    } else {
        FrameFlags::DEFAULT
    }
}

/// Per-output `zwp_linux_dmabuf_feedback_v1` pair: default sampling feedback for composited
/// surfaces and a primary-plane scanout-tranche feedback for unobstructed fullscreen windows.
struct SurfaceDmabufFeedback {
    render_feedback: DmabufFeedback,
    scanout_feedback: DmabufFeedback,
}

fn build_output_dmabuf_feedback(gpu: &GpuDevice, drm_output: &ManagedDrmOutput) -> Option<SurfaceDmabufFeedback> {
    if gpu.display_only || gpu.render_formats.is_empty() {
        return None;
    }
    let render_set: FormatSet = gpu.render_formats.iter().copied().collect();
    let scanout_formats: FormatSet = drm_output.with_compositor(|c| {
        c.surface()
            .plane_info()
            .formats
            .iter()
            .copied()
            .collect::<FormatSet>()
            .intersection(&render_set)
            .copied()
            .collect()
    });
    scanout_formats.iter().next()?;
    let builder = DmabufFeedbackBuilder::new(gpu.render_node.dev_id(), gpu.render_formats.clone());
    let render_feedback = builder.clone().build().ok()?;
    let scanout_feedback = builder
        .add_preference_tranche(gpu.primary_node.dev_id(), TrancheFlags::Scanout, scanout_formats, 4u32..=6)
        .build()
        .ok()?;
    Some(SurfaceDmabufFeedback { render_feedback, scanout_feedback })
}

fn update_output_dmabuf_feedback(
    state: &NeoDeskComp,
    output: &Output,
    states: &RenderElementStates,
    feedback: Option<&SurfaceDmabufFeedback>,
) {
    let (render_output, _, _) = state.render_target_for_output(output);
    for window in state.space.elements() {
        if !state.window_belongs_to_output(window, &render_output) {
            continue;
        }
        window.with_surfaces(|surface, surface_states| {
            update_surface_primary_scanout_output(
                surface,
                output,
                surface_states,
                None,
                states,
                default_primary_scanout_output_compare,
            );
        });
        if let Some(fb) = feedback {
            window.send_dmabuf_feedback(output, surface_primary_scanout_output, |surface, _| {
                select_dmabuf_feedback(surface, states, &fb.render_feedback, &fb.scanout_feedback)
            });
        }
    }
}

/// Everything needed to draw one window as it looked under Hyprland: rounded content, border, glow.
struct WindowLook<'s> {
    shaders: &'s Shaders,
    focused: bool,
    accent: [f32; 4],
    light: [f32; 4],
}

/// Append one window front-to-back: its popups, its rounded content (or smoothly morphed & cross-dissolved
/// resize transition), then its border and glow underneath.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // one call site in the frame builder, grouped per-window geometry
fn push_window_elements<'a>(
    window: &Window,
    address: &str,
    win_loc: smithay::utils::Point<i32, smithay::utils::Logical>,
    tile_clip: Option<Rectangle<i32, smithay::utils::Logical>>,
    transition: Option<crate::effects::WindowTransition>,
    now: std::time::Instant,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
    scale: f64,
    surface_kind: Kind,
    look: Option<&WindowLook<'_>>,
    decor_cache: &mut HashMap<String, DecorCacheEntry>,
    resize_snapshots: &mut HashMap<String, ResizeSnapshotEntry>,
    renderer: &mut DrmRenderer<'a>,
    out: &mut Vec<DrmElement<'a>>,
) {
    let Some(surface) = window.wl_surface() else { return };
    let geo = window.geometry();
    let active_tr = transition.filter(|tr| tr.is_active(now));
    if active_tr.is_none() && !address.is_empty() {
        resize_snapshots.remove(address);
    }
    let render_loc: smithay::utils::Point<i32, Physical> =
        (win_loc - geo.loc - out_geo.loc).to_physical_precise_round(scale);
    let surfaces = render_elements_from_surface_tree(renderer, &surface, render_loc, scale, 1.0, surface_kind);
    let Some(look) = look else {
        out.extend(surfaces.into_iter().map(DrmElement::Surface));
        return;
    };
    let raw_logical = Rectangle::new(win_loc, geo.size);
    let raw_clamped = raw_logical.intersection(out_geo).unwrap_or(raw_logical);
    let base_phys = Rectangle::new(
        (raw_clamped.loc - out_geo.loc).to_physical_precise_round(scale),
        raw_clamped.size.to_f64().to_physical(scale).to_i32_round(),
    );

    #[allow(clippy::cast_possible_truncation)] // small positive physical pixel values
    let radius = (f64::from(crate::layout::ROUNDING) * scale) as f32;

    let content = if let Some(tr) = active_tr {
        let anim_logical_raw = tr.current_rect_i32(now);
        let anim_logical = anim_logical_raw.intersection(out_geo).unwrap_or(anim_logical_raw);
        let anim_phys = Rectangle::new(
            (anim_logical.loc - out_geo.loc).to_physical_precise_round(scale),
            anim_logical.size.to_f64().to_physical(scale).to_i32_round(),
        );
        // Capture pre-resize snapshot once while the client still holds its old buffer (`H190`).
        let dst_sz = tr.to_size_i32();
        let still_old_buffer = (geo.size.w - dst_sz.w).abs() > 2 || (geo.size.h - dst_sz.h).abs() > 2;
        if !tr.is_pure_move()
            && !address.is_empty()
            && still_old_buffer
            && resize_snapshots.get(address).is_none_or(|e| e.generation != tr.generation)
            && let Some(tex) = capture_window_snapshot(&surfaces, base_phys, scale, renderer)
        {
            let entry = resize_snapshots.entry(address.to_owned()).or_insert_with(|| ResizeSnapshotEntry {
                generation: tr.generation,
                id: Id::new(),
                commit: CommitCounter::default(),
                texture: tex.clone(),
            });
            entry.generation = tr.generation;
            entry.texture = tex;
            entry.commit.increment();
        }
        if let Some(snap) = resize_snapshots.get_mut(address).filter(|e| e.generation == tr.generation) {
            let fade = tr.crossfade_alpha(now);
            if fade > 0.005 {
                out.extend(surfaces.into_iter().map(|e| {
                    DrmElement::Rounded(RoundedSurface::new_morphed(
                        e,
                        look.shaders,
                        base_phys,
                        anim_phys,
                        radius,
                        fade,
                    ))
                }));
            }
            if fade < 0.995 {
                snap.commit.increment();
                out.push(DrmElement::Snapshot(SnapshotSurface::new(
                    snap.id.clone(),
                    snap.commit,
                    snap.texture.clone(),
                    anim_phys,
                    radius,
                    1.0,
                    look.shaders,
                )));
            }
        } else {
            out.extend(surfaces.into_iter().map(|e| {
                DrmElement::Rounded(RoundedSurface::new_morphed(e, look.shaders, base_phys, anim_phys, radius, 1.0))
            }));
        }
        anim_phys
    } else {
        // Clamp the rendered clip & decoration box strictly to the window's assigned tile cell (when
        // tiled) and output bounds so no client surface or DXVK/DComp subsurface can ever overflow
        // off-screen or bleed into adjacent tiles, while keeping smaller fixed dialogs at their natural size.
        let clamped_tile = tile_clip.and_then(|tile| raw_logical.intersection(tile)).unwrap_or(raw_logical);
        let content_logical = clamped_tile.intersection(out_geo).unwrap_or(clamped_tile);
        let content_loc: smithay::utils::Point<i32, Physical> =
            (content_logical.loc - out_geo.loc).to_physical_precise_round(scale);
        let content_size = content_logical.size.to_f64().to_physical(scale).to_i32_round();
        let content = Rectangle::new(content_loc, content_size);
        out.extend(
            surfaces
                .into_iter()
                .map(|e| DrmElement::Rounded(RoundedSurface::new(e, look.shaders, content.to_f64(), radius))),
        );
        content
    };
    #[allow(clippy::cast_possible_truncation)] // small positive physical pixel values
    let border = (f64::from(crate::layout::BORDER_SIZE) * scale) as f32;
    #[allow(clippy::cast_possible_truncation)] // small positive physical pixel values
    let glow_range = if look.focused { (f64::from(decor::GLOW_RANGE) * scale) as f32 } else { 0.0 };
    let (color_a, color_b, glow) = if look.focused {
        let glow = [look.accent[0], look.accent[1], look.accent[2], decor::GLOW_ALPHA];
        (premultiplied(look.accent), premultiplied(look.light), premultiplied(glow))
    } else {
        let inactive = premultiplied(decor::INACTIVE_BORDER);
        (inactive, inactive, [0.0; 4])
    };
    let decoration = DecorationLook { content, radius, border, color_a, color_b, glow, glow_range };
    let entry = decor_cache.entry(address.to_owned()).or_insert_with(|| DecorCacheEntry {
        id: Id::new(),
        commit: CommitCounter::default(),
        look: None,
    });
    if entry.look != Some(decoration) {
        entry.look = Some(decoration);
        entry.commit.increment();
    }
    out.push(DrmElement::Decoration(Decoration::new(entry.id.clone(), entry.commit, decoration, look.shaders)));
}

/// Append the pointer cursor (client surface with its hotspot, or the themed Xcursor image) if it is on this output.
fn push_cursor_element<'a>(
    state: &NeoDeskComp,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
    scale: f64,
    cursor_cache: &mut CursorThemeCache,
    renderer: &mut DrmRenderer<'a>,
    out_elements: &mut Vec<DrmElement<'a>>,
) {
    if out_geo.to_f64().contains(state.pointer_location) {
        let local = state.pointer_location - out_geo.loc.to_f64();
        match state.effective_cursor() {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(ref surf) => {
                let hot = surface_cursor_hotspot(surf);
                #[allow(clippy::cast_possible_truncation)] // physical pixel coords fit in i32
                let cursor_phys = (
                    ((local.x - f64::from(hot.x)) * scale).round() as i32,
                    ((local.y - f64::from(hot.y)) * scale).round() as i32,
                );
                out_elements.extend(
                    render_elements_from_surface_tree(renderer, surf, cursor_phys, scale, 1.0, Kind::Cursor)
                        .into_iter()
                        .map(DrmElement::Surface),
                );
            }
            CursorImageStatus::Named(icon) => {
                let image = cursor_cache.get(icon, scale);
                if let Ok(elem) = image.render_element(renderer, local, scale) {
                    out_elements.push(DrmElement::Cursor(elem));
                }
            }
        }
    }
}

/// Render only the pointer cursor and active `ext-session-lock-v1` lock surface while locked.
fn build_locked_elements<'a>(
    state: &NeoDeskComp,
    render_output: &Output,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
    base_scale: f64,
    cursor_cache: &mut CursorThemeCache,
    renderer: &mut DrmRenderer<'a>,
) -> (Vec<RelocateRenderElement<DrmElement<'a>>>, usize) {
    let mut lock_elems: Vec<DrmElement<'a>> = Vec::new();
    push_cursor_element(state, out_geo, base_scale, cursor_cache, renderer, &mut lock_elems);
    let cursor_count = lock_elems.len();
    if let Some(ls) = state.lock_surfaces.get(&render_output.name()) {
        lock_elems.extend(
            render_elements_from_surface_tree(renderer, ls.wl_surface(), (0, 0), base_scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(DrmElement::Surface),
        );
    }
    let relocated =
        lock_elems.into_iter().map(|e| RelocateRenderElement::from_element(e, (0, 0), Relocate::Relative)).collect();
    (relocated, cursor_count)
}

/// The popups (menus, tooltips) of all windows on `output`, never clipped. They are in front of every window, as
/// [`crate::backend::surface_under`] finds them.
fn push_window_popups<'a>(
    state: &NeoDeskComp,
    output: &Output,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
    scale: f64,
    renderer: &mut DrmRenderer<'a>,
    out: &mut Vec<DrmElement<'a>>,
) {
    for (popup, location) in crate::backend::window_popups_front_to_back(state, output) {
        let location = (location - out_geo.loc).to_physical_precise_round(scale);
        out.extend(
            render_elements_from_surface_tree(renderer, popup.wl_surface(), location, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(DrmElement::Surface),
        );
    }
}

/// Build the strict front-to-back render list for one active DRM output:
/// 1. Pointer cursor (topmost), then the picture of what is being dragged
/// 2. `Layer::Overlay` & `Layer::Top` (launcher, OSD, popups; bar, dock)
/// 3. The popups (menus, tooltips) of all app windows, then the windows (rounded content, border and glow) that
///    overlap this output
/// 4. `Layer::Bottom` & `Layer::Background` (wallpaper)
///
/// A fullscreen window is in front of `Layer::Top` ([`crate::backend::layers_around_windows_on`]).
///
/// Each `layer_map_for_output` guard is scoped tightly and dropped before any other call so it can
/// never self-deadlock on the output's `Mutex<LayerMap>`.
/// Returns `(elements, cursor_count, direct_scanout_window)` where the first `cursor_count` entries
/// are cursor elements and `direct_scanout_window` is true when an unobstructed fullscreen window
/// fills the output at native scale.
fn build_output_elements<'a>(
    state: &NeoDeskComp,
    output: &Output,
    shaders: Option<&Shaders>,
    caches: &mut RenderCaches,
    renderer: &mut DrmRenderer<'a>,
) -> (Vec<RelocateRenderElement<DrmElement<'a>>>, usize, bool) {
    if caches.cursor_generation != state.cursor_generation {
        caches.cursor = CursorThemeCache::with_preferences(&state.cursor_theme, state.cursor_size);
        caches.cursor_generation = state.cursor_generation;
    }
    let (render_output, out_geo, base_scale) = state.render_target_for_output(output);
    if state.is_locked() {
        let (elems, cur) =
            build_locked_elements(state, &render_output, out_geo, base_scale, &mut caches.cursor, renderer);
        return (elems, cur, false);
    }
    let (scale, mag_offset) = state.magnifier_transform(out_geo, base_scale);
    let magnifier_active = (scale - base_scale).abs() > f64::EPSILON || mag_offset != (0, 0).into();

    let mut out_elements: Vec<DrmElement<'a>> = Vec::new();

    // 1. Cursor element (crisp HiDPI system Xcursor theme or client surface with accurate hotspot).
    push_cursor_element(state, out_geo, scale, &mut caches.cursor, renderer, &mut out_elements);
    let cursor_count = out_elements.len();
    if let Some((picture, place)) = state.drag_picture_on(out_geo) {
        let place = place.to_physical(scale).to_i32_round();
        out_elements.extend(
            render_elements_from_surface_tree(renderer, picture, place, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(DrmElement::Surface),
        );
    }

    // 2. The layers above the windows (guard dropped immediately).
    let (in_front, behind) = crate::backend::layers_around_windows_on(state, &render_output);
    let mut markers: Vec<BlurMarker> = Vec::new();
    {
        let layer_map = layer_map_for_output(&render_output);
        for layer in in_front {
            push_layer_elements(&layer_map, *layer, scale, renderer, &mut out_elements, &mut markers);
        }
    }

    // 3. Normal desktop windows, front-to-back, each drawn as under Hyprland (rounded, bordered, focus glow).
    let direct_scanout_window = push_output_windows(
        state,
        &render_output,
        out_geo,
        scale,
        magnifier_active,
        cursor_count,
        shaders,
        caches,
        renderer,
        &mut out_elements,
    );

    // 4. The layers beneath the windows (wallpaper).
    {
        let layer_map = layer_map_for_output(&render_output);
        for layer in behind {
            push_layer_elements(&layer_map, *layer, scale, renderer, &mut out_elements, &mut markers);
        }
    }
    // Frosted glass: blurred backdrops under the panels that asked for them (never under app windows,
    // and bypassed while Game Mode is active so every GPU cycle goes to the game).
    if let Some(shaders) = shaders
        && !state.game_mode.enabled
        && !direct_scanout_window
        && !markers.is_empty()
        && let Some(size) = crate::state::upright_output_size(output)
    {
        let clear = Color32F::from(state.effects.backdrop_rgba);
        apply_blur(&mut out_elements, markers, size, scale, clear, shaders, &mut caches.blur, renderer);
    }
    let relocated = out_elements
        .into_iter()
        .map(|e| RelocateRenderElement::from_element(e, mag_offset, Relocate::Relative))
        .collect();
    (relocated, cursor_count, direct_scanout_window)
}

#[allow(clippy::too_many_arguments)] // grouped per-output frame-builder context
fn push_output_windows<'a>(
    state: &NeoDeskComp,
    render_output: &Output,
    out_geo: Rectangle<i32, smithay::utils::Logical>,
    scale: f64,
    magnifier_active: bool,
    cursor_count: usize,
    shaders: Option<&Shaders>,
    caches: &mut RenderCaches,
    renderer: &mut DrmRenderer<'a>,
    out_elements: &mut Vec<DrmElement<'a>>,
) -> bool {
    let focused_id = state
        .seat
        .get_keyboard()
        .and_then(|keyboard| keyboard.current_focus())
        .and_then(|target| WaylandFocus::wl_surface(&target).map(|s| s.id()));
    push_window_popups(state, render_output, out_geo, scale, renderer, out_elements);
    let mut direct_scanout_window = false;
    for window in state.space.elements().rev() {
        if !state.window_belongs_to_output(window, render_output) {
            continue;
        }
        let Some(win_loc) = state.space.element_location(window) else {
            continue;
        };
        let mut bbox = window.bbox();
        let geom_loc = window.geometry().loc;
        bbox.loc += win_loc - geom_loc;
        if !out_geo.overlaps(bbox) {
            continue;
        }
        let managed = state.windows.iter().find(|m| m.window == *window);
        let fullscreen = managed.is_some_and(|m| m.fullscreen);
        let undecorated_popup = managed.is_some_and(crate::state::ManagedWindow::is_undecorated_popup);
        let tile_clip = managed.and_then(|m| state.tile_on_screen(m, win_loc));
        let transition = managed.filter(|m| !m.fullscreen).and_then(|m| m.transition);
        let address = managed.map_or_else(String::new, |m| m.address.clone());
        let focused = focused_id.as_ref().zip(window.wl_surface()).is_some_and(|(id, top)| top.id() == *id);
        let unobstructed_native = out_elements.len() == cursor_count && transition.is_none() && !magnifier_active;
        let win_rect = Rectangle::new(win_loc, window.geometry().size);
        let scanout_candidate = is_direct_scanout_candidate(fullscreen, unobstructed_native, win_rect, out_geo);
        if scanout_candidate {
            direct_scanout_window = true;
        }
        let surface_kind = if scanout_candidate { Kind::ScanoutCandidate } else { Kind::Unspecified };
        // Always draw rounded corners and the crisp theme border ring on non-fullscreen tiled windows
        // even when Game Mode is active (`H299`); fullscreen windows already bypass decorations via
        // `!fullscreen` and take direct primary-plane scanout.
        let look = shaders
            .filter(|_| should_draw_window_decorations(fullscreen, undecorated_popup, !address.is_empty()))
            .map(|shaders| WindowLook {
                shaders,
                focused,
                accent: state.effects.accent_rgba,
                light: state.effects.light_rgba,
            });
        push_window_elements(
            window,
            &address,
            win_loc,
            tile_clip,
            transition,
            std::time::Instant::now(),
            out_geo,
            scale,
            surface_kind,
            look.as_ref(),
            &mut caches.decor,
            &mut caches.resize_snapshots,
            renderer,
            out_elements,
        );
    }
    direct_scanout_window
}

/// Per-runtime render caches kept across frames.
pub(crate) struct RenderCaches {
    cursor: CursorThemeCache,
    cursor_generation: u64,
    decor: HashMap<String, DecorCacheEntry>,
    blur: HashMap<ObjectId, BlurCacheEntry>,
    resize_snapshots: HashMap<String, ResizeSnapshotEntry>,
}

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

/// Write one diagnostic line to stderr (the systemd journal once [`attach_journal`] has run).
fn log_drm(msg: &str) {
    crate::log_line(msg);
}

/// journald's native stdout stream socket.
const JOURNAL_STREAM_SOCKET: &str = "/run/systemd/journal/stdout";
/// Syslog identifier the compositor's journal lines carry.
const JOURNAL_IDENTIFIER: &str = "neodesk-comp";
/// journald stream priority for the compositor's output (6 = info).
const JOURNAL_PRIORITY: u8 = 6;

/// Send stdout and stderr (the compositor's, Mesa's, `Xwayland`'s) to the systemd journal when the session
/// launcher (greetd) left them on the VT, so every bare-metal session is diagnosable with `journalctl`.
fn attach_journal() {
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        return; // already a journal stream (systemd unit or systemd-cat)
    }
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(JOURNAL_STREAM_SOCKET) else {
        return; // no journald: keep the inherited descriptors
    };
    // Stream header: identifier, unit id, priority, level prefix, forward to syslog, kmsg, console.
    let header = format!("{JOURNAL_IDENTIFIER}\n\n{JOURNAL_PRIORITY}\n0\n0\n0\n0\n");
    if std::io::Write::write_all(&mut stream, header.as_bytes()).is_err() {
        return;
    }
    let _ = stream.shutdown(std::net::Shutdown::Read);
    if nix::unistd::dup2_stdout(&stream).is_ok() {
        let _ = nix::unistd::dup2_stderr(&stream);
    }
}

/// Order candidate modes from highest-priority (EDID `PREFERRED`, then highest pixel area and highest
/// refresh rate such as 120 Hz / 100 Hz) down through safer fallback refresh rates if the kernel rejects a mode.
#[must_use]
pub fn ordered_mode_candidates(modes: &[ModeSummary]) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..modes.len()).collect();
    indices.sort_by(|&a, &b| {
        let ma = modes[a];
        let mb = modes[b];
        let area_a = u64::from(ma.width) * u64::from(ma.height);
        let area_b = u64::from(mb.width) * u64::from(mb.height);
        mb.preferred
            .cmp(&ma.preferred)
            .then_with(|| area_b.cmp(&area_a))
            .then_with(|| mb.vrefresh_hz.cmp(&ma.vrefresh_hz))
    });
    indices
}

/// Order candidate modes for a specific connector.
///
/// Physical panels honour their EDID `PREFERRED` flag verbatim via [`ordered_mode_candidates`].
/// Virtual kernel connectors (`Virtual-*`, e.g. `vkms` / cloud virtual displays) typically mark
/// `1024×768` as `PREFERRED` even when `1920×1080` is advertised; on those connectors, promote
/// `1920×1080` (highest refresh rate first) to the front when available so headless/cloud desktops
/// boot straight into Full HD instead of XGA.
#[must_use]
pub fn ordered_mode_candidates_for_connector(name: &str, modes: &[ModeSummary]) -> Vec<usize> {
    let mut indices = ordered_mode_candidates(modes);
    if name.starts_with("Virtual-")
        && let Some(pos) = indices.iter().position(|&idx| modes[idx].width == 1920 && modes[idx].height == 1080)
    {
        let fhd = indices.remove(pos);
        indices.insert(0, fhd);
    }
    indices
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

/// Summarise a connector's DRM modes for [`ordered_mode_candidates`].
fn mode_summaries(modes: &[DrmMode]) -> Vec<ModeSummary> {
    modes
        .iter()
        .map(|m| ModeSummary {
            width: m.size().0,
            height: m.size().1,
            vrefresh_hz: m.vrefresh(),
            preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
        })
        .collect()
}

/// Convert a connector's DRM modes to a deduplicated list of [`WireMode`]s (largest and fastest first).
fn wire_modes_of(modes: &[DrmMode]) -> Vec<WireMode> {
    let mut out: Vec<WireMode> = Vec::new();
    for idx in ordered_mode_candidates(&mode_summaries(modes)) {
        let m = modes[idx];
        let wire = WireMode {
            width: i64::from(m.size().0),
            height: i64::from(m.size().1),
            refresh_hz: f64::from(m.vrefresh()),
        };
        if !out
            .iter()
            .any(|e| e.width == wire.width && e.height == wire.height && (e.refresh_hz - wire.refresh_hz).abs() < 0.5)
        {
            out.push(wire);
        }
    }
    out
}

/// Read and parse a connector's VESA EDID blob when the kernel exposes it.
fn read_connector_edid(device: &DrmDevice, conn: connector::Handle) -> Option<EdidInfo> {
    let (_, blob) = property_of(device, conn, "EDID").ok()??;
    parse_edid(&device.get_property_blob(blob).ok()?)
}

/// Find the DRM mode on `modes` matching `wanted` (within 0.5 Hz).
fn find_drm_mode(modes: &[DrmMode], wanted: WireMode) -> Option<DrmMode> {
    modes.iter().copied().find(|m| {
        i64::from(m.size().0) == wanted.width
            && i64::from(m.size().1) == wanted.height
            && (f64::from(m.vrefresh()) - wanted.refresh_hz).abs() < 0.5
    })
}

/// Light `conn_handle` on `crtc_handle`, trying any saved mode from `monitors.json` first and then the connector's
/// best modes (EDID preferred, largest, fastest). The output is advertised to clients only once a modeset succeeds.
/// Returns whether one did.
#[allow(clippy::too_many_lines)] // DRM connector mode selection, disabled-output registration, and CRTC bring-up
fn light_connector(
    gpu: &mut GpuDevice,
    renderer: &mut DrmRenderer<'_>,
    state: &mut NeoDeskComp,
    conn_handle: connector::Handle,
    crtc_handle: crtc::Handle,
    info: &connector::Info,
    name: &str,
) -> bool {
    let modes = info.modes();
    let empty_elements: DrmOutputRenderElements<DrmRenderer<'_>, DrmElement<'_>> = DrmOutputRenderElements::new();
    let phys_mm = info.size().map_or((0, 0), |(w, h)| (i32::try_from(w).unwrap_or(0), i32::try_from(h).unwrap_or(0)));
    let edid = read_connector_edid(gpu.output_manager.device(), conn_handle);
    let description =
        edid.as_ref().map_or_else(|| format!("Display {}", state.outputs.len() + 1), EdidInfo::description);
    let edid_id = edid.as_ref().map_or_else(String::new, EdidInfo::id_string);
    let available_modes = wire_modes_of(modes);
    let saved = state.monitor_store.find(name, &edid_id).cloned();

    let mut candidate_indices = ordered_mode_candidates_for_connector(name, &mode_summaries(modes));
    if let Some(wanted) = saved.as_ref().and_then(|s| s.config.mode)
        && let Some(pos) = candidate_indices.iter().position(|&idx| {
            let m = modes[idx];
            i64::from(m.size().0) == wanted.width
                && i64::from(m.size().1) == wanted.height
                && (f64::from(m.vrefresh()) - wanted.refresh_hz).abs() < 0.5
        })
    {
        let chosen = candidate_indices.remove(pos);
        candidate_indices.insert(0, chosen);
    }

    // If this monitor was previously turned off by the user and another output is already lit, keep its CRTC off
    // while recording it as disabled so Settings > Display can turn it back on.
    if saved.as_ref().is_some_and(|s| !s.config.enabled)
        && !state.outputs.is_empty()
        && let Some(&idx) = candidate_indices.first()
    {
        let drm_mode = modes[idx];
        let width = i32::from(drm_mode.size().0);
        let height = i32::from(drm_mode.size().1);
        let refresh_mhz = i32::try_from(drm_mode.vrefresh().saturating_mul(1000)).unwrap_or(60_000);
        let scale = saved
            .as_ref()
            .and_then(|s| s.config.scale)
            .unwrap_or_else(|| choose_output_scale(width, height, info.size()));
        let output = NeoDeskComp::new_output_object(name, &description, width, height, refresh_mhz, scale, phys_mm);
        let meta = OutputMeta {
            description,
            edid_id,
            available_modes,
            strict_modes: true,
            custom_position: None,
            mirror_of: None,
            independent_scale: None,
            preferred_primary: false,
        };
        state.register_disabled_output(&output, meta);
        log_drm(&format!("{name} starts disabled per saved monitor layout"));
        return true;
    }

    for idx in candidate_indices {
        let drm_mode: DrmMode = modes[idx];
        let width = i32::from(drm_mode.size().0);
        let height = i32::from(drm_mode.size().1);
        let refresh_mhz = i32::try_from(drm_mode.vrefresh().saturating_mul(1000)).unwrap_or(60_000);
        let scale = choose_output_scale(width, height, info.size());
        let output = NeoDeskComp::new_output_object(name, &description, width, height, refresh_mhz, scale, phys_mm);
        let init_res = gpu.output_manager.lock().initialize_output(
            crtc_handle,
            drm_mode,
            &[conn_handle],
            &output,
            None,
            renderer,
            &empty_elements,
        );
        match init_res {
            Ok(drm_output) => {
                log_drm(&format!("enabled {name} at {width}x{height}@{}Hz (scale {scale})", drm_mode.vrefresh()));
                let meta = OutputMeta {
                    description,
                    edid_id,
                    available_modes,
                    strict_modes: true,
                    custom_position: None,
                    mirror_of: None,
                    independent_scale: None,
                    preferred_primary: false,
                };
                let dmabuf_feedback = build_output_dmabuf_feedback(gpu, &drm_output);
                state.register_output_with_meta(&output, meta);
                gpu.crtcs.insert(
                    crtc_handle,
                    ActiveCrtc {
                        connector: conn_handle,
                        connector_name: name.to_owned(),
                        output,
                        drm_output,
                        dmabuf_feedback,
                        waiting_vblank: false,
                        vblank_submitted_at: None,
                        vblank_timeouts: 0,
                        pending_presentation: None,
                        pending_buffers: Vec::new(),
                        pending_redraw: true,
                        signal: Signal::On,
                        failed_frames: 0,
                        vrr_desired: None,
                        gamma_generation: u64::MAX,
                        hw_gamma_supported: true,
                    },
                );
                state.needs_redraw = true;
                return true;
            }
            Err(err) => {
                log_drm(&format!("mode {width}x{height}@{}Hz failed on {name}: {err:?}", drm_mode.vrefresh()));
            }
        }
    }
    false
}

/// Reuse an already-bound CRTC on `info` or pick the first unused compatible CRTC.
fn pick_connector_crtc(
    output_manager: &DrmOutMgr,
    res: &smithay::reexports::drm::control::ResourceHandles,
    info: &connector::Info,
    used_crtcs: &HashSet<crtc::Handle>,
    active_crtcs: &HashMap<crtc::Handle, ActiveCrtc>,
) -> Option<crtc::Handle> {
    let current =
        info.current_encoder().and_then(|enc| output_manager.device().get_encoder(enc).ok()).and_then(|enc| enc.crtc());
    current.filter(|c| !used_crtcs.contains(c) || active_crtcs.contains_key(c)).or_else(|| {
        info.encoders().iter().find_map(|&enc_handle| {
            let enc = output_manager.device().get_encoder(enc_handle).ok()?;
            res.filter_crtcs(enc.possible_crtcs()).into_iter().find(|c| !used_crtcs.contains(c))
        })
    })
}

/// Remember a connector that lit (retry it freely) or failed every mode (skip it until it disconnects).
fn finish_connector(gpu: &mut GpuDevice, name: &str, lit: bool) {
    if lit {
        gpu.failed_connectors.remove(name);
    } else {
        gpu.failed_connectors.insert(name.to_owned());
        log_drm(&format!("{name} is connected but no mode could be set; it is not offered to apps"));
    }
}

/// Fail every queued screencopy of an output that is no longer driven or is powered off: it can never be
/// answered with pixels, and leaving it queued would spin `needs_redraw` forever.
fn fail_orphaned_screencopies(devices: &HashMap<u64, GpuDevice>, state: &mut NeoDeskComp) {
    let driven: HashSet<String> = devices
        .values()
        .flat_map(|gpu| gpu.crtcs.values().map(|a| a.connector_name.clone()))
        .filter(|name| !state.protocols.is_output_powered_off(name))
        .collect();
    let (live, orphaned): (Vec<_>, Vec<_>) = std::mem::take(&mut state.protocols.pending_screencopies)
        .into_iter()
        .partition(|p| driven.contains(&p.output_name));
    state.protocols.pending_screencopies = live;
    for pending in orphaned {
        pending.frame.failed();
    }
}

/// Count a refused frame on `active`: log the first and every 300th, and queue a full reset after
/// [`FAILED_FRAMES_BEFORE_RESET`] in a row so a stuck output cannot spin the loop and flood the journal.
fn note_failed_frame(
    active: &mut ActiveCrtc,
    resets: &mut Vec<crtc::Handle>,
    crtc_handle: crtc::Handle,
    what: &str,
    err: &dyn std::fmt::Debug,
) {
    active.failed_frames = active.failed_frames.saturating_add(1);
    if active.failed_frames == 1 || active.failed_frames.is_multiple_of(300) {
        log_drm(&format!("{what} failed on {} ({} in a row): {err:?}", active.connector_name, active.failed_frames));
    }
    if active.failed_frames == FAILED_FRAMES_BEFORE_RESET {
        resets.push(crtc_handle);
    }
}

/// Remove the outputs whose connectors this scan positively saw disconnected. A connector that is merely
/// absent (a device mid-reset can enumerate none) never removes a live output.
fn remove_unplugged(gpu: &mut GpuDevice, disconnected: &HashSet<String>, state: &mut NeoDeskComp) {
    let unplugged: Vec<crtc::Handle> = gpu
        .crtcs
        .iter()
        .filter(|(_, active)| disconnected.contains(&active.connector_name))
        .map(|(handle, _)| *handle)
        .collect();
    for crtc_handle in unplugged {
        if let Some(removed) = gpu.crtcs.remove(&crtc_handle) {
            state.remove_output(&removed.connector_name);
        }
    }
    for name in disconnected {
        if state.disabled_outputs.contains_key(name) {
            state.remove_output(name);
        }
    }
}

/// Remove outputs whose DRM connector object no longer exists in a non-empty connector list.
fn remove_vanished(gpu: &mut GpuDevice, present: &[connector::Handle], state: &mut NeoDeskComp) {
    let vanished: Vec<crtc::Handle> = gpu
        .crtcs
        .iter()
        .filter(|(_, active)| !present.contains(&active.connector))
        .map(|(handle, _)| *handle)
        .collect();
    for crtc_handle in vanished {
        if let Some(removed) = gpu.crtcs.remove(&crtc_handle) {
            log_drm(&format!("{} no longer exists; its output is removed", removed.connector_name));
            state.remove_output(&removed.connector_name);
        }
    }
}

/// Keep one CRTC per connector. The survivor is the entry whose output is the one advertised to clients (the
/// most recently lit); every other entry driving the same connector is torn down.
fn dedupe_connectors(gpu: &mut GpuDevice, state: &NeoDeskComp) {
    let mut by_connector: HashMap<connector::Handle, Vec<crtc::Handle>> = HashMap::new();
    for (handle, active) in &gpu.crtcs {
        by_connector.entry(active.connector).or_default().push(*handle);
    }
    for (_, mut handles) in by_connector {
        if handles.len() < 2 {
            continue;
        }
        handles.sort_by_key(|h| u32::from(*h));
        let survivor = handles
            .iter()
            .copied()
            .find(|h| gpu.crtcs.get(h).is_some_and(|a| state.outputs.contains(&a.output)))
            .unwrap_or(handles[0]);
        for handle in handles.into_iter().filter(|h| *h != survivor) {
            if let Some(removed) = gpu.crtcs.remove(&handle) {
                log_drm(&format!("{} was driven by a second CRTC; the duplicate is removed", removed.connector_name));
            }
        }
    }
}

/// Format a Linux DRM connector into standard Wayland output naming (`eDP-1`, `HDMI-A-1`, `DP-2`, ...).
#[must_use]
pub fn connector_name(interface: Interface, interface_id: u32) -> String {
    format!("{}-{interface_id}", interface.as_str())
}

/// Disambiguate `base` across multiple DRM devices (for example, triple-output `DisplayLink` docks expose
/// separate `evdi.0`/`evdi.1`/`evdi.2` cards that each report `DVI-I-1`), keeping `base` unchanged whenever
/// no other GPU already claims it.
#[must_use]
pub fn disambiguate_connector_name<S: std::hash::BuildHasher>(
    base: &str,
    used_by_other_gpus: &HashSet<String, S>,
) -> String {
    if !used_by_other_gpus.contains(base) {
        return base.to_owned();
    }
    if let Some((prefix, num_str)) = base.rsplit_once('-')
        && let Ok(start) = num_str.parse::<u32>()
    {
        for n in (start.saturating_add(1))..128 {
            let candidate = format!("{prefix}-{n}");
            if !used_by_other_gpus.contains(&candidate) {
                return candidate;
            }
        }
    }
    for n in 2..128u32 {
        let candidate = format!("{base}-{n}");
        if !used_by_other_gpus.contains(&candidate) {
            return candidate;
        }
    }
    base.to_owned()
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

/// Collect cloned [`smithay::backend::renderer::utils::Buffer`] handles for every surface in `surface`'s tree.
///
/// Reads [`RendererSurfaceStateUserData`](smithay::backend::renderer::utils::RendererSurfaceStateUserData)
/// directly from the `SurfaceData` provided by `with_surface_tree_downward` (never calling `with_states`
/// re-entrantly while the tree traversal already holds the surface lock).
fn push_surface_tree_buffers(surface: &WlSurface, out: &mut Vec<smithay::backend::renderer::utils::Buffer>) {
    smithay::wayland::compositor::with_surface_tree_downward(
        surface,
        (),
        |_, _, ()| smithay::wayland::compositor::TraversalAction::DoChildren(()),
        |_, states, ()| {
            if let Some(data) = states.data_map.get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                && let Ok(guard) = data.lock()
                && let Some(buf) = guard.buffer()
            {
                out.push(buf.clone());
            }
        },
        |_, _, ()| true,
    );
}

/// Snapshot cloned [`Buffer`](smithay::backend::renderer::utils::Buffer) references for every mapped surface
/// rendered on `output` during the current frame so `InnerBuffer::drop` cannot signal explicit-sync release
/// points (`wp_linux_drm_syncobj_v1`) or `wl_buffer.release` until the GPU/KMS finishes consuming them (`H199`).
fn collect_output_buffers(state: &NeoDeskComp, output: &Output) -> Vec<smithay::backend::renderer::utils::Buffer> {
    let mut buffers = Vec::new();
    let (render_output, render_geo, _) = state.render_target_for_output(output);
    if let CursorImageStatus::Surface(cursor_surf) = &state.cursor_status {
        push_surface_tree_buffers(cursor_surf, &mut buffers);
    }
    if let Some((picture, _)) = state.drag_picture_on(render_geo) {
        push_surface_tree_buffers(picture, &mut buffers);
    }
    if state.is_locked() {
        if let Some(ls) = state.lock_surfaces.get(&render_output.name()) {
            push_surface_tree_buffers(ls.wl_surface(), &mut buffers);
        }
        return buffers;
    }
    for window in state.space.elements() {
        if state.window_belongs_to_output(window, &render_output)
            && let Some(root) = window.wl_surface()
        {
            push_surface_tree_buffers(&root, &mut buffers);
            for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&root) {
                push_surface_tree_buffers(popup.wl_surface(), &mut buffers);
            }
        }
    }
    let layer_map = layer_map_for_output(&render_output);
    for layer in layer_map.layers() {
        let surf = layer.wl_surface();
        push_surface_tree_buffers(surf, &mut buffers);
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(surf) {
            push_surface_tree_buffers(popup.wl_surface(), &mut buffers);
        }
    }
    buffers
}

/// Collect `wp_presentation` feedback callbacks from every surface belonging to `output` right before `queue_frame`.
fn collect_output_presentation_feedback(
    state: &NeoDeskComp,
    output: &Output,
    render_states: &RenderElementStates,
) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    let (render_output, _, _) = state.render_target_for_output(output);
    if render_output != *output {
        return feedback;
    }
    let out_clone = output.clone();
    if state.is_locked() {
        if let Some(ls) = state.lock_surfaces.get(&output.name()) {
            take_presentation_feedback_surface_tree(
                ls.wl_surface(),
                &mut feedback,
                |_, _| Some(out_clone.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, render_states),
            );
        }
        return feedback;
    }
    for window in state.space.elements() {
        if state.window_belongs_to_output(window, output) {
            window.take_presentation_feedback(
                &mut feedback,
                |_, _| Some(out_clone.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, None, render_states),
            );
        }
    }
    let layer_map = layer_map_for_output(output);
    for layer in layer_map.layers() {
        layer.take_presentation_feedback(
            &mut feedback,
            |_, _| Some(out_clone.clone()),
            |surface, _| surface_presentation_feedback_flags_from_states(surface, None, render_states),
        );
    }
    feedback
}

/// Deliver collected `wp_presentation` feedback when the kernel's `VBlank` page-flip event completes.
fn deliver_presentation_feedback(
    mut feedback: OutputPresentationFeedback,
    output: &Output,
    metadata: Option<DrmEventMetadata>,
    vrr_active: bool,
) {
    let refresh = if vrr_active {
        Refresh::Unknown
    } else {
        output
            .current_mode()
            .and_then(|m| u64::try_from(m.refresh).ok().filter(|&mhz| mhz > 0))
            .map_or(Refresh::Unknown, |mhz| Refresh::fixed(std::time::Duration::from_nanos(1_000_000_000_000 / mhz)))
    };
    let (time, seq, flags) = match metadata {
        Some(DrmEventMetadata { time: DrmEventTime::Monotonic(ts), sequence }) => (
            smithay::utils::Time::<Monotonic>::from(ts),
            u64::from(sequence),
            wp_presentation_feedback::Kind::Vsync
                | wp_presentation_feedback::Kind::HwClock
                | wp_presentation_feedback::Kind::HwCompletion,
        ),
        Some(DrmEventMetadata { time: DrmEventTime::Realtime(_), sequence }) => (
            Clock::<Monotonic>::new().now(),
            u64::from(sequence),
            wp_presentation_feedback::Kind::Vsync | wp_presentation_feedback::Kind::HwCompletion,
        ),
        None => (Clock::<Monotonic>::new().now(), 0, wp_presentation_feedback::Kind::Vsync),
    };
    feedback.presented(time, refresh, seq, flags);
}

/// Per-CRTC live scanout surface attached to a physical DRM connector and Smithay [`Output`].
struct ActiveCrtc {
    connector: connector::Handle,
    connector_name: String,
    output: Output,
    drm_output: ManagedDrmOutput,
    /// Per-output `zwp_linux_dmabuf_feedback_v1` default/scanout pair (`None` on display-only nodes).
    dmabuf_feedback: Option<SurfaceDmabufFeedback>,
    waiting_vblank: bool,
    /// Monotonic instant when the in-flight page flip was queued (watchdog for USB/DisplayLink/DP-MST stalls).
    vblank_submitted_at: Option<std::time::Instant>,
    /// Consecutive `VBlank` watchdog recoveries; resets the CRTC if an output repeatedly drops kernel `VBlanks`.
    vblank_timeouts: u32,
    /// `wp_presentation` feedback callbacks collected for the currently queued frame, delivered on real `VBlank`.
    pending_presentation: Option<OutputPresentationFeedback>,
    /// Client buffers referenced by the queued frame; kept alive until `VBlank` so explicit-sync
    /// `wp_linux_drm_syncobj_v1` release points and `wl_buffer.release` never fire while `GlesRenderer`
    /// is still reading a client DMA-BUF (`H199`). Direct-scanout buffers are already retained by
    /// Smithay's `DrmOutput` itself.
    pending_buffers: Vec<smithay::backend::renderer::utils::Buffer>,
    /// Whether new client/compositor damage arrived for this CRTC while it was waiting for `VBlank`.
    pending_redraw: bool,
    signal: Signal,
    /// Consecutive frames the kernel refused (`queue_frame`/`render_frame` errors); reset by a good frame.
    failed_frames: u32,
    /// Last VRR state requested on this CRTC (prevents redundant KMS `use_vrr` calls and error spam).
    vrr_desired: Option<bool>,
    /// Last `ProtocolState::gamma_generation` synced to this CRTC (`u64::MAX` forces initial sync).
    gamma_generation: u64,
    /// Whether this CRTC accepted hardware 16-bit gamma LUT programming via `drm.set_gamma`.
    hw_gamma_supported: bool,
}

/// What a monitor gets from its display controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    /// A picture.
    On,
    /// Nothing, so that it goes to sleep. The next frame turns the controller on again.
    Off,
}

impl ActiveCrtc {
    /// The screen was given a frame (`true`), or nothing is on its way there anymore.
    fn set_waiting_vblank(&mut self, waiting: bool) {
        self.waiting_vblank = waiting;
        crate::held_pictures::frame_under_way(&self.output, waiting);
    }

    /// Whether the next frame can't be drawn yet: the last one isn't on the screen, or a picture for it isn't finished.
    fn has_to_wait(&self, state: &NeoDeskComp) -> bool {
        self.waiting_vblank || state.waits_for_a_picture(&self.output)
    }

    /// Stop the signal to the monitor. The last frame must have arrived (`waiting_vblank`).
    fn turn_off(&mut self) {
        self.pending_redraw = false;
        if std::mem::replace(&mut self.signal, Signal::Off) == Signal::Off {
            return;
        }
        self.pending_buffers.clear();
        if let Err(err) = self.drm_output.with_compositor(DrmCompositor::clear) {
            log_drm(&format!("{} could not be turned off: {err}", self.connector_name));
        }
    }
}

/// Apply the active Night Light gamma LUT (or reset to linear identity when cleared) on one DRM CRTC.
///
/// Updates `active.hw_gamma_supported`: real hardware GPUs (Intel, AMD, NVIDIA) apply lossless 16-bit
/// CRTC LUTs with zero frame overhead; display-only drivers lacking CRTC gamma (e.g. `DisplayLink` `evdi`)
/// automatically fall back to a soft warm overlay element in [`build_output_elements`].
fn sync_crtc_gamma(device: &DrmDevice, crtc_handle: crtc::Handle, active: &mut ActiveCrtc, state: &NeoDeskComp) {
    let target_gen = state.protocols.gamma_generation;
    if active.gamma_generation == target_gen {
        return;
    }
    active.gamma_generation = target_gen;
    let gamma_len = device.get_crtc(crtc_handle).map_or(0, |info| usize::try_from(info.gamma_length()).unwrap_or(0));
    if gamma_len < 2 {
        active.hw_gamma_supported = false;
        return;
    }
    let (r, g, b) = match state.protocols.output_gamma.get(&active.connector_name) {
        Some(lut) => crate::protocols::resample_gamma_lut(lut, gamma_len),
        None => crate::protocols::identity_gamma_lut(gamma_len),
    };
    match device.set_gamma(crtc_handle, &r, &g, &b) {
        Ok(()) => active.hw_gamma_supported = true,
        Err(err) => {
            if active.hw_gamma_supported {
                log_drm(&format!(
                    "hardware gamma LUT unavailable on {} (len={gamma_len}): {err}; using warm tint fallback",
                    active.connector_name
                ));
            }
            active.hw_gamma_supported = false;
        }
    }
}

/// Maximum time to wait for a kernel page-flip `VBlank` event before recovering a stalled USB/DisplayLink/MST CRTC.
const VBLANK_WATCHDOG: std::time::Duration = std::time::Duration::from_millis(250);
/// Consecutive `VBlank` watchdog timeouts after which a wedged CRTC is torn down and relit cleanly.
const VBLANK_TIMEOUTS_BEFORE_RESET: u32 = 6;
/// Consecutive refused frames after which an output is torn down and lit again from scratch.
const FAILED_FRAMES_BEFORE_RESET: u32 = 30;

/// What the persistent page-flip watchdog timer does when it expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchdogAction {
    /// No output is waiting for a page flip; drop the timer so idle stays at 0 Hz.
    Disarm,
    /// At least one in-flight flip is still within `limit`; wake again when it would expire.
    Wait(std::time::Duration),
    /// At least one in-flight flip exceeded `limit`; recover stalled outputs now.
    Recover,
}

fn vblank_watchdog_decision(
    earliest_submitted: Option<std::time::Instant>,
    now: std::time::Instant,
    limit: std::time::Duration,
) -> WatchdogAction {
    let Some(submitted) = earliest_submitted else {
        return WatchdogAction::Disarm;
    };
    let elapsed = now.saturating_duration_since(submitted);
    if elapsed >= limit {
        WatchdogAction::Recover
    } else {
        WatchdogAction::Wait(limit.saturating_sub(elapsed).max(std::time::Duration::from_millis(1)))
    }
}

/// Event-loop poll timeout for the bare-metal DRM loop.
///
/// Waiting on a healthy kernel page flip intentionally returns `None`: stalled flips are watched by
/// a single persistent `calloop::timer::Timer`, so steady-state rendering sleeps in
/// `event_loop.dispatch(None, ...)` without re-arming a kernel `timerfd` on every commit (#520).
fn drm_dispatch_timeout(has_greeter: bool, state: &mut NeoDeskComp) -> Option<std::time::Duration> {
    let needs_frame_tick = has_greeter
        || state.needs_redraw
        || state.has_pending_tile_locations()
        || state.has_active_window_transitions()
        || !state.protocols.pending_captures.is_empty()
        || !state.pending_file_captures.is_empty()
        || !state.protocols.pending_screencopies.is_empty();
    needs_frame_tick.then_some(crate::FRAME_INTERVAL)
}

/// Return `true` when the kernel DRM connector has the `"non-desktop"` property set to non-zero
/// (characteristic of direct-mode VR headsets such as Valve Index, HTC Vive, Bigscreen Beyond, and PSVR2).
fn connector_is_non_desktop(device: &DrmDevice, conn: connector::Handle) -> bool {
    property_of(device, conn, "non-desktop").is_ok_and(|found| found.is_some_and(|(_, value)| value != 0))
}

/// The screens that `NeoDesk` lights when it starts: a monitor is there, and the user hasn't turned it off. When every
/// one was turned off, all of them, because one is lit anyway.
fn screens_to_light(
    device: &DrmDevice,
    other_gpu_names: &HashSet<String>,
    monitors: &MonitorStore,
) -> Vec<connector::Handle> {
    let connectors = device.resource_handles().map_or_default(|res| res.connectors().to_vec());
    let (on, off): (Vec<_>, Vec<_>) = connectors
        .into_iter()
        .filter_map(|conn| device.get_connector(conn, false).ok())
        .filter(|info| info.state() == ConnectorState::Connected && !connector_is_non_desktop(device, info.handle()))
        .partition(|info| {
            let name =
                disambiguate_connector_name(&connector_name(info.interface(), info.interface_id()), other_gpu_names);
            let edid = read_connector_edid(device, info.handle()).map_or_else(String::new, |edid| edid.id_string());
            monitors.find(&name, &edid).is_none_or(|saved| saved.config.enabled)
        });
    let screens = if on.is_empty() { off } else { on };
    screens.iter().map(connector::Info::handle).collect()
}

/// Everything on `gpu` that another program drives at the moment, by its number.
fn lent_parts(gpu: &GpuDevice, state: &NeoDeskComp) -> HashSet<u32> {
    let leases = state.active_drm_leases.get(&gpu.primary_node).into_iter().flatten();
    leases
        .flat_map(|lease| {
            let connectors = lease.connectors().map(|&c| u32::from(c));
            let crtcs = lease.crtcs().map(|&c| u32::from(c));
            connectors.chain(crtcs).chain(lease.planes().map(|&p| u32::from(p)))
        })
        .collect()
}

/// Format a human-readable VR headset / non-desktop connector description from EDID metadata.
#[must_use]
pub fn non_desktop_connector_description(name: &str, edid: Option<&EdidInfo>) -> String {
    let label = edid.map(EdidInfo::description);
    match label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(desc) => format!("{desc} ({name})"),
        None => format!("Direct-Mode Display ({name})"),
    }
}

/// One physical DRM GPU card managed by the bare-metal backend.
struct GpuDevice {
    /// Primary modesetting DRM node (`/dev/dri/card*`) used for `wp_drm_lease_device_v1`.
    primary_node: DrmNode,
    render_node: DrmNode,
    /// Target scanout node passed to `GpuManager::renderer`; equals `render_node` on normal GPUs and
    /// points to the display-only node (e.g. `vkms` / `evdi` `kms_swrast`) when cross-GPU blit is needed
    /// (such as NVIDIA `renderD*` rendering natively in tiled VRAM and blitting to `vkms` linear scanout).
    target_node: DrmNode,
    /// True for display-only secondary DRM drivers (`DisplayLink` `evdi`, USB `udl`, `vkms`, etc.) that read
    /// scanout framebuffers linearly on the CPU over cross-GPU PRIME: forces linear-only formats,
    /// software-composited cursor (`FrameFlags::empty()`), and explicit GPU fence sync before flip.
    display_only: bool,
    /// Renderer-importable `(fourcc, modifier)` pairs used to intersect primary-plane scanout tranches.
    render_formats: Vec<Format>,
    output_manager: DrmOutMgr,
    crtcs: HashMap<crtc::Handle, ActiveCrtc>,
    /// Connected `non-desktop` VR HMD connectors advertised on `wp_drm_lease_device_v1`.
    leasable_connectors: HashSet<connector::Handle>,
    /// Connectors where every mode failed: not retried until they disconnect (or the session reactivates).
    failed_connectors: HashSet<String>,
    /// Window decoration shaders compiled on this GPU (`None` until the first frame, or if the driver refused).
    shaders: Option<Shaders>,
    /// Whether compiling the shaders already failed (logged once; windows are then drawn undecorated).
    shaders_failed: bool,
}

/// Runtime state shared across `calloop` callbacks inside [`run_drm`].
struct DrmRuntime {
    session: LibSeatSession,
    gpu_manager: GpuManager<GbmMultiBackend>,
    /// Primary hardware render GPU (`renderD*` + its `GbmDevice` + DMA-BUF formats) used as fallback
    /// renderer for display-only secondary DRM nodes (`DisplayLink` `evdi`, USB `udl`, docks, eGPUs).
    primary_render: Option<(DrmNode, GbmDevice<DrmDeviceFd>, Vec<Format>)>,
    devices: HashMap<u64, GpuDevice>,
    caches: RenderCaches,
    keyboards: Vec<InputDevice>,
    pointers: Vec<InputDevice>,
    tablets: Vec<InputDevice>,
    input_generation: u64,
    last_leds: Option<Led>,
    active: bool,
    /// Whether the single persistent page-flip watchdog `calloop::timer::Timer` is currently armed.
    vblank_watchdog_armed: bool,
}

impl DrmRuntime {
    /// Obtain a single-GPU renderer when `render_node == target_node`, or a cross-GPU `MultiRenderer`
    /// that renders natively on `render_node` (e.g. NVIDIA L40S tiled VRAM) and blits cleanly into
    /// `target_node`'s scanout buffer (e.g. `vkms` / `DisplayLink` `evdi`).
    fn renderer_for<'a>(
        gpu_manager: &'a mut GpuManager<GbmMultiBackend>,
        render_node: &DrmNode,
        target_node: &DrmNode,
    ) -> Result<DrmRenderer<'a>, smithay::backend::renderer::multigpu::Error<GbmMultiBackend, GbmMultiBackend>> {
        if render_node == target_node {
            gpu_manager.single_renderer(render_node)
        } else {
            gpu_manager.renderer(render_node, target_node, Fourcc::Abgr8888)
        }
    }

    /// Synchronise hardware keyboard LEDs (`Caps Lock`, `Num Lock`) from current XKB modifier state.
    fn sync_keyboard_leds(&mut self, state: &NeoDeskComp, force: bool) {
        let mut leds = Led::empty();
        if let Some(kbd) = state.seat.get_keyboard() {
            let mods = kbd.modifier_state();
            if mods.caps_lock {
                leds |= Led::CAPSLOCK;
            }
            if mods.num_lock {
                leds |= Led::NUMLOCK;
            }
        }
        if !force && self.last_leds == Some(leds) {
            return;
        }
        self.last_leds = Some(leds);
        for dev in &mut self.keyboards {
            dev.led_update(leds);
        }
    }
    #[allow(clippy::too_many_lines)] // DRM/GBM/EGL primary + cross-GPU PRIME secondary setup + VBlank handler
    fn open_gpu(runtime: &Rc<RefCell<Self>>, dev_id: u64, path: &Path, state: &mut NeoDeskComp) -> Result<(), String> {
        let mut rt = runtime.borrow_mut();
        if rt.devices.contains_key(&dev_id) {
            return Ok(());
        }
        let node = DrmNode::from_path(path).map_err(|err| format!("DRM node {}: {err}", path.display()))?;
        let raw_fd = rt
            .session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|err| format!("libseat open {}: {err}", path.display()))?;
        let device_fd = DrmDeviceFd::new(DeviceFd::from(raw_fd));
        let syncobj_fd = device_fd.clone();
        let (mut drm_device, notifier) =
            DrmDevice::new(device_fd.clone(), false).map_err(|err| format!("DrmDevice {}: {err}", path.display()))?;
        let screens = screens_to_light(&drm_device, &rt.screen_names_except(dev_id), &state.monitor_store);
        match keep_screens_on(&drm_device, &HashSet::new(), |screen, _| screens.contains(&screen)) {
            Ok(kept) => log_drm(&format!("{}: screens that stay on: {}", path.display(), kept.len())),
            Err(err) => {
                log_drm(&format!("{}: every screen is switched off first: {err}", path.display()));
                drm_device.reset_state().map_err(|err| format!("DrmDevice {}: {err}", path.display()))?;
            }
        }
        let gbm = GbmDevice::new(device_fd).map_err(|err| format!("GbmDevice {}: {err}", path.display()))?;

        let sw_fallback = std::env::var("NEODESK_SW_RENDER_FALLBACK").is_ok_and(|v| v == "1");
        let own_render_node = if sw_fallback {
            None
        } else {
            node.node_with_type(smithay::backend::drm::NodeType::Render).and_then(Result::ok)
        };
        let own_egl_ok = own_render_node
            .and_then(|rn| rt.gpu_manager.as_mut().add_node(rn, gbm.clone()).ok().map(|()| rn))
            .or_else(|| {
                // Only fall back to trying the primary node itself for EGL when no primary render GPU exists yet
                // (e.g. simpledrm/llvmpipe environments). Secondary display-only cards like DisplayLink (`evdi`)
                // or USB (`udl`) should skip llvmpipe and render on the hardware primary GPU via cross-GPU PRIME.
                if rt.primary_render.is_none() {
                    rt.gpu_manager.as_mut().add_node(node, gbm.clone()).ok().map(|()| node)
                } else {
                    None
                }
            });

        let (render_node, target_node, display_only, allocator, exporter, render_formats) = if let Some(rn) = own_egl_ok
        {
            let formats: Vec<_> = {
                let renderer = rt
                    .gpu_manager
                    .single_renderer(&rn)
                    .map_err(|err| format!("GPU renderer {}: {err}", path.display()))?;
                let formats: Vec<_> = renderer.dmabuf_formats().into_iter().collect();
                if state.dmabuf_global.is_none() && !formats.is_empty() {
                    let global = match DmabufFeedbackBuilder::new(rn.dev_id(), formats.clone()).build() {
                        Ok(feedback) => state
                            .dmabuf_state
                            .create_global_with_default_feedback::<NeoDeskComp>(&state.display_handle, &feedback),
                        Err(_) => {
                            state.dmabuf_state.create_global::<NeoDeskComp>(&state.display_handle, formats.clone())
                        }
                    };
                    state.dmabuf_global = Some(global);
                }
                if state.drm_syncobj_state.is_none()
                    && smithay::wayland::drm_syncobj::supports_syncobj_eventfd(&syncobj_fd)
                {
                    state.drm_syncobj_state = Some(smithay::wayland::drm_syncobj::DrmSyncobjState::new::<NeoDeskComp>(
                        &state.display_handle,
                        syncobj_fd.clone(),
                    ));
                    log_drm(&format!("explicit sync (wp_linux_drm_syncobj_v1) enabled on {}", path.display()));
                }
                formats
            };
            if rt.primary_render.is_none() {
                rt.primary_render = Some((rn, gbm.clone(), formats.clone()));
            }
            let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
            let exporter = GbmFramebufferExporter::new(gbm.clone(), rn.into());
            // Under software-renderer VM fallback (`vmwgfx` / 3D off), disable hardware cursor planes
            // and keep scanout buffers strictly linear so the cursor never turns invisible or corrupt.
            (rn, rn, sw_fallback, allocator, exporter, formats)
        } else if let Some((primary_rn, primary_gbm, primary_formats)) = rt.primary_render.clone() {
            // Display-only secondary DRM device (`vkms`, DisplayLink `evdi`, USB `udl`, BMC VGA):
            // First try registering the display node itself with `GpuManager` (e.g. `kms_swrast` on `vkms`)
            // so `MultiRenderer::renderer(&primary_rn, &node, Fourcc::Abgr8888)` renders natively on the
            // primary hardware GPU (including NVIDIA tiled VRAM where linear FBO binding is unsupported) and
            // blits into `node`'s own linear scanout buffers. Fall back to single-node linear PRIME if the
            // display node cannot host an EGL context.
            if rt.gpu_manager.as_mut().add_node(node, gbm.clone()).is_ok() {
                log_drm(&format!(
                    "opened display-only DRM {} via cross-GPU MultiRenderer ({primary_rn} -> {node})",
                    path.display()
                ));
                let target_formats: Vec<Format> = rt.gpu_manager.single_renderer(&node).ok().map_or_default(|r| {
                    r.dmabuf_formats()
                        .into_iter()
                        .filter(|f| matches!(f.modifier, Modifier::Linear | Modifier::Invalid))
                        .collect()
                });
                let formats = if target_formats.is_empty() {
                    SUPPORTED_FORMATS
                        .into_iter()
                        .flat_map(|code| {
                            [Format { code, modifier: Modifier::Linear }, Format { code, modifier: Modifier::Invalid }]
                        })
                        .collect()
                } else {
                    target_formats
                };
                let allocator = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
                let exporter = GbmFramebufferExporter::new(gbm.clone(), node.into());
                (primary_rn, node, true, allocator, exporter, formats)
            } else {
                log_drm(&format!(
                    "opened display-only DRM {} via primary GPU {primary_rn} (cross-GPU linear PRIME)",
                    path.display()
                ));
                let linear_formats: Vec<Format> = primary_formats
                    .into_iter()
                    .filter(|f| matches!(f.modifier, Modifier::Linear | Modifier::Invalid))
                    .collect();
                let formats = if linear_formats.is_empty() {
                    SUPPORTED_FORMATS
                        .into_iter()
                        .flat_map(|code| {
                            [Format { code, modifier: Modifier::Linear }, Format { code, modifier: Modifier::Invalid }]
                        })
                        .collect()
                } else {
                    linear_formats
                };
                // Use `RENDERING` without `GBM_BO_USE_LINEAR` because `render_formats` already constrains the
                // allocator to `Modifier::Linear` (NVIDIA's `gbm_bo_create_with_modifiers2` returns `EINVAL`
                // when `GBM_BO_USE_LINEAR` is combined with an explicit modifiers list).
                let allocator = GbmAllocator::new(primary_gbm, GbmBufferFlags::RENDERING);
                let exporter = GbmFramebufferExporter::new(gbm.clone(), NodeFilter::None);
                (primary_rn, primary_rn, true, allocator, exporter, formats)
            }
        } else {
            return Err(format!("DRM {} has no render node and no primary GPU available", path.display()));
        };

        let cursor_gbm = if display_only { None } else { Some(gbm) };
        let output_manager = DrmOutputManager::new(
            drm_device,
            allocator,
            exporter,
            cursor_gbm,
            SUPPORTED_FORMATS,
            render_formats.clone(),
        );

        let gpu = GpuDevice {
            primary_node: node,
            render_node,
            target_node,
            display_only,
            render_formats,
            output_manager,
            crtcs: HashMap::new(),
            leasable_connectors: HashSet::new(),
            failed_connectors: HashSet::new(),
            shaders: None,
            shaders_failed: false,
        };
        if !display_only
            && !state.drm_lease_states.contains_key(&node)
            && let Ok(lease_state) =
                DrmLeaseState::new_with_filter::<NeoDeskComp, _>(&state.display_handle, &node, |client| {
                    client.get_data::<crate::state::ClientState>().is_none_or(|d| !d.is_sandboxed())
                })
        {
            state.drm_lease_states.insert(node, lease_state);
            log_drm(&format!("DRM lease device (wp_drm_lease_device_v1) advertised for {}", path.display()));
        }
        if state.drm_lease_request_fn.is_none() {
            let rt_lease = Rc::downgrade(runtime);
            state.drm_lease_request_fn = Some(Box::new(move |lease_node: DrmNode, req: DrmLeaseRequest| {
                let Some(rt_rc) = rt_lease.upgrade() else {
                    return Err(LeaseRejected::default());
                };
                let rt = rt_rc.borrow();
                let Some(gpu) = rt.devices.values().find(|g| g.primary_node == lease_node) else {
                    return Err(LeaseRejected::default());
                };
                let drm_dev = gpu.output_manager.device();
                let Ok(res) = drm_dev.resource_handles() else {
                    return Err(LeaseRejected::default());
                };
                let mut builder = DrmLeaseBuilder::new(drm_dev);
                let mut claimed_crtcs: HashSet<crtc::Handle> = gpu.crtcs.keys().copied().collect();
                for conn in req.connectors {
                    if !gpu.leasable_connectors.contains(&conn) {
                        return Err(LeaseRejected::default());
                    }
                    let Ok(info) = drm_dev.get_connector(conn, false) else {
                        return Err(LeaseRejected::default());
                    };
                    let Some(crtc_handle) =
                        pick_connector_crtc(&gpu.output_manager, &res, &info, &claimed_crtcs, &gpu.crtcs)
                    else {
                        return Err(LeaseRejected::default());
                    };
                    let Ok(planes) = drm_dev.planes(&crtc_handle) else {
                        return Err(LeaseRejected::default());
                    };
                    let Some((plane_handle, claim)) = planes
                        .primary
                        .iter()
                        .find_map(|p| drm_dev.claim_plane(p.handle, crtc_handle).map(|c| (p.handle, c)))
                    else {
                        return Err(LeaseRejected::default());
                    };
                    claimed_crtcs.insert(crtc_handle);
                    builder.add_connector(conn);
                    builder.add_crtc(crtc_handle);
                    builder.add_plane(plane_handle, claim);
                }
                Ok(builder)
            }));
        }
        rt.devices.insert(dev_id, gpu);
        rt.scan_connectors(dev_id, state);
        drop(rt);

        // Register real kernel VBlank page-flip completion handler for THIS GPU/CRTC on the main calloop.
        let rt_vblank = Rc::downgrade(runtime);
        let _ = state.loop_handle.insert_source(notifier, move |event, meta, comp| {
            if let Some(rt_rc) = rt_vblank.upgrade() {
                let mut rt = rt_rc.borrow_mut();
                match event {
                    DrmEvent::VBlank(crtc_handle) => {
                        let mut finished_output: Option<Output> = None;
                        let mut finished_feedback: Option<(OutputPresentationFeedback, bool)> = None;
                        let mut needs_next_frame = false;
                        if let Some(gpu) = rt.devices.get_mut(&dev_id)
                            && let Some(active) = gpu.crtcs.get_mut(&crtc_handle)
                        {
                            let _ = active.drm_output.frame_submitted();
                            active.pending_buffers.clear();
                            active.set_waiting_vblank(false);
                            active.vblank_submitted_at = None;
                            active.vblank_timeouts = 0;
                            let vrr = active.vrr_desired.unwrap_or(false);
                            if let Some(fb) = active.pending_presentation.take() {
                                finished_feedback = Some((fb, vrr));
                            }
                            finished_output = Some(active.output.clone());
                            needs_next_frame = active.pending_redraw;
                        }
                        drop(rt);
                        if let Some(output) = finished_output {
                            if let Some((feedback, vrr)) = finished_feedback {
                                deliver_presentation_feedback(feedback, &output, *meta, vrr);
                            }
                            // Deliver VSync-aligned frame callbacks right on page-flip completion so active
                            // video playback, animations, and scrolling stay locked to this monitor's refresh.
                            comp.send_output_frames(&output);
                        }
                        if needs_next_frame {
                            comp.needs_redraw = true;
                        }
                    }
                    DrmEvent::Error(_) => {
                        if let Some(gpu) = rt.devices.get_mut(&dev_id) {
                            for active in gpu.crtcs.values_mut() {
                                let _ = active.drm_output.frame_submitted();
                                active.pending_buffers.clear();
                                active.set_waiting_vblank(false);
                                active.vblank_submitted_at = None;
                                if let Some(mut fb) = active.pending_presentation.take() {
                                    fb.discarded();
                                }
                                active.pending_redraw = true;
                            }
                        }
                        comp.needs_redraw = true;
                    }
                }
            }
        });
        Ok(())
    }

    fn scan_connectors(&mut self, dev_id: u64, state: &mut NeoDeskComp) {
        // Paused means not DRM master, so every modeset would fail; the reactivation scan retries instead.
        if !self.active {
            return;
        }
        let other_gpu_names = self.screen_names_except(dev_id);
        let Some(gpu) = self.devices.get_mut(&dev_id) else {
            return;
        };
        let Ok(res) = gpu.output_manager.device().resource_handles() else {
            return;
        };

        let mut used_crtcs: HashSet<crtc::Handle> = gpu.crtcs.keys().copied().collect();
        if let Some(leases) = state.active_drm_leases.get(&gpu.primary_node) {
            for lease in leases {
                used_crtcs.extend(lease.crtcs().copied());
            }
        }
        let mut still_connected: HashSet<String> = HashSet::new();
        let mut disconnected: HashSet<String> = HashSet::new();
        let mut connected_leasable: HashSet<connector::Handle> = HashSet::new();
        // A connector is driven by at most one CRTC: drop any duplicate entry before lighting anything.
        dedupe_connectors(gpu, state);
        for &conn_handle in res.connectors() {
            let Ok(info) = gpu.output_manager.device().get_connector(conn_handle, true) else {
                continue;
            };
            let existing_name =
                gpu.crtcs.values().find(|active| active.connector == conn_handle).map(|a| a.connector_name.clone());
            let resolved_name = existing_name.clone().unwrap_or_else(|| {
                disambiguate_connector_name(&connector_name(info.interface(), info.interface_id()), &other_gpu_names)
            });
            if info.state() != ConnectorState::Connected {
                disconnected.insert(resolved_name);
                continue;
            }
            if connector_is_non_desktop(gpu.output_manager.device(), conn_handle) {
                connected_leasable.insert(conn_handle);
                if gpu.leasable_connectors.insert(conn_handle)
                    && let Some(lease_state) = state.drm_lease_states.get_mut(&gpu.primary_node)
                {
                    let edid = read_connector_edid(gpu.output_manager.device(), conn_handle);
                    let desc = non_desktop_connector_description(&resolved_name, edid.as_ref());
                    lease_state.add_connector::<NeoDeskComp>(conn_handle, resolved_name.clone(), desc.clone());
                    log_drm(&format!("advertised non-desktop VR headset connector {resolved_name}: {desc}"));
                }
                continue;
            }
            if existing_name.is_some() {
                still_connected.insert(resolved_name);
                continue; // already lit: never light the same connector on a second CRTC
            }
            let candidates = ordered_mode_candidates_for_connector(&resolved_name, &mode_summaries(info.modes()));
            if candidates.is_empty() {
                continue;
            }
            let early_name = resolved_name;
            still_connected.insert(early_name.clone());
            if state.disabled_outputs.contains_key(&early_name) {
                continue; // turned off by the user: keep its CRTC dark until re-enabled
            }
            if gpu.failed_connectors.contains(&early_name) {
                continue; // already known unlightable: one log line per plug, not one per udev event
            }

            let Some(crtc_handle) = pick_connector_crtc(&gpu.output_manager, &res, &info, &used_crtcs, &gpu.crtcs)
            else {
                continue;
            };
            if gpu.crtcs.contains_key(&crtc_handle) {
                continue;
            }

            let name = early_name;
            let Ok(mut renderer) = Self::renderer_for(&mut self.gpu_manager, &gpu.render_node, &gpu.target_node) else {
                continue;
            };
            let lit = light_connector(gpu, &mut renderer, state, conn_handle, crtc_handle, &info, &name);
            if lit {
                used_crtcs.insert(crtc_handle);
            }
            finish_connector(gpu, &name, lit);
        }
        gpu.failed_connectors.retain(|name| still_connected.contains(name));
        let withdrawn_leasable: Vec<connector::Handle> =
            gpu.leasable_connectors.iter().copied().filter(|c| !connected_leasable.contains(c)).collect();
        for conn in withdrawn_leasable {
            gpu.leasable_connectors.remove(&conn);
            if let Some(lease_state) = state.drm_lease_states.get_mut(&gpu.primary_node) {
                lease_state.withdraw_connector(conn);
            }
        }
        remove_unplugged(gpu, &disconnected, state);
        // MST connectors (a dock's monitor) are destroyed outright on unplug or re-enumeration: an output whose
        // connector no longer exists is gone too, so its CRTC is freed for the connector that replaced it.
        if !res.connectors().is_empty() {
            remove_vanished(gpu, res.connectors(), state);
        }
    }

    /// Apply hardware monitor changes queued by `ConfigureMonitor` IPC (mode switches, CRTC tear-down on disable,
    /// and re-lighting on enable).
    fn apply_monitor_changes(&mut self, state: &mut NeoDeskComp) {
        if !self.active || state.pending_drm_monitor_changes.is_empty() {
            return;
        }
        let changes = std::mem::take(&mut state.pending_drm_monitor_changes);
        let mut rescan_all = false;
        for change in changes {
            match change {
                DrmMonitorChange::Disable { name } => {
                    for gpu in self.devices.values_mut() {
                        let target: Option<crtc::Handle> =
                            gpu.crtcs.iter().find(|(_, active)| active.connector_name == name).map(|(h, _)| *h);
                        if let Some(crtc_handle) = target
                            && let Some(removed) = gpu.crtcs.remove(&crtc_handle)
                        {
                            log_drm(&format!("disabled {name}; releasing its CRTC"));
                            drop(removed);
                        }
                    }
                }
                DrmMonitorChange::Enable { name } => {
                    for gpu in self.devices.values_mut() {
                        gpu.failed_connectors.remove(&name);
                    }
                    rescan_all = true;
                }
                DrmMonitorChange::SetMode { name, mode } => {
                    if self.apply_set_mode(state, &name, mode) {
                        rescan_all = true;
                    }
                }
            }
        }
        if rescan_all {
            let dev_ids: Vec<u64> = self.devices.keys().copied().collect();
            for dev_id in dev_ids {
                self.scan_connectors(dev_id, state);
            }
        }
    }

    /// Switch an active connector to `mode`, passing live output elements so modifier fallbacks never blank, and
    /// return `true` when `use_mode` failed and the CRTC was torn down for a clean rescan.
    fn apply_set_mode(&mut self, state: &mut NeoDeskComp, name: &str, mode: WireMode) -> bool {
        let mut needs_rescan = false;
        for gpu in self.devices.values_mut() {
            let Some((crtc_handle, connector_handle)) =
                gpu.crtcs.iter().find(|(_, active)| active.connector_name == name).map(|(h, a)| (*h, a.connector))
            else {
                continue;
            };
            let Ok(info) = gpu.output_manager.device().get_connector(connector_handle, false) else {
                continue;
            };
            let Some(drm_mode) = find_drm_mode(info.modes(), mode) else {
                log_drm(&format!(
                    "requested mode {}x{}@{:.2} not found on {name}",
                    mode.width, mode.height, mode.refresh_hz
                ));
                continue;
            };
            let Ok(mut renderer) = Self::renderer_for(&mut self.gpu_manager, &gpu.render_node, &gpu.target_node) else {
                continue;
            };
            let clear = Color32F::from(if state.is_locked() { LOCKED_BLACK_RGBA } else { state.effects.backdrop_rgba });
            let mut render_elements: DrmOutputRenderElements<DrmRenderer<'_>, RelocateRenderElement<DrmElement<'_>>> =
                DrmOutputRenderElements::with_capacity(gpu.crtcs.len());
            for (&h, other) in &gpu.crtcs {
                let (elems, _cursor_count, _scanout) =
                    build_output_elements(state, &other.output, gpu.shaders.as_ref(), &mut self.caches, &mut renderer);
                render_elements.add_output(&h, clear, elems);
            }
            let switched = gpu
                .crtcs
                .get_mut(&crtc_handle)
                .map(|active| active.drm_output.use_mode(drm_mode, &mut renderer, &render_elements));
            match switched {
                Some(Ok(())) => {
                    if let Some(active) = gpu.crtcs.get_mut(&crtc_handle) {
                        active.pending_buffers.clear();
                        active.set_waiting_vblank(false);
                        active.vblank_submitted_at = None;
                        active.vblank_timeouts = 0;
                        if let Some(mut fb) = active.pending_presentation.take() {
                            fb.discarded();
                        }
                        active.pending_redraw = true;
                        active.failed_frames = 0;
                    }
                    log_drm(&format!(
                        "switched {name} to {}x{}@{}Hz",
                        drm_mode.size().0,
                        drm_mode.size().1,
                        drm_mode.vrefresh()
                    ));
                    state.needs_redraw = true;
                }
                Some(Err(err)) => {
                    log_drm(&format!(
                        "use_mode {}x{}@{}Hz failed on {name}: {err:?}; relighting CRTC",
                        drm_mode.size().0,
                        drm_mode.size().1,
                        drm_mode.vrefresh()
                    ));
                    if let Some(removed) = gpu.crtcs.remove(&crtc_handle) {
                        state.remove_output(&removed.connector_name);
                        drop(removed);
                    }
                    gpu.failed_connectors.remove(name);
                    needs_rescan = true;
                }
                None => {}
            }
        }
        needs_rescan
    }

    #[allow(clippy::too_many_lines)] // multi-GPU per-CRTC DRM frame submission & screencopy loop
    fn render_all(&mut self, state: &mut NeoDeskComp) {
        if !self.active {
            crate::capture_render::fail_pending_captures(state, "DRM session inactive");
            crate::capture_render::fail_pending_file_captures(state, "DRM session inactive");
            crate::capture_render::fail_pending_screencopies(state, "DRM session inactive");
            return;
        }
        // Always refuse queued captures immediately while locked, even if every CRTC is waiting for vblank.
        let _ = crate::capture_render::fail_if_locked(state);
        // Keep DRM frames ticking at monitor refresh rate ONLY while a smooth window transition is in flight (`H190`).
        let animating_windows = state.has_active_window_transitions();
        self.caches
            .resize_snapshots
            .retain(|addr, _| state.windows.iter().any(|m| m.address == *addr && m.transition.is_some()));
        if state.needs_redraw || animating_windows {
            for gpu in self.devices.values_mut() {
                for active in gpu.crtcs.values_mut() {
                    active.pending_redraw = true;
                }
            }
            state.needs_redraw = false;
        }
        // Recover any CRTC whose kernel VBlank stalled (e.g. USB DisplayLink hiccup or DP-MST link reset)
        // so an output can never freeze permanently.
        self.recover_stalled_vblanks(std::time::Instant::now(), state);
        let any_crtc_dirty =
            self.devices.values().flat_map(|g| g.crtcs.values()).any(|a| a.pending_redraw && !a.has_to_wait(state));
        if !any_crtc_dirty
            && state.protocols.pending_captures.is_empty()
            && state.pending_file_captures.is_empty()
            && state.protocols.pending_screencopies.is_empty()
        {
            return;
        }
        if self.input_generation != state.input_generation {
            self.input_generation = state.input_generation;
            for dev in &mut self.pointers {
                apply_pointer_prefs(dev, &state.input_prefs);
            }
            for dev in &mut self.tablets {
                apply_tablet_prefs(dev, &state.input_prefs);
            }
        }
        state.game_mode.vrr_active = false;

        let mut captures_pending = !state.protocols.pending_captures.is_empty();
        let mut file_captures_pending = !state.pending_file_captures.is_empty();
        let mut any_renderer = false;
        let mut resets: Vec<(u64, crtc::Handle)> = Vec::new();
        for (dev_id, gpu) in &mut self.devices {
            let Ok(mut renderer) = Self::renderer_for(&mut self.gpu_manager, &gpu.render_node, &gpu.target_node) else {
                continue;
            };
            any_renderer = true;
            if captures_pending {
                crate::capture_render::fulfill_pending_captures(state, &mut renderer);
                captures_pending = false;
            }
            if file_captures_pending {
                crate::capture_render::fulfill_pending_file_captures(state, &mut renderer);
                file_captures_pending = false;
            }
            if gpu.shaders.is_none() && !gpu.shaders_failed {
                match Shaders::compile(renderer.as_mut()) {
                    Ok(shaders) => gpu.shaders = Some(shaders),
                    Err(err) => {
                        gpu.shaders_failed = true;
                        log_drm(&format!("window decoration shaders failed to compile: {err:?}"));
                    }
                }
            }
            let mut gpu_resets: Vec<crtc::Handle> = Vec::new();
            for (crtc_handle, active) in &mut gpu.crtcs {
                if active.has_to_wait(state) {
                    continue;
                }
                if state.protocols.is_output_powered_off(&active.output.name()) {
                    active.turn_off();
                    continue;
                }
                if std::mem::replace(&mut active.signal, Signal::On) == Signal::Off {
                    active.pending_redraw = true;
                    active.gamma_generation = u64::MAX; // not every driver keeps the colors over this
                }
                let prev_hw_gamma = active.hw_gamma_supported;
                sync_crtc_gamma(gpu.output_manager.device(), *crtc_handle, active, state);
                if prev_hw_gamma != active.hw_gamma_supported {
                    active.pending_redraw = true;
                }
                let has_screencopy =
                    state.protocols.pending_screencopies.iter().any(|p| p.output_name == active.connector_name);
                if !active.pending_redraw && !has_screencopy {
                    continue;
                }
                active.pending_redraw = false;
                let (mut elements, mut cursor_count, direct_scanout_window) =
                    build_output_elements(state, &active.output, gpu.shaders.as_ref(), &mut self.caches, &mut renderer);
                let mut sw_gamma_overlay = false;
                // DisplayLink / virtual CRTCs without hardware gamma LUTs receive a warm software tint overlay.
                if !active.hw_gamma_supported
                    && !state.is_locked()
                    && let Some(lut) = state.protocols.output_gamma.get(&active.connector_name)
                    && let Some(rgba) = crate::protocols::gamma_fallback_tint_rgba(lut)
                    && let Some(mode) = active.output.current_mode()
                {
                    let buf = SolidColorBuffer::new(
                        mode.size.to_f64().to_logical(active.output.current_scale().fractional_scale()).to_i32_round(),
                        Color32F::from(premultiplied(rgba)),
                    );
                    let tint = SolidColorRenderElement::from_buffer(
                        &buf,
                        smithay::utils::Point::from((0, 0)),
                        active.output.current_scale().fractional_scale(),
                        1.0,
                        Kind::Unspecified,
                    );
                    elements.insert(
                        0,
                        RelocateRenderElement::from_element(DrmElement::Solid(tint), (0, 0), Relocate::Relative),
                    );
                    cursor_count += 1;
                    sw_gamma_overlay = true;
                }

                let clear =
                    Color32F::from(if state.is_locked() { LOCKED_BLACK_RGBA } else { state.effects.backdrop_rgba });
                let want_vrr = state.game_mode.enabled
                    || state.protocols.vrr_for(&active.output.name())
                    || state.protocols.any_tearing_hint();
                let vrr_ok = active.drm_output.with_compositor(|c| {
                    if active.vrr_desired != Some(want_vrr) {
                        active.vrr_desired = Some(want_vrr);
                        if let Err(err) = c.use_vrr(want_vrr) {
                            log_drm(&format!(
                                "VRR ({want_vrr}) unsupported or refused on {}: {err}",
                                active.connector_name
                            ));
                        }
                    }
                    c.vrr_enabled()
                });
                if vrr_ok {
                    state.game_mode.vrr_active = true;
                }
                let allow_any_scanout =
                    direct_scanout_window || state.game_mode.enabled || state.protocols.any_tearing_hint();
                let frame_flags = drm_frame_flags(gpu.display_only, sw_gamma_overlay, allow_any_scanout);
                match active.drm_output.render_frame(&mut renderer, &elements, clear, frame_flags) {
                    Ok(res) if !res.is_empty => {
                        if (gpu.display_only || res.needs_sync())
                            && let PrimaryPlaneElement::Swapchain(ref element) = res.primary_element
                        {
                            let _ = element.sync.wait();
                        }
                        update_output_dmabuf_feedback(
                            state,
                            &active.output,
                            &res.states,
                            active.dmabuf_feedback.as_ref(),
                        );
                        let feedback = collect_output_presentation_feedback(state, &active.output, &res.states);
                        let frame_buffers = collect_output_buffers(state, &active.output);
                        match active.drm_output.queue_frame(()) {
                            Ok(()) => {
                                active.pending_buffers = frame_buffers;
                                if let Some(mut old_fb) = active.pending_presentation.replace(feedback) {
                                    old_fb.discarded();
                                }
                                active.set_waiting_vblank(true);
                                active.vblank_submitted_at = Some(std::time::Instant::now());
                                active.failed_frames = 0;
                            }
                            Err(err) => {
                                let mut fb = feedback;
                                fb.discarded();
                                note_failed_frame(active, &mut gpu_resets, *crtc_handle, "queue_frame", &err);
                            }
                        }
                    }
                    Ok(_) => active.failed_frames = 0,
                    Err(err) => note_failed_frame(active, &mut gpu_resets, *crtc_handle, "render_frame", &err),
                }
                if !state.protocols.pending_screencopies.is_empty() {
                    crate::capture_render::fulfill_output_screencopies_with_elements(
                        state,
                        &mut renderer,
                        &active.output,
                        &elements,
                        cursor_count,
                        clear,
                    );
                }
                // The page flip tells the programs about the frame when it is done. Without a flip a timer does, at the
                // time of the next refresh, so that the pace is the monitor's in both cases.
                if active.waiting_vblank {
                    state.frame_is_coming(&active.output);
                } else {
                    state.send_output_frames_at_next_refresh(&active.output);
                }
            }
            resets.extend(gpu_resets.into_iter().map(|crtc| (*dev_id, crtc)));
        }
        if !any_renderer {
            crate::capture_render::fail_pending_captures(state, "no DRM renderer available");
            crate::capture_render::fail_pending_file_captures(state, "no DRM renderer available");
            crate::capture_render::fail_pending_screencopies(state, "no DRM renderer available");
        }
        fail_orphaned_screencopies(&self.devices, state);
        // A copy of an output that was waiting for its vblank is answered on the next frame.
        if !state.protocols.pending_screencopies.is_empty() {
            state.needs_redraw = true;
        }
        let live: HashSet<&str> = state.windows.iter().map(|m| m.address.as_str()).collect();
        self.caches.decor.retain(|address, _| live.contains(address.as_str()));
        self.caches.blur.retain(|surface, _| state.display_handle.object_info(surface.clone()).is_ok());
        self.reset_failed_outputs(&resets, state);
    }

    /// The frames that were begun and didn't come about, because there was nothing new to draw or no screen for it.
    fn forget_undrawn_frames(&self, state: &NeoDeskComp) {
        for active in self.devices.values().flat_map(|gpu| gpu.crtcs.values()) {
            if !active.waiting_vblank && !state.has_chosen_picture(&active.output) {
                crate::held_pictures::frame_under_way(&active.output, false);
            }
        }
    }

    fn any_waiting_vblank(&self) -> bool {
        self.devices.values().any(|g| g.crtcs.values().any(|a| a.waiting_vblank))
    }

    fn earliest_vblank_submitted(&self) -> Option<std::time::Instant> {
        self.devices
            .values()
            .flat_map(|g| g.crtcs.values())
            .filter(|a| a.waiting_vblank)
            .filter_map(|a| a.vblank_submitted_at)
            .min()
    }

    fn recover_stalled_vblanks(&mut self, now: std::time::Instant, state: &mut NeoDeskComp) {
        let mut watchdog_resets: Vec<(u64, crtc::Handle)> = Vec::new();
        for (&dev_id, gpu) in &mut self.devices {
            for (&crtc_handle, active) in &mut gpu.crtcs {
                if active.waiting_vblank
                    && active.vblank_submitted_at.is_some_and(|t| now.saturating_duration_since(t) >= VBLANK_WATCHDOG)
                {
                    active.vblank_timeouts = active.vblank_timeouts.saturating_add(1);
                    if active.vblank_timeouts == 1 || active.vblank_timeouts == VBLANK_TIMEOUTS_BEFORE_RESET {
                        log_drm(&format!(
                            "vblank watchdog recovered {} ({} consecutive timeout(s))",
                            active.connector_name, active.vblank_timeouts
                        ));
                    }
                    let _ = active.drm_output.frame_submitted();
                    active.pending_buffers.clear();
                    active.set_waiting_vblank(false);
                    active.vblank_submitted_at = None;
                    if let Some(mut fb) = active.pending_presentation.take() {
                        fb.discarded();
                    }
                    active.pending_redraw = true;
                    if active.vblank_timeouts >= VBLANK_TIMEOUTS_BEFORE_RESET {
                        watchdog_resets.push((dev_id, crtc_handle));
                    }
                }
            }
        }
        if !watchdog_resets.is_empty() {
            self.reset_failed_outputs(&watchdog_resets, state);
        }
    }

    /// Arm the single persistent page-flip watchdog timer once while any output is waiting for a
    /// kernel `VBlank`, leaving it untouched across healthy flips so commits incur zero `timerfd` churn.
    fn arm_vblank_watchdog(runtime: &Rc<RefCell<Self>>, loop_handle: &LoopHandle<'static, NeoDeskComp>) {
        if runtime.borrow().vblank_watchdog_armed {
            return;
        }
        let weak: Weak<RefCell<Self>> = Rc::downgrade(runtime);
        if loop_handle
            .insert_source(Timer::from_duration(VBLANK_WATCHDOG), move |_, (), state| {
                let Some(rt_rc) = weak.upgrade() else {
                    return TimeoutAction::Drop;
                };
                let mut rt = rt_rc.borrow_mut();
                let now = std::time::Instant::now();
                match vblank_watchdog_decision(rt.earliest_vblank_submitted(), now, VBLANK_WATCHDOG) {
                    WatchdogAction::Disarm => {
                        rt.vblank_watchdog_armed = false;
                        TimeoutAction::Drop
                    }
                    WatchdogAction::Wait(remaining) => TimeoutAction::ToDuration(remaining),
                    WatchdogAction::Recover => {
                        rt.recover_stalled_vblanks(now, state);
                        match vblank_watchdog_decision(rt.earliest_vblank_submitted(), now, VBLANK_WATCHDOG) {
                            WatchdogAction::Wait(remaining) => TimeoutAction::ToDuration(remaining),
                            WatchdogAction::Disarm | WatchdogAction::Recover => {
                                rt.vblank_watchdog_armed = false;
                                TimeoutAction::Drop
                            }
                        }
                    }
                }
            })
            .is_ok()
        {
            runtime.borrow_mut().vblank_watchdog_armed = true;
        }
    }

    /// Tear down outputs the kernel kept refusing frames for and light their connectors again from scratch.
    fn reset_failed_outputs(&mut self, resets: &[(u64, crtc::Handle)], state: &mut NeoDeskComp) {
        if resets.is_empty() {
            return;
        }
        let mut devices: Vec<u64> = Vec::new();
        for (dev_id, crtc_handle) in resets {
            let Some(gpu) = self.devices.get_mut(dev_id) else { continue };
            if let Some(removed) = gpu.crtcs.remove(crtc_handle) {
                log_drm(&format!("{} kept refusing frames; relighting it", removed.connector_name));
                gpu.failed_connectors.remove(&removed.connector_name);
                state.remove_output(&removed.connector_name);
                drop(removed);
            }
            if !devices.contains(dev_id) {
                devices.push(*dev_id);
            }
        }
        for dev_id in devices {
            self.scan_connectors(dev_id, state);
        }
        state.needs_redraw = true;
    }

    /// Names of the screens on all graphics devices but `dev_id`.
    fn screen_names_except(&self, dev_id: u64) -> HashSet<String> {
        self.devices
            .iter()
            .filter(|&(&id, _)| id != dev_id)
            .flat_map(|(_, other)| other.crtcs.values().map(|a| a.connector_name.clone()))
            .collect()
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
            let lent = lent_parts(gpu, state);
            let ours = |screen, crtc| gpu.crtcs.get(&crtc).is_some_and(|active| active.connector == screen);
            let kept = keep_screens_on(gpu.output_manager.device(), &lent, ours);
            if let Err(err) = &kept {
                log_drm(&format!("{}: every screen is switched off first: {err}", gpu.primary_node));
            }
            if let Err(err) = gpu.output_manager.lock().activate(kept.is_err()) {
                log_drm(&format!("{} could not be activated: {err}", gpu.primary_node));
            }
            // A connector plugged in while paused was never lit: give it a fresh chance now.
            gpu.failed_connectors.clear();
            for active in gpu.crtcs.values_mut() {
                active.set_waiting_vblank(false);
                active.signal = Signal::On;
                active.gamma_generation = u64::MAX;
                active.vblank_submitted_at = None;
                active.vblank_timeouts = 0;
                if let Some(mut fb) = active.pending_presentation.take() {
                    fb.discarded();
                }
            }
        }
        let device_ids: Vec<u64> = self.devices.keys().copied().collect();
        for dev_id in device_ids {
            self.scan_connectors(dev_id, state);
        }
        self.sync_keyboard_leds(state, true);
        state.notify_user_activity(); // somebody switched to this desktop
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

/// Apply live pointer and touchpad preferences from [`crate::input_prefs::InputPreferences`] to one `libinput`
/// device, logging any driver refusal instead of discarding errors.
fn apply_pointer_prefs(device: &mut InputDevice, prefs: &crate::input_prefs::InputPreferences) {
    let name = device.name().into_owned();
    let is_touchpad = device.config_tap_finger_count() > 0;
    if is_touchpad {
        if let Err(err) = device.config_tap_set_enabled(prefs.tap_to_click) {
            log_drm(&format!("libinput tap_to_click={} failed on '{name}': {err:?}", prefs.tap_to_click));
        }
        if device.config_scroll_has_natural_scroll()
            && let Err(err) = device.config_scroll_set_natural_scroll_enabled(prefs.natural_scroll)
        {
            log_drm(&format!("libinput natural_scroll={} failed on '{name}': {err:?}", prefs.natural_scroll));
        }
        if device.config_dwt_is_available()
            && let Err(err) = device.config_dwt_set_enabled(prefs.disable_while_typing)
        {
            log_drm(&format!(
                "libinput disable_while_typing={} failed on '{name}': {err:?}",
                prefs.disable_while_typing
            ));
        }
        let target_click = match prefs.touchpad_click_method {
            crate::input_prefs::TouchpadClickMethod::Clickfinger => ClickMethod::Clickfinger,
            crate::input_prefs::TouchpadClickMethod::ButtonAreas => ClickMethod::ButtonAreas,
        };
        if device.config_click_methods().contains(&target_click)
            && let Err(err) = device.config_click_set_method(target_click)
        {
            log_drm(&format!("libinput click_method={target_click:?} failed on '{name}': {err:?}"));
        }
    } else {
        if device.config_scroll_has_natural_scroll()
            && let Err(err) = device.config_scroll_set_natural_scroll_enabled(prefs.mouse_natural_scroll)
        {
            log_drm(&format!(
                "libinput mouse natural_scroll={} failed on '{name}': {err:?}",
                prefs.mouse_natural_scroll
            ));
        }
        if device.config_left_handed_is_available()
            && let Err(err) = device.config_left_handed_set(prefs.mouse_left_handed)
        {
            log_drm(&format!("libinput mouse left_handed={} failed on '{name}': {err:?}", prefs.mouse_left_handed));
        }
    }
    if device.config_accel_is_available() {
        if let Err(err) = device.config_accel_set_speed(prefs.pointer_speed.clamp(-1.0, 1.0)) {
            log_drm(&format!("libinput accel speed={} failed on '{name}': {err:?}", prefs.pointer_speed));
        }
        let target_profile = match prefs.accel_profile {
            crate::input_prefs::PointerAccelProfile::Flat => AccelProfile::Flat,
            crate::input_prefs::PointerAccelProfile::Adaptive => AccelProfile::Adaptive,
        };
        if device.config_accel_profiles().contains(&target_profile)
            && let Err(err) = device.config_accel_set_profile(target_profile)
        {
            log_drm(&format!("libinput accel profile={target_profile:?} failed on '{name}': {err:?}"));
        }
    }
}

/// Apply live drawing tablet / smart pencil orientation preferences to a `libinput` tablet device.
fn apply_tablet_prefs(device: &mut InputDevice, prefs: &crate::input_prefs::InputPreferences) {
    let name = device.name().into_owned();
    if device.config_left_handed_is_available()
        && let Err(err) = device.config_left_handed_set(prefs.tablet_left_handed)
    {
        log_drm(&format!("libinput tablet left_handed={} failed on '{name}': {err:?}", prefs.tablet_left_handed));
    }
}

/// Take in a libinput device that was added: apply live pointer/touchpad preferences, remember a keyboard
/// (for its LEDs) and a touchscreen (for the monitor it drives). Returns whether keyboard LEDs must sync now.
fn input_device_added(runtime: &mut DrmRuntime, comp: &mut NeoDeskComp, device: &mut InputDevice) -> bool {
    if device.has_capability(DeviceCapability::Pointer) || device.config_tap_finger_count() > 0 {
        apply_pointer_prefs(device, &comp.input_prefs);
        runtime.pointers.push(device.clone());
    }
    if device.has_capability(DeviceCapability::Touch) {
        let touch = crate::touch::TouchDevice {
            size_mm: device.size(),
            output_hint: device.output_name().map(Cow::into_owned),
        };
        comp.add_touch_device(smithay::backend::input::Device::id(device), touch);
    }
    if device.has_capability(DeviceCapability::TabletTool) {
        apply_tablet_prefs(device, &comp.input_prefs);
        runtime.tablets.push(device.clone());
        comp.seat.tablet_seat().add_wp_tablet(&comp.display_handle, &TabletDescriptor::from(&*device));
    }
    if device.has_capability(DeviceCapability::Keyboard) {
        runtime.keyboards.push(device.clone());
        return true;
    }
    false
}

/// Remove a disconnected libinput device from all tracked device lists and tablet seat.
fn input_device_removed(runtime: &mut DrmRuntime, comp: &mut NeoDeskComp, device: &InputDevice) {
    runtime.keyboards.retain(|d| d != device);
    runtime.pointers.retain(|d| d != device);
    runtime.tablets.retain(|d| d != device);
    comp.remove_touch_device(&smithay::backend::input::Device::id(device));
    if device.has_capability(DeviceCapability::TabletTool) {
        comp.seat.tablet_seat().remove_tablet(&TabletDescriptor::from(device));
    }
}

/// Register libseat, udev hotplug, libinput, and Wayland display poll sources on `event_loop`.
fn register_drm_sources(
    event_loop: &EventLoop<'static, NeoDeskComp>,
    display: &Rc<RefCell<Display<NeoDeskComp>>>,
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
        .insert_source(udev_backend, move |event, _, comp| match event {
            UdevEvent::Added { device_id, path } => {
                if let Err(err) = DrmRuntime::open_gpu(&rt_udev, device_id, &path, comp) {
                    log_drm(&format!("hotplugged DRM {} failed: {err}", path.display()));
                }
            }
            UdevEvent::Changed { device_id } => {
                rt_udev.borrow_mut().scan_connectors(device_id, comp);
            }
            UdevEvent::Removed { device_id } => {
                if let Some(removed) = rt_udev.borrow_mut().devices.remove(&device_id) {
                    for active in removed.crtcs.into_values() {
                        comp.remove_output(&active.connector_name);
                    }
                }
            }
        })
        .map_err(|err| format!("failed registering udev source: {err}"))?;

    let mut vt_session = session;
    let rt_input = Rc::clone(runtime);
    event_loop
        .handle()
        .insert_source(libinput_backend, move |mut event, (), comp| {
            let mut sync_leds_force = false;
            let mut is_keyboard_event = false;
            match &mut event {
                InputEvent::DeviceAdded { device } => {
                    sync_leds_force = input_device_added(&mut rt_input.borrow_mut(), comp, device);
                }
                InputEvent::DeviceRemoved { device } => {
                    input_device_removed(&mut rt_input.borrow_mut(), comp, device);
                }
                InputEvent::Keyboard { .. } => {
                    is_keyboard_event = true;
                }
                _ => {}
            }
            dispatch_input(comp, event, |vt| {
                let _ = vt_session.change_vt(vt);
            });
            if is_keyboard_event || sync_leds_force {
                rt_input.borrow_mut().sync_keyboard_leds(comp, sync_leds_force);
            }
        })
        .map_err(|err| format!("failed registering libinput source: {err}"))?;

    let stop = crate::stop_signals::watch().map_err(|err| format!("could not handle stop signals: {err}"))?;
    event_loop
        .handle()
        .insert_source(Generic::new(stop, Interest::READ, Mode::Level), |_, _, comp| {
            comp.should_quit = true;
            comp.loop_signal.stop();
            Ok(PostAction::Remove)
        })
        .map_err(|err| format!("failed registering stop signals: {err}"))?;

    let display_fd = display
        .borrow_mut()
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .map_err(|err| format!("could not clone display poll fd: {err}"))?;
    let disp_cb = Rc::clone(display);
    event_loop
        .handle()
        .insert_source(Generic::new(display_fd, Interest::READ, Mode::Level), move |_, _, comp| {
            let mut disp = disp_cb.borrow_mut();
            let _ = disp.dispatch_clients(comp);
            comp.reap_dead_selections();
            let _ = disp.flush_clients();
            Ok(PostAction::Continue)
        })
        .map_err(|err| format!("failed registering display fd: {err}"))?;
    Ok(())
}

/// Resident NeoDesk systemd user units started automatically when entering a bare-metal DRM session.
///
/// `neodesk-session.target` activates `graphical-session.target` and `xdg-desktop-autostart.target`
/// cleanly so portals, autostart entries (`neodesk-setup`), and all desktop services run as a real
/// Wayland session and stop cleanly on logout.
pub const SESSION_USER_SERVICES: [&str; 5] = [
    "neodesk-session.target",
    "neodesk-warm.service",
    "neodesk-bar.service",
    "neodesk-indexer.service",
    "neodesk-explorer.service",
];

/// What a compositor that ended without a logout leaves behind for the next session.
///
/// Its targets are still active, so that starting them again starts nothing of theirs, such as the apps that open at
/// sign-in. Its services have no display and restart all the time, which uses up the starts that systemd allows them.
const EARLIER_SESSION_UNITS: [&str; 7] = [
    "neodesk-session.target",
    "graphical-session.target",
    "graphical-session-pre.target",
    "xdg-desktop-autostart.target",
    "neodesk-warm.service",
    "neodesk-bar.service",
    "neodesk-explorer.service",
];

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
        // xdg-open, xdg-mime, and their like look for GNOME at the start of XDG_CURRENT_DESKTOP only, and then ask the
        // X server for Xfce, which would start it each time. Before that they look at this one, and go GIO's way.
        ("GNOME_DESKTOP_SESSION_ID", "this-is-deprecated".to_owned()),
        ("NEODESK_COMP_SOCKET", control_socket.to_string_lossy().into_owned()),
        ("NEODESK_COMP_EVENTS_SOCKET", events_socket.to_string_lossy().into_owned()),
    ];
    // Wayland-first toolkit defaults with automatic XWayland fallback, matching
    // `/usr/lib/environment.d/90-neodesk-perf.conf` so apps spawned under `greetd`
    // (before `systemd --user` environment propagation) still render crisp native Wayland.
    for (key, default_val) in [
        ("QT_QPA_PLATFORM", "wayland;xcb"),
        ("QT_AUTO_SCREEN_SCALE_FACTOR", "1"),
        ("SDL_VIDEODRIVER", "wayland,x11"),
        ("ELECTRON_OZONE_PLATFORM_HINT", "auto"),
        ("MOZ_ENABLE_WAYLAND", "1"),
        ("GDK_BACKEND", "wayland,x11,*"),
        ("WINEBOOT_HIDE_DIALOG", "1"),
    ] {
        let value = std::env::var(key).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default_val.to_owned());
        pairs.push((key, value));
    }
    if std::env::var("NEODESK_SW_RENDER_FALLBACK").is_ok_and(|v| v == "1") {
        for (key, val) in [
            ("LIBGL_ALWAYS_SOFTWARE", "1"),
            ("GALLIUM_DRIVER", "llvmpipe"),
            ("GSK_RENDERER", "cairo"),
            ("GDK_DISABLE", "gl,vulkan"),
        ] {
            pairs.push((key, val.to_owned()));
        }
    }
    if let Some(disp) = x11_display.filter(|d| !d.is_empty()) {
        pairs.push(("DISPLAY", disp.to_owned()));
    }
    pairs
}

fn export_env_pairs(pairs: &[(&'static str, String)]) {
    let dbus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().filter(|v| !v.is_empty()).or_else(|| {
        let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
        let bus = Path::new(&runtime).join("bus");
        bus.exists().then(|| format!("unix:path={}", bus.display()))
    });
    let mut dbus = Command::new("dbus-update-activation-environment");
    dbus.arg("--systemd");
    if let Some(addr) = &dbus_addr {
        dbus.env("DBUS_SESSION_BUS_ADDRESS", addr);
    }
    for (k, v) in pairs {
        dbus.arg(format!("{k}={v}"));
    }
    let ok = dbus.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if !ok {
        let mut systemctl = Command::new("systemctl");
        systemctl.args(["--user", "import-environment"]);
        if let Some(addr) = &dbus_addr {
            systemctl.env("DBUS_SESSION_BUS_ADDRESS", addr);
        }
        for (k, v) in pairs {
            systemctl.arg(k);
            systemctl.env(k, v);
        }
        let _ = systemctl.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

/// Build the ordered list of per-unit `systemctl --user` invocations so a single missing or masked
/// unit can never atomically abort starting the rest of the NeoDesk desktop session (bar, dock,
/// wallpaper, File Explorer, and file indexer).
#[must_use]
fn session_unit_commands(action: &'static str, units: &[&'static str]) -> Vec<Vec<&'static str>> {
    units.iter().map(|unit| vec!["--user", "--no-block", action, *unit]).collect()
}

/// The `systemctl` calls that bring up the session's services: first end what is left of an earlier session, and wait
/// for that, then forget how often its services failed, then start each unit of this one.
fn session_start_commands() -> Vec<Vec<&'static str>> {
    let mut commands = vec![["--user", "stop"].into_iter().chain(EARLIER_SESSION_UNITS).collect()];
    commands.push(vec!["--user", "reset-failed"]);
    commands.extend(session_unit_commands("start", &SESSION_USER_SERVICES));
    commands
}

/// True when an active proprietary NVIDIA DRM device is the host's primary/sole GPU
/// (so VA-API NVDEC hardware video decoding can be enabled via `libva-nvidia-driver`
/// without overriding Intel/AMD VA-API on hybrid laptops).
fn should_enable_nvidia_vaapi(drm_root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return false;
    };
    let mut has_nvidia = false;
    let mut has_other_hw_gpu = false;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let Ok(vendor) = std::fs::read_to_string(dev.join("vendor")) else { continue };
        let driver = std::fs::read_link(dev.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if vendor.trim().eq_ignore_ascii_case("0x10de") && driver == "nvidia" {
            has_nvidia = true;
        } else if matches!(vendor.trim().to_ascii_lowercase().as_str(), "0x8086" | "0x1002") {
            has_other_hw_gpu = true;
        }
    }
    has_nvidia && !has_other_hw_gpu
}

fn start_bare_metal_session_services(
    wayland_display: &str,
    x11_display: Option<&str>,
    control_socket: &Path,
    events_socket: &Path,
) {
    let mut pairs = session_env_pairs(wayland_display, x11_display, control_socket, events_socket);
    if should_enable_nvidia_vaapi(Path::new("/sys/class/drm")) {
        for (key, val) in [("LIBVA_DRIVER_NAME", "nvidia"), ("NVD_BACKEND", "direct")] {
            if std::env::var(key).ok().is_none_or(|v| v.is_empty()) {
                pairs.push((key, val.to_owned()));
            }
        }
    }
    if std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().is_none_or(|v| v.is_empty())
        && let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR")
        && Path::new(&runtime).join("bus").exists()
    {
        pairs.push(("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={runtime}/bus")));
    }
    export_env_pairs(&pairs);

    // Each unit is started on its own, on a short-lived worker thread, so one missing/failed
    // unit never prevents `neodesk-warm.service` (dock/wallpaper/overlays), `neodesk-bar.service`,
    // or `neodesk-explorer.service` from launching, and any systemd error is logged to the journal.
    let commands = session_start_commands();
    let _ = std::thread::Builder::new().name("neodesk-session-start".to_owned()).spawn(move || {
        for args in commands {
            let mut cmd = Command::new("systemctl");
            cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null());
            for (k, v) in &pairs {
                cmd.env(k, v);
            }
            match cmd.output() {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    let detail = stderr.trim();
                    let msg = if detail.is_empty() {
                        format!("neodesk-comp: systemctl {} failed: {}\n", args.join(" "), out.status)
                    } else {
                        format!("neodesk-comp: systemctl {} failed: {detail}\n", args.join(" "))
                    };
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), msg.as_bytes());
                }
                Err(err) => {
                    let msg = format!("neodesk-comp: could not run systemctl {}: {err}\n", args.join(" "));
                    let _ = std::io::Write::write_all(&mut std::io::stderr(), msg.as_bytes());
                }
            }
        }
    });
}

fn stop_bare_metal_session_services() {
    const STOP_UNITS: [&str; 4] =
        ["neodesk-session.target", "neodesk-warm.service", "neodesk-bar.service", "neodesk-explorer.service"];
    for args in session_unit_commands("stop", &STOP_UNITS) {
        let _ = Command::new("systemctl")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn start_drm_session_clients(
    config: &CompConfig,
    state: &mut NeoDeskComp,
    control_path: &Path,
    events_path: &Path,
) -> Option<std::process::Child> {
    if config.greeter {
        let child = spawn_greeter_child(state, &config.startup_command);
        if child.is_none() && !config.startup_command.is_empty() {
            state.should_quit = true;
        }
        return child;
    }
    // First, so that every service starts with the right DISPLAY.
    crate::x11_server::offer(state);
    let x11_display = state.xwayland_display.as_deref();
    start_bare_metal_session_services(&state.wayland_socket_name, x11_display, control_path, events_path);
    if !config.startup_command.is_empty() {
        state.spawn_client(&config.startup_command);
    } else if Path::new("/usr/bin/neodesk-setup").is_file() {
        // On first login after installation, launch the onboarding & data restore wizard automatically;
        // returning users exit in <5 ms when `~/.local/state/neodesk/setup-complete` exists.
        state.spawn_client(&["/usr/bin/neodesk-setup".to_owned(), "--if-needed".to_owned()]);
    }
    None
}

/// Run `neodesk-comp` directly on bare-metal hardware (DRM/KMS + GBM + EGL + `libinput` + `libseat` + `udev`).
///
/// # Errors
/// Returns a descriptive error string if the TTY seat, `udev`, `libinput`, DRM/EGL, or IPC sockets fail.
#[allow(clippy::too_many_lines)] // full DRM/KMS compositor bootstrap & main event loop
pub fn run_drm(config: &CompConfig) -> Result<(), String> {
    attach_journal();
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

    let (wayland_socket_name, display) = bind_wayland(config, display, &event_loop)?;
    let (control_path, events_path) = socket_paths(config, crate::BackendKind::Drm)?;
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
        primary_render: None,
        devices: HashMap::new(),
        caches: RenderCaches {
            cursor: CursorThemeCache::with_preferences(&state.cursor_theme, state.cursor_size),
            cursor_generation: state.cursor_generation,
            decor: HashMap::new(),
            blur: HashMap::new(),
            resize_snapshots: HashMap::new(),
        },
        keyboards: Vec::new(),
        pointers: Vec::new(),
        tablets: Vec::new(),
        input_generation: state.input_generation,
        last_leds: None,
        active: session.is_active(),
        vblank_watchdog_armed: false,
    }));

    // Open a render-capable primary boot GPU first (then any remaining render-capable hardware GPUs, then
    // display-only DRM nodes such as BMC/Cirrus VGA, `vkms`, DisplayLink `evdi`, or USB `udl`) so a real
    // hardware GPU (e.g. discrete NVIDIA/AMD) always owns `primary_render` and the default `DmabufGlobal`
    // instead of a display-only boot VGA adapter falling back to `llvmpipe`.
    let has_render_node = |path: &Path| {
        DrmNode::from_path(path)
            .ok()
            .and_then(|n| n.node_with_type(smithay::backend::drm::NodeType::Render).and_then(Result::ok))
            .is_some()
    };
    if let Some(primary) = &primary_gpu
        && has_render_node(primary)
        && let Some((dev_id, path)) = initial_gpus.iter().find(|(_, p)| p == primary)
        && let Err(err) = DrmRuntime::open_gpu(&runtime, *dev_id, path, &mut state)
    {
        log_drm(&format!("primary GPU {} failed: {err}", path.display()));
    }
    let mut ordered_gpus = initial_gpus;
    ordered_gpus.sort_by_key(|(_, path)| u8::from(!has_render_node(path)));
    for (dev_id, path) in &ordered_gpus {
        if let Err(err) = DrmRuntime::open_gpu(&runtime, *dev_id, path, &mut state) {
            log_drm(&format!("GPU {} failed: {err}", path.display()));
        }
    }
    if runtime.borrow().devices.is_empty() || runtime.borrow().devices.values().all(|g| g.crtcs.is_empty()) {
        cleanup_sockets(&control_path, &events_path);
        return Err("no usable DRM/KMS GPU could be opened".to_owned());
    }

    let display = Rc::new(RefCell::new(display));
    register_drm_sources(
        &event_loop,
        &display,
        DrmSources { session, session_notifier, udev_backend, libinput_ctx, libinput_backend },
        &runtime,
    )?;

    // Paint the clean dark DRM backdrop immediately before starting user services so VT1 never lingers
    // on screen while D-Bus / systemd --user bootstrap.
    runtime.borrow_mut().render_all(&mut state);

    let mut greeter_child = start_drm_session_clients(config, &mut state, &control_path, &events_path);

    let _ = display.borrow_mut().flush_clients();
    while !state.should_quit {
        if greeter_child_exited(&mut greeter_child) {
            state.should_quit = true;
            break;
        }
        state.take_held_pictures();
        if !state.windows.is_empty() || !state.lock_surfaces.is_empty() {
            state.space.refresh();
            state.popups.cleanup();
            state.prune_closed_windows();
            state.flush_expired_pending_tile_locations();
        }
        state.tell_covered_panels();
        let waiting_vblank = {
            let mut rt = runtime.borrow_mut();
            rt.apply_monitor_changes(&mut state);
            if state.needs_redraw {
                state.look_under_pointer();
                state.watch_unseen_windows();
            }
            rt.render_all(&mut state);
            rt.forget_undrawn_frames(&state);
            rt.any_waiting_vblank()
        };
        if waiting_vblank {
            DrmRuntime::arm_vblank_watchdog(&runtime, &state.loop_handle);
        }
        // Flush frame callbacks and surface events emitted during render_all before sleeping in epoll.
        let _ = display.borrow_mut().flush_clients();
        // True event-driven epoll sleep when idle or waiting on a healthy page flip (0 per-commit
        // timerfd re-arms); poll only while a short-lived animation, resize, capture, or greeter runs.
        let idle_timeout = drm_dispatch_timeout(greeter_child.is_some(), &mut state);
        let _ = event_loop.dispatch(idle_timeout, &mut state);
    }

    stop_greeter_child(&mut greeter_child);
    if config.greeter || crate::is_quiet_stdio() {
        crate::silence_vt_console();
    }
    if !config.greeter {
        stop_bare_metal_session_services();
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
    fn ordered_mode_candidates_tries_highest_refresh_then_falls_back_cleanly() {
        let modes = [
            ModeSummary { width: 3440, height: 1440, vrefresh_hz: 60, preferred: false },
            ModeSummary { width: 3440, height: 1440, vrefresh_hz: 120, preferred: true },
            ModeSummary { width: 3440, height: 1440, vrefresh_hz: 100, preferred: false },
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 60, preferred: false },
        ];
        assert_eq!(ordered_mode_candidates(&modes), vec![1, 2, 0, 3]);
    }

    #[test]
    fn virtual_connectors_promote_1080p_over_xga_while_physical_monitors_keep_edid_preferred() {
        let modes = [
            ModeSummary { width: 1024, height: 768, vrefresh_hz: 60, preferred: true },
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 60, preferred: false },
            ModeSummary { width: 1920, height: 1080, vrefresh_hz: 120, preferred: false },
            ModeSummary { width: 1280, height: 720, vrefresh_hz: 60, preferred: false },
        ];
        // Virtual-1 (vkms/cloud) promotes highest-refresh 1920x1080 first, then falls back cleanly.
        assert_eq!(ordered_mode_candidates_for_connector("Virtual-1", &modes), vec![2, 0, 1, 3]);
        // Physical monitors always honour their EDID PREFERRED mode first.
        assert_eq!(ordered_mode_candidates_for_connector("DP-1", &modes), vec![0, 2, 1, 3]);
        assert_eq!(ordered_mode_candidates_for_connector("eDP-1", &modes), vec![0, 2, 1, 3]);
        // Virtual connector without 1080p falls back to standard ordering.
        let no_fhd = [
            ModeSummary { width: 1024, height: 768, vrefresh_hz: 60, preferred: true },
            ModeSummary { width: 1280, height: 800, vrefresh_hz: 60, preferred: false },
        ];
        assert_eq!(ordered_mode_candidates_for_connector("Virtual-1", &no_fhd), vec![0, 1]);
    }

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
    fn formats_non_desktop_vr_connector_descriptions() {
        let edid = EdidInfo {
            manufacturer: "VLV".to_owned(),
            product_code: 0x1234,
            serial: Some("VAL123".to_owned()),
            model: Some("Index HMD".to_owned()),
        };
        assert_eq!(non_desktop_connector_description("DP-3", Some(&edid)), "VLV Index HMD (DP-3)");
        assert_eq!(non_desktop_connector_description("DP-4", None), "Direct-Mode Display (DP-4)");
    }

    #[test]
    fn disambiguates_duplicate_connector_names_across_multi_gpu_cards() {
        let empty = HashSet::new();
        assert_eq!(disambiguate_connector_name("DVI-I-1", &empty), "DVI-I-1");
        let one: HashSet<String> = ["DVI-I-1".to_owned()].into_iter().collect();
        assert_eq!(disambiguate_connector_name("DVI-I-1", &one), "DVI-I-2");
        let two: HashSet<String> = ["DVI-I-1".to_owned(), "DVI-I-2".to_owned()].into_iter().collect();
        assert_eq!(disambiguate_connector_name("DVI-I-1", &two), "DVI-I-3");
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
        assert!(base.iter().any(|(k, v)| *k == "GNOME_DESKTOP_SESSION_ID" && !v.is_empty()), "or xdg-open asks X11");
        assert!(base.contains(&("NEODESK_COMP_SOCKET", ctrl.display().to_string())));
        assert!(base.contains(&("NEODESK_COMP_EVENTS_SOCKET", ev.display().to_string())));
        assert!(base.iter().any(|(k, v)| *k == "QT_QPA_PLATFORM" && !v.is_empty()));
        assert!(base.iter().any(|(k, v)| *k == "SDL_VIDEODRIVER" && !v.is_empty()));
        assert!(base.iter().any(|(k, v)| *k == "ELECTRON_OZONE_PLATFORM_HINT" && !v.is_empty()));
        assert!(base.iter().any(|(k, v)| *k == "MOZ_ENABLE_WAYLAND" && !v.is_empty()));
        assert!(!base.iter().any(|(k, _)| *k == "DISPLAY"));

        let with_x11 = session_env_pairs("wayland-1", Some(":0"), ctrl, ev);
        assert!(with_x11.contains(&("DISPLAY", ":0".to_owned())));
        assert_eq!(SESSION_USER_SERVICES.len(), 5);
        assert!(SESSION_USER_SERVICES.contains(&"neodesk-session.target"));
        assert!(SESSION_USER_SERVICES.contains(&"neodesk-bar.service"));

        let cmds = session_unit_commands("start", &SESSION_USER_SERVICES);
        assert_eq!(cmds.len(), SESSION_USER_SERVICES.len());
        assert_eq!(cmds[0], vec!["--user", "--no-block", "start", "neodesk-session.target"]);
        assert_eq!(cmds[1], vec!["--user", "--no-block", "start", "neodesk-warm.service"]);
        assert_eq!(cmds[2], vec!["--user", "--no-block", "start", "neodesk-bar.service"]);
    }

    #[test]
    fn a_session_after_a_crash_starts_from_nothing() {
        let commands = session_start_commands();
        let (stop, rest) = commands.split_first().expect("commands");
        assert_eq!(stop[..2], ["--user", "stop"], "it waits for the stop, or a start would find the unit still active");
        for unit in SESSION_USER_SERVICES.iter().filter(|unit| **unit != "neodesk-indexer.service") {
            assert!(stop.contains(unit), "{unit} is left of the earlier session");
        }
        assert!(stop.contains(&"xdg-desktop-autostart.target"), "or no app opens at sign-in");
        assert!(!stop.contains(&"neodesk-indexer.service"), "it needs no display and goes on");
        assert_eq!(rest[0], ["--user", "reset-failed"], "systemd refuses a sixth start in ten seconds");
        assert_eq!(rest[1..], session_unit_commands("start", &SESSION_USER_SERVICES));
    }

    #[test]
    fn non_fullscreen_windows_always_keep_visible_decorations_and_borders() {
        assert!(should_draw_window_decorations(false, false, true));
        assert!(!should_draw_window_decorations(true, false, true));
        assert!(!should_draw_window_decorations(false, true, true));
        assert!(!should_draw_window_decorations(false, false, false));
    }

    #[test]
    fn drm_dispatch_timeout_stays_none_during_steady_vblank_rendering() {
        let loop_inst: EventLoop<'static, NeoDeskComp> = EventLoop::try_new().expect("event loop");
        let display: Display<NeoDeskComp> = Display::new().expect("display");
        let mut state = NeoDeskComp::new(
            display.handle(),
            loop_inst.handle(),
            loop_inst.get_signal(),
            "wayland-test".to_owned(),
            Path::new("/tmp/test-ctrl.sock").to_path_buf(),
            Path::new("/tmp/test-ev.sock").to_path_buf(),
        );
        state.needs_redraw = false;
        assert_eq!(drm_dispatch_timeout(false, &mut state), None);
        assert_eq!(drm_dispatch_timeout(true, &mut state), Some(crate::FRAME_INTERVAL));
        state.needs_redraw = true;
        assert_eq!(drm_dispatch_timeout(false, &mut state), Some(crate::FRAME_INTERVAL));
    }

    #[test]
    fn vblank_watchdog_ignores_healthy_flips_and_recovers_a_lost_flip() {
        use std::time::{Duration, Instant};

        struct Probe {
            submitted: Option<Instant>,
            recovered: u32,
            armed: bool,
        }

        let limit = Duration::from_millis(40);
        let t0 = Instant::now();
        assert_eq!(vblank_watchdog_decision(None, t0, limit), WatchdogAction::Disarm);
        assert_eq!(
            vblank_watchdog_decision(Some(t0), t0 + Duration::from_millis(16), limit),
            WatchdogAction::Wait(Duration::from_millis(24))
        );
        assert_eq!(vblank_watchdog_decision(Some(t0), t0 + limit, limit), WatchdogAction::Recover);

        // Drive a real calloop EventLoop with dispatch(None, ...): healthy flips never trigger recovery,
        // a stalled flip recovers once after `limit`, and going idle disarms cleanly.
        let mut loop_inst: EventLoop<'static, Probe> = EventLoop::try_new().expect("event loop");
        let mut probe = Probe { submitted: Some(Instant::now()), recovered: 0, armed: true };
        loop_inst
            .handle()
            .insert_source(Timer::from_duration(limit), move |_, (), p: &mut Probe| {
                let now = Instant::now();
                match vblank_watchdog_decision(p.submitted, now, limit) {
                    WatchdogAction::Disarm => {
                        p.armed = false;
                        TimeoutAction::Drop
                    }
                    WatchdogAction::Wait(remaining) => TimeoutAction::ToDuration(remaining),
                    WatchdogAction::Recover => {
                        p.recovered += 1;
                        p.submitted = None;
                        p.armed = false;
                        TimeoutAction::Drop
                    }
                }
            })
            .expect("insert watchdog timer");

        // Healthy phase: refresh submitted timestamp before `limit` elapses -> zero recoveries.
        std::thread::sleep(Duration::from_millis(20));
        probe.submitted = Some(Instant::now());
        std::thread::sleep(Duration::from_millis(25));
        loop_inst.dispatch(Some(Duration::ZERO), &mut probe).expect("dispatch healthy");
        assert_eq!(probe.recovered, 0, "healthy page flips must never trip the vblank watchdog");
        assert!(probe.armed, "watchdog stays armed while a fresh flip is in flight");

        // Lost-flip phase: sleep inside dispatch(None, ...) with no other wakeups -> recovers automatically.
        loop_inst.dispatch(None, &mut probe).expect("dispatch lost flip");
        assert_eq!(probe.recovered, 1, "a lost page flip must recover even with dispatch(None)");
        assert!(!probe.armed, "watchdog disarms cleanly once no flip is waiting");
    }

    #[test]
    fn direct_scanout_candidate_requires_unobstructed_native_fullscreen() {
        let out = Rectangle::new((0, 0).into(), (1920, 1080).into());
        let smaller = Rectangle::new((0, 0).into(), (1280, 720).into());
        assert!(is_direct_scanout_candidate(true, true, out, out));
        assert!(!is_direct_scanout_candidate(false, true, out, out));
        assert!(!is_direct_scanout_candidate(true, false, out, out));
        assert!(!is_direct_scanout_candidate(true, true, smaller, out));
    }

    #[test]
    fn drm_frame_flags_allow_any_scanout_for_fullscreen_but_never_display_only_or_sw_gamma() {
        assert_eq!(drm_frame_flags(true, false, true), FrameFlags::empty());
        assert_eq!(drm_frame_flags(false, true, true), FrameFlags::DEFAULT);
        assert_eq!(drm_frame_flags(false, false, false), FrameFlags::DEFAULT);
        assert!(drm_frame_flags(false, false, true).contains(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY));
    }
}
