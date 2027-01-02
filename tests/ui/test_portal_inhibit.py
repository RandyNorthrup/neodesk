# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end tests for NeoDesk's Inhibit portal, ``org.freedesktop.ScreenSaver``, and Settings Power display.

Runs the real ``neodesk-explorer`` and ``neodesk-shell`` binaries inside a private headless Sway session pointed at a
private mock ``org.freedesktop.login1`` daemon that holds real kernel pipe fds, tracks live ``BlockInhibited`` and
``ListInhibitors()``, and emits ``PropertiesChanged`` when inhibitors are acquired or closed.
"""

from __future__ import annotations

import json
import os
import select
import shutil
import socket
import subprocess
import tempfile
import threading
from pathlib import Path
from typing import Any

import gi
import pytest

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests import sandbox  # noqa: E402
from tests.ui import explorer_driver  # noqa: E402
from tests.ui.explorer_driver import explorer_built  # noqa: E402
from tests.ui.shell_driver import BINARY as SHELL_BINARY  # noqa: E402
from tests.ui.shell_driver import running, wait_for  # noqa: E402
from tests.ui.shell_goldens import CONFIG  # noqa: E402

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built", "explorer_built")]
__all__ = ["explorer_built"]

LOGIND_BUS = "org.freedesktop.login1"
LOGIND_PATH = "/org/freedesktop/login1"
LOGIND_MANAGER = "org.freedesktop.login1.Manager"
LOGIND_SESSION = "org.freedesktop.login1.Session"
SESSION_PATH = "/org/freedesktop/login1/session/c1"
PORTAL_BUS = "org.freedesktop.impl.portal.desktop.neodesk"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
INHIBIT_IFACE = "org.freedesktop.impl.portal.Inhibit"
REQUEST_IFACE = "org.freedesktop.impl.portal.Request"
SESSION_IFACE = "org.freedesktop.impl.portal.Session"
SCREENSAVER_BUS = "org.freedesktop.ScreenSaver"
SCREENSAVER_PATH = "/org/freedesktop/ScreenSaver"
SCREENSAVER_LEGACY_PATH = "/ScreenSaver"
CALL_TIMEOUT_MS = 10_000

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
    <property name="BlockInhibited" type="s" access="read"/>
    <signal name="PrepareForShutdown">
      <arg name="start" type="b"/>
    </signal>
  </interface>
</node>
"""

LOGIND_SESSION_XML = """
<node>
  <interface name="org.freedesktop.login1.Session">
    <property name="LockedHint" type="b" access="read"/>
    <method name="Lock"/>
    <signal name="Lock"/>
    <signal name="Unlock"/>
  </interface>
</node>
"""


