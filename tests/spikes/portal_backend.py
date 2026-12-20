# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""A FileChooser portal back end for the portal spike: it answers every dialog with one file and logs the call.

``python -m tests.spikes.portal_backend LOG URI`` owns ``org.freedesktop.impl.portal.desktop.neodesktest`` on the
session bus it is given (the spike's private bus, never the owner's) and implements
``org.freedesktop.impl.portal.FileChooser``: each OpenFile, SaveFile or SaveFiles call is appended to LOG as one JSON
line (method, app id, parent window, title, option names) and answered at once with URI as the chosen file. It prints
"ready" once it owns its name. This is where File Explorer's own dialog will answer in Phase 5 (WIN-11).
"""

import json
import sys
from pathlib import Path
from typing import Any

from gi.repository import Gio, GLib

NAME = "org.freedesktop.impl.portal.desktop.neodesktest"
PATH = "/org/freedesktop/portal/desktop"
INTERFACE = "org.freedesktop.impl.portal.FileChooser"
VERSION = 4
XML = f"""<node><interface name="{INTERFACE}">
  <method name="OpenFile"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="u" direction="out"/>
    <arg type="a{{sv}}" direction="out"/></method>
  <method name="SaveFile"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="u" direction="out"/>
    <arg type="a{{sv}}" direction="out"/></method>
  <method name="SaveFiles"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/><arg type="u" direction="out"/>
    <arg type="a{{sv}}" direction="out"/></method>
  <property name="version" type="u" access="read"/>
</interface></node>"""
SUCCESS = 0


def main(argv: list[str]) -> int:
    """Serve until killed."""
    log, uri = Path(argv[0]), argv[1]
    loop = GLib.MainLoop()
    connection = Gio.bus_get_sync(Gio.BusType.SESSION)
    info = Gio.DBusNodeInfo.new_for_xml(XML).interfaces[0]

    def call(
        _connection: Gio.DBusConnection,
        _sender: str,
        _path: str,
        _interface: str,
        method: str,
        parameters: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        _handle, app_id, parent, title, options = parameters.unpack()
        record: dict[str, Any] = {
            "method": method,
            "app_id": app_id,
            "parent_window": parent,
            "title": title,
            "options": sorted(options),
        }
        with log.open("a", encoding="utf-8") as out:
            out.write(json.dumps(record) + "\n")
        results = {"uris": GLib.Variant("as", [uri])}
        invocation.return_value(GLib.Variant("(ua{sv})", (SUCCESS, results)))

    def get(*_args: object) -> GLib.Variant:
        return GLib.Variant("u", VERSION)

    connection.register_object(PATH, info, call, get, None)

    def owned(*_args: object) -> None:
        print("ready", flush=True)  # noqa: T201 - tells the spike it can start the portal

    Gio.bus_own_name_on_connection(connection, NAME, Gio.BusNameOwnerFlags.NONE, owned, None)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
