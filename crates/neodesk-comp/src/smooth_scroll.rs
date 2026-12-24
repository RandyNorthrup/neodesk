// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Silky 120 Hz compositor-level smooth scrolling for discrete mouse wheels (`H235`).
//!
//! Precision trackpad (`AxisSource::Finger`) and continuous scroll streams pass straight through
//! untouched with zero added latency. Discrete mouse wheel notches (`AxisSource::Wheel` /
//! `AxisSource::WheelTilt`) feed an exponentially eased target accumulator that delivers an
//! immediate first sub-step on arrival and then ticks at 120 Hz (`8 ms`) only while motion remains,
//! conserving 100% of total logical pixel and `v120` displacement and dropping back to 0% idle CPU
//! the instant the scroll settles.

use std::time::{Duration, Instant};

/// Tick cadence while a smooth-scroll glide is in flight (~120 Hz).
pub const SMOOTH_SCROLL_TICK: Duration = Duration::from_millis(8);
/// Exponential decay time constant (seconds): crisp ~150 ms settle without mushy overshoot.
const DECAY_TAU_SECS: f64 = 0.042;
/// Snap-to-zero threshold (logical pixels) so total distance is conserved cleanly on the final frame.
const SETTLE_THRESHOLD_PX: f64 = 0.15;
/// Logical pixel distance corresponding to one standard 120-unit discrete wheel detent.
pub const PX_PER_DETENT: f64 = 15.0;
/// Maximum clamped `dt` per frame so a stall never causes a giant teleport jump.
const MAX_DT_SECS: f64 = 0.050;
/// Immediate frame-0 fraction delivered on the wheel event itself for zero perceived input lag.
const IMMEDIATE_FRACTION: f64 = 0.22;

/// One sub-frame scroll increment ready to emit via `wl_pointer::axis`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollStep {
    /// Horizontal logical pixel delta to emit this frame.
    pub dx: f64,
    /// Vertical logical pixel delta to emit this frame.
    pub dy: f64,
    /// Horizontal high-resolution `v120` integer delta to emit this frame.
    pub v120_x: i32,
    /// Vertical high-resolution `v120` integer delta to emit this frame.
    pub v120_y: i32,
    /// True when horizontal glide just completed and should emit `axis_stop`.
    pub stop_x: bool,
    /// True when vertical glide just completed and should emit `axis_stop`.
    pub stop_y: bool,
    /// True while additional 120 Hz ticks are required to finish settling.
    pub keep_running: bool,
}

impl ScrollStep {
    /// True when this step carries at least one non-zero axis value, v120 delta, or stop signal.
    #[must_use]
    pub fn has_events(self) -> bool {
        self.dx != 0.0 || self.dy != 0.0 || self.v120_x != 0 || self.v120_y != 0 || self.stop_x || self.stop_y
    }
}

/// Stateful per-compositor mouse-wheel smooth-scroll interpolator.
#[derive(Debug)]
pub struct SmoothScroller {
    rem_x: f64,
    rem_y: f64,
    /// Sub-integer `v120` remainder carried across frames so total `v120` matches exact detents.
    rem_v120_x: f64,
    rem_v120_y: f64,
    was_active_x: bool,
    was_active_y: bool,
    timer_armed: bool,
    last_tick: Option<Instant>,
}

impl Default for SmoothScroller {
    fn default() -> Self {
        Self::new()
    }
}

impl SmoothScroller {
    /// Create an idle smooth scroller consuming zero timers until a wheel tick arrives.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rem_x: 0.0,
            rem_y: 0.0,
            rem_v120_x: 0.0,
            rem_v120_y: 0.0,
            was_active_x: false,
            was_active_y: false,
            timer_armed: false,
            last_tick: None,
        }
    }

    /// True when a smooth-scroll animation currently has a timer scheduled.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.timer_armed
    }

    /// Immediately cancel any in-flight glide (e.g. when smooth scrolling is toggled off live).
    pub fn cancel(&mut self) {
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        self.rem_v120_x = 0.0;
        self.rem_v120_y = 0.0;
        self.was_active_x = false;
        self.was_active_y = false;
        self.timer_armed = false;
        self.last_tick = None;
    }

    /// Queue a discrete mouse wheel impulse (`dx`, `dy` logical pixels) and compute an immediate
    /// frame-0 sub-step plus whether the caller should arm a new [`SMOOTH_SCROLL_TICK`] timer.
    pub fn enqueue(&mut self, dx: f64, dy: f64, now: Instant) -> (ScrollStep, bool) {
        // Reversing direction cancels opposite residual momentum instantly for crisp control.
        if dx != 0.0 && self.rem_x != 0.0 && dx.signum() != self.rem_x.signum() {
            self.rem_x = 0.0;
            self.rem_v120_x = 0.0;
        }
        if dy != 0.0 && self.rem_y != 0.0 && dy.signum() != self.rem_y.signum() {
            self.rem_y = 0.0;
            self.rem_v120_y = 0.0;
        }
        self.rem_x += dx;
        self.rem_y += dy;
        if dx != 0.0 {
            self.was_active_x = true;
        }
        if dy != 0.0 {
            self.was_active_y = true;
        }
        self.last_tick = Some(now);

        let step = self.extract_step(IMMEDIATE_FRACTION);
        let should_arm = step.keep_running && !self.timer_armed;
        if should_arm {
            self.timer_armed = true;
        }
        (step, should_arm)
    }

    /// Advance the glide at `now` and return the next sub-frame scroll increment.
    pub fn tick(&mut self, now: Instant) -> ScrollStep {
        let dt = self
            .last_tick
            .map_or(SMOOTH_SCROLL_TICK.as_secs_f64(), |prev| now.saturating_duration_since(prev).as_secs_f64())
            .clamp(0.001, MAX_DT_SECS);
        self.last_tick = Some(now);

        let alpha = 1.0 - (-dt / DECAY_TAU_SECS).exp();
        let step = self.extract_step(alpha);
        if !step.keep_running {
            self.timer_armed = false;
            self.last_tick = None;
        }
        step
    }

    fn extract_step(&mut self, fraction: f64) -> ScrollStep {
        let (dx, stop_x) = take_axis(&mut self.rem_x, &mut self.was_active_x, fraction);
        let (dy, stop_y) = take_axis(&mut self.rem_y, &mut self.was_active_y, fraction);
        let v120_x = take_v120(dx, &mut self.rem_v120_x, stop_x);
        let v120_y = take_v120(dy, &mut self.rem_v120_y, stop_y);
        let keep_running = self.rem_x != 0.0 || self.rem_y != 0.0;
        ScrollStep { dx, dy, v120_x, v120_y, stop_x, stop_y, keep_running }
    }
}

