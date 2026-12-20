# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end headless Sway UI test for NeoDesk First-Run Setup Wizard (``neodesk-setup``)."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

SETUP_BIN = cargo_target.debug() / "neodesk-setup"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def setup_built() -> None:
    """Build ``neodesk-setup`` and ``test_input`` once for the UI session."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-setup",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-setup",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("setup_built")]
__all__ = ["setup_built"]


def test_setup_wizard_steps_through_and_writes_configs(tmp_path: Path) -> None:
    """NeoDesk Setup walks all 6 steps (including Mandatory System Components) and writes native configs."""
    with shell_driver.running(
        tmp_path,
        command=[str(SETUP_BIN)],
        ready_line="\0never\0",
        wait=False,
        extra_env={
            "XDG_DATA_DIRS": "/usr/share",
            "XDG_CONFIG_HOME": str(tmp_path / "config"),
            "XDG_STATE_HOME": str(tmp_path / "state"),
        },
    ) as shell:
        assert wait_for(lambda: bool(shell.showing("Next", "button"))), f"setup never opened: {shell.output()[-1500:]}"

        # Advance through steps 1 -> 7, confirming each step renders before advancing.
        for step_num in range(2, 8):
            assert shell.act("Next", "button")
            expected = f"STEP {step_num} OF 7"

            def _reached(lbl: str = expected) -> bool:
                return bool(shell.showing(lbl, "label"))

            assert wait_for(_reached), f"did not reach {expected}"
            if step_num == 5:
                assert wait_for(lambda: bool(shell.showing("Mandatory System Components", "label")))
        assert wait_for(lambda: bool(shell.showing("Apply & Finish", "button")))
        assert shell.act("Apply & Finish", "button")

        cfg_dir = tmp_path / "config" / "neodesk"
        state_marker = tmp_path / "state" / "neodesk" / "setup-complete"
        assert wait_for(state_marker.is_file), f"setup-complete marker missing: {shell.output()[-1000:]}"
        assert (cfg_dir / "config.toml").is_file()
        assert (cfg_dir / "lock.toml").is_file()
        assert (cfg_dir / "idle.toml").is_file()
        assert (cfg_dir / "night-light.toml").is_file()
        assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"
