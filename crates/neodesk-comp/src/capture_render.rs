// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Window capture rendering shared by every backend: draw one window offscreen at capture time (never from
//! the on-screen frame, so windows on other workspaces capture too), read the pixels back and fill the
//! client's `wl_shm` buffer. Any step failing answers `failed` — a capture is never answered with fake
//! pixels, and a locked session's captures are all refused.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::element::AsRenderElements;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::gles::GlesTexture;
use smithay::backend::renderer::{
    Color32F, ExportMem, ImportAll, Offscreen, Renderer, RendererSuper, Texture, TextureMapping,
};
use smithay::reexports::wayland_server::protocol::wl_output;
use smithay::utils::{Rectangle, Scale, Size, Transform};
use smithay::wayland::shm::with_buffer_contents_mut;
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason;

use crate::protocols::PendingCapture;
use crate::state::NeoDeskComp;

/// Complete every queued window capture with `renderer`, then answer `ready` (with the real `transform`)
/// or `failed`.
pub(crate) fn fulfill_pending_captures<R>(state: &mut NeoDeskComp, renderer: &mut R)
where
    R: Renderer + ImportAll + Offscreen<GlesTexture> + ExportMem,
    <R as RendererSuper>::TextureId: Texture + Clone + 'static,
{
    let pending = std::mem::take(&mut state.protocols.pending_captures);
    if state.is_locked() {
        // A locked session never leaks window pixels: every capture is refused, none is left hanging.
        for capture in pending {
            capture.frame.failed(FailureReason::Unknown);
        }
        return;
    }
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

/// Fail every queued window capture at once: this backend has no renderer to draw with, so no capture may
/// hang waiting for pixels that can never come.
pub(crate) fn fail_pending_captures(state: &mut NeoDeskComp) {
    let pending = std::mem::take(&mut state.protocols.pending_captures);
    if pending.is_empty() {
        return;
    }
    crate::log_line(&format!("failing {} window capture(s): no capture renderer on this backend", pending.len()));
    for capture in pending {
        capture.frame.failed(FailureReason::Unknown);
    }
}

/// Draw one window into an offscreen buffer and copy it into the client's `wl_shm` buffer.
/// Returns `None` when any step failed.
#[allow(unsafe_code)] // Smithay hands back the shm buffer as a raw pointer; every write is bounds-checked first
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
    let geometry_offset: smithay::utils::Point<i32, smithay::utils::Physical> =
        smithay::utils::Point::<i32, smithay::utils::Physical>::default()
            - window.geometry().loc.to_f64().to_physical(capture.scale).to_i32_round();
    let elements: Vec<WaylandSurfaceRenderElement<R>> =
        AsRenderElements::<R>::render_elements::<WaylandSurfaceRenderElement<R>>(
            &window,
            renderer,
            geometry_offset,
            Scale::from(capture.scale),
            1.0,
        );
    let size: Size<i32, smithay::utils::Buffer> = (capture.width, capture.height).into();
    let mut target = renderer.create_buffer(Fourcc::Abgr8888, size).ok()?;
    let mut framebuffer = renderer.bind(&mut target).ok()?;
    let mut tracker = OutputDamageTracker::new((capture.width, capture.height), capture.scale, Transform::Normal);
    tracker.render_output(renderer, &mut framebuffer, 0, &elements, Color32F::TRANSPARENT).ok()?;
    let mapping = renderer.copy_framebuffer(&framebuffer, Rectangle::from_size(size), Fourcc::Xrgb8888).ok()?;
    let flipped = mapping.flipped();
    let bytes = renderer.map_texture(&mapping).ok()?;
    let row_bytes = usize::try_from(capture.width).ok()?.checked_mul(4)?;
    let height = usize::try_from(capture.height).ok()?;
    if bytes.len() < row_bytes.checked_mul(height)? {
        return None;
    }
    let copied = with_buffer_contents_mut(&capture.buffer, |ptr, len, spec| {
        if spec.format != smithay::reexports::wayland_server::protocol::wl_shm::Format::Xrgb8888
            || spec.width != capture.width
            || spec.height != capture.height
        {
            return false;
        }
        let stride = usize::try_from(spec.stride).unwrap_or(0);
        if stride < row_bytes || len < stride.saturating_mul(height) {
            return false;
        }
        // SAFETY: `ptr`/`len` describe the client's shm buffer; every write stays within `len` rows of `stride`.
        let dst = unsafe { std::slice::from_raw_parts_mut(ptr, len) };
        for (row, src) in crate::protocols::rows_top_down(bytes, row_bytes, height, flipped).into_iter().enumerate() {
            dst[row * stride..row * stride + row_bytes].copy_from_slice(src);
        }
        true
    });
    copied.ok().and_then(|ok| ok.then_some(()))
}
