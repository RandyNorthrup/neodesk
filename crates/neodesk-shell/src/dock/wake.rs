//! How awake the resting orb looks as the pointer approaches.
//!
//! At rest the orb is small and dim; within `wake_distance` pixels it grows and brightens smoothly, reaching full
//! size at the orb's own edge. A wake request (the wake key) makes it fully awake for [`WAKE_HOLD_S`].

/// The resting orb's size (of the full orb).
pub const REST_SCALE: f64 = 0.55;
/// The resting orb's opacity.
pub const REST_OPACITY: f64 = 0.45;
/// How long the wake key keeps the orb awake.
pub const WAKE_HOLD_S: f64 = 3.0;

/// Scale (of the full orb) and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Of the full orb.
    pub scale: f64,
    /// 0-1.
    pub opacity: f64,
}

/// The resting look.
pub const REST: Look = Look { scale: REST_SCALE, opacity: REST_OPACITY };
/// Fully awake.
pub const AWAKE: Look = Look { scale: 1.0, opacity: 1.0 };

/// The orb's look with the pointer `distance` px from its centre (None: the pointer is elsewhere).
#[must_use]
pub fn look(distance: Option<f64>, wake_distance: f64, orb_radius: f64) -> Look {
    let Some(distance) = distance.filter(|d| *d < wake_distance) else { return REST };
    let span = (wake_distance - orb_radius).max(1.0);
    let closeness = if distance <= orb_radius { 1.0 } else { 1.0 - (distance - orb_radius) / span };
    let eased = closeness * closeness * (3.0 - 2.0 * closeness); // smoothstep: no jump at either end
    Look { scale: REST_SCALE + (1.0 - REST_SCALE) * eased, opacity: REST_OPACITY + (1.0 - REST_OPACITY) * eased }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_away_rests_and_at_the_edge_is_awake() {
        assert_eq!(look(None, 90.0, 36.0), REST);
        assert_eq!(look(Some(90.0), 90.0, 36.0), REST);
        assert_eq!(look(Some(36.0), 90.0, 36.0), AWAKE);
        let between = look(Some(60.0), 90.0, 36.0);
        assert!(between.scale > REST_SCALE && between.scale < 1.0);
    }
}
