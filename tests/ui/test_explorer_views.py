"""File Explorer's layouts as Files has them: clicks that open and rename, sizes, the Layout and Sort menus (round 5A).

One or two clicks to open (VIEW-19, `SingleClickOpenMode`), rename by a slow second click (VIEW-18,
`CheckRenameDoubleClick`), the delete confirmation policy (OPS-04).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where an item is on screen comes from the window's own widget boxes.
"""

import time
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import gio, row, select, wait_title
from tests.ui.test_explorer_look import Box, Screen, origin

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SLOWER_THAN_A_DOUBLE_CLICK_S = 1.0  # GTK's double-click time is 400 ms
SETTLES_S = 0.5  # what a click starts has started by then (a rename waits the double-click time first)


def config(text: str) -> Callable[[Path], None]:
    """A ``prepare`` that writes ``text`` as the config file."""

    def write(home: Path) -> None:
        path = home / ".config" / "neodesk" / "config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    return write


def name_box(explorer: Explorer, name: str) -> Box:
    """The item ``name``'s name on screen (the label of its row's Name cell, or of its tile)."""
    screen = Screen(explorer)
    for holder in ("explorer-name-cell", "explorer-grid-tile"):
        for cell in screen.many(holder):
            found = [b for b in screen.below(cell) if b.data["text"] == name]
            if found:
                return found[0]
    msg = f"{name} is not on screen"
    raise AssertionError(msg)


def click(explorer: Explorer, box: Box, *, at: float = 0.5) -> None:
    """Click ``box`` (``at``: how far along it)."""
    left, top = origin(explorer, box.data["window"])
    explorer.shell.click(left + box.x + box.w * at, top + box.y + box.h / 2)


def is_selected(explorer: Explorer, name: str) -> bool:
    """Whether the item ``name`` is selected (its row's accessible name starts with the item's, then its cells')."""
    return any(r == name or r.startswith(name + " ") for r in explorer.selected_rows())


def in_documents(explorer: Explorer) -> None:
    explorer.go(explorer.home / "Documents")
    wait_title(explorer, "Documents")
    assert explorer.wait(lambda: row(explorer, "report.txt") is not None)


@pytest.mark.parametrize("mode", ["only_for_touch", "always"])
def test_one_click_opens_a_folder_only_when_the_setting_says_so(tmp_path: Path, mode: str) -> None:
    """VIEW-19: Files' default opens with one tap of a finger and two clicks of a mouse; "Always", one click."""
    with running(tmp_path, prepare=config(f'[explorer]\nopen_folders_with_single_click = "{mode}"\n')) as explorer:
        in_documents(explorer)
        click(explorer, name_box(explorer, "Projects"), at=0.2)
        if mode == "always":
            wait_title(explorer, "Projects")
            return
        assert explorer.wait(lambda: is_selected(explorer, "Projects")), explorer.selected_rows()
        time.sleep(SETTLES_S)
        wait_title(explorer, "Documents")  # selected, not opened
        box = name_box(explorer, "Projects")
        left, top = origin(explorer, box.data["window"])
        explorer.shell.double_click(left + box.x + box.w * 0.2, top + box.y + box.h / 2)  # two clicks open it
        wait_title(explorer, "Projects")


def double_click(explorer: Explorer, box: Box, *, at: float = 0.5) -> None:
    left, top = origin(explorer, box.data["window"])
    explorer.shell.double_click(left + box.x + box.w * at, top + box.y + box.h / 2)


@pytest.mark.parametrize("layout", ["1", "4"])
def test_a_click_on_the_selected_items_name_renames_it(tmp_path: Path, layout: str) -> None:
    """VIEW-18: a click on the name of the item selected alone renames it (`CheckRenameDoubleClick`).

    It waits out the double-click time first; the click that selects an item renames nothing; a double click opens.
    """
    with running(tmp_path) as explorer:
        in_documents(explorer)
        explorer.key(layout, "ctrl-shift")
        select(explorer, "notes")
        click(explorer, name_box(explorer, "notes.md"), at=0.3)
        assert explorer.wait(lambda: explorer.editing("notes.md")), "renamed in place"
        explorer.key("Escape")
        assert explorer.wait(lambda: not explorer.editing("notes.md"))
        # an item not selected: the first click selects it and renames nothing, a second, slow one renames it
        box = name_box(explorer, "report.txt")
        click(explorer, box, at=0.3)
        assert explorer.wait(lambda: is_selected(explorer, "report.txt")), explorer.selected_rows()
        time.sleep(SLOWER_THAN_A_DOUBLE_CLICK_S)
        assert not explorer.editing("report.txt"), "the click that selects does not rename"
        click(explorer, box, at=0.3)
        assert explorer.wait(lambda: explorer.editing("report.txt")), "the second click renames"
        explorer.type("summary")
        explorer.key("Return")
        documents = explorer.home / "Documents"
        assert explorer.wait((documents / "summary.txt").exists), "renamed"
        # a double click on the selected folder's name opens it and renames nothing
        select(explorer, "Projects")
        double_click(explorer, name_box(explorer, "Projects"), at=0.3)
        wait_title(explorer, "Projects")
        time.sleep(SLOWER_THAN_A_DOUBLE_CLICK_S)
        assert not explorer.editing("Projects")


DELETE_TITLE = "Delete item"


def asking(explorer: Explorer) -> bool:
    return any(t == DELETE_TITLE for t in explorer.titles())


@pytest.mark.parametrize("policy", ["never", "permanent_only"])
def test_the_delete_confirmation_policy(tmp_path: Path, policy: str) -> None:
    """OPS-04 (`DeleteConfirmationPolicies`): "Never" asks nothing, "PermanentOnly" only before deleting for good.

    A Delete to the Recycle Bin is not asked, and goes there; Shift+Delete is asked only under "PermanentOnly".
    """
    with running(tmp_path, gvfs=True, prepare=config(f'[explorer]\ndelete_confirmation = "{policy}"\n')) as explorer:
        in_documents(explorer)
        documents = explorer.home / "Documents"
        select(explorer, "notes")
        explorer.key("Delete")
        assert explorer.wait(lambda: not (documents / "notes.md").exists()), "deleted without a question"
        assert not asking(explorer)
        assert explorer.wait(lambda: str(documents / "notes.md") in gio(explorer, "trash", "--list")), "recycled"
        select(explorer, "report")
        explorer.key("Delete", "shift")
        if policy == "permanent_only":
            assert explorer.wait(lambda: asking(explorer)), "asked before deleting for good"
            explorer.key("Return")
        assert explorer.wait(lambda: not (documents / "report.txt").exists())
        assert "report.txt" not in gio(explorer, "trash", "--list"), "deleted for good, not recycled"
