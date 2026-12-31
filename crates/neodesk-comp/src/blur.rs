// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Frosted-glass background blur, as NeoDesk's panels had under Hyprland.
//!
//! GTK 4.24 turns CSS `backdrop-filter: blur(..)` into an `ext-background-effect-v1` blur region on the surface.
//! For every layer surface or popup with such a region, the compositor renders what lies behind it, blurs that with
//! a dual-Kawase filter (Hyprland `decoration.blur`: `size = 10`, `passes = 3`, `noise = 0.02`,
//! `vibrancy = 0.25`, `brightness = 0.9`) and draws the result right under the surface, clipped to the region.
//! Application windows are never blurred (Hyprland window rule `no_blur` on every class).
//!
//! The blurred image is cached per surface and only rebuilt when something behind it changed, so an idle desktop
//! costs nothing.

use std::sync::Mutex;

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::multigpu::Error as MultiError;
use smithay::backend::renderer::utils::{CommitCounter, OpaqueRegions};
use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
use smithay::reexports::wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};
use smithay::reexports::wayland_server::backend::{GlobalId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer as BufferCoord, Logical, Physical, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::{RectangleKind, RegionAttributes, get_region_attributes, with_states};

use crate::decor::DrmRenderer;
use crate::state::NeoDeskComp;

/// Blur strength (Hyprland `decoration.blur.size`), used as the Kawase sample offset.
pub const BLUR_SIZE: f32 = 10.0;
/// Down/up-sample passes (Hyprland `decoration.blur.passes`).
pub const BLUR_PASSES: u32 = 3;
/// Grain added to the blurred image (Hyprland `decoration.blur.noise`).
pub const BLUR_NOISE: f32 = 0.02;
/// Saturation boost of the blurred image (Hyprland `decoration.blur.vibrancy`).
pub const BLUR_VIBRANCY: f32 = 0.25;
/// Brightness of the blurred image (Hyprland `decoration.blur.brightness`).
pub const BLUR_BRIGHTNESS: f32 = 0.9;
/// Lower edge of the foreground alpha ramp for masked frosted glass (`Hyprland ignore_alpha` equivalent).
/// Transparent rounded corners (`0.0`) and translucent CSS `box-shadow` halos (`<= 0.50`) fall strictly below
/// this threshold so blur never turns soft drop shadows or rounded corners into solid opaque boxes.
pub const MASK_ALPHA_LO: f32 = 0.52;
/// Upper edge of the foreground alpha ramp: pixels at or above this alpha receive full frosted-glass blur.
pub const MASK_ALPHA_HI: f32 = 0.62;
/// How far the blur reaches, physical pixels: every pass doubles the sample spacing of the one before, on the way
/// down and back up. Hyprland blurs the whole monitor, so the backdrop is rendered this far around the region and
/// its edges sample real content.
#[allow(clippy::cast_possible_truncation)] // BLUR_SIZE is a small whole number
pub const BLUR_REACH_PX: i32 = (BLUR_SIZE as i32) << (BLUR_PASSES + 1);
/// Protocol version advertised for `ext_background_effect_manager_v1`.
const MANAGER_VERSION: u32 = 1;

/// A surface's double-buffered blur region (applied on commit, as the protocol requires).
#[derive(Default)]
struct BlurRegionState {
    /// Whether an `ext_background_effect_surface_v1` object currently exists for the surface.
    attached: bool,
    /// Set once `set_blur_region`/`destroy` was sent and not yet committed.
    pending: Option<PendingRegion>,
    /// The committed region (`None`: no blur).
    current: Option<RegionAttributes>,
}

/// A blur region change waiting for the surface's next commit (`region: None` clears the blur).
struct PendingRegion {
    region: Option<RegionAttributes>,
}

type BlurRegionData = Mutex<BlurRegionState>;

/// Advertise `ext_background_effect_manager_v1`.
#[must_use]
pub fn register(display: &DisplayHandle) -> GlobalId {
    display.create_global::<NeoDeskComp, ExtBackgroundEffectManagerV1, ()>(MANAGER_VERSION, ())
}

/// Apply a surface's pending blur region; called from the compositor's commit handler.
pub fn commit(surface: &WlSurface) {
    with_states(surface, |states| {
        if let Some(data) = states.data_map.get::<BlurRegionData>()
            && let Ok(mut state) = data.lock()
            && let Some(next) = state.pending.take()
        {
            state.current = next.region;
        }
    });
}

/// The committed blur region of `surface` as surface-local logical rectangles (empty: no blur).
#[must_use]
pub fn blur_rects(surface: &WlSurface) -> Vec<Rectangle<i32, Logical>> {
    with_states(surface, |states| {
        let Some(data) = states.data_map.get::<BlurRegionData>() else { return Vec::new() };
        let Ok(state) = data.lock() else { return Vec::new() };
        state.current.as_ref().map_or_default(region_rects)
    })
}

/// Resolve a `wl_region`'s add/subtract operations into disjoint rectangles.
#[must_use]
pub fn region_rects(region: &RegionAttributes) -> Vec<Rectangle<i32, Logical>> {
    let mut rects: Vec<Rectangle<i32, Logical>> = Vec::new();
    for (kind, rect) in &region.rects {
        match kind {
            RectangleKind::Add => {
                let fresh: Vec<_> = rects.iter().fold(vec![*rect], |pieces, existing| {
                    pieces.into_iter().flat_map(|piece| piece.subtract_rect(*existing)).collect()
                });
                rects.extend(fresh);
            }
            RectangleKind::Subtract => {
                rects = rects.into_iter().flat_map(|r| r.subtract_rect(*rect)).collect();
            }
        }
    }
    rects.retain(|r| r.size.w > 0 && r.size.h > 0);
    rects
}

impl GlobalDispatch<ExtBackgroundEffectManagerV1, ()> for NeoDeskComp {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        manager.capabilities(Capability::Blur);
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, surface } = request {
            let exists = with_states(&surface, |states| {
                states.data_map.insert_if_missing_threadsafe(BlurRegionData::default);
                states
                    .data_map
                    .get::<BlurRegionData>()
                    .is_some_and(|data| data.lock().is_ok_and(|mut state| std::mem::replace(&mut state.attached, true)))
            });
            if exists {
                resource.post_error(
                    ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                    "the surface already has a background effect object",
                );
                return;
            }
            data_init.init(id, surface);
        }
    }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, WlSurface> for NeoDeskComp {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        surface: &WlSurface,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if !surface.is_alive() {
            return;
        }
        let next = match request {
            ext_background_effect_surface_v1::Request::SetBlurRegion { region } => {
                Some((region.as_ref().map(get_region_attributes), true))
            }
            ext_background_effect_surface_v1::Request::Destroy => Some((None, false)),
            _ => None,
        };
        if let Some((next, attached)) = next {
            with_states(surface, |states| {
                if let Some(data) = states.data_map.get::<BlurRegionData>()
                    && let Ok(mut state) = data.lock()
                {
                    state.pending = Some(PendingRegion { region: next });
                    state.attached = attached;
                }
            });
        }
    }
}

