"""Backlights (the screen, the keyboard): read from sysfs, set through logind (no root needed at the seat)."""

from pathlib import Path

import gi

from neodesk import dbus_error

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

LOGIND = "org.freedesktop.login1"
SESSION_PATH = "/org/freedesktop/login1/session/auto"
CALL_TIMEOUT_MS = 5_000
PERCENT = 100


class Backlight:
    """The first device in ``root`` whose name contains ``match`` (subsystem "backlight" or "leds")."""

    def __init__(
        self, subsystem: str, root: Path, match: str = "", bus: Gio.DBusConnection | None = None, minimum: int = 0
    ) -> None:
        """``minimum`` percent keeps a screen from going fully dark; keyboards may go to 0."""
        self.subsystem, self.root, self.match, self.bus, self.minimum = subsystem, root, match, bus, minimum

    def device(self) -> Path | None:
        """The device folder, or None when there is no adjustable light."""
        found = sorted(p.parent for p in self.root.glob("*/max_brightness") if self.match in p.parent.name)
        return found[0] if found else None

    def percent(self) -> int | None:
        """The level in percent (None: no adjustable light)."""
        device = self.device()
        if device is None:
            return None
        try:
            top = int((device / "max_brightness").read_text(encoding="utf-8"))
            now = int((device / "brightness").read_text(encoding="utf-8"))
        except OSError, ValueError:
            return None
        return round(now * PERCENT / top) if top else None

    def set_percent(self, percent: float) -> None:
        """Set the level through logind's SetBrightness."""
        device = self.device()
        if device is None:
            msg = "this light cannot be adjusted"
            raise SettingError(msg)
        if not self.minimum <= percent <= PERCENT:
            msg = f"the level is {self.minimum} to {PERCENT} %"
            raise SettingError(msg)
        top = int((device / "max_brightness").read_text(encoding="utf-8"))
        value = round(top * percent / PERCENT)
        if self.minimum:
            value = max(1, value)
        bus = self.bus or Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        try:
            bus.call_sync(
                LOGIND,
                SESSION_PATH,
                "org.freedesktop.login1.Session",
                "SetBrightness",
                GLib.Variant("(ssu)", (self.subsystem, device.name, value)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"the level was not changed: {dbus_error.plain(err)}"
            raise SettingError(msg) from err
