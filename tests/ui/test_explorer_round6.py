"""File Explorer's round 6: Details' columns, the status center, Home's card menus, the compact sidebar.

COL-03 (DetailsLayoutPage.xaml's header menu, ResizeColumnToFit, LayoutPreferencesManager.SetDefaultLayoutPreferences);
SB-02 (SidebarView's display modes: SidebarView.xaml(.cs), ToggleSidebarAction, MainPage.xaml's adaptive trigger);
HOME-07 (the widgets' card menus: BaseWidgetViewModel, QuickAccessWidgetViewModel, DrivesWidgetViewModel).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where a widget is on screen comes from the window's own widget boxes.
"""

import os
import re
import time
from pathlib import Path

import pytest

from tests.ui.explorer_driver import ROW_ROLES, Explorer, explorer_built, running
from tests.ui.shell_driver import wait_for
from tests.ui.test_explorer import focused, pinned, row, wait_title
from tests.ui.test_explorer_look import Box, Screen, origin
from tests.ui.test_explorer_properties import stick_env, with_stick
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = os.environ.get("NEODESK_SHOTS", "")
# Files' column limits (DetailsLayoutColumnDefinition: MaxWidth 800) and ResizeColumnToFit's least fitted width:
# MinWidth 50 and 36 for the sort caret and padding ("17 B" is far narrower than 50).
COLUMN_MOST = 800
COLUMN_LEAST = 50
FITTED_SHORT = 50 + 36
TYPE_DEFAULT = 140  # LayoutSettingsService.TypeColumnWidth's default
WIDE_DRAG = 1000  # far past the most a column may have
NARROWER = 150  # Name dragged this much narrower
PAST_START = 100  # a divider dragged this far past its column's start
WIDTH_SLACK = 1.0
DIVIDER_IN = 1  # a pointer this far inside a title's end is on its divider (GTK's grip is 4 each side)
FIT_ALL = "Size all columns to fit"
SET_DEFAULT = "Set as default"
# SB-02: Files' sidebar widths. Expanded 240 (OpenPaneLength); Compact 56 + 4 for the floating chrome; the floating
# pane's margin inside its column (PaneChromeFloating: 8,0,2,8); Minimal's pane 300 (SidebarOpenPaneLength); the
# flyout of a compact section at least 200 (ChildrenFlyout's MinWidth); a compact item at most 48 (RootPanel.MaxWidth).
EXPANDED = 240
COMPACT_COLUMN = 60
FLOATING_MARGIN = 8 + 2
MINIMAL_COLUMN = 300
FLYOUT_LEAST = 200
COMPACT_ITEM_MOST = 48
DRAGGED_WIDE = 320  # the divider dragged past 200: Expanded this wide
DRAGGED_NARROW = 150  # … and below 200: Compact
NARROW = (560, 700)  # below Files' 641
WIDE = (1280, 800)
TOGGLE = "Toggle the sidebar"
TOGGLE_SIZE = (36.0, 32.0)  # SidebarPaneToggleButton: Width 36, Height 32
SLIDE_S = 0.35  # the Minimal pane's slide (KeyTime 0:0:0.35)


def shoot(explorer: Explorer, name: str) -> None:
    """Keep the screen as ``name`` when screens are kept (``NEODESK_SHOTS``)."""
    if SHOTS:
        explorer.shell.save_screen(Path(SHOTS) / f"{name}.png")


def titles(explorer: Explorer, folder: str = "Documents") -> list[tuple[str, Box]]:
    """The Details header's titles shown in the window showing ``folder``, left to right: each one's text and button."""
    screen = Screen(explorer)
    header = next((b for b in screen.boxes if b.data["node"] == "header" and b.data["window"].startswith(folder)), None)
    if header is None:
        return []
    found = []
    for button in (b for b in screen.below(header) if b.data["node"] == "button" and b.w > 0):
        text = next((b.data["text"] for b in screen.below(button) if b.data["text"]), None)
        if text:
            found.append((text, button))
    return sorted(found, key=lambda t: t[1].x)


