# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's commands as Files has them: copy path, paste into a folder, close all tabs, Open in Terminal, menus.

Copy path with or without quotes, paste into the selected folder, close all tabs, and Open in Terminal with the
desktop's terminal (round 5A).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py); the clipboard is
read with ``wl-paste`` on the test session, and a started program is the test's own.
"""

import os
import re
import subprocess
import time
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import pinned, row, select, shows, tab_to, wait_title
from tests.ui.test_explorer_dnd import point, sidebar_item
from tests.ui.test_explorer_look import Screen, origin

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

WL_PASTE = "/usr/bin/wl-paste"
PASTE_TIMEOUT_S = 5.0
SETTLES_S = 0.5


def clipboard(explorer: Explorer) -> str:
    """The clipboard's text, as another program reads it."""
    done = subprocess.run(  # noqa: S603 - the system's wl-paste on the test session
        [WL_PASTE, "--no-newline", "--type", "text/plain"],
        env=explorer.shell.env,
        capture_output=True,
        text=True,
        timeout=PASTE_TIMEOUT_S,
        check=False,
    )
    return done.stdout


def selected_both(explorer: Explorer) -> None:
    select(explorer, "notes")
    explorer.key("Down", "shift")


def test_copy_path_with_and_without_quotes(tmp_path: Path) -> None:
    """Ctrl+Shift+C: a line per item (CopyItemPathAction); Ctrl+Alt+C: each in quotes (CopyItemPathWithQuotesAction)."""
    with running(tmp_path) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        selected_both(explorer)
        explorer.key("c", "ctrl-shift")
        both = f"{documents / 'notes.md'}\n{documents / 'report.txt'}"
        assert explorer.wait(lambda: clipboard(explorer) == both), clipboard(explorer)
        explorer.key("c", "ctrl-alt")
        quoted = f'"{documents / "notes.md"}"\n"{documents / "report.txt"}"'
        assert explorer.wait(lambda: clipboard(explorer) == quoted), clipboard(explorer)


def test_ctrl_shift_v_pastes_into_the_selected_folder(tmp_path: Path) -> None:
    """PasteItemToSelectionAction: into the one folder selected; with none selected, into the folder shown."""
    with running(tmp_path) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "report")
        explorer.key("c", "ctrl")
        select(explorer, "Projects")
        explorer.key("v", "ctrl-shift")
        assert explorer.wait((documents / "Projects" / "report.txt").exists), "pasted into Projects"
        assert not (documents / "report (1).txt").exists(), "not into the folder shown"


PRIMARY = ["Cut", "Copy", "Paste to selected folder", "Rename", "Delete", "Properties"]


def primary_names(explorer: Explorer) -> list[str]:
    """The names of the open menu's primary row: buttons one level inside the menu (the toolbar has buttons too)."""
    nodes = [n for n in explorer.shell.tree() if n["showing"]]
    items = [int(str(n["depth"])) for n in nodes if n["role"] == "menu item"]
    if not items:
        return []
    inside = min(items) + 1  # the menu's list > the row > its buttons
    return [str(n["name"]) for n in nodes if n["role"] == "button" and n["depth"] == inside and n["name"] in PRIMARY]