/// Dual-Kawase downsample texture shader.
const DOWN_SHADER: &str = r"#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform vec2 halfpixel;
uniform float offset;
uniform vec2 src_texel;
// Offscreen textures repeat at their edges; clamp so the far edge never bleeds in.
vec4 sample_at(vec2 uv) {
    return texture2D(tex, clamp(uv, src_texel * 0.5, vec2(1.0) - src_texel * 0.5));
}
void main() {
    vec2 uv = v_coords;
    vec4 sum = sample_at(uv) * 4.0;
    sum += sample_at(uv - halfpixel * offset);
    sum += sample_at(uv + halfpixel * offset);
    sum += sample_at(uv + vec2(halfpixel.x, -halfpixel.y) * offset);
    sum += sample_at(uv - vec2(halfpixel.x, -halfpixel.y) * offset);
    gl_FragColor = sum / 8.0 * alpha;
}
";

/// Dual-Kawase upsample texture shader.
const UP_SHADER: &str = r"#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform vec2 halfpixel;
uniform float offset;
uniform vec2 src_texel;
// Offscreen textures repeat at their edges; clamp so the far edge never bleeds in.
vec4 sample_at(vec2 uv) {
    return texture2D(tex, clamp(uv, src_texel * 0.5, vec2(1.0) - src_texel * 0.5));
}
void main() {
    vec2 uv = v_coords;
    vec4 sum = sample_at(uv + vec2(-halfpixel.x * 2.0, 0.0) * offset);
    sum += sample_at(uv + vec2(-halfpixel.x, halfpixel.y) * offset) * 2.0;
    sum += sample_at(uv + vec2(0.0, halfpixel.y * 2.0) * offset);
    sum += sample_at(uv + vec2(halfpixel.x, halfpixel.y) * offset) * 2.0;
    sum += sample_at(uv + vec2(halfpixel.x * 2.0, 0.0) * offset);
    sum += sample_at(uv + vec2(halfpixel.x, -halfpixel.y) * offset) * 2.0;
    sum += sample_at(uv + vec2(0.0, -halfpixel.y * 2.0) * offset);
    sum += sample_at(uv + vec2(-halfpixel.x, -halfpixel.y) * offset) * 2.0;
    gl_FragColor = sum / 12.0 * alpha;
}
";

