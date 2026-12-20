# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Drive File Explorer's operations engine from outside (``crates/neodesk-explorer-core/examples/ops.rs``).

The driver runs one operation and writes JSON lines: ``plan``, ``progress``, ``outcome`` (and ``undo``). The failure
scenarios that need other filesystems (a full one, one without user extended attributes, one pulled out mid-copy)
run in a private user and mount namespace that only the run sees, as the Phase 0 spikes did
(``tests/spikes/explorer_file_ops.py``): no root, nothing in the owner's file manager::

    python -m tests.integration.explorer_ops ns SCENARIO WORK OUT   (run under unshare --user --map-root-user --mount)
"""

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from tests import cargo_target

OPS_VARIABLE = "NEODESK_EXPLORER_OPS"  # set for the namespace child, which need not ask cargo again
OPS = Path(os.environ.get(OPS_VARIABLE) or cargo_target.debug() / "examples" / "ops")
UNSHARE = shutil.which("unshare") or "/usr/bin/unshare"
MOUNT = shutil.which("mount") or "/usr/bin/mount"
UMOUNT = shutil.which("umount") or "/usr/bin/umount"
RUN_TIMEOUT_S = 120  # a ceiling against a hang, not a measurement
MIB = 1 << 20
SMALL_TMPFS = "size=8m"  # the full drive: smaller than the file copied onto it
STICK_TMPFS = "size=128m"  # the drive pulled out mid-copy
BIG_FILE_MIB = 16
STICK_FILES = 24
STICK_FILE_MIB = 2
TEMPORARY_PREFIX = ".explorer-part-"
TAGS = "user.neodesk.tags"
ROOT = Path(__file__).resolve().parents[2]
BUILD_TIMEOUT_S = 1800

type Event = dict[str, Any]


@pytest.fixture(scope="session")
def ops_built() -> None:
    """``cargo build`` of the driver (up to date: seconds).

    The tests build what they run: they were once skipped wherever nothing else had built the examples first (CI's
    test job, a fresh checkout), so they passed without running.
    """
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "neodesk-explorer-core", "--example", "ops"],  # noqa: S607 - cargo, from PATH
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )


@pytest.fixture(scope="session")
def release_ops_built() -> Path:
    """``cargo build --release`` of the driver, for the timings: the engine as it ships (the package builds release).

    The copy-speed check once timed the debug build, whose per-item location handling is many times slower than the
    shipped engine's: a 5 000-file selection took 3 times ``cp -r`` there and 1.2 times in release.
    """
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "-p", "neodesk-explorer-core", "--example", "ops"],  # noqa: S607 - cargo, from PATH
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=BUILD_TIMEOUT_S,
    )
    return cargo_target.release() / "examples" / "ops"


def events(text: str) -> list[Event]:
    """The driver's JSON lines."""
    return [json.loads(line) for line in text.splitlines() if line.startswith("{")]


def run_ops(*args: str, timeout: float = RUN_TIMEOUT_S) -> tuple[int, list[Event]]:
    """Run the driver; its exit code and events."""
    proc = subprocess.run(  # noqa: S603 - the repository's own driver, fixed arguments
        [str(OPS), *args], capture_output=True, text=True, timeout=timeout, check=False, stdin=subprocess.DEVNULL
    )
    return proc.returncode, events(proc.stdout)


def last(found: list[Event], kind: str) -> Event:
    """The last event of ``kind``."""
    matching = [e for e in found if e["event"] == kind]
    if not matching:
        msg = f"no {kind} event in {found[-5:]}"
        raise AssertionError(msg)
    return matching[-1]


def temporaries(root: Path) -> list[Path]:
    """File Explorer's temporary parts anywhere under ``root``."""
    return [p for p in root.rglob("*") if p.name.startswith(TEMPORARY_PREFIX)]


def _run(*argv: str) -> None:
    subprocess.run(argv, check=True, timeout=RUN_TIMEOUT_S)  # noqa: S603 - fixed system programs


