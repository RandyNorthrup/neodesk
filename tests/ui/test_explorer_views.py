# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's layouts as Files has them: clicks that open and rename, sizes, the Layout and Sort menus (round 5A).

One or two clicks to open (VIEW-19, `SingleClickOpenMode`), rename by a slow second click (VIEW-18,
`CheckRenameDoubleClick`), the delete confirmation policy (OPS-04).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py), driven by the
test pointer and keyboard; where an item is on screen comes from the window's own widget boxes.
"""

import os
import shutil
import time
from functools import partial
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


@pytest.mark.parametrize("mode", ["touch", "always"])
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


@pytest.mark.parametrize("policy", ["never", "permanent-only"])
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
        if policy == "permanent-only":
            assert explorer.wait(lambda: asking(explorer)), "asked before deleting for good"
            explorer.key("Return")
        assert explorer.wait(lambda: not (documents / "report.txt").exists())
        assert "report.txt" not in gio(explorer, "trash", "--list"), "deleted for good, not recycled"


def row_size(explorer: Explorer) -> tuple[float, int]:
    """The Details rows' height and their icons' size."""
    screen = Screen(explorer)
    cell = screen.one("explorer-name-cell")
    icon = screen.node(cell, "image")
    return cell.h, int(icon.data["icon_px"])


def sized(explorer: Explorer, expected: tuple[float, int]) -> bool:
    return row_size(explorer) == expected


def tile_size(explorer: Explorer) -> tuple[float, int]:
    """The Grid tiles' width and their pictures' icon size."""
    screen = Screen(explorer)
    return screen.one("explorer-grid-tile").w, int(screen.one("explorer-grid-picture").data["icon_px"])


def layout_shown(explorer: Explorer) -> str:
    """Which layout shows the items."""
    classes = {c for b in explorer.boxes() for c in b["classes"]}
    return "grid" if "explorer-grid" in classes else "details" if "explorer-details" in classes else ""


def written(explorer: Explorer) -> str:
    return (explorer.home / ".config" / "neodesk" / "config.toml").read_text(encoding="utf-8")


def test_ctrl_plus_minus_and_the_wheel_resize_through_files_sizes(tmp_path: Path) -> None:
    """VIEW-02, VIEW-05, VIEW-08/KEY-25: Ctrl+plus, Ctrl+minus and Ctrl with the wheel step through Files' sizes.

    Details: icons 16/16/20/24/32 on rows 28/36/40/44/48; past the largest, Grid at its smallest (`LayoutCycler`);
    Grid tiles 80 to 300 wide. Every size is remembered (`[explorer] details_view_size`, `grid_view_size`).
    """
    with running(tmp_path, prepare=config("")) as explorer:
        in_documents(explorer)
        assert explorer.wait(lambda: row_size(explorer) == (36, 16)), row_size(explorer)  # Files' default, Small
        explorer.key("-", "ctrl")
        assert explorer.wait(lambda: row_size(explorer) == (28, 16)), row_size(explorer)  # Compact
        for expected in ((36, 16), (40, 20), (44, 24), (48, 32)):
            explorer.key("=", "ctrl")
            assert explorer.wait(partial(sized, explorer, expected)), (expected, row_size(explorer))
        assert explorer.wait(lambda: 'details_view_size = "extra-large"' in written(explorer)), written(explorer)
        explorer.key("=", "ctrl")  # past the largest: the next layout, at its smallest
        assert explorer.wait(lambda: layout_shown(explorer) == "grid"), "Grid shown"
        assert explorer.wait(lambda: tile_size(explorer) == (80, 56)), tile_size(explorer)
        box = name_box(explorer, "notes.md")
        left, top = origin(explorer, box.data["window"])
        explorer.shell.pointer(left + box.x, top + box.y)
        explorer.shell.scroll(-1, held="ctrl")  # the wheel turned up: larger
        assert explorer.wait(lambda: tile_size(explorer) == (100, 76)), tile_size(explorer)
        assert explorer.wait(lambda: 'grid_view_size = "medium"' in written(explorer)), written(explorer)
        explorer.shell.scroll(1, held="ctrl")
        explorer.shell.scroll(1, held="ctrl")  # past the smallest: the layout before, at its largest
        assert explorer.wait(lambda: layout_shown(explorer) == "details"), "Details shown"
        assert explorer.wait(lambda: row_size(explorer) == (48, 32)), row_size(explorer)


def test_a_grid_size_from_the_config_is_shown(tmp_path: Path) -> None:
    """VIEW-05: Files' twelve Grid sizes; "nine" is 240 wide, its icon 256 made to fit the picture's place (216)."""
    with running(tmp_path, prepare=config('[explorer]\ngrid_view_size = "nine"\n')) as explorer:
        in_documents(explorer)
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: tile_size(explorer) == (240, 216)), tile_size(explorer)


def chosen_in_menu(explorer: Explorer) -> dict[str, bool]:
    """The open menus' items that show whether they are chosen (`RadioMenuFlyoutItem`, `ToggleMenuFlyoutItem`)."""
    roles = {"radio menu item", "check menu item"}
    return {str(n["name"]): bool(n["checked"]) for n in explorer.shell.tree() if n["showing"] and n["role"] in roles}


