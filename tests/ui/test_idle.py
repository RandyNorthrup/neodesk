# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end tests for NeoDesk's native idle manager against a private mocked ``org.freedesktop.login1``.

Verifies that ``neodesk-shell`` reads ``$XDG_CONFIG_HOME/neodesk/idle.toml``, acquires a real kernel fd sleep delay
inhibitor from ``org.freedesktop.login1.Manager.Inhibit``, requests ``LockSession("auto")`` when ``PrepareForSleep``
fires, and drops the inhibitor fd immediately when ``idle.toml`` is updated to ``lock_on_suspend = false``.
"""

from __future__ import annotations

import os
import select
import threading
from pathlib import Path
from typing import Any

import gi
import pytest

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests import sandbox  # noqa: E402
from tests.ui.shell_driver import running, wait_for  # noqa: E402
from tests.ui.test_shell_dock import QUIET, config  # noqa: E402

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

LOGIND_BUS = "org.freedesktop.login1"
LOGIND_PATH = "/org/freedesktop/login1"
LOGIND_MANAGER = "org.freedesktop.login1.Manager"
SESSION_PATH = "/org/freedesktop/login1/session/c1"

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
    <method name="GetSession">
      <arg name="session_id" type="s" direction="in"/>
      <arg name="object_path" type="o" direction="out"/>
    </method>
    <method name="LockSession">
      <arg name="session_id" type="s" direction="in"/>
    </method>
    <property name="BlockInhibited" type="s" access="read"/>
    <signal name="PrepareForSleep">
      <arg name="start" type="b"/>
    </signal>
  </interface>
</node>
"""


class FakeLogind:
    """Private ``org.freedesktop.login1`` mock running on its own GLib thread."""

    def __init__(self, address: str) -> None:
        self._address = address
        self.inhibits: list[tuple[str, str, str, str]] = []
        self.lock_calls: list[str] = []
        self._pipe_reads: list[int] = []
        self._context = GLib.MainContext.new()
        self._loop = GLib.MainLoop.new(self._context, False)
        self._ready = threading.Event()
        self._conn: Any = None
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
            self._conn = conn
            node = Gio.DBusNodeInfo.new_for_xml(LOGIND_XML)
            conn.register_object(LOGIND_PATH, node.interfaces[0], self._on_call, self._on_get_prop, None)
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
        if method == "Inhibit":
            what, who, why, mode = params.unpack()
            self.inhibits.append((what, who, why, mode))
            r_fd, w_fd = os.pipe()
            self._pipe_reads.append(r_fd)
            fd_list = Gio.UnixFDList.new_from_array([w_fd])
            invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fd_list)
        elif method == "GetSession":
            invocation.return_value(GLib.Variant("(o)", (SESSION_PATH,)))
        elif method == "LockSession":
            (session_id,) = params.unpack()
            self.lock_calls.append(session_id)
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

    def emit_prepare_for_sleep(self, *, starting: bool) -> None:
        done = threading.Event()

        def emit() -> bool:
            assert self._conn is not None
            self._conn.emit_signal(
                None,
                LOGIND_PATH,
                LOGIND_MANAGER,
                "PrepareForSleep",
                GLib.Variant("(b)", (starting,)),
            )
            self._conn.flush_sync(None)
            done.set()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, emit)
        assert done.wait(timeout=3.0)

    def last_inhibitor_released(self) -> bool:
        if not self._pipe_reads:
            return False
        r_fd = self._pipe_reads[-1]
        readable, _, _ = select.select([r_fd], [], [], 0)
        return bool(readable)

    def stop(self) -> None:
        def quit_loop() -> bool:
            self._loop.quit()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, quit_loop)
        self._thread.join(timeout=3.0)
        for fd in self._pipe_reads:
            os.close(fd)
        self._pipe_reads.clear()


def test_idle_manager_inhibits_sleep_locks_on_suspend_and_reloads_config(tmp_path: Path) -> None:
    bus_proc, sys_address = sandbox.bus_daemon()
    logind = FakeLogind(sys_address)
    try:
        idle_path = tmp_path / "home" / ".config" / "neodesk" / "idle.toml"

        def prepare(_session: Any) -> None:  # noqa: ANN401
            idle_path.write_text(
                "lock_minutes = 0\nscreen_off_minutes = 0\nsleep_minutes = 0\nlock_on_suspend = true\n",
                encoding="utf-8",
            )

        with running(
            tmp_path,
            config(QUIET),
            extra_env={"DBUS_SYSTEM_BUS_ADDRESS": sys_address},
            prepare=prepare,
        ) as shell:
            ping = shell.request("ping")
            assert isinstance(ping, dict)
            pid = ping.get("pid")
            assert isinstance(pid, int)
            assert pid > 0
            assert wait_for(lambda: len(logind.inhibits) >= 1), "IdleManager did not acquire sleep delay inhibitor"
            what, who, _why, mode = logind.inhibits[0]
            assert what == "sleep"
            assert who == "NeoDesk"
            assert mode == "delay"
            assert not logind.last_inhibitor_released(), "sleep delay inhibitor should stay held while awake"

            logind.emit_prepare_for_sleep(starting=True)
            assert wait_for(lambda: "auto" in logind.lock_calls), (
                f"expected LockSession('auto'), got {logind.lock_calls}"
            )

            # Turning off lock_on_suspend in idle.toml reloads live and drops the inhibitor fd.
            idle_path.write_text(
                "lock_minutes = 0\nscreen_off_minutes = 0\nsleep_minutes = 0\nlock_on_suspend = false\n",
                encoding="utf-8",
            )
            assert wait_for(logind.last_inhibitor_released), "IdleManager did not drop inhibitor fd after reload"
    finally:
        logind.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)
