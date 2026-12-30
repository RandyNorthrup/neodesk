# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's drag and drop as Files has it (OPS-16, SB-04).

Files' rules (`BaseLayoutPage.Item_DragOver`, `BaseLayoutViewModel.DragOverAsync`, `SidebarViewModel`): the same
filesystem moves, another copies; Ctrl copies, Shift moves, Alt links; a folder held over opens after 1.3 s; pins are
reordered by dropping on a pinned item's edge.

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where an item is on screen comes from the window's own widget boxes. A drag is let go
only once the place under the pointer has taken it, as a person lets go once the picture says what a drop does: its
caption ("Move to Projects") and the action the compositor told the source (File Explorer's socket ``drag``, or the
other app's own report). With ``NEODESK_SHOTS`` set, the screens seen during the drags are kept there.
"""

import os
import subprocess
import sys
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING

import pytest

from tests.ui import drag_source_app as drag_source
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import row, wait_title
from tests.ui.test_explorer_look import Box, Screen, origin
from tests.ui.test_explorer_views import config, in_documents, name_box

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = os.environ.get("NEODESK_SHOTS", "")
DRAG_SOURCE = Path(drag_source.__file__)
NO_ACTION = "none"  # the place under the pointer took no action
PIN_NAMES = {"Documents", "Music", "Pictures", "Projects"}  # the folders pinned here
REORDER = "Reorder sidebar items"  # drop.rs's captions (DragUIOverride.Caption in Files)
PIN = "Pin to Sidebar"


def shoot(explorer: Explorer, name: str) -> None:
    """Keep the screen as ``name`` when screens are kept."""
    if SHOTS and name:
        explorer.shell.save_screen(Path(SHOTS) / f"{name}.png")


def centre(explorer: Explorer, box: Box) -> tuple[float, float]:
    left, top = origin(explorer, box.data["window"])
    return left + box.x + box.w * 0.3, top + box.y + box.h / 2


def told(explorer: Explorer) -> str | None:
    """The caption of File Explorer's drag under way once the place under the pointer has taken it (else None)."""
    state = explorer.request("drag")
    if isinstance(state, dict) and state.get("dragging") and state.get("action") != NO_ACTION:
        caption = state.get("caption")
        return caption if isinstance(caption, str) else None
    return None


def action(explorer: Explorer) -> str | None:
    """The action the place under File Explorer's drag took ("none" for none), or None when nothing is dragged."""
    state = explorer.request("drag")
    if isinstance(state, dict) and state.get("dragging"):
        taken = state.get("action")
        return taken if isinstance(taken, str) else None
    return None


def dragging(explorer: Explorer) -> bool:
    return action(explorer) is not None


def taken(explorer: Explorer, caption: str, shot: str = "") -> None:
    """Wait until the place under the pointer has taken the drag, its picture saying ``caption``; keep the screen."""
    assert explorer.wait(lambda: told(explorer) == caption), explorer.request("drag")
    shoot(explorer, shot)


def opened_and_taken(explorer: Explorer, folder: str) -> None:
    """Held over a place until ``folder`` is shown, a drop there taken.

    Nothing moved since the folder opened, so no place has said anything since (GTK asks a target only at a motion):
    the picture has no caption, and the action taken is the one taken before, which the drop now goes with.
    """
    wait_title(explorer, folder)
    assert explorer.wait(lambda: action(explorer) not in {None, NO_ACTION}), explorer.request("drag")


def drag_onto(explorer: Explorer, what: str, onto: str, says: tuple[str, str], held: str = "") -> None:
    """Drag the item ``what`` onto the item ``onto`` of the list (``held``: keys held all along).

    ``says``: the caption it is let go at, and the name its screen is kept as.
    """
    start, end = centre(explorer, name_box(explorer, what)), centre(explorer, name_box(explorer, onto))
    explorer.shell.drag(start, end, steps=12, held=held, before_release=lambda: taken(explorer, *says))


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_a_drop_on_a_folder_moves_copies_or_links_as_the_keys_say(tmp_path: Path, theme: str) -> None:
    """OPS-16: on the same filesystem a drop moves; Ctrl copies; Ctrl+Shift (or Alt) makes a shortcut ("… - shortcut").

    Alt is the compositor's own while dragging in the test compositor; the rule for it is `drop::on_item`'s.
    """
    with running(tmp_path, prepare=config(f'[explorer]\ntheme = "{theme}"\n')) as explorer:
        in_documents(explorer)
        documents = explorer.home / "Documents"
        projects = documents / "Projects"
        drag_onto(explorer, "report.txt", "Projects", ("Move to Projects", f"dnd-move-{theme}"))
        assert explorer.wait((projects / "report.txt").exists), "moved into the folder"
        assert explorer.wait(lambda: not (documents / "report.txt").exists()), "and not left behind"
        assert explorer.wait(lambda: row(explorer, "report.txt") is None)
        drag_onto(explorer, "notes.md", "Projects", ("Copy to Projects", f"dnd-copy-{theme}"), held="ctrl")
        assert explorer.wait((projects / "notes.md").exists), "copied"
        assert (documents / "notes.md").exists(), "and kept"
        drag_onto(explorer, "notes.md", "Projects", ("Create link in Projects", f"dnd-link-{theme}"), held="ctrl-shift")
        link = projects / "notes.md - shortcut"
        assert explorer.wait(link.is_symlink), sorted(p.name for p in projects.iterdir())
        assert link.resolve() == documents / "notes.md"


def is_gone(explorer: Explorer, name: str) -> bool:
    """Whether the list has no row of this name any more."""
    return row(explorer, name) is None


def test_the_picture_of_a_dragged_row_covers_no_folder_it_is_held_over(tmp_path: Path) -> None:
    """The folder's name looks the same whatever is dragged there, and wherever its row was taken hold of."""

    def prepare(home: Path) -> None:
        (home / "Documents" / "a much longer name than the others.txt").write_text("x", encoding="utf-8")

    with running(tmp_path, prepare=prepare) as explorer:
        in_documents(explorer)
        folder = name_box(explorer, "Projects")
        left, top = (round(n) for n in point(explorer, folder, across=0.0, down=0.0))
        seen: list[list[tuple[int, int, int]]] = []

        def held() -> None:
            taken(explorer, "Move to Projects", f"dnd-row-{len(seen)}")
            screen = explorer.shell.screen()
            seen.append([screen.at(left + x, top + y) for y in range(round(folder.h)) for x in range(NAME_SEEN)])

        dragged = (("report.txt", 0.3), ("notes.md", 0.9), ("a much longer name than the others.txt", 0.3))
        for name, across in dragged:
            start = point(explorer, name_box(explorer, name), across=across)
            explorer.shell.drag(start, centre(explorer, folder), steps=12, before_release=held)
            assert explorer.wait(partial(is_gone, explorer, name))
        assert seen[0] == seen[1], "the picture of notes.md covers the folder's name"
        assert seen[0] == seen[2], "the picture of the long name covers the folder's name"


NAME_SEEN = 200  # how much of the folder's name is looked at, in pixels


@pytest.mark.parametrize(("first", "then"), [("1", "4"), ("4", "1")], ids=["Details", "Grid"])
def test_the_view_is_replaced_safely_after_its_dragged_item_moved_away(tmp_path: Path, first: str, then: str) -> None:
    """A row (or tile) dragged out of the folder is not kept once the drag has begun.

    The drag source kept the dragged row: once the drop had moved its item out of the list, taking the list down (a
    change of layout, or a folder with other columns) freed through that row, and File Explorer crashed (SIGSEGV in
    gtk_scrolled_window_set_child, seen live on 2026-12-01).
    """
    shape = {"1": "explorer-details", "4": "explorer-grid-tile"}
    with running(tmp_path) as explorer:
        in_documents(explorer)
        explorer.key(first, "ctrl-shift")
        assert explorer.wait(lambda: any(shape[first] in b["classes"] for b in explorer.boxes()))
        documents = explorer.home / "Documents"
        drag_onto(explorer, "report.txt", "Projects", ("Move to Projects", f"dnd-replaced-{first}"))
        assert explorer.wait((documents / "Projects" / "report.txt").exists), "moved into the folder"
        assert explorer.wait(lambda: row(explorer, "report.txt") is None)
        explorer.key(then, "ctrl-shift")  # the list the row was in is taken down
        assert explorer.wait(lambda: any(shape[then] in b["classes"] for b in explorer.boxes())), "still running"
        assert row(explorer, "notes.md") is not None


def test_a_folder_is_no_place_for_itself_and_the_folder_shown_none_for_its_own(tmp_path: Path) -> None:
    """OPS-16: a folder dropped on itself, or items dropped where they are, stay where they are."""
    with running(tmp_path) as explorer:
        in_documents(explorer)
        documents = explorer.home / "Documents"
        before = sorted(p.name for p in documents.iterdir())
        folder = name_box(explorer, "Projects")
        held = lambda: explorer.wait(lambda: dragging(explorer))  # noqa: E731 - under way, so nothing is a refusal
        explorer.shell.drag(
            centre(explorer, folder), point(explorer, folder, across=0.9), steps=12, before_release=held
        )
        start = centre(explorer, name_box(explorer, "notes.md"))
        explorer.shell.drag(start, (start[0], start[1] + 200), steps=12, before_release=held)  # onto the empty space
        explorer.key("Escape")
        assert not explorer.wait(lambda: sorted(p.name for p in documents.iterdir()) != before, timeout=2.0)
        assert sorted(p.name for p in (documents / "Projects").iterdir()) == ["plan.txt"]


def test_a_folder_held_over_opens(tmp_path: Path) -> None:
    """OPS-16 (`HoverToOpenTimespan`): items held over a folder for 1.3 s open it; let go there, they go into it."""
    with running(tmp_path) as explorer:
        in_documents(explorer)
        start, end = (
            centre(explorer, name_box(explorer, "report.txt")),
            centre(explorer, name_box(explorer, "Projects")),
        )
        explorer.shell.drag(
            start, end, steps=12,
            before_release=lambda: opened_and_taken(explorer, "Projects"),
        )  # fmt: skip
        # let go over Projects' own list: the folder shown takes them
        assert explorer.wait((explorer.home / "Documents" / "Projects" / "report.txt").exists)


BOOKMARKS = Path(".config/gtk-3.0/bookmarks")


def pin(*folders: str) -> Callable[[Path], None]:
    """A ``prepare`` that pins ``folders`` of the home (GTK bookmarks), in order."""

    def write(home: Path) -> None:
        path = home / BOOKMARKS
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(f"{(home / f).as_uri()}\n" for f in folders), encoding="utf-8")

    return write


