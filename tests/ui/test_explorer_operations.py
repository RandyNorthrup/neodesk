# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's file operations and failures, driven from outside (AC-FILES-1-3, AC-FILES-1-11).

A copy pasted into a folder with a name clash asks in the conflict dialog, shows in the status center, and Ctrl+Z
undoes it; a cancelled copy leaves no part of a file; a full drive, a garbled state file and GVfs going away are
each survived with a message and a window that still answers. The engine underneath (chunked copy, cancel within a
chunk, a drive pulled mid-copy, ENOSPC) is proven on its own in tests/integration/test_explorer_operations.py.
"""

import contextlib
import os
import pwd
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.ui import explorer_driver, fuse_stick, shell_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.shell_driver import wait_for
from tests.ui.test_explorer import delete_box, focused, gio, row, select, wait_title
from tests.ui.test_explorer_dnd import drag_onto
from tests.ui.test_explorer_look import origin

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SMALL_FILES = 300
LOAD_FILES = 5000
HUGE_BYTES = 20 * 1024**3  # copied at disk speed it takes seconds; a cancel lands well within
LOAD_FILE_BYTES = 400 * 1024  # 5 000 of them: AC-FILES-1-3's 2 GB
MIB = 1024 * 1024
STICK_MIB = 4
STICK_LOAD = 900 * MIB  # over a minute at the stick's speed
STICK_SECONDS = 240 * MIB  # some twenty seconds of it: a copy that is let go to its end
STICK_FILES = 2000
TEMPORARY_PREFIX = ".explorer-part-"  # copy.rs: a file being copied
BWRAP = shutil.which("bwrap") or "/usr/bin/bwrap"
UNSHARE = shutil.which("unshare") or "/usr/bin/unshare"
# Where udisks2 mounts a user's stick (/run/media/$USER/LABEL), and so where GIO shows a mount as a drive whatever
# folder the test runs in: g_unix_mount_entry_guess_should_display (gio/gunixmounts.c) hides any mount with "/." in its
# path (the test folder may be under ~/.cache) and otherwise shows only those in /media/, /run/media/$USER/ or the home.
RUN = Path("/run")
MEDIA = RUN / "media" / pwd.getpwuid(os.getuid()).pw_name
READY = ".ready"  # beside what pulls the stick out: there while the stick is
DIALOG_STOPS = 12  # more than a dialog has
DIALOG_TIMEOUT_S = 30.0
COPY_TIMEOUT_S = 120.0


def batch(home: Path) -> None:
    folder = home / "Documents" / "batch"
    folder.mkdir(parents=True)
    for i in range(SMALL_FILES):
        (folder / f"file-{i:03}.txt").write_text(f"file {i}\n", encoding="utf-8")
    (home / "Documents" / "dest").mkdir()
    (home / "Documents" / "dest" / "file-001.txt").write_text("already here\n", encoding="utf-8")


CANNOT_BE_DONE = "This action cannot be done"  # resw ErrorDialogThisActionCannotBeDone


def failure_told(explorer: Explorer, words: str) -> bool:
    """Whether the failure dialog is open saying ``words``."""
    return CANNOT_BE_DONE in explorer.titles() and any(
        words in str(n["name"]) and n["showing"] for n in explorer.shell.tree()
    )


def says_all(explorer: Explorer, words: tuple[str, ...]) -> bool:
    """Whether every one of ``words`` is in a showing node, in one reading of the tree."""
    names = [str(n["name"]) for n in explorer.shell.tree() if n["showing"]]
    return all(any(w in name for name in names) for w in words)


def status_center_says(explorer: Explorer, words: str) -> bool:
    if not explorer.has("Clear completed"):
        explorer.act("Status center")
        explorer.wait(lambda: explorer.has("Clear completed"), 5.0)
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


def tab_to_control(explorer: Explorer, name: str) -> None:
    """Tab to the control called ``name`` in a dialog."""
    for _ in range(DIALOG_STOPS):
        if focused(explorer)[1] == name:
            return
        explorer.key("Tab")
    msg = f"Tab does not reach {name}: {focused(explorer)}"
    raise AssertionError(msg)


def test_undoing_a_copy_can_recycle_the_copies(tmp_path: Path) -> None:
    """Files' prompt ticks "Permanently delete"; what is unticked goes to the Recycle Bin (FilesystemHelpers.cs)."""
    with running(tmp_path, prepare=batch, gvfs=True) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("c", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        copy = documents / "dest" / "notes.md"
        assert explorer.wait(copy.exists)
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None)
        explorer.key("z", "ctrl")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S)
        ticked = [
            n["checked"] for n in explorer.shell.tree() if (n["name"], n["role"]) == ("Permanently delete", "check box")
        ]
        assert ticked == [True], "as in Files"
        tab_to_control(explorer, "Permanently delete")
        explorer.key("space")
        assert explorer.wait(
            lambda: any(
                (n["name"], n["role"], n["checked"]) == ("Permanently delete", "check box", False)
                for n in explorer.shell.tree()
            )
        )
        tab_to_control(explorer, "Delete")
        explorer.key("Return")
        assert explorer.wait(lambda: not copy.exists())
        assert explorer.wait(lambda: str(copy) in gio(explorer, "trash", "--list")), "it is in the Recycle Bin"


