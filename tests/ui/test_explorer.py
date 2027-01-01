# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer, driven from outside as a user and the desktop drive it (AC-FILES-1-3, 4, 5, 7, 9, 10, 11).

Each scenario starts ``neodesk-explorer`` in the headless test compositor with a private home holding a fixture tree,
a private session bus (with a private GVfs where the Recycle Bin is needed) and a private accessibility bus. It then
uses only what is outside the process: the keyboard, ``org.freedesktop.FileManager1``, the socket, the accessibility
tree, the files on disk and other programs (``gio trash --list``, a GTK file dialog).
"""

import contextlib
import ctypes
import dataclasses
import os
import subprocess
import sys
import tempfile
import time
import tomllib
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests import index_seed
from tests.explorer_branding import branding_violations
from tests.ui import explorer_driver, shell_driver
from tests.ui.explorer_driver import Explorer, explorer_built, running

if TYPE_CHECKING:
    from collections.abc import Iterator

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

ROOT = Path(__file__).resolve().parents[2]
GIO_TIMEOUT_S = 10.0
DIALOG_TIMEOUT_S = 30.0
FOCUS_SETTLES_S = 0.5  # what GTK does to the keyboard after a menu closes is done by then
# Roles a user acts on: each needs a name a screen reader can say (AC-FILES-1-10).
INTERACTIVE = {
    "button",
    "push button",
    "toggle button",
    "check box",
    "radio button",
    "menu item",
    "page tab",
    "text",
    "entry",
}
# Roles Tab stops at.
TAB_STOPS = {"button", "toggle button"}
MENU_ITEMS = 40  # more than any menu has
TRASH_NOTE = "notes.md"


def window_titled(explorer: Explorer, title: str) -> bool:
    return any(t == f"{title} - File Explorer" for t in explorer.titles())


def wait_title(explorer: Explorer, title: str) -> None:
    assert explorer.wait(lambda: window_titled(explorer, title)), f"no window {title!r}: {explorer.titles()}"


def row(explorer: Explorer, name: str) -> dict[str, object] | None:
    """The showing row of the item called ``name`` (its accessible name starts with the item's name)."""
    return next((n for n in explorer.starting(name) if n["role"] in explorer_driver.ROW_ROLES and n["showing"]), None)


def select(explorer: Explorer, name: str) -> None:
    """Type the item's name to jump to it (VIEW-16), as a user selects by keyboard."""
    explorer.type(name)
    assert explorer.wait(lambda: any(r.startswith(name) for r in explorer.selected_rows())), (
        f"{name} was not selected: {explorer.selected_rows()}"
    )
    time.sleep(explorer_driver.TYPE_AHEAD_S)  # the next letters start a new name, as in Windows


def gio(explorer: Explorer, *args: str) -> str:
    done = subprocess.run(  # noqa: S603 - gio with fixed arguments, in the test session
        ["/usr/bin/gio", *args],
        env=explorer.shell.env,
        capture_output=True,
        text=True,
        timeout=GIO_TIMEOUT_S,
        check=False,
    )
    return done.stdout


# ── AC-FILES-1-10: names and keys ─────────────────────────────────────────────────────────────────────────────────


def pinned(home: Path) -> None:
    bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
    bookmarks.parent.mkdir(parents=True, exist_ok=True)
    bookmarks.write_text((home / "Music").as_uri() + "\n", encoding="utf-8")
    for name in ("a.txt", "b.txt"):  # names that clash when they are pasted
        (home / "Music" / name).write_text("there", encoding="utf-8")
        (home / "Documents" / "Projects" / name).write_text("new", encoding="utf-8")


def unnamed(explorer: Explorer, surface: str) -> list[str]:
    """The controls showing on ``surface`` that a screen reader cannot name, and words it must not say."""
    nodes = [n for n in explorer.shell.tree() if n["showing"]]
    nameless = [n["role"] for n in nodes if n["role"] in INTERACTIVE and not str(n["name"]).strip()]
    branded = [str(n["name"]) for n in nodes if branding_violations(str(n["name"]))]
    return [f"{surface}: a {role} without a name" for role in nameless] + [f"{surface}: {name!r}" for name in branded]


def hides(explorer: Explorer, cls: str) -> bool:
    """Whether no widget of the style class ``cls`` is showing."""
    return not shows(explorer, cls)


def shows(explorer: Explorer, cls: str) -> bool:
    """Whether a widget of the style class ``cls`` is showing."""
    return any(cls in b["classes"] for b in explorer.boxes())


def test_every_control_is_named_and_nothing_says_files(tmp_path: Path) -> None:
    """Every Core surface, read as a screen reader reads it (and the branding rule, AC-FILES-6-5's scan, on each)."""
    wrong: list[str] = []
    with running(tmp_path, gvfs=True, prepare=pinned) as explorer:
        wait_title(explorer, "Home")
        wrong += unnamed(explorer, "Home")
        for name in ("Back", "Forward", "Up", "Refresh", "New tab", "Minimize", "Maximize", "Close", "Search"):
            assert explorer.has(name), f"{name} is not offered"
        projects = explorer.home / "Documents" / "Projects"
        explorer.go(projects)
        wait_title(explorer, "Projects")
        assert explorer.wait(lambda: row(explorer, "a.txt") is not None)
        select(explorer, "a")
        wrong += unnamed(explorer, "Details")
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile"))
        wrong += unnamed(explorer, "Grid")
        explorer.key("1", "ctrl-shift")
        assert explorer.wait(lambda: shows(explorer, "explorer-name-cell"))
        for opener in ("New", "Selection", "Sort", "Layout", "Documents \u203a"):
            # the Layout button opens a flyout (Toolbar.xaml's LayoutFlyout), the others menus
            shown = "explorer-layout-flyout" if opener == "Layout" else "explorer-menu-item"
            assert explorer.act(opener), opener
            assert explorer.wait(partial(shows, explorer, shown)), opener
            wrong += unnamed(explorer, f"{opener}'s menu")
            explorer.key("Escape")
            assert explorer.wait(partial(hides, explorer, shown)), opener
        select(explorer, "a")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: shows(explorer, "explorer-menu-item"))
        wrong += unnamed(explorer, "the item's menu")
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("a.txt"))
        wrong += unnamed(explorer, "renaming")
        explorer.key("Escape")
        assert explorer.wait(lambda: any(r.startswith("a.txt") for r in explorer.selected_rows())), "still selected"
        explorer.key("l", "ctrl")
        assert explorer.wait(explorer.address_bar_has_keys)
        wrong += unnamed(explorer, "the address bar")
        explorer.key("Escape")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: any(t.endswith("Properties") for t in explorer.titles()))
        wrong += unnamed(explorer, "Properties")
        said = sorted({str(n["name"]) for n in explorer.shell.tree() if n["role"] == "label"})
        assert explorer.wait(lambda: explorer.has("Type: Plain Text Document")), f"a value's name: {said}"
        explorer.key("Escape")
        assert explorer.wait(lambda: not any(t.endswith("Properties") for t in explorer.titles()))
        # the clash dialog, and then its job in the status center
        explorer.key("a", "ctrl")
        explorer.key("c", "ctrl")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.key("v", "ctrl")
        assert explorer.wait(lambda: shows(explorer, "explorer-conflict"), DIALOG_TIMEOUT_S)
        wrong += unnamed(explorer, "the clash dialog")
        explorer.key("Return")
        assert explorer.wait(lambda: not shows(explorer, "explorer-conflict"))
        assert explorer.act("Status center")
        assert explorer.wait(lambda: shows(explorer, "explorer-job"))
        wrong += unnamed(explorer, "the status center")
        explorer.key("Escape")
        explorer.go(explorer.home / "Documents")  # the keyboard is back on the Status center button: on to the items
        wait_title(explorer, "Documents")
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        assert explorer.wait(lambda: row(explorer, "a.txt") is not None)
        select(explorer, "a")
        explorer.key("Delete")
        assert explorer.wait(lambda: "Delete item" in explorer.titles(), DIALOG_TIMEOUT_S)
        wrong += unnamed(explorer, "the delete dialog")
        explorer.key("Escape")
        assert explorer.wait(lambda: "Delete item" not in explorer.titles())
        explorer.key("f", "ctrl")
        explorer.type("a.txt")
        explorer.key("Return")
        assert explorer.wait(lambda: row(explorer, "a.txt") is not None)
        wrong += unnamed(explorer, "search results")
        explorer.go("Recycle Bin")
        wait_title(explorer, "Recycle Bin")
        wrong += unnamed(explorer, "the Recycle Bin")
        explorer.open(str(explorer.home / "Documents"))
        explorer.file_manager("ShowFolders", [(explorer.home / "gone").as_uri()])
        assert explorer.wait(lambda: "File Explorer" in explorer.titles())
        wrong += unnamed(explorer, "a message")
    assert wrong == [], "controls a screen reader cannot name"