def test_the_menus_have_files_primary_row_paste_and_open_in_terminal(tmp_path: Path) -> None:
    """CTX-02: Cut, Copy, Paste, Rename, Delete and Properties as a row of icons on top; Paste into the folder."""
    with running(tmp_path) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        explorer.shell.click(BACKGROUND[0], BACKGROUND[1], "right")
        assert explorer.wait(lambda: "Properties" in primary_names(explorer))
        assert not paste_button(explorer)["sensitive"], "nothing to paste (App.AppModel.IsPasteEnabled)"
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        select(explorer, "notes")
        explorer.key("c", "ctrl")
        select(explorer, "Projects")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: primary_names(explorer) == PRIMARY), primary_names(explorer)
        assert explorer.has("Open in Terminal", "menu item"), "a folder's menu opens it in the terminal"
        assert not explorer.has("Cut", "menu item"), "not also as rows"
        assert explorer.act("Paste to selected folder", "button")
        assert explorer.wait((documents / "Projects" / "notes.md").exists), "pasted into the folder"
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item")), "the menu closes"
        # a file's menu: no Open in Terminal; Paste is there but cannot be chosen
        select(explorer, "report")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: primary_names(explorer) == PRIMARY)
        assert not explorer.has("Open in Terminal", "menu item")
        assert not paste_button(explorer)["sensitive"], "not into a file"
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        # the folder's own menu: Paste and Properties in the row, Open in Terminal last
        explorer.shell.click(BACKGROUND[0], BACKGROUND[1], "right")
        assert explorer.wait(lambda: primary_names(explorer) == ["Paste to selected folder", "Properties"])
        items = [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "menu item"]
        assert items[-1] == "Open in Terminal", items
        explorer.key("Escape")


def paste_button(explorer: Explorer) -> dict[str, object]:
    return next(n for n in explorer.shell.tree() if n["name"] == "Paste to selected folder" and n["showing"])


BACKGROUND = (700, 600)
FAR_CORNER = (
    1200,
    700,
)  # empty space at the right and below the items  # empty space below the list, in the test pointer's coordinates


def a_template(home: Path) -> None:
    (home / "Templates").mkdir(exist_ok=True)
    (home / "Templates" / "Letter.odt").write_bytes(b"dear")


def menu_items(explorer: Explorer) -> list[str]:
    return [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "menu item"]


def create_button(explorer: Explorer) -> dict[str, object]:
    return next(n for n in explorer.shell.tree() if n["name"] == "Create" and n["showing"])


def test_the_new_menu_and_create_a_new_item(tmp_path: Path) -> None:
    """TB-01/KEY-10: New offers Folder, File and the kinds of new file (~/Templates too); Ctrl+Shift+I asks."""
    with running(tmp_path, prepare=a_template) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.act("New")
        kinds = ["Folder", "File", "Compressed (zipped) Folder", "Letter", "Text Document"]
        assert explorer.wait(lambda: menu_items(explorer) == kinds), menu_items(explorer)
        assert explorer.act("Letter", "menu item")
        assert explorer.wait(lambda: "Create new file" in explorer.titles()), explorer.titles()
        explorer.type("Mine")
        explorer.key("Return")
        assert explorer.wait((documents / "Mine.odt").exists), "made from its template"
        assert explorer.wait(lambda: (documents / "Mine.odt").read_bytes() == b"dear"), "a copy of the template"
        assert explorer.wait(lambda: any(r.startswith("Mine.odt") for r in explorer.selected_rows()))
        # Ctrl+Shift+I: "Create a new item", then the name
        explorer.key("i", "ctrl-shift")
        assert explorer.wait(lambda: "Create a new item" in explorer.titles()), explorer.titles()
        assert explorer.has("Creates an empty folder")
        explorer.key("Return")  # the list has the keyboard, on Folder
        assert explorer.wait(lambda: "Create new folder" in explorer.titles()), explorer.titles()
        explorer.type("a/b")
        assert explorer.wait(lambda: not create_button(explorer)["sensitive"]), "not a name"
        assert explorer.has("The item name specified is invalid")
        explorer.key("a", "ctrl")
        explorer.type("Fresh")
        assert explorer.wait(lambda: create_button(explorer)["sensitive"])
        explorer.key("Return")
        assert explorer.wait((documents / "Fresh").is_dir), "a folder by that name"


def chosen(explorer: Explorer) -> list[str]:
    """The items selected, sorted (a Details row's cells are selected with it)."""
    return sorted({r.split(" ")[0] for r in explorer.selected_rows()} & {"Projects", "notes.md", "report.txt"})


