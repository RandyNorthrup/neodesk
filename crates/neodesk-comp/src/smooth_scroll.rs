// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Smooth scrolling for mouse wheels, done in the compositor (`H235`).
//!
//! Touchpads (`AxisSource::Finger`) and other continuous sources pass straight through with no added latency. A click
//! of a wheel is cut into small steps that slow down: the first one goes out at once, the others follow at 120 Hz
//! (`8 ms`) while there is something left, and the timer is off at rest.
//!
//! For programs, a wheel stays a wheel: they get what a high-resolution wheel sends. Every step has wheel units (120
//! for one click) and pixels in the same proportion, together exactly what the mouse reported. A step without units
//! would be a touchpad's for GTK, whose scrolling lasts until the finger lifts, and a wheel never says that (#406).

use std::time::{Duration, Instant};

/// Time between two steps (~120 Hz).
pub const SMOOTH_SCROLL_TICK: Duration = Duration::from_millis(8);
/// Time constant of the slowing down (seconds): settles in ~150 ms.
const DECAY_TAU_SECS: f64 = 0.042;
/// Wheel units of one click, as `wl_pointer.axis_value120` counts them.
pub const UNITS_PER_DETENT: f64 = 120.0;
/// Logical pixels of one click, for devices and programs that do not say.
pub const PX_PER_DETENT: f64 = 15.0;
/// With no more than this left to come, the next step is the last one (wheel units).
const SETTLE_UNITS: f64 = 1.0;
/// Longest time one step can stand for, so that a stall never makes the page jump.
const MAX_DT_SECS: f64 = 0.050;
/// Part of a click that goes out at once, so that the page moves with the wheel.
const IMMEDIATE_FRACTION: f64 = 0.22;
/// Less than this is a rounding error of the sums, not a part of a wheel unit.
const ROUNDING: f64 = 1e-6;

/// How far a wheel turned along one axis.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Turn {
    /// Logical pixels.
    pub px: f64,
    /// Wheel units, [`UNITS_PER_DETENT`] for one click.
    pub units: f64,
}

impl Turn {
    /// A turn by `px` pixels, which are `units` wheel units. What the device or program does not tell follows from the
    /// other one. The angle of a click differs between mice, so the two are not always in the same proportion.
    #[must_use]
    pub fn new(px: f64, units: f64) -> Self {
        if px == 0.0 {
            Self { px: units * PX_PER_DETENT / UNITS_PER_DETENT, units }
        } else if px * units > 0.0 {
            Self { px, units }
        } else {
            Self { px, units: px * UNITS_PER_DETENT / PX_PER_DETENT }
        }
    }

    /// True when the wheel did not turn along this axis.
    #[must_use]
    pub fn is_zero(self) -> bool {
        self.units == 0.0
    }
}

/// One step of the scrolling, ready to be sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollStep {
    /// Horizontal pixels.
    pub dx: f64,
    /// Vertical pixels.
    pub dy: f64,
    /// Horizontal wheel units. Without units there are no pixels either.
    pub v120_x: i32,
    /// Vertical wheel units. Without units there are no pixels either.
    pub v120_y: i32,
    /// True while more steps follow.
    pub keep_running: bool,
}

impl ScrollStep {
    /// True when there is something to send.
    #[must_use]
    pub const fn has_events(self) -> bool {
        self.v120_x != 0 || self.v120_y != 0
    }
}

/// The scrolling along one axis.
#[derive(Debug, Clone, Copy, Default)]
struct Glide {
    /// What is still to come.
    rest: Turn,
    /// What has passed and was not sent: less than one wheel unit.
    due: Turn,
}

impl Glide {
    fn push(&mut self, turn: Turn) {
        // Turning back stops what is left of the other direction at once.
        if turn.units * self.rest.units < 0.0 || turn.units * self.due.units < 0.0 {
            *self = Self::default();
        }
        self.rest.px += turn.px;
        self.rest.units += turn.units;
    }

