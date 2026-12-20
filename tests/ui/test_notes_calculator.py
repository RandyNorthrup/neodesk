# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end headless Sway UI tests for NeoDesk Notes (``neodesk-notes``) and Calculator (``neodesk-calculator``)."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

NOTES_BIN = cargo_target.debug() / "neodesk-notes"
CALC_BIN = cargo_target.debug() / "neodesk-calculator"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")
DB_MODE_MASK = 0o777
DB_OWNER_ONLY = 0o600


@pytest.fixture(scope="session")
def mini_apps_built() -> None:
    """Build ``neodesk-notes``, ``neodesk-calculator``, and ``test_input`` once for the UI session."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-notes",
            "-p",
            "neodesk-calculator",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-notes",
            "--bin",
            "neodesk-calculator",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("mini_apps_built")]
__all__ = ["mini_apps_built"]


def _frames(shell: shell_driver.Shell) -> list[str]:
    return [str(n["name"]) for n in shell.tree() if n["role"] == "frame" and n["showing"]]


def _labels(shell: shell_driver.Shell) -> list[str]:
    return [str(n["name"]) for n in shell.tree() if n["role"] == "label" and n["showing"]]


def test_notes_opens_creates_0600_db_and_creates_new_note(tmp_path: Path) -> None:
    """NeoDesk Notes renders its 3-pane layout, creates an owner-only 0600 SQLite store, and creates new notes."""
    with shell_driver.running(
        tmp_path,
        command=[str(NOTES_BIN)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Notes" in _frames(shell)), f"notes never opened: {shell.output()[-1500:]}"
        assert wait_for(lambda: bool(shell.showing("+ New Note", "button")))
        assert wait_for(lambda: bool(shell.showing("All Notes", "button")))

        db_file = tmp_path / "data" / "neodesk" / "notes.db"
        assert db_file.exists(), f"notes.db missing at {db_file}"
        assert (db_file.stat().st_mode & DB_MODE_MASK) == DB_OWNER_ONLY

        assert shell.act("+ New Note", "button")
        assert wait_for(lambda: bool(shell.showing("New Note", "button")))
        assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"


def test_calculator_computes_standard_expression_without_warnings(tmp_path: Path) -> None:
    """NeoDesk Calculator opens and evaluates 7 * 6 = 42 cleanly via its Fluent keypad."""
    with shell_driver.running(
        tmp_path,
        command=[str(CALC_BIN)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Calculator" in _frames(shell)), f"calc never opened: {shell.output()[-1500:]}"
        assert wait_for(lambda: bool(shell.showing("7", "button")))

        for key in ("7", "\N{MULTIPLICATION SIGN}", "6", "="):
            assert shell.act(key, "button"), f"could not click {key!r}"
        assert wait_for(lambda: "42" in _labels(shell)), f"expected 42 in {_labels(shell)}"
        assert not COMPLAINT.search(shell.output()), f"GTK/GLib warnings: {shell.output()}"
