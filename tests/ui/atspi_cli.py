# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Read and act on a running program's accessibility tree, from outside it (one command per run).

Usage (inside the session's environment, with its accessibility bus running):
    atspi_cli.py PID dump               every node as a JSON line (role, name, description, states, extents, value,
                                        text)
    atspi_cli.py PID act NAME [ROLE]    run the first action ("click") of the showing node called NAME
    atspi_cli.py PID act-after ANCHOR NAME    the same, for the first such node after the one called ANCHOR (a row's
                                        button after the row's title)
    atspi_cli.py PID focus NAME [ROLE]  give the showing node called NAME the keyboard focus

A node that is not there yet is waited for: a window that is being changed has moments without some of its nodes.

The behaviour scenarios of the native desktop process drive it through this, its requests and simulated input,
and read the results here, on screen and in its files: nothing reaches into the process.
"""

import json
import sys
import time
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib  # noqa: E402

FIND_TIMEOUT_S = 10.0
REACH_TIMEOUT_S = 5.0
POLL_S = 0.1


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


def application(pid: int) -> Atspi.Accessible:
    desktop = Atspi.get_desktop(0)
    deadline = time.monotonic() + FIND_TIMEOUT_S
    while time.monotonic() < deadline:
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if belongs_to(app.get_process_id(), pid):
                return app
        time.sleep(POLL_S)
    msg = f"process {pid} is not on the accessibility bus"
    raise SystemExit(msg)


def node(accessible: Atspi.Accessible, depth: int) -> dict[str, object]:
    states = accessible.get_state_set()
    found: dict[str, object] = {
        "role": accessible.get_role_name(),
        "name": accessible.get_name() or "",
        "description": accessible.get_description() or "",
        "depth": depth,
        "showing": states.contains(Atspi.StateType.SHOWING),
        "visible": states.contains(Atspi.StateType.VISIBLE),
        "focusable": states.contains(Atspi.StateType.FOCUSABLE),
        "focused": states.contains(Atspi.StateType.FOCUSED),
        "sensitive": states.contains(Atspi.StateType.SENSITIVE),
        "checked": states.contains(Atspi.StateType.CHECKED) or states.contains(Atspi.StateType.PRESSED),
        "selected": states.contains(Atspi.StateType.SELECTED),
        "indeterminate": states.contains(Atspi.StateType.INDETERMINATE),
    }
    if accessible.get_component_iface() is not None:
        box = Atspi.Component.get_extents(accessible, Atspi.CoordType.WINDOW)
        found["extents"] = [box.x, box.y, box.width, box.height]
    if accessible.get_value_iface() is not None:
        found["value"] = Atspi.Value.get_current_value(accessible)
    if accessible.get_text_iface() is not None:
        found["text"] = Atspi.Text.get_text(accessible, 0, Atspi.Text.get_character_count(accessible))
        found["caret"] = Atspi.Text.get_caret_offset(accessible)
    return found


def walk(accessible: Atspi.Accessible, depth: int = 0) -> list[tuple[Atspi.Accessible, dict[str, object]]]:
    """Every node under ``accessible``; what is not showing is listed, but not what is inside it (nothing is)."""
    try:
        here = node(accessible, depth)
        found = [(accessible, here)]
        if depth > 1 and not here["showing"]:
            return found
        for i in range(accessible.get_child_count()):
            child = accessible.get_child_at_index(i)
            if child is not None:
                found += walk(child, depth + 1)
    except GLib.Error:
        return []
    return found


type Nodes = list[tuple[Atspi.Accessible, dict[str, object]]]


def actionable(accessible: Atspi.Accessible) -> bool:
    return accessible.get_action_iface() is not None and Atspi.Action.get_n_actions(accessible) > 0


def reach(nodes: Nodes, how: str, name: str, role: str | None, anchor: str | None) -> bool:
    """Act on (``how`` "act") or focus the first showing node called ``name`` (of ``role``; after ``anchor``)."""
    after = anchor is None
    for accessible, found in nodes:
        if not after:
            after = found["name"] == anchor and bool(found["showing"])
            continue
        if found["name"] != name or not found["showing"] or (role is not None and found["role"] != role):
            continue
        if how == "act" and actionable(accessible):
            print(json.dumps({"done": Atspi.Action.do_action(accessible, 0), "role": found["role"]}))
            return True
        if how == "focus" and accessible.get_component_iface() is not None:
            print(json.dumps({"done": Atspi.Component.grab_focus(accessible), "role": found["role"]}))
            return True
    return False


def reach_soon(app: Atspi.Accessible, how: str, name: str, role: str | None, anchor: str | None) -> int:
    """``reach`` as soon as the node is there; 1 after ``REACH_TIMEOUT_S``."""
    deadline = time.monotonic() + REACH_TIMEOUT_S
    while not reach(walk(app), how, name, role, anchor):
        if time.monotonic() > deadline:
            print(json.dumps({"error": f"nothing showing called {name!r} can be reached"}))
            return 1
        time.sleep(POLL_S)
        app.clear_cache()
    return 0


def main() -> int:
    Atspi.init()
    pid, command, words = int(sys.argv[1]), sys.argv[2], sys.argv[3:]
    app = application(pid)
    if command == "dump":
        for _accessible, found in walk(app):
            print(json.dumps(found))
        return 0
    if command in {"act", "focus"}:
        return reach_soon(app, command, words[0], words[1] if len(words) > 1 else None, None)
    if command == "act-after":
        return reach_soon(app, "act", words[1], None, words[0])
    msg = f"unknown command {command!r}"
    raise SystemExit(msg)


sys.exit(main())
