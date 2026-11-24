"""File Explorer's budgets, by its built-in timing (AC-FILES-1-1, AC-FILES-1-2).

Judged only on an idle machine (``tests/idle.py``): on a busy one each test fails with "machine busy", never with a
false timing. The budgets are for the installed (release) program: run with
``NEODESK_EXPLORER=target/release/neodesk-explorer`` for the certification figures.
"""

from collections.abc import Callable
from pathlib import Path

import pytest

from tests import idle
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

PRESSES = 50
KEY_TO_WINDOW_MS = 50.0  # AC-FILES-1-1, p95
FILES = 10_000
FIRST_SCREEN_MS = 100.0  # AC-FILES-1-2
COMPLETE_MS = 1000.0


def figure(stats: dict[str, object], part: str, name: str) -> float:
    found = stats[part]
    assert isinstance(found, dict)
    value = found[name]
    assert isinstance(value, float), f"{part}.{name} was not measured: {found}"
    return value


def windows_are(explorer: Explorer, count: int) -> Callable[[], bool]:
    return lambda: len(explorer.titles()) == count


def test_super_e_draws_a_window_within_50_ms_at_p95(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False) as explorer:
        idle.require_idle("Super+E to a drawn window")
        for _ in range(PRESSES):
            before = len(explorer.titles())
            done = explorer.shell.neodesk("explorer")  # what Super+E runs
            assert done.returncode == 0, done.stderr
            assert explorer.wait(windows_are(explorer, before + 1))
            explorer.key("w", "ctrl")
            assert explorer.wait(windows_are(explorer, before))
        stats = explorer.stats()
        p95 = figure(stats, "openings", "p95_ms")
        assert p95 <= KEY_TO_WINDOW_MS, f"p95 {p95:.1f} ms over {PRESSES} presses (load {idle.load():.2f})"


def many(home: Path) -> None:
    folder = home / "many"
    folder.mkdir()
    for i in range(FILES):
        (folder / f"item {i:05}.txt").touch()


def open_many(explorer: Explorer) -> None:
    explorer.go(explorer.home / "many")
    wait_title(explorer, "many")
    assert explorer.wait(lambda: figure_or_none(explorer.stats(), "complete_ms") is not None)


def figure_or_none(stats: dict[str, object], name: str) -> object:
    listing = stats["listing"]
    assert isinstance(listing, dict)
    return listing.get(name)


def test_ten_thousand_files_show_within_100_ms_and_complete_within_a_second(tmp_path: Path) -> None:
    with running(tmp_path, prepare=many) as explorer:
        idle.require_idle("a 10 000-item folder's first screen")
        open_many(explorer)
        stats = explorer.stats()
        first, complete = figure(stats, "listing", "first_ms"), figure(stats, "listing", "complete_ms")
        listing = stats["listing"]
        assert isinstance(listing, dict)
        assert listing["items"] == FILES
        assert first <= FIRST_SCREEN_MS, f"first screen after {first:.1f} ms (load {idle.load():.2f})"
        assert complete <= COMPLETE_MS, f"complete after {complete:.1f} ms (load {idle.load():.2f})"
