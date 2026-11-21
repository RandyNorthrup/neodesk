"""The desktop-wide GTK interface settings (org.gnome.desktop.interface) and the installed themes."""

from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

SCHEMA = "org.gnome.desktop.interface"
ICON_ROOTS = (Path("/usr/share/icons"),)


class Interface:
    """Reads and writes org.gnome.desktop.interface; every GTK app follows these settings live."""

    def __init__(self, settings: Gio.Settings | None = None) -> None:
        """Use ``settings`` (tests pass a memory-backed one) or the real schema."""
        self.settings = settings or Gio.Settings.new(SCHEMA)

    def _write(self, key: str, value: GLib.Variant) -> None:
        """Change ``key``; a value its schema does not allow is refused as such, not reported as a lock."""
        schema = self.settings.props.settings_schema  # every Gio.Settings has one; typed as optional
        if schema is not None and not schema.get_key(key).range_check(value):
            msg = f"{value.unpack()!r} is not a valid {key}"
            raise SettingError(msg)
        if not self.settings.set_value(key, value):
            msg = f"{key} cannot be changed (it is locked)"
            raise SettingError(msg)

    def get(self, key: str) -> str:
        """A string setting."""
        return self.settings.get_string(key)

    def set(self, key: str, value: str) -> None:
        """Change a string setting."""
        self._write(key, GLib.Variant("s", value))

    def get_number(self, key: str) -> float:
        """A double setting."""
        return self.settings.get_double(key)

    def set_number(self, key: str, value: float) -> None:
        """Change a double setting."""
        self._write(key, GLib.Variant("d", value))

    def get_int(self, key: str) -> int:
        """An integer setting."""
        return self.settings.get_int(key)

    def set_int(self, key: str, value: int) -> None:
        """Change an integer setting."""
        self._write(key, GLib.Variant("i", value))

    def get_bool(self, key: str) -> bool:
        """A boolean setting."""
        return self.settings.get_boolean(key)

    def set_bool(self, key: str, value: bool) -> None:  # noqa: FBT001 - mirrors Gio.Settings
        """Change a boolean setting."""
        self._write(key, GLib.Variant("b", value))


def _theme_dirs(home_data: Path) -> list[Path]:
    roots = [home_data / "icons", Path.home() / ".icons", *ICON_ROOTS]
    found: dict[str, Path] = {}
    for root in roots:
        if root.is_dir():
            for entry in sorted(root.iterdir()):
                if entry.is_dir() and entry.name not in found:
                    found[entry.name] = entry
    return list(found.values())


def icon_themes(home_data: Path) -> list[str]:
    """Installed icon themes (folders with an index.theme listing icon directories)."""
    themes = []
    for folder in _theme_dirs(home_data):
        index = folder / "index.theme"
        if index.is_file() and "Directories=" in index.read_text(encoding="utf-8", errors="replace"):
            themes.append(folder.name)
    return themes


def cursor_themes(home_data: Path) -> list[str]:
    """Installed cursor themes (folders with a cursors/ subfolder)."""
    return [folder.name for folder in _theme_dirs(home_data) if (folder / "cursors").is_dir()]
