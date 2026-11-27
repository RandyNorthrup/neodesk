"""File Explorer's sidebar and Home as Files has them (round 5A).

The empty sidebar's picture (MainPage.xaml's SidebarContent).

Each scenario runs in the headless test compositor with a private home (tests/ui/explorer_driver.py).
"""

from pathlib import Path

import pytest

from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer_views import config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SECTIONS_HIDDEN = "You can add sections to the sidebar by right-clicking and selecting the sections you want to add"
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
