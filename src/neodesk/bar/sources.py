"""Where the bar's items get their state, and how they hear about changes (no polling where there is a signal).

Each source reads the current state with ``read`` and calls back whenever it may have changed. Reading never
blocks for long: Hyprland answers on its socket in about a millisecond, the battery is two small kernel files,
and the volume is asked of ``pactl`` without waiting for it.
"""

import datetime as dt
import json
import logging
import os
import socket
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.bar import text  # noqa: E402
from neodesk.settings.backends.network import NM, NMClient  # noqa: E402 - libnm's typed boundary

log = logging.getLogger(__name__)
Changed = Callable[[], None]
MS_PER_S = 1000
SECONDS_PER_MINUTE = 60
POWER_SUPPLY = Path("/sys/class/power_supply")
BATTERY_REFRESH_S = 60  # the kernel's capacity also changes without UPower saying so
UPOWER = "org.freedesktop.UPower"
UPOWER_DISPLAY = "/org/freedesktop/UPower/devices/DisplayDevice"
PROPERTIES = "org.freedesktop.DBus.Properties"
SPECIAL_PREFIX = "special:"  # scratchpads such as the GBA overlay; Waybar's show-special defaults to false
WORKSPACE_EVENTS = ("workspace", "monitor", "focusedmon", "activespecial")


class Coalesce:
    """Calls ``changed`` once, from the main loop, however many times ``poke`` was called before it ran."""

    def __init__(self, changed: Changed) -> None:
        """Wrap ``changed``."""
        self.changed, self.pending = changed, False

    def poke(self, *_args: object) -> None:
        """Ask for one call to ``changed`` soon."""
        if not self.pending:
            self.pending = True
            GLib.idle_add(self._run)

    def _run(self) -> bool:
        self.pending = False
        self.changed()
        return False


# Hyprland -------------------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Workspace:
    """A workspace with a button (special workspaces, such as scratchpads, have none: Waybar hid them)."""

    id: int
    name: str
    monitor: str


@dataclass(frozen=True)
class Workspaces:
    """Every numbered workspace and which one each monitor shows."""

    all: tuple[Workspace, ...]
    active: dict[str, int]

    def on(self, monitor: str) -> list[Workspace]:
        """The workspaces of ``monitor``, in number order (Waybar's ``all-outputs: false``)."""
        return sorted((w for w in self.all if w.monitor == monitor), key=lambda w: w.id)


def hyprland_dir(environ: dict[str, str] | None = None) -> Path | None:
    """The running Hyprland's socket folder, or None outside Hyprland."""
    env = os.environ if environ is None else environ
    runtime, signature = env.get("XDG_RUNTIME_DIR"), env.get("HYPRLAND_INSTANCE_SIGNATURE")
    return Path(runtime) / "hypr" / signature if runtime and signature else None


class Hyprland:
    """Hyprland's request socket (answers in ~1 ms) and its event socket."""

    def __init__(self, folder: Path) -> None:
        """Talk to the Hyprland whose sockets are in ``folder``."""
        self.folder = folder
        self._events: Gio.SocketConnection | None = None
        self._listeners: list[Callable[[str, str], None]] = []

    def request(self, command: str) -> str:
        """Send one request (as ``hyprctl`` would) and return the answer."""
        with socket.socket(socket.AF_UNIX) as conn:
            conn.connect(str(self.folder / ".socket.sock"))
            conn.sendall(command.encode())
            chunks = []
            while chunk := conn.recv(65536):
                chunks.append(chunk)
        return b"".join(chunks).decode(errors="replace")

    def workspaces(self) -> Workspaces:
        """The numbered workspaces and each monitor's active one."""
        listed = json.loads(self.request("j/workspaces"))
        monitors = json.loads(self.request("j/monitors"))
        found = tuple(
            Workspace(int(w["id"]), str(w["name"]), str(w["monitor"]))
            for w in listed
            if "id" in w and not str(w.get("name", "")).startswith(SPECIAL_PREFIX)
        )
        return Workspaces(found, {str(m["name"]): int(m["activeWorkspace"]["id"]) for m in monitors})

    def switch_to(self, workspace: int) -> None:
        """Show ``workspace`` (what clicking a Waybar workspace button did)."""
        self.request(f"dispatch hl.dsp.focus({{ workspace = {workspace} }})")

    def listen(self, handler: Callable[[str, str], None]) -> None:
        """Call ``handler(event, data)`` for every Hyprland event (one event connection, shared)."""
        self._listeners.append(handler)
        if self._events is not None:
            return
        client = Gio.SocketClient.new()
        try:
            self._events = client.connect(Gio.UnixSocketAddress.new(str(self.folder / ".socket2.sock")), None)
        except GLib.Error as error:
            log.warning("cannot follow Hyprland's events (%s); the bar will not see workspace changes", error.message)
            return
        lines = Gio.DataInputStream.new(self._events.get_input_stream())

        def got(stream: Gio.DataInputStream, result: Gio.AsyncResult) -> None:
            try:
                line, _length = stream.read_line_finish_utf8(result)
            except GLib.Error:
                return
            if line is None:  # Hyprland went away
                return
            event, _sep, data = line.partition(">>")
            for listener in self._listeners:
                listener(event, data)
            stream.read_line_async(GLib.PRIORITY_DEFAULT, None, got)

        lines.read_line_async(GLib.PRIORITY_DEFAULT, None, got)

    def watch(self, changed: Changed, events: Sequence[str] = WORKSPACE_EVENTS) -> None:
        """Call ``changed`` (coalesced) after any event whose name contains one of ``events``."""
        coalesce = Coalesce(changed)
        self.listen(lambda event, _data: coalesce.poke() if any(e in event for e in events) else None)


