"""The bar's volume through WirePlumber, against a private PipeWire with one null sink (no real device is opened)."""

import os
import shutil
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

from neodesk.bar import audio, text
from tests.unit.test_bar_sources import spin

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
CONFIG = ROOT / "tests" / "fixtures" / "pipewire" / "null-sink.conf"
SOCKET_ROOT = "/tmp"  # noqa: S108 - a private 0700 folder; socket paths must stay short
START_S = 5.0
RECONNECT_S = audio.RETRY_S + 3.0
PIPEWIRE = shutil.which("pipewire") or "/usr/bin/pipewire"
RTTIME_PROBE = """
import resource, time
from gi.repository import GLib
from neodesk.bar import audio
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


@pytest.mark.usefixtures("pipewire")
def test_the_realtime_limit_children_inherit_is_left_alone() -> None:
    """Starting the bar's audio leaves RLIMIT_RTTIME as it was.

    PipeWire's realtime module sets it to 0: every program started from the bar would inherit that and be killed
    the moment it asked for realtime scheduling (Sway was, in the UI tests). Checked in a fresh process, from this
    checkout, and first in this module: limits pass from parent to child, so once another test here had lowered
    the limit of this process the probe would start with it lowered too.
    """
    probe = subprocess.run(  # noqa: S603 - this interpreter with a fixed script
        [sys.executable, "-c", RTTIME_PROBE],
        env=os.environ | {"PYTHONPATH": f"{ROOT / 'src'}:{ROOT}"},
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    before, after = probe.stdout.split()
    assert after == before


def test_volume_is_read_set_and_followed(pipewire: PipeWire) -> None:
    changes: list[text.VolumeState | None] = []
    output = audio.Audio(lambda: changes.append(output.state))
    assert spin(lambda: output.state is not None, START_S)
    assert output.state == text.VolumeState(100, muted=False)
    output.set_volume(40)
    assert spin(lambda: output.state == text.VolumeState(40, muted=False))
    output.set_muted(muted=True)
    assert spin(lambda: output.state == text.VolumeState(40, muted=True))
    assert pipewire.process is not None


def test_pipewire_restarting_is_followed(pipewire: PipeWire) -> None:
    output = audio.Audio(lambda: None)
    assert spin(lambda: output.state is not None, START_S)
    pipewire.stop()
    assert spin(lambda: output.state is None)  # the bar says so instead of a stale volume
    pipewire.start()
    assert spin(lambda: output.state == text.VolumeState(100, muted=False), RECONNECT_S)


def test_without_pipewire_nothing_fails(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    output = audio.Audio(lambda: None)
    spin(lambda: False, 0.3)
    assert output.state is None


@pytest.mark.parametrize(
    ("reply", "state"),
    [
        ({"volume": 0.3999633864824963, "mute": False}, text.VolumeState(40, muted=False)),
        ({"volume": 1.0, "mute": True}, text.VolumeState(100, muted=True)),
        ({"mute": False}, None),
    ],
)
def test_state_of(reply: dict[str, object], state: text.VolumeState | None) -> None:
    from gi.repository import GLib  # noqa: PLC0415

    values = {key: GLib.Variant("d" if isinstance(value, float) else "b", value) for key, value in reply.items()}
    assert audio.state_of(GLib.Variant("a{sv}", values)) == state
    assert audio.state_of(None) is None
