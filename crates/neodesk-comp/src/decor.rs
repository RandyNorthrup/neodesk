// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Window decorations drawn by `neodesk-comp` on the GPU, matching NeoDesk's look under Hyprland:
//!
//! - `decoration.rounding = 7`: window content is clipped to a rounded rectangle by a texture shader.
//! - `general.border_size = 2`: the focused window's border is a 45° gradient from the theme accent to the theme
//!   light colour; every other window's border is `rgba(595959aa)`.
//! - `decoration.glow` (`range = 12`, `render_power = 3`, accent at `0xcc` alpha): a soft glow around the focused
//!   window only.
//!
//! Both shaders work on signed distance to a rounded rectangle, so edges are anti-aliased at any scale.

use smithay::backend::drm::DrmDeviceFd;
use smithay::backend::renderer::Texture;
use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType,
};
use smithay::backend::renderer::multigpu::gbm::GbmGlesBackend;
use smithay::backend::renderer::multigpu::{Error as MultiError, MultiRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer as BufferCoord, Physical, Point, Rectangle, Scale, Transform};

/// The multi-GPU GBM/GLES backend the bare-metal compositor renders with.
pub type GbmMultiBackend = GbmGlesBackend<GlesRenderer, DrmDeviceFd>;
/// The renderer every DRM frame is drawn with.
pub type DrmRenderer<'a> = MultiRenderer<'a, 'a, GbmMultiBackend, GbmMultiBackend>;

/// Glow reach around the focused window in logical pixels (Hyprland `decoration.glow.range`).
pub const GLOW_RANGE: f32 = 12.0;
/// Glow falloff exponent (Hyprland `decoration.glow.render_power`).
pub const GLOW_POWER: f32 = 3.0;
/// Glow colour alpha (`0xcc` of the accent, as `color = rgba(accent cc)`).
pub const GLOW_ALPHA: f32 = 0.8;
/// Border colour of windows without focus (Hyprland `col.inactive_border = rgba(595959aa)`).
pub const INACTIVE_BORDER: [f32; 4] = [89.0 / 255.0, 89.0 / 255.0, 89.0 / 255.0, 170.0 / 255.0];
/// Angle of the focused border's gradient in degrees (Hyprland `angle = 45`: top-left accent to bottom-right light,
/// with Hyprland's own progress formula for 0 to 90 degrees).
pub const GRADIENT_ANGLE_DEG: f32 = 45.0;

/// Texture shader: the default Smithay texture shader plus a rounded-rectangle clip.
const ROUNDED_TEXTURE_SHADER: &str = r"#version 100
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
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec2 elem_size;
uniform vec4 clip_rect;
uniform float radius;
uniform float extra_alpha;

float rounded_sdf(vec2 p, vec4 r, float rad) {
    vec2 half_size = r.zw * 0.5;
    vec2 q = abs(p - (r.xy + half_size)) - (half_size - vec2(rad));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0) * alpha;
#else
    color = color * alpha;
#endif
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif
    float coverage = clamp(0.5 - rounded_sdf(v_coords * elem_size, clip_rect, radius), 0.0, 1.0);
    gl_FragColor = color * (coverage * extra_alpha);
}
";

/// Pixel shader: a rounded border ring (solid or angled gradient) and an optional outer glow.
/// No `#version` line: Smithay prepends it to pixel shaders (a second one fails to compile).
const DECORATION_SHADER: &str = r"precision highp float;
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
uniform vec4 content_rect;
uniform float radius;
uniform float border;
uniform vec4 color_a;
uniform vec4 color_b;
uniform float angle;
uniform vec4 glow_color;
uniform float glow_range;
uniform float glow_power;

float rounded_sdf(vec2 p, vec4 r, float rad) {
    vec2 half_size = r.zw * 0.5;
    vec2 q = abs(p - (r.xy + half_size)) - (half_size - vec2(rad));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}

