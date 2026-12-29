# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's operations engine, run from outside on real trees, real failures and a real Recycle Bin.

AC-FILES-1-3 (copy with progress, cancel leaving no partial file, clash answers, undo), AC-FILES-1-4 (the shared
trash with original path and date, restore, a drive that cannot recycle) and AC-FILES-1-11's engine side (a full
disk, a drive pulled mid-copy, ``gvfsd`` killed: each a clear message, never a hang). The Recycle Bin is listed
through a private ``gvfsd`` on the test session's own bus, as File Explorer lists it in the real session.
"""

import contextlib
import filecmp
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.parse
from collections.abc import Iterator
from pathlib import Path

import pytest

from tests import idle, sandbox
from tests.integration import explorer_ops
from tests.integration.explorer_ops import last, ops_built, release_ops_built, run_ops, temporaries

pytestmark = [pytest.mark.integration, pytest.mark.usefixtures("ops_built")]
__all__ = ["ops_built", "release_ops_built"]

TREE_FILES = 5000
TREE_FOLDERS = 20
SMALL_BYTES = 4096
LARGE_FILES = 2
LARGE_MIB = 16
GVFSD = Path("/usr/lib/gvfsd")
GVFSD_METADATA = Path("/usr/lib/gvfsd-metadata")
GDBUS = shutil.which("gdbus") or "/usr/bin/gdbus"
GIO = shutil.which("gio") or "/usr/bin/gio"
START_S = 10
LISTING_ITEMS = 300
CANCEL_BUDGET_MS = 100.0  # one 8 MiB chunk at disk speed, with the driver's own reporting
SPEED_MARGIN = 1.5  # the engine against `cp -r` on the same tree


def _tree(root: Path) -> int:
    """A tree of 5 000 small files in 20 folders and two large ones; its size in bytes."""
    filler = bytes(range(256)) * (SMALL_BYTES // 256)
    for i in range(TREE_FILES):
        folder = root / f"folder-{i % TREE_FOLDERS:02}"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"file-{i:05}.txt").write_bytes(filler)
    for i in range(LARGE_FILES):
        (root / f"large-{i}.bin").write_bytes(bytes(range(256)) * (LARGE_MIB * explorer_ops.MIB // 256))
    return TREE_FILES * SMALL_BYTES + LARGE_FILES * LARGE_MIB * explorer_ops.MIB


def _path(uri: str) -> Path:
    """The local path of a ``file://`` URI (GIO and Python escape some characters differently)."""
    return Path(urllib.parse.unquote(urllib.parse.urlparse(uri).path))


def _same_files(source: Path, copy: Path) -> list[str]:
    """Files of ``copy`` that differ from (or are missing in) ``source``."""
    return [
        str(p.relative_to(copy))
        for p in copy.rglob("*")
        if p.is_file() and not filecmp.cmp(p, source / p.relative_to(copy), shallow=False)
    ]


@pytest.fixture(scope="module")
def tree(tmp_path_factory: pytest.TempPathFactory) -> tuple[Path, int]:
    root = tmp_path_factory.mktemp("tree") / "Photos"
    return root, _tree(root)


def test_a_tree_copy_reports_progress_to_the_end(tree: tuple[Path, int], tmp_path: Path) -> None:
    source, size = tree
    code, found = run_ops("copy", str(source), "--to", str(tmp_path))
    assert code == 0, found[-3:]
    plan = last(found, "plan")
    items = TREE_FILES + TREE_FOLDERS + LARGE_FILES + 1  # the files, their folders, the large files, the tree itself
    assert (plan["total_bytes"], plan["total_items"], plan["conflicts"]) == (size, items, [])
    progress = [e for e in found if e["event"] == "progress"]
    assert len(progress) >= 2
    done = [p["done_bytes"] for p in progress]
    assert done == sorted(done), "progress never goes back"
    assert (progress[-1]["done_bytes"], progress[-1]["done_items"]) == (size, items)
    outcome = last(found, "outcome")
    assert (outcome["status"], outcome["failures"], outcome["undo"]) == ("finished", [], "copy")
    copy = tmp_path / source.name
    assert sum(1 for p in copy.rglob("*") if p.is_file()) == TREE_FILES + LARGE_FILES
    assert _same_files(source, copy) == []


