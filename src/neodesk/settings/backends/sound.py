"""Sound through PipeWire: devices, volumes, mute, balance, profiles, per-app volume, priority and an input meter.

State is read from one ``pw-dump`` snapshot (JSON) per refresh; changes go through ``wpctl`` (volume, mute, default
device, profile) and ``pactl`` (per-channel volume for balance, which wpctl cannot set). Volumes are shown on the
same cubic scale as wpctl and pactl: 100 % is the device's nominal level.
"""

import io
import json
import math
import shutil
import subprocess
import threading
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

TOOL_TIMEOUT_S = 5
MAX_VOLUME = 1.5  # 150 %, as far as GNOME and KDE let a slider go
OUTPUT, INPUT = "Audio/Sink", "Audio/Source"
APP_STREAM = "Stream/Output/Audio"
DEFAULT_KEYS = {OUTPUT: "default.audio.sink", INPUT: "default.audio.source"}
PRIORITY_FILE = "51-neodesk-priority.conf"
PRIORITY_BASE = 2000  # above WirePlumber's own device priorities (at most ~1100)
PRIORITY_STEP = 10
METER_RATE = 16_000
METER_CHUNK_BYTES = 1_600  # 50 ms of 16-bit mono
SAMPLE_MAX = 32_768
WATCHED = (" on sink", " on source", " on sink-input", " on card", " on server")

type Runner = Callable[[Sequence[str]], str]


def run_tool(args: Sequence[str]) -> str:
    """Run a PipeWire tool and return its output; a failure becomes a SettingError."""
    tool = shutil.which(args[0])
    if tool is None:
        msg = f"{args[0]} is not installed (it comes with PipeWire)"
        raise SettingError(msg)
    try:
        proc = subprocess.run(  # noqa: S603 - a fixed PipeWire tool with separate arguments
            [tool, *args[1:]], capture_output=True, text=True, timeout=TOOL_TIMEOUT_S, check=False
        )
    except subprocess.TimeoutExpired as err:
        msg = f"{args[0]} did not answer (is PipeWire running?)"
        raise SettingError(msg) from err
    if proc.returncode != 0:
        msg = f"{args[0]} failed: {proc.stderr.strip() or proc.stdout.strip()}"
        raise SettingError(msg)
    return proc.stdout


@dataclass(frozen=True)
class Device:
    """An output (sink) or input (source)."""

    id: int
    name: str  # node.name, stable across restarts
    description: str
    kind: str  # OUTPUT or INPUT
    channels: tuple[float, ...]  # linear per-channel volumes
    muted: bool
    default: bool
    card: int | None

    @property
    def volume(self) -> float:
        """The loudest channel on the cubic scale wpctl shows (1.0 = 100 %)."""
        return round(math.cbrt(max(self.channels, default=0.0)), 2)

    @property
    def balance(self) -> float:
        """-1 (all left) to 1 (all right); 0 for mono or centred."""
        if len(self.channels) != 2:  # noqa: PLR2004 - stereo
            return 0.0
        left, right = (math.cbrt(c) for c in self.channels)
        loudest = max(left, right)
        return 0.0 if loudest == 0 else round((right - left) / loudest, 2)


@dataclass(frozen=True)
class Stream:
    """An app playing sound."""

    id: int
    app: str
    volume: float
    muted: bool


@dataclass(frozen=True)
class Profile:
    """One profile of a card (e.g. HiFi, a2dp-sink-aac, headset-head-unit)."""

    index: int
    name: str
    description: str
    available: bool


@dataclass(frozen=True)
class Card:
    """A sound card or Bluetooth audio device and its profiles."""

    id: int
    description: str
    bluetooth: bool
    profiles: tuple[Profile, ...]
    active: int | None


@dataclass(frozen=True)
class Snapshot:
    """Everything the Sound page shows, from one pw-dump."""

    devices: tuple[Device, ...]
    streams: tuple[Stream, ...]
    cards: tuple[Card, ...]


def _props(obj: dict[str, object]) -> dict[str, object]:
    info = obj.get("info")
    props = info.get("props") if isinstance(info, dict) else None
    return props if isinstance(props, dict) else {}


def _params(obj: dict[str, object], name: str) -> list[dict[str, object]]:
    info = obj.get("info")
    params = info.get("params") if isinstance(info, dict) else None
    found = params.get(name) if isinstance(params, dict) else None
    return [p for p in found if isinstance(p, dict)] if isinstance(found, list) else []


def _volumes(obj: dict[str, object]) -> tuple[tuple[float, ...], bool]:
    for props in _params(obj, "Props"):
        channels = props.get("channelVolumes")
        if isinstance(channels, list):
            return tuple(float(c) for c in channels if isinstance(c, int | float)), bool(props.get("mute"))
    return (), False


def _defaults(objects: list[dict[str, object]]) -> dict[str, str]:
    for obj in objects:
        props = obj.get("props")
        if str(obj.get("type", "")).endswith("Metadata") and isinstance(props, dict):
            if props.get("metadata.name") != "default":
                continue
            entries = obj.get("metadata")
            found = {}
            for entry in entries if isinstance(entries, list) else []:
                value = entry.get("value") if isinstance(entry, dict) else None
                if isinstance(value, dict) and isinstance(value.get("name"), str):
                    found[str(entry["key"])] = value["name"]
            return found
    return {}


