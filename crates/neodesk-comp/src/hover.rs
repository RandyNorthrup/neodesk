// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What is under a pointer that lies still.
//!
//! Apps learn from the compositor that the pointer is over them. It can get there without moving: a window opens,
//! closes, or moves under it, or another workspace is shown. Before every frame the compositor looks again, so that
//! the button under the mouse lights up and the pointer doesn't keep the shape of a window that is gone.

use smithay::backend::input::InputTime;
use smithay::input::pointer::{MotionEvent, PointerHandle};
use smithay::reexports::wayland_server::Resource as _;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};

use crate::backend::surface_under;
use crate::state::NeoDeskComp;

/// The surface under the pointer, and where it is.
pub(crate) type Hovered = Option<(ObjectId, Point<f64, Logical>)>;

/// Whether an app has to be told that `now` is under the pointer. `before` was there at the last look, and `focus`
/// has the pointer.
fn must_tell(focus: Option<&ObjectId>, before: &Hovered, now: &Hovered) -> bool {
    let Some((surface, _)) = now else { return focus.is_some() };
    if focus != Some(surface) {
        return true;
    }
    before != now && before.as_ref().is_some_and(|(id, _)| id == surface) // the same surface at another place
}

/// Whether an app, a game for example, holds `pointer` in place and only follows how far the mouse moves.
fn is_locked_in_place(pointer: &PointerHandle<NeoDeskComp>) -> bool {
    pointer.current_focus().is_some_and(|surface| {
        with_pointer_constraint(&surface, pointer, |constraint| {
            constraint.is_some_and(|c| c.is_active() && matches!(&*c, PointerConstraint::Locked(_)))
        })
    })
}

impl NeoDeskComp {
    /// Tell apps if something else is under the pointer now, although it didn't move.
    pub(crate) fn look_under_pointer(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // While a mouse button is held or something is dragged, the app where that began keeps the pointer. And when a
        // pen is near its tablet, the pointer shows where, but it is no mouse.
        if self.pen_is_near || self.active_grab.is_some() || self.dragging.is_some() || pointer.is_grabbed() {
            return;
        }
        self.update_border_hover_cursor();
        let under = surface_under(self, self.pointer_location);
        let now = under.as_ref().map(|(surface, place)| (surface.id(), *place));
        let before = std::mem::replace(&mut self.hovered, now.clone());
        let focus = pointer.current_focus().map(|surface| surface.id());
        if !must_tell(focus.as_ref(), &before, &now) {
            return;
        }
        if focus == now.map(|(id, _)| id) {
            if is_locked_in_place(&pointer) {
                return;
            }
        } else {
            self.smooth_scroller.cancel();
        }
        let event = MotionEvent {
            location: self.pointer_location,
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::now(),
        };
        pointer.motion(self, under, &event);
        pointer.frame(self);
    }
}
