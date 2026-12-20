# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""End-to-end UI and D-Bus tests for NeoDesk's native notification daemon and Notification Centre.

Exercises ``org.freedesktop.Notifications`` (v1.2), ``org.neodesk.Notifications``, the frosted-glass toast stack in
``neodesk-shell``, ``neodesk notifications`` IPC, and the bar bell icon + Notification Centre flyout in ``neodesk-bar``
without any ``mako`` or third-party notification daemon.
"""

from __future__ import annotations

import json
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import dbus
import pytest

from tests import cargo_target
from tests.ui.shell_driver import HERE, Shell, extents, name_of, running, wait_for
from tests.ui.test_shell_dock import QUIET, REDUCED, config

pytestmark = [pytest.mark.ui, pytest.mark.usefixtures("native_built")]

BAR_BINARY = cargo_target.debug() / "neodesk-bar"
ATSPI_CLI = HERE / "atspi_cli.py"

FDO_BUS = "org.freedesktop.Notifications"
FDO_PATH = "/org/freedesktop/Notifications"
FDO_IFACE = "org.freedesktop.Notifications"

NEODESK_BUS = "org.neodesk.Notifications"
NEODESK_PATH = "/org/neodesk/Notifications"
NEODESK_IFACE = "org.neodesk.Notifications"


def _fdo(shell: Shell) -> Any:  # noqa: ANN401 - dbus-python is untyped
    bus = dbus.bus.BusConnection(shell.env["DBUS_SESSION_BUS_ADDRESS"])
    return dbus.Interface(bus.get_object(FDO_BUS, FDO_PATH), FDO_IFACE)


def _control(shell: Shell) -> Any:  # noqa: ANN401 - dbus-python is untyped
    bus = dbus.bus.BusConnection(shell.env["DBUS_SESSION_BUS_ADDRESS"])
    return dbus.Interface(bus.get_object(NEODESK_BUS, NEODESK_PATH), NEODESK_IFACE)


def _state(shell: Shell) -> dict[str, object]:
    raw = str(_control(shell).GetState())
    parsed = json.loads(raw)
    assert isinstance(parsed, dict)
    return parsed


def _notify(
    shell: Shell,
    summary: str,
    body: str = "",
    *,
    app: str = "TestApp",
    opts: dict[str, object] | None = None,
) -> int:
    cfg = opts or {}
    replaces_id = int(cfg.get("replaces_id", 0))  # type: ignore[call-overload]
    actions = cfg.get("actions", [])
    hints = cfg.get("hints", {})
    timeout_ms = int(cfg.get("timeout_ms", -1))  # type: ignore[call-overload]
    dbus_hints = dbus.Dictionary(hints, signature="sv")
    dbus_actions = dbus.Array(actions, signature="s")
    return int(
        _fdo(shell).Notify(
            app, dbus.UInt32(replaces_id), "", summary, body, dbus_actions, dbus_hints, dbus.Int32(timeout_ms)
        )
    )


def _wait_bus(shell: Shell) -> None:
    def owned() -> bool:
        try:
            info = _fdo(shell).GetServerInformation()
            return str(info[0]) == "NeoDesk"
        except dbus.DBusException:
            return False

    assert wait_for(owned), "neodesk-shell owns org.freedesktop.Notifications"


def test_notifications_daemon_lifecycle_actions_dnd_mute_and_restore(tmp_path: Path) -> None:
    cfg = config(
        QUIET,
        REDUCED,
        '[notifications]\nposition = "top-right"\ntimeout_seconds = 6\nhistory = 10\nmuted = ["MutedApp"]\n',
    )
    with running(tmp_path, cfg) as shell:
        _wait_bus(shell)
        caps = [str(c) for c in _fdo(shell).GetCapabilities()]
        assert "actions" in caps
        assert "body" in caps
        assert "persistence" in caps
        assert "body-markup" not in caps, "untrusted text is rendered as plain text"

        info = [str(x) for x in _fdo(shell).GetServerInformation()]
        assert info[0] == "NeoDesk"
        assert info[3] == "1.2"

        # 1. Markup in summary/body is stripped safely; toast appears in AT-SPI tree.
        nid = _notify(
            shell,
            "<b>Build finished</b>",
            "Passed &amp; <i>ready</i>",
            app="CI",
            opts={
                "actions": ["default", "Open", "view", "View log"],
                "hints": {"value": dbus.Int32(80)},
                "timeout_ms": 0,
            },
        )
        assert nid >= 1
        assert wait_for(lambda: any("Build finished" in name_of(n) for n in shell.tree() if n["showing"])), (
            "toast summary is shown as plain text"
        )
        assert not any("<b>" in name_of(n) for n in shell.tree()), "markup tags are never shown verbatim"

        # 2. Replaces-id updates in place without duplicating.
        nid2 = _notify(shell, "Build updated", "All green", app="CI", opts={"replaces_id": nid, "timeout_ms": 0})
        assert nid2 == nid
        assert wait_for(lambda: any("Build updated" in name_of(n) for n in shell.tree() if n["showing"]))
        state = _state(shell)
        assert len(state["active"]) == 1  # type: ignore[arg-type]

        # 3. Dismiss via CloseNotification moves it to history.
        _fdo(shell).CloseNotification(dbus.UInt32(nid))
        assert wait_for(lambda: len(_state(shell)["active"]) == 0)  # type: ignore[arg-type]
        assert len(_state(shell)["history"]) == 1  # type: ignore[arg-type]

        # 4. Muted app suppresses toast but keeps unread history.
        muted_id = _notify(shell, "Silent ping", "Should stay hidden", app="MutedApp", opts={"timeout_ms": 0})
        assert muted_id > nid
        assert wait_for(lambda: len(_state(shell)["history"]) == 2)  # type: ignore[arg-type]
        assert len(_state(shell)["active"]) == 0  # type: ignore[arg-type]

        # 5. Do Not Disturb via warm IPC suppresses popups & keeps history.
        assert shell.request("notifications", action="dnd-on") == {"dnd": True}
        _notify(shell, "During DND", "Queued", app="Mail", opts={"timeout_ms": 0})
        assert wait_for(lambda: len(_state(shell)["history"]) == 3)  # type: ignore[arg-type]
        assert len(_state(shell)["active"]) == 0  # type: ignore[arg-type]
        assert shell.request("notifications", action="dnd-off") == {"dnd": False}

        # 6. RestoreLast brings back the newest history entry as an active toast.
        assert shell.request("notifications", action="restore") == {"restored": True}
        assert wait_for(lambda: any("During DND" in name_of(n) for n in shell.tree() if n["showing"]))

        # 7. Clear history and dismiss active.
        assert shell.request("notifications", action="dismiss-all") == {"dismissed": True}
        assert shell.request("notifications", action="clear") == {"cleared": True}
        final = _state(shell)
        assert final["active"] == []
        assert final["history"] == []
        assert final["unread"] == 0


def test_action_button_click_and_expiry_emit_spec_signals(tmp_path: Path) -> None:
    cfg = config(QUIET, REDUCED)
    with running(tmp_path, cfg) as shell:
        _wait_bus(shell)
        # Monitor D-Bus signals with a short Python child on the private session bus.
        listener = subprocess.Popen(  # noqa: S603 - test observer on private session bus
            [
                sys.executable,
                "-c",
                (
                    "import json, sys, dbus, dbus.mainloop.glib\n"
                    "from gi.repository import GLib\n"
                    "dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)\n"
                    "bus = dbus.bus.BusConnection(sys.argv[1])\n"
                    "def on_action(nid, key):\n"
                    "    print(json.dumps(['action', int(nid), str(key)]), flush=True)\n"
                    "def on_closed(nid, reason):\n"
                    "    print(json.dumps(['closed', int(nid), int(reason)]), flush=True)\n"
                    "bus.add_signal_receiver(on_action, 'ActionInvoked', 'org.freedesktop.Notifications')\n"
                    "bus.add_signal_receiver(on_closed, 'NotificationClosed', 'org.freedesktop.Notifications')\n"
                    "print('ready', flush=True)\n"
                    "GLib.MainLoop().run()\n"
                ),
                shell.env["DBUS_SESSION_BUS_ADDRESS"],
            ],
            env=shell.env,
            stdout=subprocess.PIPE,
            text=True,
        )
        try:
            assert listener.stdout is not None
            assert listener.stdout.readline().strip() == "ready"

            # Action click emits ActionInvoked + NotificationClosed(id, 2).
            nid = _notify(
                shell,
                "Message from Sam",
                "Are you free?",
                app="Chat",
                opts={"actions": ["reply", "Reply now"], "timeout_ms": 0},
            )
            assert wait_for(lambda: shell.showing("Reply now", "button"))
            assert shell.act("Reply now", "button")
            events: list[list[object]] = []
            deadline = time.monotonic() + 5.0
            while len(events) < 2 and time.monotonic() < deadline:
                line = listener.stdout.readline().strip()
                if line:
                    events.append(json.loads(line))
            assert ["action", nid, "reply"] in events
            assert ["closed", nid, 2] in events

            # Explicit short timeout expires and emits NotificationClosed(id, 1).
            exp_id = _notify(shell, "Brief toast", "Fades out", app="Timer", opts={"timeout_ms": 250})
            expired: list[object] | None = None
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                line = listener.stdout.readline().strip()
                if line:
                    parsed = json.loads(line)
                    if parsed == ["closed", exp_id, 1]:
                        expired = parsed
                        break
            assert expired == ["closed", exp_id, 1]
        finally:
            listener.terminate()
            listener.wait(timeout=5)


def _tree_of(shell: Shell, pid: int) -> list[dict[str, object]]:
    proc = subprocess.run(  # noqa: S603 - our interpreter and test helper
        [sys.executable, str(ATSPI_CLI), str(pid), "dump"],
        env={k: v for k, v in shell.env.items() if k != "LD_PRELOAD"},
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    return [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]


def test_bar_bell_icon_and_notification_centre_flyout(tmp_path: Path) -> None:
    cfg = config(QUIET, REDUCED, "[bar]\nenabled = true\n")
    with running(tmp_path, cfg) as shell:
        _wait_bus(shell)
        _notify(shell, "Standup soon", "Room 3B", app="Calendar", opts={"timeout_ms": 0})
        assert wait_for(lambda: _state(shell)["unread"] == 1)

        bar = subprocess.Popen(  # noqa: S603 - repository's own binary
            [str(BAR_BINARY)],
            env=shell.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            assert wait_for(
                lambda: any("Notifications, 1 unread" in name_of(n) for n in _tree_of(shell, bar.pid) if n["showing"])
            ), "bar bell shows unread state"
            bell = next(n for n in _tree_of(shell, bar.pid) if "Notifications" in name_of(n) and n["showing"])
            bx, by, bw, bh = extents(bell)
            shell.click(bx + bw / 2, by + bh / 2)
            assert wait_for(
                lambda: any("Standup soon" in name_of(n) for n in _tree_of(shell, bar.pid) if n["showing"])
            ), "Notification Centre lists the notification"
            assert wait_for(lambda: _state(shell)["unread"] == 0), (
                "opening Notification Centre marks notifications read"
            )
            assert any("Do not disturb" in name_of(n) for n in _tree_of(shell, bar.pid) if n["showing"])
        finally:
            bar.terminate()
            bar.wait(timeout=5)
