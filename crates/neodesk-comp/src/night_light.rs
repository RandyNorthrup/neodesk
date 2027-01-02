// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Night Light on a screen whose driver has no color table (`DisplayLink` adapters, virtual machines).
//!
//! A color table makes each channel of the picture darker by a factor: white becomes warm, and black stays black. Here
//! the same is done to the finished picture, with the lock screen and the pointer in it: it is multiplied with the color
//! that the table has for white. Night Light's tables are straight lines, so every color comes out as it does there.
//! Like a color table, it is only on the screen, never in a screenshot or a recording.

use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesRenderer, ffi};
use smithay::backend::renderer::multigpu::Error as MultiError;
use smithay::backend::renderer::utils::{CommitCounter, OpaqueRegions};
use smithay::output::Output;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer as BufferCoord, Physical, Rectangle, Scale, Size};

use crate::decor::DrmRenderer;
use crate::state::{NeoDeskComp, upright_output_size};

/// What a table has for white: red, green, and blue.
type White = [u16; 3];

/// A table that leaves the colors alone has this for white.
const NEUTRAL: White = [u16::MAX; 3];

/// What `table` (all of red, then green, then blue) has for white, unless it leaves the colors alone.
fn white_of(table: &[u16]) -> Option<White> {
    let entries = table.len() / NEUTRAL.len();
    if entries == 0 || table.len() != entries * NEUTRAL.len() {
        return None;
    }
    let white = [table[entries - 1], table[2 * entries - 1], table[3 * entries - 1]];
    (white != NEUTRAL).then_some(white)
}

/// The Night Light of one screen that has no color table.
///
/// It is kept as long as the screen, so that only what changed is drawn again while it is on.
#[derive(Debug)]
pub struct ScreenTint {
    id: Id,
    commit: CommitCounter,
    white: White,
}

impl Default for ScreenTint {
    fn default() -> Self {
        Self { id: Id::new(), commit: CommitCounter::default(), white: NEUTRAL }
    }
}

impl ScreenTint {
    /// What goes over everything else on `output` now, if Night Light is on there.
    pub fn over(&mut self, state: &NeoDeskComp, output: &Output) -> Option<TintElement> {
        let table = state.protocols.output_gamma.get(&output.name())?;
        self.element(table, upright_output_size(output)?)
    }

    fn element(&mut self, table: &[u16], size: Size<i32, Physical>) -> Option<TintElement> {
        let white = white_of(table)?;
        if self.white != white {
            self.white = white;
            self.commit.increment();
        }
        Some(TintElement { id: self.id.clone(), commit: self.commit, size, white })
    }
}

/// Multiplies the picture below it with a color.
#[derive(Debug)]
pub struct TintElement {
    id: Id,
    commit: CommitCounter,
    size: Size<i32, Physical>,
    white: White,
}

impl TintElement {
    #[allow(unsafe_code)] // only how colors are mixed, for this element; Smithay's own way is set again right after
    fn multiply(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let [red, green, blue] = self.white.map(|value| f32::from(value) / f32::from(u16::MAX));
        frame.with_context(|gl| unsafe { gl.BlendFunc(ffi::DST_COLOR, ffi::ZERO) })?;
        let drawn = frame.draw_solid(dst, damage, Color32F::new(red, green, blue, 1.0));
        frame.with_context(|gl| unsafe { gl.BlendFunc(ffi::ONE, ffi::ONE_MINUS_SRC_ALPHA) })?;
        drawn
    }
}

impl Element for TintElement {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, BufferCoord> {
        Rectangle::from_size((1.0, 1.0).into())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        Rectangle::from_size(self.size)
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<'a> RenderElement<DrmRenderer<'a>> for TintElement {
    fn draw(
        &self,
        frame: &mut <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Frame<'_, '_>,
        _src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), <DrmRenderer<'a> as smithay::backend::renderer::RendererSuper>::Error> {
        self.multiply(frame.as_mut(), dst, damage).map_err(MultiError::Render)
    }

