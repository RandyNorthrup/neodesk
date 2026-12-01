"""AC-DOCK-1/3, AC-DOCKSET-2 geometry: the arc, its spacing and magnification, smooth wake, staggered burst."""

import itertools
import math

import pytest

from neodesk.dock import layout, wake
from neodesk.dock.window import burst_frame, burst_total_ms
from neodesk.dock.window import css as dock_css

SPACINGS = (0.6, 1.0, 1.6)  # the [dock] arc_spacing range and its default
# The dock's own spacing: full-size tiles 0.112 rad apart on the 754 px circle, so their centres are a chord apart.
OWN_PITCH_PX = 2 * 754 * math.sin(0.112 / 2)
OWN_GAP_PX = OWN_PITCH_PX - 56


@pytest.mark.parametrize("spacing", SPACINGS)
@pytest.mark.parametrize("pinned", range(layout.MAX_PINS + 1))
def test_arc_is_symmetric_within_the_span_and_never_overlaps(pinned: int, spacing: float) -> None:
    slots, apex = layout.arc(pinned, spacing)
    assert len(slots) == pinned + 1
    if pinned % 2 == 0:
        assert slots[apex].x == pytest.approx(0)
    assert slots[apex].y == pytest.approx(min(s.y for s in slots)), "All applications is a highest tile"
    assert slots[0].x == pytest.approx(-slots[-1].x), "the arc is centred over the orb"
    angles = [math.asin(s.x / layout.RADIUS_PX) for s in slots]
    assert max(angles) - min(angles) <= layout.ARC_SPREAD_RAD + 1e-9
    if pinned:
        assert -angles[0] == pytest.approx(layout.ARC_SPREAD_RAD / 2, abs=0.06) or pinned < 9
    for a, b in itertools.pairwise(slots):
        assert b.x > a.x
        assert math.hypot(b.x - a.x, b.y - a.y) >= (a.size + b.size) / 2 + spacing * 6 - 1e-9, "tiles too close"
    assert all(layout.MIN_TILE_PX <= s.size <= layout.TILE_PX for s in slots)


def pitch(slots: list[layout.Slot], apex: int) -> float:
    """Distance between the centres of the apex tile and its left neighbour."""
    a, b = slots[apex - 1], slots[apex]
    return math.hypot(b.x - a.x, b.y - a.y)


def test_default_spacing_is_the_docks_own() -> None:
    slots, apex = layout.arc(4)
    assert pitch(slots, apex) == pytest.approx(OWN_PITCH_PX)
    assert layout.arc(4, 1.0) == layout.arc(4)


@pytest.mark.parametrize("spacing", SPACINGS)
def test_arc_spacing_scales_the_gap_between_tiles(spacing: float) -> None:
    slots, apex = layout.arc(4, spacing)
    assert slots[apex].size == 56, "with room to spare the tiles keep their size"
    assert pitch(slots, apex) - 56 == pytest.approx(spacing * OWN_GAP_PX)


def test_wider_spacing_never_widens_a_full_arc_past_the_spread() -> None:
    own, apex = layout.arc(16)
    wide, _ = layout.arc(16, 1.6)
    assert wide[0].x == pytest.approx(own[0].x), "the arc keeps its width"
    assert wide[0].size < own[0].size, "the tiles shrink to make the wider gap"
    assert pitch(wide, apex) - wide[0].size == pytest.approx(1.6 * 6)


def test_spacing_must_be_positive() -> None:
    with pytest.raises(ValueError, match="positive"):
        layout.arc(4, 0)


def centre(slot: layout.Slot) -> tuple[float, float]:
    return (slot.x, slot.y)


def test_magnification_grows_the_tile_under_the_pointer_and_less_farther_along_the_arc() -> None:
    slots, apex = layout.arc(8)
    scales = layout.magnified(slots, centre(slots[apex]), 2.0)
    assert scales[apex] == pytest.approx(2.0)
    right = scales[apex:]
    assert right == sorted(right, reverse=True), "growth falls off along the arc"
    assert 1 < scales[apex + 1] < 2
    # 56 px tiles 84.4 px apart: two tiles away is 168.8 px along the arc, past 2.5 tile widths (140 px).
    assert scales[apex + 2] == 1.0
    assert scales[: apex + 1] == scales[apex:][::-1], "both sides grow alike"


def test_a_pointer_between_two_tiles_grows_both_alike() -> None:
    slots, apex = layout.arc(4)
    a, b = slots[apex], slots[apex + 1]
    scales = layout.magnified(slots, ((a.x + b.x) / 2, (a.y + b.y) / 2), 1.5)
    assert scales[apex] == pytest.approx(scales[apex + 1])
    assert 1 < scales[apex] < 1.5


def test_no_growth_without_a_pointer_on_the_tiles_or_at_magnification_one() -> None:
    slots, apex = layout.arc(4)
    on_apex = centre(slots[apex])
    assert layout.magnified(slots, None, 2.0) == [1.0] * 5
    assert layout.magnified(slots, on_apex, 1.0) == [1.0] * 5
    assert layout.magnified(slots, (0.0, 0.0), 2.0) == [1.0] * 5, "the pointer on the orb, below the tiles"
    assert layout.magnified(slots, (0.0, on_apex[1] - 120), 2.0) == [1.0] * 5, "the pointer well above the arc"
    # Just above the apex tile's grown top edge (56 px tile at 2x: 56 px above its centre) it still grows a little.
    assert 1 < layout.magnified(slots, (0.0, on_apex[1] - 60), 2.0)[apex] < 2


