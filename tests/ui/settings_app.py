"""Builds the Settings overlay with every page over isolated backends (shared by the Settings UI tests)."""

from gi.repository import Gio

from neodesk import paths
from neodesk.compositor.hyprland_settings import HyprSettings
from neodesk.settings.backends.interface import SCHEMA, Interface
from neodesk.settings.context import Desktop
from neodesk.settings.pages import about, appearance, dock_page, privacy, wallpaper_page
from neodesk.settings.window import Settings


class FakeHypr:
    def __init__(self) -> None:
        self.settings = HyprSettings()

    def set_env(self, _name: str, _value: str) -> None:
        return

    def set_binds(self, binds: list[object]) -> None:
        self.settings.binds = list(binds)  # type: ignore[arg-type]


def build() -> tuple[Settings, Desktop]:
    desktop = Desktop(paths.resolve())
    interface = Interface(Gio.Settings.new_with_backend(SCHEMA, Gio.memory_settings_backend_new()))
    hypr = FakeHypr()
    pages = [
        appearance.Appearance(desktop, interface, hypr, lambda _t, _l: None, lambda _t, _p: None).spec(),  # type: ignore[arg-type]
        dock_page.DockPage(desktop, hypr, None).spec(),  # type: ignore[arg-type]
        wallpaper_page.Wallpaper(desktop).spec(),
        privacy.Privacy(desktop).spec(),
        about.About(desktop).spec(),
    ]
    return Settings(pages), desktop