def test_where_there_is_no_bin_the_prompt_says_so(tmp_path: Path) -> None:
    """In the Recycle Bin itself: "Permanently delete" is ticked and cannot be unticked (Files: canBeSentToBin)."""
    with running(tmp_path, gvfs=True) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: not (explorer.home / "Documents" / "notes.md").exists())
        explorer.go("Recycle Bin")
        wait_title(explorer, "Recycle Bin")
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None)
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S)

        assert explorer.wait(lambda: delete_box(explorer) == (False, True)), "ticked, and cannot be unticked"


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
        assert explorer.wait(
            lambda: sum(1 for p in dest.iterdir() if not p.name.startswith(TEMPORARY_PREFIX)) == LOAD_FILES,
            COPY_TIMEOUT_S,
        )
        assert explorer.wait(
            lambda: status_center_says(explorer, f'Copied {LOAD_FILES:,} items to "dest"'), COPY_TIMEOUT_S
        )
        # a finished card shows only its icon, header and Clear (StatusCenter.xaml: the progress panel is shown
        # while the job runs), so the whole 2 GB is checked on disk
        assert all(p.stat().st_size == LOAD_FILE_BYTES for p in dest.iterdir())


def huge(home: Path) -> None:
    """A file too large to copy before a cancel lands: sparse, so making it costs nothing.

    Btrfs copies a file of any size at once, by sharing its blocks, but not into a folder without copy-on-write. Where
    there is no such thing, chattr only says so.
    """
    (home / "Documents" / "dest").mkdir(parents=True, exist_ok=True)
    nocow = ["/usr/bin/chattr", "+C", str(home / "Documents" / "dest")]
    subprocess.run(nocow, check=False, capture_output=True)  # noqa: S603 - the test's own folder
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
            # the card's chevron shows the speed graph (StatusCenter.xaml); /tmp's quota is reached within seconds
            # of this copy, so the progress and the speed are read together and the copy is cancelled at once
            assert explorer.act("Speed graph")
            assert explorer.wait(lambda: says_all(explorer, ("processed", "Speed:"))), "progress and speed are shown"
            assert explorer.act("More options...")  # its menu's Cancel (StatusCenter.xaml's MoreOptionsButton)
            assert explorer.wait(lambda: explorer.has("Cancel", "menu item"))
            assert explorer.act("Cancel", "menu item")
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