/// Finishing shader: Hyprland's brightness, vibrancy and noise on the blurred image, drawn opaque.
const FINISH_SHADER: &str = r"#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
uniform float brightness;
uniform float vibrancy;
uniform float noise;
void main() {
    vec4 c = texture2D(tex, v_coords);
    vec3 rgb = c.a > 0.0 ? c.rgb / c.a : c.rgb;
    float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3(lum), rgb, 1.0 + vibrancy) * brightness;
    float grain = fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453) - 0.5;
    rgb = clamp(rgb + grain * noise, 0.0, 1.0);
    gl_FragColor = vec4(rgb, 1.0) * alpha;
}
";

/// Foreground-alpha-masked finishing shader: draws frosted blur strictly where the foreground surface's alpha
/// exceeds `[mask_lo, mask_hi]`, keeping rounded corners completely transparent and CSS drop shadows translucent.
const FINISH_MASKED_SHADER: &str = r"#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform sampler2D mask_tex;
uniform float alpha;
varying vec2 v_coords;
uniform float brightness;
uniform float vibrancy;
uniform float noise;
uniform vec2 uv_offset;
uniform vec2 uv_scale;
uniform float mask_lo;
uniform float mask_hi;
void main() {
    vec2 mask_uv = (v_coords - uv_offset) / uv_scale;
    float fg_a = texture2D(mask_tex, clamp(mask_uv, vec2(0.0), vec2(1.0))).a;
    float m = smoothstep(mask_lo, mask_hi, fg_a);
    if (m <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }
    vec4 c = texture2D(tex, v_coords);
    vec3 rgb = c.a > 0.0 ? c.rgb / c.a : c.rgb;
    float lum = dot(rgb, vec3(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3(lum), rgb, 1.0 + vibrancy) * brightness;
    float grain = fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453) - 0.5;
    rgb = clamp(rgb + grain * noise, 0.0, 1.0);
    float out_a = m * alpha;
    gl_FragColor = vec4(rgb * out_a, out_a);
}
";

/// The compiled blur programs of one GPU.
#[derive(Clone)]
pub struct BlurShaders {
    down: GlesTexProgram,
    up: GlesTexProgram,
    finish: GlesTexProgram,
    finish_masked: GlesTexProgram,
}

