"""AC-DOCK-1/3/4/5 and AC-DOCKSET-2 (arc spacing, magnification) in the real dock, AC-A11Y-1 for its controls."""

import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.harness import headless_sway
from tests.ui.test_uikit import accessible_tree

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
APPS = HERE.parent / "fixtures" / "applications"

SCENARIO_TIMEOUT_S = 120  # a scenario takes up to ~45 s; the gate may run beside other heavy work


def app_env(tmp_path: Path, xdg_env: paths.XdgDirs) -> dict[str, str]:
    data = tmp_path / "data"
    (data / "applications").mkdir(parents=True)
    for desktop in APPS.iterdir():
        (data / "applications" / desktop.name).write_bytes(desktop.read_bytes())
    # Only the fixture apps are visible; GSettings schemas still come from the system (the a11y bus needs them).
    return {
        "HOME": str(xdg_env.home),
        "XDG_DATA_DIRS": str(data),
        "XDG_DATA_HOME": str(data),
        "GSETTINGS_SCHEMA_DIR": "/usr/share/glib-2.0/schemas",
    }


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


def test_dock_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    assert run("dock_behaviour.py", tmp_path, app_env(tmp_path, xdg_env)) == [
        "tiles hidden at rest: True",
        "the orb does not jump when the pointer comes near: True",
        "orb brightens as the pointer approaches: True",
        "orb rests when the pointer leaves: True",
        "open shows every tile: True",
        "esc closes the dock at once: True",
        "reduced motion opens instantly: True",
        "a tile launches its app and closes: True",
        "enter on a tile launches its app: True",
        "with reduced motion it closes at once: True",
        "the apex tile opens All applications: True",
        "the dock is gone the moment All applications opens: True",
        "wake makes the orb fully visible: True",
        "re-pinning rebuilds the tiles: True",
        "opening shows the click catcher: True",
        "a click away from the dock closes it: True",
        "the resting orb uses a timer, not the frame clock: True",
        "the awake orb follows the frame clock: True",
        "reduced motion stops the orb: True",
        "at magnification 1 no tile grows under the pointer: True",
        "arc spacing scales the gap between tiles: True",
        "the tile under the pointer grows by the magnification, and less farther along: True",
        "growing tiles keep their centres: True",
        "the grown tile takes clicks on all of it: True",
        "icons are rendered for the grown tile, so they stay sharp: True",
        "tiles shrink back when the pointer leaves them: True",
        "reduced motion turns magnification off: True",
        "the tile under the pointer is drawn over its neighbours: True",
        "another icon theme renders the icons again: True",
        "the orb keeps its place when the settings change: True",
        "the dock moves to the monitor its settings name: True",
        "a monitor that is not connected leaves the choice to the compositor: True",
        "a pinned app that is not installed has no tile: True",
        "installing it adds its tile: True",
        "tiles never change under the pointer: True",
        "removing it takes its tile away, once the dock closes: True",
    ]


def test_dock_controls_are_named(xdg_env: paths.XdgDirs, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for key, value in app_env(tmp_path, xdg_env).items():
        monkeypatch.setenv(key, value)
    nodes = accessible_tree(HERE / "dock_a11y.py", tmp_path)
    buttons = [n for n in nodes if n["interactive"]]
    assert {n["name"] for n in buttons} >= {"NeoDesk dock", "All applications", "Test Browser", "Calculator"}
    assert all(n["name"] for n in buttons)
