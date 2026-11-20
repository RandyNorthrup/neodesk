"""The bar says exactly what the owner's Waybar said (formats copied from ~/.config/waybar/config.jsonc)."""

import datetime as dt

import pytest

from neodesk.bar import text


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
    ],
)
def test_battery(power: text.Power, shown: str) -> None:
    assert text.battery(text.BatteryState(99, power)) == shown
    assert text.battery(None) == ""
