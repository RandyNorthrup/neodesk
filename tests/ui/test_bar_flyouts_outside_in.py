"""The flyout scenarios driven from outside, against the Python bar and the native bar alike.

bluetooth_behaviour.py, network_behaviour.py, clock_behaviour.py, battery_follow.py and flyouts_in_process.py
re-expressed without reaching into either implementation: the bar runs as its own process on the mocked services'
buses, its items are clicked, its flyouts are driven from the keyboard and read from the accessibility tree, and the
results are read back from the mocks (what was asked of BlueZ, NetworkManager, timedated, systemd, the notifications).

Rows are chosen as a person chooses them: by typing to search and Enter, or with the pointer.
"""

import datetime as dt
import os
import subprocess
import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from zoneinfo import ZoneInfo

import dbus
import pytest
from dbusmock import DBusTestCase

from tests.ui.bar_drive import IMPLEMENTATIONS, Drive, battery_text, macbook, pause, running_bar, say, spoken, wait
from tests.ui.test_bar import mocked_bluez, mocked_nm, mocked_timedate  # noqa: F401 - the fixtures, shared
from tests.ui.test_bar_outside_in import (
    blue_pixels,
    centre,
    click_in_flyout,
    flyout_box,
    flyout_nodes,
    marked,
    open_item,
    rows,
)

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


def click_row(drive: Drive, words: str) -> None:
    """Click the open flyout's first row that names ``words``, with the pointer."""
    row = next(n for n in flyout_nodes(drive, "list item") if words in str(n["name"]))
    click_in_flyout(drive, row)


def reopen(drive: Drive, item: str) -> None:
    """Open ``item``'s flyout from the bar (once the last one has closed)."""
    assert wait(lambda: flyout_box(drive) is None)
    open_item(drive, item)
    assert wait(lambda: flyout_box(drive) is not None and rows(drive) != [])


def named(drive: Drive, words: str) -> bool:
    return any(words in name for name in rows(drive))


