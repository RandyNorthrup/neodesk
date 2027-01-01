# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Alt+F4 closes the overlay of the shell that has the keyboard, and it opens again when it is asked for (#418)."""

import re
import time

import pytest

from tests.integration.headless_session import HeadlessSession, binary, comp_ipc, wait_command
from tests.neodesk import ipc

pytestmark = pytest.mark.integration

KEY_LEFTALT, KEY_F4 = 56, 62
WAIT_S = 20.0
# Each request opens its overlay, or closes it if it is open, and says whether it is open now.
OVERLAYS: dict[str, dict[str, ipc.JsonValue]] = {"task-manager": {"tab": ""}, "settings": {}, "emoji": {}}
KEYBOARD_CAME = re.compile(r"wl_keyboard#\d+\.enter\(")
SURFACE_GONE = re.compile(r"-> zwlr_layer_surface_v1#\d+\.destroy\(")


def _press_alt_f4(session: HeadlessSession) -> None:
    for keycode, pressed in ((KEY_LEFTALT, True), (KEY_F4, True), (KEY_F4, False), (KEY_LEFTALT, False)):
        reply = comp_ipc(session.comp_sock, {"cmd": "inject_key", "keycode": keycode, "pressed": pressed})
        assert reply["status"] == "ok", reply


def _wait_for(session: HeadlessSession, what: re.Pattern[str], times: int, otherwise: str) -> None:
    """Wait until ``WAYLAND_DEBUG`` has told of ``what`` that many times in the shell's log."""
    deadline = time.monotonic() + WAIT_S
    while (came := len(what.findall(session.read_log("shell")))) < times:
        assert time.monotonic() < deadline, f"{otherwise} ({came} of {times} times)"
        time.sleep(0.05)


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
            _wait_for(session, KEYBOARD_CAME, times, f"{name} did not get the keyboard")
            _press_alt_f4(session)
            _wait_for(session, SURFACE_GONE, times, f"{name} was still open after Alt+F4")
