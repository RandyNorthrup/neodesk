"""The bar's BlueZ cache: what it reads from the objects it holds."""

import pytest

from neodesk.bar import bluez, text


def cache(objects: bluez.Objects) -> bluez.BlueZ:
    held = bluez.BlueZ(None)
    held.objects = objects
    return held


ADAPTER: bluez.Objects = {"/org/bluez/hci0": {bluez.ADAPTER: {"Powered": True}}}


def device(name: str, address: str, **props: object) -> dict[str, dict[str, object]]:
    return {bluez.DEVICE: {"Name": name, "Alias": name, "Address": address, **props}}


def test_no_adapter_no_state() -> None:
    assert cache({}).state() is None
    assert cache({}).adapter() == (None, {})


def test_powered_with_nothing_connected() -> None:
    assert cache(ADAPTER).state() == text.BluetoothState(powered=True)


def test_the_bar_names_the_first_connected_device_paired_first_then_by_name() -> None:
    objects: bluez.Objects = ADAPTER | {
        "/d/1": device("Zed", "AA:00", Paired=True, Connected=True),
        "/d/2": device("alpha", "AA:01", Paired=True, Connected=True) | {bluez.BATTERY: {"Percentage": 70}},
        "/d/3": device("Aardvark", "AA:02", Paired=False, Connected=True),
    }
    assert cache(objects).state() == text.BluetoothState(powered=True, device="alpha", battery=70)


def test_unnamed_beacons_are_left_out() -> None:
    beacon: dict[str, dict[str, object]] = {bluez.DEVICE: {"RSSI": -40}}
    objects: bluez.Objects = ADAPTER | {"/d/1": device("AA-BB-CC", "AA:BB:CC", Connected=True), "/d/2": beacon}
    held = cache(objects)
    assert held.state() == text.BluetoothState(powered=True)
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
