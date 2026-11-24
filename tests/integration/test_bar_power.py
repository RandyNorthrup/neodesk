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
from dbusmock import DBusTestCase
from gi.repository import Gio

from neodesk import keep_awake
from neodesk.bar import power
from neodesk.bar.flyouts import battery
from tests.integration import bar_native
from tests.unit.test_bar_sources import spin

pytestmark = pytest.mark.integration

UPOWER_MOCK = "org.freedesktop.UPower"
SYSTEMD_MOCK = "org.freedesktop.systemd1"
MOCK_IFACE = "org.freedesktop.DBus.Mock"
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


def test_the_battery_and_power_mode_are_read_and_followed(buses: Buses) -> None:
    upower = buses.mock(UPOWER_MOCK, "/org/freedesktop/UPower", system=True)
    bat = upower.AddChargingBattery("battery_BAT0", "Battery", 62.6, 2 * HOUR + 300)
    source = power.Power(buses.system)
    assert spin(lambda: source.battery.get("Percentage") == 62.6 and source.profile is not None)
    assert battery.info_of(source)[:2] == [
        ("Charge", "62%"),
        ("Status", "Charging, full in 2 h 5 min"),
    ]  # rounded down, as Waybar
    assert source.on_battery is False
    upower.SetDeviceProperties(bat, {"Percentage": dbus.Double(71.0, variant_level=1)})
    assert spin(lambda: source.battery.get("Percentage") == 71.0)  # followed by signal, not polled
    source.set_profile("power-saver")
    assert spin(lambda: source.profile == "power-saver")


def test_without_upower_the_kernel_is_read(tmp_path: Path) -> None:
    supplies = tmp_path / "power_supply"
    (supplies / "BAT0").mkdir(parents=True)
    (supplies / "ADP1").mkdir()
    for name, value in {
        "capacity": "88",
        "status": "Discharging",
        "voltage_now": "12000000",
        "current_now": "-1000000",
        "charge_full": "4000",
        "charge_full_design": "5000",
        "cycle_count": "120",
    }.items():
        (supplies / "BAT0" / name).write_text(f"{value}\n", encoding="utf-8")
    (supplies / "ADP1" / "type").write_text("Mains\n", encoding="utf-8")
    (supplies / "ADP1" / "online").write_text("0\n", encoding="utf-8")
    source = power.Power(None)
    rows = battery.info_of(source, lambda: battery.sysfs_props(supplies / "BAT0", supplies))
    assert rows == [
        ("Charge", "88%"),
        ("Status", "On battery"),
        ("Power draw", "12.0 W"),
        ("Health", "80% of original capacity, 120 cycles"),
    ]


@pytest.mark.parametrize("implementation", ["python", "native"])
def test_keep_awake_follows_its_unit_and_starts_and_stops_it(buses: Buses, tmp_path: Path, implementation: str) -> None:
    systemd = buses.mock(SYSTEMD_MOCK, "/org/freedesktop/systemd1", system=False)
    systemd.AddMockUnit(keep_awake.KEEP_AWAKE_UNIT)
    state_file, lid_file = tmp_path / "keep-awake.json", tmp_path / "keep-awake-lid"
    state_file.write_text(json.dumps({"until": None, "lid": True, "choice": None}), encoding="utf-8")
    if implementation == "native":
        native = bar_native.native_power(env_of(buses), state_file, lid_file)
        try:
            keep_awake_scenario(native, systemd, buses, state_file, lid_file)
        finally:
            native.close()
        return
    keep_awake_scenario(keep_awake.KeepAwake(buses.session, state_file, lid_file), systemd, buses, state_file, lid_file)


def keep_awake_scenario(awake: Any, systemd: Any, buses: Buses, state_file: Path, lid_file: Path) -> None:  # noqa: ANN401 - either implementation; dbus-python is untyped
    spin(lambda: False, 0.3)
    assert awake.state is None  # the unit is loaded but not running
    manager = dbus.Interface(
        dbus.bus.BusConnection(buses.session_address).get_object(SYSTEMD_MOCK, "/org/freedesktop/systemd1"),
        "org.freedesktop.systemd1.Manager",
    )
    manager.StartUnit(keep_awake.KEEP_AWAKE_UNIT, "replace")  # started elsewhere (the old menu, a terminal)
    assert spin(lambda: awake.state == keep_awake.Awake(None, lid=True, choice=None))  # heard, not asked
    awake.start(None, lid=False, choice=HOUR)
    assert spin(lambda: any(call[1] == "StartTransientUnit" for call in systemd.GetCalls()))
    name, _mode, unit_properties, _aux = next(c[2] for c in systemd.GetCalls() if c[1] == "StartTransientUnit")
    assert name == keep_awake.KEEP_AWAKE_UNIT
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


def test_the_unit_path_is_systemds() -> None:
    assert keep_awake.unit_path("keep-awake.service") == "/org/freedesktop/systemd1/unit/keep_2dawake_2eservice"