# Clock ----------------------------------------------------------------------------------------------------


def watch_minutes(changed: Changed, now: Callable[[], dt.datetime] = dt.datetime.now) -> None:
    """Call ``changed`` at the start of every minute (re-aligned each time, so it never drifts)."""

    def tick() -> bool:
        changed()
        schedule()
        return False

    def schedule() -> None:
        current = now()
        ms = (SECONDS_PER_MINUTE - current.second) * MS_PER_S - current.microsecond // MS_PER_S
        GLib.timeout_add(max(1, ms), tick)

    schedule()


# Battery --------------------------------------------------------------------------------------------------


# Waybar's battery module (src/modules/battery.cpp at tag 0.16.0) is followed line for line below, for what decides
# the item and its tooltip: the capacity, the state and the time estimate. Values are the kernel's: µA, µAh, µV, µW,
# µWh and seconds. Waybar adds them up over every battery in C integers, then works out the estimate in C floats.
MICRO = 1_000_000
PERCENT = 100
SECONDS_PER_HOUR = 3600
UINT32 = 1 << 32  # Waybar's totals are unsigned 32-bit: a negative difference wraps around
STATUS_ORDER = ("Unknown", "Full", "Not charging", "Discharging")  # status_gt: the earlier, the "greater"
DISCHARGING, CHARGING = text.Power.DISCHARGING.value, text.Power.CHARGING.value
NOT_CHARGING, UNKNOWN = text.Power.NOT_CHARGING.value, text.Power.UNKNOWN.value


@dataclass(frozen=True)
class Cell:
    """One battery's attributes as Waybar reads them (None: missing or not a number)."""

    status: str
    current_now: int | None = None  # current_now, else current_avg; made positive
    time_to_empty_now: int | None = None
    time_to_full_now: int | None = None
    voltage_now: int | None = None  # voltage_now, else voltage_avg
    charge_full: int | None = None
    charge_full_design: int | None = None
    charge_now: int | None = None
    power_now: int | None = None  # made positive
    energy_now: int | None = None
    energy_full: int | None = None
    energy_full_design: int | None = None
    capacity: int | None = None  # the kernel's, used only when neither charge nor energy gives one


@dataclass(frozen=True)
class Adapter:
    """What Waybar takes for the charger: the last power supply listed with an ``online`` or ``status`` file.

    Waybar does not check its type, so on a machine that lists the battery after the charger (the owner's MacBook:
    ADP1, BAT0) it is the battery, which has no ``online``. Waybar then reads an uninitialised bool, which its
    build took as false (seen in a headless Sway: "Not charging" and "Unknown" were never taken for Plugged); here a
    missing ``online`` is false.
    """

    online: bool
    status: str


def _status_greater(a: str, b: str) -> bool:
    """Waybar's ``status_gt``: Unknown > Full > Not charging > Discharging > Charging (and any other state)."""
    if a == b:
        return False
    for rank, name in enumerate(STATUS_ORDER):
        if a == name:
            return b not in STATUS_ORDER[:rank]
    return False


