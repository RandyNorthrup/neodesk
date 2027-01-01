# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""dbusmock's logind on a private system bus, for tests of what NeoDesk asks logind to do."""

import os
import subprocess
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any

import dbus
from dbusmock import DBusTestCase

LOGIND, MANAGER_PATH, MANAGER = "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager"
MOCK = "org.freedesktop.DBus.Mock"


@contextmanager
def logind() -> Iterator[str]:
    """Run the mocked logind; yields the address of its bus."""
    saved = os.environ.pop("DBUS_SYSTEM_BUS_ADDRESS", None)
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    server = DBusTestCase.spawn_server_template("logind", {}, stdout=subprocess.DEVNULL)[0]
    try:
        manager = manager_at(address, MOCK)
        for method in ("PowerOffWithFlags", "RebootWithFlags"):  # the template doesn't have them
            manager.AddMethod(MANAGER, method, "t", "", "")
        yield address
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()
        if saved is not None:
            os.environ["DBUS_SYSTEM_BUS_ADDRESS"] = saved


def manager_at(address: str, interface: str = MANAGER) -> Any:  # noqa: ANN401 - dbus-python has no types
    """The mocked logind's manager."""
    return dbus.Interface(dbus.bus.BusConnection(address).get_object(LOGIND, MANAGER_PATH), interface)


def logind_calls(address: str) -> list[tuple[str, list[object]]]:
    """The calls that the mocked logind's manager received, oldest first."""
    return [(str(name), [bool(a) if isinstance(a, dbus.Boolean) else str(a) for a in args])
            for _stamp, name, args in manager_at(address, MOCK).GetCalls()]  # fmt: skip