def on_a_stick(stick: Path, pull: Path, then: str = "") -> list[str]:
    """File Explorer in a mount namespace where ``stick`` is a slow USB stick, pulled out once ``pull`` is there.

    The stick is ``fuse_stick.py`` in the user's own namespace (no root). File Explorer runs as the user, on the
    session's buses and display. ``then`` is shell run once the stick is there, before File Explorer (``$2``: the
    stick): only that namespace may use the stick. A stick in :data:`MEDIA` has its folder made there, on the
    namespace's own ``/run`` (only root may make one in the machine's; File Explorer's runtime folder is the
    session's, not in ``/run``). :func:`stick_gone` tells when it has been pulled out and its process has ended.
    """
    in_media = stick.is_relative_to(MEDIA)
    media = f'mount -t tmpfs -o mode=0755 media {RUN} && mkdir -p "$2" || exit 1; ' if in_media else ""
    script = (
        f'{media}"$0" "$1" "$2" "$3" "$3{READY}" & '
        f'n=0; while [ ! -e "$3{READY}" ]; do [ $n -lt 600 ] || exit 1; sleep 0.05; n=$((n + 1)); done; '
        f'{then}exec "$4" --user --map-user=$5 --map-group=$6 "$7" --open'
    )
    return [
        UNSHARE, "--user", "--map-root-user", "--mount", "sh", "-c", script,
        sys.executable, str(Path(fuse_stick.__file__)), str(stick), str(pull),
        UNSHARE, str(os.getuid()), str(os.getgid()), str(explorer_driver.BINARY),
    ]  # fmt: skip


def stick_gone(pull: Path) -> bool:
    """The stick of :func:`on_a_stick` pulled out with ``pull`` is unmounted and its process is ending."""
    return not pull.with_name(pull.name + READY).exists()


@contextlib.contextmanager
def with_a_stick(
    tmp_path: Path, payload: Callable[[Path], None], *, gvfs: bool = False, kind: str = "fuse"
) -> Iterator[tuple[Explorer, Path, Path]]:
    """File Explorer with a stick (yielded with what pulls it out), ``payload`` copied and being pasted on it.

    ``kind`` is the stick's type in the mount table: "fuse.vfat" makes it a FAT drive.
    """
    stick, pull = tmp_path / "media" / "stick", tmp_path / "pull"
    stick.mkdir(parents=True)

    def put(home: Path) -> None:
        payload(home / "Documents")

    try:
        env = {fuse_stick.KIND: kind}
        with running(tmp_path, prepare=put, command=on_a_stick(stick, pull), gvfs=gvfs, extra_env=env) as explorer:
            explorer.go(explorer.home / "Documents")
            wait_title(explorer, "Documents")
            select(explorer, "payload")
            explorer.key("c", "ctrl")
            explorer.go(stick)
            wait_title(explorer, "stick")
            explorer.key("v", "ctrl")
            yield explorer, stick, pull
    finally:
        pull.touch()  # the stick's process ends
        wait_for(lambda: not stick.exists(), DIALOG_TIMEOUT_S)


FAT_LARGEST = 2**32 - 1  # filesystems.rs: four gibibytes less a byte


def too_large_for_fat(documents: Path) -> None:
    folder = documents / "payload"
    folder.mkdir()
    with (folder / "film.bin").open("wb") as out:
        out.truncate(FAT_LARGEST + 1)  # sparse: nothing is written until it is copied
    (folder / "note.txt").write_text("small\n", encoding="utf-8")


def test_a_file_too_large_for_a_fat_drive_is_listed(tmp_path: Path) -> None:
    """OPS-14: FileTooLargeDialog lists what FAT cannot hold; the rest is copied."""
    with with_a_stick(tmp_path, too_large_for_fat, kind="fuse.vfat") as (explorer, stick, _pull):
        title = "The following items are too large to be copied to this drive"
        assert explorer.wait(lambda: title in explorer.titles(), COPY_TIMEOUT_S), explorer.titles()
        payload = explorer.home / "Documents" / "payload"
        assert explorer.has(str(payload / "film.bin")), "the file is listed by its path"
        assert not explorer.has(str(payload / "note.txt")), "only what is too large"
        explorer.key("Return")
        assert explorer.wait(lambda: title not in explorer.titles())
        explorer.go(stick / "payload")  # the stick is File Explorer's alone (its mount namespace)
        wait_title(explorer, "payload")
        assert explorer.wait(lambda: row(explorer, "note.txt") is not None), "the rest is copied"
        assert row(explorer, "film.bin") is None


