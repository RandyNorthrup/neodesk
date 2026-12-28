# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end headless Sway UI test for the Sand-themed NeoDesk OS Installer (``neodesk-installer``)."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

INSTALLER_BIN = cargo_target.debug() / "neodesk-installer"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def installer_built() -> None:
    """Build ``neodesk-installer`` once for the UI session."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-installer",
            "--bin",
            "neodesk-installer",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("installer_built")]
__all__ = ["installer_built"]


def _advance_region_and_keyboard(shell: shell_driver.Shell) -> None:
    """Verify Step 1 (Region & Keyboard) opens cleanly and advance to Step 2 (Storage)."""
    assert wait_for(lambda: bool(shell.showing("Continue to Storage", "button"))), (
        f"installer Region & Keyboard step never opened: {shell.output()[-1500:]}"
    )
    assert shell.act("Continue to Storage", "button")
    assert wait_for(lambda: bool(shell.showing("Install NeoDesk OS", "button"))), (
        f"installer Storage step never opened: {shell.output()[-1500:]}"
    )


def test_installer_confirms_data_erasure_and_generates_luks2_recovery_key(tmp_path: Path) -> None:
    """Sand installer requires confirmation on disks with data, shows software step, and displays the Recovery Key."""
    demo_out = tmp_path / "installed-home"
    with shell_driver.running(
        tmp_path,
        command=[str(INSTALLER_BIN), "--demo", "--demo-out", str(demo_out)],
        ready_line="\0never\0",
        wait=False,
    ) as shell:
        _advance_region_and_keyboard(shell)

        # Toggle CNSA 2.0 LUKS2 disk encryption on.
        assert shell.act("Encrypt Disk", "switch")

        # Default selected demo disk has Windows data -> must show confirmation modal, not install yet.
        assert shell.act("Install NeoDesk OS", "button")
        assert wait_for(lambda: bool(shell.showing("Confirm Erase & Start Install", "button"))), (
            f"missing destructive confirmation dialog: {shell.output()[-1500:]}"
        )

        # Confirming immediately launches the background install and opens Step 2 (Optional Software).
        assert shell.act("Confirm Erase & Start Install", "button")
        assert wait_for(lambda: bool(shell.showing("Choose Optional Software", "label"))), (
            f"Optional Software step not displayed: {shell.output()[-1500:]}"
        )
        assert wait_for(lambda: bool(shell.showing("Continue to Accounts", "button"))), (
            f"Continue to Accounts button missing: {shell.output()[-1500:]}"
        )

        # Advance to Step 4 (Accounts + 256-bit Recovery Key).
        assert shell.act("Continue to Accounts", "button")
        assert wait_for(lambda: bool(shell.showing("Your 256-Bit Disk Encryption Recovery Key", "label"))), (
            f"Recovery Key card not displayed: {shell.output()[-1500:]}"
        )
        assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"


def test_installer_advanced_resize_and_move_non_destructive(tmp_path: Path) -> None:
    """Advanced Resize & Move section offers non-destructive confirmation without erasing existing files."""
    demo_out = tmp_path / "installed-home-resize"
    with shell_driver.running(
        tmp_path,
        command=[str(INSTALLER_BIN), "--demo", "--demo-out", str(demo_out)],
        ready_line="\0never\0",
        wait=False,
    ) as shell:
        _advance_region_and_keyboard(shell)

        # Expand Advanced Resize & Move section and enable non-destructive mode.
        assert shell.act("Advanced: Resize or Move Partition", "button")
        assert wait_for(lambda: bool(shell.showing("Use non-destructive resize & move", "switch"))), (
            f"Resize & Move controls did not expand: {shell.output()[-1500:]}"
        )
        assert shell.act("Use non-destructive resize & move", "switch")
        assert shell.act("Move partition right", "button")

        # Clicking Install now asks for non-destructive Resize confirmation (not destructive Erase).
        assert shell.act("Install NeoDesk OS", "button")
        assert wait_for(lambda: bool(shell.showing("Confirm Resize & Start Install", "button"))), (
            f"missing non-destructive resize confirmation: {shell.output()[-1500:]}"
        )
        assert shell.act("Confirm Resize & Start Install", "button")
        assert wait_for(lambda: bool(shell.showing("Choose Optional Software", "label"))), (
            f"installer did not advance after resize confirmation: {shell.output()[-1500:]}"
        )
        assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"
