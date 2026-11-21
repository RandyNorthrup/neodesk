"""The clock flyout's source: systemd-timedated over D-Bus (what timedatectl talks to), without starting a program.

desktop-menus' clock ran ``timedatectl show`` when it opened and every 15 s, and ``timedatectl set-…`` for each
change. This asks timedated directly: the same properties, the same calls (interactive, so polkit may ask), and
errors worded as timedatectl worded them ("Failed to set time zone: …").
"""

import logging
import os
from collections.abc import Callable
from dataclasses import dataclass

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

log = logging.getLogger(__name__)

TIMEDATE, TIMEDATE_PATH = "org.freedesktop.timedate1", "/org/freedesktop/timedate1"
PROPERTIES = "org.freedesktop.DBus.Properties"
READ_TIMEOUT_MS = 3000
CHANGE_TIMEOUT_MS = 120_000  # polkit may ask for a password first
LOCALTIME = "/etc/localtime"
USEC = 1_000_000

type Done = Callable[[str], None]  # gets "" on success, else timedatectl's message


@dataclass(frozen=True)
class TimeState:
    """What timedatectl show reported."""

    timezone: str
    ntp: bool
    synced: bool
    can_ntp: bool


def local_zone(localtime: str = LOCALTIME) -> str:
    """The system time zone straight from /etc/localtime (instant, before timedated has answered)."""
    target = os.path.realpath(localtime)
    return target.split("/zoneinfo/", 1)[1] if "/zoneinfo/" in target else "UTC"


def plain(error: GLib.Error) -> str:
    """A D-Bus error's own message, without GDBus's "GDBus.Error:name: " prefix (as timedatectl prints it)."""
    if Gio.DBusError.get_remote_error(error):
        return error.message.split(": ", 1)[-1]
    return error.message


def state_of(props: dict[str, object]) -> TimeState:
    """The flyout's reading of timedated's properties."""
    return TimeState(
        str(props.get("Timezone") or "UTC"),
        bool(props.get("NTP")),
        bool(props.get("NTPSynchronized")),
        bool(props.get("CanNTP")),
    )


class TimeDate:
    """timedated's state (None until it has answered), followed by signal; ``listeners`` hear every change."""

    def __init__(self, bus: Gio.DBusConnection | None) -> None:
        """Follow timedated on the system ``bus`` (None: nothing to follow)."""
        self.bus = bus
        self.state: TimeState | None = None
        self.listeners: list[Callable[[], None]] = []
        if bus is not None:
            bus.signal_subscribe(
                TIMEDATE,
                PROPERTIES,
                "PropertiesChanged",
                TIMEDATE_PATH,
                None,
                Gio.DBusSignalFlags.NONE,
                lambda *_args: self.refresh(),
            )

    def refresh(self) -> None:
        """Read timedated's properties again (it is started on demand and exits when idle)."""
        if self.bus is None:
            return

        def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                reply = conn.call_finish(result)
            except GLib.Error as error:
                log.debug("timedated not readable: %s", error.message)
                return
            self.state = state_of(reply.unpack()[0])
            for listener in list(self.listeners):
                listener()

        self.bus.call(
            TIMEDATE,
            TIMEDATE_PATH,
            PROPERTIES,
            "GetAll",
            GLib.Variant("(s)", (TIMEDATE,)),
            GLib.VariantType("(a{sv})"),
            Gio.DBusCallFlags.NONE,
            READ_TIMEOUT_MS,
            None,
            callback=done,
        )

    def zones(self, then: Callable[[list[str]], None]) -> None:
        """The time zones timedatectl list-timezones lists."""
        if self.bus is None:
            then([])
            return

        def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                then(list(conn.call_finish(result).unpack()[0]))
            except GLib.Error as error:
                log.debug("no time zone list: %s", error.message)
                then([])

        self.bus.call(
            TIMEDATE,
            TIMEDATE_PATH,
            TIMEDATE,
            "ListTimezones",
            None,
            GLib.VariantType("(as)"),
            Gio.DBusCallFlags.NONE,
            READ_TIMEOUT_MS,
            None,
            callback=done,
        )

    def _change(self, method: str, params: GLib.Variant, what: str, done: Done) -> None:
        if self.bus is None:
            done(f"Failed to set {what}: timedated is not available")
            return

        def finished(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
            try:
                conn.call_finish(result)
            except GLib.Error as error:
                done(f"Failed to set {what}: {plain(error)}")
            else:
                done("")
            self.refresh()

        self.bus.call(
            TIMEDATE,
            TIMEDATE_PATH,
            TIMEDATE,
            method,
            params,
            None,
            Gio.DBusCallFlags.ALLOW_INTERACTIVE_AUTHORIZATION,
            CHANGE_TIMEOUT_MS,
            None,
            callback=finished,
        )

    def set_ntp(self, *, on: bool, done: Done) -> None:
        """Turn automatic time on or off (timedatectl set-ntp)."""
        self._change("SetNTP", GLib.Variant("(bb)", (on, True)), "ntp", done)

    def set_timezone(self, zone: str, done: Done) -> None:
        """Change the time zone (timedatectl set-timezone)."""
        self._change("SetTimezone", GLib.Variant("(sb)", (zone, True)), "time zone", done)

    def set_time(self, epoch_seconds: float, done: Done) -> None:
        """Set the clock to a moment, in seconds since the epoch (timedatectl set-time)."""
        self._change("SetTime", GLib.Variant("(xbb)", (int(epoch_seconds * USEC), False, True)), "time", done)
