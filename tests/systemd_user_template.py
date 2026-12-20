# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A dbusmock template of systemd's user manager as keep awake uses it: transient units that start and stop.

dbusmock's own systemd template leaves a transient unit unknown and inactive, so nothing it starts ever runs. Here
``StartTransientUnit`` makes the unit (at the object path systemd gives it) and starts it, ``StartUnit`` starts a
known one, ``StopUnit`` stops it (a transient unit then goes, as systemd collects it), and each ends with the signals
systemd sends: ``UnitNew`` and ``UnitRemoved``, the unit's ``PropertiesChanged`` and the job's ``JobNew`` and
``JobRemoved``, after the reply, as systemd sends them.
``ResetFailedUnit`` and ``Subscribe`` answer. Every call is recorded (dbusmock's ``GetCalls``).

Spawn it with ``DBusTestCase.spawn_server_template(str(TEMPLATE), {}, system_bus=False)``.
"""

from pathlib import Path
from typing import Any

import dbus
from dbusmock import MOCK_IFACE, mockobject
from gi.repository import GLib

TEMPLATE = Path(__file__)
BUS_NAME = "org.freedesktop.systemd1"
MAIN_OBJ = "/org/freedesktop/systemd1"
MAIN_IFACE = "org.freedesktop.systemd1.Manager"
UNIT_IFACE = "org.freedesktop.systemd1.Unit"
SYSTEM_BUS = False
NO_SUCH_UNIT = "org.freedesktop.systemd1.NoSuchUnit"
EXISTS = "org.freedesktop.systemd1.UnitExists"


def unit_path(name: str) -> str:
    """The object path systemd gives a unit (every byte that is not a letter or digit as _xx)."""
    return f"{MAIN_OBJ}/unit/" + "".join(ch if ch.isascii() and ch.isalnum() else f"_{ord(ch):02x}" for ch in name)


def load(mock: Any, _parameters: dict[str, Any]) -> None:  # noqa: ANN401 - dbusmock's untyped mock object
    """The manager, with no units yet."""
    mock.next_job = 1
    mock.units = {}
    mock.transient = set()
    mock.AddProperties(MAIN_IFACE, {"Version": "v258"})


def _job(mock: Any, name: str, change: Any) -> str:  # noqa: ANN401
    """A job for ``name``: ``change`` runs and its signals go out once the reply has been sent."""
    number = mock.next_job
    mock.next_job += 1
    path = f"{MAIN_OBJ}/job/{number}"

    def finish() -> bool:
        change()
        mock.EmitSignal(MAIN_IFACE, "JobNew", "uos", [number, path, name])
        mock.EmitSignal(MAIN_IFACE, "JobRemoved", "uoss", [number, path, name, "done"])
        return False

    GLib.idle_add(finish)
    return path


def _unit(mock: Any, name: str) -> Any:  # noqa: ANN401
    if name not in mock.units:
        message = f"Unit {name} not loaded."
        raise dbus.exceptions.DBusException(message, name=NO_SUCH_UNIT)
    return mockobject.objects[mock.units[name]]


def _set_state(mock: Any, name: str, state: str) -> None:  # noqa: ANN401
    _unit(mock, name).UpdateProperties(UNIT_IFACE, {"ActiveState": state})


@dbus.service.method(MOCK_IFACE, in_signature="s")
def AddMockUnit(self: Any, name: str) -> None:  # noqa: ANN401, N802 - dbusmock's interface
    """A known, inactive unit (as one loaded from a file)."""
    path = unit_path(str(name))
    self.units[str(name)] = path
    properties = {"Id": name, "Names": [name], "LoadState": "loaded", "ActiveState": "inactive"}
    self.AddObject(path, UNIT_IFACE, properties, [])


@dbus.service.method(MAIN_IFACE, in_signature="", out_signature="")
def Subscribe(self: Any) -> None:  # noqa: ANN401, N802
    """Signals are sent in any case."""


@dbus.service.method(MAIN_IFACE, in_signature="s", out_signature="o")
def GetUnit(self: Any, name: str) -> str:  # noqa: ANN401, N802
    """A loaded unit's path; NoSuchUnit otherwise."""
    _unit(self, str(name))
    return str(self.units[str(name)])


@dbus.service.method(MAIN_IFACE, in_signature="ss", out_signature="o")
def StartUnit(self: Any, name: str, _mode: str) -> str:  # noqa: ANN401, N802
    """Start a loaded unit."""
    _unit(self, str(name))
    return _job(self, str(name), lambda: _set_state(self, str(name), "active"))


@dbus.service.method(MAIN_IFACE, in_signature="ssa(sv)a(sa(sv))", out_signature="o")
def StartTransientUnit(self: Any, name: str, _mode: str, _properties: Any, _aux: Any) -> str:  # noqa: ANN401, N802
    """Make the unit (refused while one of that name runs, as systemd does) and start it."""
    name = str(name)
    if name in self.units and mockobject.objects[self.units[name]].Get(UNIT_IFACE, "ActiveState") == "active":
        message = f"Unit {name} was already loaded or has a fragment file."
        raise dbus.exceptions.DBusException(message, name=EXISTS)
    if name not in self.units:
        AddMockUnit(self, name)
        self.transient.add(name)
        self.EmitSignal(MAIN_IFACE, "UnitNew", "so", [name, self.units[name]])
    return _job(self, name, lambda: _set_state(self, name, "active"))


@dbus.service.method(MAIN_IFACE, in_signature="ss", out_signature="o")
def StopUnit(self: Any, name: str, _mode: str) -> str:  # noqa: ANN401, N802
    """Stop a loaded unit."""
    name = str(name)
    _unit(self, name)

    def stop() -> None:
        _set_state(self, name, "inactive")
        if name in self.transient:  # collected once it stops
            self.transient.discard(name)
            path = self.units.pop(name)
            self.RemoveObject(path)
            self.EmitSignal(MAIN_IFACE, "UnitRemoved", "so", [name, path])

    return _job(self, name, stop)


@dbus.service.method(MAIN_IFACE, in_signature="s", out_signature="")
def ResetFailedUnit(self: Any, name: str) -> None:  # noqa: ANN401, N802
    """Nothing here fails."""
