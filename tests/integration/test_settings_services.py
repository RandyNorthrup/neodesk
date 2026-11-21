"""AC-ABOUT-1, AC-DATETIME-1, AC-INPUT-2: Settings pages against mocked hostnamed, timedated and logind.

The pages run in this process over a private system bus; the mocks record every call, so a refused value can be
shown never to reach the service.
"""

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

from neodesk import paths
from neodesk.compositor.hyprland_settings import Store
from neodesk.settings import controls as c
from neodesk.settings.backends import about
from neodesk.settings.backends import datetime_backend as dtb
from neodesk.settings.backends import keyboard as kb
from neodesk.settings.backends.backlight import Backlight
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about as about_page
from neodesk.settings.pages import datetime_page
from neodesk.settings.pages import keyboard as keyboard_page
from tests.settings_fakes import FakeEnv, controls

pytestmark = pytest.mark.integration

MOCK_IFACE = "org.freedesktop.DBus.Mock"
HOSTNAMED, HOSTNAMED_PATH = "org.freedesktop.hostname1", "/org/freedesktop/hostname1"
TIMEDATE, TIMEDATE_PATH = "org.freedesktop.timedate1", "/org/freedesktop/timedate1"
LOGIND = "org.freedesktop.login1"
SESSION = "org.freedesktop.login1.Session"
DENIED = (
    "raise dbus.exceptions.DBusException('Interactive authentication required.', "
    "name='org.freedesktop.DBus.Error.InteractiveAuthorizationRequired')"
)