impl BlurShaders {
    /// Compile the blur programs on `renderer`.
    ///
    /// # Errors
    /// The GPU driver rejected a shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let sample = [
            UniformName::new("halfpixel", UniformType::_2f),
            UniformName::new("offset", UniformType::_1f),
            UniformName::new("src_texel", UniformType::_2f),
        ];
        Ok(Self {
            down: renderer.compile_custom_texture_shader(DOWN_SHADER, &sample)?,
            up: renderer.compile_custom_texture_shader(UP_SHADER, &sample)?,
            finish: renderer.compile_custom_texture_shader(
                FINISH_SHADER,
                &[
                    UniformName::new("brightness", UniformType::_1f),
                    UniformName::new("vibrancy", UniformType::_1f),
                    UniformName::new("noise", UniformType::_1f),
                ],
            )?,
            finish_masked: renderer.compile_custom_texture_shader(
                FINISH_MASKED_SHADER,
                &[
                    UniformName::new("mask_tex", UniformType::_1i),
                    UniformName::new("brightness", UniformType::_1f),
                    UniformName::new("vibrancy", UniformType::_1f),
                    UniformName::new("noise", UniformType::_1f),
                    UniformName::new("uv_offset", UniformType::_2f),
                    UniformName::new("uv_scale", UniformType::_2f),
                    UniformName::new("mask_lo", UniformType::_1f),
                    UniformName::new("mask_hi", UniformType::_1f),
                ],
            )?,
        })
    }
}

fn buffer_size(size: Size<i32, Physical>) -> Size<i32, BufferCoord> {
    (size.w, size.h).into()
}

#[allow(clippy::cast_precision_loss)] // texture sizes stay far below 2^24
fn halfpixel(size: Size<i32, Physical>) -> (f32, f32) {
    (0.5 / size.w.max(1) as f32, 0.5 / size.h.max(1) as f32)
}

/// Draw `src` (of `src_size`) scaled into a fresh texture of `dst_size` through `program`.
fn sample_pass(
    gles: &mut GlesRenderer,
    src: &GlesTexture,
    src_size: Size<i32, Physical>,
    dst_size: Size<i32, Physical>,
    program: &GlesTexProgram,
    texel: Size<i32, Physical>,
) -> Result<GlesTexture, GlesError> {
    let mut target: GlesTexture = gles.create_buffer(Fourcc::Abgr8888, buffer_size(dst_size))?;
    {
        let mut framebuffer = gles.bind(&mut target)?;
        let mut frame = gles.render(&mut framebuffer, dst_size, Transform::Normal)?;
        let full = Rectangle::from_size(dst_size);
        frame.clear(Color32F::TRANSPARENT, &[full])?;
        let (hx, hy) = halfpixel(texel);
        let (sx, sy) = halfpixel(src_size);
        frame.render_texture_from_to(
            src,
            Rectangle::from_size(buffer_size(src_size).to_f64()),
            full,
            &[full],
            &[],
            Transform::Normal,
            1.0,
            Some(program),
            &[
                Uniform::new("halfpixel", (hx, hy)),
                Uniform::new("offset", BLUR_SIZE),
                Uniform::new("src_texel", (2.0 * sx, 2.0 * sy)),
            ],
        )?;
        let _ = frame.finish()?;
    }
    Ok(target)
}

/// Blur `source` (of `size`) with [`BLUR_PASSES`] dual-Kawase down- and up-sample passes.
///
/// # Errors
/// A GPU allocation or draw failed.
pub fn kawase(
    gles: &mut GlesRenderer,
    shaders: &BlurShaders,
    source: GlesTexture,
    size: Size<i32, Physical>,
) -> Result<GlesTexture, GlesError> {
    let mut sizes = vec![size];
    let mut current = source;
    for level in 1..=BLUR_PASSES {
        let next = Size::from(((size.w >> level).max(1), (size.h >> level).max(1)));
        let prev = sizes[sizes.len() - 1];
        // Hyprland's down pass offsets by one source texel per unit of size (half a texel of the target).
        current = sample_pass(gles, &current, prev, next, &shaders.down, next)?;
        sizes.push(next);
    }
    for level in (0..sizes.len() - 1).rev() {
        let from = sizes[level + 1];
        let to = sizes[level];
        current = sample_pass(gles, &current, from, to, &shaders.up, to)?;
    }
    Ok(current)
}

