"""The bar's volume through WirePlumber, against a private PipeWire with one null sink (no real device is opened)."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import dbus
import pytest
from dbusmock import MOCK_IFACE as MOCK_INTERFACE
from dbusmock import DBusTestCase

from neodesk.osd import audio
from tests.integration import bar_native
from tests.integration.bar_native import spin

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
CONFIG = ROOT / "tests" / "fixtures" / "pipewire" / "null-sink.conf"
SOCKET_ROOT = "/tmp"  # noqa: S108 - a private 0700 folder; socket paths must stay short
START_S = 5.0
RECONNECT_S = audio.RETRY_S + 3.0
TRIES = 4  # tries at a missing PipeWire watched for what they leave behind
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
PW_METADATA = shutil.which("pw-metadata") or "/usr/bin/pw-metadata"
PW_CLI = shutil.which("pw-cli") or "/usr/bin/pw-cli"
PW_DUMP = shutil.which("pw-dump") or "/usr/bin/pw-dump"
PW_LINK = shutil.which("pw-link") or "/usr/bin/pw-link"
STEREO = (
    '{ "direction": "Input", "mode": "dsp", "monitor": true, "format": { "mediaType": "audio", '
    '"mediaSubtype": "raw", "format": "F32P", "rate": 48000, "channels": 2, "position": [ "FL", "FR" ] } }'
)
RTTIME_PROBE = """
import resource, time
from gi.repository import GLib
from neodesk.osd import audio
before = resource.getrlimit(resource.RLIMIT_RTTIME)
output = audio.Audio(lambda: None)
context, deadline = GLib.MainContext.default(), time.monotonic() + 5
while output.state is None and time.monotonic() < deadline:
    context.iteration(False)
print(before[0], resource.getrlimit(resource.RLIMIT_RTTIME)[0])
"""


class PipeWire:
    """A PipeWire daemon of the test's own, in its own runtime folder."""

    def __init__(self, runtime: Path) -> None:
        self.runtime = runtime
        self.process: subprocess.Popen[bytes] | None = None

    def start(self) -> None:
        env = {"XDG_RUNTIME_DIR": str(self.runtime), "PIPEWIRE_RUNTIME_DIR": str(self.runtime), "PATH": "/usr/bin"}
        self.process = subprocess.Popen(  # noqa: S603 - the system's pipewire with the test's config
            [PIPEWIRE, "-c", str(CONFIG)], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
        )
        deadline = time.monotonic() + START_S
        while not (self.runtime / "pipewire-0").exists():
            assert time.monotonic() < deadline, "the test's PipeWire did not start"
            time.sleep(0.05)

    def stop(self) -> None:
        if self.process is not None:
            self.process.terminate()
            self.process.wait(timeout=5)
            self.process = None
        for leftover in self.runtime.glob("pipewire-0*"):
            leftover.unlink()


@pytest.fixture
def pipewire(monkeypatch: pytest.MonkeyPatch) -> Iterator[PipeWire]:
    runtime = Path(tempfile.mkdtemp(prefix="nd-pw-", dir=SOCKET_ROOT))
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(runtime))
    daemon = PipeWire(runtime)
    daemon.start()
    try:
        yield daemon
    finally:
        daemon.stop()
        shutil.rmtree(runtime, ignore_errors=True)


RTKIT = ("org.freedesktop.RealtimeKit1", "/org/freedesktop/RealtimeKit1", "org.freedesktop.RealtimeKit1")
RTKIT_PROPERTIES = {
    "RTTimeUSecMax": dbus.Int64(200_000),
    "MaxRealtimePriority": dbus.Int32(20),
    "MinNiceLevel": dbus.Int32(-15),
}


@pytest.fixture
def realtime_kit(monkeypatch: pytest.MonkeyPatch) -> Iterator[str]:
    """RealtimeKit on a private system bus, as a desktop has it (never this computer's own rtkit).

    PipeWire's realtime module asks it for realtime scheduling, and first sets RLIMIT_RTTIME to what it allows.
    """
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)  # dbusmock sets it and never puts it back
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    server = DBusTestCase.spawn_server(*RTKIT, system_bus=True, stdout=subprocess.DEVNULL)
    kit = dbus.Interface(DBusTestCase.get_dbus(system_bus=True).get_object(RTKIT[0], RTKIT[1]), MOCK_INTERFACE)
    kit.AddProperties(RTKIT[2], RTKIT_PROPERTIES)
    for method, signature in (
        ("MakeThreadRealtime", "tu"),
        ("MakeThreadRealtimeWithPID", "ttu"),
        ("MakeThreadHighPriority", "ti"),
        ("MakeThreadHighPriorityWithPID", "tti"),
    ):
        kit.AddMethod(RTKIT[2], method, signature, "", "")
    try:
        yield address
    finally:
        server.terminate()
        server.wait()
        DBusTestCase.tearDownClass()


type Make = Callable[[], Any]  # a sound source of the implementation under test


