"""The battery flyout's sources: UPower and power-profiles-daemon, without starting any program.

``Power`` follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
changes while it is open. Keep awake is ``neodesk.keep_awake``, which Settings' Power page uses too.
"""

from collections.abc import Callable

import gi

from neodesk.keep_awake import call

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

PROPERTIES = "org.freedesktop.DBus.Properties"
UPOWER = "org.freedesktop.UPower"
UPOWER_PATH = "/org/freedesktop/UPower"
UPOWER_BATTERY = "/org/freedesktop/UPower/devices/battery_BAT0"
UPOWER_DEVICE = "org.freedesktop.UPower.Device"
PROFILES = "org.freedesktop.UPower.PowerProfiles"
PROFILES_PATH = "/org/freedesktop/UPower/PowerProfiles"

type Changed = Callable[[], None]


class Power:
    """UPower's battery, whether the computer runs on battery, and the power profile, followed by signal.

    ``battery`` holds the battery's UPower properties; ``profile`` is None while power-profiles-daemon is not
    running. ``listeners`` hear about every change.
    """

    def __init__(self, bus: Gio.DBusConnection | None) -> None:
        """Follow UPower and power-profiles-daemon on the system ``bus`` (None: nothing to follow)."""
        self.bus = bus
        self.battery: dict[str, object] = {}
        self.on_battery: bool | None = None
        self.profile: str | None = None
        self.listeners: list[Changed] = []
        if bus is None:
            return
        for name, path, interface in (
            (UPOWER, UPOWER_BATTERY, UPOWER_DEVICE),
            (UPOWER, UPOWER_PATH, UPOWER),
            (PROFILES, PROFILES_PATH, PROFILES),
        ):
            bus.signal_subscribe(
                name,
                PROPERTIES,
                "PropertiesChanged",
                path,
                interface,
                Gio.DBusSignalFlags.NONE,
                lambda *_a, n=name, p=path, i=interface: self._read(bus, n, p, i),
            )
            self._read(bus, name, path, interface)

    def _read(self, bus: Gio.DBusConnection, name: str, path: str, interface: str) -> None:
        def got(reply: GLib.Variant | None) -> None:
            values: dict[str, object] = reply.get_child_value(0).unpack() if reply is not None else {}
            if path == UPOWER_BATTERY:
                self.battery = values
            elif interface == UPOWER:
                on_battery = values.get("OnBattery")
                self.on_battery = on_battery if isinstance(on_battery, bool) else None
            else:
                profile = values.get("ActiveProfile")
                self.profile = profile if isinstance(profile, str) else None
            for listener in list(self.listeners):
                listener()

        call(bus, (name, path, PROPERTIES, "GetAll"), GLib.Variant("(s)", (interface,)), "(a{sv})", got)

    def set_profile(self, profile: str) -> None:
        """Switch power-profiles-daemon to ``profile`` (its change signal then updates ``profile``)."""
        if self.bus is not None:
            params = GLib.Variant("(ssv)", (PROFILES, "ActiveProfile", GLib.Variant("s", profile)))
            call(self.bus, (PROFILES, PROFILES_PATH, PROPERTIES, "Set"), params, None)
