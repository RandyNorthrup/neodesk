"""Builds the Settings overlay with every page over isolated or fake backends (shared by the Settings UI tests)."""

from gi.repository import Gio

from neodesk.compositor.base import Mode, Monitor
from neodesk.compositor.hyprland_settings import HyprSettings
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import idle as idl
from neodesk.settings.backends import network as net
from neodesk.settings.backends import notifications as nt
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.backlight import Backlight
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import (
    about,
    appearance,
    bluetooth,
    datetime_page,
    default_apps,
    display,
    dock_page,
    lock,
    network,
    notifications,
    power,
    privacy,
    sound,
    wallpaper_page,
)
from neodesk.settings.pages import keyboard as keyboard_page
from neodesk.settings.window import Settings
from tests.settings_fakes import FakeBluetooth, FakeFingerprints, FakeNetwork, FakePower, Recorder
from tests.ui import scratch_home
from tests.unit.test_settings_golden import installed_apps_page, keyboard_backend
from tests.unit.test_settings_m9_pages import FakeDateTime
from tests.unit.test_settings_m10_pages import FakeDefaults


class FakeHypr:
    def __init__(self) -> None:
        self.settings = HyprSettings()

    def set_env(self, _name: str, _value: str) -> None:
        return

    def set_binds(self, binds: list[object]) -> None:
        self.settings.binds = list(binds)  # type: ignore[arg-type]


MODE = Mode(1920, 1080, 60.0)
MONITORS = [
    Monitor("eDP-1", "Built-in panel", MODE, (MODE,), 0, 0, 1.0, 0, True, True, False, None),
    Monitor("HDMI-A-1", "Television", MODE, (MODE,), 1920, 0, 1.0, 0, False, True, False, None),
]
MOVED: list[tuple[str, dict[str, object]]] = []  # what the Display page applied


# Names come from the outside world and can be any length: one this long must not stretch or overflow the sheet.
LONG_NAMED = net.WifiNetwork(
    "A very long network name from a neighbour's mesh router on the fifth floor",
    40,
    secured=True,
    active=False,
    saved=False,
)


def build() -> tuple[Settings, Desktop]:
    desktop = Desktop(scratch_home.test_dirs())
    interface = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    hypr = FakeHypr()
    scratch = desktop.dirs.home / "settings-test"
    scratch.mkdir(parents=True, exist_ok=True)
    idle = idl.Idle(scratch, lambda _a: "")
    screens = dsp.Display(
        lambda: MONITORS,
        lambda name, fields: MOVED.append((name, dict(fields))),
        backlight=desktop.dirs.home / "no-backlight",
    )
    alerts = Interface(Gio.Settings.new_with_backend("org.gnome.desktop.sound", Gio.memory_settings_backend_new()))
    audio = sound.SoundPage(snd.Sound(desktop.dirs.config_home, Recorder()), alerts)
    pages = [
        appearance.Appearance(desktop, interface, hypr, lambda _t, _l: None, lambda _t, _p: None).spec(),  # type: ignore[arg-type]
        dock_page.DockPage(desktop, hypr, None).spec(),  # type: ignore[arg-type]
        network.NetworkPage(FakeNetwork(nearby=[LONG_NAMED])).spec(),  # type: ignore[arg-type]
        bluetooth.BluetoothPage(FakeBluetooth(), audio).spec(),  # type: ignore[arg-type]
        audio.spec(),
        power.PowerPage(FakePower(), idle).spec(),  # type: ignore[arg-type]
        lock.LockPage(
            lock.Sources(
                desktop,
                idle,
                FakeFingerprints(),  # type: ignore[arg-type]
                wallpaper_page.Wallpaper(desktop),
                lambda _t: None,
                lock.SystemFiles(scratch / "faillock", scratch / "themes"),
            )
        ).spec(),
        notifications.NotificationsPage(
            desktop, nt.Notifications(scratch / "mako", scratch / "template", lambda: None, lambda _a: "[]")
        ).spec(),
        keyboard_page.KeyboardPage(keyboard_backend(desktop.dirs, scratch), Backlight("leds", scratch / "leds")).spec(),
        datetime_page.DateTimePage(FakeDateTime()).spec(),  # type: ignore[arg-type]
        installed_apps_page(desktop.dirs, scratch).spec(),
        default_apps.DefaultAppsPage(FakeDefaults()).spec(),  # type: ignore[arg-type]
        display.DisplayPage(
            screens, dsp.Sunset(desktop.dirs.config_home, lambda _a: ""), lambda _q: None, lambda _q: None
        ).spec(),
        wallpaper_page.Wallpaper(desktop).spec(),
        privacy.Privacy(desktop).spec(),
        about.About(desktop).spec(),
    ]
    return Settings(pages), desktop
