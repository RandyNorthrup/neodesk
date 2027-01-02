# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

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
            name = (stat.parent / "comm").read_text(encoding="utf-8").strip()
            if name != "bwrap":  # GTK 4.24 / glycin keeps a sandboxed bwrap worker for SVG icon decoding
                found.append(name)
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


SPEAKER = "AA:BB:CC:DD:EE:02"


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_the_bluetooth_flyout(implementation: str, tmp_path: Path, mocked_bluez: dict[str, str]) -> None:  # noqa: F811
    """bluetooth_behaviour.py from outside."""
    results: list[str] = []
    with running_bar(implementation, tmp_path, env=mocked_bluez) as drive:
        assert wait(lambda: drive.item("BT On") is not None or drive.item("BT ") is not None)
        reopen(drive, "BT")
        listed = lambda: named(drive, "Randy's Headphones") and named(drive, "Desk Speaker")  # noqa: E731
        say(results, "paired and nearby devices are listed", wait(listed))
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
        bt_switch = flyout_nodes(drive, "switch")[0]
        click_in_flyout(drive, bt_switch)
        say(
            results,
            "turning Bluetooth off via the header switch is done and told",
            wait(lambda: not adapter()["Powered"] and "Bluetooth off" in notifications()),
        )
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        reopen(drive, "BT")
        off_menu = lambda: named(drive, "Bluetooth Is Off")  # noqa: E731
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
        footer_buttons = {
            n["name"]: n
            for n in flyout_nodes(drive, "button")
            if n["name"] in ("Lock", "Log out", "Restart", "Shut down")
        }
        say(
            results,
            "the power flyout has compact session icon actions and a Settings gear",
            set(footer_buttons) == {"Lock", "Log out", "Restart", "Shut down"}
            and all(int(b["width"]) <= 48 for b in footer_buttons.values())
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
        say(results, "and keep awake", wait(lambda: marked(drive, "Until Turned Off")))
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        profiles.Set("org.freedesktop.UPower.PowerProfiles", "ActiveProfile", "power-saver")
        pause(0.5)
        say(results, "closed, it lets go (and the bar carries on)", drive.alive() and flyout_box(drive) is None)
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


def test_power_flyout_works_with_non_bat0_and_multiple_batteries(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Power flyout shows charge, status, draw, and health for non-BAT0 and dual batteries (#433)."""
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
    try:
        upower = dbus.Interface(
            bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.freedesktop.UPower", "/org/freedesktop/UPower"),
            "org.freedesktop.DBus.Mock",
        )
        bat1 = upower.AddDischargingBattery("battery_BAT1", "Internal Battery", 50.0, 7200)
        upower.SetDeviceProperties(
            bat1,
            dbus.Dictionary({"Energy": dbus.Double(25.0), "EnergyFull": dbus.Double(50.0)}, signature="sv"),
        )
        bat1_mock = dbus.Interface(
            bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.freedesktop.UPower", bat1),
            "org.freedesktop.DBus.Mock",
        )
        bat1_mock.AddProperties(
            "org.freedesktop.UPower.Device",
            dbus.Dictionary(
                {
                    "EnergyFullDesign": dbus.Double(55.0),
                    "EnergyRate": dbus.Double(8.5),
                    "Capacity": dbus.Double(92.0),
                    "ChargeCycles": dbus.Int32(40),
                },
                signature="sv",
            ),
        )
        systemd = dbus.Interface(
            bus("DBUS_SESSION_BUS_ADDRESS").get_object("org.freedesktop.systemd1", "/org/freedesktop/systemd1"), MOCK
        )
        systemd.AddMockUnit(KEEP_AWAKE_UNIT)

        # Sysfs has ONLY BAT1 + AC1 (no BAT0 directory at all).
        supply = tmp_path / "power_supply"
        bat_dir = supply / "BAT1"
        bat_dir.mkdir(parents=True)
        for name, val in [
            ("type", "Battery"),
            ("uevent", "POWER_SUPPLY_NAME=BAT1\nPOWER_SUPPLY_TYPE=Battery\n"),
            ("status", "Discharging"),
            ("capacity", "50"),
            ("energy_now", "25000000"),
            ("energy_full", "50000000"),
            ("power_now", "8500000"),
        ]:
            (bat_dir / name).write_text(f"{val}\n", encoding="utf-8")
        ac_dir = supply / "AC1"
        ac_dir.mkdir(parents=True)
        (ac_dir / "type").write_text("Mains\n", encoding="utf-8")
        (ac_dir / "online").write_text("0\n", encoding="utf-8")

        with running_bar("native", tmp_path, env=env, power_supply=supply) as drive:
            assert wait(lambda: drive.item("On") is not None)
            reopen(drive, "On")
            assert wait(lambda: "50%" in flyout_text(drive)), flyout_text(drive)
            text = flyout_text(drive)
            assert "unknown" not in text.lower(), text
            assert "On battery, 2 h 0 min left" in text, text
            assert "8.5 W" in text, text
            assert "92% of original capacity, 40 cycles" in text, text

            # Hot-add a second system battery while the flyout is open: combined charge updates live.
            bat2 = upower.AddDischargingBattery("battery_BAT2", "External Battery", 100.0, 10800)
            bat2_mock = dbus.Interface(
                bus("DBUS_SYSTEM_BUS_ADDRESS").get_object("org.freedesktop.UPower", bat2),
                "org.freedesktop.DBus.Mock",
            )
            bat2_mock.AddProperties(
                "org.freedesktop.UPower.Device",
                dbus.Dictionary(
                    {
                        "EnergyFullDesign": dbus.Double(150.0),
                        "EnergyRate": dbus.Double(6.5),
                        "Capacity": dbus.Double(100.0),
                    },
                    signature="sv",
                ),
            )
            upower.SetDeviceProperties(
                bat2,
                dbus.Dictionary(
                    {"Energy": dbus.Double(150.0), "EnergyFull": dbus.Double(150.0), "Percentage": dbus.Double(100.0)},
                    signature="sv",
                ),
            )
            assert wait(lambda: "87%" in flyout_text(drive)), flyout_text(drive)
            assert wait(lambda: "15.0 W" in flyout_text(drive)), flyout_text(drive)

            # Issue #442: on charger while battery still discharges ("Plugged in, but still using the battery").
            upower.Set(
                "org.freedesktop.UPower",
                "OnBattery",
                dbus.Boolean(False),
                dbus_interface="org.freedesktop.DBus.Properties",
            )
            assert wait(lambda: "Plugged in, but still using the battery" in flyout_text(drive)), flyout_text(drive)
            assert wait(
                lambda: (
                    (item := drive.item("On")) is not None
                    and "plugged in, but still using the battery" in str(item["name"]).lower()
                )
            ), drive.item("On")

            # Issue #442: less than a minute until full says "Charging, almost full" (never "full in 0 min")
            # in both the Power flyout and the top-bar accessible state.
            # (200.0 - 199.95) Wh / 15.0 W = 12 seconds remaining.
            upower.SetDeviceProperties(
                bat1,
                dbus.Dictionary(
                    {
                        "State": dbus.UInt32(1),
                        "Energy": dbus.Double(49.95),
                        "Percentage": dbus.Double(99.9),
                        "TimeToEmpty": dbus.Int64(0),
                    },
                    signature="sv",
                ),
            )
            upower.SetDeviceProperties(
                bat2,
                dbus.Dictionary({"State": dbus.UInt32(1), "TimeToEmpty": dbus.Int64(0)}, signature="sv"),
            )
            assert wait(lambda: "Charging, almost full" in flyout_text(drive)), flyout_text(drive)
            assert "full in 0 min" not in flyout_text(drive), flyout_text(drive)
            assert wait(
                lambda: (item := drive.item("On")) is not None and "charging, almost full" in str(item["name"]).lower()
            ), drive.item("On")

            # Issue #442: removing all batteries while the flyout is open hides both the BATTERY section
            # and the top-bar battery item cleanly.
            for dev_path in (bat1, bat2):
                upower.SetDeviceProperties(
                    dev_path, dbus.Dictionary({"IsPresent": dbus.Boolean(False)}, signature="sv")
                )
            assert wait(lambda: "BATTERY" not in flyout_text(drive) and "unknown" not in flyout_text(drive).lower()), (
                flyout_text(drive)
            )
            assert wait(lambda: drive.item("On") is None), drive.item("On")
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


__all__ = ["centre", "uuid"]


# Network -------------------------------------------------------------------------------------------------------------

NETWORK_ROWS = [
    "HomeNet",
    "Cafe Free",
    "Home VPN",
    "Office LAN",
    "Rescan Wi-Fi networks",
    "Connect to hidden network…",
    "Open Wi-Fi login page (hotel, airport, café)",
    "Network info, password & QR…",
    "Share Internet via Wi-Fi Hotspot…",
    "Run Internet speed test",
]
NETWORK_ACTIONS_OFF = [
    "Open Wi-Fi login page (hotel, airport, café)",
    "Network info & firewall profile…",
    "Run Internet speed test",
]
REFUSE = "raise dbus.exceptions.DBusException('refused', name='org.freedesktop.NetworkManager.PermissionDenied')"
PORTAL = 2
REFUSALS = (
    "Problem activating Home VPN: ",
    "Problem deactivating HomeNet: ",
    "Connection to Office failed: ",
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
    wifi = str(nm_mock().AddWiFiDevice("wlan_test0", "wlan_test0", 100))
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
    apps = tmp_path / "data" / "applications"  # a browser: without one, the login page is not opened
    apps.mkdir(parents=True)
    (apps / "web.desktop").write_text("[Desktop Entry]\nType=Application\nName=Web\nExec=true %U\n", encoding="utf-8")
    (apps / "mimeapps.list").write_text("[Default Applications]\nx-scheme-handler/http=web.desktop\n", encoding="utf-8")
    env = mocked_nm | {"XDG_DATA_HOME": str(apps.parent)}
    with running_bar(implementation, tmp_path, env=env, fakes=fakes) as drive:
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
        detail = row_of(drive, "HomeNet").endswith("2.4 GHz \u00b7 WPA1 WPA2 90%")
        say(results, "a network shows its security, band and signal", detail)
        say(results, "a VPN shows its protocol", "OpenVPN" in row_of(drive, "Home VPN"))
        nm_mock().AddAccessPoint(wifi, "office", "Office", "00:11:22:33:44:58", 2, 5500, 54000, 70, PSK)
        found = lambda: named(drive, "Office 5 GHz")  # noqa: E731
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
        auto_box = next((n for n in flyout_nodes(drive, "check box") if n["name"] == "Connect Automatically"), None)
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
        choose(drive, "Network info")

        def pw_card() -> bool:
            return "Wi-Fi Password" in labels(drive) and "super-secret-psk" in labels(drive)

        say(results, "show current Wi-Fi password opens the frosted overlay with the secret", wait(pw_card))
        drive.keys("Escape")
        assert wait(lambda: not pw_card())
        reopen(drive, item)
        gear_btn = next(n for n in flyout_nodes(drive, "button") if n["name"] == "Open Wi-Fi & VPN settings")
        click_in_flyout(drive, gear_btn)
        say(
            results,
            "the Settings gear opens NeoDesk Settings instead of nm-connection-editor",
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
        portal_first = lambda: ends_with(drive, NETWORK_ROWS[6:7] + NETWORK_ROWS[4:6] + NETWORK_ROWS[7:])  # noqa: E731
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
        choose(drive, "Office 5 GHz")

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
        choose(drive, "Rescan")
        refused = lambda: all(any(t.startswith(e) for t in notifications()) for e in REFUSALS)  # noqa: E731
        say(results, "each refusal is told", wait(refused, RESCAN_S))
        say(results, "and rescan still shows the networks again", wait(lambda: named(drive, "Cafe Free"), RESCAN_S))
        drive.keys("Escape")
        reopen(drive, item)
        wifi_switch = flyout_nodes(drive, "switch")[0]
        click_in_flyout(drive, wifi_switch)
        off = lambda: not nm_property(NM_PATH, NM_BUS, "WirelessEnabled") and "WiFi disabled" in notifications()  # noqa: E731
        say(results, "turning Wi-Fi off via the header switch is done and told", wait(off))
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        reopen(drive, item)
        offers_on = wait(lambda: ends_with(drive, NETWORK_ACTIONS_OFF)) and not named(drive, "Rescan")
        say(results, "while off, it offers no rescan or password", offers_on)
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
        assert wait(lambda: showing(drive, "Clock & Calendar"))
        drive.keys("Escape")
        assert wait(lambda: flyout_box(drive) is None)
        pause(6.0)
        say(results, "a superseded rescan does not pop a stale menu back up", flyout_box(drive) is None)
        # 2. Let a rescan complete, then switch to another bar item.
        reopen(drive, item)
        choose(drive, "Rescan")
        assert wait(lambda: named(drive, "HomeNet"), RESCAN_S)
        drive.click(*centre(clock))
        if implementation == "native":
            say(
                results,
                "another item swaps out a reopened rescan menu",
                wait(lambda: showing(drive, "Clock & Calendar")),
            )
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
        assert wait(lambda: showing(drive, "Clock & Calendar"))
        drive.click(*centre(bluetooth))
        if implementation == "native":
            say(
                results,
                "one click on another item opens its flyout in place",
                wait(lambda: showing(drive, "Bluetooth")),
            )
            say(results, "and the first one is gone", not showing(drive, "Clock & Calendar"))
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
            assert wait(lambda: showing(drive, "Clock & Calendar"))
            drive.click(*point)
            say(results, f"a click on {where} closes it", wait(lambda: flyout_box(drive) is None))
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)


# Clock ---------------------------------------------------------------------------------------------------------------

LOS_ANGELES = ZoneInfo("America/Los_Angeles")
MINUS = chr(0x2212)  # the flyout writes UTC offsets with a real minus sign
FACE_PX = 155  # the drawn face at the top of the clock flyout (below the header bar)


def labels(drive: Drive) -> list[str]:
    return [str(n["name"]) for n in flyout_nodes(drive, "label")]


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
    """Clock & Calendar flyout from outside: ticking face, date/zone, calendar navigation and Settings gear."""
    results: list[str] = []
    env = mocked_timedate | {"TZ": "America/Los_Angeles"}
    with running_bar(implementation, tmp_path, env=env) as drive:
        clock = [n for n in drive.find("button") if n["window"] == 0][2]  # after the two workspaces
        drive.click(*centre(clock))
        assert wait(lambda: "Clock & Calendar" in labels(drive)), labels(drive)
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
            any(n["name"] == "Open Date & Time Settings" for n in flyout_nodes(drive, "button")),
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
        say(results, "nothing in it is GTK's blue", blue_pixels(drive) == 0)
        drive.click(*centre(clock))
        say(results, "a second click on the clock closes it", wait(lambda: flyout_box(drive) is None))
        say(results, "the clock item opens the built-in flyout", drive.started() == [])
        assert drive.alive()
    failed = [line for line in results if not line.endswith(": True")]
    assert not failed, "; ".join(failed)