void main() {
    vec2 p = v_coords * size;
    vec4 outer = vec4(content_rect.xy - vec2(border), content_rect.zw + vec2(2.0 * border));
    float d_inner = rounded_sdf(p, content_rect, radius);
    float d_outer = rounded_sdf(p, outer, radius + border);
    float ring = clamp(0.5 - d_outer, 0.0, 1.0) * clamp(0.5 + d_inner, 0.0, 1.0);
    vec2 n = clamp((p - outer.xy) / max(outer.zw, vec2(1.0)), 0.0, 1.0);
    float s = sin(angle);
    float t = clamp(n.y * s + n.x * (1.0 - s), 0.0, 1.0);
    vec4 color = mix(color_a, color_b, t) * ring;
    if (glow_range > 0.0 && d_outer > 0.0) {
        float g = pow(clamp(1.0 - d_outer / glow_range, 0.0, 1.0), glow_power);
        color += glow_color * g * (1.0 - color.a);
    }
    gl_FragColor = color * alpha;
}
";

/// The compiled decoration shaders of one GPU.
#[derive(Clone)]
pub struct Shaders {
    rounded: GlesTexProgram,
    decoration: GlesPixelProgram,
    /// Frosted-glass blur programs.
    pub blur: crate::blur::BlurShaders,
}

impl Shaders {
    /// Compile both shaders on `renderer`.
    ///
    /// # Errors
    /// The GPU driver rejected a shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let rounded = renderer.compile_custom_texture_shader(
            ROUNDED_TEXTURE_SHADER,
            &[
                UniformName::new("elem_size", UniformType::_2f),
                UniformName::new("clip_rect", UniformType::_4f),
                UniformName::new("radius", UniformType::_1f),
                UniformName::new("extra_alpha", UniformType::_1f),
            ],
        )?;
        let decoration = renderer.compile_custom_pixel_shader(
            DECORATION_SHADER,
            &[
                UniformName::new("content_rect", UniformType::_4f),
                UniformName::new("radius", UniformType::_1f),
                UniformName::new("border", UniformType::_1f),
                UniformName::new("color_a", UniformType::_4f),
                UniformName::new("color_b", UniformType::_4f),
                UniformName::new("angle", UniformType::_1f),
                UniformName::new("glow_color", UniformType::_4f),
                UniformName::new("glow_range", UniformType::_1f),
                UniformName::new("glow_power", UniformType::_1f),
            ],
        )?;
        Ok(Self { rounded, decoration, blur: crate::blur::BlurShaders::compile(renderer)? })
    }
}

/// A physical pixel coordinate as a shader float (screens are far below `f32`'s 2^24 exact-integer range).
#[allow(clippy::cast_precision_loss)] // pixel coordinates stay far below 2^24
fn px(v: i32) -> f32 {
    v as f32
}

/// Premultiply an RGBA colour (the renderer blends premultiplied alpha).
#[must_use]
pub fn premultiplied(rgba: [f32; 4]) -> [f32; 4] {
    [rgba[0] * rgba[3], rgba[1] * rgba[3], rgba[2] * rgba[3], rgba[3]]
}

/// Uniforms of [`ROUNDED_TEXTURE_SHADER`] for a surface drawn at `dst`, clipped to `clip` (both output physical
/// pixels) with corners of `radius` physical pixels and transition multiplier `extra_alpha` (`0.0..=1.0`).
#[allow(clippy::cast_possible_truncation)] // physical pixel values fit in f32
fn rounded_uniforms(
    clip: Rectangle<f64, Physical>,
    dst: Rectangle<i32, Physical>,
    radius: f32,
    extra_alpha: f32,
) -> Vec<Uniform<'static>> {
    vec![
        Uniform::new("elem_size", (px(dst.size.w), px(dst.size.h))),
        Uniform::new(
            "clip_rect",
            (
                (clip.loc.x - f64::from(dst.loc.x)) as f32,
                (clip.loc.y - f64::from(dst.loc.y)) as f32,
                clip.size.w as f32,
                clip.size.h as f32,
            ),
        ),
        Uniform::new("radius", radius),
        Uniform::new("extra_alpha", extra_alpha.clamp(0.0, 1.0)),
    ]
}

/// One window surface drawn through the rounded-corner texture shader, optionally morphed smoothly
/// between `base` and `anim` rectangles with a cross-dissolve alpha multiplier (`H190`).
pub struct RoundedSurface<'a> {
    inner: WaylandSurfaceRenderElement<DrmRenderer<'a>>,
    program: GlesTexProgram,
    /// The window's content rectangle in output physical pixels.
    clip: Rectangle<f64, Physical>,
    radius: f32,
    /// Optional `(base_content_phys, anim_content_phys)` morph mapping for smooth resize/shape transitions.
    morph: Option<(Rectangle<i32, Physical>, Rectangle<i32, Physical>)>,
    /// Extra shader alpha multiplier (`1.0` at rest; `0.0..=1.0` during resize cross-dissolve).
    alpha_mul: f32,
}

