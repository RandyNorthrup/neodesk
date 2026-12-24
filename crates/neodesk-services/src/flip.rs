// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Two faces of one card; [`FlipCard::flip`] and [`FlipCard::flip_to`] turn the card edge-on, swap the face,
//! and turn it back.
//!
//! The turn is drawn by the card itself, one step per display frame: the face narrows about its vertical
//! (`Horizontal` axis, as on the On-Screen Keyboard and All Apps sheet) or horizontal (`Vertical` axis, as on
//! the 30 px Top Bar Slide-Out Menu) centre line to nothing, swaps faces at edge-on, and widens back out
//! following the cosine of the turn. It stays an upright rectangle throughout, so frosted glass keeps its
//! backdrop blur and pointer hit-testing stays uninterrupted.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Edge-on after this long, back flat after twice this.
pub const HALF_TURN_MS: f64 = 220.0;
const EDGE_ON_DEG: f64 = 90.0;
const MIN_WIDTH: f64 = 0.01; // of the face: thinner than this is not drawn (edge-on)
const US_PER_MS: f64 = 1000.0;
const FRONT: &str = "front";
const BACK: &str = "back";

/// Which axis the card tumbles across during a flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlipAxis {
    /// Narrows horizontally about the vertical centre line (On-Screen Keyboard & All Apps card).
    #[default]
    Horizontal,
    /// Narrows vertically about the horizontal centre line (wide strips like the slide-out menu bar).
    Vertical,
}

/// The card's turn (degrees) `elapsed_ms` into a flip; `None` once it is over.
///
/// The first half eases in from flat to edge-on (the old face), the second eases out from edge-on (the new face,
/// from the other side) back to flat, so the card turns one way throughout.
#[must_use]
pub fn angle_at(elapsed_ms: f64) -> Option<f64> {
    if elapsed_ms >= 2.0 * HALF_TURN_MS {
        return None;
    }
    if elapsed_ms < HALF_TURN_MS {
        let t = (elapsed_ms.max(0.0)) / HALF_TURN_MS;
        return Some(EDGE_ON_DEG * t * t); // ease in
    }
    let t = (elapsed_ms - HALF_TURN_MS) / HALF_TURN_MS;
    Some(-EDGE_ON_DEG * (1.0 - t) * (1.0 - t)) // ease out
}

/// How wide/tall (0–1) a face turned by `angle` degrees looks from the front.
#[must_use]
pub fn width_at(angle: f64) -> f64 {
    angle.to_radians().cos().abs()
}

/// Mirror `elapsed_ms` across the full turn (`2 * HALF_TURN_MS`) for a continuous mid-flip reversal.
///
/// Because `angle_at(2T - e) == -angle_at(e)`, reversing at the mirrored timestamp preserves the exact
/// instantaneous `cos(angle).abs()` foreshortening with zero visual jump.
#[must_use]
pub fn mirror_elapsed_ms(elapsed_ms: f64) -> f64 {
    (2.0 * HALF_TURN_MS - elapsed_ms).clamp(0.0, 2.0 * HALF_TURN_MS)
}

