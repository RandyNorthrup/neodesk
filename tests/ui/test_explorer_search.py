# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Search in File Explorer (AC-FILES-1-5): the shared index answers indexed folders, a walk the rest, live.

Results follow files created while they are shown.
The index is built by NeoDesk's own indexer (``neodesk-indexer rebuild``) in the test session, as the launcher's index
is built. A file only the index can reach proves the index answered: it lies in a folder the walk cannot list
(execute-only), which the indexer read before its permissions changed.
"""

import contextlib
import subprocess
import time
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests import idle, index_seed
from tests.integration.indexer_scenario import ready
from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

INDEX_TIMEOUT_S = 120.0
EXECUTE_ONLY = 0o111
OPEN = 0o755
FIRST_RESULTS_MS = 50.0  # AC-FILES-1-5's budget
LIVE_S = 1.0  # a file created meanwhile appears within this


def files(home: Path) -> None:
    (home / "Documents" / "vault").mkdir()
    (home / "Documents" / "vault" / "vault-report.txt").write_text("kept\n", encoding="utf-8")


@contextlib.contextmanager
def indexer(explorer: Explorer) -> Iterator[None]:
    """NeoDesk's file index serving the test home as ``neodesk-indexer.service`` serves the real one.

    A full scan, then following changes: the launcher's index.
    """
    binary = explorer_driver.BINARY.with_name("neodesk-indexer")
    db = explorer.home / ".cache" / "neodesk" / index_seed.DB_NAME
    with subprocess.Popen(  # noqa: S603 - the repository's own binary, in the test session
        [str(binary), "serve"], env=explorer.shell.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ) as service:
        try:
            assert explorer.wait(lambda: ready(db), INDEX_TIMEOUT_S), "the index finished its first scan"
            yield
        finally:
            service.terminate()
            service.wait(timeout=INDEX_TIMEOUT_S)


def search(explorer: Explorer, query: str) -> None:
    explorer.key("f", "ctrl")
    explorer.type(query)
    explorer.key("Return")
    wait_title(explorer, f"Search results for `{query}`")


def test_indexed_folders_answer_from_the_index_and_others_by_walking(tmp_path: Path) -> None:
    outside = tmp_path / "outside" / "deep"
    outside.mkdir(parents=True)
    (outside / "outside-report.txt").write_text("x", encoding="utf-8")
    with running(tmp_path, prepare=files) as explorer, indexer(explorer):
        vault = explorer.home / "Documents" / "vault"
        vault.chmod(EXECUTE_ONLY)
        try:
            explorer.go(explorer.home)
            wait_title(explorer, "home")
            search(explorer, "report")
            assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
            assert explorer.wait(lambda: row(explorer, "vault-report.txt") is not None), (
                "a file only the index knows was found: the index answered"
            )
            # a file created while the results are shown appears by itself
            created = time.monotonic()
            (explorer.home / "fresh-report.txt").write_text("new", encoding="utf-8")
            assert explorer.wait(lambda: row(explorer, "fresh-report.txt") is not None)
            appeared_s = time.monotonic() - created
            # outside the indexed folders, the walk finds it
            explorer.go(tmp_path / "outside")
            wait_title(explorer, "outside")
            search(explorer, "report")
            assert explorer.wait(lambda: row(explorer, "outside-report.txt") is not None)
            stats = explorer.stats()
        finally:
            vault.chmod(OPEN)
    print(f"a new file appeared in the results after {appeared_s:.2f} s, load {idle.load():.2f}")
    if idle.busy() is None:
        assert appeared_s <= LIVE_S, f"a new file appeared after {appeared_s:.2f} s"
    search_times = stats["search"]
    assert isinstance(search_times, dict)
    assert search_times["first_ms"] is not None, "the search's first results were timed"


@pytest.mark.gpu
def test_indexed_search_first_results_within_50_ms(tmp_path: Path) -> None:
    with running(tmp_path, prepare=files, gpu=True) as explorer, indexer(explorer):  # drawn as on the reference machine
        explorer.go(explorer.home)
        wait_title(explorer, "home")
        idle.require_idle("an indexed search's first results")
        search(explorer, "report")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        first = explorer.stats()["search"]
        assert isinstance(first, dict)
        first_ms = first["first_ms"]
        assert isinstance(first_ms, float)
        print(f"indexed search: first results {first_ms:.1f} ms, load {idle.load():.2f}")
        assert first_ms <= FIRST_RESULTS_MS, f"first results after {first_ms:.1f} ms (load {idle.load():.2f})"