    fn underlying_storage(&self, _renderer: &mut DrmRenderer<'a>) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

impl RenderElement<GlesRenderer> for TintElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        self.multiply(frame, dst, damage)
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use smithay::backend::allocator::Fourcc;
    use smithay::backend::renderer::damage::OutputDamageTracker;
    use smithay::backend::renderer::element::render_elements;
    use smithay::backend::renderer::element::solid::{SolidColorBuffer, SolidColorRenderElement};
    use smithay::backend::renderer::gles::GlesTexture;
    use smithay::backend::renderer::{Bind, Offscreen};
    use smithay::utils::{Point, Transform};

    use super::*;
    use crate::gpu_test;

    /// Width of one color in the test picture, and the picture's height.
    const PATCH: i32 = 8;
    /// The colors of the test picture, from left to right.
    const COLORS: [[u8; 3]; 7] =
        [[0, 0, 0], [255, 255, 255], [128, 128, 128], [32, 32, 32], [255, 0, 0], [0, 0, 255], [30, 144, 200]];

    render_elements! {
        TestElement<=GlesRenderer>;
        Patch = SolidColorRenderElement,
        Tint = TintElement,
    }

    /// Night Light's table for a warm white, as the shell sends it.
    fn table(white: [f64; 3]) -> Vec<u16> {
        let line = |end: f64| (0..256).map(move |i| f64::from(i) / 255.0 * end * f64::from(u16::MAX));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 65535
        white.into_iter().flat_map(line).map(|value| value.round() as u16).collect()
    }

    /// A screen with a stripe of each color, drawn again and again into the same picture.
    struct Screen {
        renderer: GlesRenderer,
        target: GlesTexture,
        tracker: OutputDamageTracker,
        patches: Vec<SolidColorBuffer>,
        size: Size<i32, Physical>,
        tint: ScreenTint,
    }

    impl Screen {
        fn new() -> Self {
            let size: Size<i32, Physical> = (PATCH * i32::try_from(COLORS.len()).expect("few"), PATCH).into();
            let mut renderer = gpu_test::renderer();
            let target = renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into()).expect("target");
            let patches =
                COLORS.iter().map(|color| SolidColorBuffer::new((PATCH, PATCH), Self::color(*color))).collect();
            let tracker = OutputDamageTracker::new(size, 1.0, Transform::Normal);
            Self { renderer, target, tracker, patches, size, tint: ScreenTint::default() }
        }

        fn color(rgb: [u8; 3]) -> Color32F {
            let [red, green, blue] = rgb.map(|value| f32::from(value) / 255.0);
            Color32F::new(red, green, blue, 1.0)
        }

        /// Draw what changed since the last time, and say whether anything did.
        fn draw(&mut self, table: Option<&[u16]>, age: usize) -> bool {
            let tint = table.and_then(|table| self.tint.element(table, self.size));
            let mut elements: Vec<TestElement> = tint.into_iter().map(TestElement::Tint).collect();
            let mut left = 0;
            for patch in &self.patches {
                let place: Point<i32, Physical> = (left, 0).into();
                left += PATCH;
                elements.push(SolidColorRenderElement::from_buffer(patch, place, 1.0, 1.0, Kind::Unspecified).into());
            }
            let mut framebuffer = self.renderer.bind(&mut self.target).expect("bind");
            let drawn = self
                .tracker
                .render_output(&mut self.renderer, &mut framebuffer, age, &elements, Color32F::BLACK)
                .expect("draw");
            drawn.damage.is_some()
        }

        /// The color in the middle of each stripe.
        fn colors(&mut self) -> Vec<[u8; 3]> {
            let rows = gpu_test::read_top_down(&mut self.renderer, &mut self.target, self.size);
            (0..i32::try_from(COLORS.len()).expect("few"))
                .map(|i| gpu_test::pixel(&rows, self.size.w, i * PATCH + PATCH / 2, PATCH / 2))
                .map(|[red, green, blue, _]| [red, green, blue])
                .collect()
        }
    }

    /// What a screen with a color table makes of `color`.
    fn by_table(table: &[u16], color: [u8; 3]) -> [u8; 3] {
        let entry = |channel: usize| table[channel * 256 + usize::from(color[channel])];
        [0, 1, 2].map(|channel| u8::try_from((u32::from(entry(channel)) + 128) / 257).expect("8 bits"))
    }

    #[track_caller]
    fn assert_as_by_table(seen: &[[u8; 3]], table: &[u16]) {
        for (seen, color) in seen.iter().zip(COLORS) {
            let wanted = by_table(table, color);
            let is_near = seen.iter().zip(wanted).all(|(seen, wanted)| seen.abs_diff(wanted) <= 1);
            assert!(is_near, "{color:?} is {seen:?} and would be {wanted:?} with a color table");
        }
    }

    #[test]
    fn every_color_is_as_with_a_color_table() {
        let mut screen = Screen::new();
        for white in [[1.0, 0.85, 0.7], [1.0, 0.61, 0.24], [0.5, 0.5, 0.5]] {
            let table = table(white);
            screen.draw(Some(&table), 0);
            assert_as_by_table(&screen.colors(), &table);
        }
        screen.draw(None, 0);
        assert_eq!(screen.colors(), COLORS, "off again");
    }

    #[test]
    fn only_what_changed_is_drawn_again() {
        let (warm, warmer) = (table([1.0, 0.8, 0.6]), table([1.0, 0.7, 0.4]));
        let mut screen = Screen::new();
        assert!(screen.draw(Some(&warm), 0));
        assert!(!screen.draw(Some(&warm), 1), "nothing changed");

        screen.patches[1].set_color(Screen::color([0, 0, 0]));
        assert!(screen.draw(Some(&warm), 1));
        screen.patches[1].set_color(Screen::color(COLORS[1]));
        assert!(screen.draw(Some(&warm), 1));
        assert_as_by_table(&screen.colors(), &warm);

        assert!(screen.draw(Some(&warmer), 1), "it got warmer");
        assert_as_by_table(&screen.colors(), &warmer);
        assert!(screen.draw(None, 1), "it was turned off");
        assert_eq!(screen.colors(), COLORS);
    }

    #[test]
    fn a_table_that_changes_nothing_costs_nothing() {
        assert_eq!(white_of(&table([1.0; 3])), None);
        assert_eq!(white_of(&table([1.0, 1.0, 0.5])), Some([u16::MAX, u16::MAX, 32768]));
        assert_eq!(white_of(&[]), None);
        assert_eq!(white_of(&[1, 2, 3, 4]), None, "not three channels");
    }
}
