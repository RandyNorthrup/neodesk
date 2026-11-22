"""The flyout scenarios driven from outside, against the Python bar and the native bar alike.

bluetooth_behaviour.py, network_behaviour.py, clock_behaviour.py, battery_follow.py and flyouts_in_process.py
re-expressed without reaching into either implementation: the bar runs as its own process on the mocked services'
buses, its items are clicked, its flyouts are driven from the keyboard and read from the accessibility tree, and the
results are read back from the mocks (what was asked of BlueZ, NetworkManager, timedated, systemd, the notifications).

Inside a flyout the tests use the keyboard, as a person can: in Sway a click on a layer surface that has the keyboard on
demand takes the keyboard away and gives it straight back, which both bars read as the focus moving elsewhere (see
test_bar_outside_in.py).
"""

import os
import subprocess
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import dbus
import pytest
from dbusmock import DBusTestCase

from neodesk.bar import sources, text
from tests.ui.bar_drive import IMPLEMENTATIONS, Drive, pause, running_bar, say, wait
from tests.ui.test_bar import mocked_bluez, mocked_nm, mocked_timedate  # noqa: F401 - the fixtures, shared
from tests.ui.test_bar_outside_in import centre, flyout_box, flyout_nodes, marked, open_item, rows

pytestmark = pytest.mark.ui

MOCK = "org.freedesktop.DBus.Mock"
NM_BUS, NM_PATH = "org.freedesktop.NetworkManager", "/org/freedesktop/NetworkManager"
WIRELESS = "org.freedesktop.NetworkManager.Device.Wireless"
PSK = 0x100  # NM_802_11_AP_SEC_KEY_MGMT_PSK
KEEP_AWAKE_UNIT = "keep-awake.service"
UPOWER_BATTERY = "/org/freedesktop/UPower/devices/battery_BAT0"


