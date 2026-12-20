# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Where NeoDesk keeps its files, derived only from the XDG Base Directory variables.

The XDG spec says relative values must be ignored, so a relative ``XDG_*_HOME`` falls back to the spec default
under ``$HOME``. ``XDG_RUNTIME_DIR`` has no safe default (sockets must be private to the user), so its absence is an
error rather than a fallback to a shared directory.
"""

import os
import stat
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Mapping

APP_NAME = "neodesk"
CONFIG_FILE_NAME = "config.toml"
SOCKET_SUFFIX = ".sock"

_DEFAULTS = {
    "XDG_CONFIG_HOME": ".config",
    "XDG_CACHE_HOME": ".cache",
    "XDG_STATE_HOME": ".local/state",
    "XDG_DATA_HOME": ".local/share",
}


class RuntimeDirMissingError(RuntimeError):
    """``XDG_RUNTIME_DIR`` is unset or not absolute, so NeoDesk has nowhere private for its sockets."""


@dataclass(frozen=True)
class XdgDirs:
    """Resolved XDG base directories for one environment."""

    home: Path
    config_home: Path
    cache_home: Path
    state_home: Path
    data_home: Path
    runtime_dir: Path | None

    @property
    def config_file(self) -> Path:
        """The NeoDesk config file."""
        return self.config_home / APP_NAME / CONFIG_FILE_NAME

    @property
    def cache_dir(self) -> Path:
        """NeoDesk's rebuildable data (file index, favicons)."""
        return self.cache_home / APP_NAME

    @property
    def state_dir(self) -> Path:
        """NeoDesk's persistent non-config state (usage counts, favourites, pins)."""
        return self.state_home / APP_NAME

    @property
    def applications_dir(self) -> Path:
        """Per-user desktop entries (app overrides live here)."""
        return self.data_home / "applications"

    def socket(self, name: str) -> Path:
        """Path of the named NeoDesk socket; requires ``XDG_RUNTIME_DIR``."""
        if self.runtime_dir is None:
            msg = "XDG_RUNTIME_DIR is not set to an absolute path; NeoDesk cannot create private sockets"
            raise RuntimeDirMissingError(msg)
        return self.runtime_dir / f"{APP_NAME}-{name}{SOCKET_SUFFIX}"


NEW_FILE_MODE = 0o644  # a file NeoDesk creates: readable as any other config file (umask still applies)


def write_atomic(path: Path, text: str) -> None:
    """Replace ``path`` with ``text`` in one step (readers see the old file or the new one), creating its folder.

    A symlink is written through (the link stays, so dotfiles managed by a tool such as stow keep working), and a
    replaced file keeps its mode; a new file gets the usual mode for a config file.
    """
    target = path.resolve() if path.is_symlink() else path
    target.parent.mkdir(parents=True, exist_ok=True)
    try:
        mode = stat.S_IMODE(target.stat().st_mode)
    except FileNotFoundError:
        mode = NEW_FILE_MODE & ~_umask()
    with tempfile.NamedTemporaryFile("w", encoding="utf-8", dir=target.parent, delete=False, prefix=".neodesk-") as tmp:
        tmp.write(text)
    temporary = Path(tmp.name)
    temporary.chmod(mode)
    temporary.replace(target)


def _umask() -> int:
    current = os.umask(0)
    os.umask(current)
    return current


def _absolute(value: str | None) -> Path | None:
    if not value:
        return None
    path = Path(value)
    return path if path.is_absolute() else None


def resolve(environ: Mapping[str, str] | None = None) -> XdgDirs:
    """Resolve the XDG directories from ``environ`` (default: the process environment)."""
    env = os.environ if environ is None else environ
    home = _absolute(env.get("HOME"))
    if home is None:
        msg = "HOME is not set to an absolute path"
        raise RuntimeError(msg)

    def base(var: str) -> Path:
        return _absolute(env.get(var)) or home / _DEFAULTS[var]

    return XdgDirs(
        home=home,
        config_home=base("XDG_CONFIG_HOME"),
        cache_home=base("XDG_CACHE_HOME"),
        state_home=base("XDG_STATE_HOME"),
        data_home=base("XDG_DATA_HOME"),
        runtime_dir=_absolute(env.get("XDG_RUNTIME_DIR")),
    )
