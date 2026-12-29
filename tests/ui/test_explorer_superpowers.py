# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer superpowers: Spacebar Quick Look (text & image) and Dual-Pane Split View (Ctrl+Shift+E)."""

import struct
import zlib
from pathlib import Path

import pytest

from tests.ui import explorer_driver
from tests.ui.explorer_driver import explorer_built, running
from tests.ui.test_explorer import DIALOG_TIMEOUT_S, row, select, wait_title
from tests.ui.test_explorer_views import click, name_box

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
SAMPLE_PNG_W = 64
SAMPLE_PNG_H = 40


def _write_sample_png(path: Path) -> None:
    """Write a small valid RGBA PNG without external image libraries."""
    raw = bytearray()
    for y in range(SAMPLE_PNG_H):
        raw.append(0)
        for x in range(SAMPLE_PNG_W):
            raw.extend((200, (x * 3) & 0xFF, (y * 5) & 0xFF, 255))

    def chunk(kind: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(kind + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", SAMPLE_PNG_W, SAMPLE_PNG_H, 8, 6, 0, 0, 0)
    data = PNG_SIGNATURE + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw))) + chunk(b"IEND", b"")
    path.write_bytes(data)


def test_quick_look_previews_text_and_images_and_dismisses(tmp_path: Path) -> None:
    """Pressing Space previews the selected text or image file; Escape and Space dismiss Quick Look cleanly."""
    with running(tmp_path) as explorer:
        docs = explorer.home / "Documents"
        (docs / "notes.md").write_text("# Quick Look\nhello world\n", encoding="utf-8")
        _write_sample_png(docs / "sample.png")
        explorer.go(docs)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None)
        assert explorer.wait(lambda: row(explorer, "sample.png") is not None)

        select(explorer, "notes")
        explorer.key("space")
        assert explorer.wait(lambda: explorer.has("Close Quick Look")), "Quick Look did not open for text"
        explorer.key("Escape")
        assert explorer.wait(lambda: not explorer.has("Close Quick Look")), "Escape did not close Quick Look"

        select(explorer, "sample")
        explorer.key("space")
        assert explorer.wait(lambda: explorer.has("Close Quick Look")), "Quick Look did not open for image"
        explorer.key("space")
        assert explorer.wait(lambda: not explorer.has("Close Quick Look")), "Space did not close Quick Look"


def test_dual_pane_split_view_toggles_with_shortcut(tmp_path: Path) -> None:
    """Ctrl+Shift+E opens an independent secondary File Explorer pane and toggles it closed."""
    with running(tmp_path) as explorer:
        docs = explorer.home / "Documents"
        explorer.go(docs)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)

        explorer.key("e", "ctrl-shift")
        assert explorer.wait(lambda: explorer.has("Close split pane")), "Split pane did not open"

        explorer.key("e", "ctrl-shift")
        assert explorer.wait(lambda: not explorer.has("Close split pane")), "Split pane did not close"


def test_split_pane_commands_and_chrome_follow_active_pane(tmp_path: Path) -> None:
    """Delete, New Folder, Rename, and navigation chrome act on the right split pane when it is active (#223)."""
    fixture = {
        "Documents/left-keep.txt": "keep in left pane\n",
        "Documents/left-other.txt": "unselected item in left pane\n",
        "Documents/right-del.txt": "delete from right pane\n",
        "Music/right-only.txt": "rename in right pane\n",
    }
    with running(tmp_path, files=fixture, gvfs=True) as explorer:
        docs = explorer.home / "Documents"
        music = explorer.home / "Music"
        explorer.go(docs)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "left-keep.txt") is not None)
        assert explorer.wait(lambda: row(explorer, "right-del.txt") is not None)

        # Select a file in the left pane, then open the right split pane.
        select(explorer, "left-keep")
        explorer.key("e", "ctrl-shift")
        assert explorer.wait(lambda: explorer.has("Close split pane")), "Split pane did not open"
        # Wait until both panes have listed Documents so right-del.txt is visible in the right pane too.
        assert explorer.wait(
            lambda: len([n for n in explorer.starting("right-del.txt") if n["role"] in explorer_driver.ROW_ROLES]) >= 2
        ), "Right split pane did not finish listing Documents"

        # Select a different file in the active right pane and press Delete.
        select(explorer, "right-del")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S), (
            f"Delete dialog did not open: {explorer.titles()}"
        )
        dialog_labels = [str(b.get("text", "")) for b in explorer.boxes() if b.get("window") == "Delete item"]
        dialog_text = "\n".join(dialog_labels)
        assert "right-del.txt" in dialog_text, f"Delete dialog targeted wrong item: {dialog_text!r}"
        assert "left-keep.txt" not in dialog_text, f"Delete dialog targeted left pane item: {dialog_text!r}"
        explorer.key("Return")
        assert explorer.wait(lambda: not (docs / "right-del.txt").exists()), "Right pane file was not deleted"
        assert (docs / "left-keep.txt").is_file(), "Left pane file was wrongly deleted"

        # Navigate the active right pane via Ctrl+L and verify window chrome + Ctrl+Shift+N target Music.
        explorer.go(music)
        wait_title(explorer, "Music")
        assert explorer.wait(lambda: row(explorer, "right-only.txt") is not None)
        explorer.key("n", "ctrl-shift")
        assert explorer.wait(lambda: explorer.editing("New folder")), "New folder rename entry did not appear"
        explorer.type("RightCreated")
        explorer.key("Return")
        assert explorer.wait((music / "RightCreated").is_dir), "New folder was not created in right pane"
        assert not (docs / "RightCreated").exists(), "New folder leaked into left pane folder"
        assert not (docs / "New folder").exists(), "Unnamed new folder leaked into left pane folder"

        # Rename a file in the active right pane via F2.
        select(explorer, "right-only")
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("right-only.txt")), "Rename entry did not appear in right pane"
        explorer.type("right-renamed")
        explorer.key("Return")
        assert explorer.wait((music / "right-renamed.txt").is_file), "Right pane file was not renamed"
        assert not (music / "right-only.txt").exists(), "Old filename still exists in right pane"

        # Clicking between panes updates the active pane and window chrome immediately.
        click(explorer, name_box(explorer, "left-other.txt"))
        wait_title(explorer, "Documents")
        click(explorer, name_box(explorer, "RightCreated"))
        wait_title(explorer, "Music")

        # Closing the split pane restores window title & chrome immediately back to the left pane (Documents).
        explorer.key("e", "ctrl-shift")
        assert explorer.wait(lambda: not explorer.has("Close split pane")), "Split pane did not close"
        wait_title(explorer, "Documents")
