# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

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

The command bar's "See more" (``CommandBarOverflowPresenter``) comes out of the bar's edge by its whole height in 250 ms
on (0, 0, 0, 1): the ``CommandBar``'s visual transition from ``CompactClosed`` to ``CompactOpenDown`` moves the overflow
popup's ``OverflowContentTransform`` from ``NegativeOverflowContentHeight`` to 0 (``CommandBar_themeresources.xaml``
196-228; ``ControlNormalAnimationDuration`` and ``ControlFastOutSlowInKeySpline``, ``Common_themeresources_any.xaml``
602-603; the height, ``CommandBar_Partial.cpp`` 2277-2304, is the presenter's). Files' two windowed ``Flyout``s, the
Layout flyout and the status center (``ShouldConstrainToRootBounds="False"``), open with a ``PopupThemeTransition``
from 50 pixels above (``FlyoutBase::g_entranceThemeOffset``); its timings are not in WinUI's sources (uxtheme's
``Animations`` data) and are WinJS's ``showPopup``'s: the move in 367 ms on (0.1, 0.9, 0.2, 1), a fade in from 83 to
166 ms (winjs b9e0b33 ``Animations.js`` 1161-1181).

Files has no page or tab transitions to recreate: its Frames have no ``ContentTransitions`` (WinUI's ``Frame`` style
sets none), every navigation of a tab's shell passes ``SuppressNavigationTransitionInfo``, the tab's
``ContentPresenter`` has none, and the layouts' lists set ``ItemContainerTransitions`` to none; so a page appears at
once, as here.
"""

from __future__ import annotations

import os
import time
from functools import partial
from pathlib import Path
from typing import TYPE_CHECKING, Any

import pytest

from tests import idle
from tests.ui.explorer_driver import Explorer, explorer_built, running
from tests.ui.test_explorer import wait_title
from tests.ui.test_explorer_look import Screen, button_shown, origin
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
FLYOUT_OFFSET = 50  # FlyoutBase::g_entranceThemeOffset (FlyoutBase_partial.cpp 74)
OVERFLOW_RATIO = 1.0  # NegativeOverflowContentHeight: the overflow's whole height
FLYOUT_OPEN_S = 0.367  # WinJS showPopup's move (Animations.js 1173-1181)
FADE_FROM_S = 0.083  # … and its fade in's delay (1164-1172)
NARROW = (400, 800)  # a window too narrow for the command bar: some of it goes under "See more"
WIDE = (1280, 800)
STATUS_CENTER = "Status center"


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


def open_see_more(explorer: Explorer) -> None:
    """Click the command bar's "See more" (the window made narrow enough to need it)."""
    s = Screen(explorer)
    more = s.many("explorer-appbar-more")
    assert more, "no See more in the command bar"
    left, top = origin(explorer, more[0].data["window"])
    explorer.shell.click(left + more[0].x + more[0].w / 2, top + more[0].y + more[0].h / 2)


def see_more_shown(explorer: Explorer) -> bool:
    """Whether the command bar shows its "See more"."""
    return any("explorer-appbar-more" in b["classes"] and b["box"][2] > 0 for b in explorer.boxes())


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


@pytest.mark.parametrize("theme", ["dark", "light"])
def test_the_flyouts_and_see_more_come_their_own_ways(tmp_path: Path, theme: str) -> None:
    """The Layout flyout and the status center from 50 pixels above, "See more" from its whole height above."""
    with running(tmp_path, prepare=palette_of(theme)) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        for name in ("Layout", STATUS_CENTER):
            assert explorer.act(name)
            (flyout,) = settled(explorer, 1)
            assert flyout["from"] is not None, f"the {name} flyout comes down: {flyout}"
            assert abs(flyout["from"] + FLYOUT_OFFSET) <= PIXEL, f"from 50 pixels above, whatever its height: {flyout}"
            assert flyout["fade"] == 1, flyout
            closed(explorer)
        explorer.shell.resize_screen(*NARROW)
        assert explorer.wait(lambda: see_more_shown(explorer)), "the narrow window's command bar has no See more"
        open_see_more(explorer)
        (overflow,) = settled(explorer, 1)
        if SHOTS:
            explorer.shell.save_screen(Path(SHOTS) / f"see-more-opened-{theme}.png")
        assert overflow["from"] is not None, f"See more comes out of the bar: {overflow}"
        assert abs(overflow["from"] + OVERFLOW_RATIO * overflow["height"]) <= PIXEL, overflow
        closed(explorer)
        explorer.shell.resize_screen(*WIDE)
        # NeoDesk's reduced motion: nothing moves
        configure(explorer, f'[explorer]\ntheme = "{theme}"\n\n[appearance]\nanimations = "reduced"\n')
        time.sleep(READ_S)
        assert explorer.act("Layout")
        (flyout,) = settled(explorer, 1)
        assert flyout["from"] is None, f"with reduced motion a flyout opens at once: {flyout}"
        closed(explorer)


