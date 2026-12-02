"""The window switcher in a real compositor: windows, thumbnails, keys, views, choosing, closing and previews."""

import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.harness import headless_sway

pytestmark = pytest.mark.ui

HERE = Path(__file__).parent
APPS = HERE.parent / "fixtures" / "applications"
# Not shown in menus, and matched on its StartupWMClass: the switcher still names the window after it.
NOTES = "[Desktop Entry]\nType=Application\nName=Notes\nExec=/usr/bin/true\nNoDisplay=true\nStartupWMClass=NotesApp\n"


def test_switcher_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    data = tmp_path / "data"
    (data / "applications").mkdir(parents=True)
    for desktop in APPS.iterdir():
        (data / "applications" / desktop.name).write_bytes(desktop.read_bytes())
    (data / "applications" / "org.example.notes.desktop").write_text(NOTES, encoding="utf-8")
    wtype = shutil.which("wtype")
    assert wtype is not None, "wtype is needed: the headless Sway has no keyboard of its own"
    with headless_sway(tmp_path) as session:
        # Sway runs without input devices; a virtual keyboard that stays (wtype sleeping before its one key) lets the
        # switcher take the keyboard as it does on the desktop. It never types: it is stopped first.
        keyboard = subprocess.Popen([wtype, "-s", "600000", "-k", "Shift_L"], env=session.env)  # noqa: S603
        env = session.env | {
            "HOME": str(xdg_env.home),
            "XDG_DATA_DIRS": f"{data}:/usr/share",  # /usr/share: GTK's schemas and icons
            "XDG_DATA_HOME": str(data),
            "PYTHONPATH": f"{HERE.parents[1] / 'src'}:{HERE.parents[1]}",  # the script imports tests.ui
        }
        proc = subprocess.run(  # noqa: S603 - our interpreter and our own script
            [sys.executable, str(HERE / "switcher_behaviour.py")],
            env=env,
            capture_output=True,
            text=True,
            timeout=90,
            check=False,
        )
        keyboard.kill()
        keyboard.wait()
    assert proc.returncode == 0, proc.stderr[-3000:]
    assert proc.stdout.splitlines() == [
        "opens: True",
        "every open window, most recent first: True",
        "named after their apps: True",
        "the previous window starts selected: True",
        "grid the first time: True",
        "workspace badges: True",
        "it takes the keyboard: True",
        "the search box shows its caret at once: True",
        "thumbnails fill in from worker threads: True",
        "captured once per window with an id: True",
        "no id or a failed capture keeps the icon: True",
        "a click on a window is not on the background: True",
        "a click beside the windows closes: True",
        "the search box is not the background: True",
        "right moves along: True",
        "tab moves and wraps: True",
        "shift+tab moves back: True",
        "ctrl+2 shows the list and remembers it: True",
        "the selection stays: True",
        "ctrl+3 shows the gallery: True",
        "its preview follows the selection: True",
        "typing filters: True",
        "enter closes and focuses the window: True",
        "opening again remembers the view: True",
        "with the filter cleared: True",
        "esc closes without switching: True",
        "the key again closes: True",
        "the Mission Control key inside closes it: True",
        "a preview opens: True",
        "a preview does not change the remembered view: True",
        "a preview closes by itself: True",
        "a compositor failure is shown, not an empty list: True",
    ]
