# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The desktop process's pictures, captured on the test compositor: an image wallpaper and the switcher's windows.

The wallpaper and the window captures are patterns with detail in every pixel (gradients crossed with a fine
lattice), so a picture drawn from another copy, in another format or through another filter, shows. The goldens
(tests/golden/shell/pictures-*.png, written by ``python -m tests.ui.shell_pictures``) were taken from the native
process while it kept its pictures as memory textures, which GTK's renderer uploaded itself; the process must draw
the same pixels from the copies it keeps on the GPU (tests/ui/test_shell_pictures.py).
"""

import json
import sys
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from tests.images import save_png
from tests.ui.fake_hyprland import SIGNATURE, FakeHyprland
from tests.ui.shell_driver import SCREEN, Screen, Shell, running, wait_for
from tests.ui.shell_goldens import GOLDEN, load, save, settled

CONFIG = """[appearance]
animations = "off"
themed_surfaces = []

[search]
web_suggestions = false
browser_history = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]
"""
CAPTURE = (1280, 800)  # each window's capture, as grim gives it (the switcher scales it for its views)
WINDOWS = [  # (address, stable id, class, title, workspace), most recently focused first
    ("0x10", "id-browser", "test-browser", "Example page", "1"),
    ("0x20", "id-calc", "test-calculator", "Calculator", "2"),
]
MONITOR = {
    "name": "HEADLESS-1", "description": "", "width": SCREEN[0], "height": SCREEN[1], "refreshRate": 60.0,
    "x": 0, "y": 0, "scale": 1.0, "transform": 0, "focused": True, "disabled": False, "availableModes": [],
}  # fmt: skip
GRIM = "#!/bin/sh\nexec cat {picture}\n"
SCENES = ("pictures-wallpaper", "pictures-switcher-grid", "pictures-switcher-gallery", "pictures-switcher-again")


def pattern(width: int, height: int, seed: int) -> bytes:
    """RGB pixels with detail everywhere: two gradients and a one-pixel lattice."""
    rows = bytearray()
    for y in range(height):
        for x in range(width):
            lattice = 60 if (x + seed) % 2 == y % 2 else 0
            rows += bytes(((x * 255 // width + lattice) % 256, (y * 255 // height + seed * 40) % 256, (x ^ y) & 255))
    return bytes(rows)


def _clients() -> bytes:
    return json.dumps(
        [
            {
                "address": address, "stableId": stable_id, "class": cls, "initialClass": cls, "title": title,
                "workspace": {"id": index + 1, "name": workspace}, "mapped": True, "focusHistoryID": index,
            }
            for index, (address, stable_id, cls, title, workspace) in enumerate(WINDOWS)
        ]
    ).encode()  # fmt: skip


def _answer(request: str) -> bytes:
    if request == "j/clients":
        return _clients()
    if request == "j/monitors all":
        return json.dumps([MONITOR]).encode()
    return b"[]" if request.startswith("j/") else b"ok"


@contextmanager
def pictured(tmp_path: Path, extra_env: dict[str, str] | None = None) -> Iterator[Shell]:
    """The desktop process with the pattern wallpaper, two windows and grim giving the pattern capture."""
    tmp_path.mkdir(parents=True, exist_ok=True)
    wallpaper = tmp_path / "wallpaper.png"
    save_png(*SCREEN, pattern(*SCREEN, 0), wallpaper)
    capture = tmp_path / "capture.ppm"
    capture.write_bytes(b"P6\n%d %d\n255\n" % CAPTURE + pattern(*CAPTURE, 1))
    config = f'{CONFIG}\n[wallpaper]\nmode = "image"\nimage = "{wallpaper}"\n'
    env = (extra_env or {}) | {
        "HYPRLAND_INSTANCE_SIGNATURE": SIGNATURE,
        "NEODESK_TEST_CAPTURE_PPM": str(capture),
    }
    grim = GRIM.format(picture=capture)
    with running(tmp_path, config, extra_env=env, programs={"grim": grim}) as shell:
        hyprland = FakeHyprland(shell.session.runtime_dir, _answer)
        try:
            yield shell
        finally:
            hyprland.close()


def switcher(shell: Shell, view: str) -> None:
    """Open the switcher in ``view`` and wait for it to show."""
    assert shell.request("switcher", view=view) == {"open": True}
    assert wait_for(lambda: bool(shell.showing("Test Browser, Example page"))), "it opens"


def close_switcher(shell: Shell) -> None:
    shell.key("Escape")
    assert wait_for(lambda: not shell.showing("Test Browser, Example page")), "it closes"


def capture(tmp_path: Path, extra_env: dict[str, str] | None = None) -> tuple[dict[str, Screen], str]:
    """Every scene's picture (the wallpaper, the switcher's grid and gallery, the grid opened again) and the log."""
    pictures: dict[str, Screen] = {}
    with pictured(tmp_path, extra_env) as shell:
        pictures["pictures-wallpaper"] = settled(shell)
        switcher(shell, "grid")
        pictures["pictures-switcher-grid"] = settled(shell)
        close_switcher(shell)
        switcher(shell, "gallery")
        pictures["pictures-switcher-gallery"] = settled(shell)
        close_switcher(shell)
        switcher(shell, "grid")  # the kept pictures show at once, the new ones replace them
        pictures["pictures-switcher-again"] = settled(shell)
        close_switcher(shell)
        log = shell.output()
    return pictures, log


def goldens() -> dict[str, Screen]:
    return {name: load(GOLDEN / f"{name}.png") for name in SCENES}


def main() -> int:
    """Write the goldens from the native process as it is built now."""
    with tempfile.TemporaryDirectory() as scratch:
        for name, screen in capture(Path(scratch))[0].items():
            assert (screen.width, screen.height) == SCREEN
            save(screen, GOLDEN / f"{name}.png")
    return 0


if __name__ == "__main__":
    sys.exit(main())
