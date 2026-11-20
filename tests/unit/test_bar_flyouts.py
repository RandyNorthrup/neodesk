"""The flyouts' frame and the sound flyout's wording, as desktop-menus had them."""

import pytest

from neodesk.bar import audio
from neodesk.bar.flyouts import frame, sound


def test_long_names_end_in_an_ellipsis() -> None:
    assert frame.fit("short") == "short"
    assert frame.fit("x" * 40) == "x" * 27 + "…"


@pytest.mark.parametrize(("percent", "bars"), [(None, 0), (0, 0), (1, 1), (24, 1), (25, 2), (74, 3), (75, 4), (100, 4)])
def test_meter_bars(percent: int | None, bars: int) -> None:
    assert frame.bar_count(percent) == bars


def test_rows_keep_their_key_from_their_cells() -> None:
    assert frame.Item({"name": "a"}).key == frame.Item({"name": "a"}).key
    assert frame.Item({"name": "a"}, key="mine").key == "mine"


def test_the_table_as_text() -> None:
    columns = [frame.Column("type", dim=True), frame.Column("name", name=True), frame.Column("level", align="end")]
    sections = [
        frame.Section(
            "OUTPUT",
            {"type": "Type", "name": "Output", "level": "Volume"},
            [
                frame.Item({"type": "Speakers", "name": "MacBook speakers", "level": "40%"}, active=True),
                frame.Item({"type": "USB", "name": "Desk DAC", "level": "100%"}),
            ],
        ),
        frame.Section("ACTIONS", None, [frame.Item({"label": "Mute output"})]),
    ]
    assert frame.render_text(columns, sections).splitlines() == [
        "OUTPUT",
        "  Type      Output            Volume",
        "✓ Speakers  MacBook speakers     40%",
        "  USB       Desk DAC            100%",
        "",
        "ACTIONS",
        "  Mute output",
    ]


def device(  # noqa: PLR0913 - one argument per property a device can have
    name: str, media_class: str = audio.SINK, *, description: str = "", nick: str = "", bus: str = "", codec: str = ""
) -> audio.Device:
    return audio.Device(1, media_class, name, description=description, nick=nick, bus=bus, codec=codec)


@pytest.mark.parametrize(
    ("node", "words"),
    [
        (device("alsa_output.pci-0000_01_00.3.HiFi__Speaker__sink"), ("Speakers", "MacBook speakers", "")),
        (
            device("alsa_output.pci-0000_01_00.3.HiFi__Headphones__sink"),
            ("Headphone jack", "MacBook headphone jack", ""),
        ),
        (
            device("alsa_input.pci-0000_01_00.3.HiFi__Mic__source", audio.SOURCE),
            ("Microphone", "MacBook microphone", ""),
        ),
        (device("bluez_output.AA_BB.1", description="Pods", codec="aac"), ("Bluetooth", "Pods", "AAC")),
        (
            device("bluez_input.AA_BB.0", audio.SOURCE, description="Pods"),
            ("Bluetooth", "Pods", "Lowers sound quality"),
        ),
        (
            device("alsa_output.usb-Desk_DAC-00", bus="usb", nick="Desk DAC", description="USB Audio"),
            ("USB", "Desk DAC", ""),
        ),
        (device("alsa_output.pci.hdmi-stereo", description="HDMI monitor"), ("HDMI", "HDMI monitor", "")),
        (device("some_sink", description="Some sink"), ("Output", "Some sink", "")),
        (device("some_source", audio.SOURCE), ("Input", "some_source", "")),
    ],
)
def test_devices_are_named_in_plain_words(node: audio.Device, words: tuple[str, str, str]) -> None:
    assert sound.describe(node) == words