@pytest.fixture(params=["python", "native"])
def make(request: pytest.FixtureRequest) -> Iterator[Make]:
    """Makes the sound source of one implementation: the Python bar's or the native bar's (through its probe)."""
    made: list[audio.Audio | bar_native.NativeAudio] = []

    def source() -> Any:  # noqa: ANN401 - either implementation, the same attributes
        output = audio.Audio(lambda: None) if request.param == "python" else bar_native.NativeAudio()
        made.append(output)
        return output

    yield source
    for output in made:
        output.close()  # a Python one left open reconnects every RETRY_S in the tests after it


@pytest.mark.usefixtures("pipewire")
def test_the_native_realtime_limit_children_inherit_is_left_alone(realtime_kit: str) -> None:
    """The native bar's sound source leaves RLIMIT_RTTIME as it was, as the Python one does (below)."""
    before, after = bar_native.rttime({"DBUS_SYSTEM_BUS_ADDRESS": realtime_kit})
    assert after == before


@pytest.mark.usefixtures("pipewire")
def test_the_realtime_limit_children_inherit_is_left_alone(realtime_kit: str) -> None:
    """Starting the bar's audio leaves RLIMIT_RTTIME as it was.

    PipeWire's realtime module sets it to 0: every program started from the bar would inherit that and be killed
    the moment it asked for realtime scheduling (Sway was, in the UI tests). Checked in a fresh process, from this
    checkout, and first in this module: limits pass from parent to child, so once another test here had lowered
    the limit of this process the probe would start with it lowered too.
    """
    probe = subprocess.run(  # noqa: S603 - this interpreter with a fixed script
        [sys.executable, "-c", RTTIME_PROBE],
        env=os.environ | {"PYTHONPATH": f"{ROOT / 'src'}:{ROOT}", "DBUS_SYSTEM_BUS_ADDRESS": realtime_kit},
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    before, after = probe.stdout.split()
    assert after == before


def test_volume_is_read_set_and_followed(pipewire: PipeWire, make: Make) -> None:
    output = make()
    assert spin(lambda: output.state is not None, START_S)
    assert output.state == audio.VolumeState(100, muted=False)
    output.set_volume(output.sink, 40)
    assert spin(lambda: output.state == audio.VolumeState(40, muted=False))
    output.set_muted(output.sink, muted=True)
    assert spin(lambda: output.state == audio.VolumeState(40, muted=True))
    assert pipewire.process is not None


@pytest.mark.usefixtures("pipewire")
def test_devices_and_defaults_are_listed_and_chosen(make: Make) -> None:
    output = make()
    # Devices appear first; the mixer then reports each one's volume as it learns it.
    assert spin(lambda: len(output.devices) == 3 and all(d.volume for d in output.devices.values()), START_S)
    by_name = {device.name: device for device in output.devices.values()}
    assert by_name["test-mic"].media_class == audio.SOURCE
    assert by_name["test-sink-2"].description == "Second test sink"
    assert by_name["test-sink-2"].volume == audio.VolumeState(100, muted=False)
    first = output.default(audio.SINK)
    microphone = output.default(audio.SOURCE)
    assert first is not None
    assert microphone is not None
    assert (first.name, microphone.name) == ("test-sink", "test-mic")
    output.set_volume(by_name["test-sink-2"].id, 25)  # a device that is not the default
    assert spin(
        lambda: (
            by_name["test-sink-2"].id in output.devices
            and output.devices[by_name["test-sink-2"].id].volume == audio.VolumeState(25, muted=False)
        )
    )
    assert output.state == audio.VolumeState(100, muted=False)  # the bar still shows the default
    output.set_default(by_name["test-sink-2"].id)  # recorded as the configured default, as wpctl set-default does
    assert spin(lambda: '"name": "test-sink-2"' in metadata("default.configured.audio.sink"))
    # The session manager (WirePlumber's daemon) then makes it the default; the test has none, so it does that here.
    subprocess.run(  # noqa: S603 - pw-metadata against the test's own PipeWire
        [PW_METADATA, "-n", "default", "0", "default.audio.sink", '{"name": "test-sink-2"}', "Spa:String:JSON"],
        check=True,
        capture_output=True,
        timeout=5,
    )
    assert spin(lambda: output.state == audio.VolumeState(25, muted=False))  # the bar follows the new default


def _tool(*args: str) -> str:
    return subprocess.run(args, capture_output=True, text=True, timeout=5, check=True).stdout  # noqa: S603 - PipeWire's tools


def play_into(sink: str) -> None:
    """Make ``sink`` run: link the test player into it, as WirePlumber links a playing stream.

    The test has no session manager, so the ports a session manager would configure are configured here first.
    """
    ids = {
        o["info"]["props"].get("node.name"): o["id"] for o in json.loads(_tool(PW_DUMP)) if o["type"].endswith("Node")
    }
    for name in ("test-player", sink):
        _tool(PW_CLI, "set-param", str(ids[name]), "PortConfig", STEREO)
    deadline = time.monotonic() + START_S
    while f"{sink}:playback_FL" not in _tool(PW_LINK, "-i") and time.monotonic() < deadline:
        time.sleep(0.05)
    _tool(PW_LINK, "test-player:monitor_FL", f"{sink}:playback_FL")


def metadata(key: str) -> str:
    """One entry of the test PipeWire's "default" metadata, as pw-metadata prints it ("" when unset)."""
    listed = subprocess.run(  # noqa: S603 - pw-metadata against the test's own PipeWire
        [PW_METADATA, "-n", "default"], capture_output=True, text=True, timeout=5, check=False
    ).stdout
    return next((line for line in listed.splitlines() if f"key:'{key}'" in line), "")


def test_pipewire_restarting_is_followed(pipewire: PipeWire, make: Make) -> None:
    output = make()
    assert spin(lambda: output.state is not None, START_S)
    pipewire.stop()
    assert spin(lambda: output.state is None)  # the bar says so instead of a stale volume
    pipewire.start()
    assert spin(lambda: output.state == audio.VolumeState(100, muted=False), RECONNECT_S)


def test_without_pipewire_nothing_fails(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, make: Make) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    output = make()
    spin(lambda: False, 0.3)
    assert output.state is None


def _open_files(pid: int) -> int:
    return sum(1 for _ in Path(f"/proc/{pid}/fd").iterdir())


def test_trying_pipewire_again_and_again_holds_no_more_open_files(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, make: Make
) -> None:
    """Defect fixed: each try at a missing PipeWire left its failed connection behind, open files and all.

    Its plugins were asked to load before the connection, and their loading waits for one: the connection was never
    freed. Five more open files every two seconds: the desktop process reached its limit of 1 024 within minutes in
    CI's container and crashed inside libpipewire.
    """
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    output = make()
    pid = output.probe.process.pid if isinstance(output, bar_native.NativeAudio) else os.getpid()
    spin(lambda: False, audio.RETRY_S * 2 + 0.5)  # the first tries have been made
    before = _open_files(pid)
    spin(lambda: False, audio.RETRY_S * TRIES + 0.5)
    assert _open_files(pid) <= before, f"{TRIES} more tries at PipeWire left open files behind"


def test_a_bar_started_before_pipewire_is_not_called_back_while_it_starts(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """At login the bar can start before PipeWire: its listener must not run before it even holds its Audio."""
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))

    class Owner:
        def __init__(self) -> None:
            self.heard: list[audio.VolumeState | None] = []
            self.output = audio.Audio(self.changed)

        def changed(self) -> None:
            self.heard.append(self.output.state)  # uses self.output: fails if called during construction

    owner = Owner()
    try:
        assert spin(lambda: owner.heard)  # told once PipeWire is found missing, from the main loop
        assert owner.heard[0] is None
    finally:
        owner.output.close()


