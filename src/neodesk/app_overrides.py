"""Per-user overrides of apps' desktop entries (Settings > Installed apps > Modify).

The app's own entry is never edited: a copy with the changes goes to ``~/.local/share/applications/<id>``, which
every menu prefers, marked ``X-NeoDesk-Override=true`` so Reset removes only what NeoDesk wrote. "Launch at login"
is a marked copy in ``~/.config/autostart``.
"""

import dataclasses
import re
import shlex
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import gi

gi.require_version("GLib", "2.0")
from gi.repository import GLib  # noqa: E402 - must follow gi.require_version

from neodesk import paths  # noqa: E402

GROUP = "Desktop Entry"
MARKER = "X-NeoDesk-Override"
ENV_KEY = "X-NeoDesk-Environment"  # the variables, kept apart so the command can be shown without them
COMMAND_KEY = "X-NeoDesk-Command"
LOCALISED = ("Name", "GenericName", "Comment", "Keywords", "Icon")
_ENV_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_ID = re.compile(r"[A-Za-z0-9._-]+\.desktop")


class OverrideError(ValueError):
    """The change was not saved; the message says why."""


@dataclass(frozen=True)
class AppProperties:
    """What Modify can change."""

    name: str
    icon: str
    command: str  # the command line without environment variables
    working_folder: str = ""
    environment: tuple[str, ...] = ()  # NAME=value
    terminal: bool = False
    categories: tuple[str, ...] = ()
    keywords: tuple[str, ...] = ()
    hidden: bool = False
    autostart: bool = False


def with_value(props: AppProperties, name: str, value: str | bool | tuple[str, ...]) -> AppProperties:  # noqa: FBT001
    """``props`` with one property changed (the name and the value's type are checked)."""
    current = getattr(props, name, None)
    if name not in {f.name for f in dataclasses.fields(props)} or type(current) is not type(value):
        msg = f"{name!r} cannot be set to {value!r}"
        raise OverrideError(msg)
    changes: dict[str, Any] = {name: value}
    return dataclasses.replace(props, **changes)


def _check_id(app_id: str) -> str:
    if not _ID.fullmatch(app_id):
        msg = f"{app_id!r} is not a desktop file id"
        raise OverrideError(msg)
    return app_id


def _load(path: Path) -> GLib.KeyFile:
    keys = GLib.KeyFile()
    try:
        keys.load_from_file(str(path), GLib.KeyFileFlags.KEEP_COMMENTS | GLib.KeyFileFlags.KEEP_TRANSLATIONS)
    except GLib.Error as err:
        msg = f"{path} could not be read: {err.message}"
        raise OverrideError(msg) from err
    return keys


def _get(keys: GLib.KeyFile, key: str, default: str = "") -> str:
    try:
        return str(keys.get_string(GROUP, key))
    except GLib.Error:
        return default


def _get_bool(keys: GLib.KeyFile, key: str) -> bool:
    try:
        return bool(keys.get_boolean(GROUP, key))
    except GLib.Error:
        return False


def _get_list(keys: GLib.KeyFile, key: str) -> tuple[str, ...]:
    try:
        return tuple(v for v in keys.get_string_list(GROUP, key) if v)
    except GLib.Error:
        return ()


def is_ours(path: Path) -> bool:
    """Whether NeoDesk wrote this entry (so Reset may remove it)."""
    return path.is_file() and _get_bool(_load(path), MARKER)


