"""The battery flyout's sources: UPower, power-profiles-daemon and keep awake, without starting any program.

``Power`` follows UPower's battery and power-profiles-daemon by signal, so the flyout opens with what is current and
changes while it is open. ``KeepAwake`` is desktop-menus' keep awake: a systemd inhibitor (idle and sleep, and the
lid switch when chosen) held by the user unit keep-awake.service. It starts and stops that unit through systemd's
own D-Bus API instead of systemctl and systemd-run, and keeps the same state file and lid preference, so both read
the same state.
"""

import json
import logging
import shutil
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

log = logging.getLogger(__name__)

PROPERTIES = "org.freedesktop.DBus.Properties"
UPOWER = "org.freedesktop.UPower"
UPOWER_PATH = "/org/freedesktop/UPower"
UPOWER_BATTERY = "/org/freedesktop/UPower/devices/battery_BAT0"
UPOWER_DEVICE = "org.freedesktop.UPower.Device"
PROFILES = "org.freedesktop.UPower.PowerProfiles"
PROFILES_PATH = "/org/freedesktop/UPower/PowerProfiles"
SYSTEMD = "org.freedesktop.systemd1"
SYSTEMD_PATH = "/org/freedesktop/systemd1"
SYSTEMD_MANAGER = "org.freedesktop.systemd1.Manager"
SYSTEMD_UNIT = "org.freedesktop.systemd1.Unit"
KEEP_AWAKE_UNIT = "keep-awake.service"
CALL_TIMEOUT_MS = 3000
ACTIVE_STATES = {"active", "activating", "reloading"}
JOB_PARAMS = 5  # a D-Bus signal callback gets (connection, sender, path, interface, signal, parameters)

type Changed = Callable[[], None]


def _call(
    bus: Gio.DBusConnection,
    target: tuple[str, str, str, str],
    params: GLib.Variant | None,
    reply: str | None,
    then: Callable[[GLib.Variant | None], None] | None = None,
) -> None:
    """Call without waiting; ``then`` gets the reply, or None when the call failed (the service is missing)."""
    name, path, interface, method = target

    def done(conn: Gio.DBusConnection, result: Gio.AsyncResult) -> None:
        try:
            value: GLib.Variant | None = conn.call_finish(result)
        except GLib.Error as error:
            log.debug("power: %s.%s failed: %s", interface, method, error.message)
            value = None
        if then is not None:
            then(value)

    reply_type = GLib.VariantType(reply) if reply else None
    bus.call(
        name, path, interface, method, params, reply_type, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None, callback=done
    )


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

        _call(bus, (name, path, PROPERTIES, "GetAll"), GLib.Variant("(s)", (interface,)), "(a{sv})", got)

    def set_profile(self, profile: str) -> None:
        """Switch power-profiles-daemon to ``profile`` (its change signal then updates ``profile``)."""
        if self.bus is not None:
            params = GLib.Variant("(ssv)", (PROFILES, "ActiveProfile", GLib.Variant("s", profile)))
            _call(self.bus, (PROFILES, PROFILES_PATH, PROPERTIES, "Set"), params, None)


def unit_path(unit: str) -> str:
    """The D-Bus object path systemd gives ``unit`` (every byte that is not a letter or digit as _xx)."""
    escaped = "".join(ch if ch.isascii() and ch.isalnum() else f"_{ord(ch):02x}" for ch in unit)
    return f"{SYSTEMD_PATH}/unit/{escaped}"


@dataclass(frozen=True)
class Awake:
    """Keep awake while it is on.

    ``until`` is when it ends (None: until turned off), ``lid`` whether it holds the lid switch too, and ``choice``
    the option chosen (its duration in seconds, None for "until I turn it off").
    """

    until: float | None
    lid: bool
    choice: int | None


