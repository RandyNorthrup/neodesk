# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Print the accessibility tree of the process PID as JSON lines (run on the session bus that has the a11y bus).

Usage: python atspi_dump.py PID

Each line is one node: its role, name, depth, states, and its place in its window (``x``, ``y``, ``width``,
``height``; GTK on Wayland gives window coordinates); ``window`` counts the top-level windows in order.
"""

import json
import sys
import time
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib  # noqa: E402

FIND_TIMEOUT_S = 10.0
STATES = {
    "showing": Atspi.StateType.SHOWING,
    "visible": Atspi.StateType.VISIBLE,
    "sensitive": Atspi.StateType.SENSITIVE,
    "focused": Atspi.StateType.FOCUSED,
    "selected": Atspi.StateType.SELECTED,
    "checked": Atspi.StateType.CHECKED,
    "focusable": Atspi.StateType.FOCUSABLE,
}


def walk(node: Atspi.Accessible, depth: int, window: int) -> list[dict[str, object]]:
    found: list[dict[str, object]] = []
    try:
        states = node.get_state_set()
        try:
            box = node.get_extents(Atspi.CoordType.WINDOW)
            extents = {"x": box.x, "y": box.y, "width": box.width, "height": box.height}
        except GLib.Error:
            extents = {"x": -1, "y": -1, "width": -1, "height": -1}
        found.append(
            {
                "role": node.get_role_name(),
                "name": node.get_name() or "",
                "depth": depth,
                "window": window,
                **{key: states.contains(value) for key, value in STATES.items()},
                **extents,
            }
        )
        for i in range(node.get_child_count()):
            child = node.get_child_at_index(i)
            if child is not None:
                found += walk(child, depth + 1, window)
    except GLib.Error:
        pass
    return found


def belongs_to(candidate: int, root: int) -> bool:
    """Whether ``candidate`` is ``root`` or one of its descendants (e.g. a program wrapped by ``bwrap``)."""
    current = candidate
    while current > 1:
        if current == root:
            return True
        try:
            stat = Path(f"/proc/{current}/stat").read_text(encoding="utf-8")
        except OSError:
            return False
        current = int(stat.rsplit(")", 1)[1].split()[1])
    return False


def main() -> int:
    pid = int(sys.argv[1])
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    deadline = time.monotonic() + FIND_TIMEOUT_S
    while time.monotonic() < deadline:
        for i in range(desktop.get_child_count()):
            application = desktop.get_child_at_index(i)
            if belongs_to(application.get_process_id(), pid):
                for index in range(application.get_child_count()):
                    window = application.get_child_at_index(index)
                    if window is not None:
                        for node in walk(window, 0, index):
                            print(json.dumps(node))
                return 0
        time.sleep(0.2)
    print(json.dumps({"error": "the process is not on the accessibility bus"}))
    return 1


sys.exit(main())
