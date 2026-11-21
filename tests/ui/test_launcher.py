"""AC-LAUNCH-1/4/6 in the real launcher window."""

import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.harness import headless_sway
from tests.ui.test_dock import run
from tests.ui.test_uikit import accessible_tree, unreachable

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
APPS = HERE.parent / "fixtures" / "applications"


def test_launcher_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    data = tmp_path / "data"
    (data / "applications").mkdir(parents=True)
    for desktop in APPS.iterdir():
        (data / "applications" / desktop.name).write_bytes(desktop.read_bytes())
    with headless_sway(tmp_path) as session:
        env = session.env | {
            "HOME": str(xdg_env.home),
            "XDG_DATA_DIRS": str(data),
            "XDG_DATA_HOME": str(data),
            "PYTHONPATH": f"{HERE.parents[1] / 'src'}:{HERE.parents[1]}",  # the script imports tests.ui
        }
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "launcher_behaviour.py")],
            env=env,
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )
    assert proc.returncode == 0, proc.stderr[-3000:]
    assert proc.stdout.splitlines() == [
        "open: True",
        "suggestions asked once for the last text: True",
        "top hit is the app: True",
        "suggestion shown: True",
        "down selects the second row: True",
        "enter opens the selection: True closed: True",
        "ctrl+enter reveals: True",
        "esc clears first: True",
        "esc again closes: True",
        "toggle twice closes: True",
        "default opener uses the desktop: True",
        "usage recorded except searches and copies: True",
    ]


def test_the_launcher_is_named_and_reachable_by_keyboard(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-A11Y-1: the search field and every result row have a name and take keyboard focus."""
    root = Path(__file__).resolve().parents[2]
    extra = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    nodes = accessible_tree(HERE / "launcher_a11y.py", tmp_path, extra=extra)
    assert [n for n in nodes if n["interactive"] and n["showing"]], "nothing interactive was found"
    assert unreachable(nodes) == []


def test_the_launcher_opens_before_the_browsers_history_is_read(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}
    assert run("launcher_history.py", tmp_path, env) == [
        "it opens without waiting for the history: True",
        "the history's sites then join the results: True",
        "a launcher closed meanwhile keeps none of it: True",
    ]
