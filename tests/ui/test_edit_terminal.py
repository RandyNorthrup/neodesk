# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""Headless Sway UI tests for NeoDesk Edit (`neodesk-edit`) and NeoDesk Terminal (`neodesk-terminal`)."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("edit_and_terminal_built")]
__all__ = ["edit_and_terminal_built"]

ROOT = Path(__file__).parents[2]
EDIT_BIN = cargo_target.debug() / "neodesk-edit"
TERM_BIN = cargo_target.debug() / "neodesk-terminal"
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


@contextmanager
def _editor(tmp_path: Path, *files: Path) -> Iterator[shell_driver.Shell]:
    """Run neodesk-edit with `files` until the end of the block; it must not print warnings.

    Every run has a folder of its own in `tmp_path` for its session; they share their state (the unsaved text).
    """
    session = tmp_path / f"run-{sum(1 for _ in tmp_path.glob('run-*'))}"
    session.mkdir()
    with shell_driver.running(
        session,
        command=[str(EDIT_BIN), *map(str, files)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share", "XDG_STATE_HOME": str(tmp_path / "state")},
    ) as shell:
        assert wait_for(lambda: "Save" in _visible_names(shell)), f"editor missing Save: {_visible_names(shell)}"
        yield shell
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-edit:\n" + "\n".join(complaints)


def _drafts(tmp_path: Path) -> list[Path]:
    return list(tmp_path.rglob("text-editor/*.json"))


def test_edit_asks_before_it_closes_unsaved_text(tmp_path: Path) -> None:
    """Closing a tab with changes asks: Cancel keeps it, Don't Save leaves the file alone, Save writes it (#416)."""
    doc = tmp_path / "notes.txt"
    doc.write_text("old\n", encoding="utf-8")
    question = "Do you want to save the changes to \u201cnotes.txt\u201d?"

    with _editor(tmp_path, doc) as shell:
        shell.type("new ")
        assert shell.act("Close Tab", "button")
        assert wait_for(lambda: question in _visible_names(shell)), f"no question: {_visible_names(shell)}"
        shell.key("Escape")
        assert wait_for(lambda: question not in _visible_names(shell))
        assert shell.process.poll() is None, "Cancel keeps the document open"
        assert shell.act("Close Tab", "button")
        assert wait_for(lambda: question in _visible_names(shell))
        assert shell.act("Don't Save", "button")
        assert wait_for(lambda: shell.process.poll() is not None)
    assert doc.read_text(encoding="utf-8") == "old\n"
    assert not _drafts(tmp_path), "text that was given up does not come back"

    with _editor(tmp_path, doc) as shell:
        shell.type("new ")
        assert shell.act("Close Tab", "button")
        assert wait_for(lambda: question in _visible_names(shell))
        shell.key("Return")
        assert wait_for(lambda: shell.process.poll() is not None)
    assert doc.read_text(encoding="utf-8") == "new old\n"


def test_edit_brings_unsaved_text_back(tmp_path: Path) -> None:
    """Text that was not saved is there again after the editor was ended, even without a warning (#416)."""
    with _editor(tmp_path) as shell:
        shell.type("a thought")
        assert wait_for(lambda: bool(_drafts(tmp_path))), "unsaved text is kept while typing"
        shell.process.kill()
        assert wait_for(lambda: shell.process.poll() is not None)

    with _editor(tmp_path) as shell:
        assert wait_for(lambda: {"\u25cf Untitled", "Ln 1, Col 10"} <= _visible_names(shell)), _visible_names(shell)
        shell.type(" more")
        assert wait_for(lambda: "Ln 1, Col 15" in _visible_names(shell)), _visible_names(shell)
        shell.process.terminate()
        assert wait_for(lambda: shell.process.poll() is not None), "the end of the session closes the editor"
        assert shell.process.returncode == 0

    target = tmp_path / "other.txt"
    target.write_text("other\n", encoding="utf-8")
    with _editor(tmp_path, target) as shell:
        assert wait_for(lambda: {"\u25cf Untitled", "other.txt"} <= _visible_names(shell)), _visible_names(shell)
    (draft,) = _drafts(tmp_path)
    assert json.loads(draft.read_bytes())["text"] == "a thought more"


def test_edit_keeps_encoding_line_endings_and_permissions(tmp_path: Path) -> None:
    """A registry export (UTF-16, CRLF) opens and is saved as one; a picture is refused, not emptied (#421)."""
    exported = tmp_path / "keys.reg"
    exported.write_bytes("\ufeffWindows Registry Editor\r\n\r\n".encode("utf-16-le"))
    exported.chmod(0o600)
    picture = tmp_path / "picture.png"
    picture.write_bytes(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")

    with _editor(tmp_path, exported, picture) as shell:
        refused = "Cannot open \u201cpicture.png\u201d"
        assert wait_for(lambda: refused in _visible_names(shell)), _visible_names(shell)
        shell.key("Return")
        assert wait_for(lambda: refused not in _visible_names(shell)), _visible_names(shell)
        assert wait_for(lambda: "Plain Text  \u00b7  UTF-16 LE  \u00b7  CRLF" in _visible_names(shell))
        shell.type("x")
        shell.key("s", modifier="ctrl")
        assert wait_for(lambda: "Saved keys.reg" in _visible_names(shell)), _visible_names(shell)
    assert exported.read_bytes() == "\ufeffxWindows Registry Editor\r\n\r\n".encode("utf-16-le")
    assert exported.stat().st_mode & 0o777 == 0o600
    assert picture.stat().st_size == 16


def test_edit_finds_every_match_and_undoes_replace_all(tmp_path: Path) -> None:
    """Next goes on to the next match and around the end; All replaces in any case and is one step to undo (#422)."""
    doc = tmp_path / "find.txt"
    doc.write_text("Two one\ntwo TWO\n", encoding="utf-8")

    def shown(text: str) -> bool:
        return wait_for(lambda: text in _visible_names(shell))

    with _editor(tmp_path, doc) as shell:
        assert shell.act("Find and Replace", "toggle button")
        assert wait_for(lambda: "Find text" in _visible_names(shell))
        shell.type("two")
        for place in ("Ln 1, Col 4", "Ln 2, Col 4", "Ln 2, Col 8", "Ln 1, Col 4"):
            shell.key("Return")
            assert shown(place), f"{place}: {_visible_names(shell)}"
        shell.key("Tab")
        shell.type("2")
        assert shell.act("All", "button")
        assert wait_for(lambda: "Replaced 3 matches" in _visible_names(shell)), _visible_names(shell)
        shell.key("Escape")
        shell.key("s", modifier="ctrl")
        assert wait_for(lambda: doc.read_text(encoding="utf-8") == "2 one\n2 2\n")
        shell.key("z", modifier="ctrl")
        shell.key("s", modifier="ctrl")
        assert wait_for(lambda: doc.read_text(encoding="utf-8") == "Two one\ntwo TWO\n"), "one step to undo"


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
        assert wait_for(lambda: "Terminal canvas" in _visible_names(shell)), (
            f"terminal controls missing: {_visible_names(shell)}"
        )
        assert "+" in _visible_names(shell)
        assert "\u00d7" in _visible_names(shell)

        shell.type(f"touch {marker}")
        shell.key("Return")
        assert wait_for(marker.is_file), "PTY shell did not execute typed command"
        shell.type("exit")
        shell.key("Return")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-terminal:\n" + "\n".join(complaints)