def one_folder(documents: Path) -> None:
    (documents / "payload").mkdir()
    (documents / "payload" / "inside.txt").write_text("x\n", encoding="utf-8")


def rename_to(explorer: Explorer, name: str, typed: str) -> None:
    select(explorer, name)
    explorer.key("F2")
    assert explorer.wait(lambda: explorer.editing(name))
    explorer.key("a", "ctrl")
    explorer.type(typed)
    explorer.key("Return")


def test_windows_names_only_on_windows_drives(tmp_path: Path) -> None:
    """OPS-12: "a:b" is a name on a Linux drive; on a FAT one Files' rule refuses it."""
    with with_a_stick(tmp_path, one_folder, kind="fuse.vfat") as (explorer, stick, _pull):
        assert explorer.wait(lambda: status_center_says(explorer, 'Copied 1 item to "stick"'), COPY_TIMEOUT_S)
        explorer.key("Escape")
        assert explorer.wait(lambda: not explorer.has("Clear completed")), "the status center closes"
        explorer.go(stick)
        wait_title(explorer, "stick")
        assert explorer.wait(lambda: row(explorer, "payload") is not None)
        rename_to(explorer, "payload", "a:b")
        said = "The name must not contain the following characters"
        assert explorer.wait(lambda: any(said in str(n["name"]) for n in explorer.shell.tree()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: row(explorer, "payload") is not None), "not renamed"
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        rename_to(explorer, "payload", "a:b")
        assert explorer.wait((documents / "a:b").exists), "a Linux drive takes it"


def small_files(documents: Path) -> None:
    folder = documents / "payload"
    folder.mkdir()
    for i in range(STICK_FILES):
        (folder / f"part-{i:04}.bin").write_bytes(b"x" * 4096)


def large_file(documents: Path) -> None:
    with (documents / "payload.bin").open("wb") as out:
        out.truncate(STICK_LOAD)  # fits the stick: it is the pulling out that stops it


@pytest.mark.parametrize("payload", [large_file, small_files], ids=["one large file", "many small files"])
def test_a_drive_pulled_during_a_copy_is_told(tmp_path: Path, payload: Callable[[Path], None]) -> None:
    with with_a_stick(tmp_path, payload) as (explorer, stick, pull):
        assert explorer.wait(lambda: status_center_says(explorer, 'Copying 1 item to "stick"'), COPY_TIMEOUT_S)
        assert explorer.wait(lambda: status_center_says(explorer, "processed"))
        pull.touch()
        # the card has Files' failed header only; what went wrong is told in a dialog (jobs.rs: tell_failure)
        told = "stick is no longer available"
        assert explorer.wait(lambda: failure_told(explorer, told), DIALOG_TIMEOUT_S), "; ".join(
            str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "label"
        )
        explorer.key("Return")
        assert explorer.wait(lambda: CANNOT_BE_DONE not in explorer.titles())
        assert explorer.wait(lambda: status_center_says(explorer, 'Error copying 1 item to "stick"'))
        assert not status_center_says(explorer, 'Copying 1 item to "stick"'), "the job ended"
        assert explorer.request("ping") == {"ok": True}
        assert not stick.exists(), "nothing is written where the drive was"
        explorer.key("Escape")
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None), "the window still works"


def test_what_the_recycle_bin_refuses_is_offered_to_be_deleted(tmp_path: Path) -> None:
    """A drive that looks as if it had a Recycle Bin, and has none: nothing is deleted without asking again."""
    with with_a_stick(tmp_path, small_files) as (explorer, stick, _pull):
        assert explorer.wait(lambda: status_center_says(explorer, 'Copied 1 item to "stick"'), COPY_TIMEOUT_S)
        explorer.key("Escape")
        explorer.go(stick)
        wait_title(explorer, "stick")
        select(explorer, "payload")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        offered = explorer.wait(lambda: "Delete permanently" in explorer.titles(), DIALOG_TIMEOUT_S)
        assert offered, "it is offered to be deleted permanently"
        explorer.key("Return")
        assert explorer.wait(lambda: row(explorer, "payload") is None, DIALOG_TIMEOUT_S), "and is"