def test_extent_leaves_room_for_the_largest_tile() -> None:
    slots, _ = layout.arc(4)
    width, height = layout.extent(slots)
    assert layout.extent(slots, 2.0) == pytest.approx((width + 56, height + 56))


@pytest.mark.parametrize("pinned", [3, 4, 5, 7])
def test_every_neighbour_is_as_far_apart_and_the_arc_is_centred(pinned: int) -> None:
    """Owner, 2026-11-29: an odd number of apps spaced unevenly ("the spacing is screwed up"); even, and balanced."""
    slots, apex = layout.arc(pinned)
    assert apex == math.ceil(pinned / 2)
    gaps = [math.hypot(b.x - a.x, b.y - a.y) for a, b in itertools.pairwise(slots)]
    assert gaps == pytest.approx([gaps[0]] * len(gaps)), gaps
    assert -slots[0].x == pytest.approx(slots[-1].x)


def test_few_pins_use_full_size_tiles_and_many_shrink() -> None:
    assert layout.arc(8)[0][0].size == layout.TILE_PX
    assert layout.arc(16)[0][0].size < layout.TILE_PX


TILE_SIZES = (40, 72)  # the [dock] tile_size range's ends (default 56)


@pytest.mark.parametrize("tile", TILE_SIZES)
def test_the_tile_size_sizes_full_tiles_on_the_same_arc(tile: int) -> None:
    """Owner, 2026-11-30: the tiles' size is a setting; the arc keeps its places, the natural gap gives way."""
    own, apex = layout.arc(4)
    sized, _ = layout.arc(4, 1.0, tile)
    assert all(s.size == tile for s in sized), "with room to spare the tiles are the size asked for"
    assert [c for s in sized for c in (s.x, s.y)] == pytest.approx([c for s in own for c in (s.x, s.y)]), "same places"
    assert pitch(sized, apex) - tile == pytest.approx(OWN_PITCH_PX - tile), "the gap is what the tile leaves"
    wide, _ = layout.arc(4, 1.6, tile)
    assert pitch(wide, apex) - tile == pytest.approx(1.6 * (OWN_PITCH_PX - tile)), "spacing scales that gap"


@pytest.mark.parametrize("spacing", SPACINGS)
@pytest.mark.parametrize("tile", TILE_SIZES)
def test_a_full_arc_still_shrinks_tiles_of_any_size_and_they_never_overlap(tile: int, spacing: float) -> None:
    slots, _apex = layout.arc(layout.MAX_PINS, spacing, tile)
    angles = [math.asin(s.x / layout.RADIUS_PX) for s in slots]
    assert max(angles) - min(angles) <= layout.ARC_SPREAD_RAD + 1e-9, "the arc never spreads wider"
    assert layout.MIN_TILE_PX <= slots[0].size < tile, "the tiles shrink, never below the minimum"
    for a, b in itertools.pairwise(slots):
        assert math.hypot(b.x - a.x, b.y - a.y) >= (a.size + b.size) / 2 + spacing * 6 - 1e-9, "tiles too close"


def test_a_tile_size_below_the_least_size_is_refused() -> None:
    assert layout.arc(4, 1.0, layout.MIN_TILE_PX)[0][0].size == layout.MIN_TILE_PX
    with pytest.raises(ValueError, match=r"the tile size must be at least 32, not 31\.5"):
        layout.arc(4, 1.0, 31.5)
    with pytest.raises(ValueError, match="at least 32, not nan"):
        layout.arc(4, 1.0, math.nan)


def test_magnification_reaches_as_many_tiles_at_any_tile_size() -> None:
    for tile in TILE_SIZES:
        slots, apex = layout.arc(8, 1.0, tile)
        scales = layout.magnified(slots, centre(slots[apex]), 2.0)
        assert scales[apex] == pytest.approx(2.0), "the tile under the pointer grows by the magnification"
        assert 1 < scales[apex + 1] < 2, "its neighbour less"
        assert layout.extent(slots, 2.0)[1] == pytest.approx(layout.extent(slots)[1] + tile), "room for it grown"


def test_the_tile_size_scales_the_tiles_corners_and_rim_and_the_default_is_as_before() -> None:
    assert ".dock-tile { border-radius: 16px; border-width: 1px;" in dock_css(56)
    assert ".dock-tile { border-radius: 20.57px; border-width: 1.29px;" in dock_css(72), "72 / 56 of each"
    assert ".dock-tile { border-radius: 11.43px; border-width: 0.71px;" in dock_css(40)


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
    early = [burst_frame(s, apex, 60, speed=1.0) for s in slots]
    assert early[apex].opacity > early[0].opacity, "tiles near the apex move first"
    final = [burst_frame(s, apex, 10_000, speed=1.0) for s in slots]
    assert [(f.dx, f.dy, f.scale, f.opacity) for f in final] == [(s.x, s.y, 1.0, 1.0) for s in slots]
    total = burst_total_ms(slots, apex, 1.0)
    assert total == 3 * 45 + 380, "the farthest tile (3 from the apex) starts last"
    assert burst_total_ms(slots, apex, 4.0) == total / 4, "faster animation finishes sooner"
    at_end = [burst_frame(s, apex, total, speed=1.0) for s in slots]
    assert all(f.opacity == 1.0 for f in at_end), "every tile has arrived when the burst ends"
