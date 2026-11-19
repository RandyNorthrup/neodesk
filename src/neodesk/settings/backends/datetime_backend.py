"""Date and time: time zone, automatic and manual time, time servers, clock style, date format.

Time zone and time go through timedated, time servers through the helper (timesyncd), the 12/24-hour clock to
GTK's setting, and the date format and first weekday to LC_TIME for the programs Hyprland starts.
"""

import os
import subprocess
from collections.abc import Sequence
from datetime import datetime
from pathlib import Path
from typing import Protocol

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.compositor.hyprland_settings import HyprSettings  # noqa: E402
from neodesk.helper import client  # noqa: E402
from neodesk.settings.backends import power  # noqa: E402
from neodesk.settings.backends.interface import Interface  # noqa: E402
from neodesk.settings.controls import SettingError  # noqa: E402

TIMEDATE = "org.freedesktop.timedate1"
TIMEDATE_PATH = "/org/freedesktop/timedate1"
CALL_TIMEOUT_MS = 120_000  # the user may be typing the administrator password
TIMESYNCD_CONFIGS = (Path("/etc/systemd/timesyncd.conf"), Path("/etc/systemd/timesyncd.conf.d"))
LOCALE_TIMEOUT_S = 5
WEEKDAYS = ("Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday")
SAMPLE = datetime(2026, 12, 31, 21, 30)  # noqa: DTZ001 - only formatted, never compared
US_PER_S = 1_000_000


class EnvStore(Protocol):
    """The part of the Hyprland settings store Date & time uses."""

    settings: HyprSettings

    def set_env(self, name: str, value: str) -> None:
        """Set a variable for Hyprland and the programs it starts."""


def locale_facts(name: str) -> tuple[str, str] | None:
    """(example date, first weekday) in locale ``name`` (None: not installed)."""
    try:
        proc = subprocess.run(
            ["/usr/bin/locale", "-k", "LC_TIME"],
            capture_output=True,
            text=True,
            timeout=LOCALE_TIMEOUT_S,
            check=False,
            env={"LC_ALL": name, "PATH": "/usr/bin"},
        )
    except OSError, subprocess.TimeoutExpired:
        return None
    facts = dict(line.split("=", 1) for line in proc.stdout.splitlines() if "=" in line)
    if proc.returncode != 0 or "Cannot set" in proc.stderr or "d_fmt" not in facts:
        return None
    first = int(facts.get("first_weekday", "1")) - 1
    return SAMPLE.strftime(facts["d_fmt"].strip('"')), WEEKDAYS[first % len(WEEKDAYS)]


def installed_locales() -> list[str]:
    """Locales generated on this system (``localectl list-locales``)."""
    try:
        proc = subprocess.run(
            ["/usr/bin/localectl", "list-locales"],
            capture_output=True,
            text=True,
            timeout=LOCALE_TIMEOUT_S,
            check=False,
        )
    except OSError, subprocess.TimeoutExpired:
        return []
    return [line.strip() for line in proc.stdout.splitlines() if line.strip()]