def flyout(explorer: Explorer) -> dict[str, object]:
    """The Layout flyout's layout buttons (pressed or not) and its size slider's value."""
    nodes = [n for n in explorer.shell.tree() if n["showing"]]
    found: dict[str, object] = {str(n["name"]): bool(n["checked"]) for n in nodes if n["role"] == "toggle button"}
    slider = next((n for n in nodes if n["role"] == "slider" and n["name"] == "Size"), None)
    if slider is not None:
        found["slider"] = slider.get("value")
    return found


def focused(explorer: Explorer) -> str:
    return next((str(n["name"]) for n in explorer.shell.tree() if n["focused"]), "")


def test_the_sort_menu_and_the_layout_flyout_show_what_is_chosen(tmp_path: Path) -> None:
    """TB-04: Files' Sort menu, "Sort by" and its direction as RadioMenuFlyoutItems with the chosen one's bullet.

    TB-06: the Layout flyout, its layouts as toggle buttons (the shown one pressed) over the shown layout's size slider,
    which sets the size.
    """
    with running(tmp_path) as explorer:
        in_documents(explorer)
        assert explorer.act("Sort")
        assert explorer.wait(lambda: explorer.has("Sort by", "menu item"))
        assert explorer.act("Sort by", "menu item")
        assert explorer.wait(lambda: chosen_in_menu(explorer).get("Size") is False), chosen_in_menu(explorer)
        menu = chosen_in_menu(explorer)
        assert menu["Name"], menu
        assert menu["Ascending"], menu
        assert not menu["Descending"], menu
        assert menu["Sort folders first"], menu
        assert explorer.act("Size", "radio menu item")
        assert explorer.wait(lambda: not chosen_in_menu(explorer)), chosen_in_menu(explorer)
        assert explorer.act("Sort")
        assert explorer.wait(lambda: explorer.has("Sort by", "menu item"))
        assert explorer.act("Sort by", "menu item")
        assert explorer.wait(lambda: chosen_in_menu(explorer).get("Size") is True), chosen_in_menu(explorer)
        assert not chosen_in_menu(explorer)["Name"]
        explorer.key("Escape")
        explorer.key("Escape")
        assert explorer.wait(lambda: not chosen_in_menu(explorer))
        # the Layout flyout
        assert explorer.act("Layout")
        assert explorer.wait(lambda: flyout(explorer).get("Details") is True), flyout(explorer)
        assert flyout(explorer)["Grid"] is False
        assert flyout(explorer)["slider"] == 1, "Details at Small"
        assert explorer.act("Grid", "toggle button")
        assert explorer.wait(lambda: layout_shown(explorer) == "grid"), "Grid shown"
        assert explorer.wait(lambda: "Details" not in flyout(explorer)), "the flyout closed"
        assert explorer.act("Layout")
        assert explorer.wait(lambda: flyout(explorer).get("Grid") is True), flyout(explorer)
        assert flyout(explorer)["slider"] == 7, "Grid at Large"
        for _ in range(3):  # the keyboard goes from the shown layout's button to the slider
            if focused(explorer) == "Size":
                break
            explorer.key("Tab")
        assert explorer.wait(lambda: focused(explorer) == "Size"), focused(explorer)
        explorer.key("Right")
        assert explorer.wait(lambda: tile_size(explorer) == (240, 216)), tile_size(explorer)


