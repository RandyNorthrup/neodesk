
"""Orb geometry: lobes pulse within bounds, layers turn in opposite directions (the twist)."""

import itertools
import math

import pytest

from neodesk.theme import model
from neodesk.ui import orb

ROSE = model.builtin("rose-gold")


def test_lobe_count_and_colours_come_from_the_theme() -> None:
    lobes = orb.lobes(0.0, ROSE)
    assert len(lobes) == orb.LOBES_PER_LAYER * orb.LAYERS
    assert {lobe.colour for lobe in lobes} <= set(ROSE.orb)


def test_heights_stay_within_bounds_over_time() -> None:
    heights = [lobe.height for i in range(400) for lobe in orb.lobes(i * 0.05, ROSE)]
    assert min(heights) >= orb.LOBE_MIN_HEIGHT - 1e-9
    assert max(heights) <= 1 + 1e-9
    assert max(heights) - min(heights) > 0.5, "lobes must visibly pulse"


def test_layers_rotate_in_opposite_directions() -> None:
    before, after = orb.lobes(0.0, ROSE), orb.lobes(1.0, ROSE)
    first_layer = after[0].angle - before[0].angle
    second_layer = after[orb.LOBES_PER_LAYER].angle - before[orb.LOBES_PER_LAYER].angle
    assert first_layer == pytest.approx(2 * math.pi / orb.SPIN_PERIOD_S[0])
    assert second_layer == pytest.approx(-2 * math.pi / orb.SPIN_PERIOD_S[1])


@pytest.mark.parametrize("uptime_s", [0.0, 1_100_000.0, 1e9])
def test_motion_is_the_same_however_long_the_clock_has_run(uptime_s: float) -> None:
    # The clock counts from boot. The GPU draws with 32-bit floats, which an angle of hundreds of thousands of
    # radians overwhelms (frames came out as one colour across the whole disc), so every angle must stay within a
    # turn or two, and a frame later the lobes must have moved only a little, not jumped.
    now, next_frame = orb.lobes(uptime_s, ROSE), orb.lobes(uptime_s + 1 / orb.ACTIVE_FPS, ROSE)
    assert all(abs(lobe.angle) < 2 * 2 * math.pi for lobe in now)
    for a, b in zip(now, next_frame, strict=True):
        step = math.remainder(b.angle - a.angle, 2 * math.pi)
        assert abs(step) < 0.05
        assert abs(b.height - a.height) < 0.05
    spots = orb.spots(uptime_s, ROSE, 72, 72, awake=True)
    assert len(spots) == orb.SPOTS
    assert all(abs(spot.angle) < 2 * 2 * math.pi for spot in spots)


def test_cycle_is_the_position_within_one_repeat() -> None:
    assert orb.cycle(0.0, 4.0) == 0.0
    assert orb.cycle(5.0, 4.0) == pytest.approx(0.25)
    assert orb.cycle(1_000_000_001.0, 4.0) == pytest.approx(0.25)
    assert 0 <= orb.cycle(-1.0, 4.0) < 1


def test_glows_dim_at_rest_and_lobes_stay_inside_the_disc() -> None:
    awake, resting = (orb.spots(3.0, ROSE, 72, 72, awake=state) for state in (True, False))
    glows = slice(0, orb.GLOWS)
    assert all(r.alpha < a.alpha for r, a in zip(resting[glows], awake[glows], strict=True))
    assert all(max(s.rx, s.ry) <= 36 * (1 - orb.WAVE_INSET) + 1e-9 for s in awake[orb.GLOWS :])


def test_the_awake_orb_draws_every_frame_of_a_60_hz_display_and_at_most_60_a_second() -> None:
    frames = [0, 16_666, 33_333, 50_000, 66_666]  # a 60 Hz display's frame times, jittering around the period
    drawn = [now for previous, now in itertools.pairwise(frames) if orb.frame_due(now, previous)]
    assert drawn == frames[1:]
    assert not orb.frame_due(8_333, 0), "a 120 Hz display's next frame is too soon"
    assert orb.frame_due(16_667, 0)
