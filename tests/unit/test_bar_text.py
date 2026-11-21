"""The bar says exactly what the owner's Waybar said (formats copied from ~/.config/waybar/config.jsonc).

The tooltips are Waybar 0.16.0's defaults; every expected tooltip below was read off Waybar itself, hovered in a
headless Sway with the same state.
"""

import datetime as dt

import pytest

from neodesk.bar import audio, sources, text, window


def test_clock_matches_the_waybar_format() -> None:
    assert text.clock(dt.datetime(2026, 11, 20, 9, 14, tzinfo=dt.UTC)) == "Fri Nov 20  09:14 AM"
    assert text.clock(dt.datetime(2026, 11, 20, 21, 5, tzinfo=dt.UTC)) == "Fri Nov 20  09:05 PM"


@pytest.mark.parametrize(
    ("state", "shown"),
    [
        (None, "BT Off"),
        (text.BluetoothState(powered=False), "BT Off"),
        (text.BluetoothState(powered=True), "BT On"),
        (text.BluetoothState(powered=True, device="Randy's Headphones"), "BT Randy's Headphones"),
        (text.BluetoothState(powered=True, device="Pods", battery=80), "BT Pods 80%"),
    ],
)
def test_bluetooth(state: text.BluetoothState | None, shown: str) -> None:
    assert text.bluetooth(state) == shown


def test_network() -> None:
    assert text.network(text.NetworkState(text.Link.WIFI, "Wireless")) == "Wi-Fi Wireless"
    assert text.network(text.NetworkState(text.Link.ETHERNET)) == "Ethernet"
    assert text.network(text.NetworkState(text.Link.OFFLINE)) == "Offline"


def test_volume() -> None:
    assert text.volume(text.VolumeState(40, muted=False)) == "Vol 40%"
    assert text.volume(text.VolumeState(40, muted=True)) == "Muted"
    assert text.volume(None) == "Muted"


@pytest.mark.parametrize(
    ("power", "shown"),
    [
        (text.Power.DISCHARGING, "On battery 99%"),
        (text.Power.UNKNOWN, "On battery 99%"),
        (text.Power.CHARGING, "Charging 99%"),
        (text.Power.FULL, "Plugged in 99%"),
        (text.Power.NOT_CHARGING, "Plugged in 99%"),
        (text.Power.PLUGGED, "Plugged in 99%"),
    ],
)
def test_battery(power: text.Power, shown: str) -> None:
    assert text.battery(text.BatteryState(99, power)) == shown
    assert text.battery(None) == ""


def state(**changes: object) -> window.State:
    """The owner's bar on 2026-11-20 (Wi-Fi, speakers, full on the charger), with ``changes``."""
    shown = window.State(
        workspaces=sources.Workspaces((), {}),
        now=dt.datetime(2026, 11, 20, 20, 58, tzinfo=dt.UTC),
        bluetooth=text.BluetoothState(powered=True),
        network=text.NetworkState(text.Link.WIFI, "Condor Cave"),
        volume=text.VolumeState(40, muted=False),
        battery=text.BatteryState(100, text.Power.FULL),
        output="Apple Audio Device Internal Speakers",
    )
    for name, value in changes.items():
        setattr(shown, name, value)
    return shown


def test_the_owners_bar_had_these_tooltips() -> None:
    assert window.tooltips(state()) == {
        "clock": "",
        "bluetooth": "",
        "network": "Wi-Fi Condor Cave",
        "volume": "Apple Audio Device Internal Speakers",
        "battery": "Full",
    }


@pytest.mark.parametrize(
    "bluetooth",
    [
        None,
        text.BluetoothState(powered=False),
        text.BluetoothState(powered=True, device="Pods"),
        text.BluetoothState(powered=True, device="Pods", battery=80),
    ],
)
def test_bluetooth_and_the_clock_have_no_tooltip(bluetooth: text.BluetoothState | None) -> None:
    tips = window.tooltips(state(bluetooth=bluetooth))
    assert (tips["bluetooth"], tips["clock"]) == ("", "")