def test_the_palette_and_hidden_items_are_remembered(tmp_path: Path) -> None:
    """Chosen once, they are there after a restart (Settings, later, sets the same ``[explorer]``).

    The Layout flyout's switches are Files' "Hidden items" and "File extensions" (TB-06, the owner's choice of
    2026-11-29; "Show dot files" is in Settings only).
    """

    def hidden(home: Path) -> None:
        (home / "Documents" / ".hidden").write_text("secret.txt\n", encoding="utf-8")
        (home / "Documents" / "secret.txt").write_text("x", encoding="utf-8")

    def documents(explorer: Explorer) -> None:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report") is not None)

    def names(explorer: Explorer) -> list[str]:
        return [
            str(n["name"]).split(",")[0]
            for n in explorer.shell.tree()
            if n["showing"] and n["role"] in explorer_driver.ROW_ROLES
        ]

    config = Path(".config") / "neodesk" / "config.toml"
    with running(tmp_path, prepare=hidden) as explorer:
        documents(explorer)
        assert row(explorer, "secret.txt") is None
        explorer.key("h", "ctrl")
        assert explorer.wait(lambda: row(explorer, "secret.txt") is not None)
        explorer.key("t", "ctrl-alt")
        assert explorer.wait(lambda: shows(explorer, "fluent-light"))
        assert explorer.act("Layout")  # the Layout flyout's toggles (Toolbar.xaml's ToggleSwitches)
        assert explorer.wait(lambda: explorer.has("File extensions", "switch"))
        assert explorer.act("File extensions", "switch")
        assert explorer.wait(lambda: "report" in names(explorer) and "report.txt" not in names(explorer)), names(
            explorer
        )
        kept = tomllib.loads((explorer.home / config).read_text(encoding="utf-8"))["explorer"]
        chosen = {"theme": "light", "show_hidden_items": True, "show_file_extensions": False}
        assert {key: kept[key] for key in chosen} == chosen
        home = explorer.home
    again = tmp_path / "again"
    (again / "home" / config.parent).mkdir(parents=True)
    (again / "home" / config).write_bytes((home / config).read_bytes())
    with running(again, prepare=hidden) as explorer:
        assert explorer.wait(lambda: shows(explorer, "fluent-light"))
        documents(explorer)
        assert row(explorer, "secret") is not None
        assert "report" in names(explorer), "extensions stay hidden"
        explorer.key("h", "ctrl")
        assert explorer.wait(lambda: row(explorer, "secret") is None), "the switch starts where it was left: on"


@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
def test_renaming_in_place_works_in_every_layout(tmp_path: Path, layout: str) -> None:
    """F2, and a new file made from the toolbar's menu, which closes as the renaming starts."""
    with running(tmp_path) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        explorer.key(layout, "ctrl-shift")
        assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile") == (layout == "4"))
        select(explorer, "notes")
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("notes.md")), "F2 renames in place"
        explorer.type("renamed")  # the name without its extension is selected
        explorer.key("Return")
        assert explorer.wait((documents / "renamed.md").exists)
        assert explorer.wait(lambda: any(r.startswith("renamed.md") for r in explorer.selected_rows())), (
            "it stays selected"
        )
        for made, way in (("New file", "Return"), ("Second", "Escape")):
            assert explorer.act("New")
            assert explorer.wait(lambda: explorer.has("File", "menu item"))
            assert explorer.act("File", "menu item")
            assert explorer.wait(lambda: explorer.editing("New file")), "the new file is renamed in place"
            time.sleep(FOCUS_SETTLES_S)  # the closing menu does not take the keyboard from it
            assert explorer.editing("New file")
            explorer.key("a", "ctrl")
            explorer.type("Second")
            explorer.key(way)
            expected = "Second" if way == "Return" else "New file"
            assert explorer.wait((documents / expected).exists), f"{made}: {expected}"
            assert explorer.wait(lambda: not explorer.editing("Second"))


def test_the_first_item_of_an_empty_folder_is_renamed_in_place(tmp_path: Path) -> None:
    with running(tmp_path, prepare=lambda home: (home / "Documents" / "empty").mkdir()) as explorer:
        empty = explorer.home / "Documents" / "empty"
        explorer.go(empty)
        wait_title(explorer, "empty")
        assert explorer.wait(lambda: explorer.has("This folder is empty."))
        explorer.key("n", "ctrl-shift")
        assert explorer.wait((empty / "New folder").is_dir)
        assert explorer.wait(lambda: explorer.editing("New folder")), "the new folder is renamed in place"
        assert not explorer.has("This folder is empty.")
        explorer.type("First")
        explorer.key("Return")
        assert explorer.wait((empty / "First").is_dir)
        assert explorer.wait(lambda: any(r.startswith("First") for r in explorer.selected_rows()))