@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
def test_a_rectangle_and_ctrl_space_select(tmp_path: Path, layout: str) -> None:
    """VIEW-17: a rectangle drawn from empty space selects what it crosses (RectangleSelection); Ctrl+Space adds."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key(layout, "ctrl-shift")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        explorer.shell.drag(FAR_CORNER, (BACKGROUND[0] - 600, 120))  # up and left over every item
        assert explorer.wait(lambda: chosen(explorer) == ["Projects", "notes.md", "report.txt"]), (
            explorer.selected_rows()
        )
        select(explorer, "notes")
        explorer.key("Right" if layout == "4" else "Down", "ctrl")  # the keyboard moves on, the selection stays
        explorer.key("space", "ctrl")
        assert explorer.wait(lambda: chosen(explorer) == ["notes.md", "report.txt"]), explorer.selected_rows()


SELECTION_RECTANGLE = "explorer-selection-rectangle"
SHOTS = Path(os.environ["NEODESK_SHOTS"]) if os.environ.get("NEODESK_SHOTS") else None
# The keys held, the item selected before, the item the rectangle is drawn up to, and what it selects: none replaces
# the selection (IgnorePreviousItemSelectionStrategy), Ctrl turns the earlier selection over (Invert…), Shift adds
# to it (Extend…).
RECTANGLES = {
    "none": ("", "Projects", "notes.md", ["notes.md", "report.txt"]),
    "ctrl": ("ctrl", "notes", "notes.md", ["report.txt"]),
    "shift": ("shift", "Projects", "report.txt", ["Projects", "report.txt"]),
}


@pytest.mark.parametrize("keys", list(RECTANGLES))
@pytest.mark.parametrize("layout", ["1", "4"], ids=["Details", "Grid"])
def test_a_rectangle_selects_while_it_is_drawn(tmp_path: Path, layout: str, keys: str) -> None:
    """VIEW-17: each move of the pointer selects what the rectangle meets, before the button is let go.

    Files' `RectangleSelection_PointerMoved` changes the selection on every move, by the strategy the keys chose at the
    press; GTK's own rubber band only selected on the release (seen live, 2026-12-01).
    """
    held, before, up_to, expected = RECTANGLES[keys]
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        explorer.key(layout, "ctrl-shift")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, before)
        s = Screen(explorer)
        report = s.label(s.one("explorer-grid-tile" if layout == "4" else "explorer-name-cell", 2), "report.txt")
        whole = next(b for b in s.boxes if b.data["node"] in {"row", "child"} and report.inside(b))
        target = next(b for b in s.boxes if b.data["text"] == up_to and b.data["node"] == "label")
        left, top = origin(explorer, report.data["window"])
        # below the last item (and, in Grid, right of its tile): the list's empty space
        start = (left + (whole.right + 20 if layout == "4" else report.right + 40), top + whole.bottom + 40)
        end = (left + target.x + target.w / 2, top + target.y + target.h / 2)
        seen: dict[str, object] = {}

        def while_held() -> None:
            seen["live"] = explorer.wait(lambda: chosen(explorer) == expected)
            seen["chosen"] = chosen(explorer)
            seen["drawn"] = shows(explorer, SELECTION_RECTANGLE)
            if SHOTS:
                explorer.shell.save_screen(SHOTS / f"view17-{'details' if layout == '1' else 'grid'}-{keys}.png")

        explorer.shell.drag(start, end, steps=10, held=held, before_release=while_held)
        assert seen["live"], f"held down, {seen['chosen']} selected, not {expected}: selected only on the release"
        assert seen["drawn"], "the rectangle is drawn while the button is held"
        assert explorer.wait(lambda: chosen(explorer) == expected), explorer.selected_rows()
        assert explorer.wait(lambda: not shows(explorer, SELECTION_RECTANGLE)), "the release takes the rectangle away"


def test_a_click_on_empty_space_clears_and_a_press_on_an_item_drags_it(tmp_path: Path) -> None:
    """What worked before the rectangle was Files': a click on empty space clears, a press on an item drags it.

    The click: IgnorePreviousItemSelectionStrategy.HandleNoItemSelected at the press. The drag: OPS-16, no rectangle.
    """
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        select(explorer, "notes")
        explorer.shell.click(*FAR_CORNER)
        assert explorer.wait(lambda: chosen(explorer) == []), explorer.selected_rows()
        s = Screen(explorer)
        report = next(b for b in s.boxes if b.data["text"] == "report.txt" and b.data["node"] == "label")
        projects = next(b for b in s.boxes if b.data["text"] == "Projects" and b.data["node"] == "label")
        left, top = origin(explorer, report.data["window"])
        start = (left + report.x + report.w / 2, top + report.y + report.h / 2)
        end = (left + projects.x + projects.w / 2, top + projects.y + projects.h / 2)
        drawn: list[bool] = []
        explorer.shell.drag(
            start, end, steps=12, before_release=lambda: drawn.append(shows(explorer, SELECTION_RECTANGLE))
        )
        assert drawn == [False], "no rectangle from an item"
        assert explorer.wait((explorer.home / "Documents" / "Projects" / "report.txt").exists), "the item was dragged"


SELECTED_COUNT = re.compile(r"(\d+) items selected")  # the status bar
TILES = 61  # Grid's four columns full but the last row: room right of the last tile
EDGE_MOVES = 250  # moves above the list's top: 40 px of scrolling each (RectangleSelection_PointerMoved)
EDGE_MOVE_S = 0.03


def test_a_rectangle_at_the_edge_scrolls_and_selects_what_scrolls_in(tmp_path: Path) -> None:
    """VIEW-17: a move near the list's top scrolls it, and what scrolls in is selected.

    Within 20 px of the top (or past it) each move scrolls up by up to 40 px; the items the list makes as it scrolls
    are taken (selection_rectangle.rs `follow_frames`) and the next move selects them. The press keeps its place in
    the content: every item of the columns the rectangle spans, top to bottom, ends up selected, none scrolled past.
    """

    def many(home: Path) -> None:
        folder = home / "Documents" / "many"
        folder.mkdir(parents=True)
        for i in range(TILES):
            (folder / f"item-{i:02}.txt").write_text("x", encoding="utf-8")

    def selected_names() -> set[str]:
        return {r.split(" ")[0] for r in explorer.selected_rows()}

    with running(tmp_path, prepare=many) as explorer:
        explorer.go(explorer.home / "Documents" / "many")
        wait_title(explorer, "many")
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: row(explorer, "item-00.txt") is not None)
        explorer.key("End")
        last = f"item-{TILES - 1:02}.txt"
        assert explorer.wait(lambda: row(explorer, last) is not None and row(explorer, "item-00.txt") is None)
        time.sleep(1)  # the scrolling to the end has ended
        s = Screen(explorer)
        label = next(b for b in s.boxes if b.data["text"] == last and b.data["node"] == "label")
        tile = next(b for b in s.boxes if b.data["node"] == "child" and label.inside(b))
        grid = s.one("explorer-grid")
        left, top = origin(explorer, label.data["window"])
        start = (left + tile.right + 100, top + tile.y + tile.h / 2)
        above = (left + tile.x + tile.w / 2, top + grid.y - 30)  # the first column, above the list
        seen: dict[str, object] = {}

        def at_the_edge() -> None:
            for i in range(EDGE_MOVES):
                explorer.shell.pointer(above[0] + i % 2, above[1])
                time.sleep(EDGE_MOVE_S)
            seen["selected"] = selected_names()

        explorer.shell.drag(start, above, steps=10, before_release=at_the_edge)
        selected = seen["selected"]
        assert isinstance(selected, set)
        assert "item-00.txt" in selected, f"scrolled to the top, the first item is selected: {sorted(selected)}"
        assert row(explorer, "item-00.txt") is not None, "the list scrolled to its top"
        # the columns the rectangle spans: from the first to the one it started in, every row of them
        columns = sorted({round(b.x) for b in Screen(explorer).boxes if b.data["node"] == "child"})
        spanned = sum(1 for x in columns if left + x <= start[0])
        wanted = sum(1 for i in range(TILES) if i % len(columns) < spanned)
        said = [m.group(1) for b in explorer.boxes() if (m := SELECTED_COUNT.match(str(b["text"] or "")))]
        assert said == [str(wanted)], f"{said} selected, not {wanted}: not every item from the top to where it started"


def sidebar_menu(explorer: Explorer, name: str) -> list[str]:
    """Open the sidebar item ``name``'s menu from the keyboard; its items."""
    tab_to(explorer, name)
    explorer.key("F10", "shift")
    assert explorer.wait(lambda: shows(explorer, "explorer-menu-item"))
    return menu_items(explorer)