mod imp {
    use super::{Cell, FlipAxis, MIN_WIDTH, RefCell, width_at};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct FlipCard {
        pub stack: RefCell<Option<gtk::Stack>>,
        pub axis: Cell<FlipAxis>,
        pub reduced_motion: Cell<bool>,
        pub angle: Cell<f64>,
        pub started_us: Cell<Option<i64>>,
        pub last_frame_us: Cell<Option<i64>>,
        pub pending: Cell<bool>,
        pub target: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FlipCard {
        const NAME: &'static str = "NeoDeskFlipCard";
        type Type = super::FlipCard;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for FlipCard {
        fn dispose(&self) {
            if let Some(stack) = self.stack.take() {
                stack.unparent();
            }
        }
    }

    impl WidgetImpl for FlipCard {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(stack) = self.stack.borrow().clone() else { return };
            let angle = self.angle.get();
            if angle == 0.0 {
                self.obj().snapshot_child(&stack, snapshot);
                return;
            }
            let factor = width_at(angle);
            if factor < MIN_WIDTH {
                return; // edge-on: nothing to see
            }
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // a widget's size; a scale
            let scale = factor as f32;
            snapshot.save();
            match self.axis.get() {
                FlipAxis::Horizontal => {
                    #[allow(clippy::cast_precision_loss)]
                    let cx = self.obj().width() as f32 / 2.0;
                    snapshot.translate(&gtk::graphene::Point::new(cx, 0.0));
                    snapshot.scale(scale, 1.0);
                    snapshot.translate(&gtk::graphene::Point::new(-cx, 0.0));
                }
                FlipAxis::Vertical => {
                    #[allow(clippy::cast_precision_loss)]
                    let cy = self.obj().height() as f32 / 2.0;
                    snapshot.translate(&gtk::graphene::Point::new(0.0, cy));
                    snapshot.scale(1.0, scale);
                    snapshot.translate(&gtk::graphene::Point::new(0.0, -cy));
                }
            }
            self.obj().snapshot_child(&stack, snapshot);
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    /// A stack of a front and a back face with a 3D flip animation (instant under reduced motion).
    pub struct FlipCard(ObjectSubclass<imp::FlipCard>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FlipCard {
    /// Hold `front` (shown) and `back`, flipping horizontally about the vertical centre line.
    #[must_use]
    pub fn new(front: &impl IsA<gtk::Widget>, back: &impl IsA<gtk::Widget>) -> Self {
        Self::new_with_axis(front, back, FlipAxis::Horizontal)
    }

    /// Hold `front` (shown) and `back`, flipping along `axis`.
    #[must_use]
    pub fn new_with_axis(front: &impl IsA<gtk::Widget>, back: &impl IsA<gtk::Widget>, axis: FlipAxis) -> Self {
        let card: Self = glib::Object::new();
        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::None)
            .hhomogeneous(false)
            .vhomogeneous(false)
            .build();
        stack.add_named(front, Some(FRONT));
        stack.add_named(back, Some(BACK));
        stack.set_visible_child_name(FRONT);
        stack.set_parent(&card);
        card.imp().axis.set(axis);
        card.imp().stack.replace(Some(stack));
        card.imp().target.replace(FRONT.to_owned());
        card
    }

    fn stack(&self) -> Option<gtk::Stack> {
        self.imp().stack.borrow().clone()
    }

    /// Turn instantly (true) or animate (false).
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.imp().reduced_motion.set(reduced);
    }

    /// Whether flips are instant.
    #[must_use]
    pub fn reduced_motion(&self) -> bool {
        self.imp().reduced_motion.get()
    }

    /// Whether the back face is currently displayed (or targeted when mid-flip).
    #[must_use]
    pub fn showing_back(&self) -> bool {
        if self.busy() {
            return self.imp().target.borrow().as_str() == BACK;
        }
        self.stack().and_then(|s| s.visible_child_name()).as_deref() == Some(BACK)
    }

    /// Whether a flip is running.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.imp().pending.get() || self.imp().started_us.get().is_some()
    }

    /// Immediately show the front face without animation (used when resetting a hidden surface).
    pub fn show_front(&self) {
        self.show_face(FRONT);
    }

    /// Immediately show the back face without animation (used when revealing a surface that defaults to its back face).
    pub fn show_back(&self) {
        self.show_face(BACK);
    }

    fn show_face(&self, face: &str) {
        self.imp().pending.set(false);
        self.imp().started_us.set(None);
        self.imp().last_frame_us.set(None);
        self.imp().angle.set(0.0);
        self.imp().target.replace(face.to_owned());
        if let Some(stack) = self.stack() {
            stack.set_visible_child_name(face);
        }
        self.queue_draw();
    }

    /// Show the other face; ignored while a flip is already running.
    pub fn flip(&self) {
        if self.busy() {
            return;
        }
        let target = if self.showing_back() { FRONT } else { BACK };
        self.start_flip(target);
    }

    /// Flip smoothly to `show_back` (`true` = back face, `false` = front face).
    ///
    /// Unlike [`Self::flip`], calling `flip_to` while a flip is already running smoothly reverses
    /// direction from the current foreshortened angle with zero visual jump (ideal for hold-to-reveal
    /// gestures like hovering the top bar slide-out menu and holding `Shift`).
    pub fn flip_to(&self, show_back: bool) {
        let target = if show_back { BACK } else { FRONT };
        if self.reduced_motion() || !self.is_mapped() {
            self.imp().pending.set(false);
            self.imp().started_us.set(None);
            self.imp().last_frame_us.set(None);
            self.imp().angle.set(0.0);
            self.imp().target.replace(target.to_owned());
            if let Some(stack) = self.stack() {
                stack.set_visible_child_name(target);
            }
            self.queue_draw();
            return;
        }

        if self.busy() {
            if self.imp().target.borrow().as_str() == target {
                return;
            }
            // Reverse smoothly from the current angle while keeping the tick callback active.
            self.imp().target.replace(target.to_owned());
            if let (Some(started), Some(now)) = (self.imp().started_us.get(), self.imp().last_frame_us.get()) {
                #[allow(clippy::cast_precision_loss)]
                let elapsed_ms = (now - started) as f64 / US_PER_MS;
                let reversed_ms = mirror_elapsed_ms(elapsed_ms);
                #[allow(clippy::cast_possible_truncation)]
                let offset_us = (reversed_ms * US_PER_MS).round() as i64;
                self.imp().started_us.set(Some(now - offset_us));
            }
            return;
        }

        if self.stack().and_then(|s| s.visible_child_name()).as_deref() == Some(target) {
            return;
        }
        self.start_flip(target);
    }

    fn start_flip(&self, target: &str) {
        self.imp().target.replace(target.to_owned());
        if self.reduced_motion() || !self.is_mapped() {
            if let Some(stack) = self.stack() {
                stack.set_visible_child_name(target);
            }
            return;
        }
        self.imp().pending.set(true); // timed from the first frame: an idle frame clock's last time can be old
        self.add_tick_callback(|card, clock| card.tick(clock.frame_time()));
    }

    fn tick(&self, now: i64) -> glib::ControlFlow {
        let imp = self.imp();
        imp.last_frame_us.set(Some(now));
        if imp.pending.replace(false) {
            imp.started_us.set(Some(now));
        }
        let started = imp.started_us.get().unwrap_or(now);
        #[allow(clippy::cast_precision_loss)] // microseconds within a flip
        let elapsed_ms = (now - started) as f64 / US_PER_MS;
        let target = imp.target.borrow().clone();
        let stack = self.stack();
        let angle = angle_at(elapsed_ms);
        if let (Some(a), Some(stack)) = (angle, &stack)
            && a < 0.0
            && stack.visible_child_name().as_deref() != Some(target.as_str())
        {
            stack.set_visible_child_name(&target); // edge-on: swap the faces
        }
        let Some(angle) = angle else {
            if let Some(stack) = &stack {
                stack.set_visible_child_name(&target);
            }
            imp.angle.set(0.0);
            imp.started_us.set(None);
            imp.last_frame_us.set(None);
            self.queue_draw();
            return glib::ControlFlow::Break;
        };
        imp.angle.set(angle);
        self.queue_draw();
        glib::ControlFlow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_turns_one_way_and_ends_flat() {
        assert_eq!(angle_at(0.0), Some(0.0));
        assert_eq!(angle_at(HALF_TURN_MS / 2.0), Some(22.5));
        assert!(angle_at(HALF_TURN_MS * 1.5).is_some_and(|a| a < 0.0));
        assert_eq!(angle_at(2.0 * HALF_TURN_MS), None);
        assert!((width_at(60.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn mid_flip_mirror_preserves_exact_foreshortening_width() {
        for frac in [0.1, 0.25, 0.5, 0.75, 0.9] {
            let e1 = HALF_TURN_MS * frac;
            let e2 = mirror_elapsed_ms(e1);
            let a1 = angle_at(e1).expect("first half angle");
            let a2 = angle_at(e2).expect("mirrored second half angle");
            assert!(a1 > 0.0 && a2 < 0.0, "mirrored angle switches halves cleanly");
            assert!((width_at(a1) - width_at(a2)).abs() < 1e-12, "exact C0 width continuity");
            assert!((mirror_elapsed_ms(e2) - e1).abs() < 1e-12, "mirror is an involution");
        }
    }
}