@pytest.mark.parametrize("way", ["the command", "ShowItems", "the sidebar", "the address bar"])
def test_the_file_list_has_the_keyboard_after_going_somewhere(tmp_path: Path, way: str) -> None:
    """Down goes to the first file; the sidebar marks where the window is, and the keyboard there changes nothing."""
    with running(tmp_path, open_window=False, prepare=pinned) as explorer:
        music, documents = explorer.home / "Music", explorer.home / "Documents"
        if way == "the command":
            explorer.open(str(music))
        elif way == "ShowItems":
            assert explorer.file_manager("ShowFolders", [music.as_uri()]).returncode == 0
        else:
            explorer.open(str(documents))
            wait_title(explorer, "Documents")
            if way == "the sidebar":
                tab_to(explorer, "Music")
                explorer.key("Return")
            else:
                explorer.go(music)
        wait_title(explorer, "Music")
        assert explorer.wait(lambda: row(explorer, "a.txt") is not None)
        time.sleep(FOCUS_SETTLES_S)
        explorer.key("Down")
        moved = explorer.wait(lambda: any(r.startswith("a.txt") for r in explorer.selected_rows()))
        assert moved, f"the file list has no keyboard: {focused(explorer)}"
        marked = [n["name"] for n in explorer.shell.tree() if n["role"] == "list item" and n.get("selected")]
        assert marked == ["Music"], "the sidebar marks the place"
        tab_to(explorer, "Music")
        explorer.key("Up")
        assert explorer.wait(lambda: focused(explorer)[1] != "Music"), "the keyboard moves in the sidebar"
        assert window_titled(explorer, "Music"), "and goes nowhere by itself"
        marked = [n["name"] for n in explorer.shell.tree() if n["role"] == "list item" and n.get("selected")]
        assert marked == ["Music"], "nor marks another place"


def test_the_sidebar_opens_over_a_narrow_window(tmp_path: Path) -> None:
    """Files' Minimal sidebar (below 641): a button shows it over the content, with the keyboard, until it is closed.

    It stays open while it is used; only the button or a press beside it closes it (no Escape and no Ctrl+B, as in
    Files' SidebarView and ToggleSidebarAction).
    """

    def sidebar(explorer: Explorer) -> bool:
        return shows(explorer, "explorer-sidebar-floating")

    with running(tmp_path, prepare=pinned, sway_config="output HEADLESS-1 resolution 500x780 scale 1\n") as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert not shows(explorer, "explorer-sidebar-pane")
        explorer.key("b", "ctrl")
        time.sleep(FOCUS_SETTLES_S)
        assert not sidebar(explorer), "Ctrl+B is not offered while the sidebar is Minimal"
        assert explorer.act("Toggle the sidebar")
        assert explorer.wait(lambda: sidebar(explorer)), "the button opens it"
        assert explorer.wait(lambda: focused(explorer)[0] == "list item"), "with the keyboard"
        explorer.key("Escape")
        time.sleep(FOCUS_SETTLES_S)
        assert sidebar(explorer), "Escape does not close it"
        assert explorer.act("Toggle the sidebar")
        assert explorer.wait(lambda: not sidebar(explorer)), "the button closes it"
        assert explorer.act("Toggle the sidebar")
        assert explorer.wait(lambda: focused(explorer)[0] == "list item")
        for _ in range(MENU_ITEMS):
            if focused(explorer)[1] == "Music":
                break
            explorer.key("Down")
        explorer.key("Return")
        wait_title(explorer, "Music")
        time.sleep(FOCUS_SETTLES_S)
        assert sidebar(explorer), "choosing an item leaves it open"
        # a click beside it closes it, and does nothing else
        wide, high = shell_driver.SCREEN  # the test pointer's range, on this smaller screen
        explorer.shell.click(450 * wide / 500, 500 * high / 780)
        assert explorer.wait(lambda: not sidebar(explorer)), "a click beside it closes it"
        assert window_titled(explorer, "Music")


