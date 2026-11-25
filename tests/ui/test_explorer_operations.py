"""File Explorer's file operations and failures, driven from outside (AC-FILES-1-3, AC-FILES-1-11).

A copy pasted into a folder with a name clash asks in the conflict dialog, shows in the status center, and Ctrl+Z
undoes it; a cancelled copy leaves no part of a file; a full drive, a garbled state file and GVfs going away are
each survived with a message and a window that still answers. The engine underneath (chunked copy, cancel within a
chunk, a drive pulled mid-copy, ENOSPC) is proven on its own in tests/integration/test_explorer_operations.py.
"""

import os
import shutil
from pathlib import Path

import pytest

from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import gio, row, select, wait_title

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SMALL_FILES = 300
LOAD_FILES = 5000
HUGE_BYTES = 20 * 1024**3  # copied at disk speed it takes seconds; a cancel lands well within
LOAD_FILE_BYTES = 400 * 1024  # 5 000 of them: AC-FILES-1-3's 2 GB
MIB = 1024 * 1024
STICK_MIB = 4
TEMPORARY_PREFIX = ".explorer-part-"  # copy.rs: a file being copied
UNSHARE = shutil.which("unshare") or "/usr/bin/unshare"
DIALOG_TIMEOUT_S = 30.0
COPY_TIMEOUT_S = 120.0


def batch(home: Path) -> None:
    folder = home / "Documents" / "batch"
    folder.mkdir(parents=True)
    for i in range(SMALL_FILES):
        (folder / f"file-{i:03}.txt").write_text(f"file {i}\n", encoding="utf-8")
    (home / "Documents" / "dest").mkdir()
    (home / "Documents" / "dest" / "file-001.txt").write_text("already here\n", encoding="utf-8")


def status_center_says(explorer: Explorer, words: str) -> bool:
    if not explorer.has("Clear completed"):
        explorer.act("Status center")
    return any(words in str(n["name"]) and n["showing"] for n in explorer.shell.tree())