/// Uniforms of [`FINISH_SHADER`]: Hyprland's brightness, vibrancy and noise.
fn finish_uniforms() -> [Uniform<'static>; 3] {
    [
        Uniform::new("brightness", BLUR_BRIGHTNESS),
        Uniform::new("vibrancy", BLUR_VIBRANCY),
        Uniform::new("noise", BLUR_NOISE),
    ]
}

/// Bind `tex_id` on `GL_TEXTURE1` (or unbind with `0`) and restore `GL_TEXTURE0`.
#[allow(unsafe_code)] // GLES2 secondary sampler binding for validated Smithay GlesTexture; GL_TEXTURE0 is always restored
fn bind_mask_texture(gl: &smithay::backend::renderer::gles::ffi::Gles2, tex_id: u32) {
    use smithay::backend::renderer::gles::ffi;
    unsafe {
        gl.ActiveTexture(ffi::TEXTURE1);
        gl.BindTexture(ffi::TEXTURE_2D, tex_id);
        if tex_id != 0 {
            #[allow(clippy::cast_possible_wrap)] // GL enum constants fit in GLint
            let linear = ffi::LINEAR as i32;
            #[allow(clippy::cast_possible_wrap)] // GL enum constants fit in GLint
            let clamp = ffi::CLAMP_TO_EDGE as i32;
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, linear);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, linear);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, clamp);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, clamp);
        }
        gl.ActiveTexture(ffi::TEXTURE0);
    }
}

/// Crop `blurred` (covering `area`) to `bbox`, apply brightness/vibrancy/noise, and when `fg_mask` (covering
/// `bbox`) is provided, mask the frosted result strictly by the foreground surface's alpha so transparent corners
/// and translucent CSS drop shadows are never turned into opaque blur rectangles.
///
/// # Errors
/// A GPU allocation or draw failed.
#[allow(clippy::cast_precision_loss)] // output coordinates stay far below 2^24
pub fn finish_blur(
    gles: &mut GlesRenderer,
    shaders: &BlurShaders,
    blurred: &GlesTexture,
    area: Rectangle<i32, Physical>,
    bbox: Rectangle<i32, Physical>,
    fg_mask: Option<&GlesTexture>,
) -> Result<GlesTexture, GlesError> {
    let mut target: GlesTexture = gles.create_buffer(Fourcc::Abgr8888, buffer_size(bbox.size))?;
    let local_loc = bbox.loc - area.loc;
    let src = Rectangle::new(
        (f64::from(local_loc.x), f64::from(local_loc.y)).into(),
        (f64::from(bbox.size.w), f64::from(bbox.size.h)).into(),
    );
    let dst = Rectangle::from_size(bbox.size);
    {
        let mut framebuffer = gles.bind(&mut target)?;
        let mut frame = gles.render(&mut framebuffer, bbox.size, Transform::Normal)?;
        frame.clear(Color32F::TRANSPARENT, &[dst])?;
        if let Some(mask) = fg_mask {
            let aw = area.size.w.max(1) as f32;
            let ah = area.size.h.max(1) as f32;
            let uv_offset = (local_loc.x as f32 / aw, local_loc.y as f32 / ah);
            let uv_scale = ((bbox.size.w.max(1) as f32) / aw, (bbox.size.h.max(1) as f32) / ah);
            frame.with_context(|gl| bind_mask_texture(gl, mask.tex_id()))?;
            let drawn = frame.render_texture_from_to(
                blurred,
                src,
                dst,
                &[dst],
                &[],
                Transform::Normal,
                1.0,
                Some(&shaders.finish_masked),
                &[
                    Uniform::new("mask_tex", 1i32),
                    Uniform::new("brightness", BLUR_BRIGHTNESS),
                    Uniform::new("vibrancy", BLUR_VIBRANCY),
                    Uniform::new("noise", BLUR_NOISE),
                    Uniform::new("uv_offset", uv_offset),
                    Uniform::new("uv_scale", uv_scale),
                    Uniform::new("mask_lo", MASK_ALPHA_LO),
                    Uniform::new("mask_hi", MASK_ALPHA_HI),
                ],
            );
            let _ = frame.with_context(|gl| bind_mask_texture(gl, 0));
            drawn?;
        } else {
            frame.render_texture_from_to(
                blurred,
                src,
                dst,
                &[dst],
                &[],
                Transform::Normal,
                1.0,
                Some(&shaders.finish),
                &finish_uniforms(),
            )?;
        }
        let _ = frame.finish()?;
    }
    Ok(target)
}

