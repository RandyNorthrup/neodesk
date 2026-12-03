"""A checked check box and radio on NeoDesk's glass take the theme's accent, not GTK's own blue.

The theme's stylesheet (``neodesk_css``) colours checked checks and radios with the accent, as it does switches and
sliders; GTK's built-in style painted them in its blue. The marks are shown in a compositor (``check_colours.py``),
photographed, and the colour inside each box's edge is compared with the theme's accent, for every theme.
"""

import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from neodesk.theme import model
from tests.ui.harness import headless_sway
from tests.ui.shell_driver import decode_ppm

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
GRIM = shutil.which("grim") or "grim"
TIMEOUT_S = 60
PAINT_WAIT_S = 10.0  # cold-start software GTK rendering in containers can take >500 ms before the first frame paints
POLL_S = 0.2
LEVELS = 2  # a channel's rounding through the renderer
INSET_PX = 3  # below the box's top edge, in the middle: its background, not its border or the mark drawn inside


def colours(theme: str, work: Path) -> dict[str, tuple[int, int, int]]:
    """The colour inside each checked mark's box, by mark."""
    found = {}
    with headless_sway(work) as session:
        env = session.env | {"PYTHONPATH": str(HERE.parents[1] / "src")}
        probe = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "check_colours.py"), theme], env=env, stdout=subprocess.PIPE, text=True
        )
        try:
            assert probe.stdout is not None
            boxes = {}
            for line in probe.stdout:
                if line.strip() == "ready":
                    break
                name, *numbers = line.split()
                boxes[name] = [float(n) for n in numbers]
            grim = [GRIM, "-t", "ppm", "-"]
            deadline = time.monotonic() + PAINT_WAIT_S
            while True:
                shot = decode_ppm(
                    subprocess.run(grim, env=env, capture_output=True, check=True, timeout=TIMEOUT_S).stdout  # noqa: S603
                )
                found = {
                    name: shot.at(round(x + width / 2), round(y + INSET_PX))
                    for name, (x, y, width, _h) in boxes.items()
                }
                if all(colour != (0, 0, 0) for colour in found.values()) or time.monotonic() >= deadline:
                    break
                time.sleep(POLL_S)
        finally:
            probe.terminate()
            probe.wait(timeout=TIMEOUT_S)
    return found


@pytest.mark.parametrize("theme", [t.key for t in model.all_builtin()])
def test_checked_checks_and_radios_take_the_theme_accent(theme: str, tmp_path: Path) -> None:
    accent = model.builtin(theme).accent
    expected = (accent.r, accent.g, accent.b)
    found = colours(theme, tmp_path)
    assert set(found) == {"check", "radio"}
    for mark, colour in found.items():
        assert all(abs(a - b) <= LEVELS for a, b in zip(colour, expected, strict=True)), (
            f"a checked {mark} is {colour}, the {theme} accent is {expected}"
        )