def pinned(home: Path) -> list[str]:
    return [Path(line.split()[0].removeprefix("file://")).name for line in (home / BOOKMARKS).read_text().splitlines()]


def sidebar_names(explorer: Explorer) -> list[str]:
    """The names of the sidebar's items as shown, top to bottom."""
    screen = Screen(explorer)
    items = sorted(screen.many("explorer-sidebar-item"), key=lambda item: item.y)
    return [next((b.data["text"] for b in screen.below(item) if b.data["text"]), "") for item in items]


def pins_shown(explorer: Explorer, *names: str) -> None:
    """Wait until the sidebar shows the pins ``names`` in that order.

    The list is made again after a pin changes (by the drop, then by the bookmarks' monitor).
    """
    assert explorer.wait(lambda: [n for n in sidebar_names(explorer) if n in PIN_NAMES] == list(names)), sidebar_names(
        explorer
    )


def sidebar_item(explorer: Explorer, name: str) -> Box:
    """The sidebar's item called ``name``, once it is shown (not while the list is being made again)."""
    found: list[Box] = []

    def shown() -> bool:
        screen = Screen(explorer)
        found[:] = [
            i for i in screen.many("explorer-sidebar-item") if any(b.data["text"] == name for b in screen.below(i))
        ]
        return bool(found)

    assert explorer.wait(shown), f"no sidebar item {name}: {sidebar_names(explorer)}"
    return found[0]


