//! Test-only: a real GLES renderer on the machine's first usable EGL device (a GPU render node or Mesa's software
//! rasteriser), never a display or the owner's session. The compositor's shaders and offscreen passes are checked
//! against it pixel by pixel.

use smithay::backend::allocator::Fourcc;
use smithay::backend::egl::{EGLContext, EGLDevice, EGLDisplay};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexProgram, GlesTexture, Uniform};
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, ImportMem, Offscreen, Renderer};
use smithay::utils::{Buffer as BufferCoord, Physical, Rectangle, Size, Transform};

/// Bytes per RGBA pixel.
pub const BPP: usize = 4;

/// A GLES renderer on the first EGL device that can host one.
///
/// # Panics
/// No EGL device can host a renderer (install Mesa).
#[allow(unsafe_code)] // EGL display and renderer creation are `unsafe` in Smithay; the device outlives both here
pub fn renderer() -> GlesRenderer {
    let devices = EGLDevice::enumerate().expect("EGL device enumeration");
    for device in devices {
        // SAFETY: `device` is a live EGL device from enumeration; the display keeps what it needs alive.
        let Ok(display) = (unsafe { EGLDisplay::new(device) }) else { continue };
        let Ok(context) = EGLContext::new(&display) else { continue };
        // SAFETY: the context is fresh and owned by the renderer from here on.
        if let Ok(renderer) = unsafe { GlesRenderer::new(context) } {
            return renderer;
        }
    }
    panic!("no EGL device can host a GLES renderer (install Mesa)");
}

/// A `w` x `h` texture whose pixel `(x, y)` (top-left origin, as a client buffer) is `pixel(x, y)` (RGBA bytes).
pub fn upload(renderer: &mut GlesRenderer, w: i32, h: i32, pixel: impl Fn(i32, i32) -> [u8; 4]) -> GlesTexture {
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            data.extend_from_slice(&pixel(x, y));
        }
    }
    renderer.import_memory(&data, Fourcc::Abgr8888, (w, h).into(), false).expect("upload")
}

/// Draw `src` (of `src_size`) over a fresh transparent target of `dst_size`, as the output composites a surface.
pub fn draw_into(
    renderer: &mut GlesRenderer,
    src: &GlesTexture,
    src_size: Size<i32, Physical>,
    dst_size: Size<i32, Physical>,
    program: Option<&GlesTexProgram>,
    uniforms: &[Uniform<'_>],
) -> GlesTexture {
    let mut target: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (dst_size.w, dst_size.h).into()).expect("target");
    {
        let mut framebuffer = renderer.bind(&mut target).expect("bind");
        let mut frame = renderer.render(&mut framebuffer, dst_size, Transform::Normal).expect("frame");
        let full = Rectangle::from_size(dst_size);
        frame.clear(Color32F::TRANSPARENT, &[full]).expect("clear");
        let src_rect: Rectangle<f64, BufferCoord> = Rectangle::from_size((src_size.w, src_size.h).into()).to_f64();
        frame
            .render_texture_from_to(src, src_rect, full, &[full], &[], Transform::Normal, 1.0, program, uniforms)
            .expect("draw");
        let _ = frame.finish().expect("finish");
    }
    target
}

/// Read `texture` (of `size`) back as the production capture path does: raw rows and the mapping's `flipped()`.
pub fn read_raw(renderer: &mut GlesRenderer, texture: &mut GlesTexture, size: Size<i32, Physical>) -> (Vec<u8>, bool) {
    let region: Rectangle<i32, BufferCoord> = Rectangle::from_size((size.w, size.h).into());
    let framebuffer = renderer.bind(texture).expect("bind");
    let mapping = renderer.copy_framebuffer(&framebuffer, region, Fourcc::Abgr8888).expect("copy");
    drop(framebuffer);
    let flipped = smithay::backend::renderer::TextureMapping::flipped(&mapping);
    let bytes = renderer.map_texture(&mapping).expect("map").to_vec();
    (bytes, flipped)
}

/// `texture` read back as top-down RGBA rows, using the compositor's own row-order rule.
pub fn read_top_down(renderer: &mut GlesRenderer, texture: &mut GlesTexture, size: Size<i32, Physical>) -> Vec<u8> {
    let (bytes, flipped) = read_raw(renderer, texture, size);
    let row_bytes = usize::try_from(size.w).expect("width") * BPP;
    let rows = usize::try_from(size.h).expect("height");
    crate::protocols::rows_top_down(&bytes, row_bytes, rows, flipped).concat()
}

/// The RGBA pixel at `(x, y)` of top-down rows `width` pixels wide.
pub fn pixel(rows: &[u8], width: i32, x: i32, y: i32) -> [u8; 4] {
    let at =
        (usize::try_from(y).expect("y") * usize::try_from(width).expect("w") + usize::try_from(x).expect("x")) * BPP;
    [rows[at], rows[at + 1], rows[at + 2], rows[at + 3]]
}