def test_the_sidebar_menus_are_files_and_the_recycle_bin_unpins(tmp_path: Path) -> None:
    """SB-13, SB-05, DRV-01: each item's menu as Files has it; the Recycle Bin unpins; no Eject on a fixed disk."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        drive = sidebar_menu(explorer, "Local Disk (C:)")
        assert drive[:3] == ["Open in new tab", "Open in new window", "Properties"], drive
        assert "Eject" not in drive, "a fixed disk's Eject would do nothing (DriveItem.IsRemovable)"
        assert drive[-1] == "Open in Terminal", drive
        explorer.key("Escape")
        assert explorer.wait(lambda: not shows(explorer, "explorer-menu-item"))
        assert sidebar_menu(explorer, "Recycle Bin") == [
            "Empty Recycle Bin",
            "Restore All Items",
            "Open in new tab",
            "Open in new window",
            "Unpin from Sidebar",
        ]
        assert explorer.act("Unpin from Sidebar", "menu item")
        assert explorer.wait(lambda: not explorer.has("Recycle Bin", "list item")), "unpinned"
        assert list(tmp_path.rglob("recycle-bin-unpinned")), "and it stays so"


@pytest.mark.parametrize("item", ["Recycle Bin", "Music"])
def test_unpinning_from_a_right_clicks_menu_leaves_the_window_working(tmp_path: Path, item: str) -> None:
    """SB-05, SB-13: Unpin chosen from the menu a right click opened on the sidebar unpins, and the window goes on.

    That menu hangs from the sidebar's list itself; the list was emptied by removing its first child until there was
    none, which never ended while the menu's popover was still there (seen live, 2026-12-01: the window hung).
    """
    with running(tmp_path, prepare=pinned) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        box = sidebar_item(explorer, item)
        explorer.shell.click(*point(explorer, box), "right")
        assert explorer.wait(lambda: explorer.has("Unpin from Sidebar", "menu item")), menu_items(explorer)
        assert explorer.act("Unpin from Sidebar", "menu item")
        assert explorer.wait(lambda: not explorer.has(item, "list item")), "unpinned"
        explorer.key("l", "ctrl")  # the window still answers: Ctrl+L gives the address bar the keyboard
        assert explorer.wait(explorer.address_bar_has_keys), "the window hung"


def box_of(explorer: Explorer, cls: str, index: int = 0) -> list[float]:
    """The window box of the ``index``-th node with the class ``cls``."""
    found = [b for b in explorer.boxes() if cls in b["classes"]]
    return list(found[index]["box"])


INDENT = 16  # SidebarItem: NestingLevel * 16


def config_text(tmp_path: Path) -> str:
    return "".join(p.read_text(encoding="utf-8") for p in tmp_path.rglob("config.toml"))


def test_the_sidebars_sections_fold_hide_and_line_up_as_files(tmp_path: Path) -> None:
    """SB-12 and the sections' look: chevron on the left, items indented 16, 12 more after an open section.

    A fold is remembered, and a section can be hidden from its header's menu.
    """
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        chevron, picture = (
            box_of(explorer, "explorer-sidebar-chevron"),
            box_of(explorer, "explorer-sidebar-section-icon"),
        )
        assert chevron[0] < picture[0], "the chevron is left of the section's picture (SidebarStyles.xaml)"
        labels = {b["text"]: b["box"] for b in explorer.boxes() if b["node"] == "label"}
        assert labels["Recycle Bin"][0] - labels["Home"][0] == INDENT, "an item in a section is indented 16"

        def row_has_gap(name: str) -> bool:
            boxes = explorer.boxes()
            label_box = next(b["box"] for b in boxes if b["node"] == "label" and b["text"] == name)
            return any(
                "explorer-sidebar-gap" in b["classes"] and b["box"][1] <= label_box[1] < b["box"][1] + b["box"][3]
                for b in boxes
            )

        assert row_has_gap("Drives"), "Drives follows open Pinned"
        tab_to(explorer, "Pinned")
        explorer.key("Return")
        assert explorer.wait(lambda: not explorer.has("Recycle Bin", "list item")), "folded"
        assert explorer.wait(lambda: "pinned_section_expanded = false" in config_text(tmp_path)), "and remembered"
        assert not row_has_gap("Drives"), "no gap after a folded one"
        assert sidebar_menu(explorer, "Drives") == ["Hide Drives section", "Map Network Drive…"]
        assert explorer.act("Hide Drives section", "menu item")
        assert explorer.wait(lambda: not explorer.has("Drives", "list item")), "hidden"
        assert explorer.wait(lambda: "show_drives_section = false" in config_text(tmp_path))


QUICK_PER_LINE = 7  # Quick access cards per row (fits all 7 standard folders cleanly on one line)
QUICK_MIN_WIDTH = 100  # and MinItemWidth


def card_boxes(explorer: Explorer) -> list[list[float]]:
    return [list(b["box"]) for b in explorer.boxes() if "explorer-card-button" in b["classes"]]


def seven_pins(home: Path) -> None:
    uris = []
    for n in range(QUICK_PER_LINE + 1):
        folder = home / f"Pinned {n}"
        folder.mkdir()
        uris.append(folder.as_uri())
    bookmarks = home / ".config" / "gtk-3.0" / "bookmarks"
    bookmarks.parent.mkdir(parents=True, exist_ok=True)
    bookmarks.write_text("\n".join(uris) + "\n", encoding="utf-8")


def test_home_quick_access_fills_six_to_a_line(tmp_path: Path) -> None:
    """Home's Quick access cards stretch to fill the width, seven to a line (ItemsStretch=Fill)."""
    with running(tmp_path, prepare=seven_pins) as explorer:
        explorer.go("Home")
        wait_title(explorer, "Home")
        assert explorer.wait(lambda: len(card_boxes(explorer)) >= QUICK_PER_LINE + 1)
        quick = sorted(card_boxes(explorer), key=lambda b: (b[1], b[0]))[: QUICK_PER_LINE + 1]
        first_line = [b for b in quick if b[1] == quick[0][1]]
        assert len(first_line) == QUICK_PER_LINE, quick
        assert quick[QUICK_PER_LINE][1] > quick[0][1], "the eighth starts a line"
        width = first_line[0][2]
        assert width > QUICK_MIN_WIDTH * 1.3, f"stretched: {width}"
        assert all(abs(b[2] - width) <= 1 for b in first_line), "all alike (a pixel's rounding)"


