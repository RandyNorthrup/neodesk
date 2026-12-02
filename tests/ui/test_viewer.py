"""The image viewer: opens a picture, steps through its folder, zooms and fits, turns, closes (in a real compositor)."""

import json
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from neodesk.viewer import app
from tests import sandbox
from tests.ui.harness import headless_sway

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
ROOT = Path(__file__).parents[2]
SCENARIO_TIMEOUT_S = 120
PROBE_TIMEOUT_S = 60
# The scenario starts `python -m neodesk view`: the package must come from this checkout's src.
PYTHONPATH = f"{ROOT / 'src'}:{ROOT}"


def run(script: str, tmp_path: Path, extra: dict[str, str]) -> list[str]:
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / script)],
            env=session.env | extra,
            capture_output=True,
            text=True,
            timeout=SCENARIO_TIMEOUT_S,
            check=False,
        )
    assert proc.returncode == 0, proc.stderr[-3000:]
    return proc.stdout.splitlines()


def accessible_tree(
    script: Path, tmp_path: Path, args: list[str] | None = None, extra: dict[str, str] | None = None
) -> list[dict[str, object]]:
    dbus = shutil.which("dbus-run-session")
    assert dbus, "dbus-run-session (dbus) is needed for the accessibility bus"
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own probe script
            [
                dbus,
                f"--config-file={sandbox.bus_config()}",
                "--",
                sys.executable,
                str(HERE / "atspi_probe.py"),
                str(script),
                *(args or []),
            ],
            env=session.env | (extra or {}),
            capture_output=True,
            text=True,
            timeout=PROBE_TIMEOUT_S,
            check=False,
        )
    nodes = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]
    assert nodes, f"no accessibility tree: {proc.stderr[-2000:]}"
    assert "error" not in nodes[0], nodes[0]
    return nodes


def test_viewer_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    pictures = tmp_path / "pictures"
    pictures.mkdir()
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": PYTHONPATH, "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas"}
    assert run("viewer_behaviour.py", tmp_path, env | {"VIEWER_PICTURES": str(pictures)}) == [
        "opens the file it was given: True",
        "steps through the folder's images, in natural order: True",
        "shows its place and size: True",
        "decoded off the main thread: True",
        "at the first image only next is on: True",
        "opens fitted to the window: True",
        "+ zooms in one step: True",
        "a zoomed picture can be scrolled: True",
        "1 shows the actual size and 0 fits again: True",
        "F switches between actual size and fitted: True",
        "zooming out stops at 5 %: True",
        "Ctrl+wheel zooms: True",
        "the wheel pans a zoomed picture, it does not change images: True",
        "\N{RIGHTWARDS ARROW} shows the next image: True",
        "a small image is not enlarged past its actual size: True",
        "the wheel steps through a fitted folder: True",
        "a file that cannot be read says so: True",
        "its message wraps instead of widening the window: True",
        "End shows the last image, and next is off: True",
        "photos are shown the right way up: True",
        "R turns the view, not the file: True",
        "Shift+R turns it back: True",
        "Home goes back to the first image, and \N{LEFTWARDS ARROW} stays there: True",
        "R while the next picture loads turns that picture: True",
        "quick steps end on the last one asked for: True",
        "and are all decoded off the main thread: True",
        "a second neodesk view opens a window in the running viewer: True",
        "Ctrl+W closes that window only: True",
        "Esc leaves full screen first: True",
        "Esc closes the last window, and the viewer ends: True",
    ]


def test_every_viewer_control_is_named(xdg_env: paths.XdgDirs, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HOME", str(xdg_env.home))
    monkeypatch.setenv("PYTHONPATH", PYTHONPATH)
    nodes = accessible_tree(Path(__file__).with_name("viewer_a11y.py"), tmp_path)
    buttons = [n for n in nodes if n["interactive"] and n["showing"]]
    assert [n for n in buttons if not n["name"]] == []
    names = {n["name"] for n in buttons}
    assert {"Previous image (\N{LEFTWARDS ARROW})", "Next image (\N{RIGHTWARDS ARROW})", "Edit in GIMP"} <= names
    assert {"Zoom in (+)", "Zoom out (\N{MINUS SIGN})", "Fit / actual size (F)", "Full screen (F11)"} <= names
    assert any(n["name"] == "picture.png" for n in nodes), "the window is named after the picture"


def test_without_files_the_viewer_says_how_to_use_it_and_ends(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": PYTHONPATH, "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas"}
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(
            [sys.executable, "-m", "neodesk", "view"],
            env=session.env | env,
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
    assert proc.returncode == 0
    assert app.USAGE in proc.stderr
    assert proc.stdout == ""