def _write(path: Path, mib: int) -> None:
    path.write_bytes(bytes(range(256)) * (mib * MIB // 256))


def _full(work: Path) -> Event:
    """A file bigger than the drive it is copied to: the job stops with Windows' message, and leaves nothing."""
    small = work / "small"
    small.mkdir()
    _run(MOUNT, "-t", "tmpfs", "-o", SMALL_TMPFS, "none", str(small))
    (work / "big.bin").parent.mkdir(exist_ok=True)
    _write(work / "big.bin", BIG_FILE_MIB)
    (small / "kept.txt").write_text("already here", encoding="utf-8")
    code, found = run_ops("copy", str(work / "big.bin"), "--to", str(small))
    return {
        "code": code,
        "outcome": last(found, "outcome"),
        "left": sorted(p.name for p in small.iterdir()),
        "used_kib": shutil.disk_usage(small).used // 1024,
    }


def _pulled(work: Path) -> Event:
    """The destination drive goes away mid-copy (unmounted and its mount point removed, as udisks does)."""
    source, stick = work / "photos", work / "stick"
    source.mkdir()
    for i in range(STICK_FILES):
        _write(source / f"photo-{i:02}.jpg", STICK_FILE_MIB)
    stick.mkdir()
    _run(MOUNT, "-t", "tmpfs", "-o", STICK_TMPFS, "none", str(stick))
    proc = subprocess.Popen(  # noqa: S603 - the repository's own driver
        [str(OPS), "copy", str(source), "--to", str(stick), "--pause-after-bytes", "1"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    )
    assert proc.stdin is not None
    assert proc.stdout is not None
    seen: list[Event] = []
    for line in proc.stdout:
        seen.extend(events(line))
        if seen and seen[-1]["event"] == "paused":
            break
    _run(UMOUNT, "-l", str(stick))
    stick.rmdir()
    proc.stdin.write("\n")
    proc.stdin.close()
    try:
        rest, _ = proc.communicate(timeout=RUN_TIMEOUT_S)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
        return {"hung": True, "events": seen[-5:]}
    seen.extend(events(rest))
    reports = [e for e in seen if e["event"] in {"progress", "paused"}]
    pause = next((i for i, e in enumerate(reports) if e["event"] == "paused"), None)
    paused_at = reports[pause - 1]["done_bytes"] if pause else None
    return {"hung": False, "code": proc.returncode, "paused_at": paused_at, "total": last(seen, "plan")["total_bytes"],
            "outcome": last(seen, "outcome"), "stick_exists": stick.exists()}  # fmt: skip


def _no_attributes(work: Path) -> Event:
    """A tagged file copied to a filesystem with and without user extended attributes (ramfs stands for FAT)."""
    source = work / "tagged.txt"
    source.write_text("tagged", encoding="utf-8")
    os.setxattr(source, TAGS, b"1,4")
    found: Event = {}
    for name, kind in (("ram", "ramfs"), ("tmp", "tmpfs")):
        target = work / name
        target.mkdir()
        _run(MOUNT, "-t", kind, "none", str(target))
        code, seen = run_ops("copy", str(source), "--to", str(target))
        copied = target / source.name
        kept = TAGS in os.listxattr(copied) if copied.exists() else None
        found[name] = {"code": code, "plan": last(seen, "plan"), "outcome": last(seen, "outcome"), "kept": kept}
    return found


def _system_mount(work: Path) -> Event:
    """GLib refuses to trash on a system mount (tmpfs): the item is offered for permanent deletion instead."""
    place = work / "scratch"
    place.mkdir()
    _run(MOUNT, "-t", "tmpfs", "none", str(place))
    item = place / "notes.txt"
    item.write_text("notes", encoding="utf-8")
    code, found = run_ops("trash", str(item))
    return {"code": code, "outcome": last(found, "outcome"), "still_there": item.exists(), "uri": item.as_uri()}


def _cross_move(work: Path) -> Event:
    """A move to another filesystem: copied, then the source removed, each item counted once."""
    source, other = work / "album", work / "other"
    (source / "inner").mkdir(parents=True)
    for name in ("a.jpg", "inner/b.jpg"):
        (source / name).write_text(name, encoding="utf-8")
    other.mkdir()
    _run(MOUNT, "-t", "tmpfs", "none", str(other))
    code, found = run_ops("move", str(source), "--to", str(other))
    copied = sorted(str(p.relative_to(other)) for p in other.rglob("*"))
    return {
        "code": code,
        "outcome": last(found, "outcome"),
        "progress": last(found, "progress"),
        "source_left": source.exists(),
        "copied": copied,
    }


SCENARIOS = {"full": _full, "pulled": _pulled, "no-attributes": _no_attributes, "system-mount": _system_mount,
             "cross-move": _cross_move}  # fmt: skip


def in_namespace(scenario: str, work: Path) -> Event:
    """Run ``scenario`` in a private user and mount namespace (as its root); what it found."""
    out = work.with_suffix(".json")
    work.mkdir(parents=True)
    subprocess.run(  # noqa: S603 - fixed programs: unshare and this module
        [UNSHARE, "--user", "--map-root-user", "--mount", sys.executable, "-m", "tests.integration.explorer_ops",
         "ns", scenario, str(work), str(out)],
        check=True,
        timeout=RUN_TIMEOUT_S * 2,
        env=os.environ | {OPS_VARIABLE: str(OPS)},
    )  # fmt: skip
    result: Event = json.loads(out.read_text(encoding="utf-8"))
    return result


def main(argv: list[str]) -> int:
    """``ns SCENARIO WORK OUT``: run one scenario (already inside the namespace) and write what it found."""
    _, scenario, work, out = argv
    Path(out).write_text(json.dumps(SCENARIOS[scenario](Path(work))), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
