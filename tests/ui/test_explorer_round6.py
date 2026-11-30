"""File Explorer's round 6: Details' columns, the status center, Home's card menus, the compact sidebar.

COL-03 (DetailsLayoutPage.xaml's header menu, ResizeColumnToFit, LayoutPreferencesManager.SetDefaultLayoutPreferences).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where a widget is on screen comes from the window's own widget boxes.
"""

import os
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title
from tests.ui.test_explorer_look import Box, Screen, origin
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = Path(os.environ.get("NEODESK_SHOTS", "/tmp/claude-1000/-home-randy/3b887e6c-a9ac-4e9c-ba0e-3785ace5ebff/scratchpad/shots/r6"))
# Files' column limits (DetailsLayoutColumnDefinition: MaxWidth 800) and ResizeColumnToFit's least fitted width:
# MinWidth 50 and 36 for the sort caret and padding ("17 B" is far narrower than 50).
COLUMN_MOST = 800
FITTED_SHORT = 50 + 36
WIDE_DRAG = 1200  # far past the most a column may have
WIDTH_SLACK = 1.0
DIVIDER_IN = 1  # a pointer this far inside a title's end is on its divider (GTK's grip is 4 each side)
FIT_ALL = "Size all columns to fit"
SET_DEFAULT = "Set as default"


def shoot(explorer: Explorer, name: str) -> None:
    """Keep what the screen shows now (to look at it)."""
    explorer.shell.save_screen(SHOTS / f"{name}.png")


def titles(explorer: Explorer) -> list[tuple[str, Box]]:
    """The Details header's titles shown, left to right: each title's text and its button."""
    screen = Screen(explorer)
    header = next(b for b in screen.boxes if b.data["node"] == "header" and b.data["window"].startswith("Documents"))
    found = []
    for button in (b for b in screen.below(header) if b.data["node"] == "button" and b.w > 0):
        text = next((b.data["text"] for b in screen.below(button) if b.data["text"]), None)
        if text:
            found.append((text, button))
    return sorted(found, key=lambda t: t[1].x)


def title(explorer: Explorer, text: str) -> Box | None:
    return next((box for name, box in titles(explorer) if name == text), None)


def names(explorer: Explorer) -> list[str]:
    return [name for name, _ in titles(explorer)]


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


def width_is(explorer: Explorer, text: str, wanted: float) -> bool:
    box = title(explorer, text)
    return box is not None and abs(box.w - wanted) <= WIDTH_SLACK


def in_documents(explorer: Explorer) -> None:
    explorer.go(explorer.home / "Documents")
    wait_title(explorer, "Documents")
    assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
    assert explorer.wait(lambda: names(explorer) == ["Name", "Date modified", "Type", "Size"]), names(explorer)


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_columns_are_shown_sized_moved_and_kept_as_files_keeps_them(tmp_path: Path, theme: str) -> None:
    """COL-03: the header's menu shows and hides columns; a divider is dragged within 50-800 and a double click on it
    fits its column; a header is dragged to another place; the folder keeps all of it, other folders keep the
    defaults until "Set as default" makes these the defaults."""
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
        # a header dragged before another
        size, modified = title(explorer, "Size"), title(explorer, "Date modified")
        assert size is not None
        assert modified is not None
        explorer.shell.drag(
            on_screen(explorer, size, size.x + size.w / 2), on_screen(explorer, modified, modified.x + 4),
            before_release=lambda: shoot(explorer, "debug-drag"),
        )
        shoot(explorer, "debug-after")
        assert explorer.wait(lambda: names(explorer) == ["Name", "Size", "Date modified"]), names(explorer)
        # a divider dragged far: the column stops at Files' most
        modified = title(explorer, "Date modified")
        assert modified is not None
        start = on_screen(explorer, modified, modified.right - DIVIDER_IN)
        explorer.shell.drag(start, (start[0] + WIDE_DRAG, start[1]))
        assert explorer.wait(lambda: width_is(explorer, "Date modified", COLUMN_MOST)), title(explorer, "Date modified")
        shoot(explorer, f"col-moved-{theme}")
        # another folder has the defaults; this one keeps its own
        in_folder(explorer, "Music", "song.ogg")
        assert explorer.wait(lambda: names_in(explorer, "Music") == ["Name", "Date modified", "Type", "Size"])
        in_folder(explorer, "Documents", "report.txt")
        assert explorer.wait(lambda: names(explorer) == ["Name", "Size", "Date modified"]), names(explorer)
        assert width_is(explorer, "Size", FITTED_SHORT)
        assert width_is(explorer, "Date modified", COLUMN_MOST)
        # "Size all columns to fit": each column shown, as wide as its texts
        header_menu(explorer)
        assert explorer.act(FIT_ALL, "menu item")
        assert explorer.wait(lambda: not width_is(explorer, "Date modified", COLUMN_MOST)), title(explorer, "Date modified")
        assert width_is(explorer, "Size", FITTED_SHORT)
        # "Set as default": Settings' defaults are these columns now, which a folder with none of its own takes
        header_menu(explorer)
        assert explorer.act(SET_DEFAULT, "menu item")
        assert explorer.wait(lambda: "show_type_column = false" in config_file.read_text(encoding="utf-8"))
        kept = config_file.read_text(encoding="utf-8")
        assert f"size_column_width = {FITTED_SHORT}" in kept, kept
        assert "type_column_width" not in kept, "a hidden column's width is not kept (LayoutSettingsService)"
        assert 'column_order = [\n    "name",\n    "path",\n    "original_path",\n    "date_deleted",\n    "size",' in kept, kept
        explorer.go(explorer.home / "Pictures")
        wait_title(explorer, "Pictures")
        assert explorer.wait(lambda: names_in(explorer, "Pictures") == ["Name", "Size", "Date modified"])


def names_in(explorer: Explorer, folder: str) -> list[str]:
    """The header's titles in the window showing ``folder``."""
    screen = Screen(explorer)
    header = next((b for b in screen.boxes if b.data["node"] == "header" and b.data["window"].startswith(folder)), None)
    if header is None:
        return []
    found = []
    for button in (b for b in screen.below(header) if b.data["node"] == "button" and b.w > 0):
        text = next((b.data["text"] for b in screen.below(button) if b.data["text"]), None)
        if text:
            found.append((button.x, text))
    return [text for _, text in sorted(found)]


def in_folder(explorer: Explorer, folder: str, item: str) -> None:
    explorer.go(explorer.home / folder)
    wait_title(explorer, folder)
    assert explorer.wait(lambda: row(explorer, item) is not None)
