# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The dock's orb draws no frame while it cannot be seen, and moves on at once when it can again.

Owner, 2026-11-24: "stop when not seen": its screen off (DPMS), the session locked, a fullscreen window over the
resting dock.

These states are the compositor's, so the scenarios run on the real Hyprland nested in the headless Sway
(``tests/ui/hyprland_nest.py``, ``tests/ui/orb_states.py``). The frames are the orb's own count (``stats``); the
screen is ``grim``'s. Nothing here is a timing: each wait is a ceiling against a hang, and "no frame" is counted over
seconds in which a moving orb draws dozens.
"""

import time
from pathlib import Path

import pytest

from tests.ui.hyprland_nest import SCALE
from tests.ui.orb_states import DOCK, SOLID, docked_on, dpms, frames, fullscreen, layers, locked, orb, powered
from tests.ui.shell_driver import Shell, running, wait_for

pytestmark = [pytest.mark.ui, pytest.mark.gpu, pytest.mark.usefixtures("native_built")]

CONFIG = (
    '[search]\nweb_suggestions = false\nbrowser_history = false\n[wallpaper]\nmode = "colour"\ncolour = "#808080"\n'
)
STILL_S = 2.0  # a moving orb draws about 40 frames in this time
UNDER_WAY = 1  # a frame under way as the state changed
MOVING_S = 1.0
PIXEL_STEP = 7  # every seventh device pixel of the dock's box is looked at
OTHER = "NEST-2"  # a second output of the nested Hyprland


def drawn_in(shell: Shell, seconds: float) -> int:
    """The frames the orb draws in ``seconds``."""
    before = frames(shell)
    time.sleep(seconds)
    return frames(shell) - before


def stops(shell: Shell, why: str) -> None:
    """The orb cannot be seen: it says so, and draws no frame for STILL_S.

    A frame asked of the compositor before may still come (GTK draws it when the compositor calls for it, after the
    state changed): that one, at most, and nothing after it.
    """
    assert wait_for(lambda: orb(shell)["seen"] is False), f"{why}: the orb still counts as seen"
    assert drawn_in(shell, STILL_S) <= UNDER_WAY, f"{why}: the orb drew frames no one could see"
    assert drawn_in(shell, STILL_S) == 0, f"{why}: the orb drew frames no one could see"


def moves(shell: Shell, why: str) -> None:
    """The orb can be seen: it says so, and draws."""
    assert wait_for(lambda: orb(shell)["seen"] is True), f"{why}: the orb does not count as seen again"
    assert drawn_in(shell, MOVING_S) > 0, f"{why}: the orb does not move again"


def test_the_orb_draws_nothing_while_its_screen_is_off_locked_or_under_a_fullscreen_window(tmp_path: Path) -> None:
    with running(tmp_path, CONFIG, hyprland="") as shell:
        assert wait_for(lambda: frames(shell) > 0)
        moves(shell, "at rest")

        dpms(shell, "disable")
        stops(shell, "the screen off")
        dpms(shell, "enable")
        moves(shell, "the screen on again")

        with locked(shell, tmp_path):
            stops(shell, "the session locked")
        moves(shell, "unlocked")

        with fullscreen(shell):
            stops(shell, "a fullscreen window over the dock")
            # and it is indeed hidden: where the resting dock is, the screen is the window's colour alone
            [(_, _, x, y, width, height)] = [layer for layer in layers(shell) if layer[1] == DOCK]
            screen = shell.screen()
            box = {screen.at(px, py) for py in range(y * SCALE, (y + height) * SCALE, PIXEL_STEP)
                   for px in range(x * SCALE, (x + width) * SCALE, PIXEL_STEP)}  # fmt: skip
            assert box == {SOLID}, "the fullscreen window does not cover the dock"
            shell.neodesk("dock", "toggle")  # the open dock is over the fullscreen window: there it is seen
            moves(shell, "the dock opened over the fullscreen window")
            shell.neodesk("dock", "toggle")
            stops(shell, "the dock resting under the fullscreen window again")
        moves(shell, "the fullscreen window gone")


def test_only_the_docks_own_screen_going_off_stops_the_orb(tmp_path: Path) -> None:
    """With two outputs, the other one's screen off leaves the orb moving; its own stops it."""
    with running(tmp_path, CONFIG, hyprland="") as shell:
        assert shell.hyprctl("output", "create", "headless", OTHER).strip() == "ok"
        assert wait_for(lambda: len(powered(shell)) == 2)  # two outputs
        assert wait_for(lambda: frames(shell) > 0)
        assert wait_for(lambda: len(docked_on(shell)) == 1), layers(shell)
        [docked] = docked_on(shell)
        [other] = [name for name in powered(shell) if name != docked]
        dpms(shell, "disable", other)
        moves(shell, f"{other} off, the dock's {docked} on")
        dpms(shell, "enable", other)
        dpms(shell, "disable", docked)
        stops(shell, f"the dock's {docked} off")
        dpms(shell, "enable", docked)
        moves(shell, f"the dock's {docked} on again")
