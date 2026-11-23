"""Settings in the desktop process looks exactly as the reference did: every page against its golden.

The goldens are the Python warm host's pictures of the same scenes in the same scenery (tests/ui/settings_goldens.py):
each page as it opens and scrolled to its end, then with its Advanced settings open. A pixel may differ by TOLERANCE
on a channel and nothing more.
"""

from pathlib import Path

import pytest

from tests.ui.settings_goldens import GOLDEN, capture, golden
from tests.ui.shell_goldens import compare, save

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

TOLERANCE = 2


def test_every_page_matches_the_reference_pixel_for_pixel(tmp_path: Path) -> None:
    pictures = capture(tmp_path, None)
    expected = sorted(p.stem for p in GOLDEN.glob("*.png"))
    assert sorted(pictures) == expected, "the same scenes, each page as long as the reference's"
    different = {}
    for name, native in pictures.items():
        save(native, tmp_path / "native" / f"{name}.png")  # kept beside the test's log for a look
        diff = compare(golden(name), native, TOLERANCE)
        if diff.pixels:
            different[name] = diff
    assert different == {}, f"pictures in {tmp_path / 'native'}: {different}"
