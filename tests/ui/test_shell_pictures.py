# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The wallpaper and the switcher's window pictures are kept once, on the GPU, and look exactly as before.

The goldens are the native process's own pictures from when it kept them as memory textures
(tests/ui/shell_pictures.py); drawn from the textures it now uploads itself, every pixel must be the same. Without GL
(``GSK_RENDERER=cairo``) the pictures stay memory textures and still show.
"""

import re
from pathlib import Path

import pytest

from tests.ui.shell_driver import SCREEN
from tests.ui.shell_goldens import compare, save
from tests.ui.shell_pictures import CAPTURE, capture, goldens, pattern

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

KEPT = re.compile(r"picture (\d+)x(\d+): (Gpu|Memory\(\"[^\"]*\"\))")
WALLPAPER = f"{SCREEN[0]}x{SCREEN[1]}"
PROBE = "4x4"  # the switcher's own picture, for the views it draws ahead
CORNER = (40, 40)  # a wallpaper pixel nothing is drawn over
OPENINGS = 3  # the switcher opens three times in the scenes
WINDOWS = 2
SHOWN = 3  # the wallpaper and the two windows' last pictures, kept for the next opening
CAPTURE_COLOURS = 1000  # the window pictures show many of the capture's colours


def kept(log: str) -> list[tuple[str, str]]:
    """(size, where) for every picture the process kept, in order."""
    return [(f"{w}x{h}", where) for w, h, where in KEPT.findall(log)]


def test_the_pictures_are_kept_on_the_gpu_and_look_the_same(tmp_path: Path) -> None:
    pictures, log = capture(tmp_path, {"NEODESK_TRACE": "1"})
    report = {}
    for name, golden in goldens().items():
        save(pictures[name], tmp_path / "native" / f"{name}.png")
        report[name] = compare(golden, pictures[name], 0)
    assert {name: diff for name, diff in report.items() if diff.pixels} == {}, f"pictures in {tmp_path / 'native'}"
    where = kept(log)
    assert (WALLPAPER, "Gpu") in where, f"the wallpaper is on the GPU: {where}"
    windows = [w for size, w in where if size not in {WALLPAPER, PROBE}]
    assert len(windows) >= WINDOWS * OPENINGS, f"each opening's window pictures: {where}"
    assert set(windows) == {"Gpu"}, f"every window picture is on the GPU: {where}"
    released = log.count("picture released")
    assert released == len(where) - SHOWN, f"every other texture was let go and deleted ({released} of {len(where)})"
    warnings = [line for line in log.splitlines() if re.search(r"(Gdk|Gsk|Gtk)-(WARNING|CRITICAL)", line)]
    assert warnings == [], "GTK took the textures without complaint"


def test_without_gl_the_pictures_stay_in_memory_and_show(tmp_path: Path) -> None:
    pictures, log = capture(tmp_path, {"NEODESK_TRACE": "1", "GSK_RENDERER": "cairo"})
    where = kept(log)
    assert where, "pictures were kept"
    assert {w for _size, w in where} == {'Memory("the window is not drawn with GL")'}, where
    x, y = CORNER
    at = (y * SCREEN[0] + x) * 3
    expected = pattern(*SCREEN, 0)
    assert pictures["pictures-wallpaper"].pixels[at : at + 3] == expected[at : at + 3], "the wallpaper shows"
    grid, again = pictures["pictures-switcher-grid"], pictures["pictures-switcher-again"]
    capture_pixels = set(zip(*[iter(pattern(*CAPTURE, 1))] * 3, strict=False))
    shown = {tuple(grid.pixels[i : i + 3]) for i in range(0, len(grid.pixels), 3)}
    assert len(shown & capture_pixels) > CAPTURE_COLOURS, "the window pictures show"
    assert again.pixels == grid.pixels, "the kept pictures show again when it opens again"
