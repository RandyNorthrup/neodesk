# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The desktop process's looks, captured scene by scene on the test compositor.

The same scenes run against the Python warm host (the reference) and the native desktop process, through the same
requests and input in the same harness at the same scale: the reference's pictures are the goldens
(tests/golden/shell/*.png, written by ``python -m tests.ui.shell_goldens``) and the native rendering must match them
(tests/ui/test_shell_goldens.py). Animations are off, so the orb is a still image and every picture is exact.
"""

import sys
import tempfile
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("GdkPixbuf", "2.0")

from tests.images import load_png, save_png  # noqa: E402 - after gi.require_version, as the imports above
from tests.ui.harness import Session  # noqa: E402
from tests.ui.shell_driver import BINARY, SCREEN, Screen, Shell, extents, name_of, running, wait_for  # noqa: E402

GOLDEN = Path(__file__).parents[1] / "golden" / "shell"
PROMPT = GOLDEN / "prompt-vpn.png"
PROMPT_DEMO = BINARY.parent / "examples" / "prompt_demo"  # the native prompt asked a question
CONFIG = """[appearance]
animations = "off"
themed_surfaces = []

[search]
web_suggestions = false
browser_history = false

[dock]
pinned = ["test-browser.desktop", "test-calculator.desktop"]

[wallpaper]
mode = "colour"
"""
SETTLE_S = 0.3
PARK = (1, 1)  # the pointer waits in a corner, hovering over nothing
# NeoDesk's GTK shows the keyboard's focus as long as the keyboard is used (packaging/gtk4). The distribution's GTK,
# which the tests run on, hides it after 3 seconds unless told not to: a picture would depend on how soon it was taken.
GTK_SETTINGS = "[Settings]\ngtk-keyboard-focus-visible-timeout=0\n"


@dataclass(frozen=True)
class Scene:
    """A named step whose result is photographed."""

    name: str
    act: Callable[[Shell], None]


def settled(shell: Shell) -> Screen:
    """The screen once two pictures in a row are the same.

    Only a scene that has started changing settles: each scene first waits for what it shows to be there.
    """
    previous = shell.screen()
    for _ in range(20):
        time.sleep(SETTLE_S)
        current = shell.screen()
        if current.pixels == previous.pixels:
            return current
        previous = current
    return previous


def _launcher(shell: Shell, query: str, shows: str) -> None:
    """Close the launcher if it is open, open it with ``query`` and wait until ``shows`` is on it."""
    if shell.showing("Search"):
        shell.request("launcher", query="")
        wait_for(lambda: not shell.showing("Search"))
    shell.request("launcher", query=query)
    wait_for(lambda: bool(shell.showing(shows)))


def _open_apps(shell: Shell) -> None:
    shell.request("all-apps")
    wait_for(lambda: bool(shell.showing("Search all applications")))


def _flip(shell: Shell, star: str, then: str) -> None:
    """Turn the card with its star (a button acts a moment after it is clicked) and wait for the other side."""
    shell.act(star, "button")
    wait_for(lambda: bool(shell.showing(then)))


def _close_menu(shell: Shell) -> None:
    shell.key("Escape")
    wait_for(lambda: not shell.showing("Open", "button"))


def _right_click(shell: Shell, name: str) -> None:
    node = next(n for n in shell.tree() if name_of(n) == name and n["role"] == "button" and n["showing"])
    x, y, w, h = extents(node)
    shell.click(x + w / 2, y + h / 2, "right")
    wait_for(lambda: bool(shell.showing("Open", "button")))
    shell.pointer(*PARK)


def _dock_open(shell: Shell) -> None:
    shell.request("dock", action="toggle")
    wait_for(lambda: bool(shell.showing("All applications", "button")))


def _launcher_empty(shell: Shell) -> None:
    shell.request("dock", action="toggle")
    wait_for(lambda: not shell.showing("All applications", "button"))
    _launcher(shell, "", "Search")


def _launcher_results(shell: Shell) -> None:
    _launcher(shell, "calc", "TOP HIT")


def _all_apps(shell: Shell) -> None:
    shell.request("launcher", query="")
    _open_apps(shell)


def _all_apps_search(shell: Shell) -> None:
    shell.type("brow")
    wait_for(lambda: not shell.showing("Calculator", "button"))  # filtered out


def _all_apps_menu(shell: Shell) -> None:
    shell.key(*["BackSpace"] * 4)
    _right_click(shell, "Test Browser")


def _all_apps_favorites(shell: Shell) -> None:
    _close_menu(shell)
    _flip(shell, "Show favorites", "Search favorites")


def _all_apps_slate(shell: Shell) -> None:
    _flip(shell, "Show all applications", "Search all applications")
    shell.request("all-apps")
    wait_for(lambda: not shell.showing("Search all applications"))
    shell.request("theme", theme="slate")
    _open_apps(shell)


SCENES = [
    Scene("dock-rest", lambda _shell: None),
    Scene("dock-open", _dock_open),
    Scene("launcher-empty", _launcher_empty),
    Scene("launcher-results", _launcher_results),
    Scene("all-apps", _all_apps),
    Scene("all-apps-search", _all_apps_search),
    Scene("all-apps-menu", _all_apps_menu),
    Scene("all-apps-favorites", _all_apps_favorites),
    Scene("all-apps-slate", _all_apps_slate),
]


def capture(tmp_path: Path, command: list[str] | None) -> dict[str, Screen]:
    """Every scene's picture, from ``command`` (the reference) or the native desktop process."""
    pictures: dict[str, Screen] = {}

    def keep_the_focus(_session: Session) -> None:
        folder = tmp_path / "home" / ".config" / "gtk-4.0"
        folder.mkdir(parents=True)
        (folder / "settings.ini").write_text(GTK_SETTINGS, encoding="utf-8")

    backend = {"GSETTINGS_BACKEND": "memory"}
    with running(tmp_path, CONFIG, command=command, extra_env=backend, prepare=keep_the_focus) as shell:
        shell.pointer(*PARK)
        wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
        for scene in SCENES:
            scene.act(shell)
            pictures[scene.name] = settled(shell)
    return pictures


def capture_prompt(tmp_path: Path, command: list[str], ready_line: str) -> Screen:
    """The screen with the VPN prompt that ``command`` shows once it prints ``ready_line``."""
    with running(tmp_path, command=command, ready_line=ready_line) as shell:
        wait_for(lambda: bool(shell.showing("Connect", "button")))
        return settled(shell)


def save(screen: Screen, path: Path) -> None:
    """``screen`` as a PNG file."""
    save_png(screen.width, screen.height, screen.pixels, path)


def load(path: Path) -> Screen:
    """A PNG file as a screen."""
    pixbuf = load_png(path)
    assert pixbuf is not None, f"{path} is a picture"
    width, height, stride, channels = (
        pixbuf.get_width(),
        pixbuf.get_height(),
        pixbuf.get_rowstride(),
        pixbuf.get_n_channels(),
    )
    raw = pixbuf.get_pixels()
    rows = bytearray()
    for y in range(height):
        row = raw[y * stride : y * stride + width * channels]
        if channels == 3:
            rows += row
        else:
            rows += bytes(b for i, b in enumerate(row) if i % channels < 3)
    return Screen(width, height, bytes(rows))


@dataclass(frozen=True)
class Difference:
    """How far two pictures are apart."""

    pixels: int  # pixels differing by more than the tolerance
    worst: int  # the largest difference of one channel
    box: tuple[int, int, int, int] | None  # where they differ by more than the tolerance


def compare(
    a: Screen, b: Screen, tolerance: int, region: tuple[int, int, int, int] | None = None, region_tolerance: int = 0
) -> Difference:
    """The pixels of ``a`` and ``b`` that differ by more than ``tolerance`` on any channel.

    In ``region`` they may differ by ``region_tolerance``.
    """
    assert (a.width, a.height) == (b.width, b.height), "the same screen size"
    worst, count = 0, 0
    xs, ys = [], []
    for i in range(0, len(a.pixels), 3):
        delta = max(abs(a.pixels[i + k] - b.pixels[i + k]) for k in range(3))
        worst = max(worst, delta)
        x, y = (i // 3) % a.width, (i // 3) // a.width
        inside = region is not None and 0 <= x - region[0] < region[2] and 0 <= y - region[1] < region[3]
        if delta > (region_tolerance if inside else tolerance):
            count += 1
            xs.append(x)
            ys.append(y)
    box = (min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1) if xs else None
    return Difference(count, worst, box)


def main() -> int:
    """Write the goldens from the native desktop process."""
    with tempfile.TemporaryDirectory() as scratch:
        for name, screen in capture(Path(scratch), None).items():
            assert (screen.width, screen.height) == SCREEN
            save(screen, GOLDEN / f"{name}.png")
        (Path(scratch) / "prompt").mkdir()
        save(capture_prompt(Path(scratch) / "prompt", [str(PROMPT_DEMO), "show"], "ready"), PROMPT)
    return 0


if __name__ == "__main__":
    sys.exit(main())
