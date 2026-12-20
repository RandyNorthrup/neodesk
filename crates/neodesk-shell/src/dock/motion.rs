// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The dock's motion, as pure functions of time: the burst that opens the arc and the transition from the arc to
//! the All applications sheet and back.
//!
//! The burst is the reference's: tiles near the apex move first, each easing out from the folded orb to its slot.
//! The sheet transition is new (agreed with the owner on 2026-11-21): one progress value from 0 (the arc) to 1 (the
//! sheet) drives the sheet growing out of the apps tile, the pinned tiles gliding to their places in the grid, the
//! other apps and the controls fading in and the scrim darkening. Its easing is symmetric, so closing (the same
//! progress run backwards) is the opening reversed, and a transition interrupted halfway turns round smoothly.

use super::layout::Slot;

/// One tile's burst, at speed 1.
pub const BURST_MS: f64 = 380.0;
/// Each tile farther from the apex starts this much later.
pub const STAGGER_MS: f64 = 45.0;
/// A folded tile's size (of its own).
pub const FOLDED_SCALE: f64 = 0.35;
/// The sheet transition, at speed 1.
pub const SHEET_MS: f64 = 360.0;
/// The controls, the other apps and the labels fade in over the last part of the sheet transition.
pub const CONTENT_FROM: f64 = 0.45;
/// A dock tile's glass fades out over the first part (the icon flies on by itself).
pub const GLASS_UNTIL: f64 = 0.3;

/// Cubic ease-out on 0-1.
#[must_use]
pub fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t).powf(3.0) // C pow, as Python's `**` computes it
}

/// Cubic ease-in-out on 0-1: symmetric, so running it backwards retraces it.
#[must_use]
pub fn ease_in_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