def open_by_class(explorer: Explorer, name: str) -> None:
    """Click the first shown button with the CSS class ``name``."""
    shown = [b for b in Screen(explorer).many(name) if b.w > 0]
    assert shown, f"no {name} shown"
    left, top = origin(explorer, shown[0].data["window"])
    explorer.shell.click(left + shown[0].x + shown[0].w / 2, top + shown[0].y + shown[0].h / 2)


def test_the_breadcrumbs_and_navigation_see_more_come_down_as_menus(tmp_path: Path) -> None:
    """Both are MenuFlyouts with their animation on (BreadcrumbBar.xaml 140-143, NavigationToolbar.xaml 150-176)."""
    deep = Path("Documents") / "one" / "two" / "three" / "four" / "five"
    with running(tmp_path, prepare=lambda home: (home / deep).mkdir(parents=True)) as explorer:
        explorer.shell.resize_screen(*NARROW)
        explorer.go(explorer.home / deep)
        wait_title(explorer, "five")
        for name in ("explorer-crumb-ellipsis", "explorer-nav-more"):
            assert explorer.wait(partial(button_shown, explorer, name)), name
            open_by_class(explorer, name)
            (menu,) = settled(explorer, 1)
            assert menu["from"] is not None, f"{name}'s menu comes down: {menu}"
            assert abs(menu["from"] + MENU_RATIO * menu["height"]) <= PIXEL, (name, menu)
            closed(explorer)
        explorer.shell.resize_screen(*WIDE)


def watch(explorer: Explorer, shot: str) -> list[tuple[float, dict[str, Any]]]:
    """The opening popover's state from now until it is in place, and a screenshot ``shot`` half way."""
    asked = time.monotonic()
    samples: list[tuple[float, dict[str, Any]]] = []
    taken = False
    while time.monotonic() - asked < WATCH_S:
        found = menus(explorer)
        if found:
            m = found[0]
            samples.append((time.monotonic() - asked, m))
            if m["from"] is not None and m["now"] < 0 and m["fade"] > 0 and not taken and SHOTS:
                explorer.shell.save_screen(Path(SHOTS) / shot)
                taken = True
            if m["from"] is not None and m["now"] == 0 and not m["opening"]:
                break
        time.sleep(SAMPLE_S)
    return samples


def test_a_flyout_fades_in_on_its_way_and_see_more_comes_out_in_a_quarter_second(tmp_path: Path) -> None:
    """Seen on their ways, only ever toward their places, there within their times; a flyout transparent at first."""
    with running(tmp_path) as explorer:
        explorer.go(explorer.home / "Documents")
        wait_title(explorer, "Documents")
        idle.require_idle("the flyouts' and See more's openings caught half way")
        for name, shot in (
            ("Layout", "layout-flyout-opening-mid.png"),
            (STATUS_CENTER, "status-center-opening-mid.png"),
        ):
            assert explorer.act(name)
            samples = watch(explorer, shot)
            moving = [(at, m) for at, m in samples if m["from"] is not None and m["from"] < m["now"] < 0]
            assert moving, f"the {name} flyout was never seen on its way: {samples}"
            offsets = [m["now"] for _, m in samples if m["from"] is not None]
            assert offsets == sorted(offsets), f"it only moves toward its place: {offsets}"
            fades = [m["fade"] for _, m in samples if m["from"] is not None]
            assert fades == sorted(fades), f"it only grows more opaque: {fades}"
            assert any(m["fade"] == 0 and m["now"] < 0 for _, m in moving), (
                f"on its way it is transparent until the fade begins ({FADE_FROM_S * 1000:g} ms): {samples}"
            )
            assert samples[-1][1]["now"] == 0, "and gets there"
            assert samples[-1][1]["fade"] == 1, "opaque"
            assert samples[-1][0] - moving[0][0] <= FLYOUT_OPEN_S + FRAME_SLACK_S, f"{samples[-1][0]:.3f} s"
            closed(explorer)
            if SHOTS:
                explorer.shell.save_screen(Path(SHOTS) / shot.replace("-mid", "-closed"))
        explorer.shell.resize_screen(*NARROW)
        assert explorer.wait(lambda: see_more_shown(explorer))
        idle.require_idle("See more's 250 ms opening caught half way")
        open_see_more(explorer)
        samples = watch(explorer, "see-more-opening-mid.png")
        moving = [(at, m) for at, m in samples if m["from"] is not None and m["from"] < m["now"] < 0]
        assert moving, f"See more was never seen on its way: {samples}"
        offsets = [m["now"] for _, m in samples if m["from"] is not None]
        assert offsets == sorted(offsets), f"it only moves toward its place: {offsets}"
        assert samples[-1][1]["now"] == 0, "and gets there"
        assert samples[-1][0] - moving[0][0] <= OPEN_S + FRAME_SLACK_S, f"{samples[-1][0]:.3f} s on its way"
        if SHOTS:
            explorer.shell.save_screen(Path(SHOTS) / "see-more-opened.png")