def _profiles(obj: dict[str, object]) -> tuple[Profile, ...]:
    found = []
    for param in _params(obj, "EnumProfile"):
        index, name = param.get("index"), str(param.get("name", ""))
        if isinstance(index, int):
            found.append(Profile(index, name, str(param.get("description") or name), param.get("available") != "no"))
    return tuple(found)


def parse(dump: str) -> Snapshot:
    """The devices, app streams and cards in ``pw-dump`` output."""
    try:
        objects = json.loads(dump)
    except ValueError as err:
        msg = "PipeWire returned something unreadable"
        raise SettingError(msg) from err
    if not isinstance(objects, list):
        msg = "PipeWire returned something unreadable"
        raise SettingError(msg)
    objects = [o for o in objects if isinstance(o, dict)]
    defaults = _defaults(objects)
    devices, streams, cards = [], [], []
    for obj in objects:
        kind, props = str(obj.get("type", "")).rsplit(":", 1)[-1], _props(obj)
        media = str(props.get("media.class", ""))
        if kind == "Node" and media in DEFAULT_KEYS:
            channels, muted = _volumes(obj)
            name = str(props.get("node.name", ""))
            card = props.get("device.id")
            devices.append(
                Device(
                    int(obj["id"]),
                    name,
                    str(props.get("node.description") or name),
                    media,
                    channels,
                    muted,
                    defaults.get(DEFAULT_KEYS[media]) == name,
                    card if isinstance(card, int) else None,
                )
            )
        elif kind == "Node" and media == APP_STREAM:
            channels, muted = _volumes(obj)
            app = str(props.get("application.name") or props.get("node.name") or "Unknown app")
            streams.append(Stream(int(obj["id"]), app, round(math.cbrt(max(channels, default=0.0)), 2), muted))
        elif kind == "Device" and media == "Audio/Device":
            active = next((p.get("index") for p in _params(obj, "Profile")), None)
            profiles = _profiles(obj)
            cards.append(
                Card(
                    int(obj["id"]),
                    str(props.get("device.description") or props.get("device.name", "")),
                    props.get("device.api") == "bluez5",
                    profiles,
                    active if isinstance(active, int) else None,
                )
            )
    return Snapshot(tuple(devices), tuple(sorted(streams, key=lambda s: s.app.lower())), tuple(cards))


def _check_volume(volume: float) -> float:
    if not 0 <= volume <= MAX_VOLUME:
        msg = f"volume is 0 to {round(MAX_VOLUME * 100)} %"
        raise SettingError(msg)
    return volume


class Sound:
    """PipeWire for Settings."""

    def __init__(self, config_home: Path, run: Runner = run_tool) -> None:
        """``run`` executes tools (tests pass a recorder); the priority rules go under ``config_home``."""
        self.config_home = config_home
        self.run = run

    def snapshot(self) -> Snapshot:
        """The current state."""
        return parse(self.run(["pw-dump"]))

    def devices(self, kind: str) -> list[Device]:
        """Outputs or inputs, the default first."""
        return sorted(
            (d for d in self.snapshot().devices if d.kind == kind), key=lambda d: (not d.default, d.description)
        )

    def set_default(self, device_id: int) -> None:
        """Make a device the default output or input."""
        self.run(["wpctl", "set-default", str(device_id)])

    def set_volume(self, node_id: int, volume: float) -> None:
        """Set a device's or app's volume (1.0 = 100 %), keeping its balance."""
        self.run(["wpctl", "set-volume", str(node_id), f"{_check_volume(volume):.2f}"])

    def set_mute(self, node_id: int, muted: bool) -> None:  # noqa: FBT001 - a switch
        """Mute or unmute a device or app."""
        self.run(["wpctl", "set-mute", str(node_id), "1" if muted else "0"])

    def set_balance(self, device: Device, balance: float) -> None:
        """Shift a stereo device's volume left (-1) or right (1) without changing its loudness."""
        if not -1 <= balance <= 1:
            msg = "balance is -1 (left) to 1 (right)"
            raise SettingError(msg)
        if len(device.channels) != 2:  # noqa: PLR2004 - stereo
            msg = f"{device.description} is not a stereo device"
            raise SettingError(msg)
        left = device.volume * min(1.0, 1 - balance)
        right = device.volume * min(1.0, 1 + balance)
        command = "set-sink-volume" if device.kind == OUTPUT else "set-source-volume"
        self.run(["pactl", command, device.name, f"{round(left * 100)}%", f"{round(right * 100)}%"])

    def set_profile(self, card_id: int, index: int) -> None:
        """Switch a card or Bluetooth device to one of its profiles (Bluetooth: the codec or headset mode)."""
        card = next((c for c in self.snapshot().cards if c.id == card_id), None)
        if card is None or index not in {p.index for p in card.profiles}:
            msg = "that profile no longer exists"
            raise SettingError(msg)
        if not next(p for p in card.profiles if p.index == index).available:
            msg = "that profile is not available right now (is the device connected?)"
            raise SettingError(msg)
        self.run(["wpctl", "set-profile", str(card_id), str(index)])

    # Device priority -----------------------------------------------------------------------------------------

    @property
    def priority_path(self) -> Path:
        """WirePlumber rules NeoDesk owns."""
        return self.config_home / "wireplumber" / "wireplumber.conf.d" / PRIORITY_FILE

    def priority(self) -> list[str]:
        """Device names in the order the user prefers them (first = default when connected)."""
        try:
            text = self.priority_path.read_text(encoding="utf-8")
        except OSError:
            return []
        marker = "# neodesk-order: "
        line = next((line for line in text.splitlines() if line.startswith(marker)), "")
        try:
            names = json.loads(line.removeprefix(marker)) if line else []
        except ValueError:
            return []
        return [n for n in names if isinstance(n, str)]

    def set_priority(self, names: Sequence[str]) -> str:
        """Prefer devices in this order; WirePlumber is restarted so it applies now (sound blips once)."""
        rules = []
        for position, name in enumerate(names):
            weight = PRIORITY_BASE - position * PRIORITY_STEP
            rules.append(
                "  { matches = [ { node.name = " + json.dumps(name) + " } ]\n"
                f"    actions = {{ update-props = {{ priority.session = {weight}, priority.driver = {weight} }} }} }}"
            )
        body = (
            "# Written by NeoDesk Settings (Sound > Device priority). Do not edit: change the order in Settings.\n"
            f"# neodesk-order: {json.dumps(list(names))}\n"
            "monitor.alsa.rules = [\n" + "\n".join(rules) + "\n]\n"
            "monitor.bluez.rules = [\n" + "\n".join(rules) + "\n]\n"
        )
        self.priority_path.parent.mkdir(parents=True, exist_ok=True)
        self.priority_path.write_text(body, encoding="utf-8")
        self.run(["systemctl", "--user", "restart", "wireplumber.service"])
        return "Device priority saved"


