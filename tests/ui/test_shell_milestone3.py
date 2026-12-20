# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Milestone 3 shell UI tests: Visual Window Snap Zones and Richer Launcher (Converter + Quick Actions)."""

from pathlib import Path

import pytest

from tests.ui.shell_driver import running, wait_for

pytestmark = [pytest.mark.ui]


def test_snap_zones_overlay_opens_steps_and_closes(tmp_path: Path) -> None:
    """``neodesk snap open`` opens the Snap Window picker, Right steps to Right half, and Escape closes it."""
    with running(tmp_path) as shell:
        assert shell.request("snap", action="open") == {"open": True}
        assert wait_for(lambda: any(n.get("focused") and n["name"] == "Snap Left half, key 1" for n in shell.tree()))

        shell.key("Right")
        assert wait_for(lambda: any(n.get("focused") and n["name"] == "Snap Right half, key 2" for n in shell.tree()))

        shell.key("Escape")
        assert wait_for(lambda: not shell.showing("Snap Left half, key 1"))


def test_launcher_converter_and_quick_actions(tmp_path: Path) -> None:
    """Launcher evaluates unit/temperature conversions and surfaces built-in desktop quick actions."""
    with running(tmp_path) as shell:
        shell.request("launcher", query="72 f to c")
        assert wait_for(lambda: any("22.2222 °C" in str(n["name"]) for n in shell.tree() if n["showing"]))
        shell.request("launcher", query="")

        shell.request("launcher", query="emoji")
        assert wait_for(lambda: any("Emoji & Symbols" in str(n["name"]) for n in shell.tree() if n["showing"]))
        shell.request("launcher", query="")