    /// Let `fraction` of the rest pass. Returns the pixels and wheel units to send.
    #[allow(clippy::cast_possible_truncation)] // a turn is some clicks, far from the limits
    fn pass(&mut self, fraction: f64) -> (f64, i32) {
        let mut now = Turn { px: self.rest.px * fraction, units: self.rest.units * fraction };
        if (self.rest.units - now.units).abs() <= SETTLE_UNITS {
            now = self.rest;
            self.rest = Turn::default();
        } else {
            self.rest.px -= now.px;
            self.rest.units -= now.units;
        }
        self.due.px += now.px;
        self.due.units += now.units;

        let units = (self.due.units + ROUNDING.copysign(self.due.units)).trunc();
        if units == 0.0 {
            return (0.0, 0);
        }
        let px = quantize_wl_fixed(self.due.px * units / self.due.units);
        self.due.px -= px;
        self.due.units -= units;
        if self.due.units.abs() <= ROUNDING && self.rest.is_zero() {
            self.due = Turn::default();
        }
        (px, units as i32)
    }
}

/// The smooth scrolling of all wheels of the session.
#[derive(Debug, Default)]
pub struct SmoothScroller {
    x: Glide,
    y: Glide,
    timer_armed: bool,
    last_tick: Option<Instant>,
}

impl SmoothScroller {
    /// A scroller at rest. It needs no timer until a wheel turns.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True while a timer runs for more steps.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.timer_armed
    }

    /// Stop at once, for example when smooth scrolling is turned off or the pointer goes to another window.
    pub fn cancel(&mut self) {
        *self = Self::default();
    }

    /// Take a turn of the wheel. Returns the step to send at once, and whether the caller has to start a timer of
    /// [`SMOOTH_SCROLL_TICK`].
    pub fn enqueue(&mut self, x: Turn, y: Turn, now: Instant) -> (ScrollStep, bool) {
        self.x.push(x);
        self.y.push(y);
        self.last_tick = Some(now);
        let step = self.step(IMMEDIATE_FRACTION);
        let should_arm = step.keep_running && !self.timer_armed;
        self.timer_armed |= should_arm;
        (step, should_arm)
    }

    /// The next step at `now`.
    pub fn tick(&mut self, now: Instant) -> ScrollStep {
        let dt = self
            .last_tick
            .map_or(SMOOTH_SCROLL_TICK.as_secs_f64(), |prev| now.saturating_duration_since(prev).as_secs_f64())
            .clamp(0.001, MAX_DT_SECS);
        self.last_tick = Some(now);

        let step = self.step(1.0 - (-dt / DECAY_TAU_SECS).exp());
        if !step.keep_running {
            self.timer_armed = false;
            self.last_tick = None;
        }
        step
    }

    fn step(&mut self, fraction: f64) -> ScrollStep {
        let (dx, v120_x) = self.x.pass(fraction);
        let (dy, v120_y) = self.y.pass(fraction);
        let keep_running = !self.x.rest.is_zero() || !self.y.rest.is_zero();
        ScrollStep { dx, dy, v120_x, v120_y, keep_running }
    }
}

