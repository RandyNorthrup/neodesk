"""AC-DOCK-1/3 geometry: symmetric arc within the span, no overlaps, smooth wake, staggered burst."""

import itertools
import math

import pytest

from neodesk.dock import layout, wake
from neodesk.dock.window import FOLDED_SCALE, burst_frame, burst_total_ms


@pytest.mark.parametrize("pinned", range(layout.MAX_PINS + 1))
def test_arc_is_symmetric_within_the_span_and_never_overlaps(pinned: int) -> None:
    slots, apex = layout.arc(pinned)
    assert len(slots) == pinned + 1
    assert slots[apex].x == pytest.approx(0)
    assert slots[apex].y == min(s.y for s in slots), "All applications is the highest tile"
    angles = [math.asin(s.x / layout.RADIUS_PX) for s in slots]
    assert max(angles) - min(angles) <= layout.ARC_SPREAD_RAD + 1e-9
    if pinned:
        assert -angles[0] == pytest.approx(layout.ARC_SPREAD_RAD / 2, abs=0.06) or pinned < 9
    for a, b in itertools.pairwise(slots):
        assert b.x > a.x
        assert math.hypot(b.x - a.x, b.y - a.y) >= (a.size + b.size) / 2, "tiles touch or overlap"
    assert all(layout.MIN_TILE_PX <= s.size <= layout.TILE_PX for s in slots)


def test_odd_pin_counts_keep_both_halves_the_same_width() -> None:
    slots, apex = layout.arc(7)
    assert apex == 4
    assert -slots[0].x == pytest.approx(slots[-1].x, rel=0.01)


def test_few_pins_use_full_size_tiles_and_many_shrink() -> None:
    assert layout.arc(8)[0][0].size == layout.TILE_PX
    assert layout.arc(16)[0][0].size < layout.TILE_PX


def test_pin_count_is_bounded() -> None:
    with pytest.raises(ValueError, match="between 0 and 16"):
        layout.arc(17)
    with pytest.raises(ValueError, match="between 0 and 16"):
        layout.arc(-1)


def test_wake_grows_monotonically_as_the_pointer_approaches() -> None:
    distances = [300, 200, 140, 120, 100, 80, 60, 36, 10, 0]
    looks = [wake.look(d, 140, 36) for d in distances]
    scales = [lk.scale for lk in looks]
    opacities = [lk.opacity for lk in looks]
    assert scales == sorted(scales)
    assert opacities == sorted(opacities)
    assert looks[0] == wake.Look(wake.REST_SCALE, wake.REST_OPACITY)
    assert looks[-1] == wake.Look(1.0, 1.0)
    assert wake.look(None, 140, 36) == looks[0]


def test_burst_moves_apex_first_and_ends_on_the_slots() -> None:
    slots, apex = layout.arc(6)
    early = [burst_frame(s, apex, 60, opening=True, speed=1.0) for s in slots]
    assert early[apex].opacity > early[0].opacity, "tiles near the apex move first"
    final = [burst_frame(s, apex, 10_000, opening=True, speed=1.0) for s in slots]
    assert [(f.dx, f.dy, f.scale, f.opacity) for f in final] == [(s.x, s.y, 1.0, 1.0) for s in slots]
    closed = [burst_frame(s, apex, 10_000, opening=False, speed=1.0) for s in slots]
    assert all(f.opacity == 0 and f.scale == FOLDED_SCALE and f.dx == 0 for f in closed)
    total = burst_total_ms(slots, apex, 1.0)
    assert total == 3 * 45 + 380, "the farthest tile (3 from the apex) starts last"
    assert burst_total_ms(slots, apex, 4.0) == total / 4, "faster animation finishes sooner"
    at_end = [burst_frame(s, apex, total, opening=True, speed=1.0) for s in slots]
    assert all(f.opacity == 1.0 for f in at_end), "every tile has arrived when the burst ends"
