"""NeoDesk's bar in a real compositor: the owner's Waybar recreated, with its flyout commands and thumbnails."""

import shutil
import subprocess
import sys
import time
from pathlib import Path

import pytest

from neodesk import config, paths
from tests.ui.harness import headless_sway
from tests.ui.test_dock import run
from tests.ui.test_harness import _pixel

START_S = 15.0
BAR_LEFT_EDGE = (0xB7, 0x6E, 0x79)

pytestmark = pytest.mark.ui


def test_bar_behaviour(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    assert run("bar_behaviour.py", tmp_path, {"HOME": str(xdg_env.home)}) == [
        "the bar spans the output, 30 px tall: True",
        "the bar reserves its height: True",
        "the items say what Waybar said: True",
        "the active workspace is highlighted: True",
        "clicking the clock runs its command: True",
        "the command is told where the item is: True",
        "a right click runs the right-click command, an unset click nothing: True",
        "clicking a workspace button shows that workspace: True",
        "no preview before the hover wait: True",
        "moving on the button restarts the wait: True",
        "the preview shows after resting on the button: True",
        "the preview is the thumbnail at 320 px: True",
        "hovering refreshes the picture: True",
        "it hangs 4 px under the bar, slid to stay on screen: True",
        "leaving the button hides it: True",
        "the next button's preview shows at once while browsing: True",
        "a click hides the preview: True",
        "new workspaces get buttons: True",
        "an empty tray takes no room: True",
        "a tray item shows its icon: True",
        "at Waybar's 16 px: True",
        "a tooltip change keeps the icon as it is: True",
        "a passive item is hidden: True",
    ]


def test_bars_follow_monitors_and_sources(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}  # the script imports tests.unit
    assert run("bars_behaviour.py", tmp_path, env) == [
        "one bar per monitor: True",
        "the bar draws text as Waybar's GTK 3 did: True",
        "the workspaces come from Hyprland: True",
        "without Bluetooth or NetworkManager the items say so: True",
        "a workspace switch moves the highlight: True",
        "a registered tray item appears on the bar: True",
        "a right click opens the item's menu under it: True",
        "the app was told the menu is about to show: True",
        "choosing a menu entry tells the app: True",
        "the items refresh when their sources change: True",
        "a new monitor gets its own bar, named for its output: True",
        "an unplugged monitor's bar goes: True",
    ]


def test_neodesk_bar_runs_on_its_own(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """``neodesk bar`` shows the bar in a process of its own, with no system services, and stops on SIGTERM."""
    config.write(config.with_value(config.load(xdg_env.config_file), "bar", "enabled", value=True), xdg_env.config_file)
    grim = shutil.which("grim")
    assert grim
    nowhere = f"unix:path={tmp_path / 'no-bus'}"  # no NetworkManager, BlueZ or tray apps: the user's are not used
    with headless_sway(tmp_path) as session:
        env = session.env | {
            "HOME": str(xdg_env.home),
            "DBUS_SYSTEM_BUS_ADDRESS": nowhere,
            "DBUS_SESSION_BUS_ADDRESS": nowhere,
        }
        proc = subprocess.Popen([sys.executable, "-m", "neodesk.cli", "bar"], env=env)
        try:
            deadline = time.monotonic() + START_S
            top = (0, 0, 0)
            while top != BAR_LEFT_EDGE and time.monotonic() < deadline:
                time.sleep(0.2)
                shot = subprocess.run([grim, "-t", "ppm", "-"], env=env, capture_output=True, check=True).stdout  # noqa: S603
                top = _pixel(shot, 1, 1)
        finally:
            proc.terminate()
            status = proc.wait(timeout=10)
    assert top == BAR_LEFT_EDGE  # the gradient's first colour, #b76e79
    assert status == 0