def test_a_cancelled_copy_leaves_only_complete_files(tree: tuple[Path, int], tmp_path: Path) -> None:
    source, size = tree
    code, found = run_ops("copy", str(source), "--to", str(tmp_path), "--cancel-after-bytes", str(size // 4))
    assert code == 0, found[-3:]
    assert last(found, "outcome")["status"] == "cancelled"
    copy = tmp_path / source.name
    assert temporaries(tmp_path) == [], "no temporary part is left behind"
    copied = [p for p in copy.rglob("*") if p.is_file()]
    assert 0 < len(copied) < TREE_FILES + LARGE_FILES, "stopped part way"
    assert _same_files(source, copy) == [], "every file there is complete"


def test_a_clash_is_answered_and_the_copy_undone(tmp_path: Path) -> None:
    source, target = tmp_path / "src", tmp_path / "dst"
    source.mkdir()
    target.mkdir()
    (source / "report.txt").write_text("new", encoding="utf-8")
    (target / "report.txt").write_text("old one", encoding="utf-8")
    _, found = run_ops("copy", str(source / "report.txt"), "--to", str(target), "--answer", "skip")
    plan = last(found, "plan")
    assert [(c["source_size"], c["target_size"]) for c in plan["conflicts"]] == [(3, 7)]
    assert (target / "report.txt").read_text(encoding="utf-8") == "old one"
    _, found = run_ops("copy", str(source / "report.txt"), "--to", str(target), "--answer", "keep-both", "--undo")
    assert (target / "report (1).txt").exists() is False, "the copy was undone"
    assert last(found, "undo") == {"event": "undo", "result": "done", "can_redo": True}
    done = [[_path(uri) for uri in pair] for pair in last(found, "outcome")["done"]]
    assert done == [[source / "report.txt", target / "report (1).txt"]]
    _, found = run_ops("copy", str(source / "report.txt"), "--to", str(target), "--answer", "replace")
    assert (target / "report.txt").read_text(encoding="utf-8") == "new"


# Failure injection: other filesystems in a private mount namespace ────────────────────────────────────────────────


def test_a_full_drive_stops_the_copy_with_windows_message(tmp_path: Path) -> None:
    found = explorer_ops.in_namespace("full", tmp_path / "ns")
    outcome = found["outcome"]
    assert (outcome["status"], outcome["kind"]) == ("failed", "NoSpace")
    assert outcome["message"] == "There is not enough space on small."
    assert found["left"] == ["kept.txt"], "no partial file, no temporary part"
    assert found["used_kib"] < explorer_ops.MIB // 1024, "the space is given back"


def test_a_drive_pulled_mid_copy_ends_the_job_without_a_hang(tmp_path: Path) -> None:
    found = explorer_ops.in_namespace("pulled", tmp_path / "ns")
    assert found["hung"] is False
    assert 0 < found["paused_at"] < found["total"], "the drive went while the copy was under way"
    outcome = found["outcome"]
    assert (outcome["status"], outcome["kind"]) == ("failed", "Unavailable"), outcome
    assert outcome["message"] == "stick is no longer available."
    assert found["stick_exists"] is False, "nothing was written where the drive was"


def test_a_destination_without_tags_is_announced(tmp_path: Path) -> None:
    found = explorer_ops.in_namespace("no-attributes", tmp_path / "ns")
    assert found["ram"]["plan"]["loses_attributes"] is True
    assert (found["ram"]["outcome"]["status"], found["ram"]["kept"]) == ("finished", False)
    assert found["tmp"]["plan"]["loses_attributes"] is False
    assert (found["tmp"]["outcome"]["status"], found["tmp"]["kept"]) == ("finished", True)


def test_a_move_to_another_drive_copies_then_removes(tmp_path: Path) -> None:
    found = explorer_ops.in_namespace("cross-move", tmp_path / "ns")
    assert (found["code"], found["outcome"]["status"], found["outcome"]["failures"]) == (0, "finished", [])
    assert found["copied"] == ["album", "album/a.jpg", "album/inner", "album/inner/b.jpg"]
    assert found["source_left"] is False
    progress = found["progress"]
    assert (progress["done_items"], progress["total_items"]) == (4, 4), "each item counted once"
    assert found["outcome"]["undo"] == "move"


def test_a_system_mount_offers_permanent_deletion(tmp_path: Path) -> None:
    found = explorer_ops.in_namespace("system-mount", tmp_path / "ns")
    outcome = found["outcome"]
    assert (outcome["status"], outcome["done"]) == ("finished", [])
    assert [_path(uri) for uri in outcome["not_trashable"]] == [_path(found["uri"])]
    assert found["still_there"] is True


# The Recycle Bin, through a private gvfsd ────────────────────────────────────────────────────────────────────────


@contextlib.contextmanager
def _gvfsd() -> Iterator[subprocess.Popen[bytes]]:
    daemon, metadata = (
        subprocess.Popen([str(program), "--replace"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603 - GVfs, fixed arguments
        for program in (GVFSD, GVFSD_METADATA)
    )
    try:
        subprocess.run(  # noqa: S603 - gdbus with fixed arguments
            [GDBUS, "wait", "--session", "--timeout", str(START_S), "org.gtk.vfs.Daemon"],
            check=True,
            timeout=START_S * 2,
        )
        yield daemon
    finally:
        # gvfsd's back ends (gvfsd-trash) are its children and outlive it: stop the whole tree.
        for root in (daemon, metadata):
            sandbox.kill([*sandbox.descendants(root.pid).values()])
            root.kill()
            root.wait(timeout=START_S)


def _home_files(*names: str) -> list[Path]:
    folder = Path.home() / "Documents"
    folder.mkdir(exist_ok=True)
    made = []
    for name in names:
        (folder / name).write_text(name, encoding="utf-8")
        made.append(folder / name)
    return made


def test_deleted_items_are_in_the_shared_trash_and_come_back() -> None:
    with _gvfsd():
        report, notes = _home_files("report.txt", "notes.txt")
        os.setxattr(report, explorer_ops.TAGS, b"2")
        before = time.time()
        code, found = run_ops("trash", str(report), str(notes))
        assert code == 0, found[-3:]
        outcome = last(found, "outcome")
        assert (outcome["status"], outcome["undo"], outcome["not_trashable"]) == ("finished", "trash", [])
        assert [_path(pair[0]) for pair in outcome["done"]] == [report, notes]
        assert all(pair[1].startswith("trash:///") for pair in outcome["done"])
        assert not report.exists()
        listed = subprocess.run([GIO, "trash", "--list"], capture_output=True, text=True, check=True, timeout=START_S)  # noqa: S603
        assert {line.split("\t")[1] for line in listed.stdout.splitlines()} == {str(report), str(notes)}
        _, items = run_ops("list-trash")
        by_original = {_path(i["original"]): i for i in items if i["event"] == "item"}
        assert set(by_original) == {report, notes}
        assert all(i["deleted_unix"] >= int(before) - 1 for i in by_original.values()), "the deletion date is kept"
        # Restore, into a folder that has gone meanwhile: it is made again, and the tag comes back too.
        shutil.rmtree(report.parent)
        code, found = run_ops("restore", by_original[report]["location"])
        assert last(found, "outcome")["status"] == "finished", found[-3:]
        assert report.read_text(encoding="utf-8") == "report.txt"
        assert os.getxattr(report, explorer_ops.TAGS) == b"2"
        # A taken name is a clash: keep both.
        notes.write_text("a new notes", encoding="utf-8")
        _, found = run_ops("restore", by_original[notes]["location"], "--answer", "keep-both")
        assert len(last(found, "plan")["conflicts"]) == 1
        assert (notes.parent / "notes (1).txt").read_text(encoding="utf-8") == "notes.txt"
        _, found = run_ops("count-trash")
        assert last(found, "count")["count"] == 0


def test_undoing_a_delete_restores_and_emptying_clears_the_bin() -> None:
    with _gvfsd():
        (plan,) = _home_files("plan.txt")
        _, found = run_ops("trash", str(plan), "--undo")
        assert last(found, "undo")["result"] == "done"
        assert plan.read_text(encoding="utf-8") == "plan.txt"
        # A new name: gvfsd-trash 1.62 misses an item trashed again under the name it restored a moment before.
        (draft,) = _home_files("draft.txt")
        run_ops("trash", str(draft))
        _, found = run_ops("empty-trash")
        assert last(found, "emptied")["count"] == 1
        _, found = run_ops("count-trash")
        assert last(found, "count")["count"] == 0


def test_a_hidden_item_comes_back_from_the_recycle_bin_hidden() -> None:
    """Decision Q12: an item deleted with the Hidden attribute comes back from the Recycle Bin hidden.

    Windows' Recycle Bin keeps the file's attribute and restores it; here the `.hidden` entry leaves the folder with
    the item (no stale entry) and its `.trashinfo` carries it back.
    """
    with _gvfsd():
        secret, shown = _home_files("secret.txt", "shown.txt")
        folder = secret.parent
        listed = folder / ".hidden"
        listed.write_text("secret.txt\nkeep\n", encoding="utf-8")
        code, found = run_ops("trash", str(secret), str(shown))
        assert code == 0, found[-3:]
        outcome = last(found, "outcome")
        assert (outcome["status"], outcome["failures"]) == ("finished", []), outcome
        assert listed.read_text(encoding="utf-8") == "keep\n", "no stale entry in the folder"
        info = Path.home() / ".local" / "share" / "Trash" / "info"  # the sandbox leaves XDG_DATA_HOME to follow HOME
        assert "X-NeoDesk-Hidden=true" in (info / "secret.txt.trashinfo").read_text(encoding="utf-8")
        assert "X-NeoDesk-Hidden" not in (info / "shown.txt.trashinfo").read_text(encoding="utf-8")
        _, items = run_ops("list-trash")
        by_original = {_path(i["original"]): i for i in items if i["event"] == "item"}
        for item in (secret, shown):
            code, found = run_ops("restore", by_original[item]["location"])
            assert last(found, "outcome")["status"] == "finished", found[-3:]
            assert item.exists()
        assert listed.read_text(encoding="utf-8") == "keep\nsecret.txt\n", "back, and hidden; the shown one is not"


def test_gvfsd_killed_is_a_message_not_a_hang() -> None:
    with _gvfsd() as daemon:
        many = _home_files(*(f"item-{i:03}.txt" for i in range(LISTING_ITEMS)))
        code, _ = run_ops("trash", *map(str, many))
        assert code == 0
        listing = subprocess.Popen([str(explorer_ops.OPS), "list-trash"], stdout=subprocess.PIPE, text=True)  # noqa: S603
        sandbox.kill([*sandbox.descendants(daemon.pid).values()])
        daemon.kill()
        out, _ = listing.communicate(timeout=explorer_ops.RUN_TIMEOUT_S)  # a hang fails here
        ended = explorer_ops.events(out)[-1]
        assert ended["event"] in {"listed", "error"}, ended
        code, found = run_ops("list-trash")
        assert code != 0
        assert found[-1]["message"].startswith("The Recycle Bin is not available"), found[-1]


# Timings (judged only on an idle machine) ───────────────────────────────────────────────────────────────────────


def _timed(argv: list[str]) -> float:
    """How long ``argv`` takes. The wait blocks (one with a timeout looks every 50 ms); a watchdog ends it."""
    started = time.monotonic()
    proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603 - fixed programs
    watchdog = threading.Timer(explorer_ops.RUN_TIMEOUT_S, proc.kill)
    watchdog.start()
    code = proc.wait()
    took = time.monotonic() - started
    watchdog.cancel()
    assert code == 0, argv[:2]
    return took


def _against_cp(engine: Path, sources: list[Path], scratch: Path) -> tuple[float, float]:
    """The ``engine``'s time and ``cp -r``'s for copying ``sources``: the best of five, taken in turn."""
    ours: list[float] = []
    cps: list[float] = []
    paths = [str(p) for p in sources]
    for _ in range(5):
        for times, argv in (
            (cps, ["/usr/bin/cp", "-r", *paths, str(scratch)]),
            (ours, [str(engine), "copy", *paths, "--to", str(scratch)]),
        ):
            scratch.mkdir()
            times.append(_timed(argv))
            shutil.rmtree(scratch)
    return min(ours), min(cps)


def _against_cp_tmpfs(engine: Path, shape: str, tmp_path: Path) -> tuple[float, float]:
    """Run ``_against_cp`` on a private tmpfs in Docker so overlayfs rename overhead does not skew the ratio."""
    mount = tmp_path / "bench"
    mount.mkdir()
    out = tmp_path / "bench.json"
    script = (
        "import json, shutil, subprocess, sys, threading, time\n"
        "from pathlib import Path\n"
        "mount, out, engine, shape = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3], sys.argv[4]\n"
        "subprocess.run(['/usr/bin/mount', '-t', 'tmpfs', '-o', 'size=256m', 'none', str(mount)], check=True)\n"
        "if shape == 'a folder':\n"
        "    root = mount / 'Photos'\n"
        "    filler = bytes(range(256)) * (4096 // 256)\n"
        "    for i in range(5000):\n"
        "        d = root / f'folder-{i % 20:02}'; d.mkdir(parents=True, exist_ok=True)\n"
        "        (d / f'file-{i:05}.txt').write_bytes(filler)\n"
        "    for i in range(2): (root / f'large-{i}.bin').write_bytes(bytes(range(256)) * (16 * (1 << 20) // 256))\n"
        "    paths = [str(root)]\n"
        "else:\n"
        "    flat = mount / 'flat'; flat.mkdir()\n"
        "    for i in range(5000): (flat / f'file-{i:05}.txt').write_bytes(b'x' * 4096)\n"
        "    paths = [str(p) for p in sorted(flat.iterdir())]\n"
        "scratch = mount / 'out'; ours, cps = [], []\n"
        "for _ in range(5):\n"
        "    for bag, argv in ((cps, ['/usr/bin/cp', '-r', *paths, str(scratch)]),\n"
        "                      (ours, [engine, 'copy', *paths, '--to', str(scratch)])):\n"
        "        scratch.mkdir(); t0 = time.monotonic()\n"
        "        proc = subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n"
        "        watchdog = threading.Timer(120, proc.kill); watchdog.start()\n"
        "        code = proc.wait(); took = time.monotonic() - t0; watchdog.cancel()\n"
        "        assert code == 0, argv[:2]\n"
        "        bag.append(took); shutil.rmtree(scratch)\n"
        "out.write_text(json.dumps([min(ours), min(cps)]), encoding='utf-8')\n"
    )
    subprocess.run(  # noqa: S603 - fixed system programs
        [explorer_ops.UNSHARE, "--user", "--map-root-user", "--mount", sys.executable, "-c", script,
         str(mount), str(out), str(engine), shape],
        check=True,
        timeout=explorer_ops.RUN_TIMEOUT_S * 2,
    )  # fmt: skip
    ours_s, cp_s = json.loads(out.read_text(encoding="utf-8"))
    return float(ours_s), float(cp_s)


@pytest.mark.parametrize("shape", ["a folder", "a selection of files"])
def test_copying_small_files_is_close_to_cp(
    tree: tuple[Path, int], tmp_path: Path, shape: str, release_ops_built: Path
) -> None:
    """The engine as it ships (release) against ``cp -r``."""
    idle.require_idle("the copy engine's speed")
    if Path("/.dockerenv").exists():
        ours_s, cp_s = _against_cp_tmpfs(release_ops_built, shape, tmp_path)
    else:
        source, _ = tree
        sources = [source]
        if shape != "a folder":
            flat = tmp_path / "flat"
            flat.mkdir()
            for i in range(TREE_FILES):
                (flat / f"file-{i:05}.txt").write_bytes(b"x" * SMALL_BYTES)
            sources = sorted(flat.iterdir())
        ours_s, cp_s = _against_cp(release_ops_built, sources, tmp_path / "out")
    sys.stdout.write(
        f"copying {shape}: {ours_s:.3f} s, cp -r {cp_s:.3f} s, {ours_s / cp_s:.2f}x, load {idle.load():.2f}\n"
    )
    assert ours_s <= cp_s * SPEED_MARGIN, f"File Explorer {ours_s:.3f} s, cp -r {cp_s:.3f} s"


def test_cancel_latency(tree: tuple[Path, int], tmp_path: Path) -> None:
    idle.require_idle("the copy engine's cancel latency")
    source, _ = tree
    big = source / "large-0.bin"
    proc = subprocess.Popen(  # noqa: S603 - the repository's own driver
        [str(explorer_ops.OPS), "copy", str(big), "--to", str(tmp_path), "--cancel-after-bytes", "1"],
        stdout=subprocess.PIPE,
        text=True,
    )
    assert proc.stdout is not None
    cancelled_at = ended_at = 0.0
    for line in proc.stdout:
        event = explorer_ops.events(line)
        if event and event[0]["event"] == "progress" and event[0]["done_bytes"] >= 1 and not cancelled_at:
            cancelled_at = time.monotonic()
        if event and event[0]["event"] == "outcome":
            ended_at = time.monotonic()
    proc.wait(timeout=explorer_ops.RUN_TIMEOUT_S)
    latency_ms = (ended_at - cancelled_at) * 1000
    sys.stdout.write(f"cancel took {latency_ms:.1f} ms, load {idle.load():.2f}\n")
    assert latency_ms <= CANCEL_BUDGET_MS, f"cancel took {latency_ms:.1f} ms at load {idle.load():.2f}"
