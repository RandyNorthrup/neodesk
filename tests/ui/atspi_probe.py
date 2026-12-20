# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Run a GTK program on a private session bus and print its AT-SPI tree as JSON lines.

Usage (inside the headless compositor's environment): dbus-run-session -- python atspi_probe.py SCRIPT
"""

import json
import os
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

FIND_TIMEOUT_S = 15.0
SETTLE_S = 1.5
INTERACTIVE = {
    "button",
    "push button",
    "toggle button",
    "check box",
    "radio button",
    "menu item",
    "entry",
    "text",
    "password text",
    "slider",
    "spin button",
    "combo box",
    "switch",
    "link",
    "list item",
    "page tab",
}


def walk(node: Atspi.Accessible, depth: int = 0) -> list[dict[str, object]]:
    found = []
    try:
        role = node.get_role_name()
        states = node.get_state_set()
        found.append(
            {
                "role": role,
                "name": node.get_name() or "",
                "depth": depth,
                "interactive": role in INTERACTIVE,
                "focusable": states.contains(Atspi.StateType.FOCUSABLE),
                "sensitive": states.contains(Atspi.StateType.SENSITIVE),
                "showing": states.contains(Atspi.StateType.SHOWING),
            }
        )
        for i in range(node.get_child_count()):
            child = node.get_child_at_index(i)
            if child is not None:
                found += walk(child, depth + 1)
    except gi.repository.GLib.Error:
        pass
    return found


BUS_LAUNCHER = "/usr/lib/at-spi-bus-launcher"
REGISTRY = "/usr/lib/at-spi2-registryd"
BUS_START_S = 1.0


def main() -> int:
    env = dict(os.environ) | {"NO_AT_BRIDGE": "0", "GTK_A11Y": "atspi"}  # the session turns them off
    # On a private session bus D-Bus activation through systemd is unavailable: start the accessibility bus and
    # its registry directly.
    bus = subprocess.Popen([BUS_LAUNCHER, "--launch-immediately"], env=env)  # noqa: S603
    time.sleep(BUS_START_S)
    registry = subprocess.Popen([REGISTRY], env=env)  # noqa: S603
    time.sleep(BUS_START_S)
    app = subprocess.Popen([sys.executable, *sys.argv[1:]], env=env, stdout=subprocess.PIPE, text=True)  # noqa: S603
    try:
        assert app.stdout is not None
        while app.stdout.readline().strip() != "mapped":
            if app.poll() is not None:
                print(json.dumps({"error": "app exited"}))
                return 1
        time.sleep(SETTLE_S)
        Atspi.init()
        desktop = Atspi.get_desktop(0)
        deadline = time.monotonic() + FIND_TIMEOUT_S
        while time.monotonic() < deadline:
            for i in range(desktop.get_child_count()):
                application = desktop.get_child_at_index(i)
                if application.get_process_id() == app.pid:
                    for item in walk(application):
                        print(json.dumps(item))
                    return 0
            time.sleep(0.2)
        print(json.dumps({"error": "app not found on the accessibility bus"}))
        return 1
    finally:
        for proc in (app, registry, bus):
            proc.terminate()
            proc.wait(timeout=5)


sys.exit(main())
