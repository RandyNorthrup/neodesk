"""The file index: an SQLite database (WAL, so searches read while the indexer writes) and its ranked search.

A missing or corrupt database is rebuilt: ``open_for_writing`` moves a damaged file aside and starts empty, and
the index reports ``building`` until the first full scan finishes, so the launcher can say file search is not
ready instead of showing an empty result as if nothing matched.
"""

import sqlite3
import time
from dataclasses import dataclass
from enum import StrEnum
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Iterable
    from pathlib import Path

    from neodesk.indexer.walker import Entry

DB_NAME = "file-index.db"
CANDIDATES = 600  # rows fetched by LIKE before ranking
WORD_BREAKS = " -_.()[]"
SECONDS_PER_DAY = 86400
RECENT_DAYS, RECENT_BONUS = 7, 10
MONTH_DAYS, MONTH_BONUS = 30, 5
DEPTH_PENALTY = 2
SCORE_EXACT, SCORE_PREFIX = 100, 85
SCORE_WORD_START, SCORE_WORD_BOUNDARY, SCORE_ANYWHERE = 60, 50, 30
BUSY_TIMEOUT_S = 5
READ_TIMEOUT_S = 1

SCHEMA = """
CREATE TABLE IF NOT EXISTS entries (
    path   TEXT PRIMARY KEY,
    name   TEXT NOT NULL,
    lname  TEXT NOT NULL,
    is_dir INTEGER NOT NULL,
    mtime  REAL NOT NULL,
    depth  INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"""


class IndexState(StrEnum):
    """Whether the index can answer searches."""

    BUILDING = "building"
    READY = "ready"
    MISSING = "missing"


class IndexUnavailableError(RuntimeError):
    """The index is missing, being rebuilt or unreadable; file results cannot be trusted."""

    def __init__(self, state: IndexState) -> None:
        """Remember why the index is unavailable."""
        super().__init__(f"the file index is {state.value}")
        self.state = state


@dataclass(frozen=True)
class Hit:
    """One search result."""

    score: float
    path: str
    name: str
    is_dir: bool
    mtime: float


def _row(entry: Entry) -> tuple[str, str, str, int, float, int]:
    return (entry.path, entry.name, entry.name.lower(), int(entry.is_dir), entry.mtime, entry.depth)


class Store:
    """Write access to the index (used by the indexer service only)."""

    def __init__(self, path: Path) -> None:
        """Open or create the database at ``path``, rebuilding it if it is corrupt."""
        self.path = path
        self.rebuilt_from_corruption = False
        path.parent.mkdir(parents=True, exist_ok=True)
        try:
            self.conn = self._connect()
            if self.conn.execute("PRAGMA quick_check").fetchone()[0] != "ok":
                msg = "quick_check failed"
                raise sqlite3.DatabaseError(msg)  # noqa: TRY301 - same recovery path as a failed open
        except sqlite3.DatabaseError:
            for suffix in ("", "-wal", "-shm"):
                damaged = path.with_name(path.name + suffix)
                if damaged.exists():
                    damaged.replace(damaged.with_name(damaged.name + ".corrupt"))
            self.rebuilt_from_corruption = True
            self.conn = self._connect()

    def _connect(self) -> sqlite3.Connection:
        conn = sqlite3.connect(self.path, timeout=BUSY_TIMEOUT_S)
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("PRAGMA synchronous=NORMAL")
        conn.executescript(SCHEMA)
        return conn

    def set_state(self, state: IndexState) -> None:
        """Record whether searches can be trusted."""
        with self.conn:
            self.conn.execute("INSERT OR REPLACE INTO meta VALUES ('state', ?)", (state.value,))

    def replace_all(self, entries: Iterable[Entry]) -> int:
        """Replace the whole index with ``entries`` in one transaction; returns how many were written."""
        count = 0
        with self.conn:
            self.conn.execute("DELETE FROM entries")
            for entry in entries:
                self.conn.execute("INSERT OR REPLACE INTO entries VALUES (?, ?, ?, ?, ?, ?)", _row(entry))
                count += 1
        return count

    def apply(self, upserts: Iterable[Entry], removals: Iterable[str], removals_below: Iterable[str]) -> None:
        """Write a batch of changes.

        ``upserts`` are added or updated, ``removals`` are removed with everything below them, and the contents of the
        ``removals_below`` folders are removed while the folders themselves stay.
        """
        with self.conn:
            for path in removals:
                self.conn.execute(
                    "DELETE FROM entries WHERE path = ? OR substr(path, 1, ?) = ?", (path, len(path) + 1, path + "/")
                )
            for folder in removals_below:
                self.conn.execute("DELETE FROM entries WHERE substr(path, 1, ?) = ?", (len(folder) + 1, folder + "/"))
            self.conn.executemany("INSERT OR REPLACE INTO entries VALUES (?, ?, ?, ?, ?, ?)", map(_row, upserts))

    def counts(self) -> tuple[int, int]:
        """(files, folders)."""
        files, folders = (
            self.conn.execute("SELECT count(*) FROM entries WHERE is_dir = ?", (d,)).fetchone()[0] for d in (0, 1)
        )
        return files, folders

    def close(self) -> None:
        """Close the connection."""
        self.conn.close()