def bus(address_variable: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.bus.BusConnection(os.environ[address_variable])


def notifications() -> list[str]:
    """The summaries of every notification sent so far (to the mocked notification service)."""
    daemon = dbus.Interface(
        bus("DBUS_SESSION_BUS_ADDRESS").get_object("org.freedesktop.Notifications", "/org/freedesktop/Notifications"),
        MOCK,
    )
    return [str(call[2][3]) for call in daemon.GetCalls() if call[1] == "Notify"]


def selected(drive: Drive) -> list[str]:
    return [str(n["name"]) for n in flyout_nodes(drive, "list item") if n["selected"]]


def choose(drive: Drive, words: str) -> None:
    """Type ``words`` into the open flyout's search and choose the first row that matches, as a person does."""
    drive.type_text(words)
    assert wait(lambda: any(words.lower() in name.lower() for name in selected(drive))), (words, rows(drive))
    drive.keys("Return")


def reopen(drive: Drive, item: str) -> None:
    """Open ``item``'s flyout from the bar (once the last one has closed)."""
    assert wait(lambda: flyout_box(drive) is None)
    open_item(drive, item)
    assert wait(lambda: flyout_box(drive) is not None and rows(drive) != [])


def named(drive: Drive, words: str) -> bool:
    return any(words in name for name in rows(drive))


def row_of(drive: Drive, name: str) -> str:
    """The open flyout's row that names ``name`` (all of its cells), or nothing."""
    return next((row for row in rows(drive) if name in row), "")


def children(pid: int) -> list[str]:
    """The programs ``pid`` has running now (its child processes' names)."""
    found = []
    for stat in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = stat.read_text(encoding="utf-8").rsplit(")", 1)[1].split()
        except OSError:
            continue
        if int(fields[1]) == pid:
            found.append((stat.parent / "comm").read_text(encoding="utf-8").strip())
    return found


# Bluetooth -----------------------------------------------------------------------------------------------------------


def bluez_mock() -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Interface(bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.bluez", "/"), "org.bluez.Mock")


def bluez_device(address: str) -> dict[str, Any] | None:
    path = "/org/bluez/hci0/dev_" + address.replace(":", "_")
    try:
        device = bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.bluez", path)
        return dict(dbus.Interface(device, "org.freedesktop.DBus.Properties").GetAll("org.bluez.Device1"))
    except dbus.exceptions.DBusException:
        return None


def adapter() -> dict[str, Any]:
    hci0 = bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.bluez", "/org/bluez/hci0")
    return dict(dbus.Interface(hci0, "org.freedesktop.DBus.Properties").GetAll("org.bluez.Adapter1"))


HEADPHONES, SPEAKER = "AA:BB:CC:DD:EE:01", "AA:BB:CC:DD:EE:02"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_bluetooth_flyout(implementation: str, tmp_path: Path, mocked_bluez: dict[str, str]) -> None:  # noqa: F811
    """bluetooth_behaviour.py from outside."""
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_bluez) as drive:
        assert wait(lambda: drive.item("BT On") is not None or drive.item("BT ") is not None)
        reopen(drive, "BT")
        listed = lambda: named(drive, "Randy's Headphones") and named(drive, "Desk Speaker")  # noqa: E731
        say(results, "paired and nearby devices are listed", wait(listed) and named(drive, "Turn Bluetooth off"))
        say(results, "it scans while open", wait(lambda: adapter()["Discovering"]))
        bluez_mock().AddDevice("hci0", "AA:BB:CC:DD:EE:03", "Keyboard K380")  # found by the scan
        say(results, "a device found while it is open appears", wait(lambda: named(drive, "Keyboard K380")))
        choose(drive, "Randy")
        say(
            results,
            "choosing a paired device connects it, and says so",
            wait(lambda: "Connected to Randy's Headphones" in notifications()),
        )
        say(results, "closing stops the scan", wait(lambda: not adapter()["Discovering"]))
        reopen(drive, "BT")
        # dbusmock tells of the connection but keeps its property as it was: the row says what the bar heard
        say(
            results,
            "the connected device says so",
            wait(lambda: row_of(drive, "Randy's Headphones").endswith(" Connected")),
        )
        choose(drive, "Desk")
        told = lambda: {"Paired with Desk Speaker", "Connected to Desk Speaker"} <= set(notifications())  # noqa: E731
        paired = lambda: (d := bluez_device(SPEAKER)) is not None and bool(d["Paired"])  # noqa: E731
        say(results, "choosing a nearby device pairs and connects it", wait(paired))
        say(results, "each step is told", wait(told))
        reopen(drive, "BT")
        choose(drive, "Forget")
        forget_list = lambda: (
            flyout_box(drive) is not None
            and len(rows(drive)) == 2
            and named(drive, "Desk Speaker")
            and named(drive, "Randy's Headphones")
        )  # noqa: E731
        say(results, "forget a device opens the list of paired devices", wait(forget_list))
        choose(drive, "Randy")
        say(results, "choosing one forgets it", wait(lambda: bluez_device(HEADPHONES) is None))
        reopen(drive, "BT")
        choose(drive, "Turn Bluetooth off")
        say(
            results,
            "turning Bluetooth off is done and told",
            wait(lambda: not adapter()["Powered"] and "Bluetooth off" in notifications()),
        )
        reopen(drive, "BT")
        off_menu = lambda: named(drive, "Bluetooth is off") and named(drive, "Turn Bluetooth on")  # noqa: E731
        say(results, "while off, nothing scans and the menu says so", wait(off_menu) and not adapter()["Discovering"])
        say(results, "the bluetooth item opens the built-in flyout", drive.started() == [])
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# Every item, in the bar's process ------------------------------------------------------------------------------------


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_flyouts_open_inside_the_bars_process(
    implementation: str, tmp_path: Path, mocked_nm: dict[str, str]
) -> None:  # noqa: F811
    """flyouts_in_process.py from outside: every item opens its flyout, and no program is started."""
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_nm) as drive:
        assert wait(lambda: drive.item("BT") is not None)
        items = [n["name"] for n in drive.find("button") if n["window"] == 0 and not str(n["name"]).isdigit()]
        opened = []
        for name in items:
            open_item(drive, str(name))
            opened.append(wait(lambda: flyout_box(drive) is not None))
            drive.keys("Escape")
            assert wait(lambda: flyout_box(drive) is None)
        say(results, "every item opens its built-in flyout", len(items) >= 4 and all(opened))  # noqa: PLR2004 - clock, BT, network, volume
        say(results, "and no program was started", drive.started() == [] and children(drive.process.pid) == [])
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# Power ---------------------------------------------------------------------------------------------------------------