def title(explorer: Explorer, text: str, folder: str = "Documents") -> Box | None:
    return next((box for name, box in titles(explorer, folder) if name == text), None)


def names(explorer: Explorer, folder: str = "Documents") -> list[str]:
    return [name for name, _ in titles(explorer, folder)]


def on_screen(explorer: Explorer, box: Box, x: float) -> tuple[float, float]:
    left, top = origin(explorer, box.data["window"])
    return left + x, top + box.y + box.h / 2


def header_menu(explorer: Explorer) -> None:
    """A right click on the header."""
    box = title(explorer, "Name")
    assert box is not None
    explorer.shell.click(*on_screen(explorer, box, box.x + box.w / 2), "right")
    assert explorer.wait(lambda: explorer.has(FIT_ALL, "menu item")), "the header's menu"


def checks(explorer: Explorer) -> dict[str, bool]:
    return {str(n["name"]): bool(n["checked"]) for n in explorer.shell.tree() if n["role"] == "check menu item"}


def width_is(explorer: Explorer, text: str, wanted: float, folder: str = "Documents") -> bool:
    box = title(explorer, text, folder)
    return box is not None and abs(box.w - wanted) <= WIDTH_SLACK


def in_documents(explorer: Explorer) -> None:
    explorer.go(explorer.home / "Documents")
    wait_title(explorer, "Documents")
    assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
    assert explorer.wait(lambda: names(explorer) == ["Name", "Date modified", "Type", "Size"]), names(explorer)


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_columns_are_shown_sized_moved_and_kept_as_files_keeps_them(tmp_path: Path, theme: str) -> None:
    """COL-03: Details' columns are shown, sized, moved and kept as Files keeps them.

    The header's menu shows and hides columns; a divider is dragged within 50-800 and a double click on it fits its
    column; a click on a title sorts and a header is dragged to another place without sorting; the folder keeps all of
    it, other folders keep the defaults until "Set as default" makes these the defaults.
    """
    config_file = tmp_path / "home" / ".config" / "neodesk" / "config.toml"
    with running(tmp_path, prepare=config(f'[explorer]\ntheme = "{theme}"\n')) as explorer:
        in_documents(explorer)
        header_menu(explorer)
        assert checks(explorer) == {"Date modified": True, "Type": True, "Size": True}, "Name cannot be hidden"
        assert explorer.has(SET_DEFAULT, "menu item")
        shoot(explorer, f"col-menu-{theme}")
        assert explorer.act("Type", "check menu item")
        assert explorer.wait(lambda: names(explorer) == ["Name", "Date modified", "Size"]), names(explorer)
        # a double click on a divider fits its column (ResizeColumnToFit: short sizes give the least fitted width)
        size = title(explorer, "Size")
        assert size is not None
        explorer.shell.double_click(*on_screen(explorer, size, size.right - DIVIDER_IN))
        assert explorer.wait(lambda: width_is(explorer, "Size", FITTED_SHORT)), title(explorer, "Size")
        # a click on a title sorts by its column, the other way at a second click
        name = title(explorer, "Name")
        assert name is not None
        explorer.shell.click(*on_screen(explorer, name, name.x + name.w / 2))
        assert explorer.wait(lambda: files_listed(explorer) == ["report.txt", "notes.md"]), files_listed(explorer)
        # a header dragged before another moves its column, and does not sort by it (by size: notes.md first)
        size, modified = title(explorer, "Size"), title(explorer, "Date modified")
        assert size is not None
        assert modified is not None
        explorer.shell.drag(
            on_screen(explorer, size, size.x + size.w / 2),
            on_screen(explorer, modified, modified.x + 4),
            before_release=lambda: shoot(explorer, f"col-dragging-{theme}"),
        )
        assert explorer.wait(lambda: names(explorer) == ["Name", "Size", "Date modified"]), names(explorer)
        assert files_listed(explorer) == ["report.txt", "notes.md"], "a dragged header sorts nothing"
        # dividers dragged far: a column stops at Files' least and most
        modified = title(explorer, "Date modified")
        assert modified is not None
        start = on_screen(explorer, modified, modified.right - DIVIDER_IN)
        explorer.shell.drag(start, (start[0] - modified.w - PAST_START, start[1]))
        assert explorer.wait(lambda: width_is(explorer, "Date modified", COLUMN_LEAST)), title(
            explorer, "Date modified"
        )
        # Name made narrower first, so that Size's most fits on the screen
        name = title(explorer, "Name")
        assert name is not None
        start = on_screen(explorer, name, name.right - DIVIDER_IN)
        explorer.shell.drag(start, (start[0] - NARROWER, start[1]))
        assert explorer.wait(lambda: width_is(explorer, "Name", name.w - NARROWER)), title(explorer, "Name")
        size = title(explorer, "Size")
        assert size is not None
        start = on_screen(explorer, size, size.right - DIVIDER_IN)
        explorer.shell.drag(start, (start[0] + WIDE_DRAG, start[1]))
        assert explorer.wait(lambda: width_is(explorer, "Size", COLUMN_MOST)), title(explorer, "Size")
        shoot(explorer, f"col-moved-{theme}")
        # another folder has the defaults; this one keeps its own
        in_folder(explorer, "Music", "song.ogg")
        assert explorer.wait(lambda: names(explorer, "Music") == ["Name", "Date modified", "Type", "Size"])
        in_folder(explorer, "Documents", "report.txt")
        assert explorer.wait(lambda: names(explorer) == ["Name", "Size", "Date modified"]), names(explorer)
        assert width_is(explorer, "Size", COLUMN_MOST), title(explorer, "Size")
        assert width_is(explorer, "Date modified", COLUMN_LEAST), title(explorer, "Date modified")
        # "Size all columns to fit": each column shown, as wide as its texts
        header_menu(explorer)
        assert explorer.act(FIT_ALL, "menu item")
        assert explorer.wait(lambda: width_is(explorer, "Size", FITTED_SHORT)), title(explorer, "Size")
        modified = title(explorer, "Date modified")
        assert modified is not None
        assert modified.w > COLUMN_LEAST, "fitted to its dates"
        shoot(explorer, f"col-fitted-{theme}")
        # "Set as default": Settings' defaults are these columns now, which a folder with none of its own takes
        header_menu(explorer)
        assert explorer.act(SET_DEFAULT, "menu item")
        assert explorer.wait(
            lambda: re.search(r"^show_type_column = false$", config_file.read_text(encoding="utf-8"), re.MULTILINE)
        )
        kept = config_file.read_text(encoding="utf-8")
        assert re.search(rf"^size_column_width = {FITTED_SHORT}$", kept, re.MULTILINE), kept
        # a hidden column's width is left as it was (LayoutSettingsService.TypeColumnWidth: set only when shown)
        assert re.search(rf"^type_column_width = {TYPE_DEFAULT}$", kept, re.MULTILINE), kept
        assert re.search(
            r'^column_order = \[\n    "name",\n    "path",\n    "original_path",\n    "date_deleted",\n    "size",',
            kept,
            re.MULTILINE,
        ), kept
        explorer.go(explorer.home / "Pictures")
        wait_title(explorer, "Pictures")
        assert explorer.wait(lambda: names(explorer, "Pictures") == ["Name", "Size", "Date modified"])
        assert width_is(explorer, "Size", FITTED_SHORT, "Pictures"), title(explorer, "Size", "Pictures")
        shoot(explorer, f"col-default-{theme}")


