// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Where the Arc Burst tiles land: on an arc above the orb, All applications at its apex.
//!
//! The arc is part of a circle of [`RADIUS_PX`] whose centre lies below the screen, so the tiles form a shallow
//! rainbow. The apps split around All applications, the first half (rounded up) on its left. Every neighbour is the
//! same angle apart and the arc is centred over the orb: with an even number of apps All applications is at the apex,
//! with an odd number it sits half a step beside it (owner, 2026-11-29: even spacing, the arc balanced). The whole
//! arc never spans more than [`ARC_SPREAD_RAD`]; when many apps are pinned the spacing tightens, and tiles shrink
//! rather than overlap.
//!
//! `spacing` scales the gap between neighbouring tiles: both the gap they keep when there is room and the least gap
//! they keep before they shrink (1 is the dock's own spacing). `tile` is a full-size tile's size (the `[dock]`
//! `tile_size` setting): the arc keeps its angles, so bigger tiles leave a smaller natural gap. `magnification` is how
//! much a tile under the pointer grows while the dock is open, as on the macOS dock: neighbours grow less the farther
//! along the arc they are, and every tile keeps its centre, so it stays where it can be clicked.

use std::f64::consts::PI;

/// The arc's radius.
pub const RADIUS_PX: f64 = 754.0;
/// The widest angle between neighbouring tiles.
pub const MAX_STEP_RAD: f64 = 0.112;
/// The whole arc never spans more than this.
pub const ARC_SPREAD_RAD: f64 = 0.9;
/// A full-size tile by default (the `[dock]` `tile_size` setting).
pub const TILE_PX: f64 = 56.0;
/// Tiles never shrink below this, so a full-size tile is never smaller.
pub const MIN_TILE_PX: f64 = 32.0;
/// The least gap between tiles before they shrink (at spacing 1).
pub const TILE_GAP_PX: f64 = 6.0;
/// The apex tile sits this far above the orb's centre.
pub const ORB_TO_APEX_PX: f64 = 112.0;
/// At most this many apps can be pinned.
pub const MAX_PINS: usize = 16;
/// A tile this many tile widths along the arc from the pointer does not grow.
pub const MAGNIFY_REACH_TILES: f64 = 2.5;
/// Growth fades out over this many tile widths as the pointer leaves the row of tiles.
pub const MAGNIFY_FADE_TILES: f64 = 0.5;

/// Neighbouring centres at the widest step: the chord of [`MAX_STEP_RAD`].
#[must_use]
pub fn widest_pitch_px() -> f64 {
    2.0 * RADIUS_PX * (MAX_STEP_RAD / 2.0).sin()
}

/// The gap full-size tiles of `tile` keep at spacing 1 when there is room: the widest pitch less a tile.
#[must_use]
pub fn natural_gap_px(tile: f64) -> f64 {
    widest_pitch_px() - tile
}

/// One tile's resting place, relative to the orb's centre (x right, y down), and its size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    /// Right of the orb's centre.
    pub x: f64,
    /// Below the orb's centre (negative: above).
    pub y: f64,
    /// The tile's width and height.
    pub size: f64,
    /// Position from the left.
    pub index: usize,
}

/// A request the arc cannot be laid out for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutError(pub String);

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutError {}

#[allow(clippy::cast_precision_loss)] // at most MAX_PINS tiles
fn count(n: usize) -> f64 {
    n as f64
}