class KeepAwake:
    """The keep-awake inhibitor (``state`` is None while it is off); ``listeners`` hear when it changes."""

    def __init__(self, bus: Gio.DBusConnection | None, state_file: Path, lid_file: Path) -> None:
        """Keep awake through the systemd user instance on the session ``bus``, followed from now on.

        The unit is followed by signal (it appearing, going, or changing state), so a flyout opens already showing
        whether keep awake is on, without asking systemd first.
        """
        self.bus, self.state_file, self.lid_file = bus, state_file, lid_file
        self.state: Awake | None = None
        self.listeners: list[Changed] = []
        if bus is None:
            return
        _call(bus, (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "Subscribe"), None, None)  # systemd signals only then
        bus.signal_subscribe(
            SYSTEMD,
            PROPERTIES,
            "PropertiesChanged",
            unit_path(KEEP_AWAKE_UNIT),
            SYSTEMD_UNIT,
            Gio.DBusSignalFlags.NONE,
            lambda *_: self.refresh(),
        )
        for member in ("UnitNew", "UnitRemoved"):
            bus.signal_subscribe(
                SYSTEMD,
                SYSTEMD_MANAGER,
                member,
                SYSTEMD_PATH,
                KEEP_AWAKE_UNIT,
                Gio.DBusSignalFlags.NONE,
                lambda *_: self.refresh(),
            )
        bus.signal_subscribe(  # a start or stop finished (its unit is the third argument)
            SYSTEMD, SYSTEMD_MANAGER, "JobRemoved", SYSTEMD_PATH, None, Gio.DBusSignalFlags.NONE, self._job_removed
        )
        self.refresh()

    def _job_removed(self, *args: object) -> None:
        params = args[JOB_PARAMS] if len(args) > JOB_PARAMS else None
        if isinstance(params, GLib.Variant) and params.get_child_value(2).get_string() == KEEP_AWAKE_UNIT:
            self.refresh()

    @property
    def lid_preference(self) -> bool:
        """Whether keep awake also holds the lid switch the next time it is turned on."""
        try:
            return self.lid_file.read_text(encoding="utf-8").strip() == "on"
        except OSError:
            return False

    def refresh(self) -> None:
        """Read whether the unit runs (and, if it does, the state file next to it)."""
        if self.bus is None:
            return
        bus = self.bus

        def unit(reply: GLib.Variant | None) -> None:
            if reply is None:  # no such unit: keep awake is off
                self._set(None)
                return
            path = reply.get_child_value(0).get_string()
            params = GLib.Variant("(ss)", (SYSTEMD_UNIT, "ActiveState"))
            _call(bus, (SYSTEMD, path, PROPERTIES, "Get"), params, "(v)", state)

        def state(reply: GLib.Variant | None) -> None:
            active = reply is not None and reply.get_child_value(0).get_variant().get_string() in ACTIVE_STATES
            self._set(self._read_state() if active else None)

        _call(
            bus,
            (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "GetUnit"),
            GLib.Variant("(s)", (KEEP_AWAKE_UNIT,)),
            "(o)",
            unit,
        )

    def _read_state(self) -> Awake:
        try:
            saved = json.loads(self.state_file.read_text(encoding="utf-8"))
        except OSError, ValueError:
            return Awake(None, lid=False, choice=None)
        until, lid, choice = saved.get("until"), saved.get("lid"), saved.get("choice")
        return Awake(
            float(until) if isinstance(until, int | float) else None,
            lid=lid is True,
            choice=choice if isinstance(choice, int) else None,
        )

    def _set(self, state: Awake | None) -> None:
        self.state = state
        for listener in list(self.listeners):
            listener()

    def stop(self) -> None:
        """Release the inhibitor (sleep and idle as usual)."""
        if self.bus is None:
            return
        bus = self.bus

        def reset(_reply: GLib.Variant | None) -> None:
            _call(
                bus,
                (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit"),
                GLib.Variant("(s)", (KEEP_AWAKE_UNIT,)),
                None,
                lambda _r: self.refresh(),
            )

        _call(
            bus,
            (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit"),
            GLib.Variant("(ss)", (KEEP_AWAKE_UNIT, "replace")),
            "(o)",
            reset,
        )

    def start(self, until: float | None, *, lid: bool, choice: int | None) -> None:
        """Hold the inhibitor until the epoch ``until`` (None: until turned off); ``choice`` is the option chosen."""
        if self.bus is None:
            return
        bus = self.bus
        what = "idle:sleep" + (":handle-lid-switch" if lid else "")
        seconds = "infinity" if until is None else str(max(1, int(until - time.time())))
        ends = "until turned off" if until is None else f"until {time.strftime('%-I:%M %p', time.localtime(until))}"
        inhibit = shutil.which("systemd-inhibit") or "/usr/bin/systemd-inhibit"
        argv = [
            inhibit,
            f"--what={what}",
            "--who=Keep awake",
            f"--why=Keep awake {ends} (power menu)",
            "--mode=block",
            "sleep",
            seconds,
        ]
        unit_properties = [
            ("Description", GLib.Variant("s", f"Keep awake {ends}")),
            ("ExecStart", GLib.Variant("a(sasb)", [(inhibit, argv, False)])),
        ]
        start = GLib.Variant("(ssa(sv)a(sa(sv)))", (KEEP_AWAKE_UNIT, "replace", unit_properties, []))

        def started(_reply: GLib.Variant | None) -> None:
            self.refresh()

        def stopped(_reply: GLib.Variant | None) -> None:
            _call(
                bus,
                (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit"),
                GLib.Variant("(s)", (KEEP_AWAKE_UNIT,)),
                None,
                lambda _r: _call(
                    bus, (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StartTransientUnit"), start, "(o)", started
                ),
            )

        self._save(until, lid=lid, choice=choice)
        _call(
            bus,
            (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StopUnit"),
            GLib.Variant("(ss)", (KEEP_AWAKE_UNIT, "replace")),
            "(o)",
            stopped,
        )

    def _save(self, until: float | None, *, lid: bool, choice: int | None) -> None:
        try:
            self.state_file.parent.mkdir(parents=True, exist_ok=True)
            self.state_file.write_text(json.dumps({"until": until, "lid": lid, "choice": choice}), encoding="utf-8")
        except OSError:
            log.exception("keep awake: its state could not be saved")

    def toggle_lid(self) -> None:
        """Switch "also with the lid closed", and apply it at once while keep awake is on."""
        lid = not (self.state.lid if self.state is not None else self.lid_preference)
        try:
            self.lid_file.parent.mkdir(parents=True, exist_ok=True)
            self.lid_file.write_text("on" if lid else "off", encoding="utf-8")
        except OSError:
            log.exception("keep awake: the lid preference could not be saved")
        if self.state is not None:
            self.start(self.state.until, lid=lid, choice=self.state.choice)
        else:
            self._set(None)