def sidebar_names(explorer: Explorer) -> list[str]:
    return [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "list item"]


def test_the_first_run_pins_the_default_folders(tmp_path: Path) -> None:
    """FIRST-01: the first run pins Windows' Quick access defaults that exist here, in its order, and the bin."""
    with running(tmp_path, first_run=True) as explorer:
        explorer.go("Home")
        wait_title(explorer, "Home")
        pinned = ["Documents", "Pictures", "Music", "Recycle Bin"]  # Desktop, Downloads and Videos are not there
        names = sidebar_names(explorer)
        assert explorer.wait(lambda: sidebar_names(explorer)[1:7] == ["OneDrive", "Pinned", *pinned]), names


def counting_apart(home: Path) -> None:
    config = home / ".config" / "neodesk" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text('[explorer]\nstatus_bar_item_count = "files_and_folders"\n', encoding="utf-8")


def test_the_status_bar_counts_files_and_folders_when_asked(tmp_path: Path) -> None:
    """STAT-01: StatusBarItemCountFormat.FilesAndFolders: "2 files, 1 folder"; the selection as before."""
    with running(tmp_path, prepare=counting_apart) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: explorer.has("2 files, 1 folder")), "files and folders apart"
        select(explorer, "notes")
        assert explorer.wait(lambda: explorer.has("1 item selected, 8 B"))


