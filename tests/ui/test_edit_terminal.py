# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""Headless Sway UI tests for NeoDesk Edit (`neodesk-edit`) and NeoDesk Terminal (`neodesk-terminal`)."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from pathlib import Path

import pytest

from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("edit_and_terminal_built")]
__all__ = ["edit_and_terminal_built"]

ROOT = Path(__file__).parents[2]
EDIT_BIN = ROOT / "target" / "debug" / "neodesk-edit"
TERM_BIN = ROOT / "target" / "debug" / "neodesk-terminal"
BUILD_TIMEOUT_S = 300.0
COMPLAINT = re.compile(r"\b(CRITICAL|WARNING|ERROR)\b.*(Gtk|Gdk|GLib|GObject|Pango|Gsk)")


@pytest.fixture(scope="session")
def edit_and_terminal_built() -> None:
    """Compile neodesk-edit, neodesk-terminal, and test_input once for the session."""
    env = os.environ.copy()
    env.setdefault("CARGO_INCREMENTAL", "0")
    env.setdefault("CARGO_BUILD_JOBS", "1")
    cargo = shutil.which("cargo") or "/usr/bin/cargo"
    for cmd in (
        [cargo, "build", "-p", "neodesk-edit", "--bin", "neodesk-edit", "--locked"],
        [cargo, "build", "-p", "neodesk-terminal", "--bin", "neodesk-terminal", "--locked"],
        [cargo, "build", "-p", "neodesk-shell", "--example", "test_input", "--locked"],
    ):
        subprocess.run(cmd, cwd=ROOT, env=env, timeout=BUILD_TIMEOUT_S, check=True)  # noqa: S603 - workspace build


def _visible_names(shell: shell_driver.Shell) -> set[str]:
    return {str(n.get("name", "")) for n in shell.tree() if n.get("showing")}


def test_edit_opens_edits_finds_and_atomically_saves_file(tmp_path: Path) -> None:
    """neodesk-edit opens a file, edits text, toggles Find bar, atomically saves via Ctrl+S, and exits cleanly."""
    doc = tmp_path / "hello.rs"
    doc.write_text("fn main() {}\n", encoding="utf-8")

    with shell_driver.running(
        tmp_path,
        command=[str(EDIT_BIN), str(doc)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Save" in _visible_names(shell)), f"editor missing Save: {_visible_names(shell)}"
        assert "New Tab" in _visible_names(shell)
        assert "Find and Replace" in _visible_names(shell)

        shell.type("// hi")
        shell.key("Return")
        assert shell.act("Save", "button")
        assert wait_for(lambda: "// hi" in doc.read_text(encoding="utf-8")), "Save did not write edited text"

        assert shell.act("Find and Replace", "toggle button")
        assert wait_for(lambda: "Find text" in _visible_names(shell)), "Find toggle did not reveal Find bar"
        shell.key("Escape")
        assert shell.act("Close Tab", "button")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-edit:\n" + "\n".join(complaints)


def test_terminal_runs_shell_command_and_closes_cleanly(tmp_path: Path) -> None:
    """neodesk-terminal spawns a live PTY shell, executes a command writing a marker file, and exits cleanly."""
    marker = tmp_path / "term_ran.txt"
    with shell_driver.running(
        tmp_path,
        command=[str(TERM_BIN), "-e", "/bin/sh"],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "New Terminal Tab" in _visible_names(shell)), (
            f"terminal controls missing: {_visible_names(shell)}"
        )
        assert "Copy Output" in _visible_names(shell)
        assert "Paste" in _visible_names(shell)

        shell.type(f"touch {marker}")
        shell.key("Return")
        assert wait_for(marker.is_file), "PTY shell did not execute typed command"
        shell.type("exit")
        shell.key("Return")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-terminal:\n" + "\n".join(complaints)