def files_listed(explorer: Explorer) -> list[str]:
    """The fixture's files in Documents, in the order the list shows them."""
    shown = [str(n["name"]).split(",")[0] for n in explorer.shell.tree() if n["showing"] and n["role"] in ROW_ROLES]
    return [name for name in shown if name in {"notes.md", "report.txt"}]


def in_folder(explorer: Explorer, folder: str, item: str) -> None:
    explorer.go(explorer.home / folder)
    wait_title(explorer, folder)
    assert explorer.wait(lambda: row(explorer, item) is not None)


def sidebar_boxes(explorer: Explorer) -> tuple[Box | None, Box | None]:
    """The sidebar's column and its pane, as shown."""
    screen = Screen(explorer)
    column = next(iter(screen.many("explorer-sidebar-column")), None)
    pane = next(iter(screen.many("explorer-sidebar-pane")), None)
    return column, pane


def column_is(explorer: Explorer, width: float) -> bool:
    column, _ = sidebar_boxes(explorer)
    return column is not None and abs(column.w - width) <= WIDTH_SLACK


def column_at(explorer: Explorer, x: float) -> bool:
    column, _ = sidebar_boxes(explorer)
    return column is not None and column.x == x


def showing_items(explorer: Explorer) -> set[str]:
    return {str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "list item"}


