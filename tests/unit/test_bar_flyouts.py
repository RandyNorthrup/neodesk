"""The flyouts' frame and the sound flyout's wording, as desktop-menus had them."""

import datetime as dt
import re
import time
from pathlib import Path

import pytest

from neodesk import keep_awake
from neodesk.bar import audio, power
from neodesk.bar.flyouts import battery, frame, sound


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


def power_with(profile: str | None) -> power.Power:
    source = power.Power(None)
    source.profile = profile
    return source


def awake_with(tmp_path: Path, state: keep_awake.Awake | None, *, lid_preference: bool = False) -> keep_awake.KeepAwake:
    awake = keep_awake.KeepAwake(None, tmp_path / "state.json", tmp_path / "lid")
    awake.state = state
    if lid_preference:
        (tmp_path / "lid").write_text("on", encoding="utf-8")
    return awake


def rows_of(sections: list[frame.Section]) -> list[tuple[str, str, bool]]:
    return [
        (item.cells.get("name", item.cells.get("label", "")), item.cells.get("status", ""), item.active)
        for section in sections
        for item in section.items
    ]


def test_power_modes_and_keep_awake_off(tmp_path: Path) -> None:
    sections = battery.build(power_with("balanced"), awake_with(tmp_path, None))
    assert [s.title for s in sections] == ["POWER MODE", "KEEP AWAKE"]
    assert rows_of(sections) == [
        ("Power saver", "", False),
        ("Balanced", "", True),
        ("Performance", "", False),
        ("Off", "", True),
        ("For 1 hour", "", False),
        ("For 2 hours", "", False),
        ("Until I turn it off", "", False),
        ("Also with the lid closed", "off", False),
    ]


def test_without_power_profiles_the_menu_says_so(tmp_path: Path) -> None:
    modes = battery.build(power_with(None), awake_with(tmp_path, None))[0]
    assert [item.cells for item in modes.items] == [
        {"label": "Power modes unavailable (power-profiles-daemon is not running)"}
    ]


def test_a_timed_keep_awake_shows_when_it_ends(tmp_path: Path) -> None:
    until = dt.datetime(2026, 11, 20, 15, 25, tzinfo=dt.UTC).timestamp()
    ends = time.strftime("%-I:%M %p", time.localtime(until))  # in this machine's time zone, as the flyout shows it
    sections = battery.build(
        power_with("balanced"), awake_with(tmp_path, keep_awake.Awake(until, lid=True, choice=3600))
    )
    awake_rows = rows_of(sections)[3:]
    assert awake_rows[0] == ("Off", "", False)
    assert awake_rows[1] == ("For 1 hour", f"until {ends}", True)
    assert awake_rows[-1] == ("Also with the lid closed", "on", True)


def test_the_lid_option_shows_the_saved_preference_while_off(tmp_path: Path) -> None:
    sections = battery.build(power_with("balanced"), awake_with(tmp_path, None, lid_preference=True))
    assert rows_of(sections)[-1] == ("Also with the lid closed", "on", True)


@pytest.mark.parametrize(
    ("seconds", "text"), [(59, "0 min"), (600, "10 min"), (3600, "1 h 0 min"), (7500, "2 h 5 min")]
)
def test_durations(seconds: int, text: str) -> None:
    assert battery.duration(seconds) == text


def test_the_shared_look_can_be_scoped_to_another_window() -> None:
    scoped = frame.css_scoped("window.switcher")
    rules = re.sub(r"/\*.*?\*/", "", scoped, flags=re.DOTALL)
    selectors = [rule.split("{", 1)[0] for rule in rules.split("}") if "{" in rule]
    groups = [s.strip() for selector in selectors for s in selector.split(",")]
    assert groups
    assert all(group.startswith("window.switcher ") for group in groups), groups
    assert "window.switcher entry {" in scoped
    assert "window.dropdown " not in scoped
    assert scoped.count("{") == frame.SHARED_CSS.count("{"), "every shared rule, and only those"


def test_click_catchers_are_never_fully_transparent() -> None:
    """A click-catcher is drawn, however faintly.

    Hyprland does not map a fully transparent surface, so a transparent catcher let outside clicks fall through: the
    open dock and a flyout did not close on a click elsewhere.
    """
    from neodesk.dock import window as dock_window  # noqa: PLC0415 - imports the dock only for its CSS
    from neodesk.ui import layer_shell  # noqa: PLC0415

    alpha = float(layer_shell.CATCHER_BACKGROUND.rsplit(",", 1)[1].rstrip(") "))
    assert 0 < alpha < 0.01, "invisible, but a surface the compositor maps"
    assert f".dock-catcher {{ background: {layer_shell.CATCHER_BACKGROUND}; }}" in dock_window.css(56)
    assert f"window.click-catcher {{ background: {layer_shell.CATCHER_BACKGROUND}; }}" in frame.CSS
