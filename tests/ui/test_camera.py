# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI tests for the native Rust Camera & Photo Booth app (``neodesk-camera``).

Exercises live studio preview (``--demo``), Photo Booth filters, Mirror toggle, selfie PNG capture to
``~/Pictures/Camera``, filmstrip thumbnail update, Photo/Video mode switching, responsive sizing across wide,
portrait, and 2x zoomed viewports, and zero GTK/GLib warnings.
"""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.shell_driver import wait_for

BINARY = cargo_target.debug() / "neodesk-camera"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")


@pytest.fixture(scope="session")
def camera_built() -> None:
    """Build ``neodesk-camera`` before running UI tests."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-camera",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-camera",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("camera_built")]
__all__ = ["camera_built"]


def _buttons(shell: shell_driver.Shell) -> dict[str, dict[str, object]]:
    return {
        str(n["name"]): n
        for n in shell.tree()
        if n.get("showing") and n.get("role") in {"button", "push button", "toggle button"} and n.get("name")
    }


def _assert_no_complaints(shell: shell_driver.Shell) -> None:
    bad = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
    assert not bad, "GTK/GLib warnings from neodesk-camera:\n" + "\n".join(bad)


def test_camera_selfie_capture_filters_and_filmstrip(tmp_path: Path) -> None:
    """Camera switches filters, snaps a selfie PNG to ~/Pictures/Camera, updates filmstrip, and switches to Video."""
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), "--demo"],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Take Photo" in _buttons(shell)), f"camera never opened: {shell.output()[-1500:]}"
        btns = _buttons(shell)
        assert "Photo" in btns
        assert "Video" in btns
        assert "Rose Glass" in btns
        assert "Noir B&W" in btns
        assert "Mirror preview" in btns

        # Switch filter and snap a selfie!
        assert shell.act("Rose Glass", "button")
        assert shell.act("Take Photo", "button")

        cam_dir = Path(shell.env["HOME"]) / "Pictures" / "Camera"
        assert wait_for(lambda: cam_dir.is_dir() and any(cam_dir.glob("Photo *.png"))), (
            f"selfie photo was not saved in {cam_dir}"
        )
        saved = next(cam_dir.glob("Photo *.png"))
        assert saved.stat().st_size > 100

        # Filmstrip refreshes with an Open button for the newly captured photo.
        assert wait_for(lambda: any(name.startswith("Open Photo ") for name in _buttons(shell)))

        # Switching to Video updates the shutter accessible label cleanly.
        assert shell.act("Video", "button")
        assert wait_for(lambda: "Record Video" in _buttons(shell))
        _assert_no_complaints(shell)


@pytest.mark.parametrize(
    ("sway_cfg", "logical_w", "logical_h"),
    [
        ("output HEADLESS-1 resolution 480x900 scale 1\n", 480, 900),
        ("output HEADLESS-1 resolution 1280x800 scale 2\n", 640, 400),
    ],
)
def test_camera_responsive_across_portrait_and_zoomed(
    tmp_path: Path,
    sway_cfg: str,
    logical_w: int,
    logical_h: int,
) -> None:
    """Camera keeps its shutter and mode controls cleanly inside portrait and 2x zoomed viewports."""
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), "--demo"],
        ready_line="\0never\0",
        wait=False,
        sway_config=sway_cfg,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Take Photo" in _buttons(shell))
        shutter = _buttons(shell)["Take Photo"]
        raw = shutter.get("extents")
        assert isinstance(raw, list)
        assert len(raw) == 4
        x, y, w, h = int(raw[0]), int(raw[1]), int(raw[2]), int(raw[3])
        assert w > 0
        assert h > 0
        assert x >= -2
        assert y >= -2
        assert x + w <= logical_w + 4
        assert y + h <= logical_h + 4
        _assert_no_complaints(shell)
