"""Index store: ranking, LIKE escaping, unavailable states (AC-INDEX-3)."""

import sqlite3
from pathlib import Path

import pytest

from neodesk.indexer import store, walker

NOW = 1_800_000_000.0
DAY = 86400


def entry(path: str, *, is_dir: bool = False, age_days: float = 100, depth: int = 0) -> walker.Entry:
    return walker.Entry(path, Path(path).name, is_dir, NOW - age_days * DAY, depth)


@pytest.fixture
def db(tmp_path: Path) -> Path:
    path = tmp_path / "index.db"
    s = store.Store(path)
    s.replace_all(
        [
            entry("/h/report.pdf"),
            entry("/h/old report final.docx"),
            entry("/h/Reports", is_dir=True),
            entry("/h/a/b/c/report.txt", depth=3),
            entry("/h/myreport.txt"),
            entry("/h/new_report.md", age_days=2),
            entry("/h/100%_done.txt"),
            entry("/h/a_b.txt"),
            entry("/h/axb.txt"),
        ]
    )
    s.set_state(store.IndexState.READY)
    s.close()
    return path


def test_ranking_prefers_exact_then_prefix_then_word_start(db: Path) -> None:
    hits = store.search(db, "report", now=NOW)
    order = [h.name for h in hits]
    assert order[:2] == ["report.pdf", "report.txt"], "exact names first, the shallower one before the deep one"
    assert order[2] == "Reports"  # then a prefix
    assert order.index("new_report.md") < order.index("old report final.docx"), "recency bonus"
    assert order.index("old report final.docx") < order.index("myreport.txt"), "word start beats anywhere"
    assert next(h for h in hits if h.name == "Reports").is_dir


def test_every_word_must_match(db: Path) -> None:
    assert [h.name for h in store.search(db, "report final", now=NOW)] == ["old report final.docx"]
    assert store.search(db, "   ", now=NOW) == []


def test_like_wildcards_are_literal(db: Path) -> None:
    assert [h.name for h in store.search(db, "100%", now=NOW)] == ["100%_done.txt"]
    assert [h.name for h in store.search(db, "a_b", now=NOW)] == ["a_b.txt"]


def test_batch_changes(db: Path) -> None:
    s = store.Store(db)
    s.apply([entry("/h/Reports/q1.xlsx", depth=1)], removals=["/h/report.pdf"], removals_below=[])
    s.apply([], removals=[], removals_below=["/h/Reports"])
    names = {h.name for h in store.search(db, "q1", now=NOW)} | {h.name for h in store.search(db, "report", now=NOW)}
    assert "report.pdf" not in names
    assert "q1.xlsx" not in names
    assert "Reports" in names
    assert s.counts() == (7, 1)
    s.close()


def test_index_being_built_is_unavailable_not_empty(tmp_path: Path) -> None:
    path = tmp_path / "index.db"
    s = store.Store(path)
    s.set_state(store.IndexState.BUILDING)
    s.close()
    with pytest.raises(store.IndexUnavailableError) as caught:
        store.search(path, "x")
    assert caught.value.state == store.IndexState.BUILDING


def test_missing_index_is_unavailable(tmp_path: Path) -> None:
    with pytest.raises(store.IndexUnavailableError) as caught:
        store.search(tmp_path / "absent.db", "x")
    assert caught.value.state == store.IndexState.MISSING


def test_corrupt_index_is_moved_aside_and_rebuilt(tmp_path: Path) -> None:
    path = tmp_path / "index.db"
    path.write_bytes(b"this is not a database" * 100)
    s = store.Store(path)
    assert s.rebuilt_from_corruption
    assert (tmp_path / "index.db.corrupt").exists()
    assert s.counts() == (0, 0)
    s.close()
    with pytest.raises(store.IndexUnavailableError):
        store.search(path, "x")  # empty and not yet marked ready


def test_unreadable_table_is_unavailable(tmp_path: Path) -> None:
    path = tmp_path / "index.db"
    conn = sqlite3.connect(path)
    conn.execute("CREATE TABLE meta (key TEXT, value TEXT)")
    conn.execute("INSERT INTO meta VALUES ('state', 'ready')")
    conn.commit()
    conn.close()
    with pytest.raises(store.IndexUnavailableError):
        store.search(path, "x")


def test_score_cases() -> None:
    assert store.score("notes.md", ["notes"], "notes") == store.SCORE_EXACT
    assert store.score("notebook", ["note"], "note") == store.SCORE_PREFIX
    assert store.score("my notes", ["notes"], "notes x") == store.SCORE_WORD_BOUNDARY
    assert store.score("footnotes", ["notes"], "notes x") == store.SCORE_ANYWHERE