@pytest.mark.parametrize(
    ("network", "tip"),
    [
        (text.NetworkState(text.Link.WIFI, "Café & <Co>"), "Wi-Fi Café & <Co>"),  # plain text, as Waybar escaped it
        (text.NetworkState(text.Link.ETHERNET), "Ethernet"),
        (text.NetworkState(text.Link.OFFLINE), "Offline"),
    ],
)
def test_the_network_tooltip_is_the_items_text(network: text.NetworkState, tip: str) -> None:
    assert window.tooltips(state(network=network))["network"] == tip


@pytest.mark.parametrize(
    ("volume", "output", "tip"),
    [
        (
            text.VolumeState(40, muted=False),
            "Apple Audio Device Internal Speakers",
            "Apple Audio Device Internal Speakers",
        ),
        (text.VolumeState(40, muted=True), "Apple Audio Device Headphones", "Apple Audio Device Headphones"),
        (text.VolumeState(40, muted=False), "Two\nlines\r\u2028and\u2029more", "Two lines  and more"),
        (None, "", ""),  # no output: no tooltip
    ],
)
def test_the_volume_tooltip_names_the_output(volume: text.VolumeState | None, output: str, tip: str) -> None:
    assert window.tooltips(state(volume=volume, output=output))["volume"] == tip


@pytest.mark.parametrize(
    ("battery", "tip"),
    [
        (text.BatteryState(68, text.Power.DISCHARGING, 2.430001735687256), "Empty in 2 h 25 min"),
        (text.BatteryState(68, text.Power.CHARGING, -1.1186108589172363), "Full in 1 h 7 min"),
        (text.BatteryState(100, text.Power.FULL, -0.03999999910593033), "Full in 0 h 2 min"),
        (text.BatteryState(68, text.Power.DISCHARGING, 0.014999999664723873), "Empty in "),  # under a minute
        (text.BatteryState(68, text.Power.DISCHARGING), "Discharging"),
        (text.BatteryState(80, text.Power.NOT_CHARGING), "Not charging"),
        (text.BatteryState(80, text.Power.PLUGGED), "Plugged"),
        (text.BatteryState(100, text.Power.FULL), "Full"),
        (text.BatteryState(50, text.Power.UNKNOWN), "Unknown"),
        (None, ""),  # no battery: no item, no tooltip
    ],
)
def test_the_battery_tooltip_is_the_estimate_or_the_state(battery: text.BatteryState | None, tip: str) -> None:
    assert window.tooltips(state(battery=battery))["battery"] == tip


@pytest.mark.parametrize(
    ("hours", "shown"),
    [
        (1.0, "1 h 0 min"),
        (text.f32(2.9999), "2 h 59 min"),  # truncated, not rounded
        (-0.5, "0 h 30 min"),  # to full: the same, without the sign
        (text.f32(1 / 60), "0 h 1 min"),
        (text.f32(0.0166), ""),  # under a minute: nothing
        (100.25, "100 h 15 min"),
    ],
)
def test_time_remaining_is_waybars_format(hours: float, shown: str) -> None:
    assert text.time_remaining(hours) == shown


def _sink(node: int, *, playing: bool) -> audio.Device:
    return audio.Device(id=node, media_class=audio.SINK, name=f"sink{node}", playing=playing)


@pytest.mark.parametrize(
    ("default", "devices", "shown"),
    [
        (1, [_sink(1, playing=True), _sink(2, playing=True)], 1),  # the default plays: it is shown
        (1, [_sink(1, playing=False), _sink(2, playing=True)], 2),  # it does not, another does: that one
        (1, [_sink(1, playing=False), _sink(2, playing=False)], 1),  # nothing plays: the default
        (1, [_sink(1, playing=False), _sink(2, playing=True), _sink(3, playing=True)], 2),  # the first that plays
    ],
)
def test_the_volume_item_shows_the_output_waybar_would(
    default: int, devices: list[audio.Device], shown: int
) -> None:
    assert audio.shown_sink(default, devices) == shown