def _number(path: Path) -> int | None:
    """The integer at the start of a kernel attribute (``std::ifstream >> n``), or None."""
    try:
        words = path.read_text(encoding="utf-8").split()
    except OSError:
        return None
    try:
        return int(words[0]) if words else None
    except ValueError:
        return None


def _line(path: Path) -> str | None:
    """The first line of an attribute (``std::getline``), or None when it is missing or empty."""
    try:
        with path.open(encoding="utf-8") as attribute:
            first = attribute.readline()
    except OSError:
        return None
    return first.removesuffix("\n") if first else None


def _word(path: Path) -> str:
    """The first word of an attribute (``std::ifstream >> s``), "" when there is none."""
    words = (_line(path) or "").split()
    return words[0] if words else ""


def _first(*values: int | None) -> int | None:
    return next((v for v in values if v is not None), None)


def _absolute(value: int | None) -> int | None:
    return abs(value) if value is not None else None


def read_cell(folder: Path, adapter: Path | None) -> Cell:
    """A battery's attributes, read as Waybar reads them (without a status of its own, the charger's)."""
    status = _line(folder / "status")
    if status is None and adapter is not None:
        status = _line(adapter / "status")
    return Cell(
        status=status or "",
        current_now=_absolute(_first(_number(folder / "current_now"), _number(folder / "current_avg"))),
        time_to_empty_now=_number(folder / "time_to_empty_now"),
        time_to_full_now=_number(folder / "time_to_full_now"),
        voltage_now=_first(_number(folder / "voltage_now"), _number(folder / "voltage_avg")),
        charge_full=_number(folder / "charge_full"),
        charge_full_design=_number(folder / "charge_full_design"),
        charge_now=_number(folder / "charge_now"),
        power_now=_absolute(_number(folder / "power_now")),
        energy_now=_number(folder / "energy_now"),
        energy_full=_number(folder / "energy_full"),
        energy_full_design=_number(folder / "energy_full_design"),
        capacity=_number(folder / "capacity"),
    )


def _is_battery(folder: Path) -> bool:
    """Waybar's test: capacity or charge_now, uevent and status, of type Battery, and not a device's own battery."""
    if not ((folder / "capacity").exists() or (folder / "charge_now").exists()):
        return False
    if not ((folder / "uevent").exists() and (folder / "status").exists()):
        return False
    return _word(folder / "type") == "Battery" and _word(folder / "scope").lower() != "device"


def _round(value: float) -> int:
    """C's ``round`` and ``lround``: halves away from zero (the values here are never negative)."""
    return int(value + 0.5)


@dataclass
class _Values:
    """One battery's values while Waybar works out the missing ones from the others (None: not known)."""

    current: int | None
    voltage: int | None
    power: int | None
    charge_now: int | None
    charge_full: int | None
    energy: int | None
    energy_full: int | None
    capacity: int | None


def _capacity_of(cell: Cell) -> int | None:
    """From charge, else energy, else the kernel's own figure."""
    if cell.charge_now is not None and cell.charge_full:
        return _round(PERCENT * cell.charge_now / cell.charge_full)
    if cell.energy_now is not None and cell.energy_full:
        return _round(PERCENT * cell.energy_now / cell.energy_full)
    return cell.capacity


def _voltage_from_energy(v: _Values) -> None:
    if v.energy is None:
        return
    if v.charge_now:
        v.voltage = MICRO * v.energy // v.charge_now
    elif v.capacity is not None and v.charge_full is not None:
        v.charge_now = v.charge_full * v.capacity // PERCENT
        if v.charge_full and v.capacity:
            v.voltage = MICRO * v.energy * PERCENT // v.charge_full // v.capacity


def _voltage_from_energy_full(v: _Values) -> None:
    if v.energy_full is None:
        return
    if v.charge_full:
        v.voltage = MICRO * v.energy_full // v.charge_full
    elif v.charge_now is not None and v.capacity is not None:
        if v.capacity:
            v.charge_full = PERCENT * v.charge_now // v.capacity
        if v.charge_now:
            v.voltage = PERCENT * PERCENT * v.energy_full * v.capacity // v.charge_now


def _voltage(v: _Values, cell: Cell) -> None:
    """Without a voltage: from power and current, the design figures, or energy and charge."""
    if v.voltage is not None:
        return
    if v.power is not None and v.current:
        v.voltage = MICRO * v.power // v.current
    elif cell.energy_full_design is not None and cell.charge_full_design:
        v.voltage = MICRO * cell.energy_full_design // cell.charge_full_design
    elif v.energy is not None:
        _voltage_from_energy(v)
    else:
        _voltage_from_energy_full(v)


