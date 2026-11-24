"""AC-SHELL-1 and AC-A11Y-1 for Settings; the wallpaper surface draws what it is told."""

import shutil
import subprocess
import sys
import time
from pathlib import Path

import cairo
import gi
import pytest

gi.require_version("GdkPixbuf", "2.0")

from neodesk import paths  # noqa: E402
from tests.ui.harness import headless_sway  # noqa: E402
from tests.ui.test_dock import app_env, run  # noqa: E402
from tests.ui.test_harness import _pixel  # noqa: E402
from tests.ui.test_uikit import accessible_tree  # noqa: E402

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
ROOT = HERE.parents[1]
# The helper scripts import tests.ui.*; the package must come from this checkout's src, not an installed copy.
PYTHONPATH = f"{ROOT / 'src'}:{ROOT}"
PAGES = (
    "appearance",
    "dock",
    "network",
    "bluetooth",
    "sound",
    "display",
    "power",
    "lock",
    "notifications",
    "keyboard",
    "datetime",
    "installed-apps",
    "default-apps",
    "wallpaper",
    "privacy",
    "about",
)


def test_settings_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    assert run("settings_behaviour.py", tmp_path, app_env(tmp_path, xdg_env) | {"PYTHONPATH": PYTHONPATH}) == [
        "opens on the requested page: True",
        "a switch changes the real setting: True",
        "advanced settings are behind an expander: True",
        "an invalid value is explained and not saved: True",
        "a refresh keeps a field being typed in: True",
        "the sidebar stands apart from the page: True",
        "every page fits one fixed sheet: True",
        "the sidebar switches pages: True",
        "a slider changes the real setting: True",
        "pages re-read values changed elsewhere: True",
        "the password field stays hidden until needed: True",
        "Connect on a secured network asks for its password: True",
        "a refused password is explained: True",
        "the password connects: True",
        "a nearby device can be paired: True",
        "a screen dragged onto the other snaps beside it: True",
        "the input level meter runs only while shown: True",
        "a slider shows its track: True",
        "a dropdown's menu does not close Settings: True",
        "an unknown page is refused and opens nothing: True",
        "a control that could not be read still takes a change: True",
        "a row shown only for some screens hides, unread, and comes back: True",
    ]


@pytest.mark.parametrize("page", PAGES)
def test_every_settings_control_is_named(
    page: str, xdg_env: paths.XdgDirs, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    for key, value in app_env(tmp_path, xdg_env).items():
        monkeypatch.setenv(key, value)
    monkeypatch.setenv("PYTHONPATH", PYTHONPATH)
    nodes = accessible_tree(HERE / "settings_a11y.py", tmp_path, [page])
    interactive = [n for n in nodes if n["interactive"] and n["showing"]]
    assert interactive, "the page has controls"
    assert [n for n in interactive if not n["name"]] == []


def test_wallpaper_image_is_drawn_once_off_the_main_loop(tmp_path: Path) -> None:
    image = tmp_path / "wall.png"
    picture = cairo.ImageSurface(cairo.FORMAT_RGB24, 64, 40)  # written by cairo: GdkPixbuf leaves a glycin process
    context = cairo.Context(picture)
    context.set_source_rgb(0x10 / 255, 0xC0 / 255, 0x40 / 255)
    context.paint()
    picture.write_to_png(str(image))
    grim = shutil.which("grim")
    assert grim
    with headless_sway(tmp_path) as session:
        proc = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "wallpaper_image.py"), str(image)],
            env=session.env,
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            assert proc.stdout.readline().strip() == "drawn, decoded 1 time(s), on the main thread: False"
            shot = subprocess.run([grim, "-t", "ppm", "-"], env=session.env, capture_output=True, check=True).stdout  # noqa: S603
        finally:
            proc.terminate()
            proc.wait(timeout=10)
    assert _pixel(shot, 640, 400) == (0x10, 0xC0, 0x40)


def test_wallpaper_colour_is_drawn(tmp_path: Path) -> None:
    grim = shutil.which("grim")
    assert grim
    with headless_sway(tmp_path) as session:
        proc = subprocess.Popen(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "wallpaper_show.py")],
            env=session.env,
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            assert proc.stdout is not None
            assert proc.stdout.readline().strip() == "mapped"
            time.sleep(0.4)
            shot = subprocess.run([grim, "-t", "ppm", "-"], env=session.env, capture_output=True, check=True).stdout  # noqa: S603
        finally:
            proc.terminate()
            proc.wait(timeout=10)
    assert _pixel(shot, 640, 400) == (0x20, 0x50, 0xA0)
    assert _pixel(shot, 3, 3) == (0x20, 0x50, 0xA0)
