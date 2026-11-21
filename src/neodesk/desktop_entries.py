"""Installed applications, from their desktop entries (the same list every menu and app grid shows)."""

from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GioUnix", "2.0")
from gi.repository import Gio, GioUnix  # noqa: E402 - must follow gi.require_version

# A wrapper in Exec= (env, flatpak, hyprctl …) says nothing about the app; matching it gave false hits.
EXEC_WRAPPERS = frozenset(
    {"env", "sh", "bash", "hyprctl", "flatpak", "gtk-launch", "dbus-launch", "gio", "systemd-run"}
)
# The All applications filter chips and the freedesktop categories they collect, in chip order.
CATEGORY_GROUPS = {
    "Internet": ("Network", "WebBrowser", "Email", "Chat", "InstantMessaging"),
    "Development": ("Development", "IDE", "TextEditor"),
    "Media": ("AudioVideo", "Audio", "Video", "Player"),
    "Graphics": ("Graphics", "Photography", "2DGraphics", "RasterGraphics", "VectorGraphics"),
    "Office": ("Office", "Calendar", "WordProcessor", "Spreadsheet", "Presentation"),
    "Utilities": ("Utility", "Accessories", "Archiving", "Calculator"),
    "System": ("System", "Settings", "Monitor", "PackageManager", "FileManager", "TerminalEmulator"),
}
OTHER = "Other"


@dataclass(frozen=True)
class App:
    """One launchable application."""

    id: str  # desktop file id, e.g. "org.gnome.Calculator.desktop"
    name: str
    generic: str
    description: str
    keywords: tuple[str, ...]
    executable: str  # "" for wrapper commands
    categories: tuple[str, ...]
    filename: str
    icon: Gio.Icon | None

    @property
    def group(self) -> str:
        """The All applications chip this app belongs to."""
        for group, members in CATEGORY_GROUPS.items():
            if any(c in members for c in self.categories):
                return group
        return OTHER

    @property
    def match_fields(self) -> list[tuple[str, float]]:
        """(text, weight) pairs a search matches against; the name counts most."""
        fields = [
            (self.name, 1.0),
            (self.generic, 0.75),
            (self.executable, 0.7),
            (self.id.removesuffix(".desktop"), 0.6),
        ]
        return fields + [(k, 0.65) for k in self.keywords]


def from_info(info: Gio.AppInfo) -> App | None:
    """An App for a desktop entry, or None for entries that are not shown in menus."""
    if not isinstance(info, GioUnix.DesktopAppInfo) or not info.should_show() or not info.get_filename():
        return None
    executable = Path(info.get_executable() or "").name
    categories = tuple(c for c in (info.get_categories() or "").split(";") if c)
    return App(
        id=info.get_id() or Path(info.get_filename() or "").name,
        name=info.get_name() or info.get_id() or "",
        generic=info.get_generic_name() or "",
        description=info.get_description() or "",
        keywords=tuple(info.get_keywords() or ()),
        executable="" if executable in EXEC_WRAPPERS else executable,
        categories=categories,
        filename=info.get_filename() or "",
        icon=info.get_icon(),
    )


def installed() -> list[App]:
    """Every app shown in menus, one per desktop file id, sorted by name."""
    apps: dict[str, App] = {}
    for info in Gio.AppInfo.get_all():
        app = from_info(info)
        if app is not None and app.id not in apps:
            apps[app.id] = app
    return sorted(apps.values(), key=lambda a: a.name.lower())


@dataclass(frozen=True)
class WindowApp:
    """The app a window belongs to, as its desktop entry names it."""

    name: str
    icon: Gio.Icon | None


def by_window_class() -> dict[str, WindowApp]:
    """Every desktop entry (shown in menus or not) under the lowercase keys a window's class can match.

    The keys are the desktop file id without ``.desktop``, its last dotted part (org.gnome.Nautilus → nautilus) and
    its StartupWMClass, as the Waybar workspace preview matched them; the first entry with a key keeps it.
    """
    found: dict[str, WindowApp] = {}
    for info in Gio.AppInfo.get_all():
        if not isinstance(info, GioUnix.DesktopAppInfo):
            continue
        app = WindowApp(info.get_name() or "", info.get_icon())
        stem = (info.get_id() or "").removesuffix(".desktop")
        for key in (stem, stem.rsplit(".", 1)[-1], info.get_startup_wm_class()):
            if key:
                found.setdefault(key.lower(), app)
    return found
