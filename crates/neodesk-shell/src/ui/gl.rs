//! The few OpenGL ES 3 calls the orb and the pictures kept on the GPU need, through libglvnd's `libGLESv2`.
//!
//! Foreign calls into the GL library, the typed boundary the Python implementation had in `ui/gl.py`. Every function
//! is called with the pictures' own context current (`ui/pictures.rs`): [`upload`] and [`delete_texture`] for the
//! pictures, the program, the targets and [`draw_into`] for the orb (`ui/orb.rs`). libglvnd dispatches each call to
//! the driver behind the current context.
#![allow(unsafe_code)] // foreign calls into libGLESv2; every call site states why it is sound

use std::ffi::{CString, c_char, c_float, c_int, c_uint};

const VERTEX_SHADER: c_uint = 0x8B31;
const FRAGMENT_SHADER: c_uint = 0x8B30;
const COMPILE_STATUS: c_uint = 0x8B81;
const LINK_STATUS: c_uint = 0x8B82;
const INFO_LOG_LENGTH: c_uint = 0x8B84;
const TRIANGLES: c_uint = 0x0004;
const BLEND: c_uint = 0x0BE2;

#[link(name = "GLESv2")]
unsafe extern "C" {
    fn glCreateShader(kind: c_uint) -> c_uint;
    fn glShaderSource(shader: c_uint, count: c_int, strings: *const *const c_char, lengths: *const c_int);
    fn glCompileShader(shader: c_uint);
    fn glGetShaderiv(shader: c_uint, name: c_uint, value: *mut c_int);
    fn glGetShaderInfoLog(shader: c_uint, size: c_int, length: *mut c_int, log: *mut c_char);
    fn glDeleteShader(shader: c_uint);
    fn glCreateProgram() -> c_uint;
    fn glAttachShader(program: c_uint, shader: c_uint);
    fn glLinkProgram(program: c_uint);
    fn glGetProgramiv(program: c_uint, name: c_uint, value: *mut c_int);
    fn glGetProgramInfoLog(program: c_uint, size: c_int, length: *mut c_int, log: *mut c_char);
    fn glDeleteProgram(program: c_uint);
    fn glUseProgram(program: c_uint);
    fn glGetUniformLocation(program: c_uint, name: *const c_char) -> c_int;
    fn glUniform2f(location: c_int, x: c_float, y: c_float);
    fn glUniform3f(location: c_int, x: c_float, y: c_float, z: c_float);
    fn glUniform1fv(location: c_int, count: c_int, values: *const c_float);
    fn glUniform4fv(location: c_int, count: c_int, values: *const c_float);
    fn glGenVertexArrays(count: c_int, arrays: *mut c_uint);
    fn glBindVertexArray(array: c_uint);
    fn glDeleteVertexArrays(count: c_int, arrays: *const c_uint);
    fn glDisable(capability: c_uint);
    fn glDrawArrays(mode: c_uint, first: c_int, count: c_int);
    fn glGenTextures(count: c_int, textures: *mut c_uint);
    fn glBindTexture(target: c_uint, texture: c_uint);
    fn glTexParameteri(target: c_uint, name: c_uint, value: c_int);
    fn glPixelStorei(name: c_uint, value: c_int);
    fn glTexImage2D(
        target: c_uint,
        level: c_int,
        internal: c_int,
        width: c_int,
        height: c_int,
        border: c_int,
        format: c_uint,
        kind: c_uint,
        pixels: *const std::ffi::c_void,
    );
    fn glGenerateMipmap(target: c_uint);
    fn glDeleteTextures(count: c_int, textures: *const c_uint);
    fn glFenceSync(condition: c_uint, flags: c_uint) -> *const std::ffi::c_void;
    fn glDeleteSync(sync: *const std::ffi::c_void);
    fn glFlush();
    fn glGetError() -> c_uint;
    fn glGenFramebuffers(count: c_int, framebuffers: *mut c_uint);
    fn glBindFramebuffer(target: c_uint, framebuffer: c_uint);
    fn glFramebufferTexture2D(
        target: c_uint,
        attachment: c_uint,
        texture_target: c_uint,
        texture: c_uint,
        level: c_int,
    );
    fn glCheckFramebufferStatus(target: c_uint) -> c_uint;
    fn glViewport(x: c_int, y: c_int, width: c_int, height: c_int);
}

const FRAMEBUFFER: c_uint = 0x8D40;
const COLOR_ATTACHMENT0: c_uint = 0x8CE0;
const FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
const RGBA: c_uint = 0x1908;
const RGBA8: c_int = 0x8058;

