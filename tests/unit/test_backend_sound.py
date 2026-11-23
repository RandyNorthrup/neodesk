"""AC-SOUND-1/2 (backend): PipeWire state is read correctly and changes go to the right tool with the right values."""

import os
import stat
import time
from pathlib import Path

import pytest
from gi.repository import GLib

from neodesk.settings import controls as c
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends import tools
from tests.settings_fakes import Recorder


@pytest.fixture
def recorder() -> Recorder:
    return Recorder()


@pytest.fixture
def sound(recorder: Recorder, tmp_path: Path) -> snd.Sound:
    return snd.Sound(tmp_path / "config", recorder)


def test_devices_streams_and_cards_are_read(sound: snd.Sound) -> None:
    snapshot = sound.snapshot()
    outputs = sound.devices(snd.OUTPUT)
    assert [(d.description, d.default) for d in outputs] == [
        ("Speakers", True),
        ("Headphones", False),
        ("Wired headphones", False),
    ]
    speakers, bt, wired = outputs
    assert (speakers.volume, speakers.balance, speakers.muted, speakers.card) == (0.4, 0.0, False, 40)
    assert (wired.volume, wired.balance, wired.muted) == (0.5, -0.4, True)  # cbrt(.125)=.5 left, cbrt(.027)=.3 right
    assert bt.volume == 0.7
    mic = sound.devices(snd.INPUT)
    assert [(d.description, d.default, d.balance) for d in mic] == [("Microphone", True, 0.0)]
    assert [(s.app, s.volume, s.muted) for s in snapshot.streams] == [
        ("Firefox", 1.0, False),
        ("Firefox", 0.6, True),
        ("mpv", 0.8, False),
    ]
    cards = {k.description: k for k in snapshot.cards}
    assert cards["Headphones"].bluetooth
    assert cards["Headphones"].active == 2
    assert [p.available for p in cards["Built-in Audio"].profiles] == [True, True, True]  # "unknown" is not "no"
    assert [p.available for p in cards["Unplugged HDMI"].profiles] == [True, False]


@pytest.mark.parametrize("dump", ["{not json", '{"a": 1}'])
def test_unreadable_state_is_reported(dump: str, tmp_path: Path) -> None:
    with pytest.raises(c.SettingError, match="unreadable"):
        snd.Sound(tmp_path, Recorder(dump)).snapshot()


def test_volume_mute_and_default_use_wpctl(sound: snd.Sound, recorder: Recorder) -> None:
    sound.set_volume(60, 0.555)
    sound.set_mute(60, True)
    sound.set_mute(60, False)
    sound.set_default(63)
    assert recorder.calls == [
        ["wpctl", "set-volume", "60", "0.56"],  # rounded half to even on the formatted value
        ["wpctl", "set-mute", "60", "1"],
        ["wpctl", "set-mute", "60", "0"],
        ["wpctl", "set-default", "63"],
    ]


@pytest.mark.parametrize("volume", [-0.01, 1.51])
def test_volume_out_of_range_is_refused(sound: snd.Sound, recorder: Recorder, volume: float) -> None:
    with pytest.raises(c.SettingError, match="0 to 150 %"):
        sound.set_volume(60, volume)
    assert recorder.calls == []


def test_balance_keeps_loudness_and_shifts_sides(sound: snd.Sound, recorder: Recorder) -> None:
    speakers = sound.devices(snd.OUTPUT)[0]
    sound.set_balance(speakers, 0.5)
    sound.set_balance(speakers, -1)
    mic = sound.devices(snd.INPUT)[0]
    with pytest.raises(c.SettingError, match="not a stereo device"):
        sound.set_balance(mic, 0.2)
    with pytest.raises(c.SettingError, match="-1 \\(left\\) to 1"):
        sound.set_balance(speakers, 1.5)
    assert recorder.calls == [
        ["pactl", "set-sink-volume", "alsa_output.speaker", "20%", "40%"],
        ["pactl", "set-sink-volume", "alsa_output.speaker", "40%", "0%"],
    ]


def test_profiles_are_validated_against_the_card(sound: snd.Sound, recorder: Recorder) -> None:
    sound.set_profile(50, 3)
    with pytest.raises(c.SettingError, match="no longer exists"):
        sound.set_profile(50, 9)
    with pytest.raises(c.SettingError, match="no longer exists"):
        sound.set_profile(999, 1)
    with pytest.raises(c.SettingError, match="not available right now"):
        sound.set_profile(41, 1)
    assert recorder.calls == [["wpctl", "set-profile", "50", "3"]]


def test_priority_is_written_as_wireplumber_rules_and_read_back(sound: snd.Sound, recorder: Recorder) -> None:
    assert sound.priority() == []
    assert sound.set_priority(["bluez_output.headphones", 'odd "name"']) == "Device priority saved"
    text = sound.priority_path.read_text(encoding="utf-8")
    assert 'node.name = "bluez_output.headphones"' in text
    assert "priority.session = 2000" in text
    assert "priority.session = 1990" in text
    assert 'node.name = "odd \\"name\\""' in text  # quoted, so a name cannot break out of the rule
    assert text.count("monitor.alsa.rules") == text.count("monitor.bluez.rules") == 1
    assert sound.priority() == ["bluez_output.headphones", 'odd "name"']
    assert recorder.calls == [["systemctl", "--user", "restart", "wireplumber.service"]]
    sound.priority_path.write_text("# neodesk-order: {broken\n", encoding="utf-8")
    assert sound.priority() == []


