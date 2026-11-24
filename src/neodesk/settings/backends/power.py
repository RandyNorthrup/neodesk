"""Power and battery: UPower (battery), power-profiles-daemon, logind (buttons), keep awake and the helper.

Reading needs no privileges. Changing what the lid and power button do, the low-battery action and the charge
limit goes through the polkit helper (one administrator prompt each). Keep awake is the bar's (``neodesk.keep_awake``:
the user unit keep-awake.service), so the page and the bar's power flyout show and change one state.
"""

from collections.abc import Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.helper import client  # noqa: E402
from neodesk.settings.controls import SettingError  # noqa: E402

if TYPE_CHECKING:
    from neodesk.keep_awake import KeepAwake

UPOWER = "org.freedesktop.UPower"
DISPLAY_DEVICE = "/org/freedesktop/UPower/devices/DisplayDevice"
DEVICE_IFACE = "org.freedesktop.UPower.Device"
PROFILES_BUS = "org.freedesktop.UPower.PowerProfiles"
PROFILES_PATH = "/org/freedesktop/UPower/PowerProfiles"
PROPERTIES = "org.freedesktop.DBus.Properties"
CALL_TIMEOUT_MS = 5_000
BATTERY_TYPE = 2  # UPower DeviceKind battery
STATES = {1: "Charging", 2: "On battery", 3: "Empty", 4: "Fully charged", 5: "Not charging", 6: "On battery"}
LOGIND_CONFIGS = (
    Path("/usr/lib/systemd/logind.conf.d"),
    Path("/etc/systemd/logind.conf"),
    Path("/etc/systemd/logind.conf.d"),
)
LOGIND_DEFAULTS = {
    "HandleLidSwitch": "suspend",
    "HandleLidSwitchExternalPower": "suspend",
    "HandlePowerKey": "poweroff",
    "HandleSuspendKey": "suspend",
}
UPOWER_CONFIGS = (Path("/etc/UPower/UPower.conf"), Path("/etc/UPower/UPower.conf.d"))
POWER_SUPPLY = Path("/sys/class/power_supply")
CHARGE_FILE = "charge_control_end_threshold"


@dataclass(frozen=True)
class Battery:
    """The battery as UPower reports it."""

    percent: float
    state: str
    minutes_left: int | None  # to empty when discharging, to full when charging
    health: float | None  # capacity now as a share of the design capacity, in percent


def effective(files: Sequence[Path], key: str) -> str | None:
    """A key's value after reading every file in order (directories: their *.conf files, sorted), as systemd does."""
    value = None
    for entry in files:
        for path in sorted(entry.glob("*.conf")) if entry.is_dir() else [entry]:
            try:
                lines = path.read_text(encoding="utf-8").splitlines()
            except OSError, ValueError:  # unreadable, or not UTF-8 text: skipped
                continue
            for line in lines:
                name, sep, found = line.partition("=")
                if sep and name.strip() == key and not line.lstrip().startswith(("#", ";")):
                    value = found.strip()
    return value


@dataclass(frozen=True)
class PowerFiles:
    """Where the backend reads the system's configuration (tests point it at files of their own)."""

    logind_configs: Sequence[Path] = field(default=LOGIND_CONFIGS)
    upower_configs: Sequence[Path] = field(default=UPOWER_CONFIGS)
    power_supply: Path = POWER_SUPPLY