def expanded_setting(tmp_path: Path) -> str:
    text = "".join(p.read_text(encoding="utf-8") for p in tmp_path.rglob("config.toml"))
    found = re.search(r"^sidebar_expanded = (true|false)$", text, re.MULTILINE)
    return found.group(1) if found else ""


def click(explorer: Explorer, box: Box) -> None:
    explorer.shell.click(*on_screen(explorer, box, box.x + box.w / 2))


def label_in(explorer: Explorer, text: str, cls: str) -> Box:
    """The shown label ``text`` inside the widget of the class ``cls``."""
    screen = Screen(explorer)
    outer = screen.one(cls)
    found = [b for b in screen.below(outer) if b.data["node"] == "label" and b.data["text"] == text]
    assert found, f"no {text!r} in {cls}"
    return found[0]


def divider(explorer: Explorer) -> tuple[float, float]:
    """The sidebar's divider on the screen: the column's end, half way down it."""
    column, _ = sidebar_boxes(explorer)
    assert column is not None
    return on_screen(explorer, column, column.right + 1)


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_the_sidebar_is_compact_or_over_a_narrow_window_as_files_shows_it(tmp_path: Path, theme: str) -> None:
    """SB-02: the sidebar is Expanded, Compact or Files' Minimal pane, as Files shows it.

    Ctrl+B and the divider switch Expanded and Compact (kept); a compact section opens a flyout of its items; below
    641 the sidebar is the Minimal pane, opened by the toolbar's button over the content, 300 wide.
    """

    def prepare(home: Path) -> None:
        pinned(home)
        config(f'[explorer]\ntheme = "{theme}"\n')(home)

    with running(tmp_path, prepare=prepare) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        assert explorer.wait(lambda: column_is(explorer, EXPANDED)), sidebar_boxes(explorer)
        assert "Music" in showing_items(explorer)
        # Ctrl+B: Compact, only Home and the sections' headers, each its icon alone; kept for the next start
        explorer.key("b", "ctrl")
        assert explorer.wait(lambda: column_is(explorer, COMPACT_COLUMN)), sidebar_boxes(explorer)
        assert explorer.wait(lambda: expanded_setting(tmp_path) == "false"), "IsSidebarOpen is kept"
        assert explorer.wait(lambda: {"Home", "Pinned", "Drives"} <= showing_items(explorer))
        assert "Music" not in showing_items(explorer), "a compact sidebar shows only the top items"
        screen = Screen(explorer)
        _, pane = sidebar_boxes(explorer)
        assert pane is not None
        assert abs(pane.w - (COMPACT_COLUMN - FLOATING_MARGIN)) <= WIDTH_SLACK, pane
        items = screen.many("explorer-sidebar-compact-item")
        assert len(items) >= len({"Home", "Pinned", "Drives"}), items
        assert all(b.w <= COMPACT_ITEM_MOST for b in items), items
        assert not [b for b in screen.boxes if b.data["node"] == "label" and b.inside(pane) and b.data["text"]], (
            "no names in a compact sidebar"
        )
        shoot(explorer, f"sb-compact-{theme}")
        # a section's header opens a flyout beside it with its items at full size; choosing one closes it
        click(explorer, items[1])  # Home, Pinned, Drives
        assert explorer.wait(lambda: "Music" in showing_items(explorer)), "the flyout shows the section's items"
        shoot(explorer, f"sb-flyout-{theme}")
        screen = Screen(explorer)
        flyout = next(b for b in screen.below(screen.one("explorer-sidebar-flyout")) if b.data["node"] == "contents")
        assert flyout.w >= FLYOUT_LEAST, flyout
        assert flyout.x >= pane.right - WIDTH_SLACK, ("beside the sidebar", flyout, pane)
        click(explorer, label_in(explorer, "Music", "explorer-sidebar-flyout"))
        wait_title(explorer, "Music")
        assert explorer.wait(lambda: "Music" not in showing_items(explorer)), "the flyout closes"
        marked = [n["name"] for n in explorer.shell.tree() if n["role"] == "list item" and n.get("selected")]
        assert marked == ["Pinned"], "the header of the current place's section is marked"
        # a double click on the divider switches Expanded and Compact
        explorer.shell.double_click(*divider(explorer))
        assert explorer.wait(lambda: column_is(explorer, EXPANDED)), sidebar_boxes(explorer)
        assert explorer.wait(lambda: expanded_setting(tmp_path) == "true")
        explorer.shell.double_click(*divider(explorer))
        assert explorer.wait(lambda: column_is(explorer, COMPACT_COLUMN)), sidebar_boxes(explorer)
        # dragged past 200 it is Expanded that wide; below 200, Compact
        start = divider(explorer)
        explorer.shell.drag(start, (start[0] + DRAGGED_WIDE - COMPACT_COLUMN, start[1]))
        assert explorer.wait(lambda: column_is(explorer, DRAGGED_WIDE)), sidebar_boxes(explorer)
        assert explorer.wait(lambda: expanded_setting(tmp_path) == "true")
        start = divider(explorer)
        explorer.shell.drag(start, (start[0] - DRAGGED_WIDE + DRAGGED_NARROW, start[1]))
        assert explorer.wait(lambda: column_is(explorer, COMPACT_COLUMN)), sidebar_boxes(explorer)
        assert explorer.wait(lambda: expanded_setting(tmp_path) == "false")
        # narrow: Minimal, whatever was chosen; Ctrl+B does nothing there, the toolbar's button opens the pane
        explorer.shell.resize_screen(*NARROW)
        assert explorer.wait(lambda: explorer.has(TOGGLE, "toggle button"))
        assert explorer.wait(lambda: sidebar_boxes(explorer) == (None, None)), "the sidebar is closed"
        explorer.key("b", "ctrl")
        time.sleep(SLIDE_S)
        assert sidebar_boxes(explorer) == (None, None), "Ctrl+B is not offered while Minimal"
        assert expanded_setting(tmp_path) == "false", "nor changes the choice"
        toggle = Screen(explorer).one("explorer-pane-toggle")
        assert (toggle.w, toggle.h) == TOGGLE_SIZE, toggle
        assert explorer.act(TOGGLE, "toggle button")
        assert explorer.wait(lambda: column_is(explorer, MINIMAL_COLUMN)), sidebar_boxes(explorer)
        assert explorer.wait(lambda: column_at(explorer, 0)), "slid in to the window's edge"
        _, pane = sidebar_boxes(explorer)
        assert pane is not None
        assert abs(pane.w - (MINIMAL_COLUMN - FLOATING_MARGIN)) <= WIDTH_SLACK, pane
        assert "Music" in showing_items(explorer), "the Minimal pane is expanded"
        assert explorer.wait(lambda: focused(explorer)[0] == "list item"), "with the keyboard"
        shoot(explorer, f"sb-minimal-{theme}")
        # choosing an item goes there and leaves the pane open; Escape does not close it (only the button and a press
        # beside it do)
        click(explorer, label_in(explorer, "Home", "explorer-sidebar-pane"))
        wait_title(explorer, "Home")
        explorer.key("Escape")
        time.sleep(SLIDE_S)
        assert column_is(explorer, MINIMAL_COLUMN), "the pane is still open"
        shoot(explorer, f"sb-minimal-after-{theme}")
        assert explorer.act(TOGGLE, "toggle button")
        assert explorer.wait(lambda: sidebar_boxes(explorer) == (None, None)), "the button closes it"
        explorer.shell.resize_screen(*WIDE)
        assert explorer.wait(lambda: not explorer.has(TOGGLE, "toggle button"))
        assert explorer.wait(lambda: column_is(explorer, COMPACT_COLUMN)), "the choice is kept"


