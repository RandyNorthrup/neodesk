// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Zoom, fit, anchored scroll, and touchpad travel arithmetic for `neodesk-view`.

/// Multiplier per zoom step (25%).
pub const ZOOM_STEP: f64 = 1.25;
/// Minimum zoom factor (5%).
pub const ZOOM_MIN: f64 = 0.05;
/// Maximum zoom factor (3200%).
pub const ZOOM_MAX: f64 = 32.0;
/// 100% actual size zoom factor.
pub const ACTUAL_SIZE: f64 = 1.0;
/// Threshold above which a fitted image is considered already at actual size.
pub const NEARLY_ACTUAL: f64 = 0.999;
/// Touchpad scroll pixels per image step (or zoom step with Ctrl).
pub const TOUCHPAD_STEP_PX: f64 = 120.0;
/// Guard against dividing by zero when computing anchored scroll offsets.
const TINY_ZOOM: f64 = 1e-6;
const PERCENT: f64 = 100.0;

/// Clamp `zoom` into `[ZOOM_MIN, ZOOM_MAX]`.
#[must_use]
pub fn clamped(zoom: f64) -> f64 {
    zoom.clamp(ZOOM_MIN, ZOOM_MAX)
}

/// Fitted scale for an `image` `(width, height)` inside `space` `(width, height)`, capped at 100%.
#[must_use]
pub fn fitted(space: (i32, i32), image: (i32, i32)) -> f64 {
    let (width, height) = space;
    let (image_w, image_h) = image;
    if width <= 0 || height <= 0 || image_w <= 0 || image_h <= 0 {
        return ACTUAL_SIZE;
    }
    (f64::from(width) / f64::from(image_w)).min(f64::from(height) / f64::from(image_h)).min(ACTUAL_SIZE)
}

/// `(minimum, natural)` pixel size for a picture side of `size` at optional `zoom`.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // clamped to positive pixel dimensions well within i32
pub fn measured(size: i32, zoom: Option<f64>) -> (i32, i32) {
    let Some(scale) = zoom else {
        return (0, size.max(0));
    };
    let scaled = (f64::from(size.max(0)) * scale).round();
    let length = if scaled < 1.0 { 1 } else { (scaled as i32).max(1) };
    (length, length)
}

/// Scroll offset that keeps the picture point at `anchor` stationary when scaling from `old` to `new`.
#[must_use]
pub fn anchored_offset(offset: f64, anchor: f64, old: f64, new: f64) -> f64 {
    (offset + anchor) / old.max(TINY_ZOOM) * new - anchor
}

/// Header zoom label, e.g. `"125%"`.
#[must_use]
#[allow(clippy::cast_possible_truncation)] // zoom <= 32.0 => <= 3200
pub fn label(zoom: f64) -> String {
    format!("{}%", (zoom * PERCENT).round() as i32)
}

/// Whether toggling fit (`F`) switches to 100% now (only from a fitted image currently scaled below 100%).
#[must_use]
pub fn toggles_to_actual(zoom: Option<f64>, current: f64) -> bool {
    zoom.is_none() && current < NEARLY_ACTUAL
}

/// Zoom multiplier for `Ctrl+scroll`: one step per wheel notch, or per `TOUCHPAD_STEP_PX` of smooth travel.
#[must_use]
pub fn scroll_factor(dy: f64, wheel: bool) -> f64 {
    ZOOM_STEP.powf(if wheel { -dy } else { -dy / TOUCHPAD_STEP_PX })
}

/// Image delta for one discrete wheel click (`+1` down, `-1` up).
#[must_use]
pub fn wheel_step(dy: f64) -> isize {
    if dy > 0.0 { 1 } else { -1 }
}

/// Accumulates smooth touchpad vertical travel while fitted: one image per `TOUCHPAD_STEP_PX`.
#[derive(Debug, Default)]
pub struct Travel {
    travelled: f64,
}

impl Travel {
    /// Add `dy` pixels of scroll travel; returns `-1`, `0`, or `1`.
    pub fn scrolled(&mut self, dy: f64) -> isize {
        self.travelled += dy;
        if self.travelled.abs() < TOUCHPAD_STEP_PX {
            return 0;
        }
        let step = if self.travelled > 0.0 { 1 } else { -1 };
        self.travelled = 0.0;
        step
    }

    /// Reset accumulated travel at gesture end.
    pub fn reset(&mut self) {
        self.travelled = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_fitted_follow_bounds() {
        assert!((clamped(0.01) - ZOOM_MIN).abs() < 1e-9);
        assert!((clamped(100.0) - ZOOM_MAX).abs() < 1e-9);
        assert!((fitted((1000, 500), (2000, 500)) - 0.5).abs() < 1e-9);
        assert!((fitted((1000, 800), (500, 400)) - 1.0).abs() < 1e-9);
        assert!((fitted((0, 800), (2000, 1000)) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn measured_and_anchored_offset_and_label_match_spec() {
        assert_eq!(measured(800, None), (0, 800));
        assert_eq!(measured(800, Some(1.5)), (1200, 1200));
        assert_eq!(measured(4, Some(0.05)), (1, 1));
        assert!((anchored_offset(100.0, 200.0, 1.0, 2.0) - 400.0).abs() < 1e-9);
        assert_eq!(label(1.25), "125%");
        assert!(toggles_to_actual(None, 0.5));
        assert!(!toggles_to_actual(None, 1.0));
        assert!(!toggles_to_actual(Some(0.5), 0.5));
    }

    #[test]
    fn travel_steps_once_per_120px_and_resets() {
        let mut travel = Travel::default();
        assert_eq!(travel.scrolled(60.0), 0);
        assert_eq!(travel.scrolled(60.0), 1);
        assert_eq!(travel.scrolled(-120.0), -1);
        assert_eq!(travel.scrolled(80.0), 0);
        travel.reset();
        assert_eq!(travel.scrolled(80.0), 0);
    }
}
