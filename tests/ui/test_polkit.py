# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI and D-Bus tests for NeoDesk's native Polkit authentication agent (Phase 1B).

Starts a private system bus with a minimal ``org.freedesktop.PolicyKit1`` authority mock, launches the real
``neodesk-shell`` binary in headless Sway, verifies automatic ``RegisterAuthenticationAgent`` registration,
drives ``BeginAuthentication`` -> frosted-glass modal -> Escape/Cancel -> ``Error.Cancelled``, and verifies
authority-initiated ``CancelAuthentication(cookie)``. A stand-in for ``polkit-agent-helper-1`` refuses passwords.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from typing import TYPE_CHECKING

import dbus
import pytest

from tests import sandbox
from tests.ui.shell_driver import name_of, running, wait_for
from tests.ui.test_shell_dock import QUIET, REDUCED, config

if TYPE_CHECKING:
    from collections.abc import Iterator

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


# What polkit-agent-helper-1 says while PAM works; `mode` is how it goes, `runs` has a line for every start.
HELPER = """#!/bin/sh
echo run >> '{home}/runs'
read -r cookie
mode=$(cat '{home}/mode')
if [ "$mode" = broken ]; then echo FAILURE; exit 1; fi
if [ "$mode" = locked ]; then
    echo 'PAM_TEXT_INFO The account is locked due to 3 failed logins.'
    echo 'PAM_TEXT_INFO (10 minutes left to unlock)'
fi
echo 'PAM_PROMPT_ECHO_OFF Password: '
read -r answer
if [ "$answer" = right ]; then echo SUCCESS; else echo FAILURE; exit 1; fi
"""


@contextmanager
def _authority() -> Iterator[tuple[subprocess.Popen[str], str]]:
    """The stand-in for polkitd on a system bus of its own, and the address of the bus."""
    bus_proc, sys_address = sandbox.bus_daemon()
    authority = subprocess.Popen(  # noqa: S603 - test authority on private system bus
        [sys.executable, "-c", AUTHORITY_SCRIPT, sys_address],
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        yield authority, sys_address
    finally:
        authority.terminate()
        authority.wait(timeout=5)
        bus_proc.terminate()
        bus_proc.wait(timeout=5)


@contextmanager
def _asks_for_the_password(address: str, agent: str, cookie: str) -> Iterator[subprocess.Popen[str]]:
    """A program that needs administrator rights; what came of it is a line of JSON on its output."""
    message = "Authentication is required to test the prompt"
    command = [sys.executable, "-c", BEGIN_AUTH_SCRIPT, address, agent, "org.test", message, cookie, str(os.getuid())]
    caller = subprocess.Popen(command, stdout=subprocess.PIPE, text=True)  # noqa: S603 - on the test's system bus
    try:
        yield caller
    finally:
        caller.terminate()
        caller.wait(timeout=5)


def test_a_refused_password_says_why_and_a_broken_check_is_not_repeated(tmp_path: Path) -> None:
    helper, mode, runs = tmp_path / "polkit-helper", tmp_path / "mode", tmp_path / "runs"
    helper.write_text(HELPER.format(home=tmp_path), encoding="utf-8")
    helper.chmod(0o755)
    runs.touch()

    def started() -> int:
        return len(runs.read_text(encoding="utf-8").splitlines())

    with _authority() as (authority, address):
        assert authority.stdout is not None
        assert json.loads(authority.stdout.readline())["event"] == "ready"
        env = {"DBUS_SYSTEM_BUS_ADDRESS": address, "NEODESK_POLKIT_HELPER": str(helper)}
        with running(tmp_path, config(QUIET, REDUCED), extra_env=env) as shell:
            agent = str(json.loads(authority.stdout.readline())["sender"])

            def says(text: str) -> bool:
                return wait_for(lambda: any(text in name_of(n) for n in shell.tree() if n["showing"]))

            mode.write_text("fine", encoding="utf-8")
            with _asks_for_the_password(address, agent, "cookie-wrong") as caller:
                assert says("Authentication required")
                assert wait_for(lambda: started() == 1)
                mode.write_text("locked", encoding="utf-8")  # for the attempt after this one
                shell.type("wrong")
                shell.key("Return")
                assert says("Too many failed attempts. Try again in 10 minutes.")
                mode.write_text("fine", encoding="utf-8")
                shell.type("wrong")
                shell.key("Return")
                assert wait_for(lambda: started() == 3)
                shell.type("wrong")
                shell.key("Return")
                assert says("Wrong password. Try again.")
                assert wait_for(lambda: started() == 4)
                shell.type("right")
                shell.key("Return")
                out, _ = caller.communicate(timeout=10)
                assert json.loads(out) == {"ok": True}

            mode.write_text("broken", encoding="utf-8")
            before = started()
            with _asks_for_the_password(address, agent, "cookie-broken"):
                assert says("The password could not be checked. Try again.")
                time.sleep(0.5)
                assert started() == before + 1, "a check that fails at once is started once"
                shell.key("Return")
                assert wait_for(lambda: started() == before + 2), "and again when the person asks for it"
                shell.key("Escape")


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