def _missing_capacity(v: _Values, voltage: int) -> None:
    """Without a capacity: from charge and energy."""
    if v.charge_now is not None and v.energy_full is not None:
        if v.energy_full:
            v.capacity = v.charge_now * voltage // (PERCENT * PERCENT) // v.energy_full
    elif v.charge_full is not None and v.energy is not None:
        if v.charge_now is None and voltage:
            v.charge_now = MICRO * v.energy // voltage
        if voltage and v.charge_full:
            v.capacity = PERCENT * MICRO * v.energy // voltage // v.charge_full


def _energies(v: _Values, voltage: int) -> None:
    """Without energy figures: from charge and voltage, or the capacity."""
    if v.energy is None:
        if v.charge_now is not None:
            v.energy = v.charge_now * voltage // MICRO
        elif v.capacity is not None and v.charge_full is not None:
            v.energy = voltage * v.capacity * v.charge_full // MICRO // PERCENT
        elif v.capacity is not None and v.energy_full:
            v.energy = v.capacity * v.energy_full // PERCENT
    if v.energy_full is None:
        if v.charge_full is not None:
            v.energy_full = v.charge_full * voltage // MICRO
        elif v.charge_now is not None and v.capacity:
            v.energy_full = v.charge_now * voltage // v.capacity // (PERCENT * PERCENT)
        elif v.capacity and v.energy:
            v.energy_full = PERCENT * v.energy // v.capacity


def _derive(cell: Cell) -> _Values:
    """Work out what the battery does not report, step for step as Waybar's ``getInfos`` (integer arithmetic)."""
    v = _Values(
        current=cell.current_now,
        voltage=cell.voltage_now,
        power=cell.power_now,
        charge_now=cell.charge_now,
        charge_full=cell.charge_full,
        energy=cell.energy_now,
        energy_full=cell.energy_full,
        capacity=_capacity_of(cell),
    )
    _voltage(v, cell)
    if v.voltage is not None:
        if v.capacity is None:
            _missing_capacity(v, v.voltage)
        _energies(v, v.voltage)
        if v.power is None and v.current is not None:
            v.power = v.voltage * v.current // MICRO
    return v


@dataclass(frozen=True)
class _Totals:
    """Every battery's values added up (None: no battery had one)."""

    capacity: int | None
    power: int | None
    energy: int | None
    energy_full: int | None


def _total(values: list[int | None]) -> int | None:
    present = [v for v in values if v is not None]
    return sum(present) % UINT32 if present else None


def _totals(cells: list[Cell]) -> _Totals:
    derived = [_derive(cell) for cell in cells]
    return _Totals(
        capacity=_total([d.capacity for d in derived]),
        power=_total([d.power for d in derived]),
        energy=_total([d.energy for d in derived]),
        energy_full=_total([d.energy_full for d in derived]),
    )


def _hours(status: str, cells: list[Cell], totals: _Totals) -> float:
    """Waybar's ``time_remaining``: hours to empty (> 0) or to full (< 0), 0 without an estimate."""
    to_empty = [c.time_to_empty_now for c in cells if c.time_to_empty_now is not None]
    to_full = [c.time_to_full_now for c in cells if c.time_to_full_now is not None]
    power, energy, energy_full = totals.power, totals.energy, totals.energy_full
    f32 = text.f32
    if status == DISCHARGING and to_empty:  # the last battery that has one
        return f32(f32(to_empty[-1]) / SECONDS_PER_HOUR) if to_empty[-1] else 0.0
    if status == DISCHARGING and power is not None and energy is not None:
        return f32(f32(energy) / power) if power else 0.0
    if status == CHARGING and to_full:
        return min(0.0, -f32(f32(to_full[-1]) / SECONDS_PER_HOUR)) if to_full[-1] else 0.0
    if status == CHARGING and energy is not None and energy_full is not None and power:
        return min(0.0, f32(-f32((energy_full - energy) % UINT32) / f32(power)))
    return 0.0


def _percent(totals: _Totals, batteries: int) -> int:
    """The capacity shown: the batteries' average (C float), else energy over full energy, rounded, at most 100."""
    f32, percent = text.f32, 0.0
    if totals.capacity is not None:
        if totals.capacity > 0:
            percent = f32(f32(totals.capacity) / batteries)
        elif totals.energy_full and totals.energy is not None:
            percent = f32(f32(f32(totals.energy) * PERCENT) / f32(totals.energy_full))
    return _round(min(percent, PERCENT))


