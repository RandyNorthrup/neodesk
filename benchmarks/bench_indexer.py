"""AC-INDEX-4: index 200 000 entries within the memory budget, then use no CPU while nothing changes.

Prints one JSON line: {"entries", "scan_s", "peak_rss_mb", "idle_cpu_s"} (and "update_s" for a service). Run as a
child process so the measurement covers only the indexer:

- ``python benchmarks/bench_indexer.py TREE DB`` measures the Python indexer in this process;
- ``python benchmarks/bench_indexer.py TREE DB --command CMD...`` runs ``CMD`` (``neodesk indexer serve`` of either
  implementation) as the service indexing TREE, in a private XDG environment next to DB, and measures that process
  from the kernel's figures; "update_s" is how long a new file then takes to be searchable.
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

from gi.repository import GLib

from neodesk import config, ipc, paths
from neodesk.indexer import service, store, walker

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


def peak_rss_mb(status: Path = STATUS) -> float:
    """Peak resident memory of a process image.

    VmHWM, not getrusage's ru_maxrss: Linux keeps ru_maxrss across exec, so a benchmark started by a large parent
    (pytest) would report the parent's size.
    """
    for line in status.read_text().splitlines():
        if line.startswith("VmHWM:"):
            return int(line.split()[1]) / KIB_PER_MIB
    msg = f"VmHWM missing from {status}"
    raise RuntimeError(msg)


def cpu_seconds(pid: int) -> float:
    """User and system CPU time a process has used."""
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    ticks = int(fields[STAT_UTIME - 2]) + int(fields[STAT_STIME - 2])
    return ticks / os.sysconf("SC_CLK_TCK")


def in_process(tree: Path, db_path: Path) -> dict[str, float]:
    """Index the tree with the Python indexer in this process, idle, and measure."""
    db = store.Store(db_path)
    indexer = service.Indexer(db, walker.Rules((tree,), frozenset()), log=lambda _m: None)
    started = time.monotonic()
    indexer.rescan()
    scan_s = time.monotonic() - started
    files, folders = db.counts()
    loop = GLib.MainLoop()

    def stop() -> bool:
        loop.quit()
        return False

    cpu_before = time.process_time()
    GLib.timeout_add(int(IDLE_SECONDS * 1000), stop)
    loop.run()  # blocks in poll(): any CPU used here is the indexer reacting to (non-existent) events
    idle_cpu = time.process_time() - cpu_before
    return {
        "entries": files + folders,
        "scan_s": round(scan_s, 2),
        "peak_rss_mb": round(peak_rss_mb(), 1),
        "idle_cpu_s": round(idle_cpu, 3),
    }


def searchable(db: Path, query: str) -> bool:
    """Whether the index is ready and finds ``query``."""
    try:
        return bool(store.search(db, query))
    except store.IndexUnavailableError:
        return False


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
    config.write(config.with_value(config.DEFAULT, "search", "indexed_folders", (str(tree),)), dirs.config_file)
    db = dirs.cache_dir / store.DB_NAME
    proc = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL)  # noqa: S603 - the command under test
    try:
        wait(lambda: searchable(db, "document"), START_TIMEOUT_S, proc)
        status = ipc.call(dirs.socket(service.SOCKET_NAME), ipc.Request("status"))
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
    result = as_service(tree, db_path, rest[1:]) if rest[:1] == ["--command"] else in_process(tree, db_path)
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