const TEXTURE_2D: c_uint = 0x0DE1;
const TEXTURE_MIN_FILTER: c_uint = 0x2801;
const TEXTURE_MAG_FILTER: c_uint = 0x2800;
const TEXTURE_WRAP_S: c_uint = 0x2802;
const TEXTURE_WRAP_T: c_uint = 0x2803;
const LINEAR: c_int = 0x2601;
const LINEAR_MIPMAP_LINEAR: c_int = 0x2703;
const CLAMP_TO_EDGE: c_int = 0x812F;
const UNPACK_ALIGNMENT: c_uint = 0x0CF5;
const UNPACK_ROW_LENGTH: c_uint = 0x0CF2;
const UNSIGNED_BYTE: c_uint = 0x1401;
const SYNC_GPU_COMMANDS_COMPLETE: c_uint = 0x9117;
const NO_ERROR: c_uint = 0;

/// How a picture's rows lie in memory, in GL's terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rows {
    /// `UNPACK_ALIGNMENT`: 1, or 4 when each row is padded to four bytes.
    pub alignment: c_int,
    /// `UNPACK_ROW_LENGTH` in pixels (0: the width).
    pub length: c_int,
}

/// The pixel layout GL reads for a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Sized internal format (`RGB8`, `RGBA8`).
    pub internal: c_int,
    /// Format of the pixels handed over (`RGB`, `RGBA`), one byte a channel.
    pub format: c_uint,
    /// Width and height in pixels.
    pub size: (c_int, c_int),
    /// The rows' layout.
    pub rows: Rows,
}

/// Upload `pixels` laid out as `layout` into a new texture (with its mipmaps when asked), and fence it: the texture
/// and the fence, or None when GL reported an error (nothing is left behind then).
///
/// The caller has made a context current and checked that `pixels` holds every row `layout` describes.
#[must_use]
pub fn upload(pixels: &[u8], layout: Layout, mipmaps: bool) -> Option<(c_uint, usize)> {
    let mut texture: c_uint = 0;
    let min_filter = if mipmaps { LINEAR_MIPMAP_LINEAR } else { LINEAR };
    // SAFETY: a context is current (the caller's contract); `pixels` holds the rows GL reads for `layout` (the
    // caller checked its length), and outlives glTexImage2D, which copies them before it returns.
    unsafe {
        while glGetError() != NO_ERROR {} // earlier errors are not this upload's
        glGenTextures(1, &raw mut texture);
        glBindTexture(TEXTURE_2D, texture);
        glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, min_filter);
        glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR);
        glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE);
        glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE);
        glPixelStorei(UNPACK_ALIGNMENT, layout.rows.alignment);
        glPixelStorei(UNPACK_ROW_LENGTH, layout.rows.length);
        let (width, height) = layout.size;
        glTexImage2D(
            TEXTURE_2D,
            0,
            layout.internal,
            width,
            height,
            0,
            layout.format,
            UNSIGNED_BYTE,
            pixels.as_ptr().cast(),
        );
        glPixelStorei(UNPACK_ALIGNMENT, 4);
        glPixelStorei(UNPACK_ROW_LENGTH, 0);
        if mipmaps {
            glGenerateMipmap(TEXTURE_2D);
        }
        glBindTexture(TEXTURE_2D, 0);
        let fence = glFenceSync(SYNC_GPU_COMMANDS_COMPLETE, 0);
        glFlush(); // the fence reaches the GPU, so it signals
        if glGetError() != NO_ERROR || fence.is_null() {
            if !fence.is_null() {
                glDeleteSync(fence);
            }
            glDeleteTextures(1, &raw const texture);
            return None;
        }
        Some((texture, fence as usize))
    }
}

/// Free a texture and its fence from [`upload`].
///
/// The caller has made current the context they were made in (or one sharing with it).
pub fn delete_texture(texture: c_uint, fence: usize) {
    // SAFETY: a context sharing the objects is current (the caller's contract); deleting names GL no longer knows
    // is ignored, and the fence was made by glFenceSync.
    unsafe {
        glDeleteSync(fence as *const std::ffi::c_void);
        glDeleteTextures(1, &raw const texture);
    }
}

