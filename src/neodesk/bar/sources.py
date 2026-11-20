"""Where the bar's items get their state, and how they hear about changes (no polling where there is a signal).

Each source reads the current state with ``read`` and calls back whenever it may have changed. Reading never
blocks for long: Hyprland answers on its socket in about a millisecond, the battery is two small kernel files,
and the volume is asked of ``pactl`` without waiting for it.
"""

import datetime as dt
import json
import logging
import os
import re
import shutil
import socket
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.bar import text  # noqa: E402
from neodesk.settings.backends import bluetooth as bt  # noqa: E402
from neodesk.settings.backends.network import NM, NMClient  # noqa: E402 - libnm's typed boundary
from neodesk.settings.backends.tools import follow_lines  # noqa: E402

log = logging.getLogger(__name__)
Changed = Callable[[], None]
MS_PER_S = 1000
SECONDS_PER_MINUTE = 60
POWER_SUPPLY = Path("/sys/class/power_supply")
BATTERY_REFRESH_S = 60  # the kernel's capacity also changes without UPower saying so
UPOWER = "org.freedesktop.UPower"
UPOWER_DISPLAY = "/org/freedesktop/UPower/devices/DisplayDevice"
PROPERTIES = "org.freedesktop.DBus.Properties"
_PERCENT = re.compile(r"(\d+)%")
SPECIAL_PREFIX = "special:"  # scratchpads such as the GBA overlay; Waybar's show-special defaults to false
WORKSPACE_EVENTS = ("workspace", "monitor", "focusedmon", "activespecial")
VOLUME_EVENTS = ("on sink", "on server")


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


def battery(supply: Path = POWER_SUPPLY) -> text.BatteryState | None:
    """The first battery's capacity and state, from the kernel (what Waybar showed), or None with no battery."""
    for folder in sorted(supply.glob("BAT*")):
        try:
            capacity = int((folder / "capacity").read_text(encoding="utf-8").strip())
            status = (folder / "status").read_text(encoding="utf-8").strip()
        except OSError, ValueError:
            continue
        power = next((p for p in text.Power if p.value == status), text.Power.UNKNOWN)
        return text.BatteryState(capacity, power)
    return None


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


# Volume ---------------------------------------------------------------------------------------------------


def parse_volume(volume_text: str, mute_text: str) -> text.VolumeState | None:
    """``pactl get-sink-volume`` and ``get-sink-mute`` output as a state (None when there is no sink)."""
    match = _PERCENT.search(volume_text)
    if match is None:
        return None
    return text.VolumeState(int(match.group(1)), muted="yes" in mute_text.lower())


class Volume:
    """The default output's volume, asked of ``pactl`` without blocking, and followed with ``pactl subscribe``."""

    def __init__(self, changed: Changed) -> None:
        """Start following; ``changed`` is called with the new state in ``self.state``."""
        self.changed = changed
        self.state: text.VolumeState | None = None
        self.subscription = follow_lines(["pactl", "subscribe"], self._event)
        self.refresh()

    def _event(self, line: str) -> None:
        if any(kind in line for kind in VOLUME_EVENTS):
            self.refresh()

    def refresh(self) -> None:
        """Ask ``pactl`` for the volume and mute state; ``changed`` runs when both answers are in."""
        tool = shutil.which("pactl")
        if tool is None:
            return
        answers: dict[str, str] = {}

        def ask(what: str) -> None:
            process = Gio.Subprocess.new([tool, what, "@DEFAULT_SINK@"], Gio.SubprocessFlags.STDOUT_PIPE)

            def done(proc: Gio.Subprocess, result: Gio.AsyncResult) -> None:
                try:
                    _ok, out, _err = proc.communicate_utf8_finish(result)
                except GLib.Error:
                    out = ""
                answers[what] = out or ""
                if len(answers) == len(("volume", "mute")):
                    self.state = parse_volume(answers["get-sink-volume"], answers["get-sink-mute"])
                    self.changed()

            process.communicate_utf8_async(None, None, done)

        ask("get-sink-volume")
        ask("get-sink-mute")


# Bluetooth ------------------------------------------------------------------------------------------------


def bluetooth_state(bluetooth: bt.Bluetooth | None) -> text.BluetoothState | None:
    """Powered or not, and the first connected device with its battery (None: no adapter)."""
    if bluetooth is None or bluetooth.adapter() is None:
        return None
    connected = [device for device in bluetooth.devices() if device.connected]
    if not connected:
        return text.BluetoothState(powered=bluetooth.powered())
    first = connected[0]
    return text.BluetoothState(powered=bluetooth.powered(), device=first.name, battery=first.battery)


def watch_bluetooth(bluetooth: bt.Bluetooth | None, changed: Changed) -> None:
    """Call ``changed`` when BlueZ reports a change (power, a device connecting, a battery level)."""
    if bluetooth is None:
        return
    coalesce = Coalesce(changed)
    for iface, member in ((PROPERTIES, "PropertiesChanged"), (bt.OBJECT_MANAGER, None)):
        bluetooth.bus.signal_subscribe(bt.BLUEZ, iface, member, None, None, Gio.DBusSignalFlags.NONE, coalesce.poke)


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