def test_gvfs_killed_during_a_copy_leaves_the_copy_and_the_window_working(tmp_path: Path) -> None:
    """``gvfsd`` and its back ends go while a copy runs: it goes on, the window answers, the Recycle Bin says so."""

    def seconds(documents: Path) -> None:
        with (documents / "payload.bin").open("wb") as out:
            out.truncate(STICK_SECONDS)

    ring = "Status center progress ring"
    with with_a_stick(tmp_path, seconds, gvfs=True) as (explorer, stick, _pull):
        copying, copied = 'Copying 1 item to "stick"', 'Copied 1 item to "stick"'
        assert explorer.wait(lambda: status_center_says(explorer, copying), COPY_TIMEOUT_S)
        explorer_driver.stop_gvfs(explorer.daemons)
        assert status_center_says(explorer, copying), "gvfs went while the copy was under way"
        assert explorer.has(ring), "the button shows that something runs"
        assert explorer.request("ping") == {"ok": True}
        assert explorer.wait(lambda: status_center_says(explorer, copied), COPY_TIMEOUT_S), "the copy went on"
        explorer.key("Escape")
        assert explorer.wait(lambda: not explorer.has("Clear completed"))
        assert explorer.has(ring), "the ring stays until the status center is opened (ShowProgressRing)"
        assert explorer.act("Status center")
        assert explorer.wait(lambda: not explorer.has(ring)), "opened with nothing running or failed: the icon"
        explorer.key("Escape")
        explorer.go("Recycle Bin")
        told = "The Recycle Bin is not available"
        assert explorer.wait(lambda: any(told in str(n["name"]) for n in explorer.shell.tree()))
        explorer.go(stick)
        wait_title(explorer, "stick")
        assert explorer.wait(lambda: row(explorer, "payload.bin") is not None), "the copy is there"


def test_a_copy_to_a_stick_shows_progress_and_is_undone(tmp_path: Path) -> None:
    """AC-FILES-1-3's USB stick, as far as a test can: another, slow filesystem that cannot clone or copy in kernel."""
    with with_a_stick(tmp_path, small_files) as (explorer, stick, _pull):
        assert explorer.wait(lambda: status_center_says(explorer, 'Copying 1 item to "stick"'), COPY_TIMEOUT_S)
        assert explorer.wait(lambda: status_center_says(explorer, 'Copied 1 item to "stick"'), COPY_TIMEOUT_S)
        explorer.key("Escape")
        # what is on the stick can be seen only in its namespace: File Explorer itself says
        explorer.go(stick / "payload")
        wait_title(explorer, "payload")
        assert explorer.wait(lambda: explorer.has(f"{STICK_FILES:,} items", "label"), COPY_TIMEOUT_S)
        explorer.key("Up", "alt")
        wait_title(explorer, "stick")
        explorer.key("z", "ctrl")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S), "Files asks first"
        explorer.key("Return")
        assert explorer.wait(lambda: explorer.has("0 items", "label"), COPY_TIMEOUT_S), "Ctrl+Z undoes the copy"