def point(explorer: Explorer, box: Box, *, across: float = 0.5, down: float = 0.5) -> tuple[float, float]:
    left, top = origin(explorer, box.data["window"])
    return left + box.x + box.w * across, top + box.y + box.h * down


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_pins_are_reordered_and_made_by_dragging(tmp_path: Path, theme: str) -> None:
    """SB-04 (`MovePinnedItemAsync`, `PinFoldersAtPositionAsync`): pins are moved and made by dropping on an edge.

    A pin dropped on another's edge moves there; a folder dropped on a pin's edge is pinned there; dropped into a
    pinned folder, an item moves into it.
    """
    pins, look = pin("Documents", "Music", "Pictures"), config(f'[explorer]\ntheme = "{theme}"\n')

    def prepare(home: Path) -> None:
        pins(home)
        look(home)

    with running(tmp_path, prepare=prepare) as explorer:
        pins_shown(explorer, "Documents", "Music", "Pictures")
        start = point(explorer, sidebar_item(explorer, "Pictures"))
        end = point(explorer, sidebar_item(explorer, "Documents"), down=0.1)
        reorder = lambda: taken(explorer, REORDER, f"sb-reorder-{theme}")  # noqa: E731 - one drag's wait
        explorer.shell.drag(start, end, steps=12, before_release=reorder)
        assert explorer.wait(lambda: pinned(explorer.home) == ["Pictures", "Documents", "Music"]), pinned(explorer.home)
        in_documents(explorer)
        pins_shown(explorer, "Pictures", "Documents", "Music")
        start = centre(explorer, name_box(explorer, "Projects"))
        end = point(explorer, sidebar_item(explorer, "Music"), down=0.9)  # below Music: last
        explorer.shell.drag(start, end, steps=12, before_release=lambda: taken(explorer, PIN, f"sb-pin-{theme}"))
        assert explorer.wait(lambda: pinned(explorer.home) == ["Pictures", "Documents", "Music", "Projects"]), pinned(
            explorer.home
        )
        assert (explorer.home / "Documents" / "Projects").is_dir(), "pinned, not moved"
        pins_shown(explorer, "Pictures", "Documents", "Music", "Projects")
        start = centre(explorer, name_box(explorer, "report.txt"))
        end = point(explorer, sidebar_item(explorer, "Music"))
        explorer.shell.drag(
            start, end, steps=12, before_release=lambda: taken(explorer, "Move to Music", f"sb-into-{theme}")
        )
        assert explorer.wait((explorer.home / "Music" / "report.txt").exists), "moved into the pinned folder"


