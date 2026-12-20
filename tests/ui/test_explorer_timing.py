# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's budgets, by its built-in timing (AC-FILES-1-1, AC-FILES-1-2).

Judged only on an idle machine (``tests/idle.py``): on a busy one each test fails with "machine busy", never with a
false timing. Drawn on the machine's GPU, as on the reference machine (and as Settings' timings are). The budgets are
for the installed (release) program: run with
``NEODESK_EXPLORER=target/release/neodesk-explorer`` for the certification figures.
"""

import subprocess
from collections.abc import Callable
from pathlib import Path

import pytest

from tests import idle
from tests.ui import explorer_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.gpu, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

PRESSES = 50
KEY_TO_WINDOW_MS = 50.0  # AC-FILES-1-1, p95
FILES = 10_000
FIRST_SCREEN_MS = 100.0  # AC-FILES-1-2
COMPLETE_MS = 1000.0
# Settings, Layout: folders open in Grid. Ctrl+Shift+4 pressed on Home changes no folder's layout (each folder keeps
# its own, VIEW-09), so the Grid figure was once measured in Details.
GRID_BY_DEFAULT = '[explorer]\ndefault_layout = "grid"\n'


def figure(stats: dict[str, object], part: str, name: str) -> float:
    found = stats[part]
    assert isinstance(found, dict)
    value = found[name]
    assert isinstance(value, float), f"{part}.{name} was not measured: {found}"
    return value


def windows_are(explorer: Explorer, count: int) -> Callable[[], bool]:
    return lambda: len(explorer.titles()) == count


def press_super_e(explorer: Explorer) -> subprocess.CompletedProcess[str]:
    """What Super+E runs: ``neodesk explorer``, the build beside the File Explorer under test (release for figures)."""
    command = explorer_driver.BINARY.with_name("neodesk")
    return subprocess.run(  # noqa: S603 - the repository's own binary
        [str(command), "explorer"], env=explorer.shell.env, capture_output=True, text=True, timeout=10, check=False
    )


def test_super_e_draws_a_window_within_50_ms_at_p95(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False, gpu=True) as explorer:
        idle.require_idle("Super+E to a drawn window")
        for _ in range(PRESSES):
            before = len(explorer.titles())
            done = press_super_e(explorer)
            assert done.returncode == 0, done.stderr
            assert explorer.wait(windows_are(explorer, before + 1))
            explorer.key("w", "ctrl")
            assert explorer.wait(windows_are(explorer, before))
        stats = explorer.stats()
        p95 = figure(stats, "openings", "p95_ms")
        print(f"Super+E to a drawn window: p95 {p95:.1f} ms over {PRESSES} presses, load {idle.load():.2f}")
        assert p95 <= KEY_TO_WINDOW_MS, f"p95 {p95:.1f} ms over {PRESSES} presses (load {idle.load():.2f})"


def many(home: Path) -> None:
    folder = home / "many"
    folder.mkdir()
    for i in range(FILES):
        (folder / f"item {i:05}.txt").touch()


def open_many(explorer: Explorer) -> tuple[float, float]:
    """Open the 10 000-item folder; its first screen and complete times, once this listing has measured both.

    While it opens, only File Explorer's own figures (``stats``, a few numbers over its socket) are asked for; the
    window and its items are looked for in the accessibility tree once they are measured. A dump of that tree is a
    new Python process (a core of the two for its start) and thousands of requests that File Explorer answers on the
    thread that draws: asked every 50 ms from the Enter on, it held up the frames being timed (ten runs each on one
    build, 2026-12-01: first screens of 41.6 to 63.4 ms with it, 40.4 to 46.3 without; complete after 0.59 to 0.65 s
    with it, 0.45 to 0.47 without). What is timed is unchanged: from the move to the first frame drawn with items (the
    program's ``first_ms``), which the tree then shows: the window titled with the folder, its first item's row.
    """
    before = explorer.stats()["listing"]
    explorer.go(explorer.home / "many")

    def measured() -> bool:
        listing = explorer.stats()["listing"]
        assert isinstance(listing, dict)
        return listing != before and listing.get("complete_ms") is not None and listing["items"] == FILES

    assert explorer.wait(measured)
    wait_title(explorer, "many")
    first = f"item {0:05}.txt"  # Files' order: the first of the folder's items, at the top of the list
    assert explorer.wait(lambda: row(explorer, first) is not None), f"{first} is not shown"
    stats = explorer.stats()
    return figure(stats, "listing", "first_ms"), figure(stats, "listing", "complete_ms")


def many_in(layout: str) -> Callable[[Path], None]:
    """The 10 000-item folder, in a home whose folders open in ``layout``."""

    def prepare(home: Path) -> None:
        many(home)
        if layout == "Grid":
            config(GRID_BY_DEFAULT)(home)

    return prepare


@pytest.mark.parametrize("layout", ["Details", "Grid"])
def test_ten_thousand_files_show_within_100_ms_and_complete_within_a_second(tmp_path: Path, layout: str) -> None:
    with running(tmp_path, prepare=many_in(layout), gpu=True) as explorer:
        idle.require_idle(f"a 10 000-item folder's first screen in {layout}")
        first, complete = open_many(explorer)
        tiles = explorer.stats()["grid_tiles"]
        assert isinstance(tiles, int)
        assert (tiles > 0) == (layout == "Grid"), f"{tiles} Grid tiles shown: the folder is not in {layout}"
        load = idle.load()
        print(f"{FILES} items in {layout}: first screen {first:.1f} ms, complete {complete:.1f} ms, load {load:.2f}")
        assert first <= FIRST_SCREEN_MS, f"first screen after {first:.1f} ms (load {load:.2f})"
        assert complete <= COMPLETE_MS, f"complete after {complete:.1f} ms (load {load:.2f})"
