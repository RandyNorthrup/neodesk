// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Offscreen capture and screencopy rendering shared by every backend (DRM, nested, and headless):
//! - Window captures (`ext-image-copy-capture-v1`): draw one window offscreen at capture time (never from the
//!   on-screen frame, so windows on other workspaces capture too), read back its pixels, and fill the client's
//!   `wl_shm` buffer.
//! - Output screencopies (`zwlr-screencopy-v1`): render an output's live scene offscreen, read back the whole
//!   output or requested physical sub-region, and fill the client's `wl_shm` buffer.
//!
//! Any step failing answers `failed` — a capture is never answered with fake pixels or left hanging, and a
//! locked session refuses every window and output capture immediately without rendering or copying a single
//! pixel.

use std::fs;
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use neodesk_core::compositor::neodesk::Reply;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::utils::{Relocate, RelocateRenderElement};
use smithay::backend::renderer::element::{AsRenderElements, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{
    Bind, Color32F, ExportMem, ImportAll, Offscreen, Renderer, RendererSuper, Texture, TextureMapping,
};
use smithay::desktop::{PopupManager, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::rustix::time::{ClockId, clock_gettime};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::protocol::{wl_output, wl_shm};
use smithay::utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shm::with_buffer_contents_mut;
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason;
use wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::Flags as ScreencopyFlags;

use crate::backend::surface_cursor_hotspot;
use crate::blur::{BlurElement, BlurMarker, BlurShaders, layer_uses_fullscreen_glass_blur};
use crate::cursor::CursorThemeCache;
use crate::protocols::{PendingCapture, PendingScreencopy};
use crate::state::NeoDeskComp;

smithay::backend::renderer::element::render_elements! {
    /// Composite element enum rendered offscreen for headless and nested output screencopies.
    CaptureOutputElement<=GlesRenderer>;
    Surface = WaylandSurfaceRenderElement<GlesRenderer>,
    Cursor = MemoryRenderBufferRenderElement<GlesRenderer>,
    Blur = BlurElement,
    Tint = SolidColorRenderElement,
}

/// Target for an offscreen IPC PNG capture (`CaptureWindow` or `CaptureWorkspace`).
#[derive(Debug, Clone)]
pub(crate) enum FileCaptureTarget {
    /// Capture one specific window (active or background workspace) by `stable_id`.
    Window { stable_id: String },
    /// Capture all mapped windows of one workspace (active or background) on `monitor` (or default output).
    Workspace { workspace: String, monitor: Option<String> },
}

/// One queued IPC offscreen PNG capture awaiting completion on the next compositor render tick.
pub(crate) struct PendingFileCapture {
    pub(crate) target: FileCaptureTarget,
    pub(crate) path: PathBuf,
    pub(crate) stream: UnixStream,
}

/// Send one JSON [`Reply`] line over an accepted IPC stream.
pub(crate) fn send_ipc_reply(stream: &mut UnixStream, reply: &Reply) {
    if let Ok(mut bytes) = serde_json::to_vec(reply) {
        bytes.push(b'\n');
        let _ = stream.write_all(&bytes);
    }
}

/// Immediately refuse every queued window capture and output screencopy when the session is locked.
/// Returns `true` if the session is locked (all queues drained and failed).
pub(crate) fn fail_if_locked(state: &mut NeoDeskComp) -> bool {
    if !state.is_locked() {
        return false;
    }
    for capture in std::mem::take(&mut state.protocols.pending_captures) {
        capture.frame.failed(FailureReason::Unknown);
    }
    for copy in std::mem::take(&mut state.protocols.pending_screencopies) {
        copy.frame.failed();
    }
    for mut file_cap in std::mem::take(&mut state.pending_file_captures) {
        send_ipc_reply(&mut file_cap.stream, &Reply::Error { message: "session is locked".to_owned() });
    }
    true
}

/// Complete every queued window capture with `renderer`, then answer `ready` (with the real `transform`)
/// or `failed`.
pub(crate) fn fulfill_pending_captures<R>(state: &mut NeoDeskComp, renderer: &mut R)
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    if fail_if_locked(state) {
        return;
    }
    let pending = std::mem::take(&mut state.protocols.pending_captures);
    for capture in pending {
        match render_window_capture(state, renderer, &capture) {
            Some(()) => {
                // Rows were written top-down (`protocols::rows_top_down`), exactly as the window shows.
                capture.frame.transform(wl_output::Transform::Normal);
                capture.frame.ready();
            }
            None => capture.frame.failed(FailureReason::Unknown),
        }
    }
}

/// Fail every queued window capture at once: this backend has no renderer to draw with (or is inactive),
/// so no capture may hang waiting for pixels that can never come.
pub(crate) fn fail_pending_captures(state: &mut NeoDeskComp, reason: &str) {
    let pending = std::mem::take(&mut state.protocols.pending_captures);
    if pending.is_empty() {
        return;
    }
    crate::log_line(&format!("failing {} window capture(s): {reason}", pending.len()));
    for capture in pending {
        capture.frame.failed(FailureReason::Unknown);
    }
}

/// Fail every queued output screencopy at once so no screenshot client ever hangs.
pub(crate) fn fail_pending_screencopies(state: &mut NeoDeskComp, reason: &str) {
    let pending = std::mem::take(&mut state.protocols.pending_screencopies);
    if pending.is_empty() {
        return;
    }
    crate::log_line(&format!("failing {} output screencopy request(s): {reason}", pending.len()));
    for copy in pending {
        copy.frame.failed();
    }
}

/// Complete every queued `zwlr_screencopy_frame_v1` for `output` using already-built `elements` (DRM path).
/// The first `cursor_count` entries of `elements` are pointer cursor elements so requests with
/// `overlay_cursor == false` exclude the cursor cleanly without rebuilding the scene.
pub(crate) fn fulfill_output_screencopies_with_elements<R, E>(
    state: &mut NeoDeskComp,
    renderer: &mut R,
    output: &Output,
    elements: &[E],
    cursor_count: usize,
    clear: Color32F,
) where
    R: Renderer + Offscreen<GlesTexture> + ExportMem,
    E: RenderElement<R>,
{
    if fail_if_locked(state) {
        return;
    }
    let name = output.name();
    let (mine, rest): (Vec<_>, Vec<_>) =
        std::mem::take(&mut state.protocols.pending_screencopies).into_iter().partition(|p| p.output_name == name);
    state.protocols.pending_screencopies = rest;
    if mine.is_empty() {
        return;
    }
    let (_, _, scale) = state.render_target_for_output(output);
    let cursor_end = cursor_count.min(elements.len());
    let (with_cursor, without_cursor): (Vec<_>, Vec<_>) = mine.into_iter().partition(|p| p.overlay_cursor);
    if !without_cursor.is_empty() {
        render_and_complete_screencopies(renderer, output, scale, &elements[cursor_end..], clear, without_cursor);
    }
    if !with_cursor.is_empty() {
        render_and_complete_screencopies(renderer, output, scale, elements, clear, with_cursor);
    }
}

/// Complete every queued `zwlr_screencopy_frame_v1` on headless and nested backends using `renderer`.
/// Requests for unknown or powered-off outputs fail immediately; none is ever left unanswered.
pub(crate) fn fulfill_pending_screencopies(
    state: &mut NeoDeskComp,
    renderer: &mut GlesRenderer,
    blur_shaders: Option<&BlurShaders>,
    mut cursor_cache: Option<&mut CursorThemeCache>,
) {
    if fail_if_locked(state) {
        return;
    }
    let pending = std::mem::take(&mut state.protocols.pending_screencopies);
    if pending.is_empty() {
        return;
    }
    let clear = Color32F::from(state.effects.backdrop_rgba);
    let mut by_output: Vec<(String, Vec<PendingScreencopy>)> = Vec::new();
    for copy in pending {
        if let Some((_, group)) = by_output.iter_mut().find(|(name, _)| *name == copy.output_name) {
            group.push(copy);
        } else {
            let name = copy.output_name.clone();
            by_output.push((name, vec![copy]));
        }
    }
    for (output_name, group) in by_output {
        let output = state.outputs.iter().find(|o| o.name() == output_name).cloned();
        let Some(output) = output else {
            for copy in group {
                copy.frame.failed();
            }
            continue;
        };
        if state.protocols.is_output_powered_off(&output_name) {
            for copy in group {
                copy.frame.failed();
            }
            continue;
        }
        let want_cursor = group.iter().any(|p| p.overlay_cursor);
        let (_, _, scale) = state.render_target_for_output(&output);
        let (elements, cursor_count) = build_capture_output_elements(
            state,
            &output,
            renderer,
            blur_shaders,
            clear,
            want_cursor,
            cursor_cache.as_deref_mut(),
        );
        let cursor_end = cursor_count.min(elements.len());
        let (with_cursor, without_cursor): (Vec<_>, Vec<_>) = group.into_iter().partition(|p| p.overlay_cursor);
        if !without_cursor.is_empty() {
            render_and_complete_screencopies(renderer, &output, scale, &elements[cursor_end..], clear, without_cursor);
        }
        if !with_cursor.is_empty() {
            render_and_complete_screencopies(renderer, &output, scale, &elements, clear, with_cursor);
        }
    }
}

/// Build the front-to-back render elements for `output` on headless/nested backends (cursor, Overlay/Top layers,
/// windows overlapping `output`, Bottom/Background layers, plus frosted-glass backdrop blur matching bare-metal DRM).
/// Returns `(elements, cursor_count)`.
#[allow(clippy::too_many_lines)] // full front-to-back scene assembly across layers, windows, tint, and blur
fn build_capture_output_elements(
    state: &NeoDeskComp,
    output: &Output,
    renderer: &mut GlesRenderer,
    blur_shaders: Option<&BlurShaders>,
    clear: Color32F,
    include_cursor: bool,
    cursor_cache: Option<&mut CursorThemeCache>,
) -> (Vec<CaptureOutputElement>, usize) {
    let (render_output, out_geo, scale) = state.render_target_for_output(output);
    let mut elements: Vec<CaptureOutputElement> = Vec::new();
    let mut markers: Vec<BlurMarker> = Vec::new();

    if include_cursor && out_geo.to_f64().contains(state.pointer_location) {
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
                elements.extend(
                    render_elements_from_surface_tree(renderer, surf, cursor_phys, scale, 1.0, Kind::Cursor)
                        .into_iter()
                        .map(CaptureOutputElement::Surface),
                );
            }
            CursorImageStatus::Named(icon) => {
                if let Some(cache) = cursor_cache {
                    let image = cache.get(icon, scale);
                    if let Ok(elem) = image.render_element(renderer, local, scale) {
                        elements.push(CaptureOutputElement::Cursor(elem));
                    }
                }
            }
        }
    }
    let cursor_count = elements.len();
    if let Some((picture, place)) = state.drag_picture_on(out_geo) {
        let place = place.to_physical(scale).to_i32_round();
        elements.extend(
            render_elements_from_surface_tree(renderer, picture, place, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(CaptureOutputElement::Surface),
        );
    }

    // Apply Night Light warm tint on headless / non-CRTC capture outputs when a non-identity LUT is active (`H183`).
    if let Some(lut) = state.protocols.output_gamma.get(&output.name())
        && let Some(rgba) = crate::protocols::gamma_fallback_tint_rgba(lut)
    {
        let phys_rect = Rectangle::new(Point::from((0, 0)), out_geo.size.to_physical_precise_round(scale));
        let a = rgba[3];
        let color = Color32F::new(rgba[0] * a, rgba[1] * a, rgba[2] * a, a);
        elements.push(CaptureOutputElement::Tint(SolidColorRenderElement::new(
            Id::new(),
            phys_rect,
            0,
            color,
            Kind::Unspecified,
        )));
    }

    {
        let layer_map = layer_map_for_output(&render_output);
        push_capture_layer_elements(&layer_map, Layer::Overlay, scale, renderer, &mut elements, &mut markers);
        push_capture_layer_elements(&layer_map, Layer::Top, scale, renderer, &mut elements, &mut markers);
    }

    let now = std::time::Instant::now();
    for window in state.space.elements().rev() {
        if !state.window_belongs_to_output(window, &render_output) {
            continue;
        }
        let Some(win_loc) = state.space.element_location(window) else {
            continue;
        };
        let visual_loc = state
            .windows
            .iter()
            .find(|m| m.window == *window)
            .and_then(|m| m.active_visual_rect(now))
            .map_or(win_loc, |r| r.loc);
        let mut bbox = window.bbox_with_popups();
        let geom_loc = window.geometry().loc;
        bbox.loc += visual_loc - geom_loc;
        if !out_geo.overlaps(bbox) {
            continue;
        }
        let Some(surface) = window.wl_surface() else { continue };
        let render_loc: Point<i32, Physical> = (visual_loc - geom_loc - out_geo.loc).to_physical_precise_round(scale);
        for (popup, popup_offset) in PopupManager::popups_for_surface(&surface) {
            let popup_loc: Point<i32, Physical> =
                (visual_loc + popup_offset - popup.geometry().loc - out_geo.loc).to_physical_precise_round(scale);
            elements.extend(
                render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    popup_loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(CaptureOutputElement::Surface),
            );
        }
        elements.extend(
            render_elements_from_surface_tree(renderer, &surface, render_loc, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(CaptureOutputElement::Surface),
        );
    }

    {
        let layer_map = layer_map_for_output(&render_output);
        push_capture_layer_elements(&layer_map, Layer::Bottom, scale, renderer, &mut elements, &mut markers);
        push_capture_layer_elements(&layer_map, Layer::Background, scale, renderer, &mut elements, &mut markers);
    }

    if let Some(shaders) = blur_shaders
        && !state.game_mode.enabled
        && !markers.is_empty()
        && let Some(mode) = output.current_mode()
    {
        apply_capture_blur(&mut elements, markers, mode.size, scale, clear, shaders, renderer);
    }

    (elements, cursor_count)
}

fn push_capture_surface_tree(
    surface: &WlSurface,
    origin: Point<i32, Physical>,
    scale: f64,
    renderer: &mut GlesRenderer,
    out: &mut Vec<CaptureOutputElement>,
    markers: &mut Vec<BlurMarker>,
) {
    let start = out.len();
    out.extend(
        render_elements_from_surface_tree(renderer, surface, origin, scale, 1.0, Kind::Unspecified)
            .into_iter()
            .map(CaptureOutputElement::Surface),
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

fn push_capture_layer_elements(
    layer_map: &smithay::desktop::LayerMap,
    target: Layer,
    scale: f64,
    renderer: &mut GlesRenderer,
    out: &mut Vec<CaptureOutputElement>,
    markers: &mut Vec<BlurMarker>,
) {
    for layer in crate::backend::ordered_layers_front_to_back(layer_map, target) {
        let Some(geo) = layer_map.layer_geometry(layer) else { continue };
        let origin: Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
        let surface = layer.wl_surface();
        let fullscreen_blur = layer_uses_fullscreen_glass_blur(layer.namespace());
        for (popup, popup_offset) in PopupManager::popups_for_surface(surface) {
            let offset: Point<i32, Physical> = (popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
            push_capture_surface_tree(popup.wl_surface(), origin + offset, scale, renderer, out, markers);
        }
        let before = markers.len();
        let surf_start = out.len();
        push_capture_surface_tree(surface, origin, scale, renderer, out, markers);
        if fullscreen_blur {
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

/// Insert Dual-Kawase blurred backdrops under every surface in `markers` using the exact same
/// `blur::kawase` + `blur::finish_blur` foreground-alpha-masked pipeline as bare-metal DRM.
fn apply_capture_blur(
    elements: &mut Vec<CaptureOutputElement>,
    markers: Vec<BlurMarker>,
    output_size: Size<i32, Physical>,
    scale: f64,
    clear: Color32F,
    shaders: &BlurShaders,
    renderer: &mut GlesRenderer,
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
        let behind: Vec<RelocateRenderElement<&CaptureOutputElement>> = elements[marker.index..]
            .iter()
            .map(|e| RelocateRenderElement::from_element(e, (-area.loc.x, -area.loc.y), Relocate::Relative))
            .collect();
        let Ok(mut bg_tex) = renderer.create_buffer(Fourcc::Abgr8888, (area.size.w, area.size.h).into()) else {
            continue;
        };
        let rendered_bg = renderer.bind(&mut bg_tex).is_ok_and(|mut fb| {
            let mut tracker = OutputDamageTracker::new(area.size, scale, Transform::Normal);
            tracker.render_output(renderer, &mut fb, 0, &behind, clear).is_ok()
        });
        if !rendered_bg {
            continue;
        }
        let Ok(blurred) = crate::blur::kawase(renderer, shaders, bg_tex, area.size) else {
            continue;
        };
        let fg_mask = if marker.masked && marker.start < marker.index {
            let foreground: Vec<RelocateRenderElement<&CaptureOutputElement>> = elements[marker.start..marker.index]
                .iter()
                .map(|e| RelocateRenderElement::from_element(e, (-bbox.loc.x, -bbox.loc.y), Relocate::Relative))
                .collect();
            renderer.create_buffer(Fourcc::Abgr8888, (bbox.size.w, bbox.size.h).into()).ok().and_then(|mut fg_tex| {
                let ok = renderer.bind(&mut fg_tex).is_ok_and(|mut fb| {
                    let mut tracker = OutputDamageTracker::new(bbox.size, scale, Transform::Normal);
                    tracker.render_output(renderer, &mut fb, 0, &foreground, Color32F::TRANSPARENT).is_ok()
                });
                ok.then_some(fg_tex)
            })
        } else {
            None
        };
        let Ok(texture) = crate::blur::finish_blur(renderer, shaders, &blurred, area, bbox, fg_mask.as_ref()) else {
            continue;
        };
        let blur = BlurElement::new(Id::new(), CommitCounter::default(), texture, bbox, &marker.rects);
        elements.insert(marker.index, CaptureOutputElement::Blur(blur));
    }
}

/// Render `elements` into an offscreen buffer matching `output`'s mode, read back each requested region,
/// write top-down rows into each client's `wl_shm` buffer, and emit `damage`/`flags`/`ready` (or `failed`).
fn render_and_complete_screencopies<R, E>(
    renderer: &mut R,
    output: &Output,
    scale: f64,
    elements: &[E],
    clear: Color32F,
    requests: Vec<PendingScreencopy>,
) where
    R: Renderer + Offscreen<GlesTexture> + ExportMem,
    E: RenderElement<R>,
{
    let readback = output.current_mode().and_then(|mode| {
        let size: Size<i32, BufferCoord> = (mode.size.w, mode.size.h).into();
        let mut target: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, size).ok()?;
        let mut framebuffer = renderer.bind(&mut target).ok()?;
        let mut tracker = OutputDamageTracker::new(mode.size, scale, Transform::Normal);
        tracker.render_output(renderer, &mut framebuffer, 0, elements, clear).ok()?;
        let mut regions_read = Vec::with_capacity(requests.len());
        for pending in &requests {
            let (Ok(w), Ok(h)) = (i32::try_from(pending.width), i32::try_from(pending.height)) else {
                regions_read.push(None);
                continue;
            };
            let region = Rectangle::new(pending.origin.into(), (w, h).into());
            let read = renderer.copy_framebuffer(&framebuffer, region, Fourcc::Xrgb8888).ok().and_then(|mapping| {
                let flipped = mapping.flipped();
                renderer.map_texture(&mapping).ok().map(|bytes| (bytes.to_vec(), flipped))
            });
            regions_read.push(read);
        }
        Some(regions_read)
    });

    let now = clock_gettime(ClockId::Monotonic);
    let secs = u64::try_from(now.tv_sec).unwrap_or(0);
    let nanos = u32::try_from(now.tv_nsec).unwrap_or(0);
    for (idx, pending) in requests.into_iter().enumerate() {
        let pixels = readback.as_ref().and_then(|copies| copies.get(idx).cloned().flatten());
        let written = pixels.is_some_and(|(bytes, flipped)| {
            write_shm_rows(&pending.buffer, &bytes, pending.width, pending.height, flipped)
        });
        if written {
            if pending.with_damage {
                pending.frame.damage(0, 0, pending.width, pending.height);
            }
            pending.frame.flags(ScreencopyFlags::empty());
            pending.frame.ready(
                u32::try_from(secs >> 32).unwrap_or(0),
                u32::try_from(secs & 0xffff_ffff).unwrap_or(0),
                nanos,
            );
        } else {
            pending.frame.failed();
        }
    }
}

/// Draw one window into an offscreen buffer and copy it into the client's `wl_shm` buffer.
/// Returns `None` when any step failed.
fn render_window_capture<R>(state: &mut NeoDeskComp, renderer: &mut R, capture: &PendingCapture) -> Option<()>
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    let managed = state.windows.iter().find(|window| window.stable_id == capture.stable_id)?;
    let window = managed.window.clone();
    if capture.width <= 0 || capture.height <= 0 {
        return None;
    }
    // The window's geometry (its visible frame, without client-side shadows) starts at the buffer's top-left.
    let geometry_offset: Point<i32, Physical> =
        Point::<i32, Physical>::default() - window.geometry().loc.to_f64().to_physical(capture.scale).to_i32_round();
    let elements: Vec<WaylandSurfaceRenderElement<R>> =
        AsRenderElements::<R>::render_elements::<WaylandSurfaceRenderElement<R>>(
            &window,
            renderer,
            geometry_offset,
            Scale::from(capture.scale),
            1.0,
        );
    let size: Size<i32, BufferCoord> = (capture.width, capture.height).into();
    let mut target = renderer.create_buffer(Fourcc::Abgr8888, size).ok()?;
    let mut framebuffer = renderer.bind(&mut target).ok()?;
    let mut tracker = OutputDamageTracker::new((capture.width, capture.height), capture.scale, Transform::Normal);
    tracker.render_output(renderer, &mut framebuffer, 0, &elements, Color32F::TRANSPARENT).ok()?;
    let mapping = renderer.copy_framebuffer(&framebuffer, Rectangle::from_size(size), Fourcc::Xrgb8888).ok()?;
    let flipped = mapping.flipped();
    let bytes = renderer.map_texture(&mapping).ok()?;
    let width = u32::try_from(capture.width).ok()?;
    let height = u32::try_from(capture.height).ok()?;
    write_shm_rows(&capture.buffer, bytes, width, height, flipped).then_some(())
}

/// Copy `bytes` (tightly packed XRGB8888 rows in the order `flipped` describes, see `protocols::rows_top_down`)
/// into an XRGB8888 `wl_shm` buffer of exactly `width` x `height`, top row first. Returns whether the buffer
/// matched and was filled.
#[allow(unsafe_code)] // Smithay hands back the shm buffer as a raw pointer; every write is bounds-checked first
fn write_shm_rows(buffer: &WlBuffer, bytes: &[u8], width: u32, height: u32, flipped: bool) -> bool {
    let (Ok(row_bytes), Ok(rows)) = (usize::try_from(width).map(|w| w * 4), usize::try_from(height)) else {
        return false;
    };
    if bytes.len() < row_bytes.saturating_mul(rows) {
        return false;
    }
    with_buffer_contents_mut(buffer, |ptr, len, spec| {
        let expected = (i32::try_from(width).unwrap_or(-1), i32::try_from(height).unwrap_or(-1));
        if spec.format != wl_shm::Format::Xrgb8888 || (spec.width, spec.height) != expected {
            return false;
        }
        let stride = usize::try_from(spec.stride).unwrap_or(0);
        let offset = usize::try_from(spec.offset).unwrap_or(usize::MAX);
        if stride < row_bytes || offset.saturating_add(stride.saturating_mul(rows)) > len {
            return false;
        }
        // SAFETY: `ptr`/`len` describe the client's mapped shm pool; every write below stays inside
        // `offset + rows * stride <= len`, checked above.
        let dst = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        for (row, src) in crate::protocols::rows_top_down(bytes, row_bytes, rows, flipped).into_iter().enumerate() {
            let start = offset + row * stride;
            dst[start..start + row_bytes].copy_from_slice(src);
        }
        true
    })
    .unwrap_or(false)
}

/// Complete every queued IPC offscreen PNG capture (`CaptureWindow` / `CaptureWorkspace`) using `renderer`.
/// Works identically for active, background, and parked workspaces without switching workspaces or moving windows.
pub(crate) fn fulfill_pending_file_captures<R>(state: &mut NeoDeskComp, renderer: &mut R)
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    if fail_if_locked(state) {
        return;
    }
    let pending = std::mem::take(&mut state.pending_file_captures);
    for mut job in pending {
        let reply = match render_file_capture(state, renderer, &job.target, &job.path) {
            Ok((width, height)) => Reply::Captured { path: job.path.to_string_lossy().into_owned(), width, height },
            Err(message) => Reply::Error { message },
        };
        send_ipc_reply(&mut job.stream, &reply);
    }
}

/// Fail every queued IPC offscreen PNG capture when no renderer is available so callers never hang.
pub(crate) fn fail_pending_file_captures(state: &mut NeoDeskComp, reason: &str) {
    let pending = std::mem::take(&mut state.pending_file_captures);
    for mut job in pending {
        send_ipc_reply(&mut job.stream, &Reply::Error { message: reason.to_owned() });
    }
}

fn render_file_capture<R>(
    state: &NeoDeskComp,
    renderer: &mut R,
    target: &FileCaptureTarget,
    path: &Path,
) -> Result<(u32, u32), String>
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    let (width, height, bytes, flipped) = match target {
        FileCaptureTarget::Window { stable_id } => render_window_rgba(state, renderer, stable_id)?,
        FileCaptureTarget::Workspace { workspace, monitor } => {
            render_workspace_rgba(state, renderer, workspace, monitor.as_deref())?
        }
    };
    let row_bytes = usize::try_from(width).map_err(|_| "width overflow".to_owned())? * 4;
    let rows = usize::try_from(height).map_err(|_| "height overflow".to_owned())?;
    let mut top_down = Vec::with_capacity(row_bytes.saturating_mul(rows));
    for row in crate::protocols::rows_top_down(&bytes, row_bytes, rows, flipped) {
        top_down.extend_from_slice(row);
    }
    let png = encode_rgba_png(&top_down, width, height);
    write_png_atomic(path, &png).map_err(|err| format!("failed writing PNG {}: {err}", path.display()))?;
    Ok((width, height))
}

fn render_window_rgba<R>(
    state: &NeoDeskComp,
    renderer: &mut R,
    stable_id: &str,
) -> Result<(u32, u32, Vec<u8>, bool), String>
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    let managed = state
        .windows
        .iter()
        .find(|w| w.stable_id == stable_id)
        .ok_or_else(|| "window closed before capture completed".to_owned())?;
    let window = managed.window.clone();
    let geo = window.geometry();
    let logical_size = if geo.size.w > 0 && geo.size.h > 0 {
        geo.size
    } else if let Some(last) = managed.last_frame {
        last.size
    } else {
        return Err("window has no committed buffer yet".to_owned());
    };
    let scale = state
        .space
        .outputs_for_element(&window)
        .into_iter()
        .next()
        .or_else(|| {
            managed.last_frame.and_then(|rect| {
                let center = Point::from((
                    f64::from(rect.loc.x) + f64::from(rect.size.w) * 0.5,
                    f64::from(rect.loc.y) + f64::from(rect.size.h) * 0.5,
                ));
                state.output_at(center)
            })
        })
        .or_else(|| state.outputs.first().cloned())
        .map_or(1.0, |o| o.current_scale().fractional_scale());
    let phys_size: Size<i32, Physical> = logical_size.to_f64().to_physical(scale).to_i32_round();
    if phys_size.w <= 0 || phys_size.h <= 0 {
        return Err("window has empty physical dimensions".to_owned());
    }
    let geometry_offset: Point<i32, Physical> =
        Point::<i32, Physical>::default() - geo.loc.to_f64().to_physical(scale).to_i32_round();
    let elements: Vec<WaylandSurfaceRenderElement<R>> = AsRenderElements::<R>::render_elements::<
        WaylandSurfaceRenderElement<R>,
    >(
        &window, renderer, geometry_offset, Scale::from(scale), 1.0
    );
    readback_elements_rgba(renderer, phys_size, scale, &elements, Color32F::TRANSPARENT)
}

fn render_workspace_rgba<R>(
    state: &NeoDeskComp,
    renderer: &mut R,
    workspace: &str,
    monitor: Option<&str>,
) -> Result<(u32, u32, Vec<u8>, bool), String>
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    let output = monitor
        .and_then(|name| state.outputs.iter().find(|o| o.name() == name).cloned())
        .or_else(|| {
            state.windows.iter().find(|w| w.workspace == workspace && !w.minimised).and_then(|w| {
                state.space.outputs_for_element(&w.window).into_iter().next().or_else(|| {
                    w.last_frame.and_then(|rect| {
                        let center = Point::from((
                            f64::from(rect.loc.x) + f64::from(rect.size.w) * 0.5,
                            f64::from(rect.loc.y) + f64::from(rect.size.h) * 0.5,
                        ));
                        state.output_at(center)
                    })
                })
            })
        })
        .or_else(|| state.outputs.first().cloned())
        .ok_or_else(|| "no output available for workspace capture".to_owned())?;
    let mode = output.current_mode().ok_or_else(|| "output has no active mode".to_owned())?;
    let scale = output.current_scale().fractional_scale();
    let out_loc = state.space.output_geometry(&output).map_or_else(Point::default, |g| g.loc);

    let mut ws_windows: Vec<_> = state.windows.iter().filter(|w| w.workspace == workspace && !w.minimised).collect();
    // Front-to-back order matching Smithay's `render_output`.
    ws_windows.sort_by_key(|a| std::cmp::Reverse(a.focus_rank));

    let mut elements: Vec<WaylandSurfaceRenderElement<R>> = Vec::new();
    for managed in ws_windows {
        let win_geo = managed.window.geometry();
        let frame_loc = state
            .space
            .element_location(&managed.window)
            .map(|loc| loc + win_geo.loc)
            .or_else(|| managed.last_frame.map(|r| r.loc))
            .unwrap_or(out_loc);
        let elem_loc = frame_loc - out_loc - win_geo.loc;
        let phys_loc: Point<i32, Physical> = elem_loc.to_f64().to_physical(scale).to_i32_round();
        elements.extend(AsRenderElements::<R>::render_elements::<WaylandSurfaceRenderElement<R>>(
            &managed.window,
            renderer,
            phys_loc,
            Scale::from(scale),
            1.0,
        ));
    }
    let clear = Color32F::from(state.effects.backdrop_rgba);
    readback_elements_rgba(renderer, mode.size, scale, &elements, clear)
}

