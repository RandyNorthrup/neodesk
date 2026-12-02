"""The native bar's sources in the integration tests, driven with the same steps as the Python ones.

``examples/probe.rs`` (never installed) runs one native source against the test's mocks and prints its state as a JSON
line on every change; the classes here read those lines and offer the attributes and methods of the Python sources
(``audio.Audio``, ``bluez.BlueZ``, ``power.Power`` and ``keep_awake.KeepAwake``), so a scenario runs unchanged against
either implementation.
"""

import json
import os
import selectors
import subprocess
import time
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from gi.repository import GLib

from neodesk.osd import audio
from tests.ui import native_bar

type Json = dict[str, Any]
NO_NODE = audio.NO_NODE
KEEP_AWAKE_UNIT = "keep-awake.service"
AGENT_PATH = "/org/neodesk/bar/agent"


@dataclass(frozen=True)
class BluetoothState:
    """The bar's Bluetooth item state."""

    powered: bool
    device: str = ""
    battery: int | None = None


@dataclass(frozen=True)
class DeviceInfo:
    """One BlueZ device."""

    path: str
    name: str
    icon: str
    paired: bool
    connected: bool
    rssi: int | None = None
    battery: int | None = None


@dataclass(frozen=True)
class Awake:
    """Keep-awake unit state."""

    until: float | None
    lid: bool
    choice: int | None


def spin(condition: Callable[[], object], timeout_s: float = 2.0) -> bool:
    """Drive the GLib main loop until ``condition()`` is truthy or ``timeout_s`` elapses."""
    context = GLib.MainContext.default()
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if condition():
            return True
        if not context.iteration(False):
            time.sleep(0.01)
    return bool(condition())


def probe_program() -> Path:
    """The probe, built with the bar."""
    return native_bar.build() / "examples" / "probe"


class Probe:
    """One probe process: the latest state it printed, and the lines it is sent."""

    def __init__(self, *args: str, env: dict[str, str] | None = None) -> None:
        self.process = subprocess.Popen(  # noqa: S603 - the probe built from this repository
            [str(probe_program()), *args],
            env=os.environ | (env or {}),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
            bufsize=1,
        )
        assert self.process.stdout is not None
        os.set_blocking(self.process.stdout.fileno(), False)
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.process.stdout, selectors.EVENT_READ)
        self.latest: Json = {}
        self.events: list[Json] = []
        self._partial = ""

    def poll(self) -> bool:
        """Read whatever the probe printed since the last look; whether it has printed a state yet."""
        assert self.process.stdout is not None
        while self.selector.select(timeout=0):
            chunk = self.process.stdout.read()
            if not chunk:
                break
            self._partial += chunk
        *lines, self._partial = self._partial.split("\n")
        for line in lines:
            if not line.strip():
                continue
            value = json.loads(line)
            if not isinstance(value, dict):
                value = {"values": value}
            if "state" in value or "battery" in value:
                self.latest = value
            else:
                self.events.append(value)
        return bool(self.latest)

    def send(self, *words: object) -> None:
        """Ask the probe to act."""
        assert self.process.stdin is not None
        self.process.stdin.write(" ".join(str(w) for w in words) + "\n")
        self.process.stdin.flush()

    def close(self) -> None:
        """End the probe."""
        if self.process.stdin is not None:
            self.process.stdin.close()
        self.process.terminate()
        self.process.wait(timeout=10)


def _volume(value: Json | None) -> audio.VolumeState | None:
    return audio.VolumeState(value["percent"], muted=value["muted"]) if value else None


class NativeAudio:
    """The native sound source, as ``audio.Audio`` offers it."""

    def __init__(self, env: dict[str, str] | None = None) -> None:
        self.probe = Probe("audio", env=env)

    def _state(self) -> Json:
        self.probe.poll()
        return self.probe.latest

    @property
    def state(self) -> audio.VolumeState | None:
        return _volume(self._state().get("state"))

    @property
    def sink(self) -> int:
        return int(self._state().get("sink", NO_NODE))

    @property
    def devices(self) -> dict[int, audio.Device]:
        return {
            d["id"]: audio.Device(
                d["id"],
                d["media_class"],
                d["name"],
                d["description"],
                volume=_volume(d["volume"]),
                playing=d["playing"],
            )
            for d in self._state().get("devices", [])
        }

    def default(self, media_class: str) -> audio.Device | None:
        defaults = self._state().get("defaults", {})
        chosen = defaults.get("sink" if media_class == audio.SINK else "source")
        return self.devices.get(chosen) if chosen is not None else None

    def set_volume(self, device: int, percent: int) -> None:
        self.probe.send("volume", device, percent)

    def set_muted(self, device: int, *, muted: bool) -> None:
        self.probe.send("mute", device, int(muted))

    def set_default(self, device: int) -> None:
        self.probe.send("default", device)

    def close(self) -> None:
        self.probe.close()