def flyout_text(drive: Drive) -> str:
    """Every label of the open flyout, in order, as one text."""
    return " ".join(str(n["name"]) for n in flyout_nodes(drive, "label"))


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
        say(
            results,
            "the header has a Bluetooth toggle and Settings gear",
            bool(flyout_nodes(drive, "switch"))
            and any(n["name"] == "Open Bluetooth settings" for n in flyout_nodes(drive, "button")),
        )
        say(results, "it scans while open", wait(lambda: adapter()["Discovering"]))
        bluez_mock().AddDevice("hci0", "AA:BB:CC:DD:EE:03", "Keyboard K380")  # found by the scan
        say(results, "a device found while it is open appears", wait(lambda: named(drive, "Keyboard K380")))
        click_row(drive, "Randy")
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
        forget_list = lambda: (  # noqa: E731
            flyout_box(drive) is not None
            and len(rows(drive)) == 2
            and named(drive, "Desk Speaker")
            and named(drive, "Randy's Headphones")
        )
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
    implementation: str,
    tmp_path: Path,
    mocked_nm: dict[str, str],  # noqa: F811 - the shared fixture
) -> None:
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
        say(results, "every item opens its built-in flyout", len(items) >= 4 and all(opened))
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
    """battery_follow.py from outside: the open power flyout follows the battery, the power mode and keep awake.

    The battery item shows only where the kernel lists a battery, as Waybar's: the bar is given one (the owner's
    MacBook's, discharging), whatever the machine running the test has.
    """
    supply = tmp_path / "power_supply"
    macbook(supply, "Discharging", 1_234_567)
    battery = battery_text(supply)
    assert battery == "On battery 68%"
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_power, power_supply=supply) as drive:
        assert wait(lambda: drive.item(battery.split()[0]) is not None)
        reopen(drive, battery.split()[0])
        assert wait(lambda: marked(drive, "Balanced"))
        assert wait(lambda: "80%" in flyout_text(drive)), flyout_text(drive)
        say(
            results,
            "the power flyout has session actions and a Settings gear",
            all(named(drive, action) for action in ("Lock", "Log out", "Restart", "Shut down"))
            and any(n["name"] == "Open Power settings" for n in flyout_nodes(drive, "button")),
        )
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
        say(results, "and so does the battery", wait(lambda: "42%" in flyout_text(drive)))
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
    "Network settings…",
    "Forget a saved connection…",
    "Turn Wi-Fi off",
]
NETWORK_ACTIONS_OFF = [
    "Open Wi-Fi login page (hotel, airport, café)",
    "Turn Wi-Fi on",
    "Saved connections…",
    "Network settings…",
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
        try:
            settings = dbus.Interface(nm_object(path), NM_BUS + ".Settings.Connection").GetSettings()
        except dbus.exceptions.DBusException:  # deleted since it was listed
            continue
        found[str(settings["connection"]["id"])] = str(path)
    return found


def active() -> list[str]:
    """The names of the active connections (one that ends while being read is left out)."""
    names = []
    for path in nm_property(NM_PATH, NM_BUS, "ActiveConnections"):
        try:
            names.append(str(nm_property(path, NM_BUS + ".Connection.Active", "Id")))
        except dbus.exceptions.DBusException:
            continue
    return names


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
    nm_mock(saved()["HomeNet"]).AddMethod(
        NM_BUS + ".Settings.Connection",
        "GetSecrets",
        "s",
        "a{sa{sv}}",
        "ret = {'802-11-wireless-security': {'psk': dbus.String('super-secret-psk')}}",
    )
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
    return len(shown) == len(names) and all(name in row for name, row in zip(names, shown, strict=True))


def ends_with(drive: Drive, names: list[str]) -> bool:
    shown = rows(drive)
    tail = shown[-len(names) :]
    return len(shown) >= len(names) and all(n in row for n, row in zip(names, tail, strict=True))


def network_item(drive: Drive) -> str:
    """The network item's text (the item after Bluetooth's)."""
    items = [str(n["name"]) for n in drive.find("button") if n["window"] == 0]
    bluetooth = spoken(drive.implementation, "BT ")
    return next(items[i + 1] for i, name in enumerate(items) if name.startswith(bluetooth))


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_network_flyout(implementation: str, tmp_path: Path, mocked_nm: dict[str, str]) -> None:  # noqa: F811 - one scenario, as network_behaviour.py
    """network_behaviour.py from outside."""
    wifi = network_setup()
    results: list[str] = []
    fakes = ("neodesk", "gio")  # started as fallback when the resident shell is absent, recorded, and doing nothing
    with running_bar(implementation, tmp_path, env=mocked_nm, fakes=fakes) as drive:
        assert wait(lambda: drive.item("BT ") is not None)
        item = network_item(drive)
        reopen(drive, item)
        listed = lambda: in_order(drive, NETWORK_ROWS)  # noqa: E731
        say(results, "one row per network, strongest first, then VPN, wired and the actions", wait(listed))
        say(
            results,
            "the header has a Wi-Fi toggle and Settings gear",
            bool(flyout_nodes(drive, "switch"))
            and any(n["name"] == "Open Wi-Fi & VPN settings" for n in flyout_nodes(drive, "button")),
        )
        detail = row_of(drive, "HomeNet").endswith("WPA1 WPA2 2.4 GHz 90%")
        say(results, "a network shows its security, band and signal", detail)
        say(results, "a VPN shows its protocol", "OpenVPN" in row_of(drive, "Home VPN"))
        nm_mock().AddAccessPoint(wifi, "office", "Office", "00:11:22:33:44:58", 2, 5500, 54000, 70, PSK)
        found = lambda: named(drive, "Wi-Fi Office ")  # noqa: E731
        say(results, "a network found while it is open appears", wait(found))
        click_row(drive, "Home VPN")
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
        in_use = lambda: marked(drive, "HomeNet") and "HomeNet" in rows(drive)[0]  # noqa: E731
        say(results, "the network in use comes first and is marked", wait(in_use))
        choose(drive, "Cafe")

        # Clicking an unsaved network prompts in a centered overlay before dropping the current Wi-Fi.
        def connect_card() -> bool:
            return "Connect to Cafe Free" in labels(drive)

        say(results, "choosing a new network opens the Connect overlay first", wait(connect_card))
        auto_box = next((n for n in flyout_nodes(drive, "check box") if n["name"] == "Connect automatically"), None)
        say(results, "connect automatically is checked by default", auto_box is not None and bool(auto_box["checked"]))
        drive.keys("Escape")
        say(
            results,
            "cancelling leaves the current Wi-Fi connected",
            wait(lambda: not connect_card()) and active() == ["HomeNet"] and "Cafe Free" not in saved(),
        )
        reopen(drive, item)
        choose(drive, "Cafe")
        assert wait(connect_card)
        drive.keys("Return")

        def added() -> bool:
            return "Cafe Free" in saved() and "Connecting to Cafe Free" in notifications()

        say(results, "confirming adds a profile for it and connects", wait(added))
        if not added():
            results.append(f"(saved {sorted(saved())}, told {notifications()})")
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
        click_row(drive, "Yes")
        deleted = lambda: "Office LAN" not in saved() and "Deleted Office LAN" in notifications()  # noqa: E731
        say(results, "yes deletes it and says so", wait(deleted))
        reopen(drive, item)
        choose(drive, "Show current")

        def pw_card() -> bool:
            return "Wi-Fi Password" in labels(drive) and "super-secret-psk" in labels(drive)

        say(results, "show current Wi-Fi password opens the frosted overlay with the secret", wait(pw_card))
        drive.keys("Escape")
        assert wait(lambda: not pw_card())
        reopen(drive, item)
        choose(drive, "Network settings")
        say(
            results,
            "network settings opens NeoDesk Settings instead of nm-connection-editor",
            wait(lambda: drive.started() == ["neodesk settings network"]),
        )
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
        for row in ("Home VPN", "HomeNet"):  # connect, disconnect
            reopen(drive, item)
            choose(drive, row)
        # Joining a secured unsaved network validates the password in place, then submits to NM.
        reopen(drive, item)
        choose(drive, "Wi-Fi Office")

        def office_card() -> bool:
            return "Connect to Office" in labels(drive)

        assert wait(office_card)
        drive.type_text("short")
        drive.keys("Return")
        say(
            results,
            "a short WPA password is rejected inside the Connect overlay",
            wait(lambda: "A Wi-Fi password has 8 to 63 characters" in labels(drive)),
        )
        drive.type_text("12345")
        drive.keys("Return")
        assert wait(lambda: not office_card())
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
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_rescan_never_leaves_a_stuck_wifi_menu(implementation: str, tmp_path: Path, mocked_nm: dict[str, str]) -> None:  # noqa: F811 - mocked_nm fixture
    """Opening another flyout during a Wi-Fi rescan cancels the stale reopen, and follow-ups after a rescan close."""
    network_setup()
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_nm) as drive:
        assert wait(lambda: drive.item("BT ") is not None)
        item = network_item(drive)
        clock = [n for n in drive.find("button") if n["window"] == 0][2]  # after the two workspaces
        # 1. Start a rescan, then open and close another flyout before the 5 s delay elapses.
        reopen(drive, item)
        choose(drive, "Rescan")
        assert wait(lambda: "WiFi scan running..." in notifications())
        assert wait(lambda: flyout_box(drive) is None)
        drive.click(*centre(clock))
        assert wait(lambda: showing(drive, "TIME & DATE"))
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        pause(6.0)
        say(results, "a superseded rescan does not pop a stale menu back up", flyout_box(drive) is None)
        # 2. Let a rescan complete, open a follow-up from the reopened menu, then switch to another bar item.
        reopen(drive, item)
        choose(drive, "Rescan")
        assert wait(lambda: named(drive, "HomeNet"), RESCAN_S)
        choose(drive, "Saved connections")
        assert wait(lambda: named(drive, "HomeNet") and not named(drive, "Home VPN"))
        drive.click(*centre(clock))
        if implementation == "native":
            say(results, "another item swaps out a post-rescan follow-up", wait(lambda: showing(drive, "TIME & DATE")))
            say(results, "leaving no Wi-Fi rows behind", not named(drive, "HomeNet"))
            drive.keys("Escape")
        else:
            assert wait(lambda: flyout_box(drive) is None)
        say(results, "closing leaves no stuck flyout on screen", wait(lambda: flyout_box(drive) is None))
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# One flyout at a time ------------------------------------------------------------------------------------------------