fn readback_elements_rgba<R, E>(
    renderer: &mut R,
    phys_size: Size<i32, Physical>,
    scale: f64,
    elements: &[E],
    clear: Color32F,
) -> Result<(u32, u32, Vec<u8>, bool), String>
where
    R: Renderer + Offscreen<GlesTexture> + ExportMem,
    E: RenderElement<R>,
{
    let size: Size<i32, BufferCoord> = (phys_size.w, phys_size.h).into();
    let mut target: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, size).map_err(|err| format!("offscreen buffer failed: {err}"))?;
    let mut framebuffer = renderer.bind(&mut target).map_err(|err| format!("offscreen bind failed: {err}"))?;
    let mut tracker = OutputDamageTracker::new(phys_size, scale, Transform::Normal);
    tracker
        .render_output(renderer, &mut framebuffer, 0, elements, clear)
        .map_err(|err| format!("offscreen render failed: {err}"))?;
    let mapping = renderer
        .copy_framebuffer(&framebuffer, Rectangle::from_size(size), Fourcc::Abgr8888)
        .map_err(|err| format!("framebuffer readback failed: {err}"))?;
    let flipped = mapping.flipped();
    let bytes = renderer.map_texture(&mapping).map_err(|err| format!("texture map failed: {err}"))?.to_vec();
    let width = u32::try_from(phys_size.w).map_err(|_| "negative width".to_owned())?;
    let height = u32::try_from(phys_size.h).map_err(|_| "negative height".to_owned())?;
    Ok((width, height, bytes, flipped))
}