/// The pre-finished (and optionally foreground-alpha-masked) blurred backdrop of one surface, clipped to its blur region.
pub struct BlurElement {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    /// Area the finished texture covers, output physical pixels.
    area: Rectangle<i32, Physical>,
    /// Blur region rectangles relative to `area`.
    rects: Vec<Rectangle<i32, Physical>>,
}

/// Where a frosted-glass backdrop goes: under the elements `start..index`, clipped to `rects`.
pub(crate) struct BlurMarker {
    pub start: usize,
    pub index: usize,
    pub surface: ObjectId,
    pub rects: Vec<Rectangle<i32, Physical>>,
    pub masked: bool,
}

/// Full-screen scrim overlay namespaces that cover the whole output (no rounded outer corners) and
/// should always receive compositor Dual-Kawase backdrop blur even if the toolkit did not attach
/// `ext_background_effect_v1` directly to the scrim backdrop.
#[must_use]
pub(crate) fn layer_uses_fullscreen_glass_blur(namespace: &str) -> bool {
    if namespace.ends_with("-catcher") || namespace.ends_with("-backdrop") {
        return false;
    }
    matches!(
        namespace,
        "neodesk-settings"
            | "neodesk-launcher"
            | "neodesk-polkit"
            | "window-switcher"
            | "neodesk-clipboard"
            | "neodesk-emoji"
            | "neodesk-prompt"
            | "neodesk-all-apps"
            | "neodesk-installer"
            | "neodesk-overview"
            | "neodesk-help-overlay"
            | "wifi-menu-password"
            | "wifi-menu-connect"
            | "wifi-menu-hidden"
            | "wifi-menu-info"
            | "wifi-menu-speedtest"
    )
}

impl BlurElement {
    /// A finished blurred backdrop covering `area` (output physical pixels), shown only inside `rects` (same space).
    #[must_use]
    pub fn new(
        id: Id,
        commit: CommitCounter,
        texture: GlesTexture,
        area: Rectangle<i32, Physical>,
        rects: &[Rectangle<i32, Physical>],
    ) -> Self {
        let local = rects
            .iter()
            .filter_map(|r| r.intersection(area))
            .map(|r| Rectangle::new(r.loc - area.loc, r.size))
            .collect();
        Self { id, commit, texture, area, rects: local }
    }
}

impl Element for BlurElement {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        Rectangle::from_size(buffer_size(self.area.size).to_f64())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<'a> RenderElement<DrmRenderer<'a>> for BlurElement {
    fn draw(
        &self,
        frame: &mut <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        // Only the blur region is painted: damage outside it is left to whatever lies below.
        let clipped: Vec<Rectangle<i32, Physical>> =
            damage.iter().flat_map(|d| self.rects.iter().filter_map(move |r| d.intersection(*r))).collect();
        if clipped.is_empty() {
            return Ok(());
        }
        frame
            .as_mut()
            .render_texture_from_to(&self.texture, src, dst, &clipped, &[], Transform::Normal, 1.0, None, &[])
            .map_err(MultiError::Render)
    }

