# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's sidebar and Home as Files has them (round 5A).

The empty sidebar's picture (MainPage.xaml's SidebarContent); Home's widgets folded and chosen (HOME-01).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py).
"""

from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer_look import Box, Screen, origin, press
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SECTIONS_HIDDEN = "You can add sections to the sidebar by right-clicking and selecting the sections you want to add"
EMPTY_HOME = (800, 650)  # in the window: below Home's widgets
SECTIONS = ("Pinned", "Favorites", "Drives")  # the built ones, in the sidebar's order
SIDEBAR_SPACE = (120, 600)  # in the window: the sidebar below its items
NO_SECTIONS = "[explorer]\nshow_pinned_section = false\nshow_favorites_section = false\nshow_drives_section = false\n"


def empty_picture(explorer: Explorer) -> tuple[str, int] | None:
    """The empty sidebar's picture shown: its icon and size."""
    for box in explorer.boxes():
        if "explorer-sidebar-empty" in box["classes"]:
            pictures = [b for b in explorer.boxes() if b["icon_name"] and "emptysidebar" in b["icon_name"]]
            return (str(pictures[0]["icon_name"]), int(pictures[0]["icon_px"])) if pictures else ("", 0)
    return None


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_a_sidebar_without_sections_shows_files_picture(tmp_path: Path, theme: str) -> None:
    """`AreSectionsHidden`: Files' EmptySidebar picture (48 high in a sidebar up to 280 wide) and its message."""
    with running(tmp_path, prepare=config(f'{NO_SECTIONS}theme = "{theme}"\n')) as explorer:
        assert explorer.wait(lambda: explorer.has(SECTIONS_HIDDEN)), "the message"
        assert explorer.wait(lambda: empty_picture(explorer) == (f"explorer-emptysidebar-48-{theme}", 48)), (
            empty_picture(explorer)
        )
    with running(tmp_path / "shown") as explorer:
        assert explorer.wait(lambda: explorer.has("Drives")), "the sections"
        assert empty_picture(explorer) is None
        assert not explorer.has(SECTIONS_HIDDEN)


def section_toggles(explorer: Explorer) -> dict[str, bool]:
    """The open menu's check items: name and whether each is ticked."""
    return {str(n["name"]): bool(n["checked"]) for n in explorer.shell.tree() if n["role"] == "check menu item"}


def right_click_box(explorer: Explorer, cls: str) -> None:
    """Right-click the middle of the shown box with the CSS class ``cls``."""
    box = next(b for b in Screen(explorer).many(cls) if b.w > 0)
    left, top = origin(explorer, box.data["window"])
    explorer.shell.click(left + box.x + box.w / 2, top + box.y + box.h / 2, "right")


def test_the_sidebars_menu_shows_and_hides_its_sections(tmp_path: Path) -> None:
    """SB-12: `SidebarContextMenu` (MainPage.xaml 58-69), opened on the sidebar's space, a toggle per section.

    The empty sidebar's message sends the user there ("by right-clicking and selecting the sections you want to add").
    """
    config_file = Path(".config") / "neodesk" / "config.toml"
    with running(tmp_path, prepare=config(NO_SECTIONS)) as explorer:
        assert explorer.wait(lambda: explorer.has(SECTIONS_HIDDEN)), "the empty sidebar"
        right_click_box(explorer, "explorer-sidebar-empty")
        assert explorer.wait(lambda: len(section_toggles(explorer)) == len(SECTIONS)), section_toggles(explorer)
        assert section_toggles(explorer) == dict.fromkeys(SECTIONS, False), section_toggles(explorer)
        assert explorer.act("Drives", "check menu item")
        assert explorer.wait(lambda: explorer.has("Local Disk (C:)")), "the Drives section is back"
        assert not explorer.has(SECTIONS_HIDDEN)
        saved = (explorer.home / config_file).read_text(encoding="utf-8")
        assert "show_drives_section = true" in saved, saved
        # below the items, the same menu, Drives now ticked; unticking it hides the section again
        explorer.shell.click(*origin_plus(explorer, SIDEBAR_SPACE), "right")
        assert explorer.wait(lambda: section_toggles(explorer).get("Drives") is True), section_toggles(explorer)
        assert explorer.act("Drives", "check menu item")
        assert explorer.wait(lambda: explorer.has(SECTIONS_HIDDEN)), "every section hidden again"


def origin_plus(explorer: Explorer, at: tuple[int, int]) -> tuple[float, float]:
    """``at`` within the File Explorer window, on the screen."""
    title = next(b["window"] for b in explorer.boxes() if b["window"])
    left, top = origin(explorer, title)
    return (left + at[0], top + at[1])


def drive_cards(explorer: Explorer) -> bool:
    return any("explorer-drive-card" in b["classes"] for b in explorer.boxes())


def home_header(explorer: Explorer, name: str) -> Box:
    screen = Screen(explorer)
    return next(b for b in screen.many("explorer-home-header") if b.data["text"] == name)


def test_homes_widgets_fold_and_are_chosen_from_its_menu(tmp_path: Path) -> None:
    """HOME-01: a widget folded stays folded (`DrivesWidgetExpanded`); Home's menu shows or hides each widget."""
    with running(tmp_path, prepare=config("")) as explorer:
        assert explorer.wait(lambda: drive_cards(explorer)), "Drives open"
        press(explorer, home_header(explorer, "Drives"))
        assert explorer.wait(lambda: not drive_cards(explorer)), "folded"
        config_file = explorer.home / ".config" / "neodesk" / "config.toml"
        assert explorer.wait(lambda: "drives_widget_expanded = false" in config_file.read_text(encoding="utf-8"))
        kept = config_file.read_text(encoding="utf-8")
        # Home's menu: Widgets, each a toggle
        left, top = origin(explorer, "Home - File Explorer")
        explorer.shell.click(left + EMPTY_HOME[0], top + EMPTY_HOME[1], "right")
        assert explorer.wait(lambda: explorer.has("Widgets", "menu item"))
        assert explorer.act("Widgets", "menu item")
        assert explorer.wait(lambda: explorer.has("Quick access", "check menu item"))
        shown = {str(n["name"]): n["checked"] for n in explorer.shell.tree() if n["role"] == "check menu item"}
        assert shown == {"Quick access": True, "Drives": True, "Favorites": True}, shown
        assert explorer.act("Quick access", "check menu item")
        assert explorer.wait(lambda: not explorer.has("Quick access", "label")), "Quick access hidden"
        assert "show_quick_access_widget = false" in config_file.read_text(encoding="utf-8")
    with running(tmp_path / "again", prepare=config(kept)) as explorer:
        assert explorer.wait(lambda: explorer.has("Drives", "label"))
        assert not drive_cards(explorer), "still folded after a restart"