def test_a_copy_asks_about_clashes_shows_in_the_status_center_and_is_undone(tmp_path: Path) -> None:
    with running(tmp_path, prepare=batch) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents / "batch")
        wait_title(explorer, "batch")
        assert explorer.wait(lambda: explorer.has(f"{SMALL_FILES} items", "label")), "the whole folder is listed"
        explorer.key("a", "ctrl")
        explorer.key("c", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        assert explorer.wait(lambda: any(t == "Conflicting file name" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        assert explorer.has("Generate new name"), "Files' three answers are offered"
        assert explorer.act("Continue")
        dest = documents / "dest"
        assert explorer.wait(lambda: len(list(dest.iterdir())) == SMALL_FILES + 1, COPY_TIMEOUT_S)
        assert (dest / "file-001.txt").read_text(encoding="utf-8") == "already here\n"
        assert (dest / "file-001 (1).txt").read_text(encoding="utf-8") == "file 1\n", "Keep both: Files' new name"
        assert explorer.wait(lambda: status_center_says(explorer, f'Copied {SMALL_FILES} items to "dest"'))
        # Ctrl+Z: Files asks before deleting the copies for good
        explorer.key("Escape")
        explorer.key("z", "ctrl")
        assert explorer.wait(lambda: any(t == "Delete items" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: sorted(p.name for p in dest.iterdir()) == ["file-001.txt"], COPY_TIMEOUT_S)


def load(home: Path) -> None:
    """AC-FILES-1-3's load: 2 GB in 5 000 files."""
    folder = home / "Documents" / "load"
    folder.mkdir(parents=True)
    (home / "Documents" / "dest").mkdir(parents=True, exist_ok=True)
    data = bytes(range(256)) * (LOAD_FILE_BYTES // 256)
    for i in range(LOAD_FILES):
        (folder / f"part-{i:04}.bin").write_bytes(data)


def test_two_gigabytes_in_five_thousand_files_are_copied_whole(tmp_path: Path) -> None:
    with running(tmp_path, prepare=load) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents / "load")
        wait_title(explorer, "load")
        assert explorer.wait(lambda: explorer.has(f"{LOAD_FILES:,} items", "label"), COPY_TIMEOUT_S)
        explorer.key("a", "ctrl")
        explorer.key("c", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        dest = documents / "dest"
        assert explorer.wait(lambda: len(list(dest.iterdir())) == LOAD_FILES, COPY_TIMEOUT_S)
        assert explorer.wait(lambda: status_center_says(explorer, f'Copied {LOAD_FILES:,} items to "dest"'))
        assert status_center_says(explorer, "1.91 GiB of 1.91 GiB processed"), "all 2 GB (1.91 GiB) were processed"
        assert all(p.stat().st_size == LOAD_FILE_BYTES for p in dest.iterdir())


def huge(home: Path) -> None:
    """A file too large to copy before a cancel lands: sparse, so making it costs nothing."""
    (home / "Documents" / "dest").mkdir(parents=True, exist_ok=True)
    with (home / "Documents" / "huge.bin").open("wb") as out:
        out.truncate(HUGE_BYTES)


def test_a_cancelled_copy_leaves_no_part_of_a_file(tmp_path: Path) -> None:
    with running(tmp_path, prepare=huge) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "huge")
        explorer.key("c", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        try:
            assert explorer.wait(lambda: status_center_says(explorer, 'Copying 1 item to "dest"'), COPY_TIMEOUT_S)
            assert explorer.wait(lambda: status_center_says(explorer, "processed")), "progress is shown"
            assert explorer.wait(lambda: status_center_says(explorer, "Speed: ")), "the speed is shown"
            assert explorer.act("Cancel")
            canceled = 'Canceled copying 1 item to "dest"'
            assert explorer.wait(lambda: status_center_says(explorer, canceled), COPY_TIMEOUT_S)
            assert list((documents / "dest").iterdir()) == [], "neither the file nor its temporary part is left"
        finally:
            for left in (documents / "dest").iterdir():  # a failed cancel must not leave gigabytes behind
                left.unlink()


# ── AC-FILES-1-11: failures ───────────────────────────────────────────────────────────────────────────────────────


def garbled_letters(home: Path) -> None:
    state = home / ".local" / "state" / "neodesk" / "explorer"
    state.mkdir(parents=True)
    (state / "drive-letters").write_bytes(b"C\tnot an id\tyesterday\n\xff\xfe")


def test_a_garbled_state_file_is_told_and_replaced(tmp_path: Path) -> None:
    with running(tmp_path, prepare=garbled_letters) as explorer:
        assert explorer.wait(lambda: any("drive letters" in str(n["name"]) for n in explorer.shell.tree()))
        explorer.key("Return")  # the message's OK
        assert explorer.wait(lambda: explorer.titles() == ["Home - File Explorer"]), "the message closed"
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        letters = explorer.home / ".local" / "state" / "neodesk" / "explorer" / "drive-letters"
        assert explorer.wait(lambda: letters.read_bytes().startswith(b"# File Explorer's drive letters"))
        assert explorer.request("ping") == {"ok": True}


def test_gvfs_going_away_leaves_a_message_and_a_working_window(tmp_path: Path) -> None:
    with running(tmp_path, gvfs=True) as explorer:
        explorer.go("Recycle Bin")
        wait_title(explorer, "Recycle Bin")
        assert gio(explorer, "trash", "--list") == ""
        explorer_driver.stop_gvfs(explorer.daemons)
        explorer.key("F5")
        assert explorer.wait(lambda: explorer.request("ping") == {"ok": True})
        told = "The Recycle Bin is not available"
        assert explorer.wait(lambda: any(told in str(n["name"]) and n["showing"] for n in explorer.shell.tree())), (
            f"the message: {sorted({str(n['name']) for n in explorer.shell.tree() if n['showing'] and n['name']})}"
        )
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None), "the window still works"


def test_a_full_drive_stops_the_copy_with_windows_message(tmp_path: Path) -> None:
    stick = tmp_path / "stick"
    stick.mkdir()

    def payload(home: Path) -> None:
        (home / "Documents" / "large.bin").write_bytes(b"\1" * (2 * STICK_MIB * MIB))

    # the stick: a small tmpfs in a private mount namespace (the user's own namespace, no root); File Explorer runs
    # in it as the same user, so its buses and display are the session's
    command = [
        UNSHARE, "--user", "--map-root-user", "--mount", "sh", "-c",
        f'mount -t tmpfs -o size={STICK_MIB}m stick "$0" && exec "$1" --user --map-user=$2 --map-group=$3 "$4" --open',
        str(stick), UNSHARE, str(os.getuid()), str(os.getgid()), str(explorer_driver.BINARY),
    ]  # fmt: skip
    with running(tmp_path, prepare=payload, command=command) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "large")
        explorer.key("c", "ctrl")
        explorer.go(stick)
        wait_title(explorer, "stick")
        explorer.key("v", "ctrl")
        assert explorer.wait(lambda: status_center_says(explorer, "There is not enough space"), COPY_TIMEOUT_S)
        assert explorer.request("ping") == {"ok": True}
        explorer.key("Escape")  # the status center closes
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
