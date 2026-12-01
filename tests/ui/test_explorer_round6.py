"""File Explorer's round 6: Details' columns, the status center, Home's card menus, the compact sidebar.

COL-03 (DetailsLayoutPage.xaml's header menu, ResizeColumnToFit, LayoutPreferencesManager.SetDefaultLayoutPreferences).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where a widget is on screen comes from the window's own widget boxes.
"""

import os
import re
from pathlib import Path

import pytest

from tests.ui.explorer_driver import ROW_ROLES, Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title
from tests.ui.test_explorer_look import Box, Screen, origin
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