/// An empty texture of `width` x `height` RGBA bytes for [`draw_into`] (None: GL refused it).
#[must_use]
pub fn target(width: c_int, height: c_int) -> Option<c_uint> {
    let mut texture: c_uint = 0;
    // SAFETY: a context is current (see the module docs); a null pointer asks GL for storage without contents.
    unsafe {
        while glGetError() != NO_ERROR {} // earlier errors are not this one's
        glGenTextures(1, &raw mut texture);
        glBindTexture(TEXTURE_2D, texture);
        glTexParameteri(TEXTURE_2D, TEXTURE_MIN_FILTER, LINEAR);
        glTexParameteri(TEXTURE_2D, TEXTURE_MAG_FILTER, LINEAR);
        glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_S, CLAMP_TO_EDGE);
        glTexParameteri(TEXTURE_2D, TEXTURE_WRAP_T, CLAMP_TO_EDGE);
        glTexImage2D(TEXTURE_2D, 0, RGBA8, width, height, 0, RGBA, UNSIGNED_BYTE, std::ptr::null());
        glBindTexture(TEXTURE_2D, 0);
        if glGetError() != NO_ERROR {
            glDeleteTextures(1, &raw const texture);
            return None;
        }
    }
    Some(texture)
}

/// A framebuffer to draw into textures with ([`draw_into`]).
#[must_use]
pub fn framebuffer() -> c_uint {
    let mut handle: c_uint = 0;
    // SAFETY: a context is current; one name is written to `handle`.
    unsafe { glGenFramebuffers(1, &raw mut handle) };
    handle
}

/// Draw `draw` into `texture` (a [`target`] of `size`) through `framebuffer`, and fence it: the fence, or None when
/// the texture cannot be drawn into.
#[must_use]
pub fn draw_into(framebuffer: c_uint, texture: c_uint, size: (c_int, c_int), draw: &Draw<'_>) -> Option<usize> {
    // SAFETY: a context is current; the framebuffer and texture are this context's.
    let complete = unsafe {
        glBindFramebuffer(FRAMEBUFFER, framebuffer);
        glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0);
        glCheckFramebufferStatus(FRAMEBUFFER) == FRAMEBUFFER_COMPLETE
    };
    if complete {
        // SAFETY: as above; the viewport is the texture's size.
        unsafe { glViewport(0, 0, size.0, size.1) };
        self::draw(draw);
    }
    // SAFETY: as above; the fence is flushed, so it signals.
    unsafe {
        glFramebufferTexture2D(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, 0, 0);
        glBindFramebuffer(FRAMEBUFFER, 0);
        if !complete {
            return None;
        }
        let fence = glFenceSync(SYNC_GPU_COMMANDS_COMPLETE, 0);
        glFlush();
        (!fence.is_null()).then_some(fence as usize)
    }
}

/// Free a fence from [`draw_into`].
pub fn delete_fence(fence: usize) {
    // SAFETY: a context sharing the fence is current; it was made by glFenceSync.
    unsafe { glDeleteSync(fence as *const std::ffi::c_void) };
}

/// Free a texture from [`target`].
pub fn delete_target(texture: c_uint) {
    // SAFETY: a context sharing the texture is current; one name is read from `texture`.
    unsafe { glDeleteTextures(1, &raw const texture) };
}

/// A shader did not compile or link (the message has the driver's log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlError(pub String);

impl std::fmt::Display for GlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GlError {}

fn info_log(handle: c_uint, program: bool) -> String {
    let mut length: c_int = 0;
    // SAFETY: a context is current (see the module docs); `length` outlives the call.
    unsafe {
        if program {
            glGetProgramiv(handle, INFO_LOG_LENGTH, &raw mut length);
        } else {
            glGetShaderiv(handle, INFO_LOG_LENGTH, &raw mut length);
        }
    }
    let size = usize::try_from(length.max(1)).unwrap_or(1);
    let mut text = vec![0u8; size];
    let capacity = c_int::try_from(text.len()).unwrap_or(1);
    // SAFETY: the buffer holds `capacity` bytes, the size the driver is told it may write.
    unsafe {
        if program {
            glGetProgramInfoLog(handle, capacity, std::ptr::null_mut(), text.as_mut_ptr().cast());
        } else {
            glGetShaderInfoLog(handle, capacity, std::ptr::null_mut(), text.as_mut_ptr().cast());
        }
    }
    let end = text.iter().position(|b| *b == 0).unwrap_or(text.len());
    String::from_utf8_lossy(&text[..end]).into_owned()
}

fn shader(kind: c_uint, source: &str) -> Result<c_uint, GlError> {
    let text = CString::new(source).map_err(|_| GlError("a shader source has a NUL byte".to_owned()))?;
    let pointer = text.as_ptr();
    let mut ok: c_int = 0;
    // SAFETY: a context is current; `pointer` is a NUL-terminated string that outlives the calls (a null length
    // array tells GL to read up to the NUL); `ok` outlives its call.
    let handle = unsafe {
        let handle = glCreateShader(kind);
        glShaderSource(handle, 1, &raw const pointer, std::ptr::null());
        glCompileShader(handle);
        glGetShaderiv(handle, COMPILE_STATUS, &raw mut ok);
        handle
    };
    if ok == 0 {
        let log = info_log(handle, false);
        // SAFETY: a context is current; the shader was created above.
        unsafe { glDeleteShader(handle) };
        return Err(GlError(log));
    }
    Ok(handle)
}