/// Quantize an intermediate sub-step onto Wayland's 24.8 `wl_fixed_t` wire grid (`1/256` px)
/// so cumulative fixed-point truncation across 15-20 frames never loses logical scroll distance.
fn quantize_wl_fixed(px: f64) -> f64 {
    (px * 256.0).round() / 256.0
}

fn take_axis(rem: &mut f64, was_active: &mut bool, fraction: f64) -> (f64, bool) {
    if *rem == 0.0 {
        return (0.0, false);
    }
    if rem.abs() <= SETTLE_THRESHOLD_PX {
        let final_delta = *rem;
        *rem = 0.0;
        let stop = *was_active;
        *was_active = false;
        return (final_delta, stop);
    }
    let delta = quantize_wl_fixed(*rem * fraction);
    if delta == 0.0 || (*rem - delta).abs() <= SETTLE_THRESHOLD_PX {
        let total = *rem;
        *rem = 0.0;
        let stop = *was_active;
        *was_active = false;
        return (total, stop);
    }
    *rem -= delta;
    (delta, false)
}

#[allow(clippy::cast_possible_truncation)] // wheel increments per 8 ms frame are tiny
fn take_v120(px_delta: f64, carry: &mut f64, flush: bool) -> i32 {
    if px_delta == 0.0 && !flush {
        return 0;
    }
    let raw = px_delta * (120.0 / PX_PER_DETENT) + *carry;
    let emit = if flush { raw.round() } else { raw.trunc() };
    *carry = if flush { 0.0 } else { raw - emit };
    emit as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_wheel_notch_glides_smoothly_and_conserves_exact_distance() {
        let mut scroller = SmoothScroller::new();
        let mut now = Instant::now();
        let (first, arm) = scroller.enqueue(0.0, PX_PER_DETENT, now);
        assert!(arm, "first wheel notch must arm the 120 Hz timer");
        assert!(first.dy > 0.0 && first.dy < PX_PER_DETENT, "immediate frame-0 sub-step must be partial");
        assert!(first.keep_running);

        let mut total_y = first.dy;
        let mut total_v120 = first.v120_y;
        let mut steps = 1;
        let mut saw_stop = first.stop_y;

        while scroller.is_active() {
            now += SMOOTH_SCROLL_TICK;
            let s = scroller.tick(now);
            total_y += s.dy;
            total_v120 += s.v120_y;
            saw_stop |= s.stop_y;
            steps += 1;
            assert!(steps < 60, "scroll must settle briskly without hanging");
        }

        assert!(steps >= 10, "smooth scroll should interpolate across >= 10 frames (got {steps})");
        assert!((total_y - PX_PER_DETENT).abs() < 1e-9, "total logical px must be conserved: {total_y}");
        assert_eq!(total_v120, 120, "total v120 units must equal exactly 1 detent");
        assert!(saw_stop, "final frame must emit axis_stop");
        assert!(!scroller.is_active(), "scroller must disarm completely at rest");
    }

    #[test]
    fn reversing_direction_immediately_cancels_opposite_momentum() {
        let mut scroller = SmoothScroller::new();
        let now = Instant::now();
        let (down, _) = scroller.enqueue(0.0, PX_PER_DETENT * 3.0, now);
        assert!(down.dy > 0.0);
        let (up, _) = scroller.enqueue(0.0, -PX_PER_DETENT, now + SMOOTH_SCROLL_TICK);
        assert!(up.dy < 0.0, "reversing wheel must move upward immediately without fighting old downward momentum");
    }

    #[test]
    fn cancel_stops_active_glide_cleanly() {
        let mut scroller = SmoothScroller::new();
        let (_, arm) = scroller.enqueue(0.0, PX_PER_DETENT, Instant::now());
        assert!(arm);
        assert!(scroller.is_active());
        scroller.cancel();
        assert!(!scroller.is_active());
        let after = scroller.tick(Instant::now());
        assert!(!after.has_events());
        assert!(!after.keep_running);
    }
}