class NativeBlueZ:
    """The native BlueZ cache, as ``bluez.BlueZ`` offers it."""

    def __init__(self, env: dict[str, str]) -> None:
        self.probe = Probe("bluez", env=env)

    def _state(self) -> Json:
        self.probe.poll()
        return self.probe.latest

    def devices(self) -> list[DeviceInfo]:
        return [
            DeviceInfo(
                d["path"],
                d["name"],
                d["icon"],
                paired=d["paired"],
                connected=d["connected"],
                rssi=d["rssi"],
                battery=d["battery"],
            )
            for d in self._state().get("devices", [])
        ]

    def adapter(self) -> tuple[str | None, dict[str, object]]:
        state = self._state()
        return state.get("adapter"), state.get("adapter_props", {})

    def state(self) -> BluetoothState | None:
        value = self._state().get("state")
        if value is None:
            return None
        return BluetoothState(powered=value["powered"], device=value["device"], battery=value["battery"])

    def connect(self, path: str, name: str) -> None:
        self.probe.send("connect", path, name)

    def disconnect(self, path: str, name: str) -> None:
        self.probe.send("disconnect", path, name)

    def forget(self, path: str, name: str) -> None:
        self.probe.send("forget", path, name)

    def power(self, *, on: bool) -> None:
        self.probe.send("power", "on" if on else "off")

    def scan(self, *, on: bool) -> None:
        self.probe.send("scan", "on" if on else "off")

    def pair(self, path: str, name: str, _confirm: object = None) -> None:
        """Pair (the probe says no to any question: the mock asks none)."""
        self.probe.send("pair", path, name)

    def serve_agent(self, path: str, name: str, answers: list[bool]) -> str:
        """Serve the pairing agent for ``path`` (questions answered from ``answers``); the bus name it is on."""
        self.probe.send("agent", path, name, "".join("y" if a else "n" for a in answers) or "-")
        while True:
            self.probe.poll()
            found = [e["agent"] for e in self.probe.events if "agent" in e]
            if found:
                return str(found[-1])

    def questions(self) -> list[tuple[str, str]]:
        self.probe.poll()
        return [(str(e["question"][0]), str(e["question"][1])) for e in self.probe.events if "question" in e]

    def close(self) -> None:
        self.probe.close()


@dataclass
class NativePower:
    """The native UPower and power-profiles source and keep awake, as ``power.Power`` and ``keep_awake.KeepAwake``."""

    probe: Probe

    def _state(self) -> Json:
        self.probe.poll()
        return self.probe.latest

    @property
    def battery(self) -> dict[str, object]:
        return dict(self._state().get("battery", {}))

    @property
    def on_battery(self) -> bool | None:
        return self._state().get("on_battery")

    @property
    def profile(self) -> str | None:
        return self._state().get("profile")

    def info(self) -> list[tuple[str, str]]:
        return [tuple(row) for row in self._state().get("info", [])]

    def set_profile(self, profile: str) -> None:
        self.probe.send("profile", profile)

    @property
    def state(self) -> Awake | None:
        value = self._state().get("awake")
        return Awake(value["until"], lid=value["lid"], choice=value["choice"]) if value else None

    @property
    def lid_preference(self) -> bool:
        return bool(self._state().get("lid_preference"))

    def start(self, until: float | None, *, lid: bool, choice: int | None) -> None:
        self.probe.send("start", "none" if until is None else until, int(lid), "none" if choice is None else choice)

    def stop(self) -> None:
        self.probe.send("stop")

    def toggle_lid(self) -> None:
        self.probe.send("toggle-lid")

    def close(self) -> None:
        self.probe.close()


def native_power(env: dict[str, str], state_file: Path, lid_file: Path) -> NativePower:
    """The native power sources on the buses of ``env``, keeping keep awake's state in these files."""
    return NativePower(Probe("power", str(state_file), str(lid_file), env=env))


def rttime(env: dict[str, str]) -> list[str]:
    """The native probe's realtime limit before and after its sound source connected."""
    done = subprocess.run(  # noqa: S603 - the probe built from this repository
        [str(probe_program()), "rttime"], env=os.environ | env, capture_output=True, text=True, timeout=30, check=True
    )
    return list(json.loads(done.stdout))