def test_items_go_into_a_tab_and_up_the_breadcrumbs(tmp_path: Path) -> None:
    """OPS-16 (`TabBar`, `PathBoxItem_Drop`): items go into a tab's folder and up the breadcrumbs.

    Held over a tab, it is shown, and items let go there go into its folder; dropped on a breadcrumb, they move into
    that folder.
    """
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Music")
        wait_title(explorer, "Music")
        explorer.key("t", "ctrl")
        wait_title(explorer, "Home")
        in_documents(explorer)
        screen = Screen(explorer)
        music_tab = next(
            t for t in screen.many("explorer-tab") if any(b.data["text"] == "Music" for b in screen.below(t))
        )
        start = centre(explorer, name_box(explorer, "report.txt"))
        explorer.shell.drag(
            start, point(explorer, music_tab), steps=12,
            before_release=lambda: opened_and_taken(explorer, "Music"),
        )  # fmt: skip
        assert explorer.wait((explorer.home / "Music" / "report.txt").exists), "into the tab's folder"
        explorer.go(explorer.home / "Documents" / "Projects")
        wait_title(explorer, "Projects")
        assert explorer.wait(lambda: row(explorer, "plan.txt") is not None)
        screen = Screen(explorer)
        crumb = next(
            c for c in screen.many("explorer-crumb") if any(b.data["text"] == "Documents" for b in screen.below(c))
        )
        explorer.shell.drag(
            centre(explorer, name_box(explorer, "plan.txt")), point(explorer, crumb), steps=12,
            before_release=lambda: taken(explorer, "Move to Documents"),
        )  # fmt: skip
        assert explorer.wait((explorer.home / "Documents" / "plan.txt").exists), "moved up into Documents"


