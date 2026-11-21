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
SCREENS = Path("/sys/class/backlight")
LEDS = Path("/sys/class/leds")
KEYBOARD_LIGHT = "kbd_backlight"  # the part of a keyboard backlight's LED name every driver uses


def stepped(current: int, top: int, steps: int, step_percent: int, lowest: int) -> int:
    """The raw level ``steps`` steps from ``current``, a step being ``step_percent`` of ``top`` (at least one unit).

    The result stays between ``lowest`` and ``top``: a screen keeps a little light (it is never fully dark), a
    keyboard may go off. This is desktop-osd's arithmetic, so a key press moves the light as it always did.
    """
    return max(lowest, min(top, current + steps * max(1, top * step_percent // PERCENT)))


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
            now, top = _levels(device)
        except SettingError:
            return None
        return round(now * PERCENT / top)

    def step(self, steps: int, step_percent: int, lowest: int) -> int:
        """Move the light ``steps`` steps (see ``stepped``) through logind; the level in percent afterwards.

        The level is read back from the device after the change, so it is what the light is now, not what was asked.
        """
        device = self.device()
        if device is None:
            msg = "this light cannot be adjusted"
            raise SettingError(msg)
        now, top = _levels(device)
        value = stepped(now, top, steps, step_percent, lowest)
        if value != now:
            self._set_raw(device, value)
            now, top = _levels(device)
        return round(now * PERCENT / top)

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
        self._set_raw(device, value)

    def _set_raw(self, device: Path, value: int) -> None:
        """Ask logind to set ``device`` to the raw ``value`` (the session may; no root needed)."""
        try:
            bus = self.bus or Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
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


def _levels(device: Path) -> tuple[int, int]:
    """(brightness, max_brightness) of a device folder; SettingError when they cannot be read or there is no range."""
    try:
        now = int((device / "brightness").read_text(encoding="utf-8"))
        top = int((device / "max_brightness").read_text(encoding="utf-8"))
    except (OSError, ValueError) as err:
        msg = f"{device.name} could not be read: {err}"
        raise SettingError(msg) from err
    if top <= 0:
        msg = f"{device.name} reports no brightness range"
        raise SettingError(msg)
    return now, top
