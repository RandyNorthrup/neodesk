"""Where the Arc Burst tiles land: on an arc above the orb, All applications at its apex.

The arc is part of a circle of RADIUS_PX whose centre lies below the screen, so the tiles form a shallow
rainbow. The apps split around All applications, the first half (rounded up) on its left. Every neighbour is the same
angle apart and the arc is centred over the orb: with an even number of apps All applications is at the apex, with an
odd number it sits half a step beside it (owner, 2026-11-29: even spacing, the arc balanced). The whole arc never
spans more than ARC_SPREAD; when many apps are pinned the spacing tightens, and tiles shrink rather than overlap.

``spacing`` scales the gap between neighbouring tiles: both the gap they keep when there is room and the least gap
they keep before they shrink (1 is the dock's own spacing). ``tile`` is a full-size tile's size (the [dock]
``tile_size`` setting): the arc keeps its angles, so bigger tiles leave a smaller natural gap. ``magnification`` is
how much a tile under the pointer grows while the dock is open, as on the macOS dock: neighbours grow less the farther
along the arc they are, and every tile keeps its centre, so it stays where it can be clicked.
"""

import math
from dataclasses import dataclass

RADIUS_PX = 754
MAX_STEP_RAD = 0.112
ARC_SPREAD_RAD = 0.9
TILE_PX = 56  # a full-size tile by default (the [dock] tile_size setting)
MIN_TILE_PX = 32  # tiles never shrink below this, so a full-size tile is never smaller
TILE_GAP_PX = 6
ORB_TO_APEX_PX = 112  # the apex tile sits this far above the orb's centre
MAX_PINS = 16
# Neighbouring centres at the widest step: the chord of MAX_STEP_RAD.
WIDEST_PITCH_PX = 2 * RADIUS_PX * math.sin(MAX_STEP_RAD / 2)
MAGNIFY_REACH_TILES = 2.5  # a tile this many tile widths along the arc from the pointer does not grow
MAGNIFY_FADE_TILES = 0.5  # growth fades out over this many tile widths as the pointer leaves the row of tiles


@dataclass(frozen=True)
class Slot:
    """One tile's resting place, relative to the orb's centre (x right, y down), and its size."""

    x: float
    y: float
    size: float
    index: int  # position from the left


def natural_gap_px(tile: float = TILE_PX) -> float:
    """The gap full-size tiles of ``tile`` keep at spacing 1 when there is room: the widest pitch less a tile."""
    return WIDEST_PITCH_PX - tile


def arc(pinned: int, spacing: float = 1.0, tile: float = TILE_PX) -> tuple[list[Slot], int]:
    """Slots for ``pinned`` apps plus All applications, left to right, and the index of the apex slot."""
    if not 0 <= pinned <= MAX_PINS:
        msg = f"between 0 and {MAX_PINS} apps can be pinned, not {pinned}"
        raise ValueError(msg)
    if spacing <= 0:
        msg = f"the spacing must be positive, not {spacing}"
        raise ValueError(msg)
    if not tile >= MIN_TILE_PX:
        msg = f"the tile size must be at least {MIN_TILE_PX}, not {tile}"
        raise ValueError(msg)
    left = math.ceil(pinned / 2)
    # Full-size tiles want this far between centres; as an angle on the arc:
    wanted_step = 2 * math.asin((tile + spacing * natural_gap_px(tile)) / (2 * RADIUS_PX))
    # One step between all neighbours, never spreading the whole arc past the spread; centred over the orb.
    step = min(wanted_step, ARC_SPREAD_RAD / pinned) if pinned else wanted_step
    angles = [(i - pinned / 2) * step for i in range(pinned + 1)]
    closest = step
    chord = 2 * RADIUS_PX * math.sin(closest / 2)
    size = max(MIN_TILE_PX, min(tile, chord - spacing * TILE_GAP_PX))
    slots = [
        Slot(x=RADIUS_PX * math.sin(a), y=-ORB_TO_APEX_PX + RADIUS_PX * (1 - math.cos(a)), size=size, index=i)
        for i, a in enumerate(angles)
    ]
    return slots, left


def _falloff(distance: float, reach: float) -> float:
    """1 at no distance, easing smoothly (a raised cosine) to 0 at ``reach`` and beyond."""
    if distance >= reach:
        return 0.0
    return (1 + math.cos(math.pi * distance / reach)) / 2


def magnified(slots: list[Slot], pointer: tuple[float, float] | None, magnification: float) -> list[float]:
    """How much each slot's tile grows for a pointer at ``pointer`` (relative to the orb's centre, like the slots).

    A tile right under the pointer grows by ``magnification``; the growth falls off with the distance along the
    arc, and fades out as the pointer moves off the row of tiles (above or below it). No pointer: no growth.
    """
    if pointer is None or magnification <= 1:
        return [1.0] * len(slots)
    centre_y = RADIUS_PX - ORB_TO_APEX_PX  # the arc's circle, below the orb
    px, py = pointer
    pointer_angle = math.atan2(px, centre_y - py)
    off_row = abs(math.hypot(px, centre_y - py) - RADIUS_PX)
    scales = []
    for slot in slots:
        on_row = slot.size * magnification / 2  # anywhere on the grown tile counts as on the row
        row = 1.0 if off_row <= on_row else _falloff(off_row - on_row, slot.size * MAGNIFY_FADE_TILES)
        along = RADIUS_PX * abs(pointer_angle - math.atan2(slot.x, centre_y - slot.y))
        near = _falloff(along, slot.size * MAGNIFY_REACH_TILES)
        scales.append(1 + (magnification - 1) * near * row)
    return scales


def extent(slots: list[Slot], magnification: float = 1.0) -> tuple[float, float]:
    """Width and height of the area the tiles cover, grown by ``magnification`` (for the dock surface's size)."""
    xs = [s.x for s in slots]
    ys = [s.y for s in slots]
    size = max(s.size for s in slots) * max(magnification, 1.0)
    return (max(xs) - min(xs) + size, max(ys) - min(ys) + size)
