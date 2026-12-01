"""THEME-08: File Explorer's menus open as Files' ``MenuFlyout``s do, WinUI's timings, reduced motion honoured.

WinUI (microsoft-ui-xaml 1b5b1a0, the release Files 802ee68 builds on) gives a ``MenuFlyout`` whose
``AreOpenCloseAnimationsEnabled`` is left on a ``MenuPopupThemeTransition`` with ``ClosedRatio`` 0.5
(``MenuFlyout_Partial.cpp`` 234-263) and a submenu one with 0.67, whatever its menu says
(``MenuFlyoutSubItem_Partial.cpp`` 726-751): the presenter comes from that much of its height above its place (below
it when it opens upward) to its place in 250 ms on the cubic Bézier (0, 0, 0, 1) (``LayoutTransition_partial.cpp``
441-473, ``MenuPopupThemeTransition_Partial.h``). A menu's popup is windowed, so its window clips it and its unload
fade is cancelled: it closes at once (``FlyoutBase_partial.cpp`` 972, ``Popup.cpp`` 748-755, 1797-1821).
Files turns the opening off for ``FastContextFlyout`` (the menus of items, Home's cards and the sidebar) and the Back
and Forward history. With the system's animations off nothing moves (``LayoutTransition.cpp`` 228-235): here NeoDesk's
reduced motion (``gtk-enable-animations``).

Files has no page or tab transitions to recreate: its Frames have no ``ContentTransitions`` (WinUI's ``Frame`` style
sets none), every navigation of a tab's shell passes ``SuppressNavigationTransitionInfo``, the tab's
``ContentPresenter`` has none, and the layouts' lists set ``ItemContainerTransitions`` to none; so a page appears at
once, as here.
"""

from __future__ import annotations

import os
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from tests import idle
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_settings import CONFIG, configure

if TYPE_CHECKING:
    from collections.abc import Callable

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("explorer_built")]
__all__ = ["explorer_built"]

SHOTS = os.environ.get("NEODESK_SHOTS", "")
MENU_RATIO = 0.5  # MenuFlyout::PreparePopupTheme's closedRatioConstant
SUBMENU_RATIO = 0.67  # MenuFlyoutSubItem::OnPresenterSizeChanged's
OPEN_S = 0.25  # MenuPopupThemeTransition::s_OpenDuration
PIXEL = 1.0  # a menu's height and offset are whole pixels; the offset is the height times the ratio
SAMPLE_S = 0.005
WATCH_S = 1.0
FRAME_SLACK_S = 0.1  # a frame or two of the compositor and the socket's answer
READ_S = 0.5  # File Explorer reads the settings file as it changes
BLANK = (700, 640)  # below the rows of the Documents folder in a full-screen window: the folder's background


def menus(explorer: Explorer) -> list[dict[str, Any]]:
    """The open menus' openings (``boxes.rs``): where each started (None: at once), where it is, how high it is."""
    answer = explorer.request("menus")
    assert isinstance(answer, list)
    return [m for m in answer if isinstance(m, dict)]


def settled(explorer: Explorer, count: int) -> list[dict[str, Any]]:
    """The ``count`` open menus, once each is drawn and at its place."""
    found: list[dict[str, Any]] = []

    def ready() -> bool:
        found[:] = menus(explorer)
        return len(found) == count and all(m["height"] > 0 and not m["opening"] and m["now"] == 0 for m in found)

    assert explorer.wait(ready), found
    return found


def closed(explorer: Explorer) -> None:
    """Escape until no menu is open."""
    for _ in range(3):
        if not menus(explorer):
            return
        explorer.key("Escape")
        explorer.wait(lambda: not menus(explorer))
    assert not menus(explorer)


def palette_of(theme: str) -> Callable[[Path], None]:
    """A home whose File Explorer shows the palette ``theme``."""

    def chosen(home: Path) -> None:
        (home / CONFIG).parent.mkdir(parents=True, exist_ok=True)
        (home / CONFIG).write_text(f'[explorer]\ntheme = "{theme}"\n', encoding="utf-8")

    return chosen


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_files_menus_come_down_and_its_context_menus_open_at_once(tmp_path: Path, theme: str) -> None:
    """Which menu opens how: MenuFlyouts from half their height, FastContextFlyout at once, submenus from two thirds."""
    with running(tmp_path, prepare=palette_of(theme)) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        # the command bar's New (Toolbar.xaml.cs's group MenuFlyout): from half its height above, opening down
        assert explorer.act("New")
        (menu,) = settled(explorer, 1)
        assert menu["from"] is not None, "a MenuFlyout comes down"
        assert abs(menu["from"] + MENU_RATIO * menu["height"]) <= PIXEL, menu
        closed(explorer)
        # the folder's own menu (FastContextFlyout, AreOpenCloseAnimationsEnabled off): at once
        explorer.shell.click(*BLANK, button="right")
        (menu,) = settled(explorer, 1)
        assert menu["from"] is None, f"FastContextFlyout opens at once: {menu}"
        # its submenu always comes, from two thirds of its height (MenuFlyoutSubItem)
        assert explorer.act("Layout", "menu item")
        outer, inner = settled(explorer, 2)
        assert outer["from"] is None, outer
        assert inner["from"] is not None, "a submenu comes down, whatever its menu does"
        assert abs(inner["from"] + SUBMENU_RATIO * inner["height"]) <= PIXEL, inner
        closed(explorer)
        # NeoDesk's reduced motion: nothing moves
        configure(explorer, f'[explorer]\ntheme = "{theme}"\n\n[appearance]\nanimations = "reduced"\n')
        time.sleep(READ_S)
        assert explorer.act("New")
        (menu,) = settled(explorer, 1)
        assert menu["from"] is None, f"with reduced motion a menu opens at once: {menu}"
        closed(explorer)


def test_a_menu_comes_down_in_a_quarter_second(tmp_path: Path) -> None:
    """Seen on its way, only ever toward its place, there within WinUI's 250 ms."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        idle.require_idle("a menu's 250 ms opening caught half way")
        assert explorer.act("New")
        asked = time.monotonic()
        samples: list[tuple[float, dict[str, Any]]] = []
        shot = False
        while time.monotonic() - asked < WATCH_S:
            found = menus(explorer)
            if found:
                samples.append((time.monotonic() - asked, found[0]))
                if found[0]["from"] is not None and found[0]["now"] < 0 and not shot and SHOTS:
                    explorer.shell.save_screen(Path(SHOTS) / "menu-opening-mid.png")
                    shot = True
                if found[0]["from"] is not None and found[0]["now"] == 0:
                    break
            time.sleep(SAMPLE_S)
        if SHOTS:
            explorer.shell.save_screen(Path(SHOTS) / "menu-opened.png")
        moving = [(at, m) for at, m in samples if m["from"] is not None and m["from"] < m["now"] < 0]
        assert moving, f"never seen on its way: {samples}"
        offsets = [m["now"] for _, m in samples if m["from"] is not None]
        assert offsets == sorted(offsets), f"it only moves toward its place: {offsets}"
        assert samples[-1][1]["now"] == 0, "and gets there"
        first_moving = moving[0][0]
        done = samples[-1][0]
        assert done - first_moving <= OPEN_S + FRAME_SLACK_S, f"{done - first_moving:.3f} s on its way"
