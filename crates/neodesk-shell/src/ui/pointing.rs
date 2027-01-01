// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Whether the user points at something, or it only appeared under a pointer that lies still.
//!
//! A notification that comes up where the mouse was left must still go away, and a screensaver must not take the
//! pointer under it for somebody at the mouse.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

/// Follows the pointer over a window.
#[derive(Debug, Clone, Default)]
pub struct Pointing(Rc<State>);

#[derive(Debug, Default)]
struct State {
    /// Where the pointer came to the window.
    came: Cell<Option<(f64, f64)>>,
    moved: Cell<bool>,
}

impl Pointing {
    /// Follow the pointer over `window`.
    #[must_use]
    pub fn over(window: &gtk::Window) -> Self {
        let this = Self::default();
        let motion = gtk::EventControllerMotion::builder().propagation_phase(gtk::PropagationPhase::Capture).build();
        let state = Rc::clone(&this.0);
        motion.connect_enter(move |_, x, y| state.at(x, y));
        let state = Rc::clone(&this.0);
        motion.connect_motion(move |_, x, y| state.at(x, y));
        let state = Rc::clone(&this.0);
        motion.connect_leave(move |_| state.left());
        window.add_controller(motion);
        let state = Rc::clone(&this.0);
        window.connect_unmap(move |_| state.left()); // a window that is gone is not left
        this
    }

    /// Call `told` with true when the user points at `widget` (in the window), and with false when that ends.
    pub fn connect(&self, widget: &impl IsA<gtk::Widget>, told: impl Fn(bool) + 'static) {
        let told = Rc::new(told);
        let points = Rc::new(Cell::new(false));
        let begins = {
            let (state, points, told) = (Rc::clone(&self.0), Rc::clone(&points), Rc::clone(&told));
            move || {
                if state.moved.get() && !points.replace(true) {
                    told(true);
                }
            }
        };
        let ends = move || {
            if points.replace(false) {
                told(false);
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let entered = begins.clone();
        motion.connect_enter(move |_, _, _| entered());
        motion.connect_motion(move |_, _, _| begins());
        let left = ends.clone();
        motion.connect_leave(move |_| left());
        widget.add_controller(motion);
        widget.connect_unmap(move |_| ends());
    }
}

impl State {
    fn at(&self, x: f64, y: f64) {
        match self.came.get() {
            None => self.came.set(Some((x, y))),
            Some(came) if came != (x, y) => self.moved.set(true),
            Some(_) => {} // GTK says it again after every layout
        }
    }

    fn left(&self) {
        self.came.set(None);
        self.moved.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_that_lies_still_does_not_point() {
        let state = State::default();
        state.at(10.0, 20.0);
        state.at(10.0, 20.0);
        assert!(!state.moved.get());
        state.at(11.0, 20.0);
        state.at(11.0, 20.0);
        assert!(state.moved.get());
        state.left();
        state.at(11.0, 20.0);
        assert!(!state.moved.get());
    }
}
