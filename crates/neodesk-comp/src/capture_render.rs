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

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement;
use smithay::backend::renderer::element::surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree};
use smithay::backend::renderer::element::{AsRenderElements, Kind, RenderElement};
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::{
    Color32F, ExportMem, ImportAll, ImportMem, Offscreen, Renderer, RendererSuper, Texture, TextureMapping,
};
use smithay::desktop::{PopupManager, layer_map_for_output};
use smithay::input::pointer::CursorImageStatus;
use smithay::output::Output;
use smithay::reexports::rustix::time::{ClockId, clock_gettime};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::{wl_output, wl_shm};
use smithay::utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shm::with_buffer_contents_mut;
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason;
use wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::Flags as ScreencopyFlags;

use crate::backend::surface_cursor_hotspot;
use crate::cursor::CursorThemeCache;
use crate::protocols::{PendingCapture, PendingScreencopy};
use crate::state::NeoDeskComp;

smithay::backend::renderer::element::render_elements! {
    /// Composite element enum rendered offscreen for headless and nested output screencopies.
    CaptureOutputElement<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Cursor = MemoryRenderBufferRenderElement<R>,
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
    let cursor_end = cursor_count.min(elements.len());
    let (with_cursor, without_cursor): (Vec<_>, Vec<_>) = mine.into_iter().partition(|p| p.overlay_cursor);
    if !without_cursor.is_empty() {
        render_and_complete_screencopies(renderer, output, &elements[cursor_end..], clear, without_cursor);
    }
    if !with_cursor.is_empty() {
        render_and_complete_screencopies(renderer, output, elements, clear, with_cursor);
    }
}

/// Complete every queued `zwlr_screencopy_frame_v1` on headless and nested backends using `renderer`.
/// Requests for unknown or powered-off outputs fail immediately; none is ever left unanswered.
pub(crate) fn fulfill_pending_screencopies<R>(
    state: &mut NeoDeskComp,
    renderer: &mut R,
    mut cursor_cache: Option<&mut CursorThemeCache>,
) where
    R: Renderer + ImportAll + ImportMem + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + Send + 'static,
{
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
        let (elements, cursor_count) =
            build_capture_output_elements(state, &output, renderer, want_cursor, cursor_cache.as_deref_mut());
        let cursor_end = cursor_count.min(elements.len());
        let (with_cursor, without_cursor): (Vec<_>, Vec<_>) = group.into_iter().partition(|p| p.overlay_cursor);
        if !without_cursor.is_empty() {
            render_and_complete_screencopies(renderer, &output, &elements[cursor_end..], clear, without_cursor);
        }
        if !with_cursor.is_empty() {
            render_and_complete_screencopies(renderer, &output, &elements, clear, with_cursor);
        }
    }
}

/// Build the front-to-back render elements for `output` on headless/nested backends (cursor, Overlay/Top layers,
/// windows overlapping `output`, Bottom/Background layers). Returns `(elements, cursor_count)`.
fn build_capture_output_elements<R>(
    state: &NeoDeskComp,
    output: &Output,
    renderer: &mut R,
    include_cursor: bool,
    cursor_cache: Option<&mut CursorThemeCache>,
) -> (Vec<CaptureOutputElement<R>>, usize)
where
    R: Renderer + ImportAll + ImportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + Send + 'static,
{
    let scale = output.current_scale().fractional_scale();
    let out_geo =
        state.space.output_geometry(output).unwrap_or_else(|| Rectangle::new((0, 0).into(), (1280, 800).into()));
    let mut elements: Vec<CaptureOutputElement<R>> = Vec::new();

    if include_cursor && out_geo.to_f64().contains(state.pointer_location) {
        let local = state.pointer_location - out_geo.loc.to_f64();
        match &state.cursor_status {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(surf) => {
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
                    let image = cache.get(*icon, scale);
                    let pos =
                        (local.x * scale - f64::from(image.hotspot.0), local.y * scale - f64::from(image.hotspot.1));
                    if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        pos,
                        &image.buffer,
                        None,
                        None,
                        None,
                        Kind::Cursor,
                    ) {
                        elements.push(CaptureOutputElement::Cursor(elem));
                    }
                }
            }
        }
    }
    let cursor_count = elements.len();

    {
        let layer_map = layer_map_for_output(output);
        push_capture_layer_elements(&layer_map, Layer::Overlay, scale, renderer, &mut elements);
        push_capture_layer_elements(&layer_map, Layer::Top, scale, renderer, &mut elements);
    }

    for window in state.space.elements().rev() {
        let Some(win_loc) = state.space.element_location(window) else {
            continue;
        };
        let mut bbox = window.bbox();
        let geom_loc = window.geometry().loc;
        bbox.loc += win_loc - geom_loc;
        if !out_geo.overlaps(bbox) {
            continue;
        }
        let Some(surface) = window.wl_surface() else { continue };
        let render_loc: Point<i32, Physical> = (win_loc - geom_loc - out_geo.loc).to_physical_precise_round(scale);
        for (popup, popup_offset) in PopupManager::popups_for_surface(&surface) {
            let offset: Point<i32, Physical> = (popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
            elements.extend(
                render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    render_loc + offset,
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
        let layer_map = layer_map_for_output(output);
        push_capture_layer_elements(&layer_map, Layer::Bottom, scale, renderer, &mut elements);
        push_capture_layer_elements(&layer_map, Layer::Background, scale, renderer, &mut elements);
    }

    (elements, cursor_count)
}

fn push_capture_layer_elements<R>(
    layer_map: &smithay::desktop::LayerMap,
    target: Layer,
    scale: f64,
    renderer: &mut R,
    out: &mut Vec<CaptureOutputElement<R>>,
) where
    R: Renderer + ImportAll + ImportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    for layer in layer_map.layers_on(target).rev() {
        let Some(geo) = layer_map.layer_geometry(layer) else { continue };
        let origin: Point<i32, Physical> = geo.loc.to_physical_precise_round(scale);
        let surface = layer.wl_surface();
        for (popup, popup_offset) in PopupManager::popups_for_surface(surface) {
            let offset: Point<i32, Physical> = (popup_offset - popup.geometry().loc).to_physical_precise_round(scale);
            out.extend(
                render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    origin + offset,
                    scale,
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(CaptureOutputElement::Surface),
            );
        }
        out.extend(
            render_elements_from_surface_tree(renderer, surface, origin, scale, 1.0, Kind::Unspecified)
                .into_iter()
                .map(CaptureOutputElement::Surface),
        );
    }
}

/// Render `elements` into an offscreen buffer matching `output`'s mode, read back each requested region,
/// write top-down rows into each client's `wl_shm` buffer, and emit `damage`/`flags`/`ready` (or `failed`).
fn render_and_complete_screencopies<R, E>(
    renderer: &mut R,
    output: &Output,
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
        let mut tracker =
            OutputDamageTracker::new(mode.size, output.current_scale().fractional_scale(), Transform::Normal);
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
