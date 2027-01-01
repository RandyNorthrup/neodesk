# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end tests for power-button handling (#432) on real headless ``neodesk-comp`` + ``neodesk-shell``.

Verifies:
- ``neodesk-shell`` acquires a session-lifetime ``handle-power-key`` ``block`` inhibitor from ``org.freedesktop.login1``
  and releases the kernel fd when the shell exits.
- Pressing ``KEY_POWER`` (``XF86PowerOff``) in ``neodesk-comp`` routes through ``neodesk power-button`` and follows the
  per-user ``power_button`` setting in ``idle.toml`` across all six actions (default ``power-menu``, ``suspend``,
  ``hibernate``, ``poweroff`` via #415 graceful close-all-apps, ``lock``, ``ignore``).
- While locked (both via ``--locked`` and via live compositor lock state ``Sight::locked()``), ``power-menu``,
  ``poweroff``, ``lock``, and ``suspend`` call non-interactive ``CanSuspend`` + ``Suspend(False)`` without
  ``ALLOW_INTERACTIVE_AUTHORIZATION`` (falling back to native ``neodesk-comp`` DPMS screen-off when ``CanSuspend`` is
  not ``"yes"``), ``hibernate`` calls non-interactive ``CanHibernate`` + ``Hibernate(False)`` with sleep/DPMS fallback,
  and ``ignore`` does nothing.
"""

from __future__ import annotations

import json
import os
import re
import select
import socket as sockmod
import struct
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import Any

import gi
import pytest

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests import sandbox  # noqa: E402
from tests.integration.headless_session import HeadlessSession, binary, comp_ipc, wait_command  # noqa: E402

pytestmark = pytest.mark.integration

APP = Path(__file__).with_name("closing_app.py")
PYTHON = "/usr/bin/python3"
KEY_POWER = 116
KEY_L = 38
KEY_LEFTMETA = 125
WAIT_S = 20.0
STAYS_S = 1.5
LOGIND_BUS = "org.freedesktop.login1"
LOGIND_PATH = "/org/freedesktop/login1"
LOGIND_MANAGER = "org.freedesktop.login1.Manager"
SESSION_PATH = "/org/freedesktop/login1/session/c1"
POWER_MENU_LAYER = re.compile(r'get_layer_surface\([^\n]*"neodesk-power-menu"')
SESSION_END_LAYER = re.compile(r'get_layer_surface\([^\n]*"neodesk-session-end"')
ALLOW_INTERACTIVE_FLAG = int(Gio.DBusMessageFlags.ALLOW_INTERACTIVE_AUTHORIZATION)

LOGIND_XML = """
<node>
  <interface name="org.freedesktop.login1.Manager">
    <method name="Inhibit">
      <arg name="what" type="s" direction="in"/>
      <arg name="who" type="s" direction="in"/>
      <arg name="why" type="s" direction="in"/>
      <arg name="mode" type="s" direction="in"/>
      <arg name="pipe_fd" type="h" direction="out"/>
    </method>
    <method name="ListInhibitors">
      <arg name="inhibitors" type="a(ssssuu)" direction="out"/>
    </method>
    <method name="GetSession">
      <arg name="session_id" type="s" direction="in"/>
      <arg name="object_path" type="o" direction="out"/>
    </method>
    <method name="LockSession">
      <arg name="session_id" type="s" direction="in"/>
    </method>
    <method name="Suspend">
      <arg name="interactive" type="b" direction="in"/>
    </method>
    <method name="Hibernate">
      <arg name="interactive" type="b" direction="in"/>
    </method>
    <method name="PowerOff">
      <arg name="interactive" type="b" direction="in"/>
    </method>
    <method name="CanSuspend">
      <arg name="result" type="s" direction="out"/>
    </method>
    <method name="CanHibernate">
      <arg name="result" type="s" direction="out"/>
    </method>
    <property name="BlockInhibited" type="s" access="read"/>
  </interface>
  <interface name="org.freedesktop.login1.Session">
    <method name="SetLockedHint">
      <arg name="locked" type="b" direction="in"/>
    </method>
  </interface>
</node>
"""


class FakeLogind:
    """Private ``org.freedesktop.login1`` mock recording calls, arguments, D-Bus flags, and inhibitor pipe fds."""

    def __init__(self, address: str) -> None:
        self._address = address
        self.can_suspend = "yes"
        self.can_hibernate = "yes"
        self.inhibits: list[tuple[str, str, str, str]] = []
        self.calls: list[tuple[str, tuple[Any, ...], bool]] = []
        self._pipe_reads: list[tuple[str, int]] = []
        self._context = GLib.MainContext.new()
        self._loop = GLib.MainLoop.new(self._context, False)
        self._ready = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        assert self._ready.wait(timeout=5.0), "fake logind did not register on private system bus"

    def _run(self) -> None:
        self._context.push_thread_default()
        try:
            conn = Gio.DBusConnection.new_for_address_sync(
                self._address,
                Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
                None,
                None,
            )
            node = Gio.DBusNodeInfo.new_for_xml(LOGIND_XML)
            conn.register_object(LOGIND_PATH, node.interfaces[0], self._on_call, self._on_get_prop, None)
            conn.register_object(SESSION_PATH, node.interfaces[1], self._on_call, None, None)
            conn.call_sync(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                GLib.Variant("(su)", (LOGIND_BUS, 0)),
                None,
                Gio.DBusCallFlags.NONE,
                3000,
                None,
            )
            self._ready.set()
            self._loop.run()
            if not conn.is_closed():
                conn.close_sync(None)
        finally:
            self._context.pop_thread_default()

    def _on_call(
        self,
        _conn: Any,  # noqa: ANN401
        _sender: str,
        _path: str,
        _iface: str,
        method: str,
        params: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        flags = int(invocation.get_message().get_flags())
        allow_interactive = bool(flags & ALLOW_INTERACTIVE_FLAG)
        args = params.unpack()
        if method == "Inhibit":
            what, who, why, mode = args
            self.inhibits.append((what, who, why, mode))
            r_fd, w_fd = os.pipe()
            self._pipe_reads.append((what, r_fd))
            fd_list = Gio.UnixFDList.new_from_array([w_fd])
            invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fd_list)
            return
        if method == "ListInhibitors":
            invocation.return_value(GLib.Variant("(a(ssssuu))", ([],)))
            return
        if method == "GetSession":
            invocation.return_value(GLib.Variant("(o)", (SESSION_PATH,)))
            return
        if method == "SetLockedHint":
            invocation.return_value(None)
            return
        self.calls.append((method, args, allow_interactive))
        if method == "CanSuspend":
            invocation.return_value(GLib.Variant("(s)", (self.can_suspend,)))
        elif method == "CanHibernate":
            invocation.return_value(GLib.Variant("(s)", (self.can_hibernate,)))
        else:
            invocation.return_value(None)

    def _on_get_prop(
        self,
        _conn: Any,  # noqa: ANN401
        _sender: str,
        _path: str,
        _iface: str,
        prop: str,
    ) -> GLib.Variant:
        assert prop == "BlockInhibited"
        return GLib.Variant("s", "")

    def inhibitor_released(self, what: str) -> bool:
        matches = [r_fd for kind, r_fd in self._pipe_reads if kind == what]
        if not matches:
            return False
        r_fd = matches[-1]
        readable, _, _ = select.select([r_fd], [], [], 0)
        return bool(readable)

    def stop(self) -> None:
        def quit_loop() -> bool:
            self._loop.quit()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, quit_loop)
        self._thread.join(timeout=3.0)
        for _what, fd in self._pipe_reads:
            os.close(fd)
        self._pipe_reads.clear()


def _wait_for(done: Callable[[], bool], otherwise: str) -> None:
    deadline = time.monotonic() + WAIT_S
    while not done():
        assert time.monotonic() < deadline, otherwise
        time.sleep(0.05)


@contextmanager
def _desktop(logind_bus: str) -> Iterator[HeadlessSession]:
    with HeadlessSession() as session:
        session.env["DBUS_SYSTEM_BUS_ADDRESS"] = logind_bus
        session.env["WAYLAND_DEBUG"] = "client"
        session.spawn([binary("neodesk-shell")], tag="shell")
        del session.env["WAYLAND_DEBUG"]
        answered, said = wait_command([binary("neodesk"), "ping"], session.env, timeout_s=WAIT_S)
        assert answered, said
        yield session


def _write_power_button(session: HeadlessSession, action: str) -> None:
    idle_path = session.cfg / "neodesk" / "idle.toml"
    idle_path.write_text(
        (
            "lock_minutes = 0\n"
            "screen_off_minutes = 0\n"
            "sleep_minutes = 0\n"
            "lock_on_suspend = false\n"
            f'power_button = "{action}"\n'
        ),
        encoding="utf-8",
    )


def _press(session: HeadlessSession, *keycodes: int) -> None:
    for pressed, order in ((True, keycodes), (False, tuple(reversed(keycodes)))):
        for keycode in order:
            reply = comp_ipc(session.comp_sock, {"cmd": "inject_key", "keycode": keycode, "pressed": pressed})
            assert reply["status"] == "ok", reply


def _recv_exact(conn: sockmod.socket, count: int) -> bytes:
    buf = bytearray()
    while len(buf) < count:
        chunk = conn.recv(count - len(buf))
        if not chunk:
            msg = f"unexpected EOF after {len(buf)}/{count} bytes"
            raise EOFError(msg)
        buf.extend(chunk)
    return bytes(buf)


def _warm_call(session: HeadlessSession, payload: dict[str, Any]) -> dict[str, Any]:
    sock_path = session.rt / "neodesk-warm.sock"
    body = json.dumps({"v": 1, **payload}).encode("utf-8")
    with sockmod.socket(sockmod.AF_UNIX, sockmod.SOCK_STREAM) as conn:
        conn.settimeout(5.0)
        conn.connect(str(sock_path))
        conn.sendall(struct.pack(">I", len(body)) + body)
        (reply_len,) = struct.unpack(">I", _recv_exact(conn, 4))
        reply = _recv_exact(conn, reply_len)
    parsed: dict[str, Any] = json.loads(reply.decode("utf-8"))
    assert parsed.get("ok") is True, parsed
    result = parsed.get("result")
    assert isinstance(result, dict), parsed
    return result


def test_power_button_inhibitor_and_all_unlocked_actions() -> None:
    bus_proc, sys_address = sandbox.bus_daemon()
    logind = FakeLogind(sys_address)
    try:
        with _desktop(sys_address) as session:
            # 1. Session holds handle-power-key block inhibitor while running.
            _wait_for(
                lambda: any(what == "handle-power-key" for what, *_ in logind.inhibits),
                "neodesk-shell did not acquire handle-power-key block inhibitor",
            )
            inhibit = next(item for item in logind.inhibits if item[0] == "handle-power-key")
            assert inhibit[1] == "NeoDesk"
            assert inhibit[3] == "block"
            assert not logind.inhibitor_released("handle-power-key")

            # 2. Default (no idle.toml): pressing physical KEY_POWER toggles the power menu, never powers off.
            _press(session, KEY_POWER)
            _wait_for(
                lambda: bool(POWER_MENU_LAYER.search(session.read_log("shell"))),
                "KEY_POWER did not open the power menu by default",
            )
            assert not any(m == "PowerOff" for m, _, _ in logind.calls)
            # Second press closes the menu.
            closed = _warm_call(session, {"cmd": "power-button", "args": {}})
            assert closed == {"action": "power-menu", "locked": False, "open": False}

            # 3. Sleep, Hibernate, Lock, Nothing.
            _write_power_button(session, "suspend")
            _press(session, KEY_POWER)
            _wait_for(lambda: ("Suspend", (True,), True) in logind.calls, f"expected Suspend(True): {logind.calls}")

            _write_power_button(session, "hibernate")
            _press(session, KEY_POWER)
            _wait_for(
                lambda: ("Hibernate", (True,), True) in logind.calls,
                f"expected Hibernate(True): {logind.calls}",
            )

            _write_power_button(session, "lock")
            _press(session, KEY_POWER)
            _wait_for(
                lambda: ("LockSession", ("auto",), True) in logind.calls,
                f"expected LockSession('auto'): {logind.calls}",
            )

            before_ignore = len(logind.calls)
            _write_power_button(session, "ignore")
            _press(session, KEY_POWER)
            time.sleep(0.6)
            assert len(logind.calls) == before_ignore, f"ignore action called logind: {logind.calls[before_ignore:]}"

            # 4. Shut down goes through #415 graceful close-all-apps, never powering off while an app has unsaved work.
            folder = session.root / "app"
            folder.mkdir()
            session.spawn([PYTHON, str(APP), str(folder)], tag="app")
            _wait_for(
                lambda: bool(comp_ipc(session.comp_sock, {"cmd": "windows"})["windows"]),
                f"closing_app did not open: {session.read_log('app')}",
            )
            _write_power_button(session, "poweroff")
            _press(session, KEY_POWER)
            _wait_for(
                lambda: bool(SESSION_END_LAYER.search(session.read_log("shell"))),
                "power button Shut down did not open #415 session-end panel for unsaved work",
            )
            time.sleep(STAYS_S)
            assert not any(m == "PowerOff" for m, _, _ in logind.calls), (
                "power button Shut down powered off while unsaved app was still open"
            )
            (folder / "may-close").touch()
            _wait_for(
                lambda: any(m == "PowerOff" and args == (True,) for m, args, _ in logind.calls),
                f"expected PowerOff(True) once app closed: {logind.calls}",
            )

        # 5. Once neodesk-shell exits, handle-power-key inhibitor is released immediately.
        _wait_for(
            lambda: logind.inhibitor_released("handle-power-key"),
            "handle-power-key inhibitor fd was not released when neodesk-shell exited",
        )
    finally:
        logind.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)


def _assert_locked_suspends(session: HeadlessSession, logind: FakeLogind, configured: str) -> None:
    logind.calls.clear()
    _write_power_button(session, configured)
    res = _warm_call(session, {"cmd": "power-button", "args": {"locked": True}})
    assert res == {"action": "suspend", "locked": True}, (configured, res)
    _wait_for(
        lambda: any(m == "Suspend" for m, _, _ in logind.calls),
        f"locked {configured} did not call Suspend: {logind.calls}",
    )
    assert ("CanSuspend", (), False) in logind.calls, (configured, logind.calls)
    assert ("Suspend", (False,), False) in logind.calls, (configured, logind.calls)
    assert not any(m == "PowerOff" for m, _, _ in logind.calls), (configured, logind.calls)
    assert not POWER_MENU_LAYER.search(session.read_log("shell"))


def test_locked_power_button_is_non_interactive_and_never_loses_unsaved_work() -> None:
    bus_proc, sys_address = sandbox.bus_daemon()
    logind = FakeLogind(sys_address)
    try:
        with _desktop(sys_address) as session:
            _wait_for(
                lambda: any(what == "handle-power-key" for what, *_ in logind.inhibits),
                "handle-power-key inhibitor missing",
            )

            # While locked (--locked): power-menu, poweroff, lock, and suspend become non-interactive Suspend(False).
            for configured in ("power-menu", "poweroff", "lock", "suspend"):
                _assert_locked_suspends(session, logind, configured)

            # Hibernate while locked calls non-interactive CanHibernate + Hibernate(False).
            logind.calls.clear()
            _write_power_button(session, "hibernate")
            res = _warm_call(session, {"cmd": "power-button", "args": {"locked": True}})
            assert res == {"action": "hibernate", "locked": True}
            _wait_for(
                lambda: any(m == "Hibernate" for m, _, _ in logind.calls),
                f"locked hibernate did not call Hibernate: {logind.calls}",
            )
            assert ("CanHibernate", (), False) in logind.calls
            assert ("Hibernate", (False,), False) in logind.calls

            # When CanHibernate != "yes", locked hibernate falls back to non-interactive Suspend(False).
            logind.calls.clear()
            logind.can_hibernate = "no"
            res = _warm_call(session, {"cmd": "power-button", "args": {"locked": True}})
            assert res == {"action": "hibernate", "locked": True}
            _wait_for(
                lambda: any(m == "Suspend" for m, _, _ in logind.calls),
                f"locked hibernate without CanHibernate did not fall back to Suspend: {logind.calls}",
            )
            assert ("Suspend", (False,), False) in logind.calls

            # When CanSuspend != "yes" too, locked power button falls back to Sight::set_power(false) without prompting.
            logind.calls.clear()
            logind.can_suspend = "no"
            _write_power_button(session, "power-menu")
            res = _warm_call(session, {"cmd": "power-button", "args": {"locked": True}})
            assert res == {"action": "suspend", "locked": True}
            _wait_for(
                lambda: ("CanSuspend", (), False) in logind.calls,
                f"locked power-menu did not check CanSuspend: {logind.calls}",
            )
            _wait_for(
                lambda: comp_ipc(session.comp_sock, {"cmd": "monitors"})["monitors"][0]["power"] is False,
                "locked power-menu with CanSuspend != yes did not turn screens off via Sight::set_power(false)",
            )
            time.sleep(0.5)
            assert not any(m in ("Suspend", "Hibernate", "PowerOff") for m, _, _ in logind.calls), logind.calls
            # Wake screens again via normal input before testing live lock state.
            _press(session, KEY_L)
            _wait_for(
                lambda: comp_ipc(session.comp_sock, {"cmd": "monitors"})["monitors"][0]["power"] is True,
                "output did not wake back up on input",
            )

            # Nothing stays nothing while locked.
            logind.calls.clear()
            logind.can_suspend = "yes"
            _write_power_button(session, "ignore")
            res = _warm_call(session, {"cmd": "power-button", "args": {"locked": True}})
            assert res == {"action": "ignore", "locked": True}
            time.sleep(0.5)
            assert logind.calls == []

            # Live compositor lock (Super+L -> Sight::locked() == true) enforces locked behavior even without --locked.
            _press(session, KEY_LEFTMETA, KEY_L)
            _wait_for(
                lambda: comp_ipc(session.comp_sock, {"cmd": "lock_state"}).get("locked") is True,
                "compositor did not enter locked state on Super+L",
            )
            # Wait briefly for neodesk-shell's Sight listener to receive LockChanged { locked: true }.
            _write_power_button(session, "poweroff")
            logind.calls.clear()
            _wait_for(
                lambda: (
                    _warm_call(session, {"cmd": "power-button", "args": {}}) == {"action": "suspend", "locked": True}
                ),
                "neodesk-shell Sight::locked() did not enforce locked power-button policy",
            )
            _wait_for(
                lambda: ("Suspend", (False,), False) in logind.calls,
                f"live-locked poweroff did not call non-interactive Suspend(False): {logind.calls}",
            )
            assert not any(m == "PowerOff" for m, _, _ in logind.calls)
    finally:
        logind.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)