def showing(drive: Drive, title: str) -> bool:
    """Whether the open flyout is the one titled ``title``."""
    return flyout_box(drive) is not None and title in [str(n["name"]) for n in flyout_nodes(drive, "label")]


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_click_on_another_item_swaps_the_flyouts(implementation: str, tmp_path: Path) -> None:
    """One click on another bar item swaps the open flyout for that item's; the same item or elsewhere closes it.

    The owner's decision of 2026-11-22, as the macOS menu bar (the native bar). The Python bar's click-catcher
    covered the bar: there the click on another item only closed the open flyout.
    """
    results: list[str] = []
    with running_bar(implementation, tmp_path) as drive:
        assert wait(lambda: drive.item("BT") is not None)
        clock = [n for n in drive.find("button") if n["window"] == 0][2]  # after the two workspaces
        bluetooth = drive.item("BT")
        assert bluetooth is not None
        drive.click(*centre(clock))
        assert wait(lambda: showing(drive, "TIME & DATE"))
        drive.click(*centre(bluetooth))
        if implementation == "native":
            say(
                results,
                "one click on another item opens its flyout in place",
                wait(lambda: showing(drive, "Bluetooth")),
            )
            say(results, "and the first one is gone", not showing(drive, "TIME & DATE"))
        else:
            say(
                results,
                "the Python bar's click on another item closes the open flyout",
                wait(lambda: flyout_box(drive) is None),
            )
            drive.click(*centre(bluetooth))
            assert wait(lambda: showing(drive, "Bluetooth"))
        drive.click(*centre(bluetooth))
        say(results, "a click on the same item closes it", wait(lambda: flyout_box(drive) is None))
        one = drive.item("1")
        assert one is not None
        elsewhere = (
            ("the bar between its items", (400.0, 15.0)),
            ("a workspace", centre(one)),
            ("the desktop", (300.0, 500.0)),
        )
        for where, point in elsewhere:
            drive.click(*centre(clock))
            assert wait(lambda: showing(drive, "TIME & DATE"))
            drive.click(*point)
            say(results, f"a click on {where} closes it", wait(lambda: flyout_box(drive) is None))
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# Clock ---------------------------------------------------------------------------------------------------------------

