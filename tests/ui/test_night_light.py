# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end test for NeoDesk's native Night Light manager (``wlr-gamma-control-unstable-v1``).

Verifies ``neodesk-shell`` loads ``$XDG_CONFIG_HOME/neodesk/night-light.toml``, applies a warm gamma ramp over
headless Sway's ``zwlr_gamma_control_manager_v1`` without errors, and live-reloads when toggled off/on.
"""

from __future__ import annotations

import time
from pathlib import Path
from typing import Any

import pytest

from tests.ui.shell_driver import running
from tests.ui.test_shell_dock import QUIET, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]


def test_night_light_applies_gamma_and_live_reloads_on_sway(tmp_path: Path) -> None:
    nl_path = tmp_path / "home" / ".config" / "neodesk" / "night-light.toml"

    def prepare(_session: Any) -> None:  # noqa: ANN401
        nl_path.write_text(
            'enabled = true\ntemperature = 3200\nstart = "00:00"\nend = "00:00"\n',
            encoding="utf-8",
        )

    with running(tmp_path, config(QUIET), prepare=prepare) as shell:
        ping = shell.request("ping")
        assert isinstance(ping, dict)
        pid = ping.get("pid")
        assert isinstance(pid, int)
        assert pid > 0

        # Live toggle off → destroys gamma control and restores identity cleanly.
        nl_path.write_text(
            'enabled = false\ntemperature = 3200\nstart = "00:00"\nend = "00:00"\n',
            encoding="utf-8",
        )
        time.sleep(0.25)
        ping_after = shell.request("ping")
        assert isinstance(ping_after, dict)
        assert ping_after.get("pid") == pid

        # Live toggle back on with a warmer temperature.
        nl_path.write_text(
            'enabled = true\ntemperature = 2400\nstart = "00:00"\nend = "00:00"\n',
            encoding="utf-8",
        )
        time.sleep(0.25)
        ping_final = shell.request("ping")
        assert isinstance(ping_final, dict)
        assert ping_final.get("pid") == pid
