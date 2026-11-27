"""A stand-in for xdg-desktop-portal's Settings on the test session's private bus: the desktop's colour scheme.

GTK reads ``org.freedesktop.appearance color-scheme`` from the Settings portal when it starts and follows its
``SettingChanged`` signal (``gtk-interface-color-scheme``); the Inhibit portal is there for GTK's session monitor.
Started with the scheme (0 none, 1 dark, 2 light); each line on stdin is a new scheme, answered with "ok" once the
signal is sent. Runs in the test session only
(tests/sandbox.py: a private bus), never the owner's.
"""

import sys

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - after gi.require_version

NAME = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"
INTERFACE = "org.freedesktop.portal.Settings"
NAMESPACE, KEY = "org.freedesktop.appearance", "color-scheme"
READ = '<arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/>'
XML = f"""<node><interface name="{INTERFACE}">
  <method name="ReadAll"><arg type="as" direction="in"/><arg type="a{{sa{{sv}}}}" direction="out"/></method>
  <method name="Read">{READ}</method>
  <method name="ReadOne">{READ}</method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
  <property name="version" type="u" access="read"/>
</interface><interface name="org.freedesktop.portal.Inhibit">
  <method name="CreateMonitor"><arg type="s" direction="in"/><arg type="a{{sv}}" direction="in"/>
    <arg type="o" direction="out"/></method>
  <property name="version" type="u" access="read"/>
</interface></node>"""
MONITOR = "/org/freedesktop/portal/desktop/request/monitor"
VERSION = 2
REPLACE_EXISTING = 4  # DBUS_NAME_FLAG_DO_NOT_QUEUE


def main() -> int:
    """Serve the colour scheme given, and each one read from stdin after it."""
    scheme = [int(sys.argv[1])]
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    settings, inhibit = Gio.DBusNodeInfo.new_for_xml(XML).interfaces

    def call(
        _c: object,
        _s: object,
        _p: object,
        _i: object,
        method: str,
        parameters: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        value = GLib.Variant("u", scheme[0])
        if method == "ReadAll":
            wanted = parameters.unpack()[0]
            found = (
                {NAMESPACE: {KEY: value}}
                if not wanted or any(NAMESPACE.startswith(w.rstrip("*")) for w in wanted)
                else {}
            )
            invocation.return_value(GLib.Variant("(a{sa{sv}})", (found,)))
        elif parameters.unpack() == (NAMESPACE, KEY):
            inner = value if method == "ReadOne" else GLib.Variant("v", value)
            invocation.return_value(GLib.Variant("(v)", (inner,)))
        else:
            invocation.return_dbus_error("org.freedesktop.portal.Error.NotFound", "no such setting")

    def get(*_args: object) -> GLib.Variant:
        return GLib.Variant("u", VERSION)

    def monitor(
        _c: object,
        _s: object,
        _p: object,
        _i: object,
        _method: str,
        _parameters: GLib.Variant,
        invocation: Gio.DBusMethodInvocation,
    ) -> None:
        invocation.return_value(GLib.Variant("(o)", (MONITOR,)))  # GTK's session monitor: it is never told anything

    bus.register_object(PATH, settings, call, get, None)
    bus.register_object(PATH, inhibit, monitor, get, None)
    bus.call_sync(  # the name, before the test is told it is ready
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
        GLib.Variant("(su)", (NAME, REPLACE_EXISTING)), None, Gio.DBusCallFlags.NONE, -1, None,
    )  # fmt: skip
    loop = GLib.MainLoop()

    def read(channel: GLib.IOChannel, _condition: GLib.IOCondition) -> bool:
        line = channel.readline()
        if not line:
            loop.quit()
            return False
        scheme[0] = int(line)
        bus.emit_signal(
            None,
            PATH,
            INTERFACE,
            "SettingChanged",
            GLib.Variant("(ssv)", (NAMESPACE, KEY, GLib.Variant("u", scheme[0]))),
        )
        bus.flush_sync(None)
        print("ok", flush=True)  # the test's answer
        return True

    GLib.io_add_watch(
        GLib.IOChannel.unix_new(sys.stdin.fileno()),
        GLib.PRIORITY_DEFAULT,
        GLib.IOCondition.IN | GLib.IOCondition.HUP,
        read,
    )
    print("ready", flush=True)  # the test's answer
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