def test_a_sidebar_made_compact_by_the_user_stays_compact(tmp_path: Path) -> None:
    """Ctrl+B makes it compact and expanded again; a window made narrow and wide again has it as the user left it."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert shows(explorer, "explorer-sidebar-pane")
        assert not shows(explorer, "explorer-sidebar-compact")
        for compact in (True, False):
            explorer.key("b", "ctrl")
            toggled = explorer.wait(lambda compact=compact: shows(explorer, "explorer-sidebar-compact") == compact)  # type: ignore[misc]
            assert toggled, "Ctrl+B switches Expanded and Compact"
            explorer.shell.resize_screen(500, 800)
            assert explorer.wait(lambda: explorer.has("Toggle the sidebar"))
            assert explorer.wait(lambda: not shows(explorer, "explorer-sidebar-pane"))
            explorer.shell.resize_screen(1280, 800)
            assert explorer.wait(lambda: not explorer.has("Toggle the sidebar"))
            assert explorer.wait(lambda: shows(explorer, "explorer-sidebar-pane"))
            time.sleep(FOCUS_SETTLES_S)
            kept = shows(explorer, "explorer-sidebar-compact") == compact
            assert kept, f"it was left {'compact' if compact else 'expanded'}, and is not any more"


def test_a_window_opened_on_home_has_the_keyboard(tmp_path: Path) -> None:
    """Return opens the first card: no Tab through the toolbar first."""
    with running(tmp_path, prepare=pinned, open_window=False) as explorer:
        explorer.open()
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Local Disk (C:)"))
        time.sleep(FOCUS_SETTLES_S)
        assert focused(explorer)[1] == "Music", f"the first card has the keyboard: {focused(explorer)}"
        explorer.key("Return")
        wait_title(explorer, "Music")


SECONDS_AGO = "seconds ago"
WATCHED_S = 4.0
DATED = ("a.txt", "b.txt", "c.txt")


def ages(explorer: Explorer, window: str) -> list[int]:
    """The seconds each "n seconds ago" in ``window`` says."""
    said = [b["text"] for b in explorer.boxes() if b["window"] == window and (b["text"] or "").endswith(SECONDS_AGO)]
    return [int(text.split()[0]) for text in said]


def test_a_date_is_true_when_it_comes_on_screen(tmp_path: Path) -> None:
    """Rows made beforehand and shown later (End) say what is true then, not when they were made."""
    made = time.time() - 5

    def dated(home: Path) -> None:
        folder = home / "Documents" / "dated"
        folder.mkdir(parents=True)
        for i in range(NUMBERED):
            (folder / f"item-{i:02}.txt").write_text("x", encoding="utf-8")
            os.utime(folder / f"item-{i:02}.txt", (made, made))

    with running(tmp_path, prepare=dated) as explorer:
        explorer.go(explorer.home / "Documents" / "dated")
        wait_title(explorer, "dated")
        assert explorer.wait(lambda: ages(explorer, "dated - File Explorer"))
        time.sleep(WATCHED_S)
        for key in ("End", "Home"):
            explorer.key(key)
            time.sleep(0.3)
            before = time.time() - made
            said = ages(explorer, "dated - File Explorer")
            after = time.time() - made
            late = [age for age in said if not before - 1.5 <= age <= after + 0.5]
            assert said, "dates are on screen"
            assert not late, f"{key}: {after:.1f} s old, rows say {sorted(set(said))}"
            time.sleep(WATCHED_S)


def test_dates_stay_true_while_they_are_shown(tmp_path: Path) -> None:
    """Files says them again every second (BaseShellPage.xaml.cs, GeneralPage.xaml.cs); rows never contradict."""
    made = time.time() - 5

    def dated(home: Path) -> None:
        folder = home / "Documents" / "dated"
        folder.mkdir(parents=True)
        for name in DATED:
            (folder / name).write_text("x", encoding="utf-8")
            os.utime(folder / name, (made, made))

    def true_of(window: str, least: int) -> bool:
        before = time.time() - made
        said = ages(explorer, window)
        after = time.time() - made
        return len(said) >= least and len(set(said)) == 1 and before - 1.5 <= said[0] <= after + 0.5

    with running(tmp_path, prepare=dated) as explorer:
        explorer.go(explorer.home / "Documents" / "dated")
        wait_title(explorer, "dated")
        window = "dated - File Explorer"
        assert explorer.wait(lambda: len(ages(explorer, window)) == len(DATED))
        time.sleep(WATCHED_S)
        kept = explorer.wait(lambda: true_of(window, len(DATED)), 2.0)
        assert kept, f"{time.time() - made:.1f} s old, the rows say {ages(explorer, window)}"
        select(explorer, "a.txt")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: "Properties" in explorer.titles())  # Files' title (FilePropertiesHelpers)
        first = ages(explorer, "Properties")
        time.sleep(WATCHED_S)
        later = ages(explorer, "Properties")
        older = [b - a for a, b in zip(first, later, strict=True)]
        assert older, "it says the dates"
        assert min(older) >= WATCHED_S - 1, f"Properties said {first}, and {WATCHED_S:g} s later {later}"


MANY = 10_000
# What is kept goes up and down by 5 to 7 MB over several rounds (GTK's caches), so the least of four is compared with
# the least of the next four. Measured over 30 rounds: 66 MB after the first one, 70 to 77 MB from the eleventh on. When
# File Explorer hands nothing back, it is 114 MB after the first one, and 173 to 175 MB from the fourth on.
COMPARED_ROUNDS = 4
GROWTH_KB = 8 * 1024  # it is 1 MB, and 59 MB when nothing is handed back
HANDED_BACK_S = 4.0  # past SETTLE
PR_SET_THP_DISABLE = 41  # linux/prctl.h


def anonymous_kb(pid: int) -> int:
    lines = Path(f"/proc/{pid}/smaps_rollup").read_text(encoding="utf-8").splitlines()
    return next(int(line.split()[1]) for line in lines if line.startswith("Anonymous:"))


@contextlib.contextmanager
def no_huge_pages() -> Iterator[None]:
    """Programs started meanwhile get no huge pages.

    The kernel puts the small pages of a program together to huge ones at times of its own, and fills what the program
    handed back in between. File Explorer went from 73 to 102 MB that way, as its huge pages went from 4 to 41 MB, with
    the same amount allocated.
    """
    prctl = ctypes.CDLL(None).prctl
    assert prctl(PR_SET_THP_DISABLE, 1, 0, 0, 0) == 0
    try:
        yield
    finally:
        assert prctl(PR_SET_THP_DISABLE, 0, 0, 0, 0) == 0


def test_a_large_folder_leaves_no_memory_behind(tmp_path: Path) -> None:
    def big(home: Path) -> None:
        (home / "big").mkdir()
        for i in range(MANY):
            (home / "big" / f"item {i:05}.txt").touch()

    with no_huge_pages(), running(tmp_path, prepare=big, open_window=False) as explorer:
        kept = []
        for _ in range(2 * COMPARED_ROUNDS):
            explorer.open(str(explorer.home / "big"))
            wait_title(explorer, "big")
            assert explorer.wait(lambda: explorer.has(f"{MANY:,} items", "label"), DIALOG_TIMEOUT_S)
            explorer.key("w", "ctrl")
            assert explorer.wait(lambda: explorer.titles() == [])
            time.sleep(HANDED_BACK_S)
            kept.append(anonymous_kb(explorer.shell.process.pid))
        before, after = min(kept[:COMPARED_ROUNDS]), min(kept[COMPARED_ROUNDS:])
        assert after - before < GROWTH_KB, f"kept after each closing (kB): {kept}"


def focused(explorer: Explorer) -> tuple[str, str]:
    """The role and name of what has the keyboard."""
    nodes = [n for n in explorer.shell.tree() if n["focused"] and n["showing"]]
    return (str(nodes[-1]["role"]), str(nodes[-1]["name"])) if nodes else ("", "")


def tab_to(explorer: Explorer, name: str) -> None:
    """Tab to the sidebar, and to its item called ``name``."""
    for key in ("Tab", "Up", "Down"):
        for _ in range(MENU_ITEMS):
            if focused(explorer) == ("list item", name):
                return
            if key == "Tab" and focused(explorer)[0] == "list item":
                break
            explorer.key(key)
    msg = f"the keyboard does not reach {name}: {focused(explorer)}"
    raise AssertionError(msg)


def down_to(explorer: Explorer, name: str) -> None:
    """Down in an open menu, to the item called ``name``."""
    for _ in range(MENU_ITEMS):
        if focused(explorer)[1] == name:
            return
        explorer.key("Down")
    msg = f"Down does not reach {name}"
    raise AssertionError(msg)


def reached_by_tab(explorer: Explorer, most: int = 60) -> set[str]:
    """The names Tab goes to, once round the window, and Shift+Tab (GTK enters a toolbar where it was last left)."""
    names: set[str] = set()
    for modifier in ("", "shift"):
        found: list[tuple[str, str]] = []
        for _ in range(most):
            here = focused(explorer)
            if len(found) > 1 and here == found[0]:
                break
            found.append(here)
            explorer.key("Tab", modifier)
        names |= {name for _, name in found}
    return names


def test_ctrl_tab_goes_to_the_next_tab_while_the_list_has_the_keyboard(tmp_path: Path) -> None:
    """KEY-20: Ctrl+Tab and Ctrl+Shift+Tab go from tab to tab wherever the keyboard is, the file list too.

    GtkScrolledWindow binds both to moving the focus out of it, which took them from the window while the list had the
    keyboard (found on 2026-12-01).
    """
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        explorer.key("Tab", "ctrl")
        wait_title(explorer, "Documents")
        select(explorer, "report.txt")  # the list has the keyboard
        assert focused(explorer)[1].startswith("report.txt"), focused(explorer)
        explorer.key("Tab", "ctrl")
        wait_title(explorer, "Home")
        explorer.key("Tab", "ctrl")
        wait_title(explorer, "Documents")
        select(explorer, "report.txt")
        explorer.key("Tab", "ctrl-shift")
        wait_title(explorer, "Home")


def test_tab_reaches_every_control_of_the_window(tmp_path: Path) -> None:
    with running(tmp_path, prepare=pinned) as explorer:
        for place, title in ((None, "Home"), (explorer.home / "Documents", "Documents")):
            if place is not None:
                explorer.go(place)
            wait_title(explorer, title)
            if place is not None:
                assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
                select(explorer, "notes")
            # a control that cannot be used now (Back with nowhere to go) takes no keyboard
            usable = {
                str(b["text"]) for b in explorer.boxes() if b["node"] == "button" and b["sensitive"] and b["text"]
            }
            named = {str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] in TAB_STOPS}
            disabled = {"Back", "Forward", "Up"} | ({"Cut", "Copy", "Paste", "Rename", "Delete", "Properties"})
            disabled = disabled if place is None else {"Back", "Forward", "Paste"}
            reached = reached_by_tab(explorer)
            assert usable <= named
            assert named - reached - disabled == set(), f"{title}: Tab never reaches these"


def test_menus_work_from_the_keyboard(tmp_path: Path) -> None:
    with running(tmp_path, prepare=pinned) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "notes")
        explorer.key("F10", "shift")
        # the primary row of icons is the first item: its first button has the keyboard (FastContextFlyout)
        assert explorer.wait(lambda: focused(explorer) == ("button", "Cut")), focused(explorer)
        explorer.key("Right")
        assert explorer.wait(lambda: focused(explorer) == ("button", "Copy")), "Right goes along the row"
        explorer.key("Left")
        assert explorer.wait(lambda: focused(explorer) == ("button", "Cut"))
        names = [focused(explorer)[1]]
        for _ in range(20):
            explorer.key("Down")
            names.append(focused(explorer)[1])
            if names[-1] == "Cut":
                break
        shown = [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "menu item"]
        assert names[1:-1] == shown, "Down goes through every item and round to the row"
        explorer.key("Up")
        assert focused(explorer)[1] == shown[-1]
        explorer.key("Home")
        explorer.key("Down")
        explorer.key("Down")
        assert focused(explorer)[1] == "Open with"
        explorer.key("Right")
        assert explorer.wait(lambda: focused(explorer)[1] not in shown), "Right opens the submenu, on its first item"
        explorer.key("Left")
        assert explorer.wait(lambda: focused(explorer)[1] == "Open with"), "Left goes back"
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        # an action only a menu has: Add to Favorites
        select(explorer, "notes")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: focused(explorer)[1] == "Cut")
        down_to(explorer, "Add to Favorites")
        explorer.key("Return")
        assert explorer.wait(lambda: explorer.has("notes.md", "list item")), "it is in the sidebar"
        # the sidebar's own menu: unpin the folder
        explorer.go("Home")
        wait_title(explorer, "Home")
        for _ in range(60):
            if focused(explorer) == ("list item", "Music"):
                break
            explorer.key("Tab")
        assert focused(explorer) == ("list item", "Music")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: explorer.has("Unpin from Sidebar", "menu item"))
        down_to(explorer, "Unpin from Sidebar")
        explorer.key("Return")
        assert explorer.wait(lambda: not explorer.has("Music", "list item")), "unpinned"


def numbered(home: Path) -> None:
    (home / "Documents" / "numbered").mkdir(parents=True)
    for i in range(NUMBERED):
        (home / "Documents" / "numbered" / f"item-{i:02}.txt").write_text("x", encoding="utf-8")


def chosen(explorer: Explorer, name: str) -> bool:
    """Whether ``name`` is the one item selected."""
    return explorer.wait(lambda: {r.split(".")[0] for r in explorer.selected_rows() if ".txt" in r} == {name}, 3.0)


@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
@pytest.mark.parametrize("how", ["Menu", "Shift+F10", "a click"])
def test_the_keyboard_is_back_in_the_list_after_a_menu(tmp_path: Path, how: str, layout: str) -> None:
    """Escape closes the menu and the arrows, Home and End go on from where they were."""
    with running(tmp_path, prepare=numbered) as explorer:
        explorer.go(explorer.home / "Documents" / "numbered")
        wait_title(explorer, "numbered")
        explorer.key(layout, "ctrl-shift")
        assert explorer.wait(lambda: row(explorer, "item-03") is not None)
        select(explorer, "item-03")
        if how == "Menu":
            explorer.key("Menu")
        elif how == "Shift+F10":
            explorer.key("F10", "shift")
        else:
            box = next(b for b in explorer.boxes() if b["text"] == "item-03.txt" and b["node"] == "label")
            x, y, w, h = box["box"]
            top = next(b["box"] for b in explorer.boxes() if b["depth"] == 0)
            at = next(n for n in explorer.shell.tree() if n["role"] == "frame")["extents"]
            assert isinstance(at, list)
            explorer.shell.click(x - top[0] + w / 2 + 2, y - top[1] + h / 2 + TITLE_BAR, "right")
        assert explorer.wait(lambda: shows(explorer, "explorer-menu-item"))
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        time.sleep(FOCUS_SETTLES_S)
        explorer.key("Right" if layout == "4" else "Down")
        assert chosen(explorer, "item-04"), f"an arrow after {how} and Escape: {explorer.selected_rows()}"
        explorer.key("End")
        assert chosen(explorer, f"item-{NUMBERED - 1:02}"), f"End selects the last: {explorer.selected_rows()}"
        explorer.key("Home")
        assert chosen(explorer, "item-00"), f"Home selects the first: {explorer.selected_rows()}"


TITLE_BAR = 24  # the test compositor's, above a window
NUMBERED = 60


def test_sorting_and_the_window_from_the_keyboard(tmp_path: Path) -> None:
    with running(tmp_path, prepare=pinned) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)

        def button(name: str) -> None:
            for _ in range(60):
                if focused(explorer)[1] == name:
                    return
                explorer.key("Tab")
            msg = f"Tab does not reach {name}"
            raise AssertionError(msg)

        def choose(opener: str, item: str, through: str = "") -> None:
            button(opener)
            explorer.key("Return")
            assert explorer.wait(lambda: shows(explorer, "explorer-menu-item"))
            if through:  # a submenu on the way: Right opens it
                assert explorer.wait(lambda: focused(explorer)[1] == through)
                explorer.key("Right")
            for _ in range(20):
                if focused(explorer)[1] == item:
                    break
                explorer.key("Down")
            assert focused(explorer)[1] == item
            explorer.key("Return")
            assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))

        def rows() -> list[str]:
            return [str(n["name"]).split(" ")[0] for n in explorer.shell.tree() if n["role"] == "table row"]

        def selected() -> int:
            nodes = explorer.shell.tree()
            return sum(1 for n in nodes if n["role"] == "table row" and n.get("selected") and n["showing"])

        header, folder, *names = rows()
        choose("Sort", "Descending", through="Sort by")  # Toolbar.xaml's SortByMenu
        assert explorer.wait(lambda: rows() == [header, folder, *reversed(names)]), rows()
        choose("Selection", "Select all")
        assert explorer.wait(lambda: selected() == len(names) + 1), selected()
        choose("Selection", "Invert selection")
        assert explorer.wait(lambda: selected() == 0)
        # the Layout flyout: its layouts are buttons, the keyboard on the shown one's
        button("Layout")
        explorer.key("Return")
        assert explorer.wait(lambda: focused(explorer)[1] == "Details")
        explorer.key("Tab")
        assert explorer.wait(lambda: focused(explorer)[1] == "Grid")
        explorer.key("Return")
        assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile"))
        choose("New", "File")
        documents = explorer.home / "Documents"
        assert explorer.wait(lambda: any(p.is_file() and "New" in p.name for p in documents.iterdir()))
        explorer.key("Escape")
        # Ctrl+F: search, and the results have the keyboard
        explorer.key("f", "ctrl")
        explorer.type("report")
        explorer.key("Return")
        wait_title(explorer, "Search results for `report`")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "report")
        explorer.key("Left", "alt")
        wait_title(explorer, "Documents")
        # Ctrl+B makes the sidebar compact, Ctrl+N opens a window, Ctrl+Z after Delete puts the file back (Core's keys)
        explorer.key("b", "ctrl")
        assert explorer.wait(lambda: shows(explorer, "explorer-sidebar-compact"))
        explorer.key("n", "ctrl")
        assert explorer.wait(lambda: len(explorer.titles()) == 2)
        button("Maximize")
        explorer.key("Return")


def test_core_actions_work_from_the_keyboard(tmp_path: Path) -> None:
    with running(tmp_path) as explorer:
        home = explorer.home
        wait_title(explorer, "Home")
        explorer.go(home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        # New folder (Ctrl+Shift+N) is renamed in place at once
        explorer.key("n", "ctrl-shift")
        assert explorer.wait((home / "Documents" / "New folder").is_dir)
        assert explorer.wait(lambda: explorer.editing("New folder")), "the new folder is renamed in place"
        explorer.type("Fresh")
        explorer.key("Return")
        assert explorer.wait(
            lambda: (home / "Documents" / "Fresh").is_dir() and not (home / "Documents" / "New folder").exists()
        )
        # F2 renames the selection
        select(explorer, "report")
        explorer.key("F2")
        assert explorer.wait(lambda: explorer.editing("report.txt"))
        explorer.type("summary")  # the name without the extension is selected, as Windows selects it
        explorer.key("Return")
        assert explorer.wait((home / "Documents" / "summary.txt").exists)
        assert not (home / "Documents" / "report.txt").exists()
        # Ctrl+Z undoes the rename
        explorer.key("z", "ctrl")
        assert explorer.wait((home / "Documents" / "report.txt").exists)
        # Ctrl+C, into a folder (Enter), Ctrl+V
        select(explorer, "notes")
        explorer.key("c", "ctrl")
        select(explorer, "Projects")
        explorer.key("Return")
        wait_title(explorer, "Projects")
        explorer.key("v", "ctrl")
        assert explorer.wait((home / "Documents" / "Projects" / "notes.md").exists)
        assert (home / "Documents" / "notes.md").exists(), "a copy leaves the original"
        # Alt+Left goes back, Alt+Right forward, Alt+Up up
        explorer.key("Left", "alt")
        wait_title(explorer, "Documents")
        explorer.key("Right", "alt")
        wait_title(explorer, "Projects")
        explorer.key("Up", "alt")
        wait_title(explorer, "Documents")
        # Ctrl+T opens a tab, Ctrl+W closes it
        tabs = len(explorer.shell.showing("Close tab"))
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: len(explorer.shell.showing("Close tab")) == tabs + 1)
        explorer.key("w", "ctrl")
        assert explorer.wait(lambda: len(explorer.shell.showing("Close tab")) == tabs)
        wait_title(explorer, "Documents")
        # Alt+Enter: Properties
        select(explorer, "notes")
        explorer.key("Return", "alt")
        assert explorer.wait(lambda: "Properties" in explorer.titles())
        explorer.key("Escape")
        assert explorer.wait(lambda: not any(t.endswith("Properties") for t in explorer.titles()))


KEY_ROUNDS = 24
KEY_STEP_S = 0.004  # the key lands across the removal of the focused row and the frame after it


def victims(home: Path) -> None:
    for i in range(KEY_ROUNDS):
        (home / "Documents" / f"victim{i:02}.txt").write_text("x", encoding="utf-8")


def test_a_key_right_after_the_focused_item_goes_is_not_lost(tmp_path: Path) -> None:
    with running(tmp_path, prepare=victims) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        lost = []
        for i in range(KEY_ROUNDS):
            select(explorer, f"victim{i:02}")
            (explorer.home / "Documents" / f"victim{i:02}.txt").unlink()
            time.sleep(0.04 + i * KEY_STEP_S)  # changes are applied 50 ms after the first: 40 to 132 ms are swept
            explorer.key("l", "ctrl")  # once
            if not explorer.wait(explorer.address_bar_has_keys, 3.0):
                lost.append(i)
            explorer.key("Escape")
            assert explorer.wait(lambda: not explorer.address_bar_has_keys())
        assert lost == [], "Ctrl+L reached the window every time"
        stats = explorer.request("stats")
        assert isinstance(stats, dict)
        assert stats["orphaned_focus"] == 0, "focus was left on a removed row"


# ── AC-FILES-1-2: a large folder in Grid ──────────────────────────────────────────────────────────────────────────
LARGE = 2000


def large(home: Path) -> None:
    folder = home / "large"
    folder.mkdir()
    for i in range(LARGE):
        (folder / f"item {i:04}.txt").touch()


def test_a_large_folder_in_grid_makes_tiles_only_around_what_is_shown(tmp_path: Path) -> None:
    """GTK keeps 30 rows of the Grid's most columns made; unbounded, that was a tile for every item (minutes)."""
    with running(tmp_path, prepare=large) as explorer:
        explorer.go(explorer.home / "large")
        wait_title(explorer, "large")
        assert explorer.wait(lambda: explorer.has(f"{LARGE:,} items", "label"), DIALOG_TIMEOUT_S)
        explorer.key("4", "ctrl-shift")  # Grid, in the folder (each folder has its own layout: VIEW-09)
        assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile"))
        assert explorer.has("item 0000.txt"), "the Grid shows the folder's items"
        tiles = explorer.stats()["grid_tiles"]
        assert isinstance(tiles, int)
        assert 0 < tiles < LARGE // 2, f"{tiles} tiles made for {LARGE} items"