def from_another_app(explorer: Explorer, actions: Path, *paths: Path) -> subprocess.Popen[bytes]:
    """Start the stand-in app dragging ``paths`` (sway tiles it beside File Explorer), telling ``actions`` taken."""
    env = {k: v for k, v in explorer.shell.env.items() if k != "LD_PRELOAD"} | {drag_source.ACTIONS: str(actions)}
    app = subprocess.Popen(  # noqa: S603 - our interpreter and the repository's own script
        [sys.executable, str(DRAG_SOURCE), *map(str, paths)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=(explorer.shell.session.runtime_dir / "app.err").open("wb"),
    )
    if not explorer.wait(lambda: drag_source.TITLE in explorer.titles() or swayed(explorer)):
        app.kill()
        msg = "the other app showed no window" + (explorer.shell.session.runtime_dir / "app.err").read_text()
        raise AssertionError(msg)
    return app


def other_app_told(explorer: Explorer, actions: Path, wanted: str, shot: str) -> None:
    """Wait until the place under the pointer has taken the other app's drag with the action ``wanted``."""

    def last() -> str:
        told = actions.read_text(encoding="utf-8").split() if actions.exists() else []
        return told[-1] if told else ""

    assert explorer.wait(lambda: last() == wanted), last()
    shoot(explorer, shot)


def swayed(explorer: Explorer) -> bool:
    try:
        origin(explorer, drag_source.TITLE)
    except AssertionError:
        return False
    return True


def test_a_drop_from_another_app_runs_nothing_and_overwrites_nothing(tmp_path: Path) -> None:
    """OPS-16, safety: another app's files dropped on a program do not run it; one that clashes is asked about."""
    outside = tmp_path / "outside"
    outside.mkdir()
    marker = tmp_path / "ran"
    (outside / "report.txt").write_text("from the other app\n", encoding="utf-8")
    tool = "Documents/tool.sh"

    def program(home: Path) -> None:
        script = home / tool
        script.write_text(f"#!/bin/sh\ntouch {marker}\n", encoding="utf-8")
        script.chmod(0o755)

    with running(tmp_path, prepare=program) as explorer:
        in_documents(explorer)
        actions = explorer.shell.session.runtime_dir / "drag-actions"
        app = from_another_app(explorer, actions, outside / "report.txt")
        try:
            assert explorer.wait(lambda: swayed(explorer))
            wait_title(explorer, "Documents")
            left, top = origin(explorer, drag_source.TITLE)
            explorer.shell.drag(
                (left + 100, top + 100), centre(explorer, name_box(explorer, "tool.sh")), steps=16,
                before_release=lambda: other_app_told(explorer, actions, "move", "dnd-outside"),  # the same disk
            )  # fmt: skip
            asked = explorer.wait(lambda: "Conflicting file name" in explorer.titles() or marker.exists())
            assert not marker.exists(), "the program did not run"
            assert asked, "the clash is asked about"
            shoot(explorer, "dnd-outside-clash")
            assert (explorer.home / "Documents" / "report.txt").read_text() == "quarterly report\n", "not overwritten"
            assert not marker.exists(), "the program did not run"
        finally:
            app.kill()
            app.wait()
