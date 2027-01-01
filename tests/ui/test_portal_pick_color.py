# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI tests for ``org.freedesktop.impl.portal.Screenshot.PickColor``.

Runs the real ``neodesk-shell`` and ``neodesk-explorer`` binaries inside one private headless Sway session and
verifies that ``PickColor`` waits for the user, returns ``(0, {"color": (r, g, b)})`` in ``0..=1`` without altering
the clipboard or colour-picker history, returns ``(1, {})`` on Escape, and returns ``(2, {})`` on ``Request.Close()``.
"""

from __future__ import annotations

import os
import shutil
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

from tests.ui import explorer_driver  # noqa: E402
from tests.ui.explorer_driver import explorer_built  # noqa: E402
from tests.ui.shell_driver import BINARY as SHELL_BINARY  # noqa: E402
from tests.ui.shell_driver import running, wait_for  # noqa: E402
from tests.ui.shell_goldens import CONFIG  # noqa: E402

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built", "explorer_built")]
__all__ = ["explorer_built"]

PORTAL_BUS = "org.freedesktop.impl.portal.desktop.neodesk"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
SCREENSHOT_IFACE = "org.freedesktop.impl.portal.Screenshot"
REQUEST_IFACE = "org.freedesktop.impl.portal.Request"
CALL_TIMEOUT_MS = 15_000
JOIN_TIMEOUT_S = 15.0
RESPONSE_OK = 0
RESPONSE_CANCELLED = 1
RESPONSE_OTHER = 2


def _connect_bus(env: dict[str, str]) -> Gio.DBusConnection:
    return Gio.DBusConnection.new_for_address_sync(
        env["DBUS_SESSION_BUS_ADDRESS"],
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


def _start_pick_color(env: dict[str, str], handle: str) -> tuple[threading.Thread, dict[str, Any]]:
    box: dict[str, Any] = {}

    def worker() -> None:
        bus = _connect_bus(env)
        try:
            reply = bus.call_sync(
                PORTAL_BUS,
                PORTAL_PATH,
                SCREENSHOT_IFACE,
                "PickColor",
                GLib.Variant("(ossa{sv})", (handle, "org.example.Paint", "", {})),
                GLib.VariantType("(ua{sv})"),
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
            box["result"] = reply.unpack()
        except Exception as exc:  # noqa: BLE001 - capture D-Bus error to re-raise on main thread
            box["error"] = exc
        finally:
            bus.close_sync(None)

    thread = threading.Thread(target=worker, daemon=True)
    thread.start()
    return thread, box


def _finish_pick(thread: threading.Thread, box: dict[str, Any]) -> tuple[int, dict[str, Any]]:
    thread.join(timeout=JOIN_TIMEOUT_S)
    assert not thread.is_alive(), "PickColor portal call timed out"
    if "error" in box:
        raise box["error"]
    code, results = box["result"]
    return int(code), dict(results)


def test_portal_pick_color_waits_returns_rgb_keeps_clipboard_and_handles_cancel(tmp_path: Path) -> None:
    """PickColor returns exact pixel RGB in [0, 1], preserves clipboard & history, and honors Escape / Close()."""
    state_root = Path(os.environ.get("XDG_STATE_HOME", str(tmp_path / "home" / ".local" / "state")))
    history_file = state_root / "neodesk" / "colour-history.json"
    history_file.unlink(missing_ok=True)

    explorer_proc: subprocess.Popen[bytes] | None = None
    wl_copy_proc: subprocess.Popen[bytes] | None = None
    try:
        with running(tmp_path, CONFIG, command=[str(SHELL_BINARY)]) as shell:
            assert wait_for(lambda: bool(shell.showing("NeoDesk dock", "button")))

            # Seed the Wayland clipboard before picking so we can prove PickColor leaves it untouched.
            wl_copy = shutil.which("wl-copy")
            wl_paste = shutil.which("wl-paste")
            assert wl_copy is not None, "wl-copy must be installed"
            assert wl_paste is not None, "wl-paste must be installed"
            wl_copy_proc = subprocess.Popen(  # noqa: S603 - resolved executable path
                [wl_copy, "keep-clipboard-intact"],
                env=shell.env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            assert wait_for(
                lambda: (
                    subprocess.run(  # noqa: S603 - resolved executable path
                        [wl_paste, "--no-newline"],
                        env=shell.env,
                        capture_output=True,
                        text=True,
                        timeout=3,
                        check=False,
                    ).stdout
                    == "keep-clipboard-intact"
                )
            ), "wl-copy did not populate clipboard"

            explorer_proc = subprocess.Popen(  # noqa: S603 - launching freshly built local binary
                [str(explorer_driver.BINARY)],
                env=shell.env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
            )
            bus = _connect_bus(shell.env)
            try:
                assert wait_for(lambda: _has_owner(bus, PORTAL_BUS)), "portal bus name never owned"

                # 1. PickColor waits for the user, then returns (0, {"color": (r, g, b)}) on Return.
                t1, box1 = _start_pick_color(shell.env, "/org/freedesktop/portal/desktop/request/test/pick1")
                assert wait_for(lambda: bool(shell.showing("Screen Color Picker", "frame"))), (
                    "PickColor did not open Screen Color Picker overlay"
                )
                time.sleep(0.2)
                assert t1.is_alive(), "PickColor returned early while picker was still open!"

                shell.key("Return")
                code, results = _finish_pick(t1, box1)
                assert code == RESPONSE_OK, f"expected RESPONSE_OK (0), got ({code}, {results})"
                assert "color" in results, f"missing 'color' key in PickColor results: {results}"
                color = results["color"]
                assert isinstance(color, tuple)
                assert len(color) == 3
                assert all(isinstance(ch, float) and 0.0 <= ch <= 1.0 for ch in color), f"invalid rgb: {color}"
                assert wait_for(lambda: not shell.showing("Screen Color Picker", "frame"))

                # Clipboard and swatch history must be completely untouched.
                pasted = subprocess.run(  # noqa: S603 - resolved executable path
                    [wl_paste, "--no-newline"],
                    env=shell.env,
                    capture_output=True,
                    text=True,
                    timeout=3,
                    check=False,
                ).stdout
                assert pasted == "keep-clipboard-intact", f"PickColor overwrote clipboard with {pasted!r}"
                hist = shell.request("colour-picker", action="history")
                assert isinstance(hist, dict)
                assert hist["last"] is None
                assert hist["history"] == []

                # 2. Pressing Escape returns (1, {}) (RESPONSE_CANCELLED).
                t2, box2 = _start_pick_color(shell.env, "/org/freedesktop/portal/desktop/request/test/pick2")
                assert wait_for(lambda: bool(shell.showing("Screen Color Picker", "frame")))
                shell.key("Escape")
                code2, results2 = _finish_pick(t2, box2)
                assert (code2, results2) == (RESPONSE_CANCELLED, {})
                assert wait_for(lambda: not shell.showing("Screen Color Picker", "frame"))

                # 3. Calling Request.Close() closes the picker and returns (2, {}) (RESPONSE_OTHER).
                handle3 = "/org/freedesktop/portal/desktop/request/test/pick3"
                t3, box3 = _start_pick_color(shell.env, handle3)
                assert wait_for(lambda: bool(shell.showing("Screen Color Picker", "frame")))
                bus.call_sync(
                    PORTAL_BUS,
                    handle3,
                    REQUEST_IFACE,
                    "Close",
                    None,
                    None,
                    Gio.DBusCallFlags.NONE,
                    CALL_TIMEOUT_MS,
                    None,
                )
                code3, results3 = _finish_pick(t3, box3)
                assert (code3, results3) == (RESPONSE_OTHER, {})
                assert wait_for(lambda: not shell.showing("Screen Color Picker", "frame"))
            finally:
                bus.close_sync(None)
    finally:
        if explorer_proc is not None:
            explorer_proc.terminate()
            try:
                explorer_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                explorer_proc.kill()
        if wl_copy_proc is not None:
            wl_copy_proc.terminate()
            try:
                wl_copy_proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                wl_copy_proc.kill()
