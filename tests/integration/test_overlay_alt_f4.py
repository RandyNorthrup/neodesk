# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Alt+F4 closes the overlay of the shell that has the keyboard, and it opens again when it is asked for (#418)."""

import re

import pytest

from tests.integration.headless_session import HeadlessSession, binary, wait_command
from tests.neodesk import ipc

pytestmark = pytest.mark.integration

KEY_LEFTALT, KEY_F4 = 56, 62
WAIT_S = 20.0
# Each request opens its overlay, or closes it if it is open, and says whether it is open now.
OVERLAYS: dict[str, dict[str, ipc.JsonValue]] = {"task-manager": {"tab": ""}, "settings": {}, "emoji": {}}
KEYBOARD_CAME = re.compile(r"wl_keyboard#\d+\.enter\(")
SURFACE_GONE = re.compile(r"-> zwlr_layer_surface_v1#\d+\.destroy\(")


def test_alt_f4_closes_the_overlay_with_the_keyboard() -> None:
    with HeadlessSession() as session:
        session.env["WAYLAND_DEBUG"] = "client"
        session.spawn([binary("neodesk-shell")], tag="shell")
        del session.env["WAYLAND_DEBUG"]
        answered, said = wait_command([binary("neodesk"), "ping"], session.env, timeout_s=WAIT_S)
        assert answered, said
        warm_socket = session.rt / "neodesk-warm.sock"
        for times, (name, args) in enumerate([overlay for overlay in OVERLAYS.items() for _again in range(2)], start=1):
            assert ipc.call(warm_socket, ipc.Request(name, args), timeout=WAIT_S) == {"open": True}, name
            session.wait_for_log("shell", KEYBOARD_CAME, times, f"{name} did not get the keyboard")
            session.press(KEY_LEFTALT, KEY_F4)
            session.wait_for_log("shell", SURFACE_GONE, times, f"{name} was still open after Alt+F4")
