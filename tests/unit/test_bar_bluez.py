"""The bar's BlueZ cache: what it reads from the objects it holds."""

import pytest
from gi.repository import GLib

from neodesk.bar import bluez, text


def cache(objects: bluez.Objects) -> bluez.BlueZ:
    held = bluez.BlueZ(None)
    held.objects = objects
    held.connected = [p for p, i in objects.items() if i.get(bluez.DEVICE, {}).get("Connected")]  # as fetch does
    return held


def changed(held: bluez.BlueZ, path: str, **props: object) -> None:
    """BlueZ telling the cache a device's properties changed (its PropertiesChanged signal)."""
    variants = {name: GLib.Variant("b", value) for name, value in props.items()}
    params = GLib.Variant("(sa{sv}as)", (bluez.DEVICE, variants, []))
    held._changed(None, "org.bluez", path, bluez.PROPERTIES, "PropertiesChanged", params)


ADAPTER: bluez.Objects = {"/org/bluez/hci0": {bluez.ADAPTER: {"Powered": True}}}


def device(name: str, address: str, **props: object) -> dict[str, dict[str, object]]:
    return {bluez.DEVICE: {"Name": name, "Alias": name, "Address": address, **props}}


def test_no_adapter_no_state() -> None:
    assert cache({}).state() is None
    assert cache({}).adapter() == (None, {})


def test_powered_with_nothing_connected() -> None:
    assert cache(ADAPTER).state() == text.BluetoothState(powered=True)


def test_the_bar_names_the_device_that_connected_last_as_waybar_does() -> None:
    objects: bluez.Objects = ADAPTER | {
        "/d/1": device("Zed", "AA:00", Paired=True, Connected=True),
        "/d/2": device("alpha", "AA:01", Paired=True, Connected=True) | {bluez.BATTERY: {"Percentage": 70}},
        "/d/3": device("Speaker", "AA:02", Paired=True, Connected=False),
    }
    held = cache(objects)
    assert held.state() == text.BluetoothState(powered=True, device="alpha", battery=70)  # BlueZ's order: last
    changed(held, "/d/3", Connected=True)
    assert held.state() == text.BluetoothState(powered=True, device="Speaker")  # it connected last
    changed(held, "/d/3", Connected=False)
    changed(held, "/d/1", Connected=False)
    changed(held, "/d/1", Connected=True)
    assert held.state() == text.BluetoothState(powered=True, device="Zed")


def test_a_device_on_another_adapter_is_not_named() -> None:
    objects: bluez.Objects = ADAPTER | {"/d/1": device("Elsewhere", "AA:00", Connected=True, Adapter="/org/bluez/hci1")}
    assert cache(objects).state() == text.BluetoothState(powered=True)


def test_unnamed_beacons_are_left_out_of_the_flyout_but_a_connected_one_is_named_as_waybar_does() -> None:
    beacon: dict[str, dict[str, object]] = {bluez.DEVICE: {"RSSI": -40}}
    objects: bluez.Objects = ADAPTER | {"/d/1": device("AA-BB-CC", "AA:BB:CC", Connected=True), "/d/2": beacon}
    held = cache(objects)
    assert held.state() == text.BluetoothState(powered=True, device="AA-BB-CC")  # Waybar shows its alias
    assert [d.name for d in held.devices()] == ["AA-BB-CC"]  # the flyout lists named ones, as bt-menu did


@pytest.mark.parametrize(
    ("message", "hint"),
    [
        ("org.bluez.Error.Failed: br-connection-profile-unavailable", "No audio or input profile is available for it."),
        ("org.bluez.Error.AuthenticationFailed", "Pairing was refused. Put the device in pairing mode and try again."),
        ("something new", "something new"),
    ],
)
def test_errors_in_plain_words(message: str, hint: str) -> None:
    assert bluez.explain(message) == hint
