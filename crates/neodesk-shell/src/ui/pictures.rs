//! Pictures kept once, on the GPU: the wallpaper and the switcher's window pictures.
//!
//! A `gdk::MemoryTexture` keeps its pixels in this process for as long as it is shown, and GTK's GL renderer
//! uploads its own copy to draw it, so every picture was kept twice (live: the wallpaper 12 MB and the switcher's
//! last three window pictures 8.8 MB, in memory on top of the GPU's copies). [`texture`] uploads the pixels into a
//! texture of a GL context shared with the display's, hands it to GTK with `GdkGLTextureBuilder` (the renderer's
//! contexts share with the display's, so it samples this texture as it is), and lets the pixels go. The texture
//! and its fence are deleted when GTK lets go of it (replaced, or its window gone).
//!
//! A window drawn by another renderer (`GSK_RENDERER=cairo`, Vulkan) or a display without GL keeps the picture as a
//! memory texture, as before; so does a picture in a format GL is not handed here.

use std::cell::RefCell;

use gtk::gdk;
use gtk::prelude::*;

use super::gl::{self, Layout, Rows};

const GL_RGB: u32 = 0x1907;
const GL_RGBA: u32 = 0x1908;
const GL_RGB8: i32 = 0x8051;
const GL_RGBA8: i32 = 0x8058;
const MIN_GL: (i32, i32) = (3, 0); // sized formats, UNPACK_ROW_LENGTH and fences, in GL and GLES alike

thread_local! {
    /// The pictures' own context, made once per display (GL contexts are used on the thread they were made on).
    static CONTEXT: RefCell<Option<gdk::GLContext>> = const { RefCell::new(None) };
}

/// A picture's pixels: rows of `stride` bytes, one byte a channel.
#[derive(Debug, Clone)]
pub struct Pixels {
    /// The rows.
    pub bytes: glib::Bytes,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// `R8g8b8` or `R8g8b8a8Premultiplied` go to the GPU; any other format stays a memory texture.
    pub format: gdk::MemoryFormat,
}

/// Where a picture is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// A GL texture: one copy, on the GPU.
    Gpu,
    /// A memory texture (the reason the GPU could not keep it).
    Memory(&'static str),
}

/// A texture for `pixels`, to be drawn in `widget`'s window: on the GPU when that window is drawn with GL, else a
/// memory texture. With `mipmaps`, a GPU texture has its mipmaps made (for views that draw it at less than half its
/// size, as GTK's renderer would make them for its own copy).
pub fn texture(widget: &impl IsA<gtk::Widget>, pixels: &Pixels, mipmaps: bool) -> gdk::Texture {
    let (texture, kept) = match on_gpu(widget.as_ref(), pixels, mipmaps) {
        Ok(texture) => (texture, Kept::Gpu),
        Err(reason) => (in_memory(pixels), Kept::Memory(reason)),
    };
    if crate::trace::enabled() {
        glib::g_message!("neodesk-shell", "picture {}x{}: {kept:?}", pixels.width, pixels.height);
    }
    texture
}

fn in_memory(pixels: &Pixels) -> gdk::Texture {
    gdk::MemoryTexture::new(pixels.width, pixels.height, pixels.format, &pixels.bytes, pixels.stride).upcast()
}

/// The layout GL reads `pixels` with, or why it cannot.
///
/// # Errors
/// A format other than RGB or premultiplied RGBA bytes, rows GL cannot step through, or too few bytes.
pub fn layout(pixels: &Pixels) -> Result<Layout, &'static str> {
    let (internal, format, channels) = match pixels.format {
        gdk::MemoryFormat::R8g8b8 => (GL_RGB8, GL_RGB, 3),
        gdk::MemoryFormat::R8g8b8a8Premultiplied => (GL_RGBA8, GL_RGBA, 4),
        _ => return Err("a format the GPU is not handed"),
    };
    let (Ok(width), Ok(height)) = (usize::try_from(pixels.width), usize::try_from(pixels.height)) else {
        return Err("no size");
    };
    if width == 0 || height == 0 {
        return Err("no size");
    }
    let tight = width * channels;
    let rows = if pixels.stride == tight {
        Rows { alignment: 1, length: 0 }
    } else if pixels.stride == tight.next_multiple_of(4) {
        Rows { alignment: 4, length: 0 }
    } else if pixels.stride > tight && pixels.stride.is_multiple_of(channels) {
        Rows { alignment: 1, length: i32::try_from(pixels.stride / channels).map_err(|_| "rows too long")? }
    } else {
        return Err("rows GL cannot step through");
    };
    if pixels.bytes.len() < pixels.stride * (height - 1) + tight {
        return Err("fewer bytes than the rows");
    }
    Ok(Layout { internal, format, size: (pixels.width, pixels.height), rows })
}

