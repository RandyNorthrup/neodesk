# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Outside-in Wayland UI tests for the built-in Task Manager overlay (`neodesk task-manager`)."""

from pathlib import Path

import pytest

from tests.neodesk import ipc
from tests.ui.shell_driver import BINARY, running, wait_for
from tests.ui.shell_goldens import CONFIG

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

EXPECTED_TABS = ("Processes", "Performance", "Startup Apps", "Users", "Details", "Services", "Health & Security")


def test_task_manager_opens_switches_all_six_tabs_and_closes_on_escape(tmp_path: Path) -> None:
    """Opening Task Manager via warm IPC shows all six Windows-style tabs and closes cleanly on Escape."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        reply = shell.request("task-manager", tab="")
        assert reply == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Task Manager", "label")))

        for tab_name in EXPECTED_TABS:
            assert shell.showing(tab_name), f"sidebar tab {tab_name!r} is visible"

        # Jump directly to Performance tab via IPC and verify all 5 resource charts appear.
        assert shell.request("task-manager", tab="performance") == {"open": True}
        assert wait_for(lambda: all(shell.showing(res) for res in ("CPU", "Memory", "Disk", "Network", "GPU")))

        # Switch through Startup apps, Users, Details, and Services tabs.
        assert shell.request("task-manager", tab="startup") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Startup Apps (XDG Autostart)", "label")))

        assert shell.request("task-manager", tab="users") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Users & Resource Totals", "label")))

        assert shell.request("task-manager", tab="details") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Filter Details")))

        assert shell.request("task-manager", tab="services") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("User Services", "button")))
        assert shell.showing("System Services", "button")

        assert shell.request("task-manager", tab="health") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Health, Disks & Security", "label")))

        # Unknown tab is refused cleanly without closing the overlay.
        with pytest.raises(ipc.RemoteError, match="unknown tab"):
            shell.request("task-manager", tab="not-a-tab")

        # Escape closes the overlay; toggling again re-opens it.
        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Task Manager", "label"))

        assert shell.request("task-manager", tab="processes") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Task Manager", "label")))
        assert shell.request("task-manager", tab="") == {"open": False}
        assert wait_for(lambda: not shell.showing("Task Manager", "label"))


def test_task_manager_keyboard_tab_reaches_page_and_arrows_switch_tabs(tmp_path: Path) -> None:
    """Tab enters the active page, Shift+Tab returns to the selected sidebar row, and Up/Down/Home/End switch tabs."""
    with running(tmp_path, CONFIG, command=[str(BINARY)]) as shell:
        assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

        assert shell.request("task-manager", tab="processes") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Filter Processes")))

        # Tab from the Processes sidebar row enters the Processes page without switching to Performance.
        shell.key("Tab")
        assert wait_for(lambda: bool(shell.showing("Filter Processes")))
        assert not shell.showing("Performance resources")

        # Typing goes directly into the focused Filter Processes search entry on the Processes page.
        shell.type("zzz-no-such-proc")
        assert wait_for(lambda: bool(shell.showing("No results for \u201czzz-no-such-proc\u201d")))

        # Shift+Tab returns focus to the selected sidebar row (Processes), not Health & Security.
        shell.key("Tab", modifier="shift")
        assert wait_for(lambda: bool(shell.showing("Filter Processes")))
        assert not shell.showing("Health, Disks & Security", "label")

        # Down/Up/End/Home on the sidebar switch pages cleanly.
        shell.key("Down")
        assert wait_for(lambda: bool(shell.showing("Performance resources")))

        # Tab enters the Performance resource list (so Down switches CPU -> Memory); Shift+Tab returns to the sidebar.
        shell.key("Tab")
        shell.key("Down")
        assert wait_for(lambda: bool(shell.showing("Available", "label")))
        shell.key("Tab", modifier="shift")

        shell.key("Up")
        assert wait_for(lambda: bool(shell.showing("Filter Processes")))

        shell.key("End")
        assert wait_for(lambda: bool(shell.showing("Health, Disks & Security", "label")))

        shell.key("Home")
        assert wait_for(lambda: bool(shell.showing("Filter Processes")))

        # Users has no interactive controls, so Tab from its sidebar row goes straight to the close button.
        assert shell.request("task-manager", tab="users") == {"open": True}
        assert wait_for(lambda: bool(shell.showing("Users & Resource Totals", "label")))
        shell.key("Tab")
        shell.key("Return")
        assert wait_for(lambda: not shell.showing("Task Manager", "label"))
