# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The screenshot feature's looks, photographed: the selection overlay, the toolbar and the thumbnail.

Each in every theme at scale 1 and 2.

There is no reference to match (the feature is new, docs/native/screenshots.md): these pictures, once looked at and
approved, are the goldens (``tests/golden/screenshot``), and tests/ui/test_shell_screenshot_goldens.py requires the
native process to keep drawing them. ``python -m tests.ui.screenshot_goldens`` writes them again.
"""

import sys
import tempfile
import time
from pathlib import Path

from tests.images import save_png
from tests.neodesk import ipc
from tests.ui.harness import Session
from tests.ui.shell_driver import Screen, Shell, extents, running, wait_for
from tests.ui.shell_goldens import load, save, settled

GOLDEN = Path(__file__).parents[1] / "golden" / "screenshot"
THEMES = ("rose-gold", "slate", "powder-blue", "forest-green", "sand")
SCALES = (1, 2)
SCENES = ("overlay", "toolbar", "thumbnail")
W, H = 1280, 800
SWAYMSG = "/usr/bin/swaymsg"
SELECTION = ((200, 150), (520, 350))  # the overlay scene's drag, logical pixels
OVERLAY_BOX = (150, 100, 470, 320)  # around it: the dimmed screen, the outline, the handles, the size and the buttons
MARGIN = 12  # around the toolbar and the thumbnail (their rims and shadows)
THUMBNAIL_MARGIN = 24
WAIT_S = 30.0


def backdrop(width: int, height: int, path: Path) -> None:
    """A smooth picture with something in it (the glass shows it blurred): two gradients and a pale disc."""
    rgb = bytearray()
    cx, cy, radius = width * 0.62, height * 0.38, min(width, height) * 0.22
    for y in range(height):
        for x in range(width):
            inside = (x - cx) ** 2 + (y - cy) ** 2 < radius**2
            if inside:
                rgb += bytes((236, 224, 200))
            else:
                rgb += bytes((40 + 150 * x // width, 70 + 90 * y // height, 160 - 100 * x // width))
    save_png(width, height, bytes(rgb), path)


def _config(theme: str, wallpaper: Path) -> str:
    return (
        f'[appearance]\ntheme = "{theme}"\nanimations = "off"\nthemed_surfaces = []\n'
        f'[wallpaper]\nmode = "image"\nimage = "{wallpaper}"\nfit = "fill"\n'
    )


def _scale_two(session: Session) -> None:
    sock = next(session.runtime_dir.glob("sway-ipc.*.sock"))
    command = [SWAYMSG, "-s", str(sock), "output", "HEADLESS-1", "mode", f"{2 * W}x{2 * H}", "scale", "2"]
    import subprocess  # noqa: PLC0415 - only the scale-2 scenes run it

    subprocess.run(command, env=session.env, check=True, capture_output=True)  # noqa: S603


def cut(screen: Screen, box: tuple[int, int, int, int], scale: int) -> Screen:
    """The part of ``screen`` in ``box`` (logical pixels) at ``scale``."""
    x0, y0, w, h = (v * scale for v in box)
    rows = bytearray()
    for y in range(y0, y0 + h):
        start = (y * screen.width + x0) * 3
        rows += screen.pixels[start : start + w * 3]
    return Screen(w, h, bytes(rows))


def _status(shell: Shell) -> dict[str, ipc.JsonValue]:
    answer = shell.request("screenshot", action="status")
    assert isinstance(answer, dict)
    return answer


def _drag(shell: Shell, start: tuple[int, int], end: tuple[int, int]) -> None:
    shell.pointer(*start)
    shell._input("press left")
    shell.pointer(*end)
    shell._input("release left")


def photograph(tmp_path: Path, theme: str, scale: int) -> dict[str, Screen]:
    """The three scenes in ``theme`` at ``scale``."""
    wallpaper = tmp_path / "backdrop.png"
    backdrop(W * scale, H * scale, wallpaper)
    prepare = _scale_two if scale == 2 else None
    pictures: dict[str, Screen] = {}
    with running(tmp_path, _config(theme, wallpaper), prepare=prepare) as shell:
        time.sleep(2)
        shell.neodesk("screenshot", "selection")
        assert wait_for(lambda: _status(shell)["shown"], WAIT_S)
        _drag(shell, *SELECTION)
        shell.pointer(1, 1)  # the pointer waits in a corner
        assert wait_for(lambda: bool(shell.showing("Capture")), WAIT_S)
        pictures["overlay"] = cut(settled(shell), OVERLAY_BOX, scale)
        shell.key("Escape")
        assert wait_for(lambda: not _status(shell)["open"], WAIT_S)
        shell.neodesk("screenshot", "toolbar")
        assert wait_for(lambda: _status(shell)["shown"], WAIT_S)
        assert wait_for(lambda: bool(shell.showing("Screenshot toolbar")), WAIT_S)
        x, y, w, h = extents(shell.showing("Screenshot toolbar")[0])
        pictures["toolbar"] = cut(settled(shell), (x - MARGIN, y - MARGIN, w + 2 * MARGIN, h + 2 * MARGIN), scale)
        shell.key("Escape")
        assert wait_for(lambda: not _status(shell)["open"], WAIT_S)
        shell.neodesk("screenshot", "screen")
        assert wait_for(lambda: _status(shell)["thumbnail"] is not None, WAIT_S)
        name = Path(str(_status(shell)["thumbnail"])).name
        assert wait_for(lambda: bool(shell.showing(f"{name}: open")), WAIT_S)
        _, _, w, h = extents(shell.showing(f"{name}: open")[0])
        left, top = W - THUMBNAIL_MARGIN - w, H - THUMBNAIL_MARGIN - h
        pictures["thumbnail"] = cut(
            settled(shell), (left - MARGIN, top - MARGIN, w + 2 * MARGIN, h + 2 * MARGIN), scale
        )
    return pictures


def golden_path(scene: str, theme: str, scale: int) -> Path:
    return GOLDEN / f"{scene}-{theme}-{scale}x.png"


def main() -> int:
    """Photograph every scene and write it as the golden."""
    for theme in THEMES:
        for scale in SCALES:
            with tempfile.TemporaryDirectory(prefix="nd-goldens-") as folder:
                for scene, picture in photograph(Path(folder), theme, scale).items():
                    save(picture, golden_path(scene, theme, scale))
    return 0


__all__ = ["GOLDEN", "SCALES", "SCENES", "THEMES", "golden_path", "load", "photograph"]

if __name__ == "__main__":
    sys.exit(main())
