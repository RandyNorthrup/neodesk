"""AC-LAUNCH-1/4/6 in the real launcher window."""

import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.harness import headless_sway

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
