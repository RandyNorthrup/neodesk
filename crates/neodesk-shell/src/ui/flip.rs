// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Two faces of one card; [`FlipCard::flip`] turns the card edge-on, swaps the face and turns it back.
//!
//! The turn is drawn by the card itself, one step per display frame: the face narrows about its vertical centre line
//! to nothing and the other face widens back out, the width following the cosine of the turn as a card seen
//! head-on does. It stays an upright rectangle throughout, so the glass keeps its backdrop blur.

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

/// The card's turn (degrees) `elapsed_ms` into a flip; None once it is over.
///
/// The first half eases in from flat to edge-on (the old face), the second eases out from edge-on (the new face,
/// from the other side) back to flat, so the card turns one way throughout.
#[must_use]
pub fn angle_at(elapsed_ms: f64) -> Option<f64> {
    if elapsed_ms >= 2.0 * HALF_TURN_MS {
        return None;
    }
    if elapsed_ms < HALF_TURN_MS {
        let t = elapsed_ms / HALF_TURN_MS;
        return Some(EDGE_ON_DEG * t * t); // ease in
    }
    let t = (elapsed_ms - HALF_TURN_MS) / HALF_TURN_MS;
    Some(-EDGE_ON_DEG * (1.0 - t) * (1.0 - t)) // ease out
}

/// How wide (0-1) a face turned by `angle` degrees looks from the front.
#[must_use]
pub fn width_at(angle: f64) -> f64 {
    angle.to_radians().cos().abs()
}

mod imp {
    use super::{Cell, MIN_WIDTH, RefCell, width_at};
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct FlipCard {
        pub stack: RefCell<Option<gtk::Stack>>,
        pub reduced_motion: Cell<bool>,
        pub angle: Cell<f64>,
        pub started_us: Cell<Option<i64>>,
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
            let width = width_at(angle);
            if width < MIN_WIDTH {
                return; // edge-on: nothing to see
            }
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)] // a widget's width; a scale
            let (cx, scale) = (self.obj().width() as f32 / 2.0, width as f32);
            snapshot.save();
            snapshot.translate(&gtk::graphene::Point::new(cx, 0.0));
            snapshot.scale(scale, 1.0);
            snapshot.translate(&gtk::graphene::Point::new(-cx, 0.0));
            self.obj().snapshot_child(&stack, snapshot);
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    /// A stack of a front and a back face with a flip animation (instant under reduced motion).
    pub struct FlipCard(ObjectSubclass<imp::FlipCard>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl FlipCard {
    /// Hold `front` (shown) and `back`.
    #[must_use]
    pub fn new(front: &impl IsA<gtk::Widget>, back: &impl IsA<gtk::Widget>) -> Self {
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

    /// Whether the back face is showing.
    #[must_use]
    pub fn showing_back(&self) -> bool {
        self.stack().and_then(|s| s.visible_child_name()).as_deref() == Some(BACK)
    }

    /// Whether a flip is running (another flip is ignored until it ends).
    #[must_use]
    pub fn busy(&self) -> bool {
        self.imp().pending.get() || self.imp().started_us.get().is_some()
    }

    /// Immediately show the front face without animation (used when resetting a hidden surface).
    pub fn show_front(&self) {
        self.imp().pending.set(false);
        self.imp().started_us.set(None);
        self.imp().angle.set(0.0);
        self.imp().target.replace(FRONT.to_owned());
        if let Some(stack) = self.stack() {
            stack.set_visible_child_name(FRONT);
        }
        self.queue_draw();
    }

    /// Show the other face; ignored while a flip is running.
    pub fn flip(&self) {
        if self.busy() {
            return;
        }
        let target = if self.showing_back() { FRONT } else { BACK };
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
}
