"""The card flip narrows to edge-on and widens back out.

It stays an upright rectangle, so the glass keeps its blur and does not change while it turns.
"""

import pytest

from neodesk.ui import flip


def test_the_face_narrows_to_nothing_and_widens_back() -> None:
    assert flip.width_at(0) == pytest.approx(1)
    assert flip.width_at(flip.EDGE_ON_DEG) == pytest.approx(0, abs=1e-9)
    assert flip.width_at(-60) == pytest.approx(flip.width_at(60)), "both halves of the turn look alike"
    widths = [flip.width_at(a) for a in range(0, 91, 10)]
    assert widths == sorted(widths, reverse=True), "the further it has turned, the narrower it looks"


def test_the_turn_eases_one_way_and_ends() -> None:
    angles = [flip.angle_at(ms) for ms in range(0, 2 * flip.HALF_TURN_MS, 20)]
    first, second = angles[: len(angles) // 2], angles[len(angles) // 2 :]
    assert all(a is not None and a >= 0 for a in first)
    assert all(a is not None and a <= 0 for a in second), "the new face comes in from the other side"
    assert flip.angle_at(2 * flip.HALF_TURN_MS) is None