# ── AC-FILES-1-7: FileManager1, the command and xdg-open ─────────────────────────────────────────────────────────


def test_other_apps_show_folders_and_items_through_file_manager1(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False) as explorer:
        report = explorer.home / "Documents" / "report.txt"
        done = explorer.file_manager("ShowItems", [report.as_uri()])
        assert done.returncode == 0, done.stderr
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: any(r.startswith("report.txt") for r in explorer.selected_rows())), (
            "ShowItems selects the item"
        )
        assert explorer.file_manager("ShowFolders", [(explorer.home / "Music").as_uri()]).returncode == 0
        wait_title(explorer, "Music")


def selected_in(explorer: Explorer, folder: str, item: str) -> bool:
    """Whether a window shows ``folder`` with ``item`` selected."""
    return window_titled(explorer, folder) and any(r.startswith(item) for r in explorer.selected_rows())


@contextlib.contextmanager
def beside(explorer: Explorer, *argv: str) -> Iterator[shell_driver.Shell]:
    """Another NeoDesk program running in File Explorer's session (yielded: its tree and its socket)."""
    process = subprocess.Popen(  # noqa: S603 - NeoDesk's own programs
        argv, env=explorer.shell.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True
    )
    try:
        yield dataclasses.replace(explorer.shell, process=process)
    finally:
        process.terminate()
        process.wait(timeout=DIALOG_TIMEOUT_S)