/// Slots for `pinned` apps plus All applications, left to right, and the index of the apex slot.
///
/// # Errors
/// More than [`MAX_PINS`] apps, a spacing that is not positive, or a tile smaller than [`MIN_TILE_PX`].
pub fn arc(pinned: usize, spacing: f64, tile: f64) -> Result<(Vec<Slot>, usize), LayoutError> {
    if pinned > MAX_PINS {
        return Err(LayoutError(format!("between 0 and {MAX_PINS} apps can be pinned, not {pinned}")));
    }
    if spacing.is_nan() || spacing <= 0.0 {
        return Err(LayoutError(format!("the spacing must be positive, not {}", neodesk_core::pyrepr::float(spacing))));
    }
    if tile.is_nan() || tile < MIN_TILE_PX {
        let given = neodesk_core::pyrepr::float(tile); // the least size is whole, as Python prints it
        return Err(LayoutError(format!("the tile size must be at least {MIN_TILE_PX}, not {given}")));
    }
    let left = pinned.div_ceil(2);
    // Full-size tiles want this far between centres; as an angle on the arc:
    let wanted_step = 2.0 * ((tile + spacing * natural_gap_px(tile)) / (2.0 * RADIUS_PX)).asin();
    // One step between all neighbours, never spreading the whole arc past the spread; centred over the orb.
    let gaps = count(pinned);
    let step = if pinned > 0 { wanted_step.min(ARC_SPREAD_RAD / gaps) } else { wanted_step };
    let angles: Vec<f64> = (0..=pinned).map(|i| (count(i) - gaps / 2.0) * step).collect();
    let closest = step;
    let chord = 2.0 * RADIUS_PX * (closest / 2.0).sin();
    let size = MIN_TILE_PX.max(tile.min(chord - spacing * TILE_GAP_PX));
    let slots = angles
        .iter()
        .enumerate()
        .map(|(index, a)| Slot {
            x: RADIUS_PX * a.sin(),
            y: -ORB_TO_APEX_PX + RADIUS_PX * (1.0 - a.cos()),
            size,
            index,
        })
        .collect();
    Ok((slots, left))
}

/// 1 at no distance, easing smoothly (a raised cosine) to 0 at `reach` and beyond.
fn falloff(distance: f64, reach: f64) -> f64 {
    if distance >= reach {
        return 0.0;
    }
    #[allow(clippy::manual_midpoint)] // the reference's arithmetic, bit for bit
    let eased = (1.0 + (PI * distance / reach).cos()) / 2.0;
    eased
}

/// How much each slot's tile grows for a pointer at `pointer` (relative to the orb's centre, like the slots).
///
/// A tile right under the pointer grows by `magnification`; the growth falls off with the distance along the
/// arc, and fades out as the pointer moves off the row of tiles (above or below it). No pointer: no growth.
#[must_use]
pub fn magnified(slots: &[Slot], pointer: Option<(f64, f64)>, magnification: f64) -> Vec<f64> {
    let Some((px, py)) = pointer.filter(|_| magnification > 1.0) else {
        return vec![1.0; slots.len()];
    };
    let centre_y = RADIUS_PX - ORB_TO_APEX_PX; // the arc's circle, below the orb
    let pointer_angle = px.atan2(centre_y - py);
    let off_row = (px.hypot(centre_y - py) - RADIUS_PX).abs();
    slots
        .iter()
        .map(|slot| {
            let on_row = slot.size * magnification / 2.0; // anywhere on the grown tile counts as on the row
            let row = if off_row <= on_row { 1.0 } else { falloff(off_row - on_row, slot.size * MAGNIFY_FADE_TILES) };
            let along = RADIUS_PX * (pointer_angle - slot.x.atan2(centre_y - slot.y)).abs();
            let near = falloff(along, slot.size * MAGNIFY_REACH_TILES);
            1.0 + (magnification - 1.0) * near * row
        })
        .collect()
}