TIMEDATE = "org.freedesktop.timedate1"
ZONES = ["America/Los_Angeles", "Asia/Kolkata", "Europe/Paris", "UTC"]
REFUSE_ZONE = "raise dbus.exceptions.DBusException('Invalid time zone', name='org.freedesktop.DBus.Error.InvalidArgs')"
LOS_ANGELES = ZoneInfo("America/Los_Angeles")
MINUS = chr(0x2212)  # the flyout writes UTC offsets with a real minus sign


def timedated() -> Any:  # noqa: ANN401 - dbus-python is untyped
    """The mocked timedated's control interface."""
    return dbus.Interface(bus("DBUS_SYSTEM_BUS_ADDRESS").get_object(TIMEDATE, "/org/freedesktop/timedate1"), MOCK)


def timedate_calls(method: str) -> list[list[object]]:
    return [list(call[2]) for call in timedated().GetCalls() if call[1] == method]


def labels(drive: Drive) -> list[str]:
    return [str(n["name"]) for n in flyout_nodes(drive, "label")]


def press(drive: Drive, name: str) -> None:
    """Click the open flyout's button called ``name`` with the pointer."""
    button = next(n for n in flyout_nodes(drive, "button") + flyout_nodes(drive, "toggle button") if n["name"] == name)
    click_in_flyout(drive, button)


CITIES = {"America/Los_Angeles": "Los Angeles", "Asia/Kolkata": "Kolkata", "Europe/Paris": "Paris", "UTC": "UTC"}
FACE_PX = 155  # the drawn face at the top of the clock flyout (below the header bar)


def zone_cities(drive: Drive) -> list[str]:
    """The cities of the zone rows shown (each row names its city, region and offset)."""
    return [label for label in labels(drive) if label in CITIES.values()]


