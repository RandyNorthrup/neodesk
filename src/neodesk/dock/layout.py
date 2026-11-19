"""Where the Arc Burst tiles land: on an arc above the orb, All applications at its apex.

The arc is part of a circle of RADIUS_PX whose centre lies below the screen, so the tiles form a shallow
rainbow. Pinned apps split around the apex, each side spaced so both halves span the same angle (an odd number
of pins does not tip the arc). The whole arc never spans more than ARC_SPREAD; when many apps are pinned the
spacing tightens, and tiles shrink rather than overlap.
"""

import itertools
import math
from dataclasses import dataclass

RADIUS_PX = 754
MAX_STEP_RAD = 0.112
ARC_SPREAD_RAD = 0.9
TILE_PX = 56
MIN_TILE_PX = 32
TILE_GAP_PX = 6
ORB_TO_APEX_PX = 112  # the apex tile sits this far above the orb's centre
MAX_PINS = 16


@dataclass(frozen=True)
class Slot:
    """One tile's resting place, relative to the orb's centre (x right, y down), and its size."""

    x: float
    y: float
    size: float
    index: int  # position from the left


def arc(pinned: int) -> tuple[list[Slot], int]:
    """Slots for ``pinned`` apps plus All applications, left to right, and the index of the apex slot."""
    if not 0 <= pinned <= MAX_PINS:
        msg = f"between 0 and {MAX_PINS} apps can be pinned, not {pinned}"
        raise ValueError(msg)
    left = math.ceil(pinned / 2)
    right = pinned - left
    # Both halves span the same angle: as far as the fuller side needs at full spacing, never past the spread.
    half_span = min(MAX_STEP_RAD * left, ARC_SPREAD_RAD / 2)
    left_step = half_span / left if left else 0.0
    right_step = half_span / right if right else 0.0
    angles = [-(left - i) * left_step for i in range(left)] + [0.0]
    angles += [(i + 1) * right_step for i in range(right)]
    steps = [b - a for a, b in itertools.pairwise(angles)]
    closest = min(steps, default=MAX_STEP_RAD)
    chord = 2 * RADIUS_PX * math.sin(closest / 2)
    size = max(MIN_TILE_PX, min(TILE_PX, chord - TILE_GAP_PX))
    slots = [
        Slot(x=RADIUS_PX * math.sin(a), y=-ORB_TO_APEX_PX + RADIUS_PX * (1 - math.cos(a)), size=size, index=i)
        for i, a in enumerate(angles)
    ]
    return slots, left


def extent(slots: list[Slot]) -> tuple[float, float]:
    """Width and height of the area the tiles cover (for the dock surface's size)."""
    xs = [s.x for s in slots]
    ys = [s.y for s in slots]
    size = max(s.size for s in slots)
    return (max(xs) - min(xs) + size, max(ys) - min(ys) + size)