class Overrides:
    """Reads and writes overrides for the user in ``dirs``."""

    def __init__(self, dirs: paths.XdgDirs, system_dirs: Sequence[Path] | None = None) -> None:
        """``system_dirs`` are the data dirs with the apps' own entries (default: XDG_DATA_DIRS)."""
        self.user_dir = dirs.data_home / "applications"
        self.autostart_dir = dirs.config_home / "autostart"
        self.system_dirs = (
            list(system_dirs) if system_dirs is not None else [Path(p) for p in GLib.get_system_data_dirs()]
        )

    def override_path(self, app_id: str) -> Path:
        """Where the override of ``app_id`` lives."""
        return self.user_dir / _check_id(app_id)

    def original(self, app_id: str) -> Path:
        """The app's own entry (in the system data dirs, or the user's own when NeoDesk did not write it)."""
        _check_id(app_id)
        user = self.override_path(app_id)
        if user.is_file() and not is_ours(user):
            return user
        for root in self.system_dirs:
            for relative in _id_paths(app_id):
                candidate = root / "applications" / relative
                if candidate.is_file():
                    return candidate
        msg = f"{app_id} is not installed"
        raise OverrideError(msg)

    def modified(self, app_id: str) -> bool:
        """Whether NeoDesk has an override for ``app_id``.

        Never for an id that is not a desktop file id, such as Wine's ``wine-Programs-Notepad++.desktop``: no
        override can be written for one.
        """
        return bool(_ID.fullmatch(app_id)) and is_ours(self.override_path(app_id))

    def read(self, app_id: str) -> AppProperties:
        """The app's properties as menus show them (the override's when there is one)."""
        source = self.override_path(app_id) if self.modified(app_id) else self.original(app_id)
        keys = _load(source)
        command = _get(keys, COMMAND_KEY) or _get(keys, "Exec")
        return AppProperties(
            name=_get(keys, "Name"),
            icon=_get(keys, "Icon"),
            command=command,
            working_folder=_get(keys, "Path"),
            environment=_get_list(keys, ENV_KEY),
            terminal=_get_bool(keys, "Terminal"),
            categories=_get_list(keys, "Categories"),
            keywords=_get_list(keys, "Keywords"),
            hidden=_get_bool(keys, "NoDisplay"),
            autostart=is_ours(self.autostart_dir / app_id),
        )

    def write(self, app_id: str, props: AppProperties) -> None:
        """Save ``props`` as the user's override of ``app_id`` (the app's own entry is not touched)."""
        _validate(props)
        keys = _load(self.original(app_id))
        for key in LOCALISED:  # a changed name or icon shows in every language
            original = _get(keys, key)
            if key in {"Name", "Icon"} and getattr(props, key.lower()) != original:
                _drop_translations(keys, key)
        keys.set_string(GROUP, "Name", props.name.strip())
        if props.icon.strip():
            keys.set_string(GROUP, "Icon", props.icon.strip())
        exec_line = (
            " ".join(["env", *(shlex.quote(e) for e in props.environment), props.command])
            if props.environment
            else props.command
        )
        keys.set_string(GROUP, "Exec", exec_line)
        keys.set_string(GROUP, COMMAND_KEY, props.command)
        keys.set_string_list(GROUP, ENV_KEY, list(props.environment))
        _set_or_remove(keys, "Path", props.working_folder.strip())
        keys.set_boolean(GROUP, "Terminal", props.terminal)
        keys.set_string_list(GROUP, "Categories", list(props.categories))
        _drop_translations(keys, "Keywords")
        keys.set_string_list(GROUP, "Keywords", list(props.keywords))
        keys.set_boolean(GROUP, "NoDisplay", props.hidden)
        keys.set_boolean(GROUP, MARKER, value=True)
        _save(keys, self.user_dir, self.override_path(app_id))
        self._set_autostart(app_id, keys, on=props.autostart)

    def reset(self, app_id: str) -> None:
        """Remove NeoDesk's override and autostart entry: the app shows its original properties again."""
        for path in (self.override_path(app_id), self.autostart_dir / _check_id(app_id)):
            if is_ours(path):
                _remove(path)

    def _set_autostart(self, app_id: str, keys: GLib.KeyFile, *, on: bool) -> None:
        target = self.autostart_dir / app_id
        if not on:
            if is_ours(target):
                _remove(target)
            return
        if target.exists() and not is_ours(target):
            msg = f"{target} is the user's own autostart entry; NeoDesk leaves it alone"
            raise OverrideError(msg)
        _save(keys, self.autostart_dir, target)


def _id_paths(app_id: str) -> list[str]:
    """Where a desktop file id can live under applications/ (the desktop entry spec's prefix rule).

    ``a-b-c.desktop`` may also be ``a/b-c.desktop`` or ``a/b/c.desktop``.
    """
    parts = app_id.split("-")
    return [app_id, *("/".join(parts[:i]) + "/" + "-".join(parts[i:]) for i in range(1, len(parts)))]


def _save(keys: GLib.KeyFile, folder: Path, path: Path) -> None:
    try:
        folder.mkdir(parents=True, exist_ok=True)
        keys.save_to_file(str(path))
    except OSError as err:
        raise OverrideError(str(err)) from err
    except GLib.Error as err:
        raise OverrideError(err.message) from err


def _remove(path: Path) -> None:
    try:
        path.unlink()
    except OSError as err:
        raise OverrideError(str(err)) from err


def _keys(keys: GLib.KeyFile) -> list[str]:
    """The keys of the entry's group (none without the group)."""
    return list(keys.get_keys(GROUP)[0]) if keys.has_group(GROUP) else []


def _set_or_remove(keys: GLib.KeyFile, key: str, value: str) -> None:
    if value:
        keys.set_string(GROUP, key, value)
    elif key in _keys(keys):
        keys.remove_key(GROUP, key)


def _drop_translations(keys: GLib.KeyFile, key: str) -> None:
    for name in _keys(keys):
        if name.startswith(f"{key}["):
            keys.remove_key(GROUP, name)


def _validate(props: AppProperties) -> None:
    if not props.name.strip():
        msg = "the app needs a name"
        raise OverrideError(msg)
    if not props.command.strip() or "\n" in props.command:
        msg = "the command is one line, e.g. firefox --new-window %u"
        raise OverrideError(msg)
    try:
        shlex.split(props.command)
    except ValueError as err:
        msg = f"the command has unbalanced quotes: {err}"
        raise OverrideError(msg) from err
    for entry in props.environment:
        name, sep, _ = entry.partition("=")
        if not sep or not _ENV_NAME.fullmatch(name):
            msg = f"{entry!r} is not NAME=value"
            raise OverrideError(msg)
    folder = props.working_folder.strip()
    if folder and not (Path(folder).is_absolute() and Path(folder).is_dir()):
        msg = f"{folder} is not a folder"
        raise OverrideError(msg)
    for value in (*props.categories, *props.keywords):
        if ";" in value or "\n" in value:
            msg = f"{value!r} cannot contain ';'"
            raise OverrideError(msg)