def face(drive: Drive) -> bytes:
    """The clock flyout's face as drawn (its digits are a picture, not text)."""
    box = flyout_box(drive)
    assert box is not None
    shot = drive.shot()
    return b"".join(
        shot.pixels[(y * shot.width + box[0]) * 3 : (y * shot.width + box[0] + box[2]) * 3]
        for y in range(box[1], box[1] + FACE_PX)
    )


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_clock_flyout(implementation: str, tmp_path: Path, mocked_timedate: dict[str, str]) -> None:  # noqa: F811 - one scenario, as clock_behaviour.py
    """clock_behaviour.py from outside, at the real time in Los Angeles."""
    timedated().AddMethod(TIMEDATE, "ListTimezones", "", "as", f"ret = {ZONES!r}")  # the mock has no ListTimezones
    results: list[str] = []
    env = mocked_timedate | {"TZ": "America/Los_Angeles"}
    with running_bar(implementation, tmp_path, env=env) as drive:
        clock = [n for n in drive.find("button") if n["window"] == 0][2]  # after the two workspaces
        drive.click(*centre(clock))
        assert wait(lambda: "Synced with a time server" in labels(drive)), labels(drive)
        now = dt.datetime.now(LOS_ANGELES)
        shown = labels(drive)
        before = face(drive)
        pause(1.2)
        say(results, "the face shows the time, ticking", face(drive) != before and now.strftime("%p") in shown)
        date = now.strftime("%A, %B ") + f"{now.day}, {now.year}"
        zone = f"Los Angeles · {now.strftime('%Z')}, UTC{MINUS}{-now.utcoffset().total_seconds() // 3600:.0f}"  # type: ignore[union-attr]
        say(results, "and the date and zone", date in shown and zone in shown)
        say(
            results,
            "the clock flyout has a Settings gear",
            any(n["name"] == "Open Date & time settings" for n in flyout_nodes(drive, "button")),
        )
        say(
            results,
            "automatic time is on and synced",
            "Synced with a time server" in shown
            and "Set" not in [str(n["name"]) for n in flyout_nodes(drive, "button")],
        )
        month = now.strftime("%B %Y")
        say(
            results,
            "the calendar shows this month",
            month in shown and "Today" not in [str(n["name"]) for n in flyout_nodes(drive, "button")],
        )
        drive.keys("Page_Down")
        following = (now.replace(day=1) + dt.timedelta(days=32)).strftime("%B %Y")
        say(results, "page down shows the next month", wait(lambda: following in labels(drive)))
        drive.keys("Home")
        say(results, "home goes back to today", wait(lambda: month in labels(drive)))
        switch = next(n for n in flyout_nodes(drive, "switch"))
        click_in_flyout(drive, switch)
        manual = lambda: timedate_calls("SetNTP") and "Off: the time is set by hand below" in labels(drive)  # noqa: E731
        say(results, "turning automatic time off with a click is done and shown", wait(manual))
        say(results, "and the flyout stays open", flyout_box(drive) is not None)
        say(results, "nothing in it is GTK's blue", blue_pixels(drive) == 0)
        press(drive, "Set")
        set_ = lambda: timedate_calls("SetTime")  # noqa: E731
        say(results, "set puts the time on the clock", wait(set_))
        sent = dt.datetime.fromtimestamp(int(str(timedate_calls("SetTime")[-1][0])) / 1_000_000, LOS_ANGELES)
        say(results, "the manual time starts at now", abs((sent - dt.datetime.now(LOS_ANGELES)).total_seconds()) < 120)
        press(drive, "Change…")
        listed = lambda: sorted(zone_cities(drive)) == sorted(CITIES.values())  # noqa: E731
        say(results, "the time zones are listed", wait(listed))
        # The list opens on the current zone (as the original's did): a click puts the keyboard in the search.
        click_in_flyout(drive, flyout_nodes(drive, "entry")[0])  # the search, the page's only field
        drive.type_text("kolk")
        narrowed = lambda: zone_cities(drive) == ["Kolkata"]  # noqa: E731
        say(results, "typing narrows the list", wait(narrowed))
        drive.keys("Return")
        changed = lambda: timedate_calls("SetTimezone")[-1:] and timedate_calls("SetTimezone")[-1][0] == "Asia/Kolkata"  # noqa: E731
        say(
            results,
            "choosing one changes the time zone",
            wait(changed) and wait(lambda: "Kolkata · IST, UTC+5:30" in labels(drive)),
        )
        timedated().AddMethod(TIMEDATE, "SetTimezone", "sb", "", REFUSE_ZONE)
        press(drive, "Change…")
        assert wait(listed)
        drive.keys("Escape")
        back = lambda: (  # noqa: E731
            flyout_box(drive) is not None and "Change…" in [str(n["name"]) for n in flyout_nodes(drive, "button")]
        )
        say(results, "esc on the zone list goes back", wait(back))
        press(drive, "Change…")
        assert wait(listed)
        paris = next(n for n in flyout_nodes(drive, "label") if n["name"] == "Paris")
        click_in_flyout(drive, paris)
        say(
            results,
            "a refusal is shown as timedatectl worded it",
            wait(lambda: "Set time zone: invalid time zone" in labels(drive)),
        )
        drive.click(*centre(clock))
        say(results, "a second click on the clock closes it", wait(lambda: flyout_box(drive) is None))
        say(results, "the clock item opens the built-in flyout", drive.started() == [])
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)
