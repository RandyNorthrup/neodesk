# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Seed and query a test file-index SQLite database (the schema neodesk-indexer writes)."""

import sqlite3
from collections.abc import Iterable
from dataclasses import dataclass
from pathlib import Path

DB_NAME = "file-index.db"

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


@dataclass(frozen=True)
class Entry:
    """One indexed file or folder."""

    path: str
    name: str
    is_dir: bool = False
    mtime: float = 0.0
    depth: int = 0


def seed(db_path: Path, entries: Iterable[Entry], state: str = "ready") -> None:
    """Create or replace the index database at ``db_path`` with ``entries`` and mark its ``state``."""
    db_path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(db_path)
    try:
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("PRAGMA synchronous=NORMAL")
        conn.executescript(SCHEMA)
        with conn:
            conn.execute("DELETE FROM entries")
            conn.executemany(
                "INSERT OR REPLACE INTO entries VALUES (?, ?, ?, ?, ?, ?)",
                ((e.path, e.name, e.name.lower(), int(e.is_dir), e.mtime, e.depth) for e in entries),
            )
            conn.execute("INSERT OR REPLACE INTO meta VALUES ('state', ?)", (state,))
    finally:
        conn.close()


def ready(db_path: Path) -> bool:
    """Whether ``db_path`` exists and its ``meta.state`` is ``ready``."""
    if not db_path.exists():
        return False
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True, timeout=1)
        try:
            row = conn.execute("SELECT value FROM meta WHERE key = 'state'").fetchone()
            return row is not None and row[0] == "ready"
        finally:
            conn.close()
    except sqlite3.DatabaseError:
        return False


def names(db_path: Path, query: str) -> set[str]:
    """The entry names whose lower-case name contains every word of ``query``."""
    return {name for _, name in _rows(db_path, query)}


def paths(db_path: Path, query: str) -> set[str]:
    """The entry paths whose lower-case name contains every word of ``query``."""
    return {path for path, _ in _rows(db_path, query)}


def _rows(db_path: Path, query: str) -> list[tuple[str, str]]:
    words = [w for w in query.lower().split() if w]
    if not words:
        return []
    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True, timeout=1)
    try:
        state = conn.execute("SELECT value FROM meta WHERE key = 'state'").fetchone()
        if state is None or state[0] != "ready":
            return []
        clauses = " AND ".join("instr(lname, ?) > 0" for _ in words)
        rows = conn.execute(f"SELECT path, name FROM entries WHERE {clauses}", words).fetchall()  # noqa: S608 - fixed placeholders
        return [(str(row[0]), str(row[1])) for row in rows]
    finally:
        conn.close()
