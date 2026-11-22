"""Read and act on a running program's accessibility tree, from outside it (one command per run).

Usage (inside the session's environment, with its accessibility bus running):
    atspi_cli.py PID dump               every node as a JSON line (role, name, states, extents, value, text)
    atspi_cli.py PID act NAME [ROLE]    run the first action ("click") of the showing node called NAME

The behaviour scenarios of the native desktop process drive it through this, its requests and simulated input,
and read the results here, on screen and in its files: nothing reaches into the process.
"""

import json
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib  # noqa: E402

FIND_TIMEOUT_S = 10.0
POLL_S = 0.1


def application(pid: int) -> Atspi.Accessible:
    desktop = Atspi.get_desktop(0)
    deadline = time.monotonic() + FIND_TIMEOUT_S
    while time.monotonic() < deadline:
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if app.get_process_id() == pid:
                return app
        time.sleep(POLL_S)
    msg = f"process {pid} is not on the accessibility bus"
    raise SystemExit(msg)


def node(accessible: Atspi.Accessible, depth: int) -> dict[str, object]:
    states = accessible.get_state_set()
    found: dict[str, object] = {
        "role": accessible.get_role_name(),
        "name": accessible.get_name() or "",
        "depth": depth,
        "showing": states.contains(Atspi.StateType.SHOWING),
        "visible": states.contains(Atspi.StateType.VISIBLE),
        "focusable": states.contains(Atspi.StateType.FOCUSABLE),
        "focused": states.contains(Atspi.StateType.FOCUSED),
        "sensitive": states.contains(Atspi.StateType.SENSITIVE),
        "checked": states.contains(Atspi.StateType.CHECKED) or states.contains(Atspi.StateType.PRESSED),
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


def main() -> int:
    Atspi.init()
    pid, command = int(sys.argv[1]), sys.argv[2]
    nodes = walk(application(pid))
    if command == "dump":
        for _accessible, found in nodes:
            print(json.dumps(found))
        return 0
    if command == "act":
        name, role = sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else None
        for accessible, found in nodes:
            if found["name"] == name and found["showing"] and (role is None or found["role"] == role):
                if accessible.get_action_iface() is None or Atspi.Action.get_n_actions(accessible) == 0:
                    continue
                print(json.dumps({"done": Atspi.Action.do_action(accessible, 0), "role": found["role"]}))
                return 0
        print(json.dumps({"error": f"nothing showing called {name!r} can be acted on"}))
        return 1
    msg = f"unknown command {command!r}"
    raise SystemExit(msg)


sys.exit(main())