impl<'a> RoundedSurface<'a> {
    /// Clip `inner` to `clip` (output physical pixels) with corners of `radius` physical pixels.
    #[must_use]
    pub fn new(
        inner: WaylandSurfaceRenderElement<DrmRenderer<'a>>,
        shaders: &Shaders,
        clip: Rectangle<f64, Physical>,
        radius: f32,
    ) -> Self {
        Self { inner, program: shaders.rounded.clone(), clip, radius, morph: None, alpha_mul: 1.0 }
    }

    /// Clip and smoothly morph `inner` proportionally from `base_content` to `anim_content` with
    /// rounded corners `radius` and cross-dissolve multiplier `alpha_mul` (`H190`).
    #[must_use]
    pub fn new_morphed(
        inner: WaylandSurfaceRenderElement<DrmRenderer<'a>>,
        shaders: &Shaders,
        base_content: Rectangle<i32, Physical>,
        anim_content: Rectangle<i32, Physical>,
        radius: f32,
        alpha_mul: f32,
    ) -> Self {
        Self {
            inner,
            program: shaders.rounded.clone(),
            clip: anim_content.to_f64(),
            radius,
            morph: Some((base_content, anim_content)),
            alpha_mul: alpha_mul.clamp(0.0, 1.0),
        }
    }

    #[allow(clippy::cast_possible_truncation)] // physical output coordinates fit in i32
    fn mapped_geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        let orig = self.inner.geometry(scale);
        let Some((base, anim)) = self.morph else {
            return orig;
        };
        let sx = f64::from(anim.size.w.max(1)) / f64::from(base.size.w.max(1));
        let sy = f64::from(anim.size.h.max(1)) / f64::from(base.size.h.max(1));
        let x = anim.loc.x + (f64::from(orig.loc.x - base.loc.x) * sx).round() as i32;
        let y = anim.loc.y + (f64::from(orig.loc.y - base.loc.y) * sy).round() as i32;
        let w = (f64::from(orig.size.w) * sx).round().max(1.0) as i32;
        let h = (f64::from(orig.size.h) * sy).round().max(1.0) as i32;
        Rectangle::new(Point::from((x, y)), (w, h).into())
    }
}

/// Intersect `inner` opaque regions with the interior of `clip` (in element-local physical pixels relative to `dst`)
/// and exclude the four rounded-corner squares (`ceil(radius) + 1`) plus a 1 px straight-edge AA margin so every
/// reported opaque pixel is guaranteed `coverage == 1.0` in [`ROUNDED_TEXTURE_SHADER`].
#[allow(clippy::cast_possible_truncation)] // physical pixel coordinates fit in i32
fn rounded_opaque_regions(
    inner: &OpaqueRegions<i32, Physical>,
    dst: Rectangle<i32, Physical>,
    clip: Rectangle<f64, Physical>,
    radius: f32,
) -> OpaqueRegions<i32, Physical> {
    if inner.is_empty() {
        return OpaqueRegions::default();
    }
    let left = (clip.loc.x - f64::from(dst.loc.x)).ceil() as i32;
    let top = (clip.loc.y - f64::from(dst.loc.y)).ceil() as i32;
    let right = (clip.loc.x + clip.size.w - f64::from(dst.loc.x)).floor() as i32;
    let bottom = (clip.loc.y + clip.size.h - f64::from(dst.loc.y)).floor() as i32;
    let (ix0, iy0, ix1, iy1) = (left + 1, top + 1, right - 1, bottom - 1);
    if ix1 <= ix0 || iy1 <= iy0 {
        return OpaqueRegions::default();
    }
    let interior = Rectangle::from_extremities((ix0, iy0), (ix1, iy1));
    let mut rects: Vec<Rectangle<i32, Physical>> = inner.iter().filter_map(|r| r.intersection(interior)).collect();
    if rects.is_empty() {
        return OpaqueRegions::default();
    }
    let corner = if radius > 0.0 { radius.ceil() as i32 + 1 } else { 0 };
    if corner > 0 {
        let corners = [
            Rectangle::new((left, top).into(), (corner, corner).into()),
            Rectangle::new((right - corner, top).into(), (corner, corner).into()),
            Rectangle::new((left, bottom - corner).into(), (corner, corner).into()),
            Rectangle::new((right - corner, bottom - corner).into(), (corner, corner).into()),
        ];
        rects = Rectangle::subtract_rects_many_in_place(rects, corners);
    }
    OpaqueRegions::from_slice(&rects)
}

