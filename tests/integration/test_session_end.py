# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Logging out, restarting, and shutting down wait until every app has closed (#415), and logging out works (#420)."""

import os
import re
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path

import pytest

from tests.integration.headless_session import HeadlessSession, binary, comp_ipc, wait_command
from tests.mocked_logind import logind, logind_calls, manager_at

pytestmark = pytest.mark.integration

APP = Path(__file__).with_name("closing_app.py")
PYTHON = "/usr/bin/python3"  # the system's: it has GTK
KEY_ESC, KEY_TAB, KEY_E, KEY_ENTER, KEY_LEFTSHIFT, KEY_LEFTMETA = 1, 15, 18, 28, 42, 125
WAIT_S = 20.0
STAYS_S = 2.0
PANEL_CAME = re.compile(r'get_layer_surface\([^\n]*"neodesk-session-end"')
KEYBOARD_CAME = re.compile(r"wl_keyboard#\d+\.enter\(")
SKIP_INHIBITORS = "16"


def _wait_for(done: Callable[[], bool], otherwise: str) -> None:
    deadline = time.monotonic() + WAIT_S
    while not done():
        assert time.monotonic() < deadline, otherwise
        time.sleep(0.05)


@contextmanager
def _desktop(logind_bus: str) -> Iterator[HeadlessSession]:
    """A session with the desktop process in it."""
    with HeadlessSession() as session:
        session.env["DBUS_SYSTEM_BUS_ADDRESS"] = logind_bus
        session.env["WAYLAND_DEBUG"] = "client"
        session.spawn([binary("neodesk-shell")], tag="shell")
        del session.env["WAYLAND_DEBUG"]
        answered, said = wait_command([binary("neodesk"), "ping"], session.env, timeout_s=WAIT_S)
        assert answered, said
        yield session


def _open_app(session: HeadlessSession) -> Path:
    """Start the app with unsaved work; returns the folder it shares with the test."""
    folder = session.root / "app"
    folder.mkdir()
    session.spawn([PYTHON, str(APP), str(folder)], tag="app")
    _wait_for(lambda: bool(_windows(session)), f"the app did not open: {session.read_log('app')}")
    return folder


def _windows(session: HeadlessSession) -> list[object]:
    reply = comp_ipc(session.comp_sock, {"cmd": "windows"})
    windows = reply["windows"]
    assert isinstance(windows, list)
    return windows


def _end(session: HeadlessSession, how: str) -> None:
    answered, said = wait_command([binary("neodesk"), "session", how], session.env, timeout_s=WAIT_S)
    assert answered, said


def _press(session: HeadlessSession, *keycodes: int) -> None:
    """Press the keys together and let them go."""
    for pressed, order in ((True, keycodes), (False, tuple(reversed(keycodes)))):
        for keycode in order:
            reply = comp_ipc(session.comp_sock, {"cmd": "inject_key", "keycode": keycode, "pressed": pressed})
            assert reply["status"] == "ok", reply


def _has_ended(session: HeadlessSession) -> bool:
    assert session.comp_proc is not None
    return session.comp_proc.poll() is not None


def _times_asked(folder: Path) -> int:
    log = folder / "asked"
    return len(log.read_text(encoding="utf-8").splitlines()) if log.exists() else 0


def _came(session: HeadlessSession, what: re.Pattern[str]) -> int:
    """How often ``WAYLAND_DEBUG`` has told of ``what`` in the shell's log."""
    return len(what.findall(session.read_log("shell")))


def _keyboard_to_the_panel(session: HeadlessSession, how: str) -> None:
    """Ask for the same again, which gives the panel the keyboard."""
    before = _came(session, KEYBOARD_CAME)
    _end(session, how)
    _wait_for(lambda: _came(session, KEYBOARD_CAME) > before, "the panel did not get the keyboard")


def test_log_out_ends_a_session_without_apps() -> None:
    with logind() as bus, _desktop(bus) as session:
        _end(session, "log-out")
        _wait_for(lambda: _has_ended(session), "nothing was open, and the session still runs")
        assert not _came(session, PANEL_CAME), "nothing to wait for, so nothing to show"


def test_log_out_waits_for_an_app_with_unsaved_work() -> None:
    with logind() as bus, _desktop(bus) as session:
        folder = _open_app(session)
        _press(session, KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_E)
        _wait_for(lambda: _came(session, PANEL_CAME) == 1, "nobody says what the session waits for")
        time.sleep(STAYS_S)
        assert not _has_ended(session), "the session ended though the app is open"
        assert _times_asked(folder) == 1, "the app is asked once"
        (folder / "may-close").touch()
        _wait_for(lambda: _has_ended(session), "the app has closed, and the session still runs")


def test_escape_keeps_the_session() -> None:
    with logind() as bus, _desktop(bus) as session:
        folder = _open_app(session)
        _end(session, "log-out")
        _wait_for(lambda: _came(session, PANEL_CAME) == 1, "nobody says what the session waits for")
        _keyboard_to_the_panel(session, "log-out")
        _press(session, KEY_ESC)
        time.sleep(1)
        (folder / "may-close").touch()
        _wait_for(lambda: not _windows(session), "the app did not close")
        time.sleep(STAYS_S)
        assert not _has_ended(session), "the session ended though the user decided to stay"


def test_shutting_down_waits_for_apps_and_for_programs_that_hold_up_the_pc() -> None:
    with logind() as bus, _desktop(bus) as session:
        folder = _open_app(session)
        installing: int = manager_at(bus).Inhibit("shutdown", "Updates", "Installing", "block").take()
        _end(session, "shut-down")
        _wait_for(lambda: _came(session, PANEL_CAME) == 1, "nobody says what the PC waits for")
        (folder / "may-close").touch()
        _wait_for(lambda: not _windows(session), "the app did not close")
        time.sleep(STAYS_S)
        assert not _powered_off(bus), "the PC turned off in the middle of an installation"
        os.close(installing)  # that is how a program lets go
        _wait_for(lambda: _powered_off(bus) == [("PowerOff", [True])], "nothing holds up the PC anymore")


def test_enter_does_not_shut_down_in_the_middle_of_an_installation() -> None:
    with logind() as bus, _desktop(bus) as session:
        installing: int = manager_at(bus).Inhibit("shutdown", "Updates", "Installing", "block").take()
        for times in (1, 2, 3):  # it has to be right each time the panel opens
            _keyboard_to_the_panel(session, "shut-down")
            time.sleep(1)
            _press(session, KEY_ENTER)
            time.sleep(1)
            assert not _powered_off(bus), f"Enter was Shut Down Anyway when the panel opened for the {times}. time"
        os.close(installing)
        time.sleep(STAYS_S + 3)  # and the time that programs get to end
        assert not _powered_off(bus), "Enter was Shut Down Anyway, or Cancel did not cancel"


def test_shutting_down_anyway() -> None:
    with logind() as bus, _desktop(bus) as session:
        _open_app(session)
        _end(session, "shut-down")
        _wait_for(lambda: _came(session, PANEL_CAME) == 1, "nobody says what the PC waits for")
        _keyboard_to_the_panel(session, "shut-down")
        _press(session, KEY_TAB)
        _press(session, KEY_ENTER)
        _wait_for(lambda: bool(_powered_off(bus)), "Shut Down Anyway did nothing")
        assert _powered_off(bus) == [("PowerOffWithFlags", [SKIP_INHIBITORS])]


def _powered_off(bus: str) -> list[tuple[str, list[object]]]:
    return [call for call in logind_calls(bus) if call[0].startswith("PowerOff")]
