# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer superpowers: Spacebar Quick Look (text & image) and Dual-Pane Split View (Ctrl+Shift+E)."""

import shutil
import struct
import zlib
from pathlib import Path

import pytest

from tests.ui import explorer_driver
from tests.ui.explorer_driver import explorer_built, running
from tests.ui.test_explorer import DIALOG_TIMEOUT_S, row, select, wait_title
from tests.ui.test_explorer_operations import COPY_TIMEOUT_S, status_center_says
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


def _write_repeated_deflate_zip(path: Path, count: int, entry_mb: int) -> None:
    """Write a valid PKZIP containing `count` entries of `entry_mb` MiB zeroes by compressing once (~0.8s)."""
    chunk = b"\x00" * (4 * 1024 * 1024)
    comp = zlib.compressobj(1, zlib.DEFLATED, -15)
    crc = 0
    payload = bytearray()
    for _ in range(entry_mb // 4):
        crc = zlib.crc32(chunk, crc)
        payload.extend(comp.compress(chunk))
    payload.extend(comp.flush())
    crc &= 0xFFFFFFFF
    uncomp_size = entry_mb * 1024 * 1024
    comp_size = len(payload)
    central = bytearray()
    with path.open("wb") as out:
        for i in range(count):
            name = f"part-{i:02d}.bin".encode()
            offset = out.tell()
            out.write(
                struct.pack("<IHHHHHIIIHH", 0x04034B50, 20, 0, 8, 0, 0, crc, comp_size, uncomp_size, len(name), 0)
            )
            out.write(name)
            out.write(payload)
            central.extend(
                struct.pack(
                    "<IHHHHHHIIIHHHHHII",
                    0x02014B50,
                    20,
                    20,
                    0,
                    8,
                    0,
                    0,
                    crc,
                    comp_size,
                    uncomp_size,
                    len(name),
                    0,
                    0,
                    0,
                    0,
                    0,
                    offset,
                )
            )
            central.extend(name)
        cd_offset = out.tell()
        out.write(central)
        out.write(struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, count, count, len(central), cd_offset, 0))


def _prepare_archive_cancel_fixture(home: Path) -> None:
    """Create a 2 GiB sparse file (0 disk blocks) and a small compressed ZIP that expands to 6 GiB."""
    docs = home / "Documents"
    docs.mkdir(parents=True, exist_ok=True)
    (docs / "note.txt").write_text("archive status center check\n", encoding="utf-8")
    big = docs / "huge-payload.bin"
    with big.open("wb") as fh:
        fh.truncate(2 * 1024 * 1024 * 1024)
    # 24 x 256 MiB (~27 MiB compressed, ~0.8s to build) keeps 7z busy long enough to observe & cancel cleanly
    # even on fast CI tmpfs runners; Cancel kills 7z within ~1s and deletes the staging folder immediately.
    _write_repeated_deflate_zip(docs / "huge.zip", count=24, entry_mb=256)


def test_archive_compress_and_extract_report_status_center_progress_and_cancel(tmp_path: Path) -> None:
    """Archive compress & extract report live Status Center cards and cancel cleanly without leftovers (#233)."""
    with running(tmp_path, prepare=_prepare_archive_cancel_fixture) as explorer:
        docs = explorer.home / "Documents"
        explorer.go(docs)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "note.txt") is not None)
        assert explorer.wait(lambda: row(explorer, "huge-payload.bin") is not None)
        assert explorer.wait(lambda: row(explorer, "huge.zip") is not None)

        try:
            # 1. Compress small file -> completion card appears in Status Center and ZIP is created.
            select(explorer, "note")
            explorer.key("F10", "shift")
            assert explorer.wait(lambda: explorer.has("Compress", "menu item"))
            assert explorer.act("Compress", "menu item")
            assert explorer.wait(lambda: explorer.has("Compress to ZIP", "menu item"))
            assert explorer.act("Compress to ZIP", "menu item")
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Compressed 1 item to "Documents"'), COPY_TIMEOUT_S
            )
            assert (docs / "note.zip").is_file()
            assert explorer.act("Status center")
            assert explorer.wait(lambda: not explorer.has("Clear completed"))

            # 2. Extract small archive -> completion card appears in Status Center and file is extracted.
            # Return focus from the Status Center button to the file list by clicking an unselected row first
            # (note.zip was already auto-selected by select_made, and clicking an already-selected name starts rename).
            assert explorer.wait(lambda: row(explorer, "note.zip") is not None)
            click(explorer, name_box(explorer, "report.txt"))
            select(explorer, "note.zip")
            explorer.key("F10", "shift")
            assert explorer.wait(lambda: explorer.has("Extract Here", "menu item"))
            assert explorer.act("Extract Here", "menu item")
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Extracted "note.zip" to "Documents"'), COPY_TIMEOUT_S
            )
            assert (docs / "note" / "note.txt").read_text(encoding="utf-8") == "archive status center check\n"
            assert explorer.act("Clear completed")
            assert explorer.act("Status center")
            assert explorer.wait(lambda: not explorer.has("Clear completed"))

            # 3. Compress 1 GiB sparse file -> live card appears -> Cancel terminates bsdtar & leaves no archive/temp.
            click(explorer, name_box(explorer, "huge-payload.bin"))
            explorer.key("F10", "shift")
            assert explorer.wait(lambda: explorer.has("Compress", "menu item"))
            assert explorer.act("Compress", "menu item")
            assert explorer.wait(lambda: explorer.has("Compress to ZIP", "menu item"))
            assert explorer.act("Compress to ZIP", "menu item")
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Compressing 1 item to "Documents"'), COPY_TIMEOUT_S
            )
            assert explorer.act("More options...")
            assert explorer.wait(lambda: explorer.act("Cancel", "menu item"))
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Canceled compressing 1 items to "Documents"'), COPY_TIMEOUT_S
            )
            assert not (docs / "huge-payload.zip").exists(), "partial ZIP archive left behind after cancel"
            assert not list(docs.glob(".neodesk-compress-*.tmp")), "temp archive file left behind after cancel"
            assert explorer.act("Clear completed")
            assert explorer.act("Status center")
            assert explorer.wait(lambda: not explorer.has("Clear completed"))

            # 4. Extract 6 GiB-uncompressed ZIP -> live card appears -> Cancel terminates 7z & deletes partial folder.
            click(explorer, name_box(explorer, "huge.zip"))
            explorer.key("F10", "shift")
            assert explorer.wait(lambda: explorer.has("Extract Here", "menu item"))
            assert explorer.act("Extract Here", "menu item")
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Extracting "huge.zip" to "Documents"'), COPY_TIMEOUT_S
            )
            assert explorer.act("More options...")
            assert explorer.wait(lambda: explorer.act("Cancel", "menu item"))
            assert explorer.wait(
                lambda: status_center_says(explorer, 'Canceled extracting "huge.zip" to "Documents"'), COPY_TIMEOUT_S
            )
            assert not (docs / "huge").exists(), "partial extraction folder left behind after cancel"
        finally:
            if (docs / "huge").exists():
                shutil.rmtree(docs / "huge", ignore_errors=True)
            for leftover in (docs / "huge-payload.zip", *docs.glob(".neodesk-compress-*.tmp")):
                leftover.unlink(missing_ok=True)