@pytest.fixture
def mocked_power(monkeypatch: pytest.MonkeyPatch) -> Iterator[dict[str, str]]:
    """UPower with power profiles on a private system bus, systemd's user manager on a private session bus."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    env = {
        "DBUS_SYSTEM_BUS_ADDRESS": os.environ["DBUS_SYSTEM_BUS_ADDRESS"],
        "DBUS_SESSION_BUS_ADDRESS": os.environ["DBUS_SESSION_BUS_ADDRESS"],
    }
    servers = [
        DBusTestCase.spawn_server_template("upower", {"OnBattery": True}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("upower_power_profiles_daemon", {}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("systemd", {}, stdout=subprocess.DEVNULL, system_bus=False)[0],
    ]
    upower = dbus.Interface(
        bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.freedesktop.UPower", "/org/freedesktop/UPower"),
        "org.freedesktop.DBus.Mock",
    )
    upower.AddDischargingBattery("battery_BAT0", "Battery", 80.0, 3600)  # where the bar reads it
    systemd = dbus.Interface(
        bus("DBUS_SESSION_BUS_ADDRESS").get_object("org.freedesktop.systemd1", "/org/freedesktop/systemd1"), MOCK
    )
    systemd.AddMockUnit(KEEP_AWAKE_UNIT)
    try:
        yield env
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_open_power_flyout_follows_its_sources(
    implementation: str, tmp_path: Path, mocked_power: dict[str, str]
) -> None:
    """battery_follow.py from outside: the open power flyout follows the battery, the power mode and keep awake."""
    battery = text.battery(sources.battery())
    if not battery:
        pytest.skip("the battery item shows only on a machine with a battery, as Waybar's")
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_power) as drive:
        assert wait(lambda: drive.item(battery.split()[0]) is not None)
        reopen(drive, battery.split()[0])
        assert wait(lambda: marked(drive, "Balanced"))
        labels = lambda: " ".join(str(n["name"]) for n in flyout_nodes(drive, "label"))  # noqa: E731
        assert wait(lambda: "80%" in labels()), labels()
        profiles = dbus.Interface(
            bus("DBUS_SYSTEM_BUS_ADDRESS").get_object(
                "org.freedesktop.UPower.PowerProfiles", "/org/freedesktop/UPower/PowerProfiles"
            ),
            "org.freedesktop.DBus.Properties",
        )
        profiles.Set("org.freedesktop.UPower.PowerProfiles", "ActiveProfile", "performance")
        say(
            results,
            "the power mode follows while open",
            wait(lambda: marked(drive, "Performance") and not marked(drive, "Balanced")),
        )
        upower = dbus.Interface(
            bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.freedesktop.UPower", "/org/freedesktop/UPower"),
            "org.freedesktop.DBus.Mock",
        )
        upower.SetDeviceProperties(
            UPOWER_BATTERY,
            dbus.Dictionary({"Percentage": dbus.Double(42.0), "TimeToEmpty": dbus.Int64(1800)}, signature="sv"),
        )
        say(results, "and so does the battery", wait(lambda: "42%" in labels()))
        manager = dbus.Interface(
            bus("DBUS_SESSION_BUS_ADDRESS").get_object("org.freedesktop.systemd1", "/org/freedesktop/systemd1"),
            "org.freedesktop.systemd1.Manager",
        )
        manager.StartUnit(KEEP_AWAKE_UNIT, "replace")  # started elsewhere: a terminal, the old menu
        say(results, "and keep awake", wait(lambda: marked(drive, "Until I turn it off")))
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        profiles.Set("org.freedesktop.UPower.PowerProfiles", "ActiveProfile", "power-saver")
        pause(0.5)
        say(results, "closed, it lets go (and the bar carries on)", drive.alive() and flyout_box(drive) is None)
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


__all__ = ["centre", "uuid"]


# Network -------------------------------------------------------------------------------------------------------------

NETWORK_ROWS = [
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
NETWORK_ACTIONS_OFF = [
    "Open Wi-Fi login page (hotel, airport, café)",
    "Turn Wi-Fi on",
    "Saved connections…",
    "Network settings: edit, add or import VPN…",
    "Forget a saved connection…",
]
REFUSE = "raise dbus.exceptions.DBusException('refused', name='org.freedesktop.NetworkManager.PermissionDenied')"
PORTAL = 2
REFUSALS = (
    "Problem activating Home VPN: ",
    "Problem deactivating HomeNet: ",
    "Connection to Office failed: ",
    "Problem deleting Cafe Free: ",
    "WiFi scan failed: ",
)
RESCAN_S = 15  # the flyout waits wifi-menu's 5 s before it shows the networks again


def nm_object(path: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return bus("DBUS_SYSTEM_BUS_ADDRESS").get_object(NM_BUS, path)


def nm_mock(path: str = NM_PATH) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Interface(nm_object(path), MOCK)


def nm_property(path: str, interface: str, name: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Interface(nm_object(path), "org.freedesktop.DBus.Properties").Get(interface, name)


def saved() -> dict[str, str]:
    """NetworkManager's saved profiles: their names and paths."""
    paths = dbus.Interface(nm_object(NM_PATH + "/Settings"), NM_BUS + ".Settings").ListConnections()
    found = {}
    for path in paths:
        settings = dbus.Interface(nm_object(path), NM_BUS + ".Settings.Connection").GetSettings()
        found[str(settings["connection"]["id"])] = str(path)
    return found