# HOME-07: Files' widget menus (QuickAccessWidgetViewModel, DrivesWidgetViewModel .GetItemMenuItems), the IsPrimary
# Copy and Properties as FastContextFlyout's row of icons on top, and the commands acting on the card.
PRIMARY = ["Copy", "Properties"]
QUICK_MENU = ["Open in new tab", "Open in new window", "Unpin from Sidebar", "Open in Terminal"]
FAVORITE_MENU = ["Open file location", "Remove from Favorites"]
SYSTEM_DRIVE = "Local Disk (C:)"
STICK = "stick (D:)"
# the system drive: Cleanup, never Format (FormatDriveFromHomeAction; the owner's rule of 2026-11-30)
SYSTEM_MENU = ["Open in new tab", "Open in new window", "Pin to Sidebar", "Open in Terminal", "Cleanup"]
STICK_MENU = [*SYSTEM_MENU, "Format"]
HOME_MENU = "Widgets"  # HomePageContextMenu, on the page around the cards
MENU_WAIT_S = 2.0  # a menu opens well within this


def card(explorer: Explorer, name: str) -> Box | None:
    """Home's card (or Favorite's line) showing ``name``, once laid out."""
    screen = Screen(explorer)
    outers = screen.many("explorer-card-button") + screen.many("explorer-favorite-button")
    found = [b for b in outers if b.w > 0 and any(c.data["text"] == name for c in screen.below(b))]
    return found[0] if found else None


