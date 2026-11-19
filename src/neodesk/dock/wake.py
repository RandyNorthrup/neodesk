"""How awake the resting orb looks as the pointer approaches.

At rest the orb is small and dim; within ``wake_distance`` pixels it grows and brightens smoothly, reaching full
size at the orb's own edge. A wake request (the wake key) makes it fully awake for WAKE_HOLD_S.
"""

from dataclasses import dataclass

REST_SCALE = 0.55
REST_OPACITY = 0.45
WAKE_HOLD_S = 3.0


@dataclass(frozen=True)
class Look:
    """Scale (of the full orb) and opacity."""

    scale: float
    opacity: float


def look(distance: float | None, wake_distance: float, orb_radius: float) -> Look:
    """The orb's look with the pointer ``distance`` px from its centre (None: the pointer is elsewhere)."""
    if distance is None or distance >= wake_distance:
        return Look(REST_SCALE, REST_OPACITY)
    span = max(wake_distance - orb_radius, 1.0)
    closeness = 1.0 if distance <= orb_radius else 1.0 - (distance - orb_radius) / span
    eased = closeness * closeness * (3 - 2 * closeness)  # smoothstep: no jump at either end
    return Look(REST_SCALE + (1 - REST_SCALE) * eased, REST_OPACITY + (1 - REST_OPACITY) * eased)
