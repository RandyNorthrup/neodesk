"""Builds the Settings overlay with every page over isolated or fake backends (shared by the Settings UI tests)."""

from gi.repository import Gio

from neodesk import paths
from neodesk.compositor.base import Mode, Monitor
from neodesk.compositor.hyprland_settings import HyprSettings
from neodesk.settings.backends import display as dsp
from neodesk.settings.backends import sound as snd
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import (
    about,
    appearance,
    bluetooth,
    display,
    dock_page,
    network,
    privacy,
    sound,
    wallpaper_page,
)
from neodesk.settings.window import Settings
from tests.settings_fakes import FakeBluetooth, FakeNetwork, Recorder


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


def build() -> tuple[Settings, Desktop]:
    desktop = Desktop(paths.resolve())
    interface = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    hypr = FakeHypr()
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
        network.NetworkPage(FakeNetwork()).spec(),  # type: ignore[arg-type]
        bluetooth.BluetoothPage(FakeBluetooth(), audio).spec(),  # type: ignore[arg-type]
        audio.spec(),
        display.DisplayPage(
            screens, dsp.Sunset(desktop.dirs.config_home, lambda _a: ""), lambda _q: None, lambda _q: None
        ).spec(),
        wallpaper_page.Wallpaper(desktop).spec(),
        privacy.Privacy(desktop).spec(),
        about.About(desktop).spec(),
    ]
    return Settings(pages), desktop
