# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-BAR-6: the bar's built-in flyouts look exactly as desktop-menus' flyouts did with the same data."""

import os
from pathlib import Path

import gi
import pytest

gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GdkPixbuf  # noqa: E402 - must follow gi.require_version

from tests.images import load_png  # noqa: E402 - after gi.require_version, as the imports above
from tests.neodesk import paths  # noqa: E402
from tests.ui import flyout_states, native_bar  # noqa: E402
from tests.ui.test_bar import _differing  # noqa: E402

pytestmark = pytest.mark.ui

ROOT = Path(__file__).resolve().parents[2]
SCALE = 2
RGB = 3
UPDATE = os.environ.get("NEODESK_UPDATE_GOLDEN") == "1"

type Box = tuple[int, int, int, int]  # x, y, width, height in output pixels


def _bounds(image: GdkPixbuf.Pixbuf) -> Box:
    """The flyout's box: every pixel that is not the empty desktop's black (the glass is never quite black)."""
    pixels, stride, channels = image.get_pixels(), image.get_rowstride(), image.get_n_channels()
    width, empty = image.get_width(), bytes(image.get_width() * image.get_n_channels())
    lit_rows, left, right = [], width, -1
    for y in range(image.get_height()):
        row = pixels[y * stride : y * stride + width * channels]
        if row == empty or not any(b for i, b in enumerate(row) if i % channels < RGB):
            continue
        lit_rows.append(y)
        lit = [x for x in range(width) if any(row[x * channels : x * channels + RGB])]
        left, right = min(left, lit[0]), max(right, lit[-1])
    assert lit_rows, "no flyout on screen"
    return left, lit_rows[0], right - left + 1, lit_rows[-1] - lit_rows[0] + 1


@pytest.mark.parametrize("implementation", ["native"])
def test_the_flyouts_are_desktop_menus_flyouts(xdg_env: paths.XdgDirs, tmp_path: Path, implementation: str) -> None:
    """Every state against desktop-menus' own picture of it (tests/ui/flyout_reference.py).

    The goldens are the originals (dropdown.show and clock_menu, imported from ~/.local/lib/desktop-menus) shown with
    the same fixed data in the same headless Sway at 2x, both drawn by GTK's cairo renderer. The whole output is
    compared: hanging from the same item, NeoDesk's flyout must land where the original did. The exception is the
    clock with automatic time off (``flyout_states.placed_alike``): there the flyouts themselves are compared, and
    NeoDesk's must be centred under the clock.
    """
    _ = implementation
    shots = tmp_path / "shots"
    shots.mkdir()
    env = {
        "HOME": str(xdg_env.home),
        "NEODESK_TEST_SHOTS": str(shots),
        "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}",
    } | flyout_states.RENDERER
    states = tmp_path / "states.json"
    states.write_text(flyout_states.as_json(), encoding="utf-8")
    native_bar.run([str(native_bar.look()), "flyouts", str(states), str(shots)], tmp_path, env, native_bar.scale_2x)
    differing: dict[str, int | str] = {}
    off_centre = {}
    for state in flyout_states.STATES:
        if UPDATE:
            (flyout_states.GOLDEN / f"{state.name}.png").write_bytes((shots / f"{state.name}.png").read_bytes())
        seen = load_png(shots / f"{state.name}.png")
        original = load_png(flyout_states.GOLDEN / f"{state.name}.png")
        assert seen is not None
        assert original is not None
        assert (seen.get_width(), seen.get_height()) == (original.get_width(), original.get_height())
        if not flyout_states.placed_alike(state):
            (x, y, width, height), (ox, oy, owidth, oheight) = _bounds(seen), _bounds(original)
            if (width, height) != (owidth, oheight):
                differing[state.name] = f"{width}x{height} px, not {owidth}x{oheight}"
                continue
            item_x, item_width = state.item
            if (x, y) != (SCALE * (item_x + (item_width - width // SCALE) // 2), 0):  # frame.Flyout's "center"
                off_centre[state.name] = (x, y)
            seen, original = seen.new_subpixbuf(x, y, width, height), original.new_subpixbuf(ox, oy, width, height)
        differing[state.name] = _differing(seen, original)
    changed = {name: count for name, count in differing.items() if count}
    assert not changed, f"flyouts that differ from desktop-menus' (pixels): {changed}"
    assert not off_centre, f"clock flyouts not centred under the clock: {off_centre}"