def test_the_launchers_ctrl_enter_shows_the_item_in_file_explorer(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False) as explorer:
        photo = explorer.home / "Pictures" / "holiday.png"
        photo.touch()
        (explorer.home / ".cache" / "neodesk").mkdir(parents=True, exist_ok=True)
        index_seed.seed(
            explorer.home / ".cache" / "neodesk" / index_seed.DB_NAME,
            [index_seed.Entry(str(photo), photo.name)],
        )
        with beside(explorer, str(shell_driver.BINARY)) as shell:
            assert explorer.wait(shell.answers), "neodesk-shell runs beside File Explorer"
            shell.request("launcher", query="holiday")
            assert explorer.wait(lambda: any("holiday.png" in str(n["name"]) for n in shell.tree() if n["showing"]))
            explorer.key("Return", "ctrl")
            assert explorer.wait(lambda: selected_in(explorer, "Pictures", "holiday.png")), explorer.titles()


def test_the_viewers_show_in_folder_shows_the_picture_in_file_explorer(tmp_path: Path) -> None:
    with running(tmp_path, open_window=False) as explorer:
        photo = explorer.home / "Pictures" / "photo.png"
        name = "Show in folder (Ctrl+Enter)"
        viewer_bin = str(explorer_driver.BINARY.with_name("neodesk-view"))
        with beside(explorer, viewer_bin, str(photo)) as viewer:
            assert explorer.wait(lambda: viewer.showing(name)), "the viewer has the button"
            assert viewer.act(name)
            assert explorer.wait(lambda: selected_in(explorer, "Pictures", "photo.png")), explorer.titles()