/// Round to Wayland's 24.8 `wl_fixed_t` (`1/256` px), so that nothing gets lost on the way to the program.
fn quantize_wl_fixed(px: f64) -> f64 {
    (px * 256.0).round() / 256.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Turn = Turn { px: 0.0, units: 0.0 };

    /// Turn a wheel along the vertical axis and wait until the page rests. Returns the steps.
    fn turn(scroller: &mut SmoothScroller, turn: Turn, now: &mut Instant) -> Vec<ScrollStep> {
        let (first, _) = scroller.enqueue(NONE, turn, *now);
        let mut steps = vec![first];
        while scroller.is_active() {
            *now += SMOOTH_SCROLL_TICK;
            steps.push(scroller.tick(*now));
            assert!(steps.len() < 60, "the page has to come to rest soon");
        }
        steps
    }

    fn sum(steps: &[ScrollStep]) -> (f64, i32) {
        (steps.iter().map(|s| s.dy).sum(), steps.iter().map(|s| s.v120_y).sum())
    }

    #[test]
    fn one_click_glides_and_arrives_whole() {
        let mut scroller = SmoothScroller::new();
        let mut now = Instant::now();
        let steps = turn(&mut scroller, Turn::new(15.0, 120.0), &mut now);
        assert!(steps[0].dy > 0.0 && steps[0].dy < 15.0, "a part of the click goes out at once");
        assert!(steps.iter().filter(|s| s.has_events()).count() >= 10, "the click has to glide: {steps:?}");
        assert_eq!(sum(&steps), (15.0, 120));
        assert!(!scroller.is_active(), "no timer at rest");
    }

    #[test]
    fn every_step_is_one_of_a_wheel() {
        // One click, many, a part of one, and a mouse whose click is 20 degrees (`MOUSE_WHEEL_CLICK_ANGLE`).
        for (px, units) in [(15.0, 120.0), (-45.0, -360.0), (900.0, 7200.0), (1.875, 15.0), (20.0, 120.0)] {
            let mut scroller = SmoothScroller::new();
            let mut now = Instant::now();
            let steps = turn(&mut scroller, Turn::new(px, units), &mut now);
            for step in &steps {
                assert_eq!(step.dy == 0.0, step.v120_y == 0, "pixels without wheel units, or the other way: {step:?}");
                let expected = f64::from(step.v120_y) * px / units;
                assert!((step.dy - expected).abs() <= 1.0 / 128.0, "pixels and units differ: {step:?}");
            }
            let (total_px, total_units) = sum(&steps);
            assert!((total_px - px).abs() < 1e-9, "{px} px became {total_px}");
            assert!((f64::from(total_units) - units).abs() < 1e-9, "{units} units became {total_units}");
        }
    }

    #[test]
    fn what_a_device_does_not_tell_follows_from_the_rest() {
        assert_eq!(Turn::new(15.0, 0.0), Turn { px: 15.0, units: 120.0 });
        assert_eq!(Turn::new(0.0, -240.0), Turn { px: -30.0, units: -240.0 });
        assert_eq!(Turn::new(20.0, 120.0), Turn { px: 20.0, units: 120.0 });
        assert_eq!(Turn::new(15.0, -120.0), Turn { px: 15.0, units: 120.0 }, "the pixels say where to");
        assert!(Turn::new(0.0, 0.0).is_zero());
    }

    #[test]
    fn less_than_a_wheel_unit_waits_for_the_next_turn() {
        let mut scroller = SmoothScroller::new();
        let mut now = Instant::now();
        let steps: Vec<ScrollStep> =
            (0..10).flat_map(|_| turn(&mut scroller, Turn::new(0.0375, 0.0), &mut now)).collect();
        assert!(!steps[0].has_events(), "0.3 units are not a step yet");
        assert_eq!(sum(&steps), (0.375, 3), "ten times 0.3 units");
    }

    #[test]
    fn turning_back_stops_the_other_direction_at_once() {
        let mut scroller = SmoothScroller::new();
        let mut now = Instant::now();
        let (down, _) = scroller.enqueue(NONE, Turn::new(45.0, 360.0), now);
        assert!(down.dy > 0.0);
        now += SMOOTH_SCROLL_TICK;
        let steps = turn(&mut scroller, Turn::new(-15.0, -120.0), &mut now);
        assert!(steps.iter().all(|s| s.dy <= 0.0), "nothing of the old direction is left: {steps:?}");
        assert_eq!(sum(&steps), (-15.0, -120));
    }

    #[test]
    fn cancel_stops_at_once() {
        let mut scroller = SmoothScroller::new();
        let (_, arm) = scroller.enqueue(NONE, Turn::new(15.0, 120.0), Instant::now());
        assert!(arm);
        assert!(scroller.is_active());
        scroller.cancel();
        assert!(!scroller.is_active());
        let after = scroller.tick(Instant::now());
        assert!(!after.has_events());
        assert!(!after.keep_running);
    }
}