fn on_gpu(widget: &gtk::Widget, pixels: &Pixels, mipmaps: bool) -> Result<gdk::Texture, &'static str> {
    let renderer = widget.native().and_then(|native| native.renderer()).ok_or("the window is not drawn yet")?;
    if !renderer.is::<gtk::gsk::GLRenderer>() {
        return Err("the window is not drawn with GL");
    }
    let layout = layout(pixels)?;
    let context = context(&widget.display())?;
    let previous = gdk::GLContext::current();
    context.make_current();
    let uploaded = gl::upload(&pixels.bytes, layout, mipmaps);
    match &previous {
        Some(previous) => previous.make_current(),
        None => gdk::GLContext::clear_current(),
    }
    let (id, fence) = uploaded.ok_or("GL could not take the picture")?;
    let builder = gdk::GLTextureBuilder::new()
        .set_context(Some(&context))
        .set_id(id)
        .set_width(pixels.width)
        .set_height(pixels.height)
        .set_format(pixels.format)
        .set_has_mipmap(mipmaps)
        .set_sync(Some(fence as *const std::ffi::c_void));
    let made_in = glib::thread_guard::ThreadGuard::new(context); // deleted with the context it was made in
    // SAFETY (of the builder's contract): the texture `id` is a complete 2D texture of the context, in the format
    // and size given, which nothing else writes to; GTK waits on the fence before reading it, and calls the release
    // function once it no longer reads it.
    #[allow(unsafe_code)]
    let texture = unsafe { builder.build_with_release_func(move || release(made_in, id, fence)) };
    Ok(texture)
}

/// GTK let go of a texture: delete it and its fence, on the main loop with the context it was made in current (GTK
/// may let go while it draws with its own context; that context is made current again after).
fn release(context: glib::thread_guard::ThreadGuard<gdk::GLContext>, id: u32, fence: usize) {
    glib::idle_add_once(move || {
        let context = context.get_ref(); // the main thread's, where the idle callback runs
        let previous = gdk::GLContext::current();
        context.make_current();
        gl::delete_texture(id, fence);
        match &previous {
            Some(previous) => previous.make_current(),
            None => gdk::GLContext::clear_current(),
        }
        if crate::trace::enabled() {
            glib::g_message!("neodesk-shell", "picture released");
        }
    });
}

/// The pictures' context for `display` (the orb draws with it too): made and realized once; an error when the
/// display has no GL (or too old).
///
/// # Errors
/// The display has no GL, its context cannot be made, or its GL is older than 3.0.
pub fn context(display: &gdk::Display) -> Result<gdk::GLContext, &'static str> {
    if let Some(context) = CONTEXT.with(|cell| cell.borrow().clone())
        && GLContextExt::display(&context).as_ref() == Some(display)
    {
        return Ok(context);
    }
    let context = display.create_gl_context().map_err(|_| "the display has no GL")?;
    context.realize().map_err(|_| "the display's GL context could not be made")?;
    if context.version() < MIN_GL {
        return Err("the display's GL is older than 3.0");
    }
    CONTEXT.with(|cell| cell.replace(Some(context.clone())));
    Ok(context)
}

#[cfg(test)]
mod tests {
    use super::{Pixels, Rows, layout};
    use gtk::gdk::MemoryFormat;

    fn pixels(width: i32, height: i32, stride: usize, format: MemoryFormat, len: usize) -> Pixels {
        Pixels { bytes: glib::Bytes::from_owned(vec![0_u8; len]), width, height, stride, format }
    }

    #[test]
    fn rows_are_read_as_they_lie() {
        let tight = layout(&pixels(5, 2, 15, MemoryFormat::R8g8b8, 30)).expect("tight rows");
        assert_eq!(tight.rows, Rows { alignment: 1, length: 0 });
        let padded = layout(&pixels(5, 2, 16, MemoryFormat::R8g8b8, 31)).expect("rows padded to four bytes");
        assert_eq!(padded.rows, Rows { alignment: 4, length: 0 }, "the last row needs no padding");
        let wide = layout(&pixels(5, 2, 24, MemoryFormat::R8g8b8, 39)).expect("rows with room after them");
        assert_eq!(wide.rows, Rows { alignment: 1, length: 8 });
        let rgba = layout(&pixels(3, 1, 12, MemoryFormat::R8g8b8a8Premultiplied, 12)).expect("premultiplied RGBA");
        assert_eq!((rgba.internal, rgba.format), (super::GL_RGBA8, super::GL_RGBA));
    }

    #[test]
    fn what_gl_is_not_handed_stays_in_memory() {
        assert!(layout(&pixels(5, 2, 15, MemoryFormat::R8g8b8a8, 30)).is_err(), "straight alpha");
        assert!(layout(&pixels(5, 2, 17, MemoryFormat::R8g8b8, 32)).is_err(), "rows no step fits");
        assert!(layout(&pixels(5, 2, 15, MemoryFormat::R8g8b8, 29)).is_err(), "a byte short");
        assert!(layout(&pixels(0, 2, 15, MemoryFormat::R8g8b8, 30)).is_err(), "no width");
    }
}