def menu_items(explorer: Explorer) -> list[str]:
    return [str(n["name"]) for n in explorer.shell.tree() if n["showing"] and n["role"] == "menu item"]


def primary_row(explorer: Explorer) -> list[str]:
    """The menu's row of icons, left to right: each one's name (its tooltip and what a screen reader says)."""
    nodes = [n for n in explorer.shell.tree() if n["showing"]]
    first = next(i for i, n in enumerate(nodes) if n["role"] == "menu item")
    menu = max(i for i, n in enumerate(nodes[:first]) if n["role"] == "menu")
    return [str(n["name"]) for n in nodes[menu:first] if n["role"] == "button"]


def card_menu(explorer: Explorer, name: str) -> list[str]:
    """Right-click Home's card ``name``; its menu's items (below the row of icons).

    A pin rebuilds Home more than once (the command, then the bookmarks' monitor): a click that lands while the cards
    are being made again reaches the page, whose own menu ("Widgets") is closed and the card clicked again.
    """

    def opened() -> bool:
        if menu_items(explorer) == [HOME_MENU]:
            close_menu(explorer)
        box = card(explorer, name)
        if box is None:
            return False
        explorer.shell.click(*on_screen(explorer, box, box.x + box.w / 2), "right")
        return explorer.wait(lambda: bool(menu_items(explorer)), MENU_WAIT_S) and menu_items(explorer) != [HOME_MENU]

    assert explorer.wait(opened), f"{name}'s menu: {menu_items(explorer)}"
    return menu_items(explorer)


