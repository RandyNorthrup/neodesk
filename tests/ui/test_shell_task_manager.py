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
