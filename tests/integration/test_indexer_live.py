"""AC-INDEX-1: creations, renames, moves and deletions show up in searches within one second."""

import shutil
import time
from typing import TYPE_CHECKING

import pytest
from gi.repository import GLib

from neodesk.indexer import service, store, walker

if TYPE_CHECKING:
    from collections.abc import Callable
    from pathlib import Path

pytestmark = pytest.mark.integration

UPDATE_BUDGET_S = 1.0


@pytest.fixture
def live(tmp_path: Path) -> tuple[Path, Path, service.Indexer]:
    home = tmp_path / "home"
    (home / "docs").mkdir(parents=True)
    (home / "docs" / "plan.txt").write_text("x")
    db_path = tmp_path / "index.db"
    db = store.Store(db_path)
    rules = walker.Rules((home,), frozenset({str(home / "private")}))
    indexer = service.Indexer(db, rules, log=lambda _m: None)
    indexer.rescan()
    return home, db_path, indexer


def names(db: Path, query: str) -> set[str]:
    return {h.name for h in store.search(db, query)}


def wait_until(condition: Callable[[], bool]) -> float:
    """Run the GLib loop until ``condition`` holds; returns the seconds it took (fails after the budget)."""
    started = time.monotonic()
    context = GLib.MainContext.default()
    while not condition():
        if time.monotonic() - started > UPDATE_BUDGET_S:
            pytest.fail("the index did not reflect the change within the budget")
        context.iteration(may_block=False)
        time.sleep(0.01)
    return time.monotonic() - started


def test_initial_scan_is_searchable(live: tuple[Path, Path, service.Indexer]) -> None:
    _home, db, _indexer = live
    assert names(db, "plan") == {"plan.txt"}


def test_create_rename_move_delete(live: tuple[Path, Path, service.Indexer]) -> None:
    home, db, _indexer = live
    (home / "docs" / "budget.ods").write_text("x")
    wait_until(lambda: names(db, "budget") == {"budget.ods"})
    (home / "docs" / "budget.ods").rename(home / "docs" / "forecast.ods")
    wait_until(lambda: names(db, "forecast") == {"forecast.ods"} and names(db, "budget") == set())
    (home / "archive").mkdir()
    (home / "docs").rename(home / "archive" / "docs")
    wait_until(lambda: {h.path for h in store.search(db, "plan")} == {str(home / "archive/docs/plan.txt")})
    shutil.rmtree(home / "archive")
    wait_until(lambda: names(db, "plan") == set() and names(db, "archive") == set())


def test_new_folder_with_contents_and_late_build_marker(live: tuple[Path, Path, service.Indexer]) -> None:
    home, db, _indexer = live
    staging = home.parent / "staging"
    (staging / "proj" / "src").mkdir(parents=True)
    (staging / "proj" / "src" / "engine.rs").write_text("x")
    staging.joinpath("proj").rename(home / "proj")  # moved in with contents
    wait_until(lambda: names(db, "engine") == {"engine.rs"})
    (home / "proj" / "src" / "CACHEDIR.TAG").write_text("Signature: 8a477f597d28d172789f06886806bc55")
    wait_until(lambda: names(db, "engine") == set() and "src" in names(db, "src"))


def test_hidden_and_excluded_paths_never_appear(live: tuple[Path, Path, service.Indexer]) -> None:
    home, db, indexer = live
    (home / "private").mkdir()
    (home / "private" / "secret-plan.txt").write_text("x")
    (home / ".cache-plan").write_text("x")
    (home / "visible-plan.txt").write_text("x")
    wait_until(lambda: "visible-plan.txt" in names(db, "plan"))
    assert names(db, "plan") == {"plan.txt", "visible-plan.txt"}
    status = indexer.status({})
    assert isinstance(status, dict)
    assert status["files"] == 2