def _reported_status(cells: list[Cell], adapter: Adapter | None) -> str:
    """The "smallest" battery state, Plugged when the charger is online and does not itself say discharging."""
    status = UNKNOWN
    for cell in cells:
        if _status_greater(status, cell.status):
            status = cell.status
    if adapter is not None and status in {DISCHARGING, NOT_CHARGING} and adapter.online:
        return text.Power.PLUGGED.value if adapter.status != DISCHARGING else status
    return status


def _adapter_status(capacity: int, adapter: Adapter) -> str:
    """Waybar's ``getAdapterStatus``, for a battery whose state is unknown."""
    if capacity == PERCENT:
        return text.Power.FULL.value
    if adapter.online and adapter.status != DISCHARGING:
        return text.Power.PLUGGED.value
    return DISCHARGING


def battery_state(cells: list[Cell], adapter: Adapter | None) -> text.BatteryState | None:
    """What Waybar's battery module shows for ``cells`` and the charger (None: no battery, the item is hidden)."""
    if not cells:
        return None
    status = _reported_status(cells, adapter)
    totals = _totals(cells)
    hours = _hours(status, cells, totals)
    capacity = _percent(totals, len(cells))
    if capacity == PERCENT and status == CHARGING:  # "some batteries can stay stuck reporting they're charging"
        status = text.Power.FULL.value
    if status == UNKNOWN and adapter is not None:
        status = _adapter_status(capacity, adapter)
    power = next((p for p in text.Power if p.value == status), text.Power.UNKNOWN)
    return text.BatteryState(capacity, power, hours)


def listed(folder: Path) -> list[Path]:
    """The folders in ``folder`` in the order the kernel lists them (Waybar's ``directory_iterator``)."""
    with os.scandir(folder) as entries:
        return [Path(entry.path) for entry in entries if entry.is_dir()]


def battery(supply: Path = POWER_SUPPLY) -> text.BatteryState | None:
    """The batteries and the charger as Waybar's battery module reads them, or None with no battery.

    The order the power supplies are listed in decides which one Waybar takes for the charger.
    """
    try:
        folders = listed(supply)
    except OSError:
        return None
    charger = None
    for folder in folders:
        if (folder / "online").exists() or (folder / "status").exists():
            charger = folder
    adapter = None
    if charger is not None:
        adapter = Adapter(online=bool(_number(charger / "online")), status=_line(charger / "status") or "")
    cells = [read_cell(folder, charger) for folder in sorted(f for f in folders if _is_battery(f))]
    return battery_state(cells, adapter)


def watch_battery(changed: Changed, bus: Gio.DBusConnection | None) -> None:
    """Call ``changed`` when UPower reports a change, and every minute in any case."""
    coalesce = Coalesce(changed)
    if bus is not None:
        bus.signal_subscribe(
            UPOWER, PROPERTIES, "PropertiesChanged", UPOWER_DISPLAY, None, Gio.DBusSignalFlags.NONE, coalesce.poke
        )

    def every_minute() -> bool:
        coalesce.poke()
        return True

    GLib.timeout_add_seconds(BATTERY_REFRESH_S, every_minute)


# Network --------------------------------------------------------------------------------------------------


def network_state(client: NMClient | None) -> text.NetworkState:
    """How the computer is online, from NetworkManager's primary connection."""
    primary = client.get_primary_connection() if client is not None else None
    devices = primary.get_devices() if primary is not None else []
    device = devices[0] if devices else None
    if isinstance(device, NM.DeviceWifi):
        point = device.get_active_access_point()
        ssid = point.get_ssid() if point is not None else None
        name = NM.utils_ssid_to_utf8(ssid.get_data()) if ssid is not None else ""
        return text.NetworkState(text.Link.WIFI, name)
    if isinstance(device, NM.DeviceEthernet):
        return text.NetworkState(text.Link.ETHERNET)
    return text.NetworkState(text.Link.OFFLINE)


def watch_network(client: NMClient | None, changed: Changed) -> None:
    """Call ``changed`` when the primary connection or the connection state changes."""
    if client is None:
        return
    coalesce = Coalesce(changed)
    for signal in ("notify::primary-connection", "notify::state", "notify::active-connections"):
        client.connect(signal, coalesce.poke)