def windows_apart(home: Path) -> None:
    config = home / ".config" / "neodesk" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("[explorer]\nopen_tab_in_existing_window = false\n", encoding="utf-8")


@pytest.mark.parametrize("way", ["a tab", "a window"])
def test_a_folder_opened_from_elsewhere_is_a_new_tab(tmp_path: Path, way: str) -> None:
    """WIN-03 (OpenTabInExistingInstance, on unless turned off): `neodesk-explorer PATH` adds a tab."""
    in_tab = way == "a tab"
    with running(tmp_path, prepare=None if in_tab else windows_apart) as explorer:
        wait_title(explorer, "Home")
        explorer.open(str(explorer.home / "Documents"))
        wait_title(explorer, "Documents")
        windows = ["Documents - File Explorer"] if in_tab else ["Home - File Explorer", "Documents - File Explorer"]
        assert explorer.wait(lambda: sorted(explorer.titles()) == sorted(windows)), explorer.titles()
        if in_tab:
            tabs = [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "page tab"]
            assert any("Home" in t for t in tabs), f"Home is still a tab: {tabs}"


def test_a_program_runs_and_a_launcher_starts_its_app(tmp_path: Path) -> None:
    """OPS-18 (OpenItemAction): a program that may run runs in its folder; a launcher starts its app; not opened."""
    ran, started = tmp_path / "ran-in", tmp_path / "launched"

    def programs(home: Path) -> None:
        tool = home / "Documents" / "tool.sh"
        tool.write_text(f"#!/bin/sh\npwd > {ran}\n", encoding="utf-8")
        tool.chmod(0o755)
        launcher = home / "Documents" / "app.desktop"
        launcher.write_text(
            f"[Desktop Entry]\nType=Application\nName=App\nExec=sh -c 'touch {started}'\n", encoding="utf-8"
        )
        launcher.chmod(0o755)

    with running(tmp_path, prepare=programs, run_launched=True) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        select(explorer, "tool")
        explorer.key("Return")
        assert explorer.wait(ran.exists), f"it ran: {explorer.shell.launches()}"
        assert ran.read_text(encoding="utf-8").strip() == str(documents), "in its folder"
        tool_launch = next(cmd for cmd in explorer.shell.launches() if cmd[-1].endswith("/tool.sh"))
        assert not any(arg.startswith("--unit=") for arg in tool_launch), (
            f"raw executable keeps a random scope: {tool_launch}"
        )
        select(explorer, "App")
        explorer.key("Return")
        assert explorer.wait(started.exists), f"its app started: {explorer.shell.launches()}"
        app_launch = next(cmd for cmd in explorer.shell.launches() if cmd[-1].endswith("/app.desktop"))
        assert any(re.fullmatch(r"--unit=app-neodesk-app-[0-9a-f]{12}\.scope", arg) for arg in app_launch), (
            f"desktop entry launch names its scope: {app_launch}"
        )