def test_the_command_and_xdg_open_reach_file_explorer(tmp_path: Path) -> None:
    entry = (ROOT / "data" / "applications" / "org.neodesk.FileExplorer.desktop").read_text(encoding="utf-8")
    command = explorer_driver.BINARY.with_name("neodesk")
    apps = {"org.neodesk.FileExplorer.desktop": entry.replace("Exec=neodesk explorer", f"Exec={command} explorer")}

    def default_folder_app(home: Path) -> None:
        (home / ".config").mkdir(exist_ok=True)
        (home / ".config" / "mimeapps.list").write_text(
            "[Default Applications]\ninode/directory=org.neodesk.FileExplorer.desktop\n", encoding="utf-8"
        )

    with running(tmp_path, open_window=False, prepare=default_folder_app, apps=apps) as explorer:
        neodesk = explorer.shell.neodesk("explorer", str(explorer.home / "Documents"))
        assert neodesk.returncode == 0, neodesk.stderr
        wait_title(explorer, "Documents")
        opened = subprocess.run(  # noqa: S603 - gio, as xdg-open runs it outside a desktop that has its own
            ["/usr/bin/gio", "open", str(explorer.home / "Music")],
            env=explorer.shell.env,
            capture_output=True,
            text=True,
            timeout=GIO_TIMEOUT_S,
            check=False,
        )
        assert opened.returncode == 0, opened.stderr
        wait_title(explorer, "Music")


def test_what_is_not_there_is_told_and_never_another_folder(tmp_path: Path) -> None:
    """A path that does not exist, from every caller: the message, and no window on some other folder."""

    def told(explorer: Explorer, path: Path) -> bool:
        words = f"File Explorer can't find '{path}'. Check the spelling and try again."
        return explorer.wait(lambda: explorer.has(words, "label"))

    def dismissed(explorer: Explorer, titles: list[str]) -> bool:
        explorer.key("Return")
        return explorer.wait(lambda: sorted(explorer.titles()) == sorted(titles))

    with running(tmp_path, open_window=False) as explorer:
        gone = explorer.home / "nonexistent_folder"
        # the command: told on screen, with no folder's window, and an error to whoever ran it
        done = explorer.shell.neodesk("explorer", str(gone))
        assert done.returncode != 0
        assert "can't find" in done.stderr, done.stderr
        assert told(explorer, gone)
        assert explorer.titles() == ["File Explorer"], "the message alone"
        assert dismissed(explorer, [])
        # with a place that is there beside it, that place opens and the other is told over it
        assert explorer.shell.neodesk("explorer", str(gone), str(explorer.home / "Music")).returncode != 0
        assert told(explorer, gone)
        wait_title(explorer, "Music")
        assert dismissed(explorer, ["Music - File Explorer"])
        # other apps: a folder that is gone is an error to them and told; nothing else is shown for it
        for method in ("ShowFolders", "ShowItemProperties"):
            assert explorer.file_manager(method, [gone.as_uri()]).returncode != 0, method
            assert told(explorer, gone), method
            assert dismissed(explorer, ["Music - File Explorer"]), method
        inside = gone / "file.txt"
        assert explorer.file_manager("ShowItems", [inside.as_uri()]).returncode != 0
        assert told(explorer, inside)
        assert dismissed(explorer, ["Music - File Explorer"])
        # an item that is gone from a folder that is there: its folder, with the item told over it
        missing = explorer.home / "Documents" / "gone.txt"
        assert explorer.file_manager("ShowItems", [missing.as_uri()]).returncode == 0
        assert told(explorer, missing)
        wait_title(explorer, "Documents")
        assert dismissed(explorer, ["Documents - File Explorer"])
        # xdg-open's path (gio open) refuses by itself what is not there
        opened = subprocess.run(  # noqa: S603 - gio with fixed arguments, in the test session
            ["/usr/bin/gio", "open", str(gone)], env=explorer.shell.env, timeout=GIO_TIMEOUT_S, check=False
        )
        assert opened.returncode != 0
        assert explorer.titles() == ["Documents - File Explorer"]
        # typed in the address bar
        explorer.go(gone)
        assert explorer.wait(lambda: any("no longer there" in str(n["name"]) for n in explorer.shell.tree()))


