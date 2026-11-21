"""Drives the Wi-Fi and VPN flyout against a mocked NetworkManager inside a real compositor; one result per line."""

import os
import sys
import uuid
from pathlib import Path
from typing import Any

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

import dbus  # noqa: E402
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, window  # noqa: E402
from neodesk.bar.flyouts import frame, network  # noqa: E402
from neodesk.bar.notify import Notifier  # noqa: E402
from neodesk.settings.backends.network import NM  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

REFUSE = "raise dbus.exceptions.DBusException('refused', name='org.freedesktop.NetworkManager.PermissionDenied')"
FIRST_ROWS = [
    "HomeNet",
    "Cafe Free",
    "Home VPN",
    "Office LAN",
    "Rescan Wi-Fi networks",
    "Open Wi-Fi login page (hotel, airport, café)",
    "Show current Wi-Fi password",
    "Saved connections…",
    "Network settings: edit, add or import VPN…",
    "Forget a saved connection…",
    "Turn Wi-Fi off",
]
ACTIONS_WIFI_OFF = [
    "Open Wi-Fi login page (hotel, airport, café)",
    "Turn Wi-Fi on",
    "Saved connections…",
    "Network settings: edit, add or import VPN…",
    "Forget a saved connection…",
]
NM_BUS, NM_PATH = "org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager"
DEVICE = "org.freedesktop.NetworkManager.Device"
WIRELESS = DEVICE + ".Wireless"
HOME_FAR = NM_PATH + "/AccessPoint/home_far"  # HomeNet's strongest access point
PSK = 0x100  # NM_802_11_AP_SEC_KEY_MGMT_PSK
PORTAL = 2


def say(label: str, ok: object) -> None:
    print(f"{label}: {bool(ok)}", flush=True)


def system() -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"])


def nm_mock() -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Interface(system().get_object(NM_BUS, NM_PATH), "org.freedesktop.DBus.Mock")


def notifications() -> list[str]:
    session = dbus.bus.BusConnection(os.environ["DBUS_SESSION_BUS_ADDRESS"])
    daemon = dbus.Interface(
        session.get_object("org.freedesktop.Notifications", "/org/freedesktop/Notifications"),
        "org.freedesktop.DBus.Mock",
    )
    return [str(call[2][3]) for call in daemon.GetCalls() if call[1] == "Notify"]


def add_profile(name: str, kind: str, extra: dict[str, Any]) -> None:
    """A saved profile as NetworkManager stores one (the mock's own Wi-Fi profiles are bound to an AP's address)."""
    settings = {"connection": {"id": name, "type": kind, "uuid": str(uuid.uuid4())}} | extra
    settings_api = system().get_object(NM_BUS, NM_PATH + "/Settings")
    dbus.Interface(settings_api, NM_BUS + ".Settings").AddConnection(dbus.Dictionary(settings, signature="sa{sv}"))


def setup() -> str:
    mock = nm_mock()
    wifi = str(mock.AddWiFiDevice("wlan0", "wlan0", 100))
    # NetworkManager names the access point a Wi-Fi device is using; the mock's device lacks the property
    dbus.Interface(system().get_object(NM_BUS, wifi), "org.freedesktop.DBus.Mock").AddProperty(
        WIRELESS, "ActiveAccessPoint", dbus.ObjectPath("/")
    )
    mock.AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 5180, 54000, 80, PSK)
    mock.AddAccessPoint(wifi, "home_far", "HomeNet", "00:11:22:33:44:56", 2, 2437, 54000, 90, PSK)
    mock.AddAccessPoint(wifi, "cafe", "Cafe Free", "00:11:22:33:44:57", 2, 2412, 54000, 60, 0)
    wireless = {
        "802-11-wireless": {"ssid": dbus.ByteArray(b"HomeNet"), "mode": "infrastructure"},
        "802-11-wireless-security": {"key-mgmt": "wpa-psk"},
    }
    add_profile("HomeNet", "802-11-wireless", wireless)
    vpn = {
        "vpn": {
            "service-type": "org.freedesktop.NetworkManager.openvpn",
            "data": dbus.Dictionary({"remote": "vpn.example"}, signature="ss"),
        }
    }
    add_profile("Home VPN", "vpn", vpn)
    add_profile("Office LAN", "802-3-ethernet", {"802-3-ethernet": {}})
    add_profile(
        "Apple T2 Bridge",
        "802-3-ethernet",
        {
            "802-3-ethernet": {},
            "connection": {
                "id": "Apple T2 Bridge",
                "type": "802-3-ethernet",
                "uuid": str(uuid.uuid4()),
                "interface-name": "t2br0",
            },
        },
    )
    return wifi