def test_text_and_an_unmarked_launcher_open_and_do_not_run(tmp_path: Path) -> None:
    """OPS-18's limit: an executable .txt and a launcher without the execute bit open with their app; neither runs."""
    ran, started = tmp_path / "ran", tmp_path / "launched"

    def files(home: Path) -> None:
        notes = home / "Documents" / "script.txt"
        notes.write_text(f"#!/bin/sh\ntouch {ran}\n", encoding="utf-8")
        notes.chmod(0o755)
        (home / "Documents" / "app.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName=App\nExec=sh -c 'touch {started}'\n", encoding="utf-8"
        )

    def opened(name: str) -> bool:
        return any(cmd[-3:-1] == ["gio", "open"] and cmd[-1].endswith(name) for cmd in explorer.shell.launches())

    app = "[Desktop Entry]\nType=Application\nName=Reader\nExec=/usr/bin/true %f\n"
    listed = "[Default Applications]\ntext/plain=reader.desktop\napplication/x-desktop=reader.desktop\n"
    apps = {"reader.desktop": app, "mimeapps.list": listed}
    with running(tmp_path, prepare=files, run_launched=True, apps=apps) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        for name in ("script", "App"):
            select(explorer, name)
            explorer.key("Return")
        assert explorer.wait(lambda: opened("script.txt") and opened("app.desktop")), [
            c[6:] for c in explorer.shell.launches()
        ]
        assert not explorer.wait(lambda: ran.exists() or started.exists(), 3), "neither ran"