def list_icon(explorer: Explorer, name: str) -> list[str]:
    """The names of the icon the list shows for the item ``name`` (the first the theme has is drawn)."""
    screen = Screen(explorer)
    for cell in screen.many("explorer-name-cell"):
        if any(b.data["text"] == name for b in screen.below(cell)):
            picture = screen.node(cell, "image").data
            if picture.get("icon_file"):  # the theme's largest drawing of it (`icons::largest`): its name
                return [Path(str(picture["icon_file"])).stem]
            return list(picture["icon_names"] or [])
    return []


def test_the_users_own_folders_have_their_own_icons_in_the_list(tmp_path: Path) -> None:
    """Windows gives Files Downloads' and Documents' own icons in the list too; a home without user-dirs.dirs."""
    files = {"Downloads/setup.txt": "", "Documents/report.txt": "", "Projects/plan.txt": ""}
    with running(tmp_path, files=files) as explorer:
        assert not (explorer.home / ".config" / "user-dirs.dirs").exists()
        explorer.go(explorer.home)
        assert explorer.wait(lambda: row(explorer, "Downloads") is not None)
        assert explorer.wait(lambda: list_icon(explorer, "Downloads")[:1] == ["folder-download"]), list_icon(
            explorer, "Downloads"
        )
        assert list_icon(explorer, "Documents")[:1] == ["folder-documents"], list_icon(explorer, "Documents")
        assert list_icon(explorer, "Projects")[:1] != ["folder-download"]
        assert list_icon(explorer, "Projects")[:1] in (["folder"], ["inode-directory"]), "a plain folder's"


def shown_in(explorer: Explorer, folder: Path, title: str) -> str:
    explorer.go(folder)
    wait_title(explorer, title)
    assert explorer.wait(lambda: layout_shown(explorer) != ""), "items shown"
    time.sleep(SETTLES_S)
    return layout_shown(explorer)


def test_each_folder_keeps_its_own_layout(tmp_path: Path) -> None:
    """VIEW-09 (`LayoutPreferencesManager`): a folder keeps the layout chosen in it, after a restart and a move."""
    with running(tmp_path) as explorer:
        documents, music = explorer.home / "Documents", explorer.home / "Music"
        assert shown_in(explorer, documents, "Documents") == "details"
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: layout_shown(explorer) == "grid")
        assert shown_in(explorer, music, "Music") == "details", "another folder has its own (the default)"
        assert shown_in(explorer, documents, "Documents") == "grid", "Documents kept Grid"
    # the next start's session has a home of its own: the folders moved there are found by their device and inode
    again = tmp_path / "again"
    again.mkdir()
    shutil.move(tmp_path / "home", again / "home")
    with running(again) as explorer:
        assert shown_in(explorer, explorer.home / "Documents", "Documents") == "grid", "kept after a restart"
        assert shown_in(explorer, explorer.home / "Music", "Music") == "details"


