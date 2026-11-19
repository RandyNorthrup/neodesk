"""AC-LAUNCH-7: time result updates over 20 000 history rows and 10 000 indexed files.

Prints one JSON line {"queries", "p50_ms", "p95_ms", "max_ms"}: ``python benchmarks/bench_launcher.py WORKDIR``.
"""

import json
import sqlite3
import statistics
import sys
import time
from pathlib import Path

from neodesk.desktop_entries import App
from neodesk.indexer import store, walker
from neodesk.launcher import ranking, sources_web

HISTORY_ROWS = 20_000
FILES = 10_000
APPS = 150
WORDS = ("report", "budget", "github", "notes", "photo", "music", "invoice", "project", "draft", "plan")
QUERIES = ("r", "re", "rep", "repo", "report", "git", "github", "no", "note", "plan 2", "bud", "photo", "zz", "in")
PERCENTILE_95 = 0.95
MS = 1000
CHROME_TIME = 13_400_000_000_000_000  # some time in 2026, microseconds since 1601


def build(work: Path) -> ranking.Sources:
    """Write the index, a browser history and an app list under ``work``."""
    home = work / "home"
    db = store.Store(work / "index.db")
    db.replace_all(
        walker.Entry(str(home / name), name, is_dir=False, mtime=0, depth=i % 4)
        for i, name in ((i, f"{WORDS[i % 10]}-{i}.txt") for i in range(FILES))
    )
    db.set_state(store.IndexState.READY)
    db.close()
    profile = work / "google-chrome" / "Default"
    profile.mkdir(parents=True)
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
    )
    conn.executemany(
        "INSERT INTO urls VALUES (?, ?, ?, ?, ?, 0)",
        (
            (
                f"https://site{i % 900}.example.com/{WORDS[i % 10]}/{i}",
                f"{WORDS[i % 10].title()} page {i}",
                i % 50,
                i % 3,
                CHROME_TIME,
            )
            for i in range(HISTORY_ROWS)
        ),
    )
    conn.commit()
    conn.close()
    apps = [
        App(f"app{i}.desktop", f"App {WORDS[i % 10]} {i}", "", "", (), f"app{i}", (), f"/x/app{i}.desktop", None)
        for i in range(APPS)
    ]
    return ranking.Sources(
        apps, work / "index.db", home, sources_web.Websites([profile]), ranking.Usage(work / "u.json")
    )


def main() -> int:
    """Build the data, run every query a few times, print the timings."""
    sources = build(Path(sys.argv[1]))
    ranking.results("warm up", sources)
    timings = []
    for _ in range(3):
        for query in QUERIES:
            started = time.perf_counter()
            ranking.results(query, sources)
            timings.append((time.perf_counter() - started) * MS)
    timings.sort()
    print(
        json.dumps(
            {
                "queries": len(timings),
                "p50_ms": round(statistics.median(timings), 1),
                "p95_ms": round(timings[int(len(timings) * PERCENTILE_95) - 1], 1),
                "max_ms": round(timings[-1], 1),
            }
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
