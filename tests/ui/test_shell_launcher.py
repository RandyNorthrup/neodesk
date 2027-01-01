# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The native launcher, driven from outside: requests, the keyboard, the accessibility tree and its files.

The reference's launcher scenarios (launcher_behaviour, launcher_history, launcher_a11y) re-expressed outside-in:
AC-LAUNCH-1, 4 and 6, the browsers' history read off the main loop, AC-A11Y-1 for the launcher.
"""

import json
import re
import sqlite3
import subprocess
import time
from pathlib import Path

import pytest

from tests import index_seed
from tests.ui.shell_driver import Screen, Shell, name_of, running, wait_for
from tests.ui.shell_goldens import settled
from tests.ui.test_shell_dock import QUIET, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

VISITS = 20_000  # a well used browser: reading and weighing these used to hold the launcher up
SEARCH_URL = "https://www.google.com/search?q="
# what opens files and pages: without an app for it, nothing is started
LISTED = "[Default Applications]\ntext/plain=test-browser.desktop\nx-scheme-handler/https=test-browser.desktop\n"


def field(shell: Shell) -> dict[str, object] | None:
    return next(
        (n for n in shell.tree() if name_of(n) == "Search" and n["role"] in {"text", "entry"} and n["showing"]), None
    )


def is_open(shell: Shell) -> bool:
    return field(shell) is not None


def rows(shell: Shell) -> list[str]:
    """The result rows showing, by their accessible names ("title, kind": what a screen reader says)."""
    return [name_of(n) for n in shell.tree() if n["showing"] and n["role"] == "list item"]


def index(shell: Shell, names: list[str]) -> None:
    """A ready file index holding these files in the home folder (as the indexer writes it)."""
    index_seed.seed(
        shell.home / ".cache" / "neodesk" / index_seed.DB_NAME,
        [index_seed.Entry(str(shell.home / n), n) for n in names],
    )


def usage(shell: Shell) -> dict[str, int]:
    path = shell.home / ".local" / "state" / "neodesk" / "usage.json"
    return json.loads(path.read_text(encoding="utf-8"))["counts"] if path.exists() else {}


def test_the_launcher_finds_selects_opens_and_closes(tmp_path: Path) -> None:
    with running(tmp_path, config(QUIET), apps={"mimeapps.list": LISTED}) as shell:
        index(shell, ["browser-notes.txt"])
        (shell.home / "browser-notes.txt").write_text("notes\n", encoding="utf-8")
        assert shell.request("launcher", query="") == {"open": True}
        assert wait_for(lambda: is_open(shell)), "the launcher opens with its search"
        found = field(shell)
        assert found is not None
        assert found["focused"], "and the search has the keyboard"
        shell.type("brow")
        assert wait_for(lambda: rows(shell)[:1] == ["Test Browser, Application"]), "the top hit is the app"
        shown = rows(shell)
        assert shown[-1] == "brow, Web search", "the web search comes last"
        assert shown[1].startswith("browser-notes.txt, "), "the file index's match follows the top hit"
        assert not any("Suggestion" in r for r in shown), "with suggestions off none are asked for"
        shell.key("Down")
        shell.key("Return")
        assert wait_for(lambda: not is_open(shell)), "Enter opens the selection and closes"
        notes = str(shell.home / "browser-notes.txt")
        assert wait_for(lambda: any(a[-2:] == ["open", notes] for a in shell.launches())), "Down selected the second"
        shell.request("launcher", query="brow")
        assert wait_for(lambda: rows(shell)[-1:] == ["brow, Web search"])
        shell.key("Up")  # from the first row, Up stays there; Tab backwards wraps to the last
        shell.key("Tab", modifier="shift")
        shell.key("Return")
        assert wait_for(lambda: any(a[-1] == SEARCH_URL + "brow" for a in shell.launches())), "the web search opens"
        shell.request("launcher", query="browser-notes")
        assert wait_for(
            lambda: "browser-notes.txt, Text file" in rows(shell) or any("browser-notes" in r for r in rows(shell))
        )
        shell.key("Return", modifier="ctrl")
        assert wait_for(lambda: any(a[-2:] == ["open", str(shell.home)] for a in shell.launches())), (
            "Ctrl+Enter reveals"
        )
        shell.request("launcher", query="calc")
        assert wait_for(lambda: is_open(shell))
        shell.key("Escape")
        assert wait_for(lambda: (f := field(shell)) is not None and f["text"] == ""), "Esc clears first"
        assert is_open(shell)
        shell.key("Escape")
        assert wait_for(lambda: not is_open(shell)), "Esc again closes"
        assert shell.request("launcher", query="x") == {"open": True}
        assert shell.request("launcher", query="") == {"open": False}, "the key again closes it"
        assert shell.request("launcher", query="Test Browser") == {"open": True}
        assert wait_for(lambda: rows(shell)[:1] == ["Test Browser, Application"]), rows(shell)
        shell.key("Return")
        assert wait_for(lambda: any("test-browser.desktop" in a[-1] for a in shell.launches())), "an app starts"
        browser_launch = next(a for a in shell.launches() if "test-browser.desktop" in a[-1])
        assert any(
            re.fullmatch(r"--unit=app-neodesk-test\\x2dbrowser-[0-9a-f]{12}\.scope", arg) for arg in browser_launch
        ), browser_launch
        shell.request("launcher", query="2*21")
        assert wait_for(lambda: "42, Calculator" in rows(shell)), "the calculator answers"
        shell.key("Return")
        plain = {k: v for k, v in shell.env.items() if k != "LD_PRELOAD"}

        def pasted() -> str:
            return subprocess.run(
                ["/usr/bin/wl-paste", "-n"], env=plain, capture_output=True, text=True, check=False, timeout=10
            ).stdout

        assert wait_for(lambda: pasted() == "42"), "Enter on the answer copies it"
        assert wait_for(lambda: usage(shell).get("app:test-browser.desktop") == 1), usage(shell)
        counts = usage(shell)
        assert counts.get(f"file:{shell.home / 'browser-notes.txt'}") == 2, "opened and revealed"
        assert not any(k.startswith(("search:", "calc")) for k in counts), "searches and copies are not counted"


def chrome_history(config_home: Path) -> None:
    profile = config_home / "google-chrome" / "Default"
    profile.mkdir(parents=True)
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
    )
    rows = [(f"https://site{i}.example/page", f"Page {i}", i % 50, 0, 0, 0) for i in range(VISITS)]
    rows.append(("https://zebra-crossing.example/", "Zebra crossing guide", 90, 5, 0, 0))
    conn.executemany("INSERT INTO urls VALUES (?, ?, ?, ?, ?, ?)", rows)
    conn.commit()
    conn.close()


def test_the_launcher_opens_before_the_browsers_history_is_read(tmp_path: Path) -> None:
    with running(tmp_path, '[search]\nweb_suggestions = false\nbrowsers = ["google-chrome"]\n') as shell:
        chrome_history(shell.home / ".config")
        started = time.monotonic()
        assert shell.request("launcher", query="zebra") == {"open": True}
        assert time.monotonic() - started < 2, "it answers without waiting for the history"
        assert wait_for(lambda: "Zebra crossing guide, Website" in rows(shell)), "the history's sites then join"
        shell.request("launcher", query="")
        shell.request("launcher", query="zebra")
        assert wait_for(lambda: "Zebra crossing guide, Website" in rows(shell)), "read again on the next open"


def test_the_launcher_is_named_and_reachable_by_keyboard(tmp_path: Path) -> None:
    with running(tmp_path, config(QUIET)) as shell:
        shell.request("launcher", query="calc")
        assert wait_for(lambda: "Calculator, Application" in rows(shell))
        shown = [
            n for n in shell.tree() if n["showing"] and n["role"] in {"text", "entry", "button"} and n["sensitive"]
        ]
        assert shown, "something interactive shows"
        assert all(n["name"] and n["focusable"] for n in shown), shown
        assert "Calculator, Application" in rows(shell), "every row shows its title and kind"
        items = [n for n in shell.tree() if n["showing"] and n["role"] == "list item"]
        assert items, "the results are a list a screen reader can walk"
        assert all(n["name"] for n in items), f"every row is named by what it says: {items}"


MANY_APPS = 30  # the launcher lists eight or more of them: taller than the room under its search
MANY_APP = "[Desktop Entry]\nType=Application\nName=Many App {number:02d}\nExec=/usr/bin/true\nCategories=Utility;\n"
BOTTOM_ROOM = 120  # the pill keeps this clear above the screen's bottom edge (the dock's resting orb is there)
COLUMN = 340  # a column through the pill (680 px wide, centred) clear of the orb
WALLPAPER_DIFFERS = 6  # a channel this far from the plain wallpaper is the pill
EXPANDED = 600  # with its results shown the pill reaches below this (its search alone ends near y 240)
SEPARATOR_SAMPLES = (560, 620, 680, 740, 800)  # across the pill, clear of the hint's text and the rows' kinds
SEPARATOR_BRIGHTER = 9  # the separator line is this much brighter (channels summed) than the glass 2 px around it
HINT_ZONE = (10, 50)  # the separator is this far above the pill's bottom: the hint's line and paddings


def pill_bottom(shot: Screen) -> int:
    """The lowest row of the pill in COLUMN (the wallpaper is plain), or 0 before it shows."""
    wallpaper = shot.at(COLUMN, shot.height - 1)
    return next(
        (
            y
            for y in range(shot.height - 1, 0, -1)
            if max(abs(a - b) for a, b in zip(shot.at(COLUMN, y), wallpaper, strict=True)) > WALLPAPER_DIFFERS
        ),
        0,
    )


def separator(shot: Screen, bottom: int) -> int | None:
    """The row of a 1 px line across the pill just above its bottom (the hint's separator), or None."""
    for y in range(bottom - HINT_ZONE[1], bottom - HINT_ZONE[0]):
        if all(
            sum(shot.at(x, y)) - max(sum(shot.at(x, y - 2)), sum(shot.at(x, y + 2))) >= SEPARATOR_BRIGHTER
            for x in SEPARATOR_SAMPLES
        ):
            return y
    return None


@pytest.mark.parametrize("implementation", ["native"])
def test_with_many_results_the_launcher_keeps_clear_of_the_dock_and_its_hint_apart(
    implementation: str, tmp_path: Path
) -> None:
    """The whole pill stays BOTTOM_ROOM above the screen's bottom, and a line sets the hint apart from the results.

    The owner's report of 2026-11-23: with many results the pill reached over the dock's resting orb (only the results
    were capped, as if they were all of it) and the hint line sat against the last row. Read from the screen alone
    (the reference's rows are not in its accessibility tree).
    """
    _ = implementation
    apps = {f"many-{n:02d}.desktop": MANY_APP.format(number=n) for n in range(MANY_APPS)}
    with running(tmp_path, config(QUIET), apps=apps) as shell:
        assert shell.request("launcher", query="many") == {"open": True}
        assert wait_for(lambda: pill_bottom(shell.screen()) > EXPANDED), "the results show"
        shot = settled(shell)
        bottom = pill_bottom(shot)
        assert bottom < shot.height - BOTTOM_ROOM, f"the pill ends at y {bottom}, inside the bottom {BOTTOM_ROOM} px"
        assert separator(shot, bottom) is not None, "a line sets the hint apart from the results"
