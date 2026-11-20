"""NeoDesk's bar in a real compositor: the owner's Waybar recreated, with its flyout commands and thumbnails."""

from pathlib import Path

import pytest

from neodesk import paths
from tests.ui.test_dock import run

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
        "a passive item is hidden: True",
    ]


def test_bars_follow_monitors_and_sources(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    root = Path(__file__).resolve().parents[2]
    env = {"HOME": str(xdg_env.home), "PYTHONPATH": f"{root / 'src'}:{root}"}  # the script imports tests.unit
    assert run("bars_behaviour.py", tmp_path, env) == [
        "one bar per monitor: True",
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