def score(name: str, words: list[str], query: str) -> float:
    """How well a name matches: the whole name, then its start, then a word start, then anywhere."""
    lname = name.lower()
    stem = lname.rsplit(".", 1)[0] if "." in lname[1:] else lname
    if query in {stem, lname}:
        return SCORE_EXACT
    if lname.startswith(query):
        return SCORE_PREFIX
    total = 0
    for word in words:
        index = lname.find(word)
        if index == 0:
            total += SCORE_WORD_START
        elif index > 0 and lname[index - 1] in WORD_BREAKS:
            total += SCORE_WORD_BOUNDARY
        else:
            total += SCORE_ANYWHERE
    return total / len(words)


def _escape_like(word: str) -> str:
    return "%" + word.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_") + "%"


def search(db: Path, query: str, limit: int = 40, now: float | None = None) -> list[Hit]:
    """Files and folders whose names contain every word of ``query``, best first.

    Raises IndexUnavailableError when the index is missing, unreadable or still being built.
    """
    words = query.lower().split()
    if not words:
        return []
    try:
        conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=READ_TIMEOUT_S)
    except sqlite3.Error as err:
        raise IndexUnavailableError(IndexState.MISSING) from err
    try:
        state_row = conn.execute("SELECT value FROM meta WHERE key = 'state'").fetchone()
        if state_row is None or state_row[0] != IndexState.READY:
            raise IndexUnavailableError(IndexState.BUILDING)
        like = " AND ".join("lname LIKE ? ESCAPE '\\'" for _ in words)
        rows = conn.execute(
            f"SELECT path, name, is_dir, mtime, depth FROM entries WHERE {like} LIMIT ?",  # noqa: S608  # nosec B608 - only "?" placeholders are inserted
            (*map(_escape_like, words), CANDIDATES),
        ).fetchall()
    except sqlite3.Error as err:
        raise IndexUnavailableError(IndexState.MISSING) from err
    finally:
        conn.close()
    current, joined = time.time() if now is None else now, " ".join(words)
    hits = []
    for path, name, is_dir, mtime, depth in rows:
        age_days = (current - mtime) / SECONDS_PER_DAY
        recency = RECENT_BONUS if age_days < RECENT_DAYS else MONTH_BONUS if age_days < MONTH_DAYS else 0
        hits.append(Hit(score(name, words, joined) + recency - DEPTH_PENALTY * depth, path, name, bool(is_dir), mtime))
    hits.sort(key=lambda h: (-h.score, len(h.name), h.path))
    return hits[:limit]
