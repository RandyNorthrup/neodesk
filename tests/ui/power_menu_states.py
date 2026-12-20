# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The states the power menu is photographed in: fuzzel for the goldens, NeoDesk for the comparison.

Each is a name, the output scale, the text typed after opening and the keys pressed after that.
"""

from pathlib import Path

GOLDEN = Path(__file__).parents[1] / "golden" / "power_menu"
STATES: tuple[tuple[str, int, str, tuple[str, ...]], ...] = (
    ("1x", 1, "", ()),
    ("1x-lo", 1, "lo", ()),
    ("1x-down-up-down", 1, "", ("Down", "Down", "Up", "Down", "Down", "Down")),
    # Down three times, a search with no match, then BackSpace: fuzzel's selection wraps and lands on Cancel.
    ("1x-wrapped-selection", 1, "", ("Down", "Down", "Down", "x", "BackSpace")),
    ("1x-long-search", 1, "restartrestartlock", ()),  # longer than the row: the start scrolls out of view
    ("1x-cursor-home", 1, "do", ("Home",)),
    ("2x", 2, "", ()),
    ("2x-s", 2, "s", ()),
    ("2x-down-down", 2, "", ("Down", "Down")),
)
