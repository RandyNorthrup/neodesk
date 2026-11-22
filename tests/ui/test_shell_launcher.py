"""The native launcher, driven from outside: requests, the keyboard, the accessibility tree and its files.

The reference's launcher scenarios (launcher_behaviour, launcher_history, launcher_a11y) re-expressed outside-in:
AC-LAUNCH-1, 4 and 6, the browsers' history read off the main loop, AC-A11Y-1 for the launcher.
"""

import json
import sqlite3
import subprocess
import time
from pathlib import Path

import pytest

from neodesk.indexer import store, walker
from tests.ui.shell_driver import Shell, name_of, running, wait_for
from tests.ui.test_shell_dock import QUIET, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

VISITS = 20_000  # a well used browser: reading and weighing these used to hold the launcher up
SEARCH_URL = "https://www.google.com/search?q="


def field(shell: Shell) -> dict[str, object] | None:
    return next(
        (n for n in shell.tree() if name_of(n) == "Search" and n["role"] in {"text", "entry"} and n["showing"]), None
    )


def is_open(shell: Shell) -> bool:
    return field(shell) is not None


def rows(shell: Shell) -> list[str]:
    """The result rows showing, as "title, kind" (read from a row's labels: the row box itself carries no name).

    A row is a box of [icon], a box of (title, detail) and the kind; GTK does not expose a plain box's name.
    """
    tree = [n for n in shell.tree() if n["showing"]]
    found = []
    for i, node in enumerate(tree):
        depth = int(str(node["depth"]))
        if node["role"] != "panel":
            continue
        inside = []
        for later in tree[i + 1 :]:
            if int(str(later["depth"])) <= depth:
                break
            inside.append(later)
        texts = [n for n in inside if n["role"] == "panel" and int(str(n["depth"])) == depth + 1]
        kinds = [n for n in inside if n["role"] == "label" and int(str(n["depth"])) == depth + 1]
        if len(texts) != 1 or len(kinds) != 1:
            continue
        titles = [n for n in inside if n["role"] == "label" and int(str(n["depth"])) == depth + 2]
        if titles:
            found.append(f"{name_of(titles[0])}, {name_of(kinds[0])}")
    return found


def index(shell: Shell, names: list[str]) -> None:
    """A ready file index holding these files in the home folder (as the indexer writes it)."""
    db = store.Store(shell.home / ".cache" / "neodesk" / store.DB_NAME)
    db.replace_all([walker.Entry(str(shell.home / n), n, False, 0, 0) for n in names])
    db.set_state(store.IndexState.READY)
    db.close()


def usage(shell: Shell) -> dict[str, int]:
    path = shell.home / ".local" / "state" / "neodesk" / "usage.json"
    return json.loads(path.read_text(encoding="utf-8"))["counts"] if path.exists() else {}


def test_the_launcher_finds_selects_opens_and_closes(tmp_path: Path) -> None:
    with running(tmp_path, config(QUIET)) as shell:
        index(shell, ["browser-notes.txt"])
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
        shell.request("launcher", query="2*21")
        assert wait_for(lambda: "42, ⏎ copies" in rows(shell)), "the calculator answers"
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