    fn underlying_storage(&self, _renderer: &mut DrmRenderer<'a>) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

impl RenderElement<GlesRenderer> for BlurElement {
    fn draw(
        &self,
        frame: &mut <GlesRenderer as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), <GlesRenderer as smithay::backend::renderer::RendererSuper>::Error> {
        let clipped: Vec<Rectangle<i32, Physical>> =
            damage.iter().flat_map(|d| self.rects.iter().filter_map(move |r| d.intersection(*r))).collect();
        if clipped.is_empty() {
            return Ok(());
        }
        frame.render_texture_from_to(&self.texture, src, dst, &clipped, &[], Transform::Normal, 1.0, None, &[])
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn region_add_and_subtract_resolve_to_disjoint_area() {
        let region = RegionAttributes {
            rects: vec![
                (RectangleKind::Add, rect(0, 0, 100, 30)),
                (RectangleKind::Add, rect(50, 0, 100, 30)),
                (RectangleKind::Subtract, rect(0, 0, 10, 30)),
            ],
        };
        let rects = region_rects(&region);
        let area: i32 = rects.iter().map(|r| r.size.w * r.size.h).sum();
        // Union 0..150 x 30 minus 0..10 x 30 = 140 x 30, with no overlap counted twice.
        assert_eq!(area, 140 * 30);
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert_eq!(a.intersection(*b), None, "rectangles must not overlap");
            }
        }
    }

    #[test]
    fn empty_region_means_no_blur() {
        assert_eq!(region_rects(&RegionAttributes { rects: vec![] }), Vec::new());
        let gone = RegionAttributes {
            rects: vec![(RectangleKind::Add, rect(0, 0, 10, 10)), (RectangleKind::Subtract, rect(0, 0, 10, 10))],
        };
        assert_eq!(region_rects(&gone), Vec::new());
    }

    #[test]
    fn blur_smooths_the_backdrop_and_keeps_it_upright() {
        use crate::gpu_test::{draw_into, pixel, read_top_down, renderer, upload};
        // Tall enough that the rows farthest from the edge lie beyond the blur's reach.
        const W: i32 = 16;
        const H: i32 = 4 * BLUR_REACH_PX;
        const RED: [u8; 4] = [255, 0, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];
        let mut gles = renderer();
        let shaders = BlurShaders::compile(&mut gles).expect("blur shaders compile on the GPU");
        let size: Size<i32, Physical> = (W, H).into();
        let source = upload(&mut gles, W, H, |_, y| if y < H / 2 { RED } else { BLUE });
        // As the compositor does: the backdrop drawn offscreen, blurred, then drawn under the panel.
        let backdrop = draw_into(&mut gles, &source, size, size, None, &[]);
        let blurred = kawase(&mut gles, &shaders, backdrop, size).expect("kawase");
        let mut shown = draw_into(&mut gles, &blurred, size, size, Some(&shaders.finish), &finish_uniforms());
        let rows = read_top_down(&mut gles, &mut shown, size);
        let top = pixel(&rows, W, W / 2, 0);
        let bottom = pixel(&rows, W, W / 2, H - 1);
        let edge = pixel(&rows, W, W / 2, H / 2 - 1);
        assert!(top[0] > 200 && top[2] < 20, "red stays at the top (not upside down): {top:?}");
        assert!(bottom[2] > 200 && bottom[0] < 20, "blue stays at the bottom: {bottom:?}");
        assert!(edge[0] > 0 && edge[2] > 0, "the two halves are blended across the edge: {edge:?}");
        assert_eq!(top[3], 255, "the frosted backdrop is opaque");
    }

    #[test]
    fn masked_blur_skips_transparent_corners_and_translucent_shadow_halos() {
        use crate::gpu_test::{draw_into, pixel, read_top_down, renderer, upload};
        const AW: i32 = 80;
        const AH: i32 = 80;
        const BW: i32 = 40;
        const BH: i32 = 40;
        let mut gles = renderer();
        let shaders = BlurShaders::compile(&mut gles).expect("blur shaders compile on the GPU");
        let area = Rectangle::new((0, 0).into(), (AW, AH).into());
        let bbox = Rectangle::new((20, 20).into(), (BW, BH).into());
        // Asymmetric backdrop: bright red on top half, bright blue on bottom half (verifies upright alignment).
        let source = upload(&mut gles, AW, AH, |_, y| if y < AH / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] });
        let backdrop = draw_into(&mut gles, &source, area.size, area.size, None, &[]);
        let blurred = kawase(&mut gles, &shaders, backdrop, area.size).expect("kawase");
        // Foreground mask over `bbox`:
        // - top-left (x < 10, y < 10): transparent rounded corner (alpha = 0)
        // - top-right (x >= 30, y < 10): translucent CSS drop shadow (alpha = 102 / 0.40)
        // - interior: frosted glass card (alpha = 240 / 0.94)
        let fg_src = upload(&mut gles, BW, BH, |x, y| {
            if x < 10 && y < 10 {
                [0, 0, 0, 0]
            } else if x >= 30 && y < 10 {
                [0, 0, 0, 102]
            } else {
                [20, 12, 14, 240]
            }
        });
        let fg_mask = draw_into(&mut gles, &fg_src, bbox.size, bbox.size, None, &[]);
        let mut finished = finish_blur(&mut gles, &shaders, &blurred, area, bbox, Some(&fg_mask)).expect("finish_blur");
        let rows = read_top_down(&mut gles, &mut finished, bbox.size);
        assert_eq!(pixel(&rows, BW, 2, 2), [0, 0, 0, 0], "transparent rounded corner must have zero blur");
        assert_eq!(pixel(&rows, BW, 35, 2), [0, 0, 0, 0], "translucent drop-shadow halo must have zero solid blur");
        let glass_top = pixel(&rows, BW, 20, 2);
        let glass_bottom = pixel(&rows, BW, 20, BH - 3);
        assert_eq!(glass_top[3], 255, "frosted glass top interior gets full blur: {glass_top:?}");
        assert_eq!(glass_bottom[3], 255, "frosted glass bottom interior gets full blur: {glass_bottom:?}");
        assert!(glass_top[0] > glass_top[2], "red top stays upright in masked blur: {glass_top:?}");
        assert!(glass_bottom[2] > glass_bottom[0], "blue bottom stays upright in masked blur: {glass_bottom:?}");
    }

