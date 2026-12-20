# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end tests for ``neodesk-lock`` over real Wayland ``ext-session-lock-v1`` + private ``fprintd``.

Runs the compiled ``neodesk-lock`` binary inside headless Sway (which implements ``ext-session-lock-v1``) with a
private system D-Bus serving a mocked ``net.reactivated.Fprint`` service, verifying:
1. ``neodesk-lock`` acquires the session lock, claims the fingerprint device, and calls ``VerifyStart("any")``.
2. Emitting ``VerifyStatus("verify-no-match", True)`` keeps the session locked and restarts verification.
3. Emitting ``VerifyStatus("verify-match", True)`` unlocks the session, calls ``VerifyStop`` + ``Release``, and exits 0.
"""

from __future__ import annotations

import subprocess
import threading
import time
from pathlib import Path
from typing import Any

import gi
import pytest

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

from tests import cargo_target, sandbox  # noqa: E402
from tests.ui.harness import headless_sway  # noqa: E402
from tests.ui.shell_driver import wait_for  # noqa: E402

pytestmark = [pytest.mark.ui]

ROOT = Path(__file__).parents[2]
LOCK_BINARY = cargo_target.debug() / "neodesk-lock"


def _ensure_lock_built() -> None:
    """Build the ``neodesk-lock`` binary for this test module."""
    subprocess.run(
        ["cargo", "build", "--locked", "-p", "neodesk-lock", "--bin", "neodesk-lock"],  # noqa: S607
        cwd=ROOT,
        check=True,
        capture_output=True,
        timeout=300,
    )


FPRINT_BUS = "net.reactivated.Fprint"
MANAGER_PATH = "/net/reactivated/Fprint/Manager"
DEVICE_PATH = "/net/reactivated/Fprint/Device/0"
DEVICE_IFACE = "net.reactivated.Fprint.Device"

FPRINT_XML = """
<node>
  <interface name="net.reactivated.Fprint.Manager">
    <method name="GetDefaultDevice">
      <arg name="device" type="o" direction="out"/>
    </method>
  </interface>
  <interface name="net.reactivated.Fprint.Device">
    <method name="ListEnrolledFingers">
      <arg name="username" type="s" direction="in"/>
      <arg name="enrolled_fingers" type="as" direction="out"/>
    </method>
    <method name="Claim">
      <arg name="username" type="s" direction="in"/>
    </method>
    <method name="VerifyStart">
      <arg name="finger_name" type="s" direction="in"/>
    </method>
    <method name="VerifyStop"/>
    <method name="Release"/>
    <signal name="VerifyStatus">
      <arg name="result" type="s"/>
      <arg name="done" type="b"/>
    </signal>
  </interface>
</node>
"""


class FakeFprintd:
    """Private ``net.reactivated.Fprint`` mock running on its own GLib thread."""

    def __init__(self, address: str) -> None:
        self._address = address
        self.claimed: list[str] = []
        self.verify_starts: list[str] = []
        self.verify_stops = 0
        self.releases = 0
        self._context = GLib.MainContext.new()
        self._loop = GLib.MainLoop.new(self._context, False)
        self._ready = threading.Event()
        self._conn: Any = None
        self._thread = threading.Thread(target=self._run, daemon=True)
        self._thread.start()
        assert self._ready.wait(timeout=5.0), "fake fprintd did not register on private system bus"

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
            node = Gio.DBusNodeInfo.new_for_xml(FPRINT_XML)
            conn.register_object(MANAGER_PATH, node.interfaces[0], self._on_call, None, None)
            conn.register_object(DEVICE_PATH, node.interfaces[1], self._on_call, None, None)
            conn.call_sync(
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                GLib.Variant("(su)", (FPRINT_BUS, 0)),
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
        if method == "GetDefaultDevice":
            invocation.return_value(GLib.Variant("(o)", (DEVICE_PATH,)))
        elif method == "ListEnrolledFingers":
            invocation.return_value(GLib.Variant("(as)", (["right-index-finger"],)))
        elif method == "Claim":
            (username,) = params.unpack()
            self.claimed.append(username)
            invocation.return_value(None)
        elif method == "VerifyStart":
            (finger,) = params.unpack()
            self.verify_starts.append(finger)
            invocation.return_value(None)
        elif method == "VerifyStop":
            self.verify_stops += 1
            invocation.return_value(None)
        elif method == "Release":
            self.releases += 1
            invocation.return_value(None)

    def emit_verify_status(self, result: str, *, done: bool) -> None:
        finished = threading.Event()

        def emit() -> bool:
            assert self._conn is not None
            self._conn.emit_signal(
                None,
                DEVICE_PATH,
                DEVICE_IFACE,
                "VerifyStatus",
                GLib.Variant("(sb)", (result, done)),
            )
            self._conn.flush_sync(None)
            finished.set()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, emit)
        assert finished.wait(timeout=3.0)

    def stop(self) -> None:
        def quit_loop() -> bool:
            self._loop.quit()
            return False

        self._context.invoke_full(GLib.PRIORITY_DEFAULT, quit_loop)
        self._thread.join(timeout=3.0)


def test_neodesk_lock_locks_wayland_retries_mismatch_and_unlocks_on_fingerprint_match(tmp_path: Path) -> None:
    _ensure_lock_built()
    assert LOCK_BINARY.is_file(), f"missing compiled binary: {LOCK_BINARY}"
    bus_proc, sys_address = sandbox.bus_daemon()
    fprintd = FakeFprintd(sys_address)
    try:
        with headless_sway(tmp_path) as sway:
            home = tmp_path / "home"
            (home / ".config" / "neodesk").mkdir(parents=True)
            env = sway.env | {
                "HOME": str(home),
                "XDG_CONFIG_HOME": str(home / ".config"),
                "DBUS_SYSTEM_BUS_ADDRESS": sys_address,
            }
            proc = subprocess.Popen([str(LOCK_BINARY)], env=env)  # noqa: S603
            try:
                assert wait_for(lambda: len(fprintd.verify_starts) >= 1), "neodesk-lock did not start fprintd verify"
                assert len(fprintd.claimed) == 1
                assert proc.poll() is None, "neodesk-lock exited before authentication"

                # Mismatch keeps session locked and restarts VerifyStart.
                fprintd.emit_verify_status("verify-no-match", done=True)
                assert wait_for(lambda: len(fprintd.verify_starts) >= 2), "neodesk-lock did not retry after mismatch"
                time.sleep(0.15)
                assert proc.poll() is None, "neodesk-lock must stay locked after verify-no-match"

                # Match unlocks session, releases fprintd, and exits 0.
                fprintd.emit_verify_status("verify-match", done=True)
                assert proc.wait(timeout=5) == 0
                assert wait_for(lambda: fprintd.releases >= 1), "neodesk-lock did not release fprintd on unlock"
                assert fprintd.verify_stops >= 1
            finally:
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=5)
    finally:
        fprintd.stop()
        bus_proc.terminate()
        bus_proc.wait(timeout=5)
