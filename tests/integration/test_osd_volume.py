"""The volume keys through WirePlumber, against a private PipeWire with null sinks (no real device is opened)."""

import os
import subprocess
import sys
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

from neodesk.bar import audio, text
from neodesk.osd import actions
from tests.integration.test_bar_audio import START_S, pipewire  # noqa: F401 - the private PipeWire fixture
from tests.unit.test_bar_sources import spin

pytestmark = pytest.mark.integration

ROOT = Path(__file__).parents[2]
COMMAND_TIMEOUT_S = 30


@pytest.fixture
def output(pipewire: object) -> Iterator[audio.Audio]:  # noqa: ARG001, F811 - connected only once PipeWire is up
    """The volume keys' sound source, connected to the private PipeWire; closed after the test."""
    output = audio.Audio(lambda: None)
    try:
        assert spin(lambda: output.state is not None, START_S)
        yield output
    finally:
        output.close()  # left open it reconnects every RETRY_S in the tests after it


def at(output: audio.Audio, percent: int, *, muted: bool = False) -> None:
    sink = output.default(audio.SINK)
    assert sink is not None
    output.change(sink.id, volume=percent / 100, muted=muted)
    assert spin(lambda: output.state == text.VolumeState(percent, muted=muted))


@pytest.mark.usefixtures("pipewire")
def test_presses_faster_than_pipewire_reports_each_take_a_step(output: audio.Audio) -> None:
    """A held key asks again before PipeWire has reported the last step: each step starts where the last one ends."""
    at(output, 40)
    asked = [actions.change_volume(output, "volume-up") for _ in range(3)]  # no main loop turn in between
    assert [round(step[1].volume, 2) if step is not None else None for step in asked] == [0.45, 0.5, 0.55]
    assert spin(lambda: output.state == text.VolumeState(55, muted=False))
    sink = output.default(audio.SINK)
    assert sink is not None
    level = output.level(sink.id)
    assert level is not None
    assert level.matches(audio.Level(0.55, muted=False))  # PipeWire's report, now that it has come


@pytest.mark.usefixtures("pipewire")
def test_mute_toggles_and_keeps_the_volume(output: audio.Audio) -> None:
    at(output, 30)
    changed = actions.change_volume(output, "mute")
    assert changed is not None
    assert changed[0].name == "test-sink"
    assert changed[1].muted
    assert spin(lambda: output.state == text.VolumeState(30, muted=True))
    actions.change_volume(output, "mute")
    assert spin(lambda: output.state == text.VolumeState(30, muted=False))


@pytest.mark.usefixtures("pipewire")
def test_an_unchanged_level_is_not_sent(output: audio.Audio) -> None:
    """At 100 %, volume up asks for nothing (a sent volume would also flatten a balance)."""
    at(output, 100)
    sink = output.default(audio.SINK)
    assert sink is not None
    changed = actions.change_volume(output, "volume-up")
    assert changed is not None
    assert changed[1].matches(audio.Level(1.0, muted=False))
    assert sink.id not in output._asked  # nothing waits for a report that will never come


@pytest.mark.usefixtures("pipewire")
def test_without_the_host_the_command_changes_the_volume_before_it_exits(output: audio.Audio, tmp_path: Path) -> None:
    at(output, 50)
    env = os.environ | {"HOME": str(tmp_path), "PYTHONPATH": f"{ROOT / 'src'}:{ROOT}"}  # no warm host socket here
    for action in ("volume-down", "volume-down"):
        done = subprocess.run(  # noqa: S603 - our interpreter and our own command
            [sys.executable, "-m", "neodesk", "osd", action],
            env=env,
            capture_output=True,
            text=True,
            timeout=COMMAND_TIMEOUT_S,
            check=False,
        )
        assert done.returncode == 0, done.stderr
    assert spin(lambda: output.state == text.VolumeState(40, muted=False))


def test_without_pipewire_the_volume_keys_say_so(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    monkeypatch.setenv("PIPEWIRE_RUNTIME_DIR", str(tmp_path))
    started = time.monotonic()
    with pytest.raises(OSError, match="there is no sound output"):
        actions.without_host("volume-up")
    assert time.monotonic() - started < actions.PIPEWIRE_WAIT_MS / 1000 + START_S