/// Smoothstep of `t` between `from` and `to` (0 before, 1 after).
#[must_use]
pub fn ramp(t: f64, from: f64, to: f64) -> f64 {
    let x = ((t - from) / (to - from)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Where a tile is drawn during the burst: offset from the orb centre, scale and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileFrame {
    /// Right of the orb's centre.
    pub dx: f64,
    /// Below it.
    pub dy: f64,
    /// Of the tile's own size.
    pub scale: f64,
    /// 0-1.
    pub opacity: f64,
}

/// The open dock's tile, at rest on its slot.
#[must_use]
pub fn rest_frame(slot: &Slot) -> TileFrame {
    TileFrame { dx: slot.x, dy: slot.y, scale: 1.0, opacity: 1.0 }
}

/// A closed dock's tile, folded into the orb.
pub const FOLDED: TileFrame = TileFrame { dx: 0.0, dy: 0.0, scale: FOLDED_SCALE, opacity: 0.0 };

#[allow(clippy::cast_precision_loss)] // at most 17 tiles
fn order(slot: &Slot, apex: usize) -> f64 {
    slot.index.abs_diff(apex) as f64
}

/// A tile's frame `elapsed_ms` into opening the dock; tiles near the apex move first.
#[must_use]
pub fn burst_frame(slot: &Slot, apex: usize, elapsed_ms: f64, speed: f64) -> TileFrame {
    let delay = order(slot, apex) * STAGGER_MS / speed;
    let duration = BURST_MS / speed;
    let t = ((elapsed_ms - delay) / duration).clamp(0.0, 1.0);
    let p = ease_out(t);
    TileFrame { dx: slot.x * p, dy: slot.y * p, scale: FOLDED_SCALE + (1.0 - FOLDED_SCALE) * p, opacity: p }
}

/// How long the whole burst takes (the farthest tile starts last).
#[must_use]
pub fn burst_total_ms(slots: &[Slot], apex: usize, speed: f64) -> f64 {
    let longest = slots.iter().map(|s| order(s, apex)).fold(0.0, f64::max);
    (longest * STAGGER_MS + BURST_MS) / speed
}

/// How long the sheet transition takes at `speed`.
#[must_use]
pub fn sheet_ms(speed: f64) -> f64 {
    SHEET_MS / speed
}

/// The sheet progress after `elapsed_ms` more of a transition towards `target` (0 or 1) from `from`.
#[must_use]
pub fn advance(from: f64, target: f64, elapsed_ms: f64, speed: f64) -> f64 {
    let step = elapsed_ms / sheet_ms(speed);
    if target >= from { (from + step).min(target) } else { (from - step).max(target) }
}

/// A rectangle: x, y, width, height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl Rect {
    /// The centre point.
    #[must_use]
    pub fn centre(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// The growing sheet at progress `p`: from the apps tile's rectangle to the sheet's.
#[must_use]
pub fn sheet_rect(tile: Rect, sheet: Rect, p: f64) -> Rect {
    let e = ease_in_out(p);
    Rect {
        x: lerp(tile.x, sheet.x, e),
        y: lerp(tile.y, sheet.y, e),
        width: lerp(tile.width, sheet.width, e),
        height: lerp(tile.height, sheet.height, e),
    }
}

/// The growing sheet's corner radius at progress `p`, from the tile's to the sheet's, in whole pixels.
#[must_use]
pub fn sheet_radius(tile_radius: i32, sheet_radius: i32, p: f64) -> i32 {
    let radius = lerp(f64::from(tile_radius), f64::from(sheet_radius), ease_in_out(p)).round();
    #[allow(clippy::cast_possible_truncation)] // between two radii that are i32
    let whole = radius as i32;
    whole
}

/// A gliding icon at progress `p`: its centre and size, from the dock tile's icon to the grid tile's.
#[must_use]
pub fn glide(from: Rect, to: Rect, p: f64) -> Rect {
    sheet_rect(from, to, p)
}

/// The opacity of the controls and the apps that fade in at progress `p`.
#[must_use]
pub fn content_opacity(p: f64) -> f64 {
    ramp(p, CONTENT_FROM, 1.0)
}

/// The opacity of a dock tile's glass at progress `p` (its icon flies on without it).
#[must_use]
pub fn glass_opacity(p: f64) -> f64 {
    1.0 - ramp(p, 0.0, GLASS_UNTIL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(index: usize) -> Slot {
        Slot { x: 100.0, y: -50.0, size: 56.0, index }
    }

    #[test]
    fn the_burst_starts_folded_ends_on_the_slot_and_staggers_from_the_apex() {
        assert_eq!(
            burst_frame(&slot(2), 2, 0.0, 1.0),
            TileFrame { dx: 0.0, dy: 0.0, scale: FOLDED_SCALE, opacity: 0.0 }
        );
        assert_eq!(burst_frame(&slot(2), 2, BURST_MS, 1.0), rest_frame(&slot(2)));
        let near = burst_frame(&slot(2), 2, 100.0, 1.0).opacity;
        let far = burst_frame(&slot(0), 2, 100.0, 1.0).opacity;
        assert!(near > far, "the apex moves first");
        assert!(
            (burst_total_ms(&[slot(0), slot(2), slot(4)], 2, 2.0) - f64::midpoint(2.0 * STAGGER_MS, BURST_MS)).abs()
                < 1e-9
        );
    }

    #[test]
    fn the_sheet_transition_is_symmetric_and_reversible() {
        for i in 0..=20 {
            let t = f64::from(i) / 20.0;
            assert!((ease_in_out(t) + ease_in_out(1.0 - t) - 1.0).abs() < 1e-12);
        }
        assert_eq!(advance(0.0, 1.0, SHEET_MS / 2.0, 1.0), 0.5);
        assert_eq!(advance(0.5, 0.0, SHEET_MS, 1.0), 0.0, "turning round goes back, never past the start");
        assert_eq!(advance(0.9, 1.0, SHEET_MS, 2.0), 1.0);
        let tile = Rect { x: 600.0, y: 600.0, width: 56.0, height: 56.0 };
        let sheet = Rect { x: 220.0, y: 90.0, width: 840.0, height: 620.0 };
        assert_eq!(sheet_rect(tile, sheet, 0.0), tile);
        assert_eq!(sheet_rect(tile, sheet, 1.0), sheet);
        assert_eq!(sheet_radius(16, 24, 0.0), 16);
        assert_eq!(sheet_radius(16, 24, 1.0), 24);
        assert_eq!(content_opacity(0.0), 0.0);
        assert_eq!(content_opacity(1.0), 1.0);
        assert_eq!(glass_opacity(0.0), 1.0);
        assert_eq!(glass_opacity(1.0), 0.0);
    }
}