@pytest.mark.parametrize(
    "dump",
    [
        '[{"type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink"}}}]',
        '[{"id": "sixty", "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Sink"}}}]',
        (
            '[{"type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "default"},'
            ' "metadata": [{"value": {"name": "alsa_output.speaker"}}]}]'
        ),
    ],
)
def test_malformed_objects_are_reported_as_unreadable(dump: str, tmp_path: Path) -> None:
    """Defect fixed: an object without an id or a metadata entry without a key escaped as KeyError/ValueError."""
    with pytest.raises(c.SettingError, match=r"^PipeWire returned something unreadable$"):
        snd.Sound(tmp_path, Recorder(dump)).snapshot()


@pytest.mark.parametrize("order", ["5", '"ab"', '{"a": 1}'])
def test_an_order_line_that_is_not_a_list_orders_nothing(sound: snd.Sound, order: str) -> None:
    """Defect fixed: a number escaped as TypeError; a string gave its letters, a mapping its keys."""
    sound.priority_path.parent.mkdir(parents=True)
    sound.priority_path.write_text(f"# neodesk-order: {order}\n", encoding="utf-8")
    assert sound.priority() == []


def test_an_order_file_that_is_not_utf8_orders_nothing(sound: snd.Sound) -> None:
    """Defect fixed: UnicodeDecodeError escaped."""
    sound.priority_path.parent.mkdir(parents=True)
    sound.priority_path.write_bytes(b'# neodesk-order: ["\xff"]\n')
    assert sound.priority() == []


def test_an_unwritable_priority_file_is_reported(tmp_path: Path, recorder: Recorder) -> None:
    """Defect fixed: the OSError escaped instead of the page's message."""
    (tmp_path / "config").write_text("a file where the folder goes", encoding="utf-8")
    sound = snd.Sound(tmp_path / "config", recorder)
    with pytest.raises(c.SettingError, match=r"51-neodesk-priority\.conf cannot be written: Not a directory$"):
        sound.set_priority(["alsa_output.speaker"])
    assert recorder.calls == []


def test_a_recorder_that_ignores_stop_is_killed(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Defect fixed: a pw-record that did not stop in time escaped as subprocess.TimeoutExpired."""
    # one half-scale sample once the request to stop is ignored, so the test knows the trap is set
    tool(tmp_path, "pw-record", "trap '' TERM; printf '\\000\\100'; exec /usr/bin/sleep 30")
    monkeypatch.setenv("PATH", f"{tmp_path}{os.pathsep}{os.environ['PATH']}")
    monkeypatch.setattr(snd, "METER_STOP_S", 0.2)
    meter = snd.Meter()
    meter.start()
    process = meter._proc  # the recorder it started
    deadline = time.monotonic() + 5
    while meter.level == 0 and time.monotonic() < deadline:
        time.sleep(0.02)
    assert meter.level == pytest.approx(0.5)
    meter.stop()
    assert process is not None
    assert process.returncode == -9  # killed, after ignoring the request to stop
    assert meter.level == 0


def tool(folder: Path, name: str, script: str) -> None:
    path = folder / name
    path.write_text(f"#!/bin/sh\n{script}\n", encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


def test_run_tool_reports_missing_failing_and_hanging_tools(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("PATH", str(tmp_path))
    with pytest.raises(c.SettingError, match="wpctl is not installed"):
        tools.run_tool(["wpctl", "status"])
    tool(tmp_path, "wpctl", 'echo "no such node" >&2; exit 1')
    with pytest.raises(c.SettingError, match="wpctl failed: no such node"):
        tools.run_tool(["wpctl", "set-volume", "1", "0.5"])
    tool(tmp_path, "pw-dump", "echo '[]'")
    assert tools.run_tool(["pw-dump"]).strip() == "[]"
    tool(tmp_path, "pactl", "exec /usr/bin/sleep 30")
    monkeypatch.setattr(tools, "TOOL_TIMEOUT_S", 0.2)
    with pytest.raises(c.SettingError, match="did not answer"):
        tools.run_tool(["pactl", "info"])


def test_meter_reads_the_peak_level(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    # 800 silent samples, then one odd byte and the rest of a half-scale sample (0x4000) in a later write.
    tool(
        tmp_path,
        "pw-record",
        "printf '%01601d' 0 | tr 0 '\\000'; /usr/bin/sleep 0.2; printf '\\100'; exec /usr/bin/sleep 30",
    )
    monkeypatch.setenv("PATH", f"{tmp_path}{os.pathsep}{os.environ['PATH']}")
    meter = snd.Meter()
    meter.start("alsa_input.mic")
    deadline = time.monotonic() + 5
    while meter.level == 0 and time.monotonic() < deadline:
        time.sleep(0.02)
    assert meter.level == pytest.approx(0.5)
    meter.stop()
    assert meter.level == 0
    monkeypatch.setenv("PATH", str(tmp_path / "nothing"))
    meter.start()  # no pw-record: the meter stays at zero
    assert meter.level == 0


def test_watch_reports_relevant_changes_only(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    tool(
        tmp_path,
        "pactl",
        "echo \"Event 'change' on client #5\"; echo \"Event 'new' on sink-input #9\"; "
        "echo \"Event 'change' on sink #1\"",
    )
    monkeypatch.setenv("PATH", f"{tmp_path}{os.pathsep}{os.environ['PATH']}")
    changes: list[int] = []
    watch = snd.Watch(lambda: changes.append(1))
    context, deadline = GLib.MainContext.default(), time.monotonic() + 5
    while len(changes) < 2 and time.monotonic() < deadline:
        context.iteration(False)
        time.sleep(0.01)
    assert changes == [1, 1]  # the sink-input and the sink, not the client
    watch.stop()
    monkeypatch.setenv("PATH", str(tmp_path / "nothing"))
    assert snd.Watch(lambda: None).process is None
