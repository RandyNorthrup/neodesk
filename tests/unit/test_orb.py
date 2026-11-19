"""Orb geometry: lobes pulse within bounds, layers turn in opposite directions (the twist)."""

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
