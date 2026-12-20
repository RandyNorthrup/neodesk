# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-INDEX-4: index 200 000 entries within the memory budget, then use no CPU while nothing changes.

Prints one JSON line: {"entries", "scan_s", "peak_rss_mb", "idle_cpu_s", "update_s"}. Run as a child process so the
measurement covers only the native indexer service (``--command CMD...``).
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tests import index_seed  # noqa: E402
from tests.neodesk import ipc, paths  # noqa: E402
from tests.neodesk.config_write import write_config  # noqa: E402

IDLE_SECONDS = 3.0
KIB_PER_MIB = 1024
STATUS = Path("/proc/self/status")
START_TIMEOUT_S = 600.0
UPDATE_TIMEOUT_S = 10.0
POLL_S = 0.005
STOP_TIMEOUT_S = 30.0
SOCKET_ROOT = "/tmp"  # noqa: S108 - a private 0700 folder made with mkdtemp; socket paths must stay under 108 bytes
STAT_UTIME = 13  # utime and stime in /proc/<pid>/stat, counted from 0 after splitting off the command name
STAT_STIME = 14
INDEXER_SOCKET = "indexer"


def peak_rss_mb(status: Path = STATUS) -> float:
    """Peak resident memory of a process image."""
    for line in status.read_text().splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1]) / KIB_PER_MIB
    msg = f"VmHWM not found in {status}"
    raise RuntimeError(msg)


def cpu_seconds(pid: int) -> float:
    """User + system CPU seconds of ``pid``."""
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    ticks = int(stat[STAT_UTIME - 2]) + int(stat[STAT_STIME - 2])
    return ticks / os.sysconf("SC_CLK_TCK")


def searchable(db: Path, query: str) -> bool:
    """Whether ``db`` is ready and ``query`` finds at least one entry."""
    return index_seed.ready(db) and bool(index_seed.names(db, query))


def wait(condition: Callable[[], bool], timeout_s: float, proc: subprocess.Popen[bytes]) -> float:
    """Seconds until ``condition()`` holds."""
    started = time.monotonic()
    while not condition():
        if proc.poll() is not None:
            msg = f"the service stopped with {proc.returncode}"
            raise RuntimeError(msg)
        if time.monotonic() - started > timeout_s:
            msg = "the service did not get there in time"
            raise RuntimeError(msg)
        time.sleep(POLL_S)
    return time.monotonic() - started


def as_service(tree: Path, db_path: Path, command: list[str]) -> dict[str, float]:
    """Run ``command`` as the indexer service over the tree, idle, change one file, and measure the process."""
    work = db_path.with_name(db_path.name + ".service")  # starts with no index: readiness is this run's
    shutil.rmtree(work, ignore_errors=True)
    runtime = Path(tempfile.mkdtemp(prefix="nd-bench-", dir=SOCKET_ROOT))
    env = os.environ | {
        "HOME": str(work),
        "XDG_CONFIG_HOME": str(work / "config"),
        "XDG_CACHE_HOME": str(work / "cache"),
        "XDG_STATE_HOME": str(work / "state"),
        "XDG_DATA_HOME": str(work / "data"),
        "XDG_RUNTIME_DIR": str(runtime),
    }
    dirs = paths.XdgDirs(work, work / "config", work / "cache", work / "state", work / "data", runtime)
    write_config(dirs.config_file, {("search", "indexed_folders"): [str(tree)]})
    db = dirs.cache_dir / index_seed.DB_NAME
    proc = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL)  # noqa: S603 - the command under test
    try:
        wait(lambda: searchable(db, "document"), START_TIMEOUT_S, proc)
        status = ipc.call(dirs.socket(INDEXER_SOCKET), ipc.Request("status"))
        cpu_before = cpu_seconds(proc.pid)
        time.sleep(IDLE_SECONDS)  # the service has nothing to do: any CPU it uses now is waste
        idle_cpu = cpu_seconds(proc.pid) - cpu_before
        (tree / "benchmark-fresh-file.txt").write_text("x")
        update_s = wait(lambda: searchable(db, "benchmark-fresh"), UPDATE_TIMEOUT_S, proc)
        peak_mb = peak_rss_mb(Path(f"/proc/{proc.pid}/status"))
    finally:
        proc.terminate()
        proc.wait(timeout=STOP_TIMEOUT_S)
        shutil.rmtree(runtime, ignore_errors=True)
        (tree / "benchmark-fresh-file.txt").unlink(missing_ok=True)
    return {
        "entries": figure(status, "files") + figure(status, "folders"),
        "scan_s": round(figure(status, "last_scan_s"), 2),
        "peak_rss_mb": round(peak_mb, 1),
        "idle_cpu_s": round(idle_cpu, 3),
        "update_s": round(update_s, 3),
    }


def figure(status: ipc.JsonValue, key: str) -> float:
    """One number from the service's status reply."""
    value = status.get(key) if isinstance(status, dict) else None
    if isinstance(value, bool) or not isinstance(value, int | float):
        msg = f"the status reply has no figure {key!r}: {status}"
        raise TypeError(msg)
    return value


def main() -> int:
    """Measure and print the figures."""
    tree, db_path = Path(sys.argv[1]), Path(sys.argv[2])
    rest = sys.argv[3:]
    if rest[:1] != ["--command"] or not rest[1:]:
        msg = "usage: bench_indexer.py TREE DB --command CMD..."
        raise SystemExit(msg)
    result = as_service(tree, db_path, rest[1:])
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