/// Width and height of the area the tiles cover, grown by `magnification` (for the dock surface's size).
#[must_use]
pub fn extent(slots: &[Slot], magnification: f64) -> (f64, f64) {
    let fold =
        |pick: fn(&Slot) -> f64, start: f64, choose: fn(f64, f64) -> f64| slots.iter().map(pick).fold(start, choose);
    let (min_x, max_x) = (fold(|s| s.x, f64::INFINITY, f64::min), fold(|s| s.x, f64::NEG_INFINITY, f64::max));
    let (min_y, max_y) = (fold(|s| s.y, f64::INFINITY, f64::min), fold(|s| s.y, f64::NEG_INFINITY, f64::max));
    let size = fold(|s| s.size, f64::NEG_INFINITY, f64::max) * magnification.max(1.0);
    (max_x - min_x + size, max_y - min_y + size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apex_is_all_applications_and_both_halves_balance() {
        let (slots, apex) = arc(4, 1.0, TILE_PX).unwrap();
        assert_eq!((slots.len(), apex), (5, 2));
        assert!(slots[apex].x.abs() < 1e-9 && (slots[apex].y + ORB_TO_APEX_PX).abs() < 1e-9);
        assert!((slots[0].x + slots[4].x).abs() < 1e-9, "the arc does not tip");
        let (odd, apex) = arc(3, 1.0, TILE_PX).unwrap();
        assert_eq!(apex, 2);
        assert!((odd[0].x + odd[3].x).abs() < 1e-9, "an odd number of apps is centred over the orb too");
        let gaps: Vec<f64> = odd.windows(2).map(|p| (p[1].x - p[0].x).hypot(p[1].y - p[0].y)).collect();
        assert!(gaps.iter().all(|g| (g - gaps[0]).abs() < 1e-9), "every neighbour as far apart: {gaps:?}");
        assert!(odd[apex].x > 0.0, "All applications half a step right of the apex");
    }

    #[test]
    fn bad_requests_are_refused_with_the_reference_messages() {
        assert_eq!(arc(17, 1.0, TILE_PX).unwrap_err().0, "between 0 and 16 apps can be pinned, not 17");
        assert_eq!(arc(2, 0.0, TILE_PX).unwrap_err().0, "the spacing must be positive, not 0.0");
        assert_eq!(arc(2, -1.5, TILE_PX).unwrap_err().0, "the spacing must be positive, not -1.5");
    }

    #[test]
    fn many_pins_shrink_the_tiles_but_never_below_the_minimum() {
        let (few, _) = arc(2, 1.0, TILE_PX).unwrap();
        let (many, _) = arc(16, 1.6, TILE_PX).unwrap();
        assert!((few[0].size - TILE_PX).abs() < 1e-9);
        assert!(many[0].size < TILE_PX && many[0].size >= MIN_TILE_PX);
    }

    #[test]
    fn no_pointer_or_no_magnification_grows_nothing() {
        let (slots, _) = arc(4, 1.0, TILE_PX).unwrap();
        assert_eq!(magnified(&slots, None, 2.0), vec![1.0; 5]);
        assert_eq!(magnified(&slots, Some((0.0, -112.0)), 1.0), vec![1.0; 5]);
        let grown = magnified(&slots, Some((slots[2].x, slots[2].y)), 2.0);
        assert!((grown[2] - 2.0).abs() < 1e-9 && grown[1] < 2.0 && grown[1] > 1.0);
    }

    #[test]
    fn the_tile_size_sizes_full_tiles_on_the_same_arc_and_a_full_arc_still_shrinks_them() {
        let (own, _) = arc(4, 1.0, TILE_PX).unwrap();
        for tile in [40.0, 72.0] {
            let (sized, _) = arc(4, 1.0, tile).unwrap();
            assert!(sized.iter().all(|s| (s.size - tile).abs() < 1e-9), "{tile}: few apps keep the full size");
            let same = sized.iter().zip(&own).all(|(a, b)| (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9);
            assert!(same, "{tile}: the arc keeps its places at spacing 1");
            let (full, _) = arc(16, 1.0, tile).unwrap();
            assert!(full[0].size < tile && full[0].size >= MIN_TILE_PX, "{tile}: a full arc shrinks its tiles");
        }
        assert_eq!(arc(4, 1.0, 31.5).unwrap_err().0, "the tile size must be at least 32, not 31.5");
        assert_eq!(arc(4, 1.0, f64::NAN).unwrap_err().0, "the tile size must be at least 32, not nan");
    }
}