/// A linked program from GLSL ES sources; the error carries the driver's log.
///
/// # Errors
/// A shader did not compile or the program did not link.
pub fn program(vertex: &str, fragment: &str) -> Result<c_uint, GlError> {
    let shaders = [shader(VERTEX_SHADER, vertex)?, shader(FRAGMENT_SHADER, fragment)?];
    let mut ok: c_int = 0;
    // SAFETY: a context is current; the shaders were created above and are freed with the program.
    let linked = unsafe {
        let linked = glCreateProgram();
        for handle in shaders {
            glAttachShader(linked, handle);
        }
        glLinkProgram(linked);
        for handle in shaders {
            glDeleteShader(handle);
        }
        glGetProgramiv(linked, LINK_STATUS, &raw mut ok);
        linked
    };
    if ok == 0 {
        let log = info_log(linked, true);
        // SAFETY: a context is current; the program was created above.
        unsafe { glDeleteProgram(linked) };
        return Err(GlError(log));
    }
    Ok(linked)
}

/// Free a program from [`program`].
pub fn delete_program(handle: c_uint) {
    // SAFETY: a context is current; deleting a name GL does not know is ignored.
    unsafe { glDeleteProgram(handle) };
}

/// An empty vertex array (GLSL ES 3 shaders can draw from `gl_VertexID` alone).
#[must_use]
pub fn vertex_array() -> c_uint {
    let mut handle: c_uint = 0;
    // SAFETY: a context is current; one name is written to `handle`.
    unsafe { glGenVertexArrays(1, &raw mut handle) };
    handle
}

/// Free a vertex array from [`vertex_array`].
pub fn delete_vertex_array(handle: c_uint) {
    // SAFETY: a context is current; one name is read from `handle`.
    unsafe { glDeleteVertexArrays(1, &raw const handle) };
}

/// Where a uniform of `program` is (-1: none).
#[must_use]
pub fn uniform_location(program: c_uint, name: &str) -> c_int {
    let Ok(text) = CString::new(name) else { return -1 };
    // SAFETY: a context is current; `text` is NUL-terminated and outlives the call.
    unsafe { glGetUniformLocation(program, text.as_ptr()) }
}

/// The values one draw of the orb hands to its program.
pub struct Draw<'a> {
    /// The program.
    pub program: c_uint,
    /// Its vertex array.
    pub vertices: c_uint,
    /// Locations of `size`, `buffer_size`, `deep`, `edge`, `where`, `turn`, `look`.
    pub uniforms: [c_int; 7],
    /// The widget, in logical pixels.
    pub size: [f32; 2],
    /// The framebuffer, in device pixels.
    pub buffer_size: [f32; 2],
    /// The disc's centre colour.
    pub deep: [f32; 3],
    /// The disc's rim colour.
    pub edge: [f32; 3],
    /// Each spot's x, y, rx, ry.
    pub spots_where: &'a [f32],
    /// Each spot's turn.
    pub spots_turn: &'a [f32],
    /// Each spot's colour and peak opacity.
    pub spots_look: &'a [f32],
}

/// Draw one full-screen triangle with `draw`'s program and uniforms.
pub fn draw(draw: &Draw<'_>) {
    let count = c_int::try_from(draw.spots_turn.len()).unwrap_or(0);
    let u = draw.uniforms;
    if draw.spots_where.len() != draw.spots_turn.len() * 4 || draw.spots_look.len() != draw.spots_turn.len() * 4 {
        return; // GL would read past the arrays
    }
    // SAFETY: a context is current; the arrays hold `count` vec4s, `count` floats and `count` vec4s, as checked
    // above, and outlive the calls.
    unsafe {
        glUseProgram(draw.program);
        glUniform2f(u[0], draw.size[0], draw.size[1]);
        glUniform2f(u[1], draw.buffer_size[0], draw.buffer_size[1]);
        glUniform3f(u[2], draw.deep[0], draw.deep[1], draw.deep[2]);
        glUniform3f(u[3], draw.edge[0], draw.edge[1], draw.edge[2]);
        glUniform4fv(u[4], count, draw.spots_where.as_ptr());
        glUniform1fv(u[5], count, draw.spots_turn.as_ptr());
        glUniform4fv(u[6], count, draw.spots_look.as_ptr());
        glDisable(BLEND);
        glBindVertexArray(draw.vertices);
        glDrawArrays(TRIANGLES, 0, 3);
    }
}