class Power:
    """Battery, profiles, buttons, keep awake and charge limit for Settings."""

    def __init__(
        self,
        awake: KeepAwake,
        *,
        bus: Gio.DBusConnection | None = None,
        helper: client.StatusRunner | None = None,
        files: PowerFiles | None = None,
    ) -> None:
        """``awake`` is keep awake on the session bus; tests pass a private bus, fake files and a recording helper."""
        self._bus = bus
        self.awake = awake
        self.helper = helper
        found = files or PowerFiles()
        self.logind_configs, self.upower_configs = found.logind_configs, found.upower_configs
        self.power_supply = found.power_supply

    @property
    def bus(self) -> Gio.DBusConnection:
        """The system bus, connected on first use (Settings still opens without one)."""
        if self._bus is None:
            try:
                self._bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
            except GLib.Error as err:
                msg = f"the system bus is not available: {err.message}"
                raise SettingError(msg) from err
        return self._bus

    def _get(self, name: str, path: str, iface: str, key: str) -> object:
        try:
            reply = self.bus.call_sync(
                name,
                path,
                PROPERTIES,
                "Get",
                GLib.Variant("(ss)", (iface, key)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            raise SettingError(f"{name} did not answer: {err.message}") from err  # noqa: EM102, TRY003
        return reply.unpack()[0]

    # Battery ------------------------------------------------------------------------------------------------

    def battery(self) -> Battery | None:
        """The battery, or None on a computer without one."""
        if self._get(UPOWER, DISPLAY_DEVICE, DEVICE_IFACE, "Type") != BATTERY_TYPE:
            return None
        if not self._get(UPOWER, DISPLAY_DEVICE, DEVICE_IFACE, "IsPresent"):
            return None
        state = int(self._get(UPOWER, DISPLAY_DEVICE, DEVICE_IFACE, "State"))  # type: ignore[call-overload]
        seconds = self._get(UPOWER, DISPLAY_DEVICE, DEVICE_IFACE, "TimeToFull" if state == 1 else "TimeToEmpty")
        return Battery(
            round(float(self._get(UPOWER, DISPLAY_DEVICE, DEVICE_IFACE, "Percentage")), 0),  # type: ignore[arg-type]
            STATES.get(state, "Unknown"),
            int(seconds) // 60 if isinstance(seconds, int) and seconds > 0 else None,
            self._health(),
        )

    def _health(self) -> float | None:
        try:
            reply = self.bus.call_sync(
                UPOWER,
                "/org/freedesktop/UPower",
                UPOWER,
                "EnumerateDevices",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error:
            return None
        for path in reply.unpack()[0]:
            if self._get(UPOWER, path, DEVICE_IFACE, "Type") == BATTERY_TYPE:
                capacity = self._get(UPOWER, path, DEVICE_IFACE, "Capacity")
                return round(float(capacity), 0) if isinstance(capacity, float) and capacity > 0 else None
        return None

    # Profiles -----------------------------------------------------------------------------------------------

    def profiles(self) -> list[str]:
        """Power profiles this computer offers (power-saver, balanced, performance)."""
        try:
            found = self._get(PROFILES_BUS, PROFILES_PATH, PROFILES_BUS, "Profiles")
        except SettingError:
            return []
        return [str(p["Profile"]) for p in found if isinstance(p, dict) and "Profile" in p]  # type: ignore[attr-defined]

    def profile(self) -> str:
        """The active power profile ("" when power-profiles-daemon is not running)."""
        try:
            return str(self._get(PROFILES_BUS, PROFILES_PATH, PROFILES_BUS, "ActiveProfile"))
        except SettingError:
            return ""

    def set_profile(self, name: str) -> None:
        """Switch power profile."""
        if name not in self.profiles():
            msg = f"{name!r} is not a power profile here"
            raise SettingError(msg)
        try:
            self.bus.call_sync(
                PROFILES_BUS,
                PROFILES_PATH,
                PROPERTIES,
                "Set",
                GLib.Variant("(ssv)", (PROFILES_BUS, "ActiveProfile", GLib.Variant("s", name))),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"the power profile was not changed: {err.message}"
            raise SettingError(msg) from err

    # Keep awake ---------------------------------------------------------------------------------------------

    def keeping_awake(self) -> bool:
        """Whether keep awake is on (from the bar, a terminal or this page): idle actions and sleep held off."""
        return self.awake.state is not None

    def keep_awake(self, on: bool) -> None:  # noqa: FBT001 - a switch
        """Hold off idle actions and sleep until switched off (the bar's "Until I turn it off", with its lid choice)."""
        if not self.awake.available:
            msg = f"keep awake could not be turned {'on' if on else 'off'}: the session bus is not available"
            raise SettingError(msg)
        if not on:
            self.awake.stop()
        elif self.awake.state is None:
            self.awake.start(None, lid=self.awake.lid_preference, choice=None)

    # Buttons, low battery, charge limit (through the helper) ----------------------------------------------------

    def button(self, key: str) -> str:
        """What a logind key (HandleLidSwitch, HandlePowerKey…) is set to."""
        return effective(self.logind_configs, key) or LOGIND_DEFAULTS[key]

    def set_button(self, key: str, action: str) -> None:
        """Change what the lid or a key does (asks for the administrator password)."""
        self._ask(["logind", key, action], "the setting was not changed")

    def critical_action(self) -> str:
        """What happens when the battery is almost empty."""
        return effective(self.upower_configs, "CriticalPowerAction") or "HybridSleep"

    def set_critical_action(self, action: str) -> None:
        """Change the low-battery action (asks for the administrator password)."""
        self._ask(["critical-action", action], "the low-battery action was not changed")

    def charge_limit(self) -> int | None:
        """The charge limit in percent (None: this battery cannot limit charging)."""
        files = sorted(self.power_supply.glob(f"BAT*/{CHARGE_FILE}"))
        try:
            return int(files[0].read_text(encoding="utf-8")) if files else None
        except OSError, ValueError:
            return None

    def set_charge_limit(self, percent: int) -> None:
        """Stop charging at ``percent`` (asks for the administrator password)."""
        self._ask(["charge-limit", str(percent)], "the charge limit was not changed")

    def _ask(self, action: list[str], what: str) -> None:
        try:
            client.ask(action, what, self.helper)
        except client.HelperError as err:
            raise SettingError(str(err)) from err