def rows(menu: frame.Menu) -> list[frame.MenuRow]:
    found, index = [], 0
    while (row := menu.listbox.get_row_at_index(index)) is not None:
        if isinstance(row, frame.MenuRow):
            found.append(row)
        index += 1
    return found


def labels(menu: frame.Menu) -> list[str]:
    return [row.item.cells.get("name", row.item.cells.get("label", "")) for row in rows(menu)]


def active_rows(menu: frame.Menu) -> list[str]:
    return [row.item.cells.get("name", "") for row in rows(menu) if row.item.active]


def actions(menu: frame.Menu) -> list[str]:
    """The ACTIONS rows (everything after the last profile, "Home VPN" once the wired one is forgotten)."""
    shown = labels(menu)
    return shown[shown.index("Home VPN") + 1 :]


def choose(menu: frame.Menu, name: str) -> None:
    row = next(r for r in rows(menu) if r.item.cells.get("name", r.item.cells.get("label")) == name)
    menu.listbox.emit("row-activated", row)


class Scenario:
    """The steps, one after another on the main loop."""

    def __init__(self, display: Gdk.Display, loop: GLib.MainLoop, wifi: str) -> None:
        self.display, self.loop, self.wifi = display, loop, wifi
        self.client = NM.Client.new(None)
        self.notify = Notifier(Gio.bus_get_sync(Gio.BusType.SESSION), "networkmanager-dmenu")
        monitor = display.get_monitors().get_item(0)
        assert isinstance(monitor, Gdk.Monitor)
        self.anchor = frame.Anchor(monitor, 900, 60, 1280)
        self.opened_pages: list[str] = []
        self.started: list[list[str]] = []
        self.installed = {network.EDITOR}  # what the settings row may open: decided here, not by this computer
        self.desktop = network.Desktop(
            self.opened_pages.append, self.started.append, ({"t2br0"}, set()), installed=self.installed.__contains__
        )
        self.flyout: network.NetworkFlyout | None = None

    @property
    def menu(self) -> frame.Menu:
        assert self.flyout is not None
        return self.flyout.menu

    @property
    def follow_up(self) -> frame.Menu:
        assert self.flyout is not None
        assert self.flyout.follow_up is not None
        return self.flyout.follow_up

    def reopen(self) -> None:
        self.flyout = network.NetworkFlyout(self.client, self.anchor, self.notify, self.desktop)
        self.flyout.open()

    def active(self) -> list[str]:
        return [a.get_id() for a in self.client.get_active_connections()]

    def saved_names(self) -> list[str]:
        return [c.get_id() for c in self.client.get_connections()]

    def start(self) -> bool:
        if len(self.client.get_connections()) < 4 or not self.client.get_devices():
            return True
        self.reopen()
        when(lambda: len(labels(self.menu)) == len(FIRST_ROWS), self.opened)
        return False

    def opened(self) -> None:
        say(
            "one row per network, strongest first, then VPN, wired and the actions in wifi-menu's order",
            labels(self.menu) == FIRST_ROWS,
        )
        cells = rows(self.menu)[0].item.cells
        say(
            "a network shows its security, band and signal",
            (cells["detail"], cells["band"], cells["signal"]) == ("WPA1 WPA2", "2.4 GHz", "90%"),
        )
        say("a VPN shows its protocol", rows(self.menu)[2].item.cells["detail"] == "OpenVPN")
        nm_mock().AddAccessPoint(self.wifi, "office", "Office", "00:11:22:33:44:58", 2, 5500, 54000, 70, PSK)
        when(lambda: "Office" in labels(self.menu), self.found)

    def found(self) -> None:
        say("a network found while it is open appears", "Office" in labels(self.menu))
        choose(self.menu, "Home VPN")
        when(lambda: "Connecting to Home VPN" in notifications() and "Home VPN" in self.active(), self.vpn_on)

    def vpn_on(self) -> None:
        say("choosing a VPN connects it", "Home VPN" in self.active() and "Connecting to Home VPN" in notifications())
        self.reopen()
        when(lambda: active_rows(self.menu) == ["Home VPN"], self.vpn_shown)

    def vpn_shown(self) -> None:
        say("a connected VPN is marked", active_rows(self.menu) == ["Home VPN"])
        choose(self.menu, "Home VPN")
        when(lambda: "Deactivated Home VPN" in notifications() and "Home VPN" not in self.active(), self.vpn_off)

    def vpn_off(self) -> None:
        say(
            "choosing it again disconnects it",
            "Home VPN" not in self.active() and "Deactivated Home VPN" in notifications(),
        )
        self.reopen()
        choose(self.menu, "HomeNet")
        when(lambda: "Connecting to HomeNet" in notifications() and self.active() == ["HomeNet"], self.joined_saved)

    def joined_saved(self) -> None:
        say(
            "choosing a saved network uses its profile",
            self.active() == ["HomeNet"] and "Connecting to HomeNet" in notifications(),
        )
        # what NetworkManager does once the device uses the access point (the mock activates without it)
        nm_mock().SetProperty(self.wifi, WIRELESS, "ActiveAccessPoint", dbus.ObjectPath(HOME_FAR))
        adapter = network.wifi_adapter(self.client)
        assert adapter is not None
        when(lambda: adapter.get_active_access_point() is not None, self.in_use)

    def in_use(self) -> None:
        self.reopen()
        say(
            "the network in use comes first and is marked",
            active_rows(self.menu) == ["HomeNet"] and labels(self.menu)[0] == "HomeNet",
        )
        choose(self.menu, "Cafe Free")
        when(lambda: "Connecting to Cafe Free" in notifications(), self.joined_new)

    def joined_new(self) -> None:
        say(
            "choosing a new network adds a profile for it and connects",
            "Cafe Free" in self.saved_names() and "Connecting to Cafe Free" in notifications(),
        )
        self.reopen()
        choose(self.menu, "Saved connections…")
        names = labels(self.follow_up)
        say(
            "saved connections lists the profiles without a heading of their own",
            "HomeNet" in names and "Home VPN" not in names and "Office LAN" not in names,
        )
        self.follow_up.close()
        self.reopen()
        choose(self.menu, "Forget a saved connection…")
        listed = set(labels(self.follow_up))
        say(
            "forget lists every saved connection but the machine's internal links",
            {"HomeNet", "Home VPN", "Office LAN"} <= listed and "Apple T2 Bridge" not in listed,
        )
        choose(self.follow_up, "Office LAN")
        say("and asks first", labels(self.follow_up) == ["No", "Yes"])
        choose(self.follow_up, "Yes")
        when(lambda: "Deleted Office LAN" in notifications(), self.forgotten)

    def forgotten(self) -> None:
        say(
            "yes deletes it and says so",
            "Office LAN" not in self.saved_names() and "Deleted Office LAN" in notifications(),
        )
        self.reopen()
        choose(self.menu, "Show current Wi-Fi password")
        for installed in ({network.EDITOR}, {"nmtui"}, set()):
            self.installed.clear()
            self.installed.update(installed)
            self.reopen()
            choose(self.menu, "Network settings: edit, add or import VPN…")
        when(lambda: "No network connection editor installed" in notifications(), self.edited)

    def edited(self) -> None:
        say(
            "the password and the settings open as before",
            self.started
            == [
                ["kitty", "--hold", "nmcli", "device", "wifi", "show-password"],
                [network.EDITOR],
                [network.TERMINAL, "-e", "nmtui"],
            ]
            and "No network connection editor installed" in notifications(),  # neither installed: it says so
        )
        network.RESCAN_DELAY_S = 1
        self.reopen()
        choose(self.menu, "Rescan Wi-Fi networks")
        when(lambda: "WiFi scan complete" in notifications(), self.rescanned)

    def rescanned(self) -> None:
        told = notifications()
        say(
            "rescan says so and shows the networks again",
            "WiFi scan running..." in told and "WiFi scan complete" in told and self.follow_up.is_open,
        )
        self.follow_up.close()
        nm_mock().SetConnectivity(dbus.UInt32(PORTAL))
        when(lambda: self.client.get_connectivity() == NM.ConnectivityState.PORTAL, self.portal)

    def portal(self) -> None:
        self.reopen()
        say(
            "behind a login page, the login page comes first",
            actions(self.menu)[0] == "Open Wi-Fi login page (hotel, airport, café)",
        )
        choose(self.menu, "Open Wi-Fi login page (hotel, airport, café)")
        say("and opens it", self.opened_pages == ["http://neverssl.com/"])
        self.refuse()
        for row in ("Home VPN", "HomeNet", "Office"):  # connect, disconnect, join a new network
            self.reopen()
            choose(self.menu, row)
        self.reopen()
        choose(self.menu, "Forget a saved connection…")
        choose(self.follow_up, "Cafe Free")
        choose(self.follow_up, "Yes")
        self.reopen()
        choose(self.menu, "Rescan Wi-Fi networks")
        when(lambda: notifications().count("WiFi scan complete") == 2, self.refused)

    def refuse(self) -> None:
        """From here NetworkManager refuses whatever it is asked to do."""
        for target, interface, method, args, reply in (
            (NM_PATH, NM_BUS, "ActivateConnection", "ooo", "o"),
            (NM_PATH, NM_BUS, "DeactivateConnection", "o", ""),
            (NM_PATH, NM_BUS, "AddAndActivateConnection", "a{sa{sv}}oo", "oo"),
            (self.wifi, WIRELESS, "RequestScan", "a{sv}", ""),
            (self.connection_path("Cafe Free"), NM_BUS + ".Settings.Connection", "Delete", "", ""),
        ):
            mock = dbus.Interface(system().get_object(NM_BUS, target), "org.freedesktop.DBus.Mock")
            mock.AddMethod(interface, method, args, reply, REFUSE)

    def connection_path(self, name: str) -> str:
        return str(next(c for c in self.client.get_connections() if c.get_id() == name).get_path())

    def refused(self) -> None:
        told = notifications()
        expected = (
            "Problem activating Home VPN: ",
            "Problem deactivating HomeNet: ",
            "Connection to Office failed: ",
            "Problem deleting Cafe Free: ",
            "WiFi scan failed: ",
        )
        say("each refusal is told", all(any(t.startswith(e) for t in told) for e in expected))
        say("and rescan still shows the networks again", self.follow_up.is_open)
        self.follow_up.close()
        self.reopen()
        choose(self.menu, "Turn Wi-Fi off")
        when(lambda: not self.client.wireless_get_enabled() and "WiFi disabled" in notifications(), self.wifi_off)

    def wifi_off(self) -> None:
        say(
            "turning Wi-Fi off is done and told",
            not self.client.wireless_get_enabled() and "WiFi disabled" in notifications(),
        )
        self.reopen()
        say("while off, it offers Wi-Fi on and no rescan or password", actions(self.menu) == ACTIONS_WIFI_OFF)
        self.menu.close()
        self.bar_item()

    def bar_item(self) -> None:
        manager = bars.Bars(config.BarConfig(), self.display, bars.Feeds(None, self.client, None, None), Path.home())
        manager.show()
        bar = next(iter(manager.bars.values()))
        bar._clicked("network", bar.items["network"], window.LEFT_BUTTON)
        say(
            "the network item opens the built-in flyout",
            isinstance(manager.flyout, network.NetworkFlyout) and manager.flyout.menu.is_open,
        )
        first = manager.flyout
        bar._clicked("network", bar.items["network"], window.LEFT_BUTTON)
        say("a second click on the item closes it", first is not None and manager.open_item() is None)
        bar._clicked("network", bar.items["network"], window.LEFT_BUTTON)
        network_flyout = manager.flyout
        bar._clicked("battery", bar.items["battery"], window.LEFT_BUTTON)
        say(
            "a click on another item swaps the flyouts",
            isinstance(network_flyout, network.NetworkFlyout)
            and not network_flyout.menu.is_open
            and manager.open_item() == "battery",
        )
        bar._clicked("battery", bar.items["battery"], window.LEFT_BUTTON)
        say("and a second click closes that one", manager.open_item() is None)
        self.loop.quit()


def main() -> int:
    wifi = setup()
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    loop = GLib.MainLoop()
    scenario = Scenario(display, loop, wifi)
    GLib.timeout_add(100, scenario.start)
    GLib.timeout_add_seconds(55, loop.quit)
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
