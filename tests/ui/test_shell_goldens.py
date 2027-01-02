# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native desktop process looks exactly as the reference did: every scene against its golden.

The goldens are the Python warm host's pictures of the same scenes (tests/ui/shell_goldens.py), but for dock-open: the
dock's key opens it there, and the ring of the keyboard's focus is new (#460). A pixel may differ by
TOLERANCE on a channel, and nothing more, except under All applications' scrim where it covers the resting orb: there
the reference's compositor blended the scrim (a surface of its own) over the orb's surface, and natively GTK blends it
within the dock's one surface (as agreed: All applications is part of the dock), in linear light rather than the
compositor's sRGB, which moves the orb's brightest pixels by up to ORB_TOLERANCE levels.
"""

from pathlib import Path

import pytest

from tests.ui.shell_goldens import GOLDEN, SCENES, capture, compare, load, save

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

TOLERANCE = 2
ORB_UNDER_SCRIM = (600, 740, 80, 60)  # the resting orb at the bottom centre
ORB_TOLERANCE = 12


def test_every_scene_matches_the_reference_pixel_for_pixel(tmp_path: Path) -> None:
    pictures = capture(tmp_path, None)
    report = {}
    for scene in SCENES:
        golden = load(GOLDEN / f"{scene.name}.png")
        native = pictures[scene.name]
        save(native, tmp_path / "native" / f"{scene.name}.png")  # kept beside the test's log for a look
        report[scene.name] = compare(golden, native, TOLERANCE, ORB_UNDER_SCRIM, ORB_TOLERANCE)
    different = {name: diff for name, diff in report.items() if diff.pixels}
    assert different == {}, f"pictures in {tmp_path / 'native'}: {different}"
