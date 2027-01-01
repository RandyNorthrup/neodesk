# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""Headless Sway UI tests for NeoDesk Media Player (`neodesk-player`) across desktop, portrait, and 2x zoom."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import wave
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("player_built")]
__all__ = ["player_built"]

ROOT = Path(__file__).parents[2]
BINARY = cargo_target.debug() / "neodesk-player"
BUILD_TIMEOUT_S = 300.0
COMPLAINT = re.compile(r"\b(CRITICAL|WARNING|ERROR)\b.*(Gtk|Gdk|GLib|GObject|Pango|Gsk)")


@pytest.fixture(scope="session")
def player_built() -> None:
    """Compile neodesk-player and the virtual input helper once for the session."""
    env = os.environ.copy()
    env.setdefault("CARGO_INCREMENTAL", "0")
    env.setdefault("CARGO_BUILD_JOBS", "1")
    cargo = shutil.which("cargo") or "/usr/bin/cargo"
    for cmd in (
        [cargo, "build", "-p", "neodesk-player", "--bin", "neodesk-player", "--locked"],
        [cargo, "build", "-p", "neodesk-shell", "--example", "test_input", "--locked"],
    ):
        subprocess.run(cmd, cwd=ROOT, env=env, timeout=BUILD_TIMEOUT_S, check=True)  # noqa: S603 - workspace build


def _visible_names(shell: shell_driver.Shell) -> set[str]:
    return {str(n.get("name", "")) for n in shell.tree() if n.get("showing")}


def test_player_demo_opens_toggles_playback_and_exits_cleanly(tmp_path: Path) -> None:
    """neodesk-player --demo renders controls, toggles Play/Pause via Space, and closes cleanly on Escape."""
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), "--demo"],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Play" in _visible_names(shell)), f"player controls missing: {_visible_names(shell)}"
        assert "Open Media File" in _visible_names(shell)
        assert "Mute" in _visible_names(shell)

        shell.key("space")
        assert wait_for(lambda: "Pause" in _visible_names(shell)), "Space should toggle Play to Pause"

        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-player:\n" + "\n".join(complaints)


def _write_silence(path: Path, seconds: float) -> None:
    rate = 8000
    with wave.open(str(path), "wb") as song:
        song.setnchannels(1)
        song.setsampwidth(2)
        song.setframerate(rate)
        song.writeframes(bytes(round(rate * seconds) * 2))


def test_player_plays_several_files_one_after_the_other(tmp_path: Path) -> None:
    """Files that are opened together play in one window, in their order, without the others of the folder."""
    names = ["third.wav", "first.wav", "broken.wav", "second.wav"]
    for name in [*names, "other.wav"]:
        _write_silence(tmp_path / name, 60 if name == "second.wav" else 1)
    (tmp_path / "broken.wav").write_bytes(b"not a song")
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), *(str(tmp_path / name) for name in names)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "second.wav" in _visible_names(shell)), f"stopped at {_visible_names(shell)}"
        assert any(name.startswith("4 of 4") for name in _visible_names(shell))
        assert sum(node.get("role") == "frame" for node in shell.tree()) == 1, "one window for all files"
        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)


@pytest.mark.parametrize(
    ("label", "sway_cfg", "logical_w", "logical_h"),
    [
        ("portrait", "output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900),
        ("zoomed-2x", "output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400),
    ],
)
def test_player_fits_portrait_and_zoomed_viewports(
    tmp_path: Path, label: str, sway_cfg: str, logical_w: int, logical_h: int
) -> None:
    """Media Player keeps its Play control cleanly inside portrait and 2x-zoomed logical viewports."""
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), "--demo"],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Play" in _visible_names(shell))
        buttons = {str(n.get("name", "")): n for n in shell.tree() if n.get("role") == "button" and n.get("showing")}
        play = buttons["Play"]
        raw = play.get("extents")
        assert isinstance(raw, list)
        assert len(raw) == 4
        x, y, w, h = int(raw[0]), int(raw[1]), int(raw[2]), int(raw[3])
        assert w > 0
        assert h > 0
        assert x >= -2
        assert y >= -2
        assert x + w <= logical_w + 4, f"{label}: Play button clips right ({x + w} > {logical_w})"
        assert y + h <= logical_h + 4, f"{label}: Play button clips bottom ({y + h} > {logical_h})"
        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)
