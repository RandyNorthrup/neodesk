"""AC-SOUND-1/2, AC-BLUETOOTH-2 (codec): each Sound control changes its real setting through the backend."""

from pathlib import Path
from typing import Any, override

import pytest
from gi.repository import Gio

from neodesk.settings import controls as c
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.interface import Interface
from neodesk.settings.pages import bluetooth as bluetooth_page
from neodesk.settings.pages import sound as sound_page
from tests.settings_fakes import FakeBluetooth, Recorder


class FakeMeter(snd.Meter):
    def __init__(self) -> None:
        super().__init__()
        self.targets: list[str] = []

    @override
    def start(self, target: str = "") -> None:
        self.targets.append(target)
        self.level = 0.25


def controls(sections: list[c.Section]) -> dict[str, Any]:
    return {control.label: control for s in sections for control in s.controls}


@pytest.fixture
def recorder() -> Recorder:
    return Recorder()


@pytest.fixture
def page(recorder: Recorder, tmp_path: Path) -> sound_page.SoundPage:
    alerts = Interface(Gio.Settings.new_with_backend(sound_page.SOUND_SCHEMA, Gio.memory_settings_backend_new()))
    return sound_page.SoundPage(snd.Sound(tmp_path, recorder), alerts, FakeMeter())


def test_basic_controls(page: sound_page.SoundPage, recorder: Recorder) -> None:
    found = controls(page.basic())
    assert found["Output device"].options()[0] == ("60", "Speakers")
    assert found["Output device"].get() == "60"
    found["Output device"].set("63")
    assert found["Output volume"].get() == 40
    found["Output volume"].set(75)
    found["Mute output"].set(True)
    assert found["Input device"].get() == "62"
    assert found["Mute input"].get() is False
    found["Input volume"].set(150)
    assert recorder.calls == [
        ["wpctl", "set-default", "63"],
        ["wpctl", "set-volume", "60", "0.75"],
        ["wpctl", "set-mute", "60", "1"],
        ["wpctl", "set-volume", "62", "1.50"],
    ]


def test_the_meter_listens_to_the_default_input(page: sound_page.SoundPage) -> None:
    meter = controls(page.basic())["Input level"]
    meter.start()
    assert meter.level() == 0.25
    assert page.meter.targets == ["alsa_input.mic"]  # type: ignore[attr-defined]
    meter.stop()
    assert meter.level() == 0


def test_app_volumes_are_numbered_and_change_their_own_stream(page: sound_page.SoundPage, recorder: Recorder) -> None:
    group = controls(page.advanced())["App volumes"]
    apps = {control.label: control for control in group.controls()}
    assert list(apps) == ["Firefox 1", "Mute Firefox 1", "Firefox 2", "Mute Firefox 2", "mpv", "Mute mpv"]
    assert (apps["Firefox 2"].get(), apps["Mute Firefox 2"].get(), apps["mpv"].get()) == (60, True, 80)
    apps["Firefox 2"].set(30)
    apps["Mute mpv"].set(True)
    assert recorder.calls == [["wpctl", "set-volume", "71", "0.30"], ["wpctl", "set-mute", "72", "1"]]


def test_balance_profiles_and_priority(page: sound_page.SoundPage, recorder: Recorder) -> None:
    found = controls(page.advanced())
    assert found["Balance"].get() == 0
    found["Balance"].set(-50)
    profiles = {control.label: control for control in found["Device profiles"].controls()}
    assert list(profiles) == ["Built-in Audio profile"]  # one usable profile only on HDMI; Bluetooth is elsewhere
    assert profiles["Built-in Audio profile"].get() == "1"
    profiles["Built-in Audio profile"].set("2")
    priority = found["Preferred outputs"]
    assert priority.get() == ["alsa_output.speaker", "alsa_output.headphones", "bluez_output.headphones"]
    assert priority.describe("bluez_output.headphones") == "Headphones"
    assert priority.describe("gone") == "gone (not connected)"
    priority.set(["bluez_output.headphones", "alsa_output.speaker"])
    assert priority.get()[:2] == ["bluez_output.headphones", "alsa_output.speaker"]
    assert recorder.calls == [
        ["pactl", "set-sink-volume", "alsa_output.speaker", "40%", "20%"],
        ["wpctl", "set-profile", "40", "2"],
        ["systemctl", "--user", "restart", "wireplumber.service"],
    ]


def test_alert_sounds(page: sound_page.SoundPage) -> None:
    found = controls(page.advanced())
    for label, key in (("Alert sounds", "event-sounds"), ("Sounds for input feedback", "input-feedback-sounds")):
        found[label].set(not found[label].get())
        assert page.alerts.get_bool(key) is found[label].get()


def test_without_devices_the_page_explains(tmp_path: Path) -> None:
    alerts = Interface(Gio.Settings.new_with_backend(sound_page.SOUND_SCHEMA, Gio.memory_settings_backend_new()))
    page = sound_page.SoundPage(snd.Sound(tmp_path, Recorder("[]")), alerts, FakeMeter())
    found = controls(page.basic())
    assert (found["Output volume"].get(), found["Mute output"].get(), found["Output device"].get()) == (0, False, "")
    with pytest.raises(c.SettingError, match="no output device"):
        found["Output volume"].set(50)
    with pytest.raises(c.SettingError, match="no input device"):
        found["Mute input"].set(True)
    assert controls(page.advanced())["Balance"].get() == 0
    found["Input level"].start()
    assert page.meter.targets == [""]  # type: ignore[attr-defined]


def test_bluetooth_page_offers_the_codec_of_connected_headphones(
    page: sound_page.SoundPage, recorder: Recorder
) -> None:
    group = controls(bluetooth_page.BluetoothPage(FakeBluetooth(), page).advanced())["Audio quality"]  # type: ignore[arg-type]
    choices = group.controls()
    assert [ch.label for ch in choices] == ["Headphones profile"]
    assert choices[0].options() == [
        ("0", "Off"),
        ("1", "High Fidelity (A2DP, SBC)"),
        ("2", "High Fidelity (A2DP, AAC)"),
        ("3", "Headset (HSP/HFP, mSBC)"),
    ]
    choices[0].set("3")
    assert recorder.calls == [["wpctl", "set-profile", "50", "3"]]
    no_audio = controls(bluetooth_page.BluetoothPage(FakeBluetooth()).advanced())["Audio quality"]  # type: ignore[arg-type]
    assert no_audio.controls() == []


def test_a_meter_that_cannot_read_pipewire_does_not_listen(tmp_path: Path) -> None:
    """Showing Sound with PipeWire unreadable failed the whole `settings` request (fixed in both).

    Found with the outside-in scenarios: the meter's start raised from the page being shown. Now nothing listens and
    the page's reading says why.
    """
    alerts = Interface(Gio.Settings.new_with_backend(sound_page.SOUND_SCHEMA, Gio.memory_settings_backend_new()))
    page = sound_page.SoundPage(snd.Sound(tmp_path, Recorder("not json")), alerts, FakeMeter())
    found = controls(page.basic())
    found["Input level"].start()
    assert page.meter.targets == []  # type: ignore[attr-defined]
    with pytest.raises(c.SettingError, match="PipeWire returned something unreadable"):
        found["Input device"].get()
