"""Helpers for scenarios that run against python-dbusmock's NetworkManager on a private system bus."""

import time
from collections.abc import Callable
from typing import Any

import dbus
from gi.repository import GLib

NM_BUS = "org.freedesktop.NetworkManager"
NM_PATH = "/org/freedesktop/NetworkManager"
CONNECTION_IFACE = "org.freedesktop.NetworkManager.Settings.Connection"
WAIT_S = 3.0
PSK = 0x100  # NM_802_11_AP_SEC_KEY_MGMT_PSK
PORTAL = 2  # NM_CONNECTIVITY_PORTAL


def spin(until: Callable[[], object], wait_s: float = WAIT_S) -> bool:
    """Run the main loop until ``until()`` is true (False after ``wait_s``)."""
    deadline = time.monotonic() + wait_s
    context = GLib.MainContext.default()
    while time.monotonic() < deadline:
        while context.pending():
            context.iteration(False)
        if until():
            return True
        time.sleep(0.02)
    return False


def report(label: str, ok: bool) -> None:  # noqa: FBT001
    """One result line for the test that runs the scenario."""
    print(f"{label}: {ok}")  # noqa: T201 - the scenario's output


def mock_object(path: str = NM_PATH) -> Any:  # noqa: ANN401 - dbus-python is untyped
    """The mock control interface of one mocked object."""
    return dbus.Interface(dbus.SystemBus().get_object(NM_BUS, path), "org.freedesktop.DBus.Mock")


def give_update2(path: str) -> None:
    """Give a mocked connection NetworkManager's Update2 (what libnm uses).

    The mock has only the older Update, which merges keys; Update2 replaces the connection's settings, so a
    removed key (a gateway) is gone afterwards.
    """
    mock_object(path).AddMethod(
        CONNECTION_IFACE,
        "Update2",
        "a{sa{sv}}ua{sv}",
        "a{sv}",
        "self.settings = dict(args[0])\n"
        f"self.EmitSignal('{CONNECTION_IFACE}', 'Updated', '', [])\n"
        "ret = dbus.Dictionary({}, signature='sv')",
    )