def test_ctrl_shift_w_closes_every_tab_and_the_window(tmp_path: Path) -> None:
    """CloseAllTabsAction: every tab closes; with the last, the window."""
    with running(tmp_path) as explorer:
        wait_title(explorer, "Home")
        explorer.key("t", "ctrl")
        explorer.key("t", "ctrl")
        assert explorer.wait(lambda: len([n for n in explorer.shell.tree() if n["role"] == "page tab"]) == 3)
        explorer.key("w", "ctrl-shift")
        assert explorer.wait(lambda: explorer.titles() == []), explorer.titles()
        assert explorer.request("ping") == {"ok": True}, "File Explorer itself goes on"


def test_open_in_terminal_starts_the_desktops_terminal_there(tmp_path: Path) -> None:
    """OPS-22: the terminal the desktop chose (xdg-terminals.list), started in the folder; not a fixed one."""
    where = tmp_path / "terminal-was-in"
    script = tmp_path / "fake-term"
    script.write_text(f"#!/bin/sh\npwd > {where}\n", encoding="utf-8")
    script.chmod(0o755)
    entry = f"[Desktop Entry]\nType=Application\nName=Fake Term\nExec={script}\nCategories=System;TerminalEmulator;\n"
    other = "[Desktop Entry]\nType=Application\nName=Another Term\nExec=/bin/false\nCategories=TerminalEmulator;\n"

    def chosen(home: Path) -> None:
        (home / ".config").mkdir(parents=True, exist_ok=True)
        (home / ".config" / "xdg-terminals.list").write_text("fake-term.desktop\n", encoding="utf-8")

    apps = {"fake-term.desktop": entry, "another-term.desktop": other}
    with running(tmp_path, apps=apps, prepare=chosen, run_launched=True) as explorer:
        documents = explorer.home / "Documents"
        explorer.go(documents)
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
        explorer.key("grave", "ctrl")
        assert explorer.wait(where.exists), f"started: {explorer.shell.launches()}"
        assert where.read_text(encoding="utf-8").strip() == str(documents), "in the folder shown"
        where.unlink()
        select(explorer, "Projects")
        explorer.key("F10", "shift")
        assert explorer.wait(lambda: shows(explorer, "explorer-menu-item"))
        assert explorer.act("Open in Terminal")
        assert explorer.wait(where.exists)
        assert where.read_text(encoding="utf-8").strip() == str(documents / "Projects"), "in the selected folder"
        time.sleep(SETTLES_S)
