# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A theme reaches every surface of the desktop process, native and handed over (surfaces_theme re-expressed).

A theme request and a theme written into the config file (as Settings saves it) recolour the native surfaces (the
dock's glass, the orb) and the ones the Python helper still draws (the key OSD card): AC-THEME-2.
"""

from pathlib import Path

import pytest

from tests.ui.shell_driver import Screen, Shell, running, wait_for
from tests.ui.test_shell_dock import PINS, QUIET, REDUCED, config, on_screen

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

OSD_CARD_MARGIN = 28
OSD_CARD_WIDTH = 220
OSD_GLASS = (1280 - OSD_CARD_MARGIN - OSD_CARD_WIDTH // 2, OSD_CARD_MARGIN + 6)  # a pixel of the volume card's glass


def colours(shell: Shell) -> tuple[tuple[int, int, int], tuple[int, int, int], tuple[int, int, int]]:
    """A pixel of an open dock tile's glass, of the still orb, and of the OSD card's glass."""
    shell.request("dock", action="toggle")
    assert wait_for(lambda: on_screen(shell, "All applications") is not None)
    tile = on_screen(shell, "All applications")
    orb = on_screen(shell, "NeoDesk dock")
    assert tile is not None
    assert orb is not None
    shell.request("osd", action="show-volume")
    shot: Screen | None = None

    def card_drawn() -> bool:
        nonlocal shot
        shot = shell.screen()
        return shot.at(*OSD_GLASS) != shot.at(1279, 0)

    assert wait_for(card_drawn), "the key OSD card shows"
    assert shot is not None
    found = (
        shot.at(round(tile[0]) - 20, round(tile[1]) - 20),
        shot.at(round(orb[0]), round(orb[1])),
        shot.at(*OSD_GLASS),
    )
    shell.request("dock", action="toggle")
    return found


def test_a_theme_reaches_every_surface_by_request_or_from_the_file(tmp_path: Path) -> None:
    with running(tmp_path, config(PINS, QUIET, REDUCED, "[appearance]\nthemed_surfaces = []\n")) as shell:
        slate = colours(shell)
        assert shell.request("theme", theme="rose-gold") == {"theme": "rose-gold"}
        rose = colours(shell)
        assert all(a != b for a, b in zip(slate, rose, strict=True)), f"every surface changed: {slate} {rose}"
        shell.configure(config(PINS, QUIET, REDUCED, '[appearance]\ntheme = "sand"\nthemed_surfaces = []\n'))
        assert wait_for(lambda: all(a != b for a, b in zip(colours(shell), rose, strict=True)), timeout=15), (
            "a theme written into the file reaches every surface too"
        )
