# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-INDEX-1: the index follows a folder that goes away and comes back, and changes inotify could not queue.

The native indexer awaits a missing indexed folder through a watch on its nearest existing ancestor (no polling)
and indexes it the moment it is back; it rescans at once when inotify reports that its queue overflowed. The
Python reference re-watches a deleted folder only after GIO's 4-second poll and never learns of an overflow, so
the timed scenarios run against the native binary; the count of followed folders is compared with the reference
once the folder is back.
"""

import itertools
import os
import shutil
import signal
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.integration.indexer_scenario import IMPLEMENTATIONS, START_TIMEOUT_S, Service, names
from tests.neodesk import paths
from tests.neodesk.config_write import write_config

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = pytest.mark.integration

UPDATE_BUDGET_S = 1.0
OVERFLOW_BUDGET_S = 5.0  # the rescan of the whole (small) tree after an overflow, with the budget's margin
MAX_QUEUED_EVENTS = Path("/proc/sys/fs/inotify/max_queued_events")


def follow(dirs: paths.XdgDirs, *folders: str) -> None:
    write_config(dirs.config_file, {("search", "indexed_folders"): list(folders)})


@pytest.fixture
def documents(xdg_env: paths.XdgDirs, tmp_path: Path) -> Iterator[Service]:
    """The native indexer following ~/Documents (which holds sub/plan.txt) and ~/Later/deep/work (not made yet)."""
    (xdg_env.home / "Documents" / "sub").mkdir(parents=True)
    (xdg_env.home / "Documents" / "sub" / "plan.txt").write_text("x")
    follow(xdg_env, "~/Documents", "~/Later/deep/work")
    with Service("native", xdg_env, tmp_path / "indexer.log") as service:
        yield service
    assert service.returncode == 0, service.text()


def watched(service: Service) -> object:
    status = service.call("status")
    assert isinstance(status, dict)
    return status["watched"]


def test_a_deleted_indexed_folder_is_indexed_again_when_it_comes_back(documents: Service) -> None:
    home, db = documents.dirs.home, documents.db
    assert names(db, "plan") == {"plan.txt"}
    assert watched(documents) == 3, "Documents, sub, and the awaited Later/deep/work"
    shutil.rmtree(home / "Documents")
    documents.wait_for(lambda: names(db, "plan") == set() and names(db, "sub") == set(), UPDATE_BUDGET_S)
    assert watched(documents) == 2, "both roots awaited"
    (home / "Documents" / "new").mkdir(parents=True)
    (home / "Documents" / "new" / "budget.ods").write_text("x")
    took = documents.wait_for(lambda: names(db, "budget") == {"budget.ods"}, UPDATE_BUDGET_S)
    assert took < UPDATE_BUDGET_S
    (home / "Documents" / "new" / "forecast.ods").write_text("x")
    documents.wait_for(lambda: names(db, "forecast") == {"forecast.ods"}, UPDATE_BUDGET_S)
    assert watched(documents) == 3, "Documents and new watched again, Later/deep/work still awaited"


def test_an_indexed_folder_made_later_is_indexed_as_it_appears(documents: Service) -> None:
    home, db = documents.dirs.home, documents.db
    (home / "Later").mkdir()
    (home / "Later" / "deep").mkdir()  # each step moves the wait one folder closer
    (home / "Later" / "deep" / "work").mkdir()
    (home / "Later" / "deep" / "work" / "draft.md").write_text("x")
    documents.wait_for(lambda: names(db, "draft") == {"draft.md"}, UPDATE_BUDGET_S)
    (home / "Later" / "deep" / "work" / "notes.md").write_text("x")
    documents.wait_for(lambda: names(db, "notes") == {"notes.md"}, UPDATE_BUDGET_S)


def test_an_indexed_folder_moved_away_and_back(documents: Service) -> None:
    home, db = documents.dirs.home, documents.db
    (home / "Documents").rename(home / "Elsewhere")
    documents.wait_for(lambda: names(db, "plan") == set(), UPDATE_BUDGET_S)
    (home / "Elsewhere" / "sub" / "moved-away.txt").write_text("x")  # not indexed: Elsewhere is not followed
    (home / "Elsewhere").rename(home / "Documents")
    documents.wait_for(lambda: names(db, "plan") == {"plan.txt"}, UPDATE_BUDGET_S)
    assert names(db, "moved-away") == {"moved-away.txt"}


def test_a_folder_replaced_at_once_keeps_nothing_of_the_old_one(documents: Service) -> None:
    """Both renames of ``mv sub elsewhere; mv other sub`` in one batch: the old files stayed until the next scan."""
    home, db = documents.dirs.home, documents.db
    (home / "other").mkdir()
    (home / "other" / "budget.ods").write_text("x")
    os.kill(documents.pid, signal.SIGSTOP)
    try:
        (home / "Documents" / "sub").rename(home / "elsewhere")
        (home / "other").rename(home / "Documents" / "sub")
    finally:
        os.kill(documents.pid, signal.SIGCONT)
    documents.wait_for(lambda: names(db, "budget") == {"budget.ods"}, UPDATE_BUDGET_S)
    assert names(db, "plan") == set(), "plan.txt went with the old folder"
    (home / "Documents" / "sub" / "draft.md").write_text("x")
    documents.wait_for(lambda: names(db, "draft") == {"draft.md"}, UPDATE_BUDGET_S)


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_once_back_the_followed_folders_are_counted_as_the_reference_counts_them(
    implementation: str, xdg_env: paths.XdgDirs, tmp_path: Path
) -> None:
    home = xdg_env.home
    (home / "Documents" / "sub").mkdir(parents=True)
    follow(xdg_env, "~/Documents")
    with Service(implementation, xdg_env, tmp_path / "indexer.log") as service:
        assert watched(service) == 2
        shutil.rmtree(home / "Documents")
        service.wait_for(lambda: watched(service) == 1, UPDATE_BUDGET_S)
        (home / "Documents").mkdir()
        probes = itertools.count()

        def probe_seen() -> bool:  # the reference sees the folder again only after GIO's next poll
            (home / "Documents" / f"probe-{next(probes)}.txt").write_text("x")
            return bool(names(service.db, "probe"))

        service.wait_for(probe_seen, START_TIMEOUT_S)
        (home / "Documents" / "new").mkdir()
        (home / "Documents" / "new" / "budget.ods").write_text("x")
        service.wait_for(lambda: names(service.db, "budget") == {"budget.ods"}, UPDATE_BUDGET_S)
        assert watched(service) == 2, "Documents and new"
    assert service.returncode == 0, service.text()


def test_changes_lost_to_a_full_queue_are_picked_up_at_once(xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """Events beyond inotify's queue are dropped and the overflow reported: the index is rescanned straight away."""
    flood = xdg_env.home / "flood"
    flood.mkdir()
    follow(xdg_env, "~")
    count = int(MAX_QUEUED_EVENTS.read_text()) // 2 + 1  # two events each (created, written): over the queue
    with Service("native", xdg_env, tmp_path / "indexer.log") as service:
        os.kill(service.pid, signal.SIGSTOP)  # it reads nothing while the queue fills and overflows
        try:
            for i in range(count):
                (flood / f"item-{i}.txt").write_bytes(b"")
        finally:
            os.kill(service.pid, signal.SIGCONT)

        def all_files() -> bool:
            status = service.call("status")
            return isinstance(status, dict) and status["files"] == count

        service.wait_for(all_files, OVERFLOW_BUDGET_S)
        assert "some were lost; rescanning" in service.text()
        assert names(service.db, f"item-{count - 1}") == {f"item-{count - 1}.txt"}
    assert service.returncode == 0, service.text()