def test_a_closed_source_never_connects_again(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Closed while it waits to try PipeWire again: no connection is made after, and no listener is told."""
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    told: list[None] = []
    output = audio.Audio(lambda: told.append(None))
    assert spin(lambda: told)  # PipeWire found missing: a retry is waiting
    output.close()
    told.clear()
    spin(lambda: False, audio.RETRY_S + 1.0)
    assert (told, output._core) == ([], None)


def test_the_native_bar_started_before_pipewire_is_told_it_is_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The native sound source, started before PipeWire, tells its owner from the main loop that it is missing."""
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    output = bar_native.NativeAudio()
    try:
        assert spin(output.probe.poll)
        assert output.state is None
    finally:
        output.close()


@pytest.mark.parametrize(
    ("reply", "state"),
    [
        ({"volume": 0.3999633864824963, "mute": False}, audio.VolumeState(40, muted=False)),
        ({"volume": 1.0, "mute": True}, audio.VolumeState(100, muted=True)),
        ({"mute": False}, None),
    ],
)
def test_state_of(reply: dict[str, object], state: audio.VolumeState | None) -> None:
    from gi.repository import GLib  # noqa: PLC0415

    values = {key: GLib.Variant("d" if isinstance(value, float) else "b", value) for key, value in reply.items()}
    assert audio.state_of(GLib.Variant("a{sv}", values)) == state
    assert audio.state_of(None) is None


@pytest.mark.usefixtures("pipewire")
def test_the_bar_shows_the_output_that_plays_as_waybar_did(make: Make) -> None:
    output = make()
    assert spin(lambda: len(output.devices) == 3 and output.state is not None, START_S)
    by_name = {device.name: device.id for device in output.devices.values()}
    assert output.sink == by_name["test-sink"]  # nothing plays: the default
    output.set_volume(by_name["test-sink-2"], 30)
    play_into("test-sink-2")  # the default is quiet, the other output plays: that one is shown
    assert spin(lambda: output.sink == by_name["test-sink-2"] and output.state == audio.VolumeState(30, muted=False))
    play_into("test-sink")  # the default plays too: back to it
    assert spin(lambda: output.sink == by_name["test-sink"] and output.state == audio.VolumeState(100, muted=False))
