"""Keep awake, the one implementation the bar's power flyout and Settings' Power page share.

desktop-menus' keep awake: a systemd inhibitor (idle and sleep, and the lid switch when chosen) held by the user unit
keep-awake.service. The unit is the single source of truth: it is started and stopped through systemd's own D-Bus
API (not systemctl or systemd-run), followed by signal, and it outlives whichever program started it, so the bar, the
desktop process and a terminal all see and change the same state. When it ends and how it was chosen are kept in the
state file next to it, and the lid preference in its own file, as desktop-menus kept them.

A start or stop shows at once as what was asked (no switch flips back while systemd works); what systemd then says
replaces it.
"""

import json
import logging
import shutil
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

from gi.repository import Gio, GLib  # Gio and GLib have one version: nothing to require

if TYPE_CHECKING:
    from neodesk import paths

log = logging.getLogger(__name__)

PROPERTIES = "org.freedesktop.DBus.Properties"
SYSTEMD = "org.freedesktop.systemd1"
SYSTEMD_PATH = "/org/freedesktop/systemd1"
SYSTEMD_MANAGER = "org.freedesktop.systemd1.Manager"
SYSTEMD_UNIT = "org.freedesktop.systemd1.Unit"
KEEP_AWAKE_UNIT = "keep-awake.service"
STATE_FILE = "keep-awake.json"  # in the runtime folder: when it ends and how it was chosen, while the unit runs
LID_FILE = "keep-awake-lid"  # in the state folder: "on" to hold the lid switch too
CALL_TIMEOUT_MS = 3000
ACTIVE_STATES = {"active", "activating", "reloading"}
JOB_PARAMS = 5  # a D-Bus signal callback gets (connection, sender, path, interface, signal, parameters)

type Changed = Callable[[], None]


def call(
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
            log.debug("%s.%s failed: %s", interface, method, error.message)
            value = None
        if then is not None:
            then(value)

    reply_type = GLib.VariantType(reply) if reply else None
    bus.call(
        name, path, interface, method, params, reply_type, Gio.DBusCallFlags.NONE, CALL_TIMEOUT_MS, None, callback=done
    )


def unit_path(unit: str) -> str:
    """The D-Bus object path systemd gives ``unit`` (every byte that is not a letter or digit as _xx)."""
    escaped = "".join(ch if ch.isascii() and ch.isalnum() else f"_{ord(ch):02x}" for ch in unit)
    return f"{SYSTEMD_PATH}/unit/{escaped}"


def files(xdg: paths.XdgDirs) -> tuple[Path, Path]:
    """The state file and the lid preference (the state file in the state folder without a runtime folder)."""
    return (xdg.runtime_dir or xdg.state_home) / STATE_FILE, xdg.state_home / LID_FILE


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

        The unit is followed by signal (it appearing, going, or changing state), so a flyout or a page opens already
        showing whether keep awake is on, without asking systemd first.
        """
        self.bus, self.state_file, self.lid_file = bus, state_file, lid_file
        self.state: Awake | None = None
        self.listeners: list[Changed] = []
        self._latest = 0  # the number of the latest start or stop
        self._working = 0  # starts and stops systemd has not finished
        if bus is None:
            return
        call(bus, (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "Subscribe"), None, None)  # systemd signals only then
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

    @property
    def available(self) -> bool:
        """Whether systemd's user instance can be reached (there is a session bus)."""
        return self.bus is not None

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
        """Read whether the unit runs (and, if it does, the state file next to it).

        A reading begun or finished while a start or stop is under way is dropped: that start or stop reads the
        unit when systemd has finished it.
        """
        latest, quiet = self._latest, self._working == 0

        def read(state: Awake | None) -> None:
            if quiet and self._working == 0 and self._latest == latest:
                self._set(state)

        self._read(read)

    def _read(self, then: Callable[[Awake | None], None]) -> None:
        if self.bus is None:
            return
        bus = self.bus

        def unit(reply: GLib.Variant | None) -> None:
            if reply is None:  # no such unit: keep awake is off
                then(None)
                return
            path = reply.get_child_value(0).get_string()
            params = GLib.Variant("(ss)", (SYSTEMD_UNIT, "ActiveState"))
            call(bus, (SYSTEMD, path, PROPERTIES, "Get"), params, "(v)", state)

        def state(reply: GLib.Variant | None) -> None:
            active = reply is not None and reply.get_child_value(0).get_variant().get_string() in ACTIVE_STATES
            then(self._read_state() if active else None)

        call(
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

    def _begin(self, asked: Awake | None) -> int:
        """A start or stop begins: it shows at once as ``asked``; its number."""
        self._latest += 1
        self._working += 1
        self._set(asked)
        return self._latest

    def _finished(self, number: int) -> None:
        """Systemd has finished the start or stop ``number``: the latest one shows what the unit is now."""

        def read(state: Awake | None) -> None:
            self._working -= 1
            if number == self._latest:
                self._set(state)

        self._read(read)

    def stop(self) -> None:
        """Release the inhibitor (sleep and idle as usual)."""
        if self.bus is None:
            return
        bus = self.bus
        number = self._begin(None)

        def reset(_reply: GLib.Variant | None) -> None:
            call(
                bus,
                (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit"),
                GLib.Variant("(s)", (KEEP_AWAKE_UNIT,)),
                None,
                lambda _r: self._finished(number),
            )

        call(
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
        self._save(until, lid=lid, choice=choice)
        number = self._begin(Awake(until, lid=lid, choice=choice))

        def stopped(_reply: GLib.Variant | None) -> None:
            call(
                bus,
                (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "ResetFailedUnit"),
                GLib.Variant("(s)", (KEEP_AWAKE_UNIT,)),
                None,
                lambda _r: call(
                    bus,
                    (SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER, "StartTransientUnit"),
                    start,
                    "(o)",
                    lambda _r: self._finished(number),
                ),
            )

        call(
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