fn write_png_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1_u32;
    let mut b = 0_u32;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], payload: &[u8]) {
    let len = u32::try_from(payload.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode tightly packed top-down `width * height * 4` RGBA bytes as a standard RFC 2083 PNG using
/// zero-dependency zlib stored DEFLATE blocks.
pub(crate) fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let row_bytes = usize::try_from(width).unwrap_or(0) * 4;
    let rows = usize::try_from(height).unwrap_or(0);
    let mut raw = Vec::with_capacity((row_bytes + 1).saturating_mul(rows));
    for r in 0..rows {
        raw.push(0); // filter type 0 (None)
        let start = r * row_bytes;
        let end = (start + row_bytes).min(rgba.len());
        if start < end {
            raw.extend_from_slice(&rgba[start..end]);
        }
    }

    // Zlib stream: CMF=0x78, FLG=0x01 + uncompressed DEFLATE stored blocks (<= 65,535 bytes each) + Adler-32.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0_usize;
    loop {
        let remaining = raw.len().saturating_sub(offset);
        let chunk_len = remaining.min(65_535);
        let is_final = offset + chunk_len >= raw.len();
        zlib.push(u8::from(is_final));
        let len16 = u16::try_from(chunk_len).unwrap_or(0);
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
        if is_final {
            break;
        }
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0_u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit depth
    ihdr[9] = 6; // RGBA color type
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", &zlib);
    push_png_chunk(&mut png, *b"IEND", &[]);
    png
}
