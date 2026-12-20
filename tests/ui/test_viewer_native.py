# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI tests for the native Rust Image Viewer (``neodesk-view``).

Starts the real ``neodesk-view`` binary on headless Sway inside the private test session, verifies natural folder
ordering, keyboard navigation, zoom, rotation, unreadable-file handling, single-instance multi-window opening,
accessibility labels on every control, usage output with no files, and zero GTK/GLib warnings.
"""

from __future__ import annotations

import re
import subprocess
import zlib
from pathlib import Path

import pytest

from tests import cargo_target
from tests.ui import shell_driver
from tests.ui.harness import headless_sway
from tests.ui.shell_driver import wait_for

BINARY = cargo_target.debug() / "neodesk-view"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800
COMPLAINT = re.compile(r"(Gtk|GLib|GLib-GObject|GLib-GIO)-(WARNING|CRITICAL|ERROR)")
MINUS = "\N{MINUS SIGN}"
LEFT = "\N{LEFTWARDS ARROW}"
RIGHT = "\N{RIGHTWARDS ARROW}"
USAGE_TIMEOUT_S = 30
SECOND_TIMEOUT_S = 15


@pytest.fixture(scope="session")
def viewer_built() -> None:
    """Build ``neodesk-view`` and the virtual input helper so CI never skips the UI test."""
    subprocess.run(
        [  # noqa: S607 - cargo from PATH
            "cargo",
            "build",
            "--locked",
            "-p",
            "neodesk-view",
            "-p",
            "neodesk-shell",
            "--bin",
            "neodesk-view",
            "--example",
            "test_input",
        ],
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("viewer_built")]
__all__ = ["viewer_built"]


def _make_png(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    """Build a valid solid-colour 8-bit RGB PNG with stdlib zlib (zero external deps)."""
    r, g, b = rgb
    raw = b"".join(b"\x00" + bytes([r, g, b]) * width for _ in range(height))

    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return len(data).to_bytes(4, "big") + tag + data + crc.to_bytes(4, "big")

    ihdr = width.to_bytes(4, "big") + height.to_bytes(4, "big") + bytes([8, 2, 0, 0, 0])
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def _frames(shell: shell_driver.Shell) -> list[dict[str, object]]:
    return [n for n in shell.tree() if n["role"] == "frame" and n["showing"]]


def _frame_titles(shell: shell_driver.Shell) -> list[str]:
    return [str(n["name"]) for n in _frames(shell)]


def _labels(shell: shell_driver.Shell) -> list[str]:
    return [str(n["name"]) for n in shell.tree() if n["showing"] and n["role"] == "label"]


def test_native_viewer_behaviour_and_accessibility(tmp_path: Path) -> None:
    """Native Rust viewer opens, steps in natural order, zooms, rotates, reports bad files, and handles 2nd window."""
    pictures = tmp_path / "pictures"
    pictures.mkdir()
    (pictures / "img1.png").write_bytes(_make_png(64, 48, (183, 110, 121)))
    (pictures / "img2.png").write_bytes(_make_png(32, 32, (90, 140, 200)))
    (pictures / "img10.png").write_bytes(_make_png(48, 64, (120, 200, 140)))
    (pictures / "z_corrupt.png").write_bytes(b"not a valid png")
    (pictures / "notes.txt").write_text("ignored\n", encoding="utf-8")

    first = pictures / "img1.png"
    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), str(first)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "img1.png" in _frame_titles(shell)), f"viewer never opened: {shell.output()[-2000:]}"
        assert wait_for(lambda: any("1 of 4" in lbl for lbl in _labels(shell))), f"subtitle missing: {_labels(shell)}"

        # Every interactive showing button has an accessible name matching the specification.
        buttons = [n for n in shell.tree() if n["role"] == "button" and n["showing"]]
        assert not [n for n in buttons if not n["name"]], "every button must be named for screen readers"
        names = {str(n["name"]) for n in buttons}
        expected = {
            f"Previous image ({LEFT})",
            f"Next image ({RIGHT})",
            "Rotate left (Shift+R)",
            "Rotate right (R)",
            "Edit in GIMP",
            "Show in folder (Ctrl+Enter)",
            "Full screen (F11)",
            "Zoom in (+)",
            f"Zoom out ({MINUS})",
            "Fit / actual size (F)",
        }
        assert expected <= names, f"missing controls: {expected - names}"

        # Natural order: Right goes img1 -> img2 (NOT img10), then img10, then z_corrupt.
        shell.key("Right")
        assert wait_for(lambda: "img2.png" in _frame_titles(shell))
        assert wait_for(lambda: any("2 of 4" in lbl for lbl in _labels(shell)))

        # Zoom in updates zoom label; 0 fits again; R rotates without crashing.
        assert shell.act("Zoom in (+)", "button")
        assert wait_for(lambda: "125%" in _labels(shell)), f"zoom did not step to 125%: {_labels(shell)}"
        shell.type("0")
        assert wait_for(lambda: "100%" in _labels(shell)), f"0 did not restore fitted 100%: {_labels(shell)}"
        shell.type("r")
        assert shell.act("Rotate left (Shift+R)", "button")

        # End jumps to the corrupt file and shows the readable error message.
        shell.key("End")
        assert wait_for(lambda: "z_corrupt.png" in _frame_titles(shell))
        assert wait_for(lambda: any("Cannot show this image" in lbl for lbl in _labels(shell)))

        # Home returns to img1.png.
        shell.key("Home")
        assert wait_for(lambda: "img1.png" in _frame_titles(shell))

        # A second invocation hands off over GApplication D-Bus and opens a second window in the same process.
        second = subprocess.run(  # noqa: S603 - our own native binary in the private session
            [str(BINARY), str(pictures / "img10.png")],
            env=shell.env,
            capture_output=True,
            text=True,
            timeout=SECOND_TIMEOUT_S,
            check=False,
        )
        assert second.returncode == 0, second.stderr
        assert wait_for(lambda: "img10.png" in _frame_titles(shell) and len(_frames(shell)) == 2)

        # Ctrl+W closes only the focused second window; Escape closes the remaining window and exits cleanly.
        shell.key("w", modifier="ctrl")
        assert wait_for(lambda: len(_frames(shell)) == 1)
        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0

        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-view:\n" + "\n".join(complaints)


def test_native_viewer_markup_crop_share_and_save_copy(tmp_path: Path) -> None:
    """Built-in Markup & Crop toolbar, Share menu, and Save Copy work cleanly end-to-end."""
    pictures = tmp_path / "pictures"
    pictures.mkdir()
    photo = pictures / "photo.png"
    photo.write_bytes(_make_png(240, 160, (183, 110, 121)))

    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), str(photo)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "photo.png" in _frame_titles(shell))
        assert wait_for(lambda: any(n.get("name") == "Markup & Crop (M)" and n.get("showing") for n in shell.tree()))
        assert any(n.get("name") == "Share image" and n.get("showing") for n in shell.tree())

        # Pressing M reveals the frosted-glass Markup & Crop toolbar.
        shell.type("m")
        assert wait_for(lambda: any(n.get("name") == "Pen" and n.get("showing") for n in shell.tree()))
        assert any(n.get("name") == "Crop" and n.get("showing") for n in shell.tree())
        assert any(n.get("name") == "Save Copy" and n.get("showing") for n in shell.tree())

        # Clicking Save Copy writes a sibling photo-edited.png atomically.
        assert shell.act("Save Copy", "button")
        copy_path = pictures / "photo-edited.png"
        assert wait_for(lambda: copy_path.is_file() and copy_path.stat().st_size > 0)

        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-view editor:\n" + "\n".join(complaints)


def test_native_viewer_markup_flag_opens_inline_editor(tmp_path: Path) -> None:
    """Launching neodesk-view with --markup opens directly with the inline Markup & Crop toolbar expanded."""
    pictures = tmp_path / "pictures"
    pictures.mkdir()
    shot = pictures / "shot.png"
    shot.write_bytes(_make_png(240, 160, (120, 160, 200)))

    with shell_driver.running(
        tmp_path,
        command=[str(BINARY), "--markup", str(shot)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "shot.png" in _frame_titles(shell))
        assert wait_for(lambda: any(n.get("name") == "Pen" and n.get("showing") for n in shell.tree()))
        assert any(n.get("name") == "Crop" and n.get("showing") for n in shell.tree())
        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)


def test_native_viewer_without_files_opens_welcome_screen_and_help_prints_usage(tmp_path: Path) -> None:
    """Running neodesk-view with no files opens a welcome window with a file picker; --help prints usage."""
    with headless_sway(tmp_path) as session:
        proc = subprocess.run(  # noqa: S603 - our own native binary
            [str(BINARY), "--help"],
            env=session.env,
            capture_output=True,
            text=True,
            timeout=USAGE_TIMEOUT_S,
            check=False,
        )
    assert proc.returncode == 0
    assert "neodesk view FILE" in proc.stdout

    with shell_driver.running(
        tmp_path,
        command=[str(BINARY)],
        ready_line="\0never\0",
        wait=False,
        extra_env={"XDG_DATA_DIRS": "/usr/share"},
    ) as shell:
        assert wait_for(lambda: "Image Viewer" in _frame_titles(shell)), (
            f"viewer never opened: {shell.output()[-1500:]}"
        )
        assert wait_for(lambda: any("Open an Image or PDF" in lbl for lbl in _labels(shell)))
        shell.key("Escape")
        assert wait_for(lambda: shell.process.poll() is not None)
        assert shell.process.returncode == 0
        complaints = [line for line in shell.output().splitlines() if COMPLAINT.search(line)]
        assert not complaints, "GTK/GLib warnings from neodesk-view:\n" + "\n".join(complaints)
