"""Fixtures shared by unit tests."""

import os
from pathlib import Path

import pytest


@pytest.fixture
def fake_systemd_run(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A systemd-run that records its arguments and runs the command (the real one would reach the user manager)."""
    folder = tmp_path / "fake-bin"
    folder.mkdir()
    record = tmp_path / "systemd-run.args"
    script = folder / "systemd-run"
    script.write_text(
        f'#!/bin/sh\nprintf "%s\\0" "$@" > {record}\nwhile [ "$1" != "--" ]; do shift; done; shift\nexec "$@"\n',
        encoding="utf-8",
    )
    script.chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}{os.pathsep}{os.environ['PATH']}")
    return record