def test_one_layout_for_every_folder_when_synced(tmp_path: Path) -> None:
    """VIEW-09, SET-LAY-01 (`SyncFolderPreferencesAcrossDirectories`): a layout chosen anywhere is every folder's."""
    with running(tmp_path, prepare=config("[explorer]\nsync_folder_preferences = true\n")) as explorer:
        assert shown_in(explorer, explorer.home / "Documents", "Documents") == "details"
        explorer.key("4", "ctrl-shift")
        assert explorer.wait(lambda: layout_shown(explorer) == "grid")
        assert shown_in(explorer, explorer.home / "Music", "Music") == "grid", "every folder's"
        assert explorer.wait(lambda: 'default_layout = "grid"' in written(explorer)), written(explorer)


def arrows(explorer: Explorer) -> list[str]:
    """The items shown with the shortcut arrow, and the arrows' sizes."""
    screen = Screen(explorer)
    found = []
    for holder in ("explorer-name-cell", "explorer-grid-tile"):
        for cell in screen.many(holder):
            below = screen.below(cell)
            arrow = [b for b in below if "explorer-shortcut-arrow" in b.data["classes"]]
            name = next((b.data["text"] for b in below if b.data["text"]), "")
            if arrow:
                found.append(f"{name} {arrow[0].data['icon_px']}")
    return sorted(found)


def shortcuts(home: Path) -> None:
    (home / "Documents" / "notes link").symlink_to(home / "Documents" / "notes.md")
    (home / "Documents" / "Editor.desktop").write_text("[Desktop Entry]\nType=Application\nName=Editor\nExec=true\n")


@pytest.mark.parametrize(("layout", "size"), [("1", 10), ("4", 16)])
def test_shortcuts_have_the_arrow(tmp_path: Path, layout: str, size: int) -> None:
    """VIEW-25: a link and a launcher (Windows' shortcuts) have Files' arrow on their icon; other items do not."""
    with running(tmp_path, prepare=shortcuts) as explorer:
        in_documents(explorer)
        explorer.key(layout, "ctrl-shift")
        expected = [f"Editor.desktop {size}", f"notes link {size}"]
        assert explorer.wait(lambda: arrows(explorer) == expected), arrows(explorer)


def switches(explorer: Explorer) -> dict[str, bool]:
    """The showing switches, on or off."""
    nodes = explorer.shell.tree()
    return {
        str(n["name"]): bool(n["checked"]) for n in nodes if n["showing"] and n["role"] in {"switch", "toggle button"}
    }


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_the_layout_flyout_switches_file_extensions(tmp_path: Path, theme: str) -> None:
    """TB-06 (`ToggleShowFileExtensionsAction` in `LayoutFlyout`): "File extensions" is the flyout's second switch.

    It is Settings' "Show extensions for known file types"; dot files are Settings' only (the owner, 2026-11-29).
    """
    with running(tmp_path, prepare=config(f'[explorer]\ntheme = "{theme}"\n')) as explorer:
        in_documents(explorer)
        assert explorer.act("Layout")
        assert explorer.wait(lambda: switches(explorer).get("File extensions") is True), switches(explorer)
        if shots := os.environ.get("NEODESK_SHOTS"):
            explorer.shell.save_screen(Path(shots) / f"layout-flyout-extensions-{theme}.png")
        assert "Show dot files" not in switches(explorer)
        assert "Hidden items" in switches(explorer)
        assert explorer.act("File extensions", "switch") or explorer.act("File extensions", "toggle button")
        assert explorer.wait(lambda: row(explorer, "report") is not None and row(explorer, "report.txt") is None)
        config_file = explorer.home / ".config" / "neodesk" / "config.toml"
        assert "show_file_extensions = false" in config_file.read_text(encoding="utf-8")
        assert explorer.wait(lambda: switches(explorer).get("File extensions") is False), switches(explorer)
        explorer.shell.configure(f'[explorer]\ntheme = "{theme}"\nshow_file_extensions = true\n')  # Settings saves it
        assert explorer.wait(lambda: switches(explorer).get("File extensions") is True), (
            "the switch follows the setting"
        )
        assert explorer.wait(lambda: row(explorer, "report.txt") is not None)