def test_a_full_drive_stops_the_copy_with_windows_message(tmp_path: Path) -> None:
    stick = tmp_path / "stick"
    stick.mkdir()

    def payload(home: Path) -> None:
        (home / "Documents" / "large.bin").write_bytes(b"\1" * (2 * STICK_MIB * MIB))

    # the stick: a small tmpfs in a private mount namespace (the user's own namespace, no root); File Explorer runs
    # in it as the same user, so its buses and display are the session's
    command = [
        BWRAP, "--dev-bind", "/", "/", "--size", str(STICK_MIB * MIB), "--tmpfs", str(stick),
        "--", str(explorer_driver.BINARY), "--open",
    ]  # fmt: skip
    with running(tmp_path, prepare=payload, command=command) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "large")
        explorer.key("c", "ctrl")
        explorer.go(stick)
        wait_title(explorer, "stick")
        explorer.key("v", "ctrl")
        told = "There is not enough space"
        assert explorer.wait(lambda: failure_told(explorer, told), COPY_TIMEOUT_S)
        assert explorer.request("ping") == {"ok": True}
        explorer.key("Return")  # the message's OK
        assert explorer.wait(lambda: CANNOT_BE_DONE not in explorer.titles())
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")


# The Hidden attribute goes with the item (decision Q12, PROP-03; found in the live check of 97474f9) ──────────────
# On Windows Hidden is the file's own attribute: a rename or move keeps it and CopyFile copies it. On a Linux drive it
# is the name in the folder's `.hidden`, which File Explorer carries.

HIDDEN_LIST = ".hidden"


def listed(folder: Path) -> str | None:
    """The folder's `.hidden` list, or None when it has none."""
    try:
        return (folder / HIDDEN_LIST).read_text(encoding="utf-8")
    except FileNotFoundError:
        return None


def hidden_notes(home: Path) -> None:
    """notes.md hidden by its folder's list, a folder to put it in, and hidden items shown so it can be selected."""
    documents = home / "Documents"
    (documents / HIDDEN_LIST).write_text("notes.md\n", encoding="utf-8")
    (documents / "dest").mkdir()
    config = home / ".config" / "neodesk" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[explorer]\nshow_hidden_items = true\n", encoding="utf-8")


def to_documents(explorer: Explorer) -> Path:
    documents = explorer.home / "Documents"
    explorer.go(documents)
    wait_title(explorer, "Documents")
    assert explorer.wait(lambda: row(explorer, "notes.md") is not None), "hidden items are shown"
    return documents


def hidden_items_off(explorer: Explorer) -> None:
    """Ctrl+H: hidden items are no longer shown (the setting starts on in these scenarios)."""
    assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
    explorer.key("h", "ctrl")


def test_f2_keeps_a_hidden_item_hidden_under_its_new_name(tmp_path: Path) -> None:
    with running(tmp_path, prepare=hidden_notes) as explorer:
        documents = to_documents(explorer)
        rename_to(explorer, "notes.md", "notes2.md")
        assert explorer.wait((documents / "notes2.md").exists)
        assert explorer.wait(lambda: listed(documents) == "notes2.md\n"), listed(documents)
        hidden_items_off(explorer)
        assert explorer.wait(lambda: row(explorer, "notes2.md") is None), "the renamed item is hidden"
        (documents / "notes.md").write_text("a new one\n", encoding="utf-8")
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None), "the old name hides nothing"


def test_a_hidden_item_cut_and_pasted_into_a_folder_is_hidden_there(tmp_path: Path) -> None:
    with running(tmp_path, prepare=hidden_notes) as explorer:
        documents = to_documents(explorer)
        select(explorer, "notes")
        explorer.key("x", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        dest = documents / "dest"
        assert explorer.wait((dest / "notes.md").exists, COPY_TIMEOUT_S)
        assert explorer.wait(lambda: listed(dest) == "notes.md\n"), listed(dest)
        assert listed(documents) is None, "no stale entry where it was"
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None)
        explorer.key("h", "ctrl")
        assert explorer.wait(lambda: row(explorer, "notes.md") is None), "hidden where it went"


def test_a_hidden_item_copied_into_a_folder_is_hidden_there_too(tmp_path: Path) -> None:
    with running(tmp_path, prepare=hidden_notes) as explorer:
        documents = to_documents(explorer)
        select(explorer, "notes")
        explorer.key("c", "ctrl")
        explorer.go(documents / "dest")
        wait_title(explorer, "dest")
        explorer.key("v", "ctrl")
        dest = documents / "dest"
        assert explorer.wait((dest / "notes.md").exists, COPY_TIMEOUT_S)
        assert explorer.wait(lambda: listed(dest) == "notes.md\n"), listed(dest)
        assert listed(documents) == "notes.md\n", "the source stays hidden"
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None)
        explorer.key("h", "ctrl")
        assert explorer.wait(lambda: row(explorer, "notes.md") is None), "the copy is hidden"


