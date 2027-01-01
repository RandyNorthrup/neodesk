# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The dock opened with a key has the keyboard: Esc closes it, and so does whatever takes the keyboard next (#460)."""

import re

import pytest

from tests.integration.headless_session import HeadlessSession, binary, wait_command
from tests.neodesk import ipc

pytestmark = pytest.mark.integration

KEY_ESC = 1
WAIT_S = 20.0
DOCK = re.compile(r'get_layer_surface\(new id zwlr_layer_surface_v1#(\d+), .*"neodesk-dock"\)')
KEYBOARD_CAME = re.compile(r"wl_keyboard#\d+\.enter\(")


def test_the_dock_and_all_applications_close_when_another_panel_takes_the_keyboard() -> None:
    with HeadlessSession() as session:
        session.env["WAYLAND_DEBUG"] = "client"
        session.spawn([binary("neodesk-shell")], tag="shell")
        del session.env["WAYLAND_DEBUG"]
        answered, said = wait_command([binary("neodesk"), "ping"], session.env, timeout_s=WAIT_S)
        assert answered, said
        session.wait_for_log("shell", DOCK, 1, "there is no dock")
        dock = DOCK.findall(session.read_log("shell"))[0]
        rests = re.compile(rf"zwlr_layer_surface_v1#{dock}\.set_keyboard_interactivity\(0\)")
        rested = len(rests.findall(session.read_log("shell")))

        def ask(name: str, **args: ipc.JsonValue) -> ipc.JsonValue:
            return ipc.call(session.rt / "neodesk-warm.sock", ipc.Request(name, args), timeout=WAIT_S)

        assert ask("dock", action="toggle") == {"open": True}
        session.wait_for_log("shell", KEYBOARD_CAME, 1, "the open dock did not get the keyboard")
        session.press(KEY_ESC)
        session.wait_for_log("shell", rests, rested + 1, "the dock was still open after Esc")

        assert ask("dock", action="toggle") == {"open": True}, "it was closed"
        session.wait_for_log("shell", KEYBOARD_CAME, 2, "the dock did not get the keyboard the second time")
        assert ask("settings") == {"open": True}
        session.wait_for_log("shell", rests, rested + 2, "the dock was still open under Settings")

        assert ask("settings") == {"open": False}

        came = len(KEYBOARD_CAME.findall(session.read_log("shell")))
        assert ask("all-apps") == {"open": True}
        session.wait_for_log("shell", KEYBOARD_CAME, came + 1, "All applications did not get the keyboard")
        assert ask("launcher", query="") == {"open": True}
        session.wait_for_log("shell", rests, rested + 3, "All applications was still open under the launcher")