impl Element for RoundedSurface<'_> {
    fn id(&self) -> &Id {
        self.inner.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        self.inner.src()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.mapped_geometry(scale)
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.mapped_geometry(scale).loc
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn damage_since(&self, scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        if self.morph.is_some() || self.alpha_mul < 0.999 {
            return DamageSet::from_slice(&[Rectangle::from_size(self.mapped_geometry(scale).size)]);
        }
        self.inner.damage_since(scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.morph.is_some() || self.alpha_mul < 0.999 {
            return OpaqueRegions::default();
        }
        // Honor the client's `wl_surface.set_opaque_region` across the interior while keeping the four rounded
        // corners (and 1 px AA margin) alpha-blended so wallpaper/windows behind never bleed through opaque
        // ARGB8888 client surfaces and GPU overdraw behind opaque windows is avoided.
        rounded_opaque_regions(&self.inner.opaque_regions(scale), self.inner.geometry(scale), self.clip, self.radius)
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha() * self.alpha_mul
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<'a> RenderElement<DrmRenderer<'a>> for RoundedSurface<'a> {
    fn draw(
        &self,
        frame: &mut <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        frame.as_mut().override_default_tex_program(
            self.program.clone(),
            rounded_uniforms(self.clip, dst, self.radius, self.alpha_mul),
        );
        let drawn = self.inner.draw(frame, src, dst, damage, opaque_regions, cache);
        frame.as_mut().clear_tex_program_override();
        drawn
    }

    fn underlying_storage(&self, _renderer: &mut DrmRenderer<'a>) -> Option<UnderlyingStorage<'_>> {
        None // never scanned out on a plane: the clip only exists in this shader
    }
}

/// Pre-resize GPU snapshot of a window drawn smoothly scaled through [`ROUNDED_TEXTURE_SHADER`]
/// while the client repaints and cross-dissolves into its new size (`H190`).
pub struct SnapshotSurface {
    id: Id,
    commit: CommitCounter,
    texture: GlesTexture,
    dst: Rectangle<i32, Physical>,
    radius: f32,
    alpha: f32,
    program: GlesTexProgram,
}

impl SnapshotSurface {
    /// Wrap a pre-resize `texture` to draw smoothly scaled into `dst` with rounded corners `radius`.
    #[must_use]
    pub fn new(
        id: Id,
        commit: CommitCounter,
        texture: GlesTexture,
        dst: Rectangle<i32, Physical>,
        radius: f32,
        alpha: f32,
        shaders: &Shaders,
    ) -> Self {
        Self { id, commit, texture, dst, radius, alpha: alpha.clamp(0.0, 1.0), program: shaders.rounded.clone() }
    }
}

impl Element for SnapshotSurface {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        let sz = self.texture.size();
        Rectangle::from_size((f64::from(sz.w), f64::from(sz.h)).into())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }
    fn damage_since(&self, _scale: Scale<f64>, _commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.dst.size)])
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn alpha(&self) -> f32 {
        self.alpha
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<'a> RenderElement<DrmRenderer<'a>> for SnapshotSurface {
    fn draw(
        &self,
        frame: &mut <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        let uniforms = rounded_uniforms(dst.to_f64(), dst, self.radius, self.alpha);
        frame
            .as_mut()
            .render_texture_from_to(
                &self.texture,
                src,
                dst,
                damage,
                opaque_regions,
                Transform::Normal,
                1.0,
                Some(&self.program),
                &uniforms,
            )
            .map_err(MultiError::Render)
    }

    fn underlying_storage(&self, _renderer: &mut DrmRenderer<'a>) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// What a window's border and glow look like this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecorationLook {
    /// Content rectangle in output physical pixels.
    pub content: Rectangle<i32, Physical>,
    /// Corner radius of the content, physical pixels.
    pub radius: f32,
    /// Border width, physical pixels.
    pub border: f32,
    /// Gradient start colour (premultiplied).
    pub color_a: [f32; 4],
    /// Gradient end colour (premultiplied; same as `color_a` for a solid border).
    pub color_b: [f32; 4],
    /// Glow colour (premultiplied; zero alpha for none).
    pub glow: [f32; 4],
    /// Glow reach, physical pixels (0 for none).
    pub glow_range: f32,
}

impl DecorationLook {
    /// The area the decoration covers: the content grown by the border and the glow.
    #[must_use]
    pub fn area(&self) -> Rectangle<i32, Physical> {
        #[allow(clippy::cast_possible_truncation)] // small positive pixel values
        let grow = (self.border + self.glow_range).ceil() as i32;
        Rectangle::new(
            (self.content.loc.x - grow, self.content.loc.y - grow).into(),
            (self.content.size.w + 2 * grow, self.content.size.h + 2 * grow).into(),
        )
    }
}

/// A window's border ring and glow, drawn by [`DECORATION_SHADER`].
pub struct Decoration {
    id: Id,
    commit: CommitCounter,
    look: DecorationLook,
    program: GlesPixelProgram,
}

impl Decoration {
    /// A decoration with a stable `id` whose `commit` advances whenever its look changes (for damage tracking).
    #[must_use]
    pub fn new(id: Id, commit: CommitCounter, look: DecorationLook, shaders: &Shaders) -> Self {
        Self { id, commit, look, program: shaders.decoration.clone() }
    }

    /// Draw the ring and glow at `dst` (output physical pixels); `damage` is relative to `dst`.
    fn draw_gles(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let area = self.look.area();
        let l = &self.look;
        #[allow(clippy::cast_possible_truncation)] // physical pixel values fit in f32
        let uniforms = [
            Uniform::new(
                "content_rect",
                (
                    px(l.content.loc.x - area.loc.x),
                    px(l.content.loc.y - area.loc.y),
                    px(l.content.size.w),
                    px(l.content.size.h),
                ),
            ),
            Uniform::new("radius", l.radius),
            Uniform::new("border", l.border),
            Uniform::new("color_a", (l.color_a[0], l.color_a[1], l.color_a[2], l.color_a[3])),
            Uniform::new("color_b", (l.color_b[0], l.color_b[1], l.color_b[2], l.color_b[3])),
            Uniform::new("angle", GRADIENT_ANGLE_DEG.to_radians()),
            Uniform::new("glow_color", (l.glow[0], l.glow[1], l.glow[2], l.glow[3])),
            Uniform::new("glow_range", l.glow_range),
            Uniform::new("glow_power", GLOW_POWER),
        ];
        frame.render_pixel_shader_to(
            &self.program,
            src,
            dst,
            area.size.to_logical(1).to_buffer(1, Transform::Normal),
            Some(damage),
            1.0,
            &uniforms,
        )
    }
}

impl Element for Decoration {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        let area = self.look.area();
        Rectangle::from_size((f64::from(area.size.w), f64::from(area.size.h)).into())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.look.area()
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<'a> RenderElement<DrmRenderer<'a>> for Decoration {
    fn draw(
        &self,
        frame: &mut <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        self.draw_gles(frame.as_mut(), src, dst, damage).map_err(MultiError::Render)
    }

    fn underlying_storage(&self, _renderer: &mut DrmRenderer<'a>) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoration_area_grows_by_border_and_glow() {
        let look = DecorationLook {
            content: Rectangle::new((100, 100).into(), (400, 300).into()),
            radius: 14.0,
            border: 4.0,
            color_a: [1.0; 4],
            color_b: [1.0; 4],
            glow: [0.0; 4],
            glow_range: 24.0,
        };
        assert_eq!(look.area(), Rectangle::new((72, 72).into(), (456, 356).into()));
    }

    #[test]
    fn inactive_border_is_hyprland_595959aa() {
        let [r, g, b, a] = INACTIVE_BORDER;
        assert!((r - 89.0 / 255.0).abs() < 1e-6 && (g - r).abs() < 1e-6 && (b - r).abs() < 1e-6);
        assert!((a - 170.0 / 255.0).abs() < 1e-6);
        assert_eq!(premultiplied([1.0, 0.5, 0.25, 0.5]), [0.5, 0.25, 0.125, 0.5]);
    }

    use crate::gpu_test::{draw_into, pixel, read_top_down, renderer, upload};
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::{Bind, Color32F, Frame, Offscreen, Renderer};
    use smithay::utils::Size;

    const OPAQUE: u8 = 255;
    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

    #[test]
    fn shaders_compile_on_a_real_gpu() {
        Shaders::compile(&mut renderer()).expect("every window shader compiles on the GPU");
    }

    #[test]
    fn rounded_clip_cuts_the_corners_and_keeps_the_edges() {
        const W: i32 = 40;
        const H: i32 = 30;
        let mut gles = renderer();
        let shaders = Shaders::compile(&mut gles).expect("shaders");
        let size: Size<i32, Physical> = (W, H).into();
        let white = upload(&mut gles, W, H, |_, _| [OPAQUE; 4]);
        let dst = Rectangle::from_size(size);
        let uniforms = rounded_uniforms(dst.to_f64(), dst, 8.0, 1.0);
        let mut out = draw_into(&mut gles, &white, size, size, Some(&shaders.rounded), &uniforms);
        let rows = read_top_down(&mut gles, &mut out, size);
        for (x, y) in [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1)] {
            assert_eq!(pixel(&rows, W, x, y)[3], 0, "corner ({x}, {y}) outside the radius is cut away");
        }
        assert_eq!(pixel(&rows, W, W / 2, H / 2), [OPAQUE; 4], "the middle is untouched");
        assert_eq!(pixel(&rows, W, W / 2, 0)[3], OPAQUE, "the straight top edge stays");
        assert_eq!(pixel(&rows, W, 0, H / 2)[3], OPAQUE, "the straight left edge stays");
    }

    #[test]
    fn rounded_shader_crossfade_blends_smoothly_at_constant_opacity() {
        const W: i32 = 40;
        const H: i32 = 30;
        let mut gles = renderer();
        let shaders = Shaders::compile(&mut gles).expect("shaders");
        let size: Size<i32, Physical> = (W, H).into();
        let red_old = upload(&mut gles, W, H, |_, _| [OPAQUE, 0, 0, OPAQUE]);
        let blue_new = upload(&mut gles, W, H, |_, _| [0, 0, OPAQUE, OPAQUE]);
        let dst = Rectangle::from_size(size);
        let src = Rectangle::from_size((f64::from(W), f64::from(H)).into());
        let mut target = gles.create_buffer(Fourcc::Abgr8888, (W, H).into()).expect("target");
        {
            let mut fb = gles.bind(&mut target).expect("bind");
            let mut frame = gles.render(&mut fb, size, Transform::Normal).expect("frame");
            frame.clear(Color32F::TRANSPARENT, &[dst]).expect("clear");
            // Bottom: pre-resize snapshot at alpha 1.0; top: new resized buffer at extra_alpha 0.5.
            let u_old = rounded_uniforms(dst.to_f64(), dst, 8.0, 1.0);
            frame
                .render_texture_from_to(
                    &red_old,
                    src,
                    dst,
                    &[dst],
                    &[],
                    Transform::Normal,
                    1.0,
                    Some(&shaders.rounded),
                    &u_old,
                )
                .expect("draw old");
            let u_new = rounded_uniforms(dst.to_f64(), dst, 8.0, 0.5);
            frame
                .render_texture_from_to(
                    &blue_new,
                    src,
                    dst,
                    &[dst],
                    &[],
                    Transform::Normal,
                    1.0,
                    Some(&shaders.rounded),
                    &u_new,
                )
                .expect("draw new");
            let _ = frame.finish().expect("finish");
        }
        let rows = read_top_down(&mut gles, &mut target, size);
        let mid = pixel(&rows, W, W / 2, H / 2);
        assert!(
            mid[0].abs_diff(128) <= 3 && mid[2].abs_diff(128) <= 3 && mid[3] == OPAQUE,
            "midpoint crossfade must stay opaque purple: {mid:?}"
        );
        assert_eq!(pixel(&rows, W, 0, 0)[3], 0, "rounded corner stays cut cleanly during crossfade");
    }

    /// Draw `look` and read it back top-down; pixel coordinates are relative to `look.area()`.
    fn draw_decoration(look: DecorationLook) -> (Vec<u8>, i32) {
        let mut gles = renderer();
        let shaders = Shaders::compile(&mut gles).expect("shaders");
        let area = look.area();
        let decoration = Decoration::new(Id::new(), CommitCounter::default(), look, &shaders);
        let mut target = gles.create_buffer(Fourcc::Abgr8888, (area.size.w, area.size.h).into()).expect("target");
        {
            let mut framebuffer = gles.bind(&mut target).expect("bind");
            let mut frame = gles.render(&mut framebuffer, area.size, Transform::Normal).expect("frame");
            let full = Rectangle::from_size(area.size);
            frame.clear(Color32F::TRANSPARENT, &[full]).expect("clear");
            decoration.draw_gles(&mut frame, decoration.src(), full, &[full]).expect("draw");
            let _ = frame.finish().expect("finish");
        }
        (read_top_down(&mut gles, &mut target, area.size), area.size.w)
    }

    fn focused_look() -> DecorationLook {
        DecorationLook {
            content: Rectangle::new((16, 16).into(), (40, 30).into()),
            radius: 8.0,
            border: 4.0,
            color_a: premultiplied(RED),
            color_b: premultiplied(BLUE),
            glow: premultiplied([1.0, 0.0, 0.0, GLOW_ALPHA]),
            glow_range: 12.0,
        }
    }

    #[test]
    fn focused_border_is_an_opaque_gradient_ring_with_a_glow_and_an_empty_middle() {
        let (rows, w) = draw_decoration(focused_look());
        assert_eq!(pixel(&rows, w, 36, 31)[3], 0, "the window content is not covered");
        assert_eq!(pixel(&rows, w, 36, 14)[3], OPAQUE, "the ring over the top edge is opaque");
        let top_left = pixel(&rows, w, 14, 18);
        let bottom_right = pixel(&rows, w, 57, 43);
        assert!(top_left[0] > top_left[2], "the gradient starts with the accent at the top left: {top_left:?}");
        assert!(bottom_right[2] > bottom_right[0], "and ends with the light colour bottom right: {bottom_right:?}");
        let glow = pixel(&rows, w, 36, 9);
        assert!(glow[3] > 0 && glow[3] < OPAQUE, "a soft glow just outside the ring: {glow:?}");
        assert!(glow[0] > glow[2], "the glow has the accent colour: {glow:?}");
        assert_eq!(pixel(&rows, w, 0, 0)[3], 0, "the glow fades out within its range");
    }

    #[test]
    fn rounded_opaque_regions_excludes_corners_and_keeps_opaque_interior() {
        let dst = Rectangle::new((10, 20).into(), (400, 300).into());
        let full = OpaqueRegions::from_slice(&[Rectangle::from_size((400, 300).into())]);
        let regions = rounded_opaque_regions(&full, dst, dst.to_f64(), 14.0);
        assert!(!regions.is_empty(), "interior of an opaque rounded window must remain opaque");
        // Every pixel inside the four 15x15 corner squares is excluded so corners alpha-blend cleanly.
        for pt in [(0, 0), (14, 14), (399, 0), (385, 14), (0, 299), (14, 285), (399, 299), (385, 285)] {
            assert!(!regions.iter().any(|r| r.contains(pt)), "corner point {pt:?} must stay outside opaque regions");
        }
        // Center and straight-edge interior (inset by 1 px) stay opaque so ARGB8888 surfaces don't bleed through.
        for pt in [(200, 150), (200, 1), (200, 298), (1, 150), (398, 150)] {
            assert!(regions.iter().any(|r| r.contains(pt)), "interior point {pt:?} must remain opaque");
        }
        // Empty client opaque regions stay empty (transparent overlays remain alpha-blended).
        assert!(rounded_opaque_regions(&OpaqueRegions::default(), dst, dst.to_f64(), 14.0).is_empty());
    }

    #[test]
    fn unfocused_border_has_no_glow() {
        let look = DecorationLook { glow: [0.0; 4], glow_range: 0.0, ..focused_look() };
        assert_eq!(look.area(), Rectangle::new((12, 12).into(), (48, 38).into()), "only the border surrounds it");
        let (rows, w) = draw_decoration(look);
        assert_eq!(pixel(&rows, w, 24, 2)[3], OPAQUE, "the ring over the top edge is drawn");
        assert_eq!(pixel(&rows, w, 24, 19)[3], 0, "the window content is not covered");
    }
}