class FakeLogind:
    """Private ``org.freedesktop.login1`` mock tracking real inhibitor pipe fds and live ``BlockInhibited``."""

    def __init__(self, address: str) -> None:
        self._address = address
        self._lock = threading.Lock()
        self._entries: list[tuple[int, str, str, str, str]] = []
        self._locked_hint = False
        self.lock_requests = 0
        self._last_block = ""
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
            mgr_node = Gio.DBusNodeInfo.new_for_xml(LOGIND_XML)
            conn.register_object(LOGIND_PATH, mgr_node.interfaces[0], self._on_call, self._on_get_prop, None)
            sess_node = Gio.DBusNodeInfo.new_for_xml(LOGIND_SESSION_XML)
            conn.register_object(
                SESSION_PATH,
                sess_node.interfaces[0],
                self._on_session_call,
                self._on_session_prop,
                None,
            )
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
            timer = GLib.timeout_source_new(40)
            timer.set_callback(self._reap_closed)
            timer.attach(self._context)
            self._ready.set()
            self._loop.run()
            timer.destroy()
            if not conn.is_closed():
                conn.close_sync(None)
        finally:
            self._context.pop_thread_default()

    def _compute_block_inhibited(self) -> str:
        tokens: list[str] = []
        for _fd, what, _who, _why, mode in self._entries:
            if mode != "block":
                continue
            for tok in what.split(":"):
                if tok and tok not in tokens:
                    tokens.append(tok)
        return ":".join(tokens)

    def _emit_block_inhibited_if_changed(self) -> None:
        now = self._compute_block_inhibited()
        if now == self._last_block or self._conn is None:
            return
        self._last_block = now
        self._conn.emit_signal(
            None,
            LOGIND_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            GLib.Variant("(sa{sv}as)", (LOGIND_MANAGER, {"BlockInhibited": GLib.Variant("s", now)}, [])),
        )
        self._conn.flush_sync(None)

    def _reap_closed(self) -> bool:
        with self._lock:
            alive: list[tuple[int, str, str, str, str]] = []
            for entry in self._entries:
                r_fd = entry[0]
                readable, _, _ = select.select([r_fd], [], [], 0)
                if readable:
                    os.close(r_fd)
                else:
                    alive.append(entry)
            self._entries = alive
            self._emit_block_inhibited_if_changed()
        return True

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
            r_fd, w_fd = os.pipe()
            with self._lock:
                self._entries.append((r_fd, what, who, why, mode))
                self._emit_block_inhibited_if_changed()
            fd_list = Gio.UnixFDList.new_from_array([w_fd])
            invocation.return_value_with_unix_fd_list(GLib.Variant("(h)", (0,)), fd_list)
        elif method == "ListInhibitors":
            with self._lock:
                self._reap_closed_locked()
                items = [(what, who, why, mode, 1000, 1234) for _fd, what, who, why, mode in self._entries]
            invocation.return_value(GLib.Variant("(a(ssssuu))", (items,)))

    def _reap_closed_locked(self) -> None:
        alive: list[tuple[int, str, str, str, str]] = []
        for entry in self._entries:
            r_fd = entry[0]
            readable, _, _ = select.select([r_fd], [], [], 0)
            if readable:
                os.close(r_fd)
            else:
                alive.append(entry)
        self._entries = alive
        self._emit_block_inhibited_if_changed()

    def _on_get_prop(
        self,
        _conn: Any,  # noqa: ANN401
        _sender: str,
        _path: str,
        _iface: str,
        prop: str,
    ) -> GLib.Variant:
        assert prop == "BlockInhibited"
        with self._lock:
            self._reap_closed_locked()
            return GLib.Variant("s", self._compute_block_inhibited())

    def _on_session_call(
        self,
        _conn: Any,  # noqa: ANN401
        _sender: str,
        _path: str,
        _iface: str,
        method: str,
        _params: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        if method == "Lock":
            self.lock_requests += 1  # as logind: the hint changes when a lock screen says so, not before
            invocation.return_value(None)

    def _on_session_prop(
        self,
        _conn: Any,  # noqa: ANN401
        _sender: str,
        _path: str,
        _iface: str,
        prop: str,
    ) -> GLib.Variant:
        assert prop == "LockedHint"
        return GLib.Variant("b", self._locked_hint)

    def set_locked(self, *, locked: bool) -> None:
        done = threading.Event()

        def emit() -> bool:
            self._locked_hint = locked
            assert self._conn is not None
            self._conn.emit_signal(
                None,
                SESSION_PATH,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                GLib.Variant("(sa{sv}as)", (LOGIND_SESSION, {"LockedHint": GLib.Variant("b", locked)}, [])),
            )
            self._conn.flush_sync(None)
            done.set()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, emit)
        assert done.wait(timeout=3.0)

    def blocked_by_apps(self) -> str:
        """What is blocked, without the power button that the desktop handles for the whole session (#447)."""
        with self._lock:
            self._reap_closed_locked()
            what = self._compute_block_inhibited()
        return ":".join(token for token in what.split(":") if token != "handle-power-key")

    def active_entries(self) -> list[tuple[str, str, str, str]]:
        with self._lock:
            self._reap_closed_locked()
            return [(what, who, why, mode) for _fd, what, who, why, mode in self._entries]

    def stop(self) -> None:
        def quit_loop() -> bool:
            self._loop.quit()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, quit_loop)
        self._thread.join(timeout=3.0)
        with self._lock:
            for r_fd, *_ in self._entries:
                os.close(r_fd)
            self._entries.clear()


def _connect_bus(address: str) -> Gio.DBusConnection:
    return Gio.DBusConnection.new_for_address_sync(
        address,
        Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
        None,
        None,
    )


def _has_owner(bus: Gio.DBusConnection, name: str) -> bool:
    reply = bus.call_sync(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        GLib.Variant("(s)", (name,)),
        GLib.VariantType("(b)"),
        Gio.DBusCallFlags.NONE,
        CALL_TIMEOUT_MS,
        None,
    )
    return bool(reply.unpack()[0])