def active() -> list[str]:
    connections = nm_property(NM_PATH, NM_BUS, "ActiveConnections")
    return [str(nm_property(path, NM_BUS + ".Connection.Active", "Id")) for path in connections]


def add_profile(name: str, kind: str, extra: dict[str, Any]) -> None:
    """A saved profile as NetworkManager stores one (the mock's own Wi-Fi profiles are bound to an AP's address)."""
    settings = {"connection": {"id": name, "type": kind, "uuid": str(uuid.uuid4())}} | extra
    settings_api = dbus.Interface(nm_object(NM_PATH + "/Settings"), NM_BUS + ".Settings")
    settings_api.AddConnection(dbus.Dictionary(settings, signature="sa{sv}"))


def network_setup() -> str:
    """network_behaviour.py's devices, networks and profiles; the Wi-Fi device's path."""
    wifi = str(nm_mock().AddWiFiDevice("wlan0", "wlan0", 100))
    # NetworkManager names the access point a Wi-Fi device is using; the mock's device lacks the property
    nm_mock(wifi).AddProperty(WIRELESS, "ActiveAccessPoint", dbus.ObjectPath("/"))
    nm_mock().AddAccessPoint(wifi, "home", "HomeNet", "00:11:22:33:44:55", 2, 5180, 54000, 80, PSK)
    nm_mock().AddAccessPoint(wifi, "home_far", "HomeNet", "00:11:22:33:44:56", 2, 2437, 54000, 90, PSK)
    nm_mock().AddAccessPoint(wifi, "cafe", "Cafe Free", "00:11:22:33:44:57", 2, 2412, 54000, 60, 0)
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
    return wifi


def refuse_everything(wifi: str) -> None:
    """From here NetworkManager refuses whatever it is asked to do."""
    for target, interface, method, args, reply in (
        (NM_PATH, NM_BUS, "ActivateConnection", "ooo", "o"),
        (NM_PATH, NM_BUS, "DeactivateConnection", "o", ""),
        (NM_PATH, NM_BUS, "AddAndActivateConnection", "a{sa{sv}}oo", "oo"),
        (wifi, WIRELESS, "RequestScan", "a{sv}", ""),
        (saved()["Cafe Free"], NM_BUS + ".Settings.Connection", "Delete", "", ""),
    ):
        nm_mock(target).AddMethod(interface, method, args, reply, REFUSE)


