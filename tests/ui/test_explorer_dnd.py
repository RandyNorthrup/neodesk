"""File Explorer's drag and drop as Files has it (OPS-16, SB-04).

Files' rules (`BaseLayoutPage.Item_DragOver`, `BaseLayoutViewModel.DragOverAsync`, `SidebarViewModel`): the same
filesystem moves, another copies; Ctrl copies, Shift moves, Alt links; a folder held over opens after 1.3 s; pins are
reordered by dropping on a pinned item's edge.

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where an item is on screen comes from the window's own widget boxes. With
``NEODESK_SHOTS`` set, the screens seen during the drags are kept there.
"""

import os
from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title
from tests.ui.test_explorer_look import Box, origin
from tests.ui.test_explorer_views import config, in_documents, name_box

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = os.environ.get("NEODESK_SHOTS", "")
HOLD_TO_OPEN_S = 2.0  # longer than Files' 1.3 s


def shoot(explorer: Explorer, name: str) -> None:
    """Keep the screen as ``name`` when screens are kept."""
    if SHOTS:
        explorer.shell.save_screen(Path(SHOTS) / f"{name}.png")


def centre(explorer: Explorer, box: Box) -> tuple[float, float]:
    left, top = origin(explorer, box.data["window"])
    return left + box.x + box.w * 0.3, top + box.y + box.h / 2


def drag_onto(explorer: Explorer, what: str, onto: str, held: str = "", shot: str = "") -> None:
    """Drag the item ``what`` onto the item ``onto`` of the list (``held``: keys held all along)."""
    start, end = centre(explorer, name_box(explorer, what)), centre(explorer, name_box(explorer, onto))
    explorer.shell.drag(start, end, steps=12, held=held, before_release=lambda: shoot(explorer, shot) if shot else None)


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_a_drop_on_a_folder_moves_copies_or_links_as_the_keys_say(tmp_path: Path, theme: str) -> None:
    """OPS-16: on the same filesystem a drop moves; Ctrl copies; Ctrl+Shift (or Alt) makes a shortcut ("… - shortcut").

    Alt is the compositor's own while dragging in the test compositor; the rule for it is `drop::on_item`'s.
    """
    with running(tmp_path, prepare=config(f'[explorer]\ntheme = "{theme}"\n')) as explorer:
        in_documents(explorer)
        documents = explorer.home / "Documents"
        projects = documents / "Projects"
        drag_onto(explorer, "report.txt", "Projects", shot=f"dnd-move-{theme}")
        assert explorer.wait((projects / "report.txt").exists), "moved into the folder"
        assert explorer.wait(lambda: not (documents / "report.txt").exists()), "and not left behind"
        assert explorer.wait(lambda: row(explorer, "report.txt") is None)
        drag_onto(explorer, "notes.md", "Projects", held="ctrl", shot=f"dnd-copy-{theme}")
        assert explorer.wait((projects / "notes.md").exists), "copied"
        assert (documents / "notes.md").exists(), "and kept"
        drag_onto(explorer, "notes.md", "Projects", held="ctrl-shift", shot=f"dnd-link-{theme}")
        link = projects / "notes.md - shortcut"
        assert explorer.wait(link.is_symlink), sorted(p.name for p in projects.iterdir())
        assert link.resolve() == documents / "notes.md"


def test_a_folder_is_no_place_for_itself_and_the_folder_shown_none_for_its_own(tmp_path: Path) -> None:
    """OPS-16: a folder dropped on itself, or items dropped where they are, stay where they are."""
    with running(tmp_path) as explorer:
        in_documents(explorer)
        documents = explorer.home / "Documents"
        before = sorted(p.name for p in documents.iterdir())
        drag_onto(explorer, "Projects", "Projects")
        start = centre(explorer, name_box(explorer, "notes.md"))
        explorer.shell.drag(start, (start[0], start[1] + 200), steps=12)  # onto the list's empty space below
        explorer.key("Escape")
        assert not explorer.wait(lambda: sorted(p.name for p in documents.iterdir()) != before, timeout=2.0)
        assert sorted(p.name for p in (documents / "Projects").iterdir()) == ["plan.txt"]


def test_a_folder_held_over_opens(tmp_path: Path) -> None:
    """OPS-16 (`HoverToOpenTimespan`): items held over a folder for 1.3 s open it; let go there, they go into it."""
    with running(tmp_path) as explorer:
        in_documents(explorer)
        start, end = centre(explorer, name_box(explorer, "report.txt")), centre(explorer, name_box(explorer, "Projects"))
        explorer.shell.drag(start, end, steps=12, before_release=lambda: wait_title(explorer, "Projects"))
        # let go over Projects' own list: the folder shown takes them
        assert explorer.wait((explorer.home / "Documents" / "Projects" / "report.txt").exists)