class DateTime:
    """Date and time for Settings."""

    def __init__(
        self,
        interface: Interface,
        hypr: EnvStore,
        *,
        bus: Gio.DBusConnection | None = None,
        helper: client.StatusRunner | None = None,
        timesyncd: Sequence[Path] = TIMESYNCD_CONFIGS,
    ) -> None:
        """``hypr`` sets Hyprland's environment (NeoDesk's Hyprland settings)."""
        self.interface, self.hypr = interface, hypr
        self._bus, self.helper, self.timesyncd = bus, helper, timesyncd

    @property
    def bus(self) -> Gio.DBusConnection:
        """The system bus, connected on first use."""
        if self._bus is None:
            try:
                self._bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
            except GLib.Error as err:
                msg = f"the system bus is not available: {err.message}"
                raise SettingError(msg) from err
        return self._bus

    def _get(self, key: str) -> object:
        try:
            reply = self.bus.call_sync(
                TIMEDATE,
                TIMEDATE_PATH,
                "org.freedesktop.DBus.Properties",
                "Get",
                GLib.Variant("(ss)", (TIMEDATE, key)),
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            msg = f"timedated did not answer: {err.message}"
            raise SettingError(msg) from err
        return reply.unpack()[0]

    def _call(self, method: str, args: GLib.Variant, what: str) -> GLib.Variant:
        try:
            return self.bus.call_sync(
                TIMEDATE,
                TIMEDATE_PATH,
                TIMEDATE,
                method,
                args,
                None,
                Gio.DBusCallFlags.ALLOW_INTERACTIVE_AUTHORIZATION,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error as err:
            Gio.dbus_error_strip_remote_error(err)
            msg = f"{what}: {err.message}"
            raise SettingError(msg) from err

    # Time zone, automatic and manual time ---------------------------------------------------------------------

    def timezone(self) -> str:
        """The time zone (e.g. Europe/Berlin)."""
        return str(self._get("Timezone"))

    def timezones(self) -> list[str]:
        """Every time zone the system knows."""
        try:
            reply = self.bus.call_sync(
                TIMEDATE,
                TIMEDATE_PATH,
                TIMEDATE,
                "ListTimezones",
                None,
                None,
                Gio.DBusCallFlags.NONE,
                CALL_TIMEOUT_MS,
                None,
            )
        except GLib.Error:
            return [self.timezone()]
        return list(reply.unpack()[0])

    def set_timezone(self, zone: str) -> None:
        """Change the time zone (asks for the administrator password unless polkit allows it)."""
        if zone not in self.timezones():
            msg = f"{zone!r} is not a time zone"
            raise SettingError(msg)
        self._call("SetTimezone", GLib.Variant("(sb)", (zone, True)), "the time zone was not changed")

    def automatic(self) -> bool:
        """Whether the time is set from the network."""
        return bool(self._get("NTP"))

    def set_automatic(self, on: bool) -> None:  # noqa: FBT001 - a switch
        """Set the time from the network, or not."""
        if on and not self._get("CanNTP"):
            msg = "no network time service is installed (systemd-timesyncd)"
            raise SettingError(msg)
        self._call("SetNTP", GLib.Variant("(bb)", (on, True)), "automatic time was not changed")

    def set_time(self, when: datetime) -> None:
        """Set the clock (only when automatic time is off)."""
        if self.automatic():
            msg = "turn automatic time off first"
            raise SettingError(msg)
        usec = round(when.timestamp() * US_PER_S)
        self._call("SetTime", GLib.Variant("(xbb)", (usec, False, True)), "the time was not changed")

    # Time servers ---------------------------------------------------------------------------------------------

    def time_servers(self) -> str:
        """The NTP servers in use ("" means the distribution's defaults)."""
        return power.effective(self.timesyncd, "NTP") or ""

    def set_time_servers(self, servers: str) -> None:
        """Use these servers (space-separated; empty: the defaults); asks for the administrator password."""
        try:
            client.ask(["time-servers", " ".join(servers.split())], "the time servers were not changed", self.helper)
        except client.HelperError as err:
            raise SettingError(str(err)) from err

    # Formats --------------------------------------------------------------------------------------------------

    def clock_format(self) -> str:
        """12h or 24h."""
        return self.interface.get("clock-format")

    def set_clock_format(self, value: str) -> None:
        """Use a 12- or 24-hour clock in apps that follow the desktop setting."""
        if value not in {"12h", "24h"}:
            msg = "the clock is 12h or 24h"
            raise SettingError(msg)
        self.interface.set("clock-format", value)

    def time_locale(self) -> str:
        """The locale for dates (LC_TIME), as NeoDesk set it or the session has it."""
        return self.hypr.settings.env.get("LC_TIME") or os.environ.get("LC_TIME") or os.environ.get("LANG", "C.UTF-8")

    def set_time_locale(self, name: str) -> None:
        """Format dates (and start weeks) as ``name`` does, for programs started from now on."""
        if locale_facts(name) is None:
            msg = f"{name} is not installed on this system"
            raise SettingError(msg)
        self.hypr.set_env("LC_TIME", name)
