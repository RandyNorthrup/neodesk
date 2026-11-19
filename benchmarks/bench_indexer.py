"""AC-INDEX-4: index 200 000 entries within the memory budget, then use no CPU while nothing changes.

Prints one JSON line: {"entries", "scan_s", "peak_rss_mb", "idle_cpu_s"}. Run as a child process so the
measurement covers only the indexer: ``python benchmarks/bench_indexer.py TREE DB``.
"""

import json
import resource
import sys
import time
from pathlib import Path

from gi.repository import GLib

from neodesk.indexer import service, store, walker

IDLE_SECONDS = 3.0
KIB_PER_MIB = 1024


def main() -> int:
    """Index the tree, idle, and print the measurements."""
    tree, db_path = Path(sys.argv[1]), Path(sys.argv[2])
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
    peak_mb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / KIB_PER_MIB
    print(
        json.dumps(
            {
                "entries": files + folders,
                "scan_s": round(scan_s, 2),
                "peak_rss_mb": round(peak_mb, 1),
                "idle_cpu_s": round(idle_cpu, 3),
            }
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