def test_a_first_start_on_a_missing_path_tells_it(tmp_path: Path) -> None:
    gone = tmp_path / "gone"
    command = [str(explorer_driver.BINARY), "--open", str(gone)]
    with running(tmp_path, open_window=False, command=command) as explorer:
        words = f"File Explorer can't find '{gone}'. Check the spelling and try again."
        assert explorer.wait(lambda: explorer.has(words, "label"))
        assert explorer.titles() == ["File Explorer"], "the message alone"


# ── AC-FILES-1-9: Pin to Sidebar and Add to Favorites ─────────────────────────────────────────────────────────────

DIALOG = """
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk
app = Gtk.Application(application_id="org.neodesk.test.Dialog")
def show(app):
    dialog = Gtk.FileChooserDialog(title="Other app", action=Gtk.FileChooserAction.OPEN, application=app)
    dialog.set_current_folder(Gio.File.new_for_path(sys.argv[1]))
    dialog.present()
    print("shown", flush=True)
app.connect("activate", show)
app.run([])
"""


def test_a_pinned_folder_reaches_other_apps_dialogs_and_a_favorite_does_not(tmp_path: Path) -> None:
    with running(tmp_path) as explorer:
        home = explorer.home
        explorer.go(home / "Documents")
        wait_title(explorer, "Documents")
        select(explorer, "Projects")
        explorer.key("Menu")
        assert explorer.wait(lambda: explorer.has("Pin to Sidebar")), "the folder's menu offers Pin to Sidebar"
        assert explorer.act("Pin to Sidebar")
        bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
        projects = (home / "Documents" / "Projects").as_uri()
        assert explorer.wait(lambda: bookmarks.exists() and projects in bookmarks.read_text(encoding="utf-8"))
        select(explorer, "report")
        explorer.key("Menu")
        assert explorer.wait(lambda: explorer.has("Add to Favorites"))
        assert explorer.act("Add to Favorites")
        favorites = tmp_path / "data" / "neodesk" / "explorer" / "favorites"
        report = (home / "Documents" / "report.txt").as_uri()
        assert explorer.wait(lambda: favorites.exists() and report in favorites.read_text(encoding="utf-8"))
        assert report not in bookmarks.read_text(encoding="utf-8"), "a file never goes into GTK's bookmarks"
        # File Explorer's sidebar and Home show both
        assert explorer.wait(lambda: explorer.has("Projects", "list item"))
        assert explorer.wait(lambda: explorer.has("report.txt", "list item")), "Favorites in the sidebar"
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: explorer.has("Projects", "button")), "Quick access on Home"
        assert explorer.wait(lambda: explorer.has("report.txt", "button")), "Favorites on Home"
        # another GTK app's file dialog
        with subprocess.Popen(  # noqa: S603 - our interpreter and a fixed script
            [sys.executable, "-c", DIALOG, str(home / "Music")],
            env=explorer.shell.env,
            stdout=subprocess.PIPE,
            text=True,
        ) as dialog:
            try:
                assert dialog.stdout is not None
                assert dialog.stdout.readline().strip() == "shown"
                assert explorer.wait(
                    lambda: any(n["name"] == "Projects" and n["showing"] for n in explorer.tree_of(dialog.pid))
                )
                assert not any(n["name"] == "report.txt" for n in explorer.tree_of(dialog.pid)), "not a bookmark"
            finally:
                dialog.terminate()
                dialog.wait(timeout=GIO_TIMEOUT_S)


# ── AC-FILES-1-4: the Recycle Bin ─────────────────────────────────────────────────────────────────────────────────


def delete_box(explorer: Explorer) -> tuple[bool, bool]:
    """Whether the delete prompt's "Permanently delete" can be changed, and whether it is ticked."""
    check = [b for b in explorer.boxes() if b["node"] == "checkbutton" and b["window"] == "Delete item"]
    named = ("Permanently delete", "check box")
    ticked = [n["checked"] for n in explorer.shell.tree() if (n["name"], n["role"]) == named]
    return bool(check and check[0]["sensitive"]), bool(ticked and ticked[0])


def test_delete_goes_to_the_shared_trash_and_restore_brings_it_back(tmp_path: Path) -> None:
    with running(tmp_path, gvfs=True) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        explorer.key("Return")
        assert explorer.wait(lambda: not (documents / TRASH_NOTE).exists())
        listed = gio(explorer, "trash", "--list")
        assert str(documents / TRASH_NOTE) in listed, f"gio trash --list (other apps) sees it: {listed!r}"
        info = gio(explorer, "info", "-a", "trash::orig-path,trash::deletion-date", "trash:///" + TRASH_NOTE)
        assert "trash::deletion-date" in info
        # the Recycle Bin lists it with its original place; Restore puts it back
        explorer.go("Recycle Bin")
        wait_title(explorer, "Recycle Bin")
        assert explorer.wait(lambda: row(explorer, TRASH_NOTE) is not None)
        assert explorer.has("Original path")
        select(explorer, "notes")
        assert explorer.act("Restore", "button")
        assert explorer.wait((documents / TRASH_NOTE).exists)
        assert str(documents / TRASH_NOTE) not in gio(explorer, "trash", "--list")
        # Shift+Delete asks, with Permanently delete ticked, and deletes for good
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "report")
        explorer.key("Delete", "shift")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)
        assert any(n["name"] == "Permanently delete" and n["checked"] for n in explorer.shell.tree())
        explorer.key("Return")
        assert explorer.wait(lambda: not (documents / "report.txt").exists())
        assert "report.txt" not in gio(explorer, "trash", "--list"), "deleted for good, not recycled"


def test_where_there_is_no_recycle_bin_the_prompt_deletes_permanently(tmp_path: Path) -> None:
    # GLib refuses to trash on a tmpfs that does not hold the home's Trash too ("system internal" mounts). The session's
    # runtime folder and its home may share one tmpfs (pytest's folder in /tmp), where trashing works: so /dev/shm, a
    # mount of its own
    with (
        tempfile.TemporaryDirectory(prefix="nd-no-bin-", dir="/dev/shm") as shm,
        running(tmp_path, gvfs=True) as explorer,
    ):
        scratch = Path(shm) / "on-tmpfs"
        scratch.mkdir()
        assert scratch.stat().st_dev != tmp_path.stat().st_dev
        (scratch / "draft.txt").write_text("x", encoding="utf-8")
        explorer.go(scratch)
        wait_title(explorer, "on-tmpfs")
        select(explorer, "draft")
        explorer.key("Delete")
        assert explorer.wait(lambda: any(t == "Delete item" for t in explorer.titles()), DIALOG_TIMEOUT_S)

        assert explorer.wait(lambda: delete_box(explorer) == (False, True)), "ticked, and cannot be unticked"
        explorer.key("Return")
        assert explorer.wait(lambda: not (scratch / "draft.txt").exists())
        assert str(scratch) not in gio(explorer, "trash", "--list")