def test_a_hidden_item_moved_to_another_drive_is_hidden_there(tmp_path: Path) -> None:
    """A move across filesystems is a copy and a delete: the attribute goes with it all the same."""
    stick = tmp_path / "stick"
    stick.mkdir()
    # a second filesystem: a tmpfs in a private mount namespace (the user's own, no root), as in the full-drive test
    command = [
        BWRAP, "--dev-bind", "/", "/", "--size", str(STICK_MIB * MIB), "--tmpfs", str(stick),
        "--", str(explorer_driver.BINARY), "--open",
    ]  # fmt: skip
    with running(tmp_path, prepare=hidden_notes, command=command) as explorer:
        documents = to_documents(explorer)
        select(explorer, "notes")
        explorer.key("x", "ctrl")
        explorer.go(stick)
        wait_title(explorer, "stick")
        explorer.key("v", "ctrl")
        assert explorer.wait(lambda: not (documents / "notes.md").exists(), COPY_TIMEOUT_S), "moved"
        assert listed(documents) is None, "no stale entry where it was"
        assert explorer.wait(lambda: row(explorer, "notes.md") is not None), "it is on the stick"
        explorer.key("h", "ctrl")
        # the stick is File Explorer's alone (its mount namespace): what it lists is what the stick's list hides
        assert explorer.wait(lambda: row(explorer, "notes.md") is None), "hidden on the stick"


# ── A listed folder's own date after an operation inside it (VIEW-02, seen live 2026-12-01) ──────────────────────

STALE_S = 3 * 3600 + 300  # "3 hours ago": Inbox's date before anything is done in it
STALE = "3 hours ago"
JUST_NOW = "Now"  # a date under a second old (dates.rs)
OLD_S = 5 * 86400  # the other items' ("5 days ago" or a date): never mistaken for Inbox's
LIVE_TITLE = "live - File Explorer"
SHOTS = Path(os.environ["NEODESK_SHOTS"]) if os.environ.get("NEODESK_SHOTS") else None


def a_live_folder(home: Path) -> None:
    """`live` holds a file and the folder Inbox (with a file), Inbox last written three hours ago."""
    live = home / "Documents" / "live"
    inbox = live / "Inbox"
    inbox.mkdir(parents=True)
    (live / "memo.txt").write_text("memo\n", encoding="utf-8")
    (inbox / "old.txt").write_text("old\n", encoding="utf-8")
    now = time.time()
    for path in (live / "memo.txt", inbox / "old.txt"):
        os.utime(path, (now - OLD_S, now - OLD_S))
    os.utime(inbox, (now - STALE_S, now - STALE_S))


def is_date(text: str) -> bool:
    """Whether ``text`` is one of Files' relative dates ("Now", "5 seconds ago", "3 hours ago"; `dates.rs`)."""
    return text == JUST_NOW or text.endswith(" ago")


def just_written(text: str) -> bool:
    """Whether the relative date ``text`` is within the last minute."""
    return text in {JUST_NOW, "1 second ago"} or text.endswith(" seconds ago")


def dates_shown(explorer: Explorer) -> list[str]:
    """The relative dates `live`'s list shows."""
    return [
        str(b["text"])
        for b in explorer.boxes()
        if b["window"] == LIVE_TITLE and b["node"] == "label" and is_date(str(b["text"] or ""))
    ]


def page_tabs(explorer: Explorer) -> list[str]:
    """The window's tabs."""
    return [str(n["name"]) for n in explorer.shell.tree() if n["role"] == "page tab"]


