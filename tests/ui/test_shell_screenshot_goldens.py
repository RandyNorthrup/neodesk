# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-ENV-SCREENSHOT's looks: the overlay, the toolbar and the thumbnail keep their approved pictures.

Every theme at scale 1 and 2 (tests/ui/screenshot_goldens.py photographs them; tests/golden/screenshot holds them).

A pixel may differ by TOLERANCE on a channel, as the desktop process's other goldens allow, and nothing more.
"""

from pathlib import Path

import pytest

from tests.ui.screenshot_goldens import SCALES, SCENES, THEMES, golden_path, load, photograph
from tests.ui.shell_goldens import compare, save

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

TOLERANCE = 2


@pytest.mark.parametrize("scale", SCALES)
@pytest.mark.parametrize("theme", THEMES)
def test_the_overlay_toolbar_and_thumbnail_look_as_approved(tmp_path: Path, theme: str, scale: int) -> None:
    pictures = photograph(tmp_path, theme, scale)
    assert set(pictures) == set(SCENES)
    different = {}
    for scene, picture in pictures.items():
        golden = load(golden_path(scene, theme, scale))
        save(picture, tmp_path / "native" / f"{scene}.png")  # kept beside the test's log for a look
        if (golden.width, golden.height) != (picture.width, picture.height):
            different[scene] = f"{picture.width}x{picture.height}, not {golden.width}x{golden.height}"
            continue
        difference = compare(golden, picture, TOLERANCE)
        if difference.pixels:
            different[scene] = str(difference)
    assert different == {}, f"pictures in {tmp_path / 'native'}: {different}"