@dataclass
class Bus:
    connection: Gio.DBusConnection
    address: str

    def object(self, name: str, path: str, interface: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
        """Another program's view of a service on the bus (a mock's control interface, or the service itself)."""
        return dbus.Interface(dbus.bus.BusConnection(self.address).get_object(name, path), interface)


def connect(address: str) -> Gio.DBusConnection:
    flags = Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION
    return Gio.DBusConnection.new_for_address_sync(address, flags, None, None)


@pytest.fixture
def system_bus(monkeypatch: pytest.MonkeyPatch) -> Iterator[Bus]:
    """A private system bus with timedated and logind (python-dbusmock's templates) and a bare hostnamed."""
    # dbusmock points DBUS_SYSTEM_BUS_ADDRESS at its bus and never puts it back; monkeypatch restores it.
    monkeypatch.delenv("DBUS_SYSTEM_BUS_ADDRESS", raising=False)
    DBusTestCase.start_system_bus()
    address = os.environ["DBUS_SYSTEM_BUS_ADDRESS"]
    servers = [
        DBusTestCase.spawn_server_template("timedated", {"Timezone": "Etc/UTC"}, stdout=subprocess.DEVNULL)[0],
        DBusTestCase.spawn_server_template("logind", {}, stdout=subprocess.DEVNULL)[0],
        # dbusmock has no hostnamed template: the service and its methods are added below.
        DBusTestCase.spawn_server(HOSTNAMED, HOSTNAMED_PATH, HOSTNAMED, system_bus=True, stdout=subprocess.DEVNULL),
    ]
    try:
        yield Bus(connect(address), address)
    finally:
        for server in servers:
            server.terminate()
            server.wait()
        DBusTestCase.tearDownClass()


def calls(mock: Any) -> list[tuple[str, list[object]]]:  # noqa: ANN401 - dbus-python is untyped
    """The methods a mock was called with, as plain Python values."""
    return [(str(call[1]), [x.real if isinstance(x, int) else str(x) for x in call[2]]) for call in mock.GetCalls()]


def setting_property(name: str) -> str:
    return f"self.Set('{HOSTNAMED}', '{name}', args[0])"


def test_device_name(system_bus: Bus, xdg_env: paths.XdgDirs) -> None:
    """AC-ABOUT-1: Device name sets hostnamed's pretty and static names, shows a name set elsewhere, refuses others."""
    hostnamed = system_bus.object(HOSTNAMED, HOSTNAMED_PATH, MOCK_IFACE)
    hostnamed.AddProperties(
        HOSTNAMED,
        dbus.Dictionary({"Hostname": "laptop", "StaticHostname": "laptop", "PrettyHostname": ""}, signature="sv"),
    )
    hostnamed.AddMethods(
        HOSTNAMED,
        [
            ("SetPrettyHostname", "sb", "", setting_property("PrettyHostname")),
            ("SetStaticHostname", "sb", "", f"{setting_property('StaticHostname')}; {setting_property('Hostname')}"),
        ],
    )
    page = about_page.About(Desktop(xdg_env), about.Hostname(lambda: system_bus.connection))
    name = controls(page.spec().basic())["Device name"]
    assert name.get() == "laptop", "no pretty name yet: the hostname"
    name.set("  Study Laptop ")
    assert calls(hostnamed) == [
        ("SetPrettyHostname", ["Study Laptop", True]),  # True: polkit may ask for the password
        ("SetStaticHostname", ["study-laptop", True]),  # what networks see: letters, digits and dashes
    ]
    assert name.get() == "Study Laptop"
    service = system_bus.object(HOSTNAMED, HOSTNAMED_PATH, HOSTNAMED)
    service.SetPrettyHostname("Den PC", False)  # changed elsewhere (hostnamectl)
    assert name.get() == "Den PC"
    hostnamed.ClearCalls()
    for bad in ("", "   ", "x" * 65):
        with pytest.raises(c.SettingError, match="1 to 64 characters"):
            name.set(bad)
    assert calls(hostnamed) == [], "a refused name never reaches hostnamed"
    hostnamed.AddMethod(HOSTNAMED, "SetPrettyHostname", "sb", "", DENIED)  # the password prompt was dismissed
    with pytest.raises(c.SettingError, match="the device name was not changed: Interactive authentication required"):
        name.set("Other")
    assert name.get() == "Den PC", "nothing changed"


def test_date_time_page_follows_timedated(system_bus: Bus) -> None:
    """AC-DATETIME-1: the page sets the time zone and automatic time and shows changes made elsewhere."""
    timedate = system_bus.object(TIMEDATE, TIMEDATE_PATH, MOCK_IFACE)
    # The mock lacks ListTimezones, which timedated has.
    timedate.AddMethod(TIMEDATE, "ListTimezones", "", "as", "ret = ['America/Los_Angeles', 'Europe/Berlin', 'Etc/UTC']")
    gtk = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    view = datetime_page.DateTimePage(dtb.DateTime(gtk, FakeEnv(), bus=system_bus.connection))
    found = controls(view.basic())
    assert (found["Time zone"].get(), found["Set the time automatically"].get()) == ("Etc/UTC", True)
    found["Time zone"].set("Europe/Berlin")
    found["Set the time automatically"].set(False)
    properties = system_bus.object(TIMEDATE, TIMEDATE_PATH, "org.freedesktop.DBus.Properties")
    assert str(properties.Get(TIMEDATE, "Timezone")) == "Europe/Berlin"
    assert bool(properties.Get(TIMEDATE, "NTP")) is False
    timedatectl = system_bus.object(TIMEDATE, TIMEDATE_PATH, TIMEDATE)  # changed elsewhere
    timedatectl.SetTimezone("America/Los_Angeles", False)
    timedatectl.SetNTP(True, False)
    assert (found["Time zone"].get(), found["Set the time automatically"].get()) == ("America/Los_Angeles", True)
    timedate.ClearCalls()
    with pytest.raises(c.SettingError, match="not a time zone"):
        found["Time zone"].set("Mars/Base")
    assert [name for name, _ in calls(timedate) if name.startswith("Set")] == [], "nothing reached timedated"
    assert found["Time zone"].get() == "America/Los_Angeles"


def test_keyboard_backlight_goes_through_logind(system_bus: Bus, xdg_env: paths.XdgDirs, tmp_path: Path) -> None:
    """AC-INPUT-2: Keyboard backlight sets the level through logind and shows the level set elsewhere."""
    leds = tmp_path / "leds"
    light = leds / "apple::kbd_backlight"
    light.mkdir(parents=True)
    (light / "max_brightness").write_text("255\n", encoding="utf-8")
    (light / "brightness").write_text("51\n", encoding="utf-8")
    logind = system_bus.object(LOGIND, "/org/freedesktop/login1", MOCK_IFACE)
    # What the kernel does when logind sets the level: the new value appears in sysfs.
    write_level = f"open('{leds}/' + args[1] + '/brightness', 'w').write(str(args[2]) + '\\n')"
    logind.AddObject(
        "/org/freedesktop/login1/session/auto",
        SESSION,
        dbus.Dictionary({}, signature="sv"),
        [("SetBrightness", "ssu", "", write_level)],
    )
    session = system_bus.object(LOGIND, "/org/freedesktop/login1/session/auto", MOCK_IFACE)
    keyboard = kb.Keyboard(Store(xdg_env, lambda _lua: None), lambda _name: None, tmp_path / "hyprland.lua")
    view = keyboard_page.KeyboardPage(keyboard, Backlight("leds", leds, "kbd_backlight", bus=system_bus.connection))
    level = controls(view.advanced())["Keyboard backlight"]
    assert level.get() == 20
    level.set(60.0)
    assert calls(session) == [("SetBrightness", ["leds", "apple::kbd_backlight", 153])]
    assert level.get() == 60
    (light / "brightness").write_text("255\n", encoding="utf-8")  # changed elsewhere (the keyboard's own keys)
    assert level.get() == 100
    session.ClearCalls()
    for bad in (-5.0, 120.0):
        with pytest.raises(c.SettingError, match="0 to 100 %"):
            level.set(bad)
    assert calls(session) == [], "a refused level never reaches logind"
    session.AddMethod(SESSION, "SetBrightness", "ssu", "", DENIED)
    with pytest.raises(c.SettingError, match="the level was not changed"):
        level.set(10.0)
    assert level.get() == 100, "nothing changed"
