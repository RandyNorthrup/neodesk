# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The battery flyout's sources against mocked UPower, power-profiles-daemon and systemd (private buses)."""

import json
import os
import subprocess
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import dbus
import pytest
from dbus.lowlevel import SignalMessage
from dbusmock import DBusTestCase
from gi.repository import Gio

from tests.integration import bar_native
from tests.integration.bar_native import KEEP_AWAKE_UNIT, Awake, spin

pytestmark = pytest.mark.integration

UPOWER_MOCK = "org.freedesktop.UPower"
SYSTEMD_MOCK = "org.freedesktop.systemd1"
MOCK_IFACE = "org.freedesktop.DBus.Mock"
DEVICE = "org.freedesktop.UPower.Device"
HOUR = 3600


@dataclass
class Buses:
    system: Gio.DBusConnection
    session: Gio.DBusConnection
    system_address: str
    session_address: str

    def mock(self, name: str, path: str, *, system: bool) -> Any:  # noqa: ANN401 - dbus-python is untyped
        bus = dbus.bus.BusConnection(self.system_address if system else self.session_address)
        return dbus.Interface(bus.get_object(name, path), MOCK_IFACE)


def connect(address: str) -> Gio.DBusConnection:
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(address, flags, None, None)


@pytest.fixture
def buses(monkeypatch: pytest.MonkeyPatch) -> Iterator[Buses]:
    """UPower with power profiles on a private system bus, systemd's user manager on a private session bus."""
    # dbusmock points the bus addresses at its buses and never puts them back; monkeypatch restores them.
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    system_address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    session_address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    servers = [
        DBusTestCase.spawn_server_template("upower", {"OnBattery": False}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("upower_power_profiles_daemon", {}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("systemd", {}, stdout=subprocess.DEVNULL, system_bus=False)[0],
    ]
    try:
        yield Buses(connect(system_address), connect(session_address), system_address, session_address)
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


def env_of(buses: Buses) -> dict[str, str]:
    return {"DBUS_SYSTEM_BUS_ADDRESS": buses.system_address, "DBUS_SESSION_BUS_ADDRESS": buses.session_address}


def test_the_native_battery_and_power_mode_are_read_and_followed(buses: Buses, tmp_path: Path) -> None:
    """The native bar's UPower and power-profiles source, with the steps of the Python one's test below."""
    upower = buses.mock(UPOWER_MOCK, "/org/freedesktop/UPower", system=True)
    bat = upower.AddChargingBattery("battery_BAT0", "Battery", 62.6, 2 * HOUR + 300)
    source = bar_native.native_power(env_of(buses), tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid")
    try:
        assert spin(lambda: source.battery.get("Percentage") == 62.6 and source.profile is not None)
        assert spin(lambda: source.info()[:2] == [("Charge", "62%"), ("Status", "Charging, full in 2 h 5 min")])
        assert source.on_battery is False
        upower.SetDeviceProperties(bat, {"Percentage": dbus.Double(71.0, variant_level=1)})
        assert spin(lambda: source.battery.get("Percentage") == 71.0)  # followed by signal, not polled
        source.set_profile("power-saver")
        assert spin(lambda: source.profile == "power-saver")
    finally:
        source.close()


def test_non_bat0_and_multi_battery_sources_are_read_and_followed(buses: Buses, tmp_path: Path) -> None:
    """Power follows non-BAT0 batteries (test_battery, BAT1) and combines multiple system batteries (#433, #442)."""
    upower = buses.mock(UPOWER_MOCK, "/org/freedesktop/UPower", system=True)
    upower.Set(
        UPOWER_MOCK,
        "OnBattery",
        dbus.Boolean(True),
        dbus_interface="org.freedesktop.DBus.Properties",
    )
    bat1 = upower.AddDischargingBattery("battery_test_battery", "Test Battery", 50.0, 2 * HOUR)
    upower.SetDeviceProperties(
        bat1,
        dbus.Dictionary({"Energy": dbus.Double(25.0), "EnergyFull": dbus.Double(50.0)}, signature="sv"),
    )
    bat1_mock = buses.mock(UPOWER_MOCK, bat1, system=True)
    bat1_mock.AddProperties(
        "org.freedesktop.UPower.Device",
        dbus.Dictionary(
            {
                "EnergyFullDesign": dbus.Double(55.0),
                "EnergyRate": dbus.Double(10.0),
                "Capacity": dbus.Double(90.9),
                "ChargeCycles": dbus.Int32(15),
            },
            signature="sv",
        ),
    )
    source = bar_native.native_power(env_of(buses), tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid")
    try:
        assert spin(lambda: source.battery.get("Percentage") == 50.0)
        assert spin(
            lambda: (
                source.info()
                == [
                    ("Charge", "50%"),
                    ("Status", "On battery, 2 h 0 min left"),
                    ("Power draw", "10.0 W"),
                    ("Health", "91% of original capacity, 15 cycles"),
                ]
            )
        )

        # Live property signal on the non-BAT0 battery path updates immediately.
        upower.SetDeviceProperties(
            bat1,
            dbus.Dictionary({"Percentage": dbus.Double(40.0), "Energy": dbus.Double(20.0)}, signature="sv"),
        )
        assert spin(lambda: source.battery.get("Percentage") == 40.0)

        # Adding a second system battery combines charge, draw, remaining time, and health weighted by capacity.
        bat2 = upower.AddDischargingBattery("battery_BAT1", "External Battery", 100.0, 3 * HOUR)
        bat2_mock = buses.mock(UPOWER_MOCK, bat2, system=True)
        bat2_mock.AddProperties(
            "org.freedesktop.UPower.Device",
            dbus.Dictionary(
                {
                    "EnergyFullDesign": dbus.Double(150.0),
                    "EnergyRate": dbus.Double(5.0),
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
        # (20 + 150) / (50 + 150) = 85.0%, draw = 15.0 W, health = (50 + 150) / (55 + 150) = 97.56% -> 98%.
        assert spin(lambda: source.battery.get("Percentage") == 85.0)
        assert spin(
            lambda: (
                source.info()
                == [
                    ("Charge", "85%"),
                    ("Status", "On battery, 11 h 20 min left"),
                    ("Power draw", "15.0 W"),
                    ("Health", "98% of original capacity"),
                ]
            )
        )
        # Plugging in an underpowered charger while still discharging switches status cleanly (#442).
        upower.Set(
            UPOWER_MOCK,
            "OnBattery",
            dbus.Boolean(False),
            dbus_interface="org.freedesktop.DBus.Properties",
        )
        assert spin(lambda: source.info()[1] == ("Status", "Plugged in, but still using the battery, 11 h 20 min left"))
    finally:
        source.close()


def test_a_silent_device_is_followed_and_a_mouse_keeps_its_charge_up_to_date(buses: Buses, tmp_path: Path) -> None:
    """A battery whose first read fails shows as soon as it says something, and one failed read hides nothing (#550)."""
    devices = "/org/freedesktop/UPower/devices"
    upower = buses.mock(UPOWER_MOCK, "/org/freedesktop/UPower", system=True)
    upower.AddObject(f"{devices}/mouse_1", DEVICE, mouse(80.0), dbus.Array([], signature="(ssss)"))
    listed = f"ret = [dbus.ObjectPath(p) for p in ('{devices}/battery_BAT0', '{devices}/mouse_1')]"
    upower.AddMethod(UPOWER_MOCK, "EnumerateDevices", "", "ao", listed)
    source = bar_native.native_power(env_of(buses), tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid")
    try:
        assert spin(lambda: source.peripherals == [("Travel Mouse", "Mouse", 80, False)])
        assert not source.battery  # UPower lists it and has no object for it yet

        mouse_mock = buses.mock(UPOWER_MOCK, f"{devices}/mouse_1", system=True)
        mouse_mock.UpdateProperties(DEVICE, dbus.Dictionary({"Percentage": dbus.Double(55.0)}, signature="sv"))
        assert spin(lambda: source.peripherals == [("Travel Mouse", "Mouse", 55, False)])

        upower.AddObject(f"{devices}/battery_BAT0", DEVICE, laptop_battery(40.0), dbus.Array([], signature="(ssss)"))
        battery_mock = buses.mock(UPOWER_MOCK, f"{devices}/battery_BAT0", system=True)
        battery_mock.UpdateProperties(DEVICE, dbus.Dictionary({"Percentage": dbus.Double(41.0)}, signature="sv"))
        assert spin(lambda: source.battery.get("Percentage") == 41.0)

        upower.RemoveObject(f"{devices}/battery_BAT0")
        signal = SignalMessage(f"{devices}/battery_BAT0", dbus.PROPERTIES_IFACE, "PropertiesChanged")
        signal.append(DEVICE, {}, [], signature="sa{sv}as")
        dbus.bus.BusConnection(buses.system_address).send_message(signal)
        assert not spin(lambda: not source.battery, 1.0)  # the bar asks and gets no answer: that isn't "gone"
    finally:
        source.close()


def mouse(charge: float) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return device(type_=dbus.UInt32(5), model="Travel Mouse", supply=False, charge=charge)


def laptop_battery(charge: float) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return device(type_=dbus.UInt32(2), model="Battery", supply=True, charge=charge)


def device(*, type_: Any, model: str, supply: bool, charge: float) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Dictionary(
        {
            "Type": type_,
            "Model": model,
            "PowerSupply": dbus.Boolean(supply),
            "IsPresent": dbus.Boolean(True),
            "State": dbus.UInt32(2),
            "Percentage": dbus.Double(charge),
        },
        signature="sv",
    )


@pytest.mark.parametrize("implementation", ["native"])
def test_keep_awake_follows_its_unit_and_starts_and_stops_it(buses: Buses, tmp_path: Path, implementation: str) -> None:
    _ = implementation
    systemd = buses.mock(SYSTEMD_MOCK, "/org/freedesktop/systemd1", system=False)
    systemd.AddMockUnit(KEEP_AWAKE_UNIT)
    state_file, lid_file = tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid"
    state_file.write_text(json.dumps({"until": None, "lid": True, "choice": None}), encoding="utf-8")
    native = bar_native.native_power(env_of(buses), state_file, lid_file)
    try:
        keep_awake_scenario(native, systemd, buses, state_file, lid_file)
    finally:
        native.close()


def keep_awake_scenario(awake: Any, systemd: Any, buses: Buses, state_file: Path, lid_file: Path) -> None:  # noqa: ANN401 - dbus-python is untyped
    spin(lambda: False, 0.3)
    assert awake.state is None  # the unit is loaded but not running
    manager = dbus.Interface(
        dbus.bus.BusConnection(buses.session_address).get_object(SYSTEMD_MOCK, "/org/freedesktop/systemd1"),
        "org.freedesktop.systemd1.Manager",
    )
    manager.StartUnit(KEEP_AWAKE_UNIT, "replace")  # started elsewhere (the old menu, a terminal)
    assert spin(lambda: awake.state == Awake(None, lid=True, choice=None))  # heard, not asked
    awake.start(None, lid=False, choice=HOUR)
    assert spin(lambda: any(call[1] == "StartTransientUnit" for call in systemd.GetCalls()))
    name, _mode, unit_properties, _aux = next(c[2] for c in systemd.GetCalls() if c[1] == "StartTransientUnit")
    assert name == KEEP_AWAKE_UNIT
    ((_path, argv, _ignore),) = dict(unit_properties)["ExecStart"]
    assert [str(a) for a in argv[1:]] == [
        "--what=idle:sleep",
        "--who=Keep awake",
        "--why=Keep awake until turned off (power menu)",
        "--mode=block",
        "sleep",
        "infinity",
    ]
    assert json.loads(state_file.read_text(encoding="utf-8")) == {"until": None, "lid": False, "choice": HOUR}
    awake.stop()
    assert spin(lambda: awake.state is None)
    awake.toggle_lid()
    assert spin(lambda: lid_file.exists() and lid_file.read_text(encoding="utf-8") == "on")
    assert spin(lambda: awake.lid_preference)


def test_upower_disappearing_invalidates_cached_battery_and_recovers_on_restart(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """When UPower stops, cached readings are cleared immediately so sysfs fallback applies, and return on restart."""
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    monkeypatch.delenv("DBUS_SESSION_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    DBusTestCase.start_session_bus()
    system_address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    session_address = os.environ["DBUS_SESSION_BUS_ADDRESS"]
    upower_proc = DBusTestCase.spawn_server_template("upower", {"OnBattery": False}, stdout=subprocess.DEVNULL)[0]
    systemd_proc = DBusTestCase.spawn_server_template("systemd", {}, stdout=subprocess.DEVNULL, system_bus=False)[0]
    upower_restarted: subprocess.Popen[bytes] | None = None
    source: Any = None
    try:
        sys_bus = dbus.bus.BusConnection(system_address)
        upower = dbus.Interface(sys_bus.get_object(UPOWER_MOCK, "/org/freedesktop/UPower"), MOCK_IFACE)
        upower.AddChargingBattery("battery_BAT0", "Battery", 62.0, HOUR)

        env = {"DBUS_SYSTEM_BUS_ADDRESS": system_address, "DBUS_SESSION_BUS_ADDRESS": session_address}
        source = bar_native.native_power(env, tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid")
        assert spin(lambda: source.battery.get("Percentage") == 62.0 and source.on_battery is False)

        # Stopping UPower must clear cached UPower state immediately instead of freezing at 62%.
        upower_proc.terminate()
        upower_proc.wait(timeout=5)
        assert spin(lambda: not source.battery and source.on_battery is None)

        # Restarting UPower repopulates live battery readings cleanly.
        upower_restarted = DBusTestCase.spawn_server_template("upower", {"OnBattery": True}, stdout=subprocess.DEVNULL)[
            0
        ]
        upower2 = dbus.Interface(sys_bus.get_object(UPOWER_MOCK, "/org/freedesktop/UPower"), MOCK_IFACE)
        upower2.AddDischargingBattery("battery_BAT0", "Battery", 88.0, 2 * HOUR)
        assert spin(lambda: source.battery.get("Percentage") == 88.0 and source.on_battery is True, timeout_s=5.0), (
            f"unexpected post-restart state: battery={source.battery!r}, on_battery={source.on_battery!r}"
        )
    finally:
        if source is not None:
            source.close()
        for proc in (upower_restarted, upower_proc, systemd_proc):
            if proc is not None and proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)
        DBusTestCase.tearDownClass()
