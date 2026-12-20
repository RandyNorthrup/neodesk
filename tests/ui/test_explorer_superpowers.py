# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer superpowers: Spacebar Quick Look (text & image) and Dual-Pane Split View (Ctrl+Shift+E)."""

import struct
import zlib
from pathlib import Path

import pytest

from tests.ui.explorer_driver import explorer_built, running
from tests.ui.test_explorer import row, select, wait_title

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