def close_menu(explorer: Explorer) -> None:
    explorer.key("Escape")
    assert explorer.wait(lambda: not menu_items(explorer)), "the menu closed"


def at_home(explorer: Explorer) -> None:
    explorer.go("Home")
    wait_title(explorer, "Home")
    assert explorer.wait(lambda: explorer.has(STICK)), "the stick on Home"


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_homes_card_menus_are_the_widgets_menus_of_files(tmp_path: Path, theme: str) -> None:
    """HOME-07: a card's right click opens its widget's menu as Files builds it, not the sidebar's.

    Copy and Properties are the row of icons on top; Quick access unpins; a drive pins or unpins, and has Cleanup and
    Format (not for the system drive); a Favorite has the same row over its own items. Copy puts the card's folder on
    the clipboard, and Ctrl+V pastes it.
    """
    stick, pull, command, look = with_stick(tmp_path, theme)

    def prepare(home: Path) -> None:
        look(home)
        pinned(home)
        for favorites in (home / ".local" / "share", tmp_path / "data"):
            place = favorites / "neodesk" / "explorer" / "favorites"
            place.parent.mkdir(parents=True, exist_ok=True)
            place.write_text((home / "Documents" / "report.txt").as_uri() + "\n", encoding="utf-8")

    bookmarks = tmp_path / "home" / ".config" / "gtk-3.0" / "bookmarks"
    try:
        with running(tmp_path, prepare=prepare, command=command, extra_env=stick_env()) as explorer:
            at_home(explorer)
            assert card_menu(explorer, "Music") == QUICK_MENU
            assert primary_row(explorer) == PRIMARY, "Copy and Properties, as icons on top"
            shoot(explorer, f"home07-quick-{theme}")
            copy = Screen(explorer).one("explorer-menu-primary-button")
            click(explorer, copy)
            assert explorer.wait(lambda: not menu_items(explorer)), "a choice closes the menu"
            explorer.go(explorer.home / "Documents")
            wait_title(explorer, "Documents")
            explorer.key("v", "ctrl")
            assert explorer.wait((explorer.home / "Documents" / "Music" / "a.txt").exists), "the card's folder pasted"
            at_home(explorer)
            assert card_menu(explorer, "report.txt") == FAVORITE_MENU
            assert primary_row(explorer) == PRIMARY
            shoot(explorer, f"home07-favorite-{theme}")
            close_menu(explorer)
            assert card_menu(explorer, SYSTEM_DRIVE) == SYSTEM_MENU
            close_menu(explorer)
            assert card_menu(explorer, STICK) == STICK_MENU
            assert primary_row(explorer) == PRIMARY
            shoot(explorer, f"home07-drive-{theme}")
            assert explorer.act("Pin to Sidebar", "menu item")
            assert explorer.wait(lambda: stick.as_uri() in bookmarks.read_text(encoding="utf-8")), "pinned"
            assert explorer.wait(lambda: explorer.has("stick", "button")), "and in Quick access"
            pinned_menu = ["Open in new tab", "Open in new window", "Unpin from Sidebar", *STICK_MENU[3:]]
            assert card_menu(explorer, STICK) == pinned_menu
            assert explorer.act("Unpin from Sidebar", "menu item")
            assert explorer.wait(lambda: stick.as_uri() not in bookmarks.read_text(encoding="utf-8")), "unpinned"
            assert explorer.wait(lambda: not explorer.has("stick", "button")), "and gone from Quick access"
            assert card_menu(explorer, STICK) == STICK_MENU
            assert explorer.act("Format", "menu item")
            assert explorer.wait(lambda: f"Format {STICK}" in explorer.titles()), explorer.titles()
    finally:
        pull.touch()  # the stick's process ends
        wait_for(lambda: not stick.exists())