def in_a_second_tab(explorer: Explorer, folder: Path, act: Callable[[], None]) -> None:
    """Open `folder` in a new tab, do `act` there, and come back to the first tab."""
    explorer.key("t", "ctrl")
    assert explorer.wait(lambda: len(page_tabs(explorer)) == 2), page_tabs(explorer)
    explorer.go(folder)
    wait_title(explorer, folder.name)
    assert explorer.wait(lambda: row(explorer, "old.txt") is not None or row(explorer, "memo.txt") is not None)
    act()
    first = next(n for n in explorer.shell.tree() if n["role"] == "page tab" and str(n["name"]).startswith("live"))
    x, y, w, h = shell_driver.extents(first)
    left, top = origin(explorer, f"{folder.name} - File Explorer")
    explorer.shell.click(left + x + w / 3, top + y + h / 2)  # its tab, as a user goes back to it
    if SHOTS:
        explorer.shell.save_screen(SHOTS / "view02-back.png")
    wait_title(explorer, "live")


@pytest.mark.parametrize("operation", ["paste-into", "drop-onto", "cut-out", "new-folder-inside", "rename-inside"])
def test_a_listed_folder_shows_its_new_date_after_an_operation_in_it(tmp_path: Path, operation: str) -> None:
    """Inbox, listed in `live`, shows its new Date modified once File Explorer has changed what is in it.

    Windows reports a subfolder's last write to the folder it is in (Files watches with `ReadDirectoryChangesW` and
    `FILE_NOTIFY_CHANGE_LAST_WRITE`, `ShellViewModel.cs` 2948); inotify does not, so File Explorer tells its open
    folders what each of its operations changed (`operations::Touched`): a job's destination and sources' folders, an
    operation done at once's folder. Seen live (2026-12-01): after Ctrl+Shift+V into Inbox it still said "1 hour ago".
    """
    with running(tmp_path, prepare=a_live_folder) as explorer:
        live = explorer.home / "Documents" / "live"
        inbox = live / "Inbox"
        explorer.go(live)
        wait_title(explorer, "live")
        assert explorer.wait(lambda: STALE in dates_shown(explorer)), dates_shown(explorer)
        if operation == "paste-into":  # a job into the folder (PasteItemToSelectionAction)
            select(explorer, "memo")
            explorer.key("c", "ctrl")
            select(explorer, "Inbox")
            explorer.key("v", "ctrl-shift")
            assert explorer.wait((inbox / "memo.txt").exists)
        elif operation == "drop-onto":  # a drop on the folder's row moves into it (OPS-16)
            drag_onto(explorer, "memo.txt", "Inbox", ("Move to Inbox", ""))
            assert explorer.wait((inbox / "memo.txt").exists)
        elif operation == "cut-out":  # a job out of it: cut inside it, pasted in `live`

            def cut() -> None:
                select(explorer, "old")
                explorer.key("x", "ctrl")

            in_a_second_tab(explorer, inbox, cut)
            explorer.key("v", "ctrl")
            assert explorer.wait((live / "old.txt").exists)
        elif operation == "new-folder-inside":  # done at once, from inside it

            def new_folder() -> None:
                explorer.key("n", "ctrl-shift")
                assert explorer.wait((inbox / "New folder").is_dir)
                explorer.key("Escape")  # the new folder's name is not changed

            in_a_second_tab(explorer, inbox, new_folder)
        else:  # rename-inside: done at once, from inside it

            def rename() -> None:
                select(explorer, "old")
                explorer.key("F2")
                assert explorer.wait(lambda: explorer.editing("old.txt"))
                explorer.type("renamed")
                explorer.key("Return")
                assert explorer.wait((inbox / "renamed.txt").exists)

            in_a_second_tab(explorer, inbox, rename)
        assert explorer.wait(lambda: STALE not in dates_shown(explorer)), f"Inbox still says {STALE!r}"
        assert row(explorer, "Inbox") is not None, "Inbox is still listed"
        assert any(just_written(text) for text in dates_shown(explorer)), dates_shown(explorer)
        if SHOTS:
            explorer.shell.save_screen(SHOTS / f"view02-{operation}.png")