class FakeNeoDeskComp:
    """Minimal Unix-socket mock of ``neodesk-comp`` control + event sockets."""

    def __init__(self, control_path: Path, events_path: Path) -> None:
        self.control_path = control_path
        self.events_path = events_path
        self.activity_calls = 0
        self._locked = False
        self._idle_inhibitors: list[dict[str, str]] = []
        self._lock = threading.Lock()
        self._stop = threading.Event()
        self._event_clients: list[socket.socket] = []

        self._ctrl_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._ctrl_sock.bind(str(control_path))
        self._ctrl_sock.listen(8)
        self._ctrl_sock.settimeout(0.1)

        self._ev_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._ev_sock.bind(str(events_path))
        self._ev_sock.listen(8)
        self._ev_sock.settimeout(0.1)

        self._ctrl_thread = threading.Thread(target=self._serve_ctrl, daemon=True)
        self._ev_thread = threading.Thread(target=self._serve_events, daemon=True)
        self._ctrl_thread.start()
        self._ev_thread.start()

    def _reply(self, cmd: str | None) -> dict[str, Any]:
        with self._lock:
            if cmd == "lock_state":
                return {
                    "status": "lock_state",
                    "locked": self._locked,
                    "lock_client_alive": self._locked,
                }
            if cmd == "notify_user_activity":
                self.activity_calls += 1
                return {"status": "ok"}
            if cmd == "ping":
                return {
                    "status": "pong",
                    "compositor": "neodesk-comp",
                    "protocol": 1,
                    "active_workspace": "1",
                    "locked": self._locked,
                }
            if cmd == "idle_inhibitors":
                return {"status": "idle_inhibitors", "inhibitors": list(self._idle_inhibitors)}
        static_replies: dict[str, dict[str, Any]] = {
            "monitors": {"status": "monitors", "monitors": []},
            "windows": {"status": "windows", "windows": []},
            "workspaces": {"status": "workspaces", "workspaces": [], "active": "1"},
        }
        if cmd in static_replies:
            return static_replies[cmd]
        return {"status": "error", "message": f"unsupported test cmd: {cmd}"}

    def _serve_ctrl(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._ctrl_sock.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            with conn:
                data = b""
                while b"\n" not in data:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    data += chunk
                if not data:
                    continue
                req = json.loads(data.decode("utf-8"))
                reply = self._reply(req.get("cmd"))
                conn.sendall((json.dumps(reply) + "\n").encode("utf-8"))

    def _serve_events(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._ev_sock.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            with self._lock:
                self._event_clients.append(conn)

    def has_event_subscriber(self) -> bool:
        with self._lock:
            return bool(self._event_clients)

    def emit_lock_changed(self, *, locked: bool) -> None:
        payload = (json.dumps({"event": "lock_changed", "locked": locked}) + "\n").encode("utf-8")
        with self._lock:
            self._locked = locked
            self._broadcast_locked(payload)

    def set_idle_inhibitors(self, items: list[dict[str, str]], *, event: dict[str, Any] | None = None) -> None:
        payload = (json.dumps(event or {"event": "idle_inhibitors_changed"}) + "\n").encode("utf-8")
        with self._lock:
            self._idle_inhibitors = list(items)
            self._broadcast_locked(payload)

    def _broadcast_locked(self, payload: bytes) -> None:
        alive: list[socket.socket] = []
        for client in self._event_clients:
            try:
                client.sendall(payload)
                alive.append(client)
            except OSError:
                client.close()
        self._event_clients = alive

    def stop(self) -> None:
        self._stop.set()
        self._ctrl_sock.close()
        self._ev_sock.close()
        self._ctrl_thread.join(timeout=3.0)
        self._ev_thread.join(timeout=3.0)
        with self._lock:
            for client in self._event_clients:
                client.close()
            self._event_clients.clear()


def test_portal_inhibit_screensaver_create_monitor_and_settings_power(tmp_path: Path) -> None:
    """Inhibit portal, CreateMonitor, org.freedesktop.ScreenSaver, and Settings Power all stay live and accurate."""
    bus_proc, sys_address = sandbox.bus_daemon()
    logind = FakeLogind(sys_address)
    sock_dir = Path(tempfile.mkdtemp(prefix="ndc-"))
    fake_comp: FakeNeoDeskComp | None = None
    explorer_proc: subprocess.Popen[bytes] | None = None
    try:
        fake_comp = FakeNeoDeskComp(sock_dir / "comp.sock", sock_dir / "ev.sock")
        with running(
            tmp_path,
            CONFIG,
            command=[str(SHELL_BINARY)],
            extra_env={"DBUS_SYSTEM_BUS_ADDRESS": sys_address, "XDG_SESSION_ID": "c1"},
        ) as shell:
            assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
            explorer_env = {
                **shell.env,
                "NEODESK_COMP_SOCKET": str(fake_comp.control_path),
                "NEODESK_COMP_EVENTS_SOCKET": str(fake_comp.events_path),
            }
            explorer_proc = subprocess.Popen(  # noqa: S603 - launching freshly built local binary
                [str(explorer_driver.BINARY)],
                env=explorer_env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            session_bus = _connect_bus(shell.env["DBUS_SESSION_BUS_ADDRESS"])
            try:
                assert wait_for(lambda: _has_owner(session_bus, PORTAL_BUS)), "portal bus name never owned"
                assert wait_for(lambda: _has_owner(session_bus, SCREENSAVER_BUS)), "ScreenSaver bus name never owned"
                assert wait_for(fake_comp.has_event_subscriber), "portal never subscribed to compositor lock events"

                # 1. Portal Inhibit(12 = suspend|idle) acquires real logind block inhibitor and releases on Close().
                req_handle = "/org/freedesktop/portal/desktop/request/test/inh1"
                session_bus.call_sync(
                    PORTAL_BUS,
                    PORTAL_PATH,
                    INHIBIT_IFACE,
                    "Inhibit",
                    GLib.Variant(
                        "(ossua{sv})",
                        (req_handle, "org.example.Copier", "", 12, {"reason": GLib.Variant("s", "Copying files")}),
                    ),
                    None,
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                )
                assert set(logind.blocked_by_apps().split(":")) == {"sleep", "idle"}
                assert ("sleep:idle", "org.example.Copier", "Copying files", "block") in logind.active_entries()

                session_bus.call_sync(
                    PORTAL_BUS,
                    req_handle,
                    REQUEST_IFACE,
                    "Close",
                    None,
                    None,
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                )
                assert wait_for(lambda: logind.blocked_by_apps() == ""), "Request.Close did not release inhibitor fd"

                # 2. Portal Inhibit caller crash/disconnect automatically releases its logind fd.
                ephemeral = _connect_bus(shell.env["DBUS_SESSION_BUS_ADDRESS"])
                ephemeral.call_sync(
                    PORTAL_BUS,
                    PORTAL_PATH,
                    INHIBIT_IFACE,
                    "Inhibit",
                    GLib.Variant(
                        "(ossua{sv})",
                        (
                            "/org/freedesktop/portal/desktop/request/test/inh_crash",
                            "org.example.Ephemeral",
                            "",
                            8,
                            {"reason": GLib.Variant("s", "Temp idle lock")},
                        ),
                    ),
                    None,
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                )
                assert logind.blocked_by_apps() == "idle"
                ephemeral.close_sync(None)
                assert wait_for(lambda: logind.blocked_by_apps() == ""), "caller disconnect did not drop portal fd"

                # 3. CreateMonitor succeeds, emits StateChanged on lock toggle, and honors QueryEndResponse/Close.
                states_seen: list[dict[str, Any]] = []
                state_event = threading.Event()
                mon_ctx = GLib.MainContext.new()
                mon_loop = GLib.MainLoop.new(mon_ctx, False)
                mon_ready = threading.Event()

                def monitor_worker() -> None:
                    mon_ctx.push_thread_default()
                    try:
                        mon_bus = _connect_bus(shell.env["DBUS_SESSION_BUS_ADDRESS"])
                        sess_handle = "/org/freedesktop/portal/desktop/session/test/mon1"

                        def on_state(
                            _c: Any,  # noqa: ANN401
                            _sender: str | None,
                            _path: str,
                            _iface: str,
                            _sig: str,
                            params: GLib.Variant,
                        ) -> None:
                            s_path, state_dict = params.unpack()
                            if s_path == sess_handle:
                                states_seen.append(dict(state_dict))
                                state_event.set()

                        mon_bus.signal_subscribe(
                            PORTAL_BUS,
                            INHIBIT_IFACE,
                            "StateChanged",
                            PORTAL_PATH,
                            None,
                            Gio.DBusSignalFlags.NONE,
                            on_state,
                        )
                        mon_reply = mon_bus.call_sync(
                            PORTAL_BUS,
                            PORTAL_PATH,
                            INHIBIT_IFACE,
                            "CreateMonitor",
                            GLib.Variant(
                                "(ooss)",
                                (
                                    "/org/freedesktop/portal/desktop/request/test/monreq1",
                                    sess_handle,
                                    "org.example.App",
                                    "",
                                ),
                            ),
                            GLib.VariantType("(u)"),
                            Gio.DBusCallFlags.NONE,
                            CALL_TIMEOUT_MS,
                            None,
                        )
                        assert mon_reply.unpack() == (0,)
                        mon_bus.call_sync(
                            PORTAL_BUS,
                            PORTAL_PATH,
                            INHIBIT_IFACE,
                            "QueryEndResponse",
                            GLib.Variant("(o)", (sess_handle,)),
                            None,
                            Gio.DBusCallFlags.NONE,
                            CALL_TIMEOUT_MS,
                            None,
                        )
                        mon_ready.set()
                        mon_loop.run()
                        mon_bus.call_sync(
                            PORTAL_BUS,
                            sess_handle,
                            SESSION_IFACE,
                            "Close",
                            None,
                            None,
                            Gio.DBusCallFlags.NONE,
                            CALL_TIMEOUT_MS,
                            None,
                        )
                        mon_bus.close_sync(None)
                    finally:
                        mon_ctx.pop_thread_default()

                mon_thread = threading.Thread(target=monitor_worker, daemon=True)
                mon_thread.start()
                assert mon_ready.wait(timeout=5.0), "CreateMonitor did not complete"
                assert state_event.wait(timeout=5.0), "initial StateChanged never emitted"
                assert states_seen[0]["screensaver-active"] is False
                assert states_seen[0]["session-state"] == 1

                def latest_state() -> dict[str, Any]:
                    return states_seen[-1]

                state_event.clear()
                logind.set_locked(locked=True)
                assert state_event.wait(timeout=5.0), "locked StateChanged never emitted"
                assert latest_state()["screensaver-active"] is True

                # Real compositor unlock (Event::LockChanged { locked: false }) clears lock state
                # even when logind never emits Unlock / LockedHint=false.
                state_event.clear()
                fake_comp.emit_lock_changed(locked=False)
                assert state_event.wait(timeout=5.0), "compositor unlock StateChanged never emitted"
                assert latest_state()["screensaver-active"] is False

                # Compositor-initiated lock and unlock also drive GetActive and StateChanged directly.
                state_event.clear()
                fake_comp.emit_lock_changed(locked=True)
                assert state_event.wait(timeout=5.0), "compositor lock StateChanged never emitted"
                assert latest_state()["screensaver-active"] is True
                (active_when_locked,) = session_bus.call_sync(
                    SCREENSAVER_BUS,
                    SCREENSAVER_PATH,
                    SCREENSAVER_BUS,
                    "GetActive",
                    None,
                    GLib.VariantType("(b)"),
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                ).unpack()
                assert active_when_locked is True

                state_event.clear()
                fake_comp.emit_lock_changed(locked=False)
                assert state_event.wait(timeout=5.0), "second compositor unlock StateChanged never emitted"
                assert latest_state()["screensaver-active"] is False
                (active_secs,) = session_bus.call_sync(
                    SCREENSAVER_BUS,
                    SCREENSAVER_PATH,
                    SCREENSAVER_BUS,
                    "GetActiveTime",
                    None,
                    GLib.VariantType("(u)"),
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                ).unpack()
                assert active_secs == 0
                logind.set_locked(locked=False)

                def _stop_mon() -> bool:
                    mon_loop.quit()
                    return False

                mon_ctx.invoke_full(GLib.PRIORITY_DEFAULT, _stop_mon)
                mon_thread.join(timeout=5.0)

                # 4. org.freedesktop.ScreenSaver on both /org/freedesktop/ScreenSaver and /ScreenSaver.
                (cookie,) = session_bus.call_sync(
                    SCREENSAVER_BUS,
                    SCREENSAVER_PATH,
                    SCREENSAVER_BUS,
                    "Inhibit",
                    GLib.Variant("(ss)", ("VLC", "Playing video")),
                    GLib.VariantType("(u)"),
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                ).unpack()
                assert cookie > 0
                assert logind.blocked_by_apps() == "idle"
                assert ("idle", "VLC", "Playing video", "block") in logind.active_entries()

                # SimulateUserActivity forwards NotifyUserActivity to neodesk-comp and GetActive returns False.
                before_activity = fake_comp.activity_calls
                session_bus.call_sync(
                    SCREENSAVER_BUS,
                    SCREENSAVER_PATH,
                    SCREENSAVER_BUS,
                    "SimulateUserActivity",
                    None,
                    None,
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                )
                assert fake_comp.activity_calls == before_activity + 1, (
                    "SimulateUserActivity did not forward NotifyUserActivity to neodesk-comp"
                )
                (active_flag,) = session_bus.call_sync(
                    SCREENSAVER_BUS,
                    SCREENSAVER_PATH,
                    SCREENSAVER_BUS,
                    "GetActive",
                    None,
                    GLib.VariantType("(b)"),
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                ).unpack()
                assert active_flag is False

                # Cross-sender UnInhibit is refused with standard org.freedesktop.DBus.Error.InvalidArgs.
                other_bus = _connect_bus(shell.env["DBUS_SESSION_BUS_ADDRESS"])
                try:
                    with pytest.raises(GLib.Error) as uninhibit_err:
                        other_bus.call_sync(
                            SCREENSAVER_BUS,
                            SCREENSAVER_PATH,
                            SCREENSAVER_BUS,
                            "UnInhibit",
                            GLib.Variant("(u)", (cookie,)),
                            None,
                            Gio.DBusCallFlags.NONE,
                            CALL_TIMEOUT_MS,
                            None,
                        )
                    assert "org.freedesktop.DBus.Error.InvalidArgs" in str(uninhibit_err.value), (
                        f"expected DBusError.InvalidArgs, got {uninhibit_err.value}"
                    )

                    # ScreenSaver.Lock requests lock from logind without falsely marking active if lock never confirms.
                    session_bus.call_sync(
                        SCREENSAVER_BUS,
                        SCREENSAVER_PATH,
                        SCREENSAVER_BUS,
                        "Lock",
                        None,
                        None,
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    )
                    assert wait_for(lambda: logind.lock_requests == 1), "logind was not asked to lock the session"
                    (active_after_request,) = session_bus.call_sync(
                        SCREENSAVER_BUS,
                        SCREENSAVER_PATH,
                        SCREENSAVER_BUS,
                        "GetActive",
                        None,
                        GLib.VariantType("(b)"),
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    ).unpack()
                    assert active_after_request is False, "Lock request alone must not latch GetActive=True"

                    # 5. Settings -> Power shows the live inhibiting app, updates changed reasons
                    # while keeping the same app label, and hides it on release!
                    shell.request("settings", page="power")
                    assert wait_for(lambda: bool(shell.showing("VLC", "label"))), (
                        f"Settings Power did not display inhibiting app VLC: {shell.tree()}"
                    )
                    assert wait_for(lambda: bool(shell.showing("Playing video", "label"))), (
                        "Settings Power did not display VLC reason"
                    )

                    # Change VLC's reasons while keeping label set ["VLC"] unchanged (adding a sleep
                    # inhibitor changes BlockInhibited idle -> idle:sleep so Settings refreshes live).
                    vlc_sleep_req = "/org/freedesktop/portal/desktop/request/test/vlc_sleep"
                    session_bus.call_sync(
                        PORTAL_BUS,
                        PORTAL_PATH,
                        INHIBIT_IFACE,
                        "Inhibit",
                        GLib.Variant(
                            "(ossua{sv})",
                            (vlc_sleep_req, "VLC", "", 4, {"reason": GLib.Variant("s", "Streaming live")}),
                        ),
                        None,
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    )
                    assert wait_for(lambda: bool(shell.showing("Playing video · Streaming live", "label"))), (
                        "Settings Power retained stale reason when VLC added a second inhibitor"
                    )
                    session_bus.call_sync(
                        SCREENSAVER_BUS,
                        SCREENSAVER_PATH,
                        SCREENSAVER_BUS,
                        "UnInhibit",
                        GLib.Variant("(u)", (cookie,)),
                        None,
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    )
                    assert wait_for(lambda: bool(shell.showing("Streaming live", "label"))), (
                        "Settings Power retained stale reason after VLC released its first inhibitor"
                    )

                    # Release VLC's remaining inhibitor and verify Settings Power live-updates to hide it.
                    session_bus.call_sync(
                        PORTAL_BUS,
                        vlc_sleep_req,
                        REQUEST_IFACE,
                        "Close",
                        None,
                        None,
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    )
                    assert wait_for(lambda: logind.blocked_by_apps() == ""), "UnInhibit did not drop inhibitor fd"
                    assert wait_for(lambda: not shell.showing("VLC", "label")), (
                        "Settings Power did not hide VLC after UnInhibit"
                    )

                    # Legacy /ScreenSaver path also works and cleans up on caller crash/disconnect.
                    (legacy_cookie,) = other_bus.call_sync(
                        SCREENSAVER_BUS,
                        SCREENSAVER_LEGACY_PATH,
                        SCREENSAVER_BUS,
                        "Inhibit",
                        GLib.Variant("(ss)", ("Steam", "Playing a game")),
                        GLib.VariantType("(u)"),
                        Gio.DBusCallFlags.NONE,
                        CALL_TIMEOUT_MS,
                        None,
                    ).unpack()
                    assert legacy_cookie > 0
                    assert logind.blocked_by_apps() == "idle"
                finally:
                    other_bus.close_sync(None)
                assert wait_for(lambda: logind.blocked_by_apps() == ""), (
                    "legacy /ScreenSaver disconnect did not drop inhibitor fd"
                )
            finally:
                session_bus.close_sync(None)
    finally:
        if explorer_proc is not None:
            explorer_proc.terminate()
            try:
                explorer_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                explorer_proc.kill()
        if fake_comp is not None:
            fake_comp.stop()
        shutil.rmtree(sock_dir, ignore_errors=True)
        logind.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)


def test_settings_power_lists_wayland_and_game_mode_inhibitors_live(tmp_path: Path) -> None:
    """Settings -> Power merges compositor Wayland idle inhibitors and Game Mode with logind inhibitors live."""
    bus_proc, sys_address = sandbox.bus_daemon()
    logind = FakeLogind(sys_address)
    sock_dir = Path(tempfile.mkdtemp(prefix="ndc-"))
    fake_comp: FakeNeoDeskComp | None = None
    try:
        fake_comp = FakeNeoDeskComp(sock_dir / "comp.sock", sock_dir / "ev.sock")
        with running(
            tmp_path,
            CONFIG,
            command=[str(SHELL_BINARY)],
            extra_env={
                "DBUS_SYSTEM_BUS_ADDRESS": sys_address,
                "XDG_SESSION_ID": "c1",
                "NEODESK_COMP_SOCKET": str(fake_comp.control_path),
                "NEODESK_COMP_EVENTS_SOCKET": str(fake_comp.events_path),
            },
        ) as shell:
            assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))
            assert wait_for(fake_comp.has_event_subscriber), "Settings did not subscribe to neodesk-comp events"

            shell.request("settings", page="power")
            assert wait_for(lambda: bool(shell.showing("Keep awake", "label")))

            # Wayland-only inhibitor (e.g. mpv / SDL game) appears live with "Keeping screen on".
            fake_comp.set_idle_inhibitors(
                [{"app_id": "steam_app_1145360", "title": "Hades", "reason": ""}],
            )
            assert wait_for(lambda: bool(shell.showing("Hades", "label"))), (
                f"Settings Power did not display Wayland inhibitor Hades: {shell.tree()}"
            )
            assert wait_for(lambda: bool(shell.showing("Keeping screen on", "label"))), (
                "Settings Power did not show 'Keeping screen on' for Wayland inhibitor"
            )

            # Game Mode appears live via Event::GameModeChanged.
            fake_comp.set_idle_inhibitors(
                [
                    {"app_id": "steam_app_1145360", "title": "Hades", "reason": ""},
                    {"app_id": "", "title": "Game Mode", "reason": "Keeping screen on"},
                ],
                event={"event": "game_mode_changed", "enabled": True},
            )
            assert wait_for(lambda: bool(shell.showing("Game Mode", "label"))), (
                "Settings Power did not display Game Mode live"
            )

            # Clearing compositor inhibitors hides both rows live.
            fake_comp.set_idle_inhibitors([], event={"event": "idle_inhibitors_changed"})
            assert wait_for(lambda: not shell.showing("Hades", "label")), (
                "Settings Power did not hide Hades when surface stopped inhibiting"
            )
            assert wait_for(lambda: not shell.showing("Game Mode", "label")), (
                "Settings Power did not hide Game Mode when disabled"
            )
    finally:
        if fake_comp is not None:
            fake_comp.stop()
        shutil.rmtree(sock_dir, ignore_errors=True)
        logind.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)