def in_order(drive: Drive, names: list[str]) -> bool:
    """Whether the open flyout's rows are ``names``, one each, in order (each row starts with its name)."""
    shown = rows(drive)
    return len(shown) == len(names) and all(row.startswith(name) for name, row in zip(names, shown, strict=True))


def ends_with(drive: Drive, names: list[str]) -> bool:
    shown = rows(drive)
    tail = shown[-len(names) :]
    return len(shown) >= len(names) and all(row.startswith(n) for n, row in zip(names, tail, strict=True))


def network_item(drive: Drive) -> str:
    """The network item's text (the item after Bluetooth's)."""
    items = [str(n["name"]) for n in drive.find("button") if n["window"] == 0]
    return next(items[i + 1] for i, name in enumerate(items) if name.startswith("BT "))


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_network_flyout(implementation: str, tmp_path: Path, mocked_nm: dict[str, str]) -> None:  # noqa: F811, PLR0915 - one scenario, as network_behaviour.py
    """network_behaviour.py from outside."""
    wifi = network_setup()
    results: list[str] = []
    fakes = ("kitty", "gio", "nm-connection-editor")  # started through systemd-run, recorded, and doing nothing
    with running_bar(implementation, tmp_path, env=mocked_nm, fakes=fakes) as drive:
        assert wait(lambda: drive.item("BT ") is not None)
        item = network_item(drive)
        reopen(drive, item)
        listed = lambda: in_order(drive, NETWORK_ROWS)  # noqa: E731
        say(results, "one row per network, strongest first, then VPN, wired and the actions", wait(listed))
        detail = row_of(drive, "HomeNet").endswith("WPA1 WPA2 2.4 GHz 90%")
        say(results, "a network shows its security, band and signal", detail)
        say(results, "a VPN shows its protocol", "OpenVPN" in row_of(drive, "Home VPN"))
        nm_mock().AddAccessPoint(wifi, "office", "Office", "00:11:22:33:44:58", 2, 5500, 54000, 70, PSK)
        found = lambda: any(r.startswith("Office ") and "LAN" not in r for r in rows(drive))  # noqa: E731
        say(results, "a network found while it is open appears", wait(found))
        choose(drive, "Home VPN")
        vpn_on = lambda: "Home VPN" in active() and "Connecting to Home VPN" in notifications()  # noqa: E731
        say(results, "choosing a VPN connects it", wait(vpn_on))
        reopen(drive, item)
        say(results, "a connected VPN is marked", wait(lambda: marked(drive, "Home VPN")))
        choose(drive, "Home VPN")
        vpn_off = lambda: "Home VPN" not in active() and "Deactivated Home VPN" in notifications()  # noqa: E731
        say(results, "choosing it again disconnects it", wait(vpn_off))
        reopen(drive, item)
        choose(drive, "HomeNet")
        joined = lambda: active() == ["HomeNet"] and "Connecting to HomeNet" in notifications()  # noqa: E731
        say(results, "choosing a saved network uses its profile", wait(joined))
        # what NetworkManager does once the device uses the access point (the mock activates without it)
        far = dbus.ObjectPath(NM_PATH + "/AccessPoint/home_far")
        nm_mock().SetProperty(wifi, WIRELESS, "ActiveAccessPoint", far)
        reopen(drive, item)
        in_use = lambda: marked(drive, "HomeNet") and rows(drive)[0].startswith("HomeNet")  # noqa: E731
        say(results, "the network in use comes first and is marked", wait(in_use))
        choose(drive, "Cafe")
        added = lambda: "Cafe Free" in saved() and "Connecting to Cafe Free" in notifications()  # noqa: E731
        say(results, "choosing a new network adds a profile for it and connects", wait(added))
        reopen(drive, item)
        choose(drive, "Saved connections")
        only_wifi = lambda: named(drive, "HomeNet") and not named(drive, "Home VPN") and not named(drive, "Office LAN")  # noqa: E731
        say(results, "saved connections lists the profiles without a heading of their own", wait(only_wifi))
        drive.keys("Escape")
        reopen(drive, item)
        choose(drive, "Forget a saved")
        every = lambda: all(named(drive, n) for n in ("HomeNet", "Home VPN", "Office LAN"))  # noqa: E731
        say(results, "forget lists every saved connection", wait(every))
        choose(drive, "Office LAN")
        say(results, "and asks first", wait(lambda: rows(drive) == ["No", "Yes"]))
        choose(drive, "Yes")
        deleted = lambda: "Office LAN" not in saved() and "Deleted Office LAN" in notifications()  # noqa: E731
        say(results, "yes deletes it and says so", wait(deleted))
        reopen(drive, item)
        choose(drive, "Show current")
        reopen(drive, item)
        choose(drive, "Network settings")
        opened = ["kitty --hold nmcli device wifi show-password", "nm-connection-editor"]
        say(results, "the password and the settings open as before", wait(lambda: drive.started() == opened))
        reopen(drive, item)
        choose(drive, "Rescan")
        told = lambda: {"WiFi scan running...", "WiFi scan complete"} <= set(notifications())  # noqa: E731
        say(results, "rescan says so and shows the networks again", wait(told, RESCAN_S) and wait(lambda: rows(drive)))
        drive.keys("Escape")
        nm_mock().SetConnectivity(dbus.UInt32(PORTAL))
        pause(0.5)
        reopen(drive, item)
        portal_first = lambda: ends_with(drive, NETWORK_ROWS[5:6] + NETWORK_ROWS[4:5] + NETWORK_ROWS[6:])  # noqa: E731
        say(results, "behind a login page, the login page comes first", wait(portal_first))
        choose(drive, "Open Wi-Fi login")
        page = ["gio open http://neverssl.com/"]
        say(results, "and opens it", wait(lambda: drive.started()[-1:] == page))
        refuse_everything(wifi)
        for row in ("Home VPN", "HomeNet", "Office "):  # connect, disconnect, join a new network
            reopen(drive, item)
            choose(drive, row)
        reopen(drive, item)
        choose(drive, "Forget a saved")
        assert wait(lambda: named(drive, "Cafe Free"))
        choose(drive, "Cafe Free")
        assert wait(lambda: rows(drive) == ["No", "Yes"])
        choose(drive, "Yes")
        reopen(drive, item)
        choose(drive, "Rescan")
        refused = lambda: all(any(t.startswith(e) for t in notifications()) for e in REFUSALS)  # noqa: E731
        say(results, "each refusal is told", wait(refused, RESCAN_S))
        say(results, "and rescan still shows the networks again", wait(lambda: named(drive, "Cafe Free"), RESCAN_S))
        drive.keys("Escape")
        reopen(drive, item)
        choose(drive, "Turn Wi-Fi off")
        off = lambda: not nm_property(NM_PATH, NM_BUS, "WirelessEnabled") and "WiFi disabled" in notifications()  # noqa: E731
        say(results, "turning Wi-Fi off is done and told", wait(off))
        reopen(drive, item)
        offers_on = wait(lambda: ends_with(drive, NETWORK_ACTIONS_OFF)) and not named(drive, "Rescan")
        say(results, "while off, it offers Wi-Fi on and no rescan or password", offers_on)
        button = drive.item(network_item(drive))
        assert button is not None
        drive.click(*centre(button))
        say(results, "a second click on the item closes it", wait(lambda: flyout_box(drive) is None))
        drive.click(*centre(button))
        assert wait(lambda: named(drive, "Turn Wi-Fi on"))
        clock = [n for n in drive.find("button") if n["window"] == 0][2]  # after the two workspaces
        drive.click(*centre(clock))
        swapped = lambda: flyout_box(drive) is not None and not named(drive, "Turn Wi-Fi on")  # noqa: E731
        say(results, "a click on another item swaps the flyouts", wait(swapped))
        drive.click(*centre(clock))
        say(results, "and a second click closes that one", wait(lambda: flyout_box(drive) is None))
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)