    #[test]
    fn masked_blur_aligns_on_asymmetric_top_bar_flyout_bbox() {
        use crate::gpu_test::{draw_into, pixel, read_top_down, renderer, upload};
        const AW: i32 = 120;
        const AH: i32 = 160;
        const BW: i32 = 60;
        const BH: i32 = 50;
        let mut gles = renderer();
        let shaders = BlurShaders::compile(&mut gles).expect("blur shaders compile on the GPU");
        let area = Rectangle::new((0, 0).into(), (AW, AH).into());
        // Asymmetric top-bar flyout: 12 px from top, 98 px from bottom, 16 px from left, 44 px from right.
        let bbox = Rectangle::new((16, 12).into(), (BW, BH).into());
        let source = upload(&mut gles, AW, AH, |_, _| [255, 255, 255, 255]);
        let backdrop = draw_into(&mut gles, &source, area.size, area.size, None, &[]);
        let blurred = kawase(&mut gles, &shaders, backdrop, area.size).expect("kawase");
        // Bottom-left and bottom-right corners transparent (like `border-radius: 0 0 20px 20px`), top corners opaque.
        let fg_src = upload(&mut gles, BW, BH, |x, y| {
            if y >= BH - 12 && !(12..BW - 12).contains(&x) { [0, 0, 0, 0] } else { [20, 12, 14, 240] }
        });
        let fg_mask = draw_into(&mut gles, &fg_src, bbox.size, bbox.size, None, &[]);
        let mut finished = finish_blur(&mut gles, &shaders, &blurred, area, bbox, Some(&fg_mask)).expect("finish_blur");
        let rows = read_top_down(&mut gles, &mut finished, bbox.size);
        assert_eq!(pixel(&rows, BW, 2, 2)[3], 255, "square top-left corner stays blurred");
        assert_eq!(pixel(&rows, BW, BW - 3, 2)[3], 255, "square top-right corner stays blurred");
        assert_eq!(pixel(&rows, BW, 2, BH - 3), [0, 0, 0, 0], "rounded bottom-left corner has zero blur");
        assert_eq!(pixel(&rows, BW, BW - 3, BH - 3), [0, 0, 0, 0], "rounded bottom-right corner has zero blur");
    }
}