class Meter:
    """The input level, read from ``pw-record`` while the Sound page is open.

    ``level`` is 0 to 1 (peak of the last 50 ms); reading stops with ``stop`` or when the process ends.
    """

    def __init__(self) -> None:
        """Not running until ``start``."""
        self.level = 0.0
        self._proc: subprocess.Popen[bytes] | None = None

    def start(self, target: str = "") -> None:
        """Start listening to ``target`` (a node name; empty: the default input)."""
        self.stop()
        tool = shutil.which("pw-record")
        if tool is None:
            return
        args = [tool, "--rate", str(METER_RATE), "--channels", "1", "--format", "s16"]
        args += ["--target", target] if target else []
        self._proc = subprocess.Popen(  # noqa: S603 - a fixed PipeWire tool
            [*args, "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
        )
        threading.Thread(target=self._read, args=(self._proc,), daemon=True).start()

    def _read(self, proc: subprocess.Popen[bytes]) -> None:
        stream = proc.stdout
        if not isinstance(stream, io.BufferedReader):  # Popen with stdout=PIPE gives one
            return
        carry = b""  # a sample split between two reads
        while chunk := stream.read1(METER_CHUNK_BYTES):  # what is there, without waiting for a full chunk
            data = carry + chunk
            whole = len(data) - len(data) % 2
            carry = data[whole:]
            samples = memoryview(data[:whole]).cast("h")
            if len(samples):
                self.level = min(1.0, max(abs(s) for s in samples) / SAMPLE_MAX)
        self.level = 0.0

    def stop(self) -> None:
        """Stop listening."""
        if self._proc is not None:
            self._proc.terminate()
            self._proc.wait(timeout=TOOL_TIMEOUT_S)
            self._proc = None
        self.level = 0.0


class Watch:
    """Calls ``changed`` when PipeWire's devices, volumes or streams change (``pactl subscribe``, read async)."""

    def __init__(self, changed: Callable[[], None]) -> None:
        """Start following PipeWire; does nothing when pactl is missing."""
        self.changed = changed
        tool = shutil.which("pactl")
        self.process: Gio.Subprocess | None = None
        if tool is None:
            return
        self.process = Gio.Subprocess.new([tool, "subscribe"], Gio.SubprocessFlags.STDOUT_PIPE)
        pipe = self.process.get_stdout_pipe()
        if pipe is not None:  # always set with STDOUT_PIPE
            self.lines = Gio.DataInputStream.new(pipe)
            self._next()

    def _next(self) -> None:
        self.lines.read_line_async(GLib.PRIORITY_DEFAULT, None, self._line)

    def _line(self, stream: Gio.DataInputStream, result: Gio.AsyncResult) -> None:
        try:
            line, _length = stream.read_line_finish_utf8(result)
        except GLib.Error:
            return
        if line is None:  # pactl ended (PipeWire restarted); Settings still works, it just stops live updates
            return
        if any(kind in line for kind in WATCHED):
            self.changed()
        self._next()

    def stop(self) -> None:
        """Stop following."""
        if self.process is not None:
            self.process.force_exit()
            self.process = None
