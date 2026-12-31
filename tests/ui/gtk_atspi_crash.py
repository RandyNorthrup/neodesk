# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Minimal reproducer of a GTK 4.24.1 crash in its AT-SPI root (gtk/a11y/gtkatspiroot.c, GetChildAtIndex).

Fixed in GTK after 4.24.1 by commit 21d3eb76 "a11y: Return error for getChildAtIndex on the root" (on main and the
gtk-4-24 branch); remove the dock's guard once the installed GTK has it.

``python gtk_atspi_crash.py app``: a GTK app with one window shown and a second created after it, never shown.
``python gtk_atspi_crash.py client``: on the accessibility bus, asks that app's root for the child at index 1.

GTK walks its toplevels counting the shown ones; when the index is past them, the loop ends on the last toplevel
created, shown or not, and builds the reply from its AT-SPI path. A hidden window's path is NULL (its context is
unrealized when it is hidden), and ``g_variant_new("((so))", name, NULL)`` crashes the app (SIGSEGV). A screen
reader whose child count is a moment old (a window hid since) asks exactly that. tests/ui/test_gtk_atspi_crash.py
runs it; the desktop process guards against this known GTK bug by creating its windows so the last one is always
shown (see ``neodesk_shell::dock::window::Dock::new``).
"""

import sys
import time

import gi

ROOT = "/org/a11y/atspi/accessible/root"
ACCESSIBLE = "org.a11y.atspi.Accessible"
TIMEOUT_MS = 5000
POLL_S = 0.02


def app() -> None:
    """One window shown, then one created and never shown (the last toplevel)."""
    gi.require_version("Gtk", "4.0")
    from gi.repository import GLib, Gtk  # noqa: PLC0415

    Gtk.init()
    Gtk.Window(title="shown").present()
    Gtk.Window(title="never shown")
    print("ready", flush=True)
    GLib.MainLoop().run()


def client() -> None:
    """Ask the app's root for the child past its one shown window."""
    from gi.repository import Gio, GLib  # noqa: PLC0415

    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    address = session.call_sync(
        "org.a11y.Bus",
        "/org/a11y/bus",
        "org.a11y.Bus",
        "GetAddress",
        None,
        None,
        Gio.DBusCallFlags.NONE,
        TIMEOUT_MS,
        None,
    ).unpack()[0]
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    bus = Gio.DBusConnection.new_for_address_sync(address, flags, None, None)

    def call(name: str, method: str, args: GLib.Variant | None) -> object:
        reply = bus.call_sync(name, ROOT, ACCESSIBLE, method, args, None, Gio.DBusCallFlags.NONE, TIMEOUT_MS, None)
        return reply.unpack()

    # GTK registers with the accessibility bus on its own time, after the window is shown and "ready" is printed.
    deadline = time.monotonic() + TIMEOUT_MS / 1000
    while not (apps := call("org.a11y.atspi.Registry", "GetChildren", None)[0]):  # type: ignore[index]
        if time.monotonic() > deadline:
            sys.exit(f"no app on the accessibility bus after {TIMEOUT_MS} ms")
        time.sleep(POLL_S)
    name = apps[-1][0]
    try:
        print("answered", call(name, "GetChildAtIndex", GLib.Variant("(i)", (1,))), flush=True)
    except GLib.Error as err:
        print("failed", err.message, flush=True)


if __name__ == "__main__":
    {"app": app, "client": client}[sys.argv[1]]()
