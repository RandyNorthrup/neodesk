# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Terminal Ctrl+clicking a link that cannot be opened posts the 'This could not be opened' notice (#451)."""

from __future__ import annotations

import subprocess
import sys
import time
from typing import Any

import dbus
import pytest

from tests.integration.headless_session import HeadlessSession, binary, comp_ipc

pytestmark = pytest.mark.integration

KEY_LEFTCTRL = 29
BUTTON_LEFT = 272
WAIT_S = 15.0


def _notifications(bus_address: str) -> list[tuple[str, str]]:
    bus = dbus.bus.BusConnection(bus_address)
    daemon: Any = dbus.Interface(
        bus.get_object("org.freedesktop.Notifications", "/org/freedesktop/Notifications"),
        "org.freedesktop.DBus.Mock",
    )
    return [(str(call[2][3]), str(call[2][4])) for call in daemon.GetCalls() if call[1] == "Notify"]


def _wait_for_window(session: HeadlessSession) -> dict[str, Any]:
    deadline = time.monotonic() + WAIT_S
    while time.monotonic() < deadline:
        windows = comp_ipc(session.comp_sock, {"cmd": "windows"})["windows"]
        if isinstance(windows, list) and windows:
            first: dict[str, Any] = windows[0]
            return first
        time.sleep(0.05)
    msg = f"neodesk-terminal did not open: {session.read_log('terminal')}"
    raise AssertionError(msg)


def _start_mock_notifications(session: HeadlessSession) -> subprocess.Popen[bytes]:
    env = dict(session.env)
    proc = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "dbusmock",
            "--template",
            "notification_daemon",
        ],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + WAIT_S
    bus = dbus.bus.BusConnection(session.env["DBUS_SESSION_BUS_ADDRESS"])
    while time.monotonic() < deadline:
        if bus.name_has_owner("org.freedesktop.Notifications"):
            return proc
        time.sleep(0.05)
    proc.kill()
    msg = "mock notification daemon did not claim org.freedesktop.Notifications"
    raise AssertionError(msg)


def test_terminal_ctrl_click_on_unopenable_link_posts_notice() -> None:
    """Ctrl+clicking a URL in Terminal when no browser is installed shows 'This could not be opened' (#451)."""
    with HeadlessSession() as session:
        notifier = _start_mock_notifications(session)
        try:
            empty_xdg = session.root / "empty-xdg"
            empty_xdg_home = session.root / "empty-xdg-home"
            empty_xdg.mkdir(parents=True, exist_ok=True)
            empty_xdg_home.mkdir(parents=True, exist_ok=True)
            prev_dirs = session.env.get("XDG_DATA_DIRS")
            prev_home = session.env.get("XDG_DATA_HOME")
            session.env["XDG_DATA_DIRS"] = str(empty_xdg)
            session.env["XDG_DATA_HOME"] = str(empty_xdg_home)
            try:
                session.spawn(
                    [
                        binary("neodesk-terminal"),
                        "-e",
                        "/bin/sh",
                        "-c",
                        "for _ in 1 2 3 4 5 6; do printf 'https://example.com\\n'; done; sleep 30",
                    ],
                    tag="terminal",
                )
            finally:
                if prev_dirs is None:
                    session.env.pop("XDG_DATA_DIRS", None)
                else:
                    session.env["XDG_DATA_DIRS"] = prev_dirs
                if prev_home is None:
                    session.env.pop("XDG_DATA_HOME", None)
                else:
                    session.env["XDG_DATA_HOME"] = prev_home

            win = _wait_for_window(session)
            address = str(win["address"])
            time.sleep(0.6)
            assert (
                comp_ipc(session.comp_sock, {"cmd": "inject_key", "keycode": KEY_LEFTCTRL, "pressed": True})["status"]
                == "ok"
            )
            try:
                reply = comp_ipc(
                    session.comp_sock,
                    {"cmd": "window_click", "address": address, "x": 100, "y": 90, "button": BUTTON_LEFT},
                )
                assert reply["status"] == "ok", reply
            finally:
                comp_ipc(session.comp_sock, {"cmd": "inject_key", "keycode": KEY_LEFTCTRL, "pressed": False})

            deadline = time.monotonic() + WAIT_S
            seen: list[tuple[str, str]] = []
            while time.monotonic() < deadline:
                seen = _notifications(session.env["DBUS_SESSION_BUS_ADDRESS"])
                if seen:
                    break
                time.sleep(0.05)
            assert seen, f"no 'This could not be opened' notice posted; terminal log:\n{session.read_log('terminal')}"
            summary, body = seen[0]
            assert summary == "This could not be opened", seen
            assert "https://example.com" in body, seen
            assert "No installed app can open" in body, seen
        finally:
            notifier.terminate()
            notifier.wait(timeout=5)
