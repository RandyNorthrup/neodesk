# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Leaving the name being typed (VIEW-18) in any other way than Enter, and what changes on disk meanwhile.

Files' rename box keeps the name when it loses the keyboard. GTK is then still moving the keyboard, up from the box
through its row: making the row again there froze the window or crashed it (#222).
"""

import time
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import FOCUS_SETTLES_S, pinned, select, shows, wait_title
from tests.ui.test_explorer_commands import FAR_CORNER, menu_items
from tests.ui.test_explorer_dnd import point, sidebar_item
from tests.ui.test_explorer_look import Screen

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

MANY = 300  # items, far more than the window shows in either layout
CHANGES_SHOWN_S = 1.0  # a change on disk is shown long before (50 ms, tab.rs FOLLOW_SETTLE)
PICTURE_FROM_NAME = {"1": (-12, 0), "4": (0, -60)}  # from the middle of the name's left or top edge: Details, Grid
LAYOUTS = pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])


def label(explorer: Explorer, text: str, **at: float) -> tuple[float, float]:
    """A point (its middle, or ``at``) of the label ``text``, in the test pointer's coordinates."""
    shown = Screen(explorer).boxes
    return point(explorer, next(b for b in shown if b.data["text"] == text and b.data["node"] == "label"), **at)


def picture(explorer: Explorer, name: str, layout: str) -> tuple[float, float]:
    """A point on the picture of the item ``name``."""
    x, y = label(explorer, name, across=0) if layout == "1" else label(explorer, name, down=0)
    right, down = PICTURE_FROM_NAME[layout]
    return x + right, y + down


def documents_shown(explorer: Explorer, layout: str) -> Path:
    """Go to Documents in ``layout``."""
    documents = explorer.home / "Documents"
    explorer.go(documents)
    wait_title(explorer, "Documents")
    explorer.key(layout, "ctrl-shift")
    assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile") == (layout == "4"))
    return documents


def start_renaming(explorer: Explorer, item: str, stem: str, typed: str) -> None:
    """F2 on ``item``, and ``typed`` over its ``stem``."""
    select(explorer, stem)
    explorer.key("F2")
    assert explorer.wait(lambda: explorer.editing(item)), "F2 renames in place"
    explorer.type(typed)
    assert explorer.wait(lambda: explorer.editing(item.replace(stem, typed)))


def answers(explorer: Explorer) -> bool:
    """Whether the window still does what a key says (Ctrl+L gives the address bar the keyboard)."""
    explorer.key("l", "ctrl")
    return explorer.wait(explorer.address_bar_has_keys)


@LAYOUTS
@pytest.mark.parametrize(
    "way",
    [
        "another item",
        "empty space",
        "the sidebar",
        "New",
        "a menu of another item",
        "a menu of empty space",
        "its menu",
    ],
)
def test_a_click_elsewhere_keeps_the_name_typed_and_does_what_it_does(tmp_path: Path, layout: str, way: str) -> None:
    with running(tmp_path, prepare=pinned) as explorer:
        documents = documents_shown(explorer, layout)
        at = {
            "another item": label(explorer, "report.txt"),
            "a menu of another item": label(explorer, "report.txt"),
            "the sidebar": point(explorer, sidebar_item(explorer, "Music")),
            "New": label(explorer, "New"),
            "its menu": picture(explorer, "notes.md", layout),
        }.get(way, FAR_CORNER)
        button = "right" if "menu" in way else "left"
        start_renaming(explorer, "notes.md", "notes", "renamed")
        explorer.shell.click(*at, button)
        assert explorer.wait((documents / "renamed.md").exists), "the name typed is kept"
        assert not (documents / "notes.md").exists()
        if way == "another item":
            assert explorer.wait(lambda: any(r.startswith("report.txt") for r in explorer.selected_rows()))
        elif way == "the sidebar":
            wait_title(explorer, "Music")
        elif way == "New":
            assert explorer.wait(lambda: explorer.has("Folder", "menu item")), "New's menu opened"
        elif way == "a menu of empty space":
            assert explorer.wait(lambda: menu_items(explorer) != []), "the menu opened"
        elif button == "right":
            assert explorer.wait(lambda: "Open" in menu_items(explorer)), "the item's menu opened"
            item = "report.txt" if way == "a menu of another item" else "renamed.md"
            assert explorer.wait(lambda: any(r.startswith(item) for r in explorer.selected_rows())), "for that item"
        if button == "right" or way == "New":
            explorer.key("Escape")
            assert explorer.wait(lambda: menu_items(explorer) == [])
        assert answers(explorer), "the window hung"


def many_items(home: Path) -> None:
    for number in range(MANY):
        (home / "Documents" / f"item {number:03}.txt").write_text("", encoding="utf-8")


@LAYOUTS
def test_an_item_out_of_view_is_renamed_in_place(tmp_path: Path, layout: str) -> None:
    """A new file is listed far below what the window shows: its row or tile is made only as the list scrolls there."""
    with running(tmp_path, prepare=many_items) as explorer:
        documents = documents_shown(explorer, layout)
        assert not explorer.starting("notes.md"), "the end of the list is out of view"
        assert explorer.act("New")
        assert explorer.wait(lambda: explorer.has("File", "menu item"))
        assert explorer.act("File", "menu item")
        assert explorer.wait(lambda: explorer.editing("New file")), "an item out of view is renamed in place"
        time.sleep(FOCUS_SETTLES_S)  # the closing menu does not take the keyboard from it
        explorer.key("a", "ctrl")
        explorer.type("Newer")
        explorer.key("Return")
        assert explorer.wait((documents / "Newer").exists)
        assert explorer.wait(lambda: any(r.startswith("Newer") for r in explorer.selected_rows())), "it stays selected"


@LAYOUTS
def test_the_other_layout_keeps_the_name_typed(tmp_path: Path, layout: str) -> None:
    with running(tmp_path) as explorer:
        documents = documents_shown(explorer, layout)
        start_renaming(explorer, "notes.md", "notes", "renamed")
        explorer.key("1" if layout == "4" else "4", "ctrl-shift")
        assert explorer.wait((documents / "renamed.md").exists), "the name typed is kept"
        assert explorer.wait(lambda: shows(explorer, "explorer-grid-tile") == (layout == "1")), "the layout changed"
        assert explorer.wait(lambda: any(r.startswith("renamed.md") for r in explorer.selected_rows())), "selected"
        assert answers(explorer), "the window hung"


@LAYOUTS
def test_the_keyboard_moved_elsewhere_keeps_the_name_typed(tmp_path: Path, layout: str) -> None:
    with running(tmp_path) as explorer:
        documents = documents_shown(explorer, layout)
        start_renaming(explorer, "notes.md", "notes", "renamed")
        assert answers(explorer), "the window hung"
        assert explorer.wait((documents / "renamed.md").exists), "the name typed is kept"
        time.sleep(CHANGES_SHOWN_S)
        assert explorer.address_bar_has_keys(), "the keyboard stays where the user has moved it"


@pytest.mark.parametrize("tabs", [1, 2])
def test_closing_the_tab_keeps_the_name_typed(tmp_path: Path, tabs: int) -> None:
    """With the last tab, the window closes."""
    with running(tmp_path) as explorer:
        if tabs > 1:
            explorer.key("t", "ctrl")
        documents = documents_shown(explorer, "1")
        start_renaming(explorer, "notes.md", "notes", "renamed")
        explorer.key("w", "ctrl")
        assert explorer.wait((documents / "renamed.md").exists), "the name typed is kept"
        if tabs > 1:
            assert answers(explorer), "the window hung"


def test_a_menu_opened_right_after_a_click_on_a_name_is_not_followed_by_renaming(tmp_path: Path) -> None:
    """The second click on a name waits out the double-click time; the renaming then began under the open menu."""
    with running(tmp_path) as explorer:
        documents_shown(explorer, "1")
        select(explorer, "notes")
        at = label(explorer, "notes.md")
        explorer.shell.click(*at)
        explorer.shell.click(*at, "right")
        assert explorer.wait(lambda: "Open" in menu_items(explorer))
        time.sleep(CHANGES_SHOWN_S)
        assert not explorer.editing("notes.md")
        assert "Open" in menu_items(explorer)


@LAYOUTS
def test_a_change_on_disk_does_not_cut_off_the_name_being_typed(tmp_path: Path, layout: str) -> None:
    """A download still growing, and a new file listed before it: the box, and what it says, stay."""
    with running(tmp_path) as explorer:
        documents = documents_shown(explorer, layout)
        start_renaming(explorer, "notes.md", "notes", "one")
        (documents / "notes.md").write_text("more\n" * 1000, encoding="utf-8")
        (documents / "a new one.txt").write_text("", encoding="utf-8")
        time.sleep(CHANGES_SHOWN_S)
        assert explorer.editing("one.md"), "the name being typed stays"
        assert (documents / "notes.md").exists(), "half a name is not taken"
        explorer.type("two")
        explorer.key("Return")
        assert explorer.wait((documents / "onetwo.md").exists)
        assert explorer.wait(lambda: explorer.starting("a new one.txt")), "what changed meanwhile is shown then"
        assert explorer.wait(lambda: any(r.startswith("onetwo.md") for r in explorer.selected_rows()))


@LAYOUTS
def test_a_menu_stays_open_while_its_file_changes(tmp_path: Path, layout: str) -> None:
    with running(tmp_path) as explorer:
        documents = documents_shown(explorer, layout)
        explorer.shell.click(*label(explorer, "notes.md"), "right")
        assert explorer.wait(lambda: "Open" in menu_items(explorer))
        (documents / "notes.md").write_text("more\n" * 1000, encoding="utf-8")
        time.sleep(CHANGES_SHOWN_S)
        assert "Open" in menu_items(explorer), "the menu closed by itself"
        explorer.key("Escape")
        assert explorer.wait(lambda: menu_items(explorer) == [])
        assert answers(explorer), "the window hung"
