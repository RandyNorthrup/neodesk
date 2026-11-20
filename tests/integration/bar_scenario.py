"""The bar's network and Bluetooth items against mocked NetworkManager and BlueZ; prints one result per line."""

import sys
from typing import Any

import dbus
from gi.repository import Gio

from neodesk.bar import bluez, sources, text
from neodesk.settings.backends.network import NM
from tests.integration.nm_mock import mock_object, report, spin

MANAGER = "/org/freedesktop/NetworkManager"
MANAGER_IFACE = "org.freedesktop.NetworkManager"
WIRELESS_IFACE = "org.freedesktop.NetworkManager.Device.Wireless"
ACTIVATED = 2
PHONE = "AA:BB:CC:DD:EE:01"


def generic_of(service: str, path: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
    """The mock's own interface on a mocked object, to set properties the templates leave out."""
    return dbus.Interface(dbus.SystemBus().get_object(service, path), "org.freedesktop.DBus.Mock")


def network() -> None:
    mock = mock_object(MANAGER)
    wifi = mock.AddWiFiDevice("wlan0", "wlan0", 100)
    point = mock.AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 2437, 54000, 80, 0)
    connection = mock.AddWiFiConnection(wifi, "home_conn", "HomeNet", "")
    # The template leaves out the properties the bar reads (as Waybar's network module did).
    generic_of(MANAGER_IFACE, wifi).AddProperty(WIRELESS_IFACE, "ActiveAccessPoint", dbus.ObjectPath("/"))
    generic_of(MANAGER_IFACE, MANAGER).AddProperty(MANAGER_IFACE, "PrimaryConnection", dbus.ObjectPath("/"))
    client = NM.Client.new(None)
    report("offline with no primary connection", sources.network_state(client) == text.NetworkState(text.Link.OFFLINE))
    changes: list[int] = []
    sources.watch_network(client, lambda: changes.append(1))
    active = mock.AddActiveConnection([wifi], connection, point, "home", ACTIVATED)
    # NetworkManager sets the device's access point when it connects; the template does not.
    mock.SetProperty(wifi, WIRELESS_IFACE, "ActiveAccessPoint", dbus.ObjectPath(point))
    mock.SetProperty(MANAGER, MANAGER_IFACE, "PrimaryConnection", dbus.ObjectPath(active))
    report("a new primary connection is heard", spin(lambda: changes))
    online = text.NetworkState(text.Link.WIFI, "HomeNet")
    report("Wi-Fi shows its network name", spin(lambda: sources.network_state(client) == online))
    report("no NetworkManager reads as offline", sources.network_state(None).link is text.Link.OFFLINE)
    sources.watch_network(None, lambda: None)


def bluetooth() -> None:
    mock = dbus.Interface(dbus.SystemBus().get_object("org.bluez", "/"), "org.bluez.Mock")
    cache = bluez.BlueZ(Gio.bus_get_sync(Gio.BusType.SYSTEM))
    spin(lambda: False, 0.3)
    report("no adapter: no Bluetooth state", cache.state() is None)
    report("no BlueZ: no Bluetooth state", bluez.BlueZ(None).state() is None)
    changes: list[int] = []
    cache.listeners.append(lambda: changes.append(1))
    mock.AddAdapter("hci0", "laptop")
    phone = mock.AddDevice("hci0", PHONE, "Phone")
    report(
        "an adapter appearing is heard: on, nothing connected",
        spin(lambda: cache.state() == text.BluetoothState(powered=True)),
    )
    report("the device appeared in the cache", spin(lambda: [d.name for d in cache.devices()] == ["Phone"]))
    heard = len(changes)
    # The template's Connect announces the change without storing it; BlueZ stores it.
    generic_of("org.bluez", phone).UpdateProperties("org.bluez.Device1", {"Connected": dbus.Boolean(True)})
    report("a device connecting is heard", spin(lambda: len(changes) > heard))
    report(
        "the connected device is named",
        spin(lambda: cache.state() == text.BluetoothState(powered=True, device="Phone")),
    )


def battery() -> None:
    changes: list[int] = []
    sources.watch_battery(lambda: changes.append(1), Gio.bus_get_sync(Gio.BusType.SYSTEM))
    report("the battery listens for UPower without failing when UPower is missing", not changes)


def main() -> int:
    network()
    bluetooth()
    battery()
    return 0


sys.exit(main())
