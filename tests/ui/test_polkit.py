# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI and D-Bus tests for NeoDesk's native Polkit authentication agent (Phase 1B).

Starts a private system bus with a minimal ``org.freedesktop.PolicyKit1`` authority mock, launches the real
``neodesk-shell`` binary in headless Sway, verifies automatic ``RegisterAuthenticationAgent`` registration,
drives ``BeginAuthentication`` -> frosted-glass modal -> Escape/Cancel -> ``Error.Cancelled``, and verifies
authority-initiated ``CancelAuthentication(cookie)``.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from pathlib import Path

import dbus
import pytest

from tests import sandbox
from tests.ui.shell_driver import name_of, running, wait_for
from tests.ui.test_shell_dock import QUIET, REDUCED, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

AGENT_PATH = "/org/neodesk/PolicyKit1/AuthenticationAgent"
AGENT_IFACE = "org.freedesktop.PolicyKit1.AuthenticationAgent"
ERROR_CANCELLED = "org.freedesktop.PolicyKit1.Error.Cancelled"

AUTHORITY_SCRIPT = r"""
import json, sys, dbus, dbus.service, dbus.mainloop.glib
from gi.repository import GLib

dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
bus = dbus.bus.BusConnection(sys.argv[1])
name = dbus.service.BusName("org.freedesktop.PolicyKit1", bus)

class Authority(dbus.service.Object):
    @dbus.service.method(
        "org.freedesktop.PolicyKit1.Authority",
        in_signature="(sa{sv})ss",
        out_signature="",
        sender_keyword="sender",
    )
    def RegisterAuthenticationAgent(self, subject, locale, object_path, sender=None):
        msg = {"event": "registered", "sender": str(sender), "path": str(object_path), "kind": str(subject[0])}
        print(json.dumps(msg), flush=True)

    @dbus.service.method(
        "org.freedesktop.PolicyKit1.Authority",
        in_signature="(sa{sv})s",
        out_signature="",
        sender_keyword="sender",
    )
    def UnregisterAuthenticationAgent(self, subject, object_path, sender=None):
        print(json.dumps({"event": "unregistered", "sender": str(sender), "path": str(object_path)}), flush=True)

Authority(bus, "/org/freedesktop/PolicyKit1/Authority")
print(json.dumps({"event": "ready"}), flush=True)
GLib.MainLoop().run()
"""

BEGIN_AUTH_SCRIPT = r"""
import json, sys, dbus
bus = dbus.bus.BusConnection(sys.argv[1])
sender, action_id, message, cookie, uid = sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5], int(sys.argv[6])
path = "/org/neodesk/PolicyKit1/AuthenticationAgent"
iface = "org.freedesktop.PolicyKit1.AuthenticationAgent"
agent = dbus.Interface(bus.get_object(sender, path), iface)
uid_dict = dbus.Dictionary({"uid": dbus.UInt32(uid)}, signature="sv")
identities = dbus.Array([("unix-user", uid_dict)], signature="(sa{sv})")
details = dbus.Dictionary({"program": "/usr/lib/neodesk/neodesk-helper"}, signature="ss")
try:
    agent.BeginAuthentication(action_id, message, "dialog-password", details, cookie, identities, timeout=20)
    print(json.dumps({"ok": True}), flush=True)
except dbus.DBusException as exc:
    print(json.dumps({"ok": False, "error": exc.get_dbus_name(), "msg": str(exc)}), flush=True)
"""


def test_polkit_agent_registers_shows_modal_and_handles_user_and_authority_cancel(tmp_path: Path) -> None:
    bus_proc, sys_address = sandbox.bus_daemon()
    authority = subprocess.Popen(  # noqa: S603 - test authority on private system bus
        [sys.executable, "-c", AUTHORITY_SCRIPT, sys_address],
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        assert authority.stdout is not None
        ready = json.loads(authority.stdout.readline())
        assert ready == {"event": "ready"}

        cfg = config(QUIET, REDUCED)
        with running(tmp_path, cfg, extra_env={"DBUS_SYSTEM_BUS_ADDRESS": sys_address}) as shell:
            reg = json.loads(authority.stdout.readline())
            assert reg["event"] == "registered"
            assert reg["path"] == AGENT_PATH
            sender = str(reg["sender"])

            # 1. BeginAuthentication opens frosted-glass modal; Escape cancels with Error.Cancelled.
            caller = subprocess.Popen(  # noqa: S603 - test caller on private system bus
                [
                    sys.executable,
                    "-c",
                    BEGIN_AUTH_SCRIPT,
                    sys_address,
                    sender,
                    "org.neodesk.helper.run",
                    "Authentication is required to update system settings",
                    "cookie-escape-1",
                    str(os.getuid()),
                ],
                stdout=subprocess.PIPE,
                text=True,
            )
            try:
                assert wait_for(
                    lambda: any("Authentication required" in name_of(n) for n in shell.tree() if n["showing"])
                ), "Polkit modal opened"
                assert any(
                    "Authentication is required to update system settings" in name_of(n)
                    for n in shell.tree()
                    if n["showing"]
                )
                assert any("org.neodesk.helper.run" in name_of(n) for n in shell.tree() if n["showing"])
                assert shell.showing("Cancel", "button")
                assert shell.showing("Authenticate", "button")

                shell.key("Escape")
                out, _ = caller.communicate(timeout=10)
                result = json.loads(out.strip())
                assert result["ok"] is False
                assert result["error"] == ERROR_CANCELLED
                assert wait_for(
                    lambda: not any("Authentication required" in name_of(n) for n in shell.tree() if n["showing"])
                ), "Polkit modal closed on Escape"
            finally:
                if caller.poll() is None:
                    caller.terminate()
                    caller.wait(timeout=5)

            # 2. Authority-initiated CancelAuthentication closes modal and returns Error.Cancelled.
            caller2 = subprocess.Popen(  # noqa: S603 - test caller on private system bus
                [
                    sys.executable,
                    "-c",
                    BEGIN_AUTH_SCRIPT,
                    sys_address,
                    sender,
                    "org.neodesk.helper.service",
                    "Authentication is required to restart a service",
                    "cookie-authority-2",
                    str(os.getuid()),
                ],
                stdout=subprocess.PIPE,
                text=True,
            )
            try:
                assert wait_for(lambda: any("restart a service" in name_of(n) for n in shell.tree() if n["showing"])), (
                    "Second Polkit modal opened"
                )

                bus = dbus.bus.BusConnection(sys_address)
                agent = dbus.Interface(bus.get_object(sender, AGENT_PATH), AGENT_IFACE)
                agent.CancelAuthentication("cookie-authority-2")

                out2, _ = caller2.communicate(timeout=10)
                result2 = json.loads(out2.strip())
                assert result2["ok"] is False
                assert result2["error"] == ERROR_CANCELLED
                assert wait_for(
                    lambda: not any("restart a service" in name_of(n) for n in shell.tree() if n["showing"])
                ), "Polkit modal closed on CancelAuthentication"
            finally:
                if caller2.poll() is None:
                    caller2.terminate()
                    caller2.wait(timeout=5)
            time.sleep(0.05)
    finally:
        authority.terminate()
        authority.wait(timeout=5)
        bus_proc.terminate()
        bus_proc.wait(timeout=5)
