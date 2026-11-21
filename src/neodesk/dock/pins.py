"""The dock's pinned apps: configured ids or role tokens, resolved to installed apps."""

from collections.abc import Callable, Sequence
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio  # noqa: E402 - must follow gi.require_version

from neodesk import paths  # noqa: E402 - must follow gi.require_version
from neodesk.desktop_entries import App  # noqa: E402
from neodesk.dock import layout  # noqa: E402
from neodesk.settings.backends.default_apps import DefaultApps  # noqa: E402

TERMINAL_CATEGORY = "TerminalEmulator"
TEXT_EDITOR_CATEGORY = "TextEditor"


def shown_id(info: Gio.AppInfo | None, apps: Sequence[App]) -> str | None:
    """The app the menus show for ``info``: itself, or the shown app running the same program when it is hidden.

    A default may be a hidden alias: Chrome makes com.google.Chrome.desktop (NoDisplay) the default browser so menus
    list it once, as google-chrome.desktop. Pinned by role, the alias would leave the dock without its browser.
    """
    if info is None:
        return None
    if info.should_show():
        return info.get_id()
    program = Path(info.get_executable() or "").name
    return next((a.id for a in apps if program and a.executable == program), None)


def _default_id(apps: Sequence[App], content_type: str | None = None, scheme: str | None = None) -> str | None:
    if scheme is not None:
        info = Gio.AppInfo.get_default_for_uri_scheme(scheme)
    else:
        info = Gio.AppInfo.get_default_for_type(content_type or "", must_support_uris=False)
    return shown_id(info, apps)


def _first_with_category(apps: Sequence[App], category: str) -> str | None:
    return next((a.id for a in apps if category in a.categories), None)


def _preferred_terminal(apps: Sequence[App]) -> str | None:
    """The terminal chosen in Settings > Default apps (xdg-terminals.list), if it is installed."""
    chosen = DefaultApps(paths.resolve().config_home).terminal()
    return chosen if chosen and any(a.id == chosen for a in apps) else None


ROLES: dict[str, Callable[[Sequence[App]], str | None]] = {
    "@file-manager": lambda apps: _default_id(apps, content_type="inode/directory"),
    "@web-browser": lambda apps: _default_id(apps, scheme="https"),
    "@terminal": lambda apps: _preferred_terminal(apps) or _first_with_category(apps, TERMINAL_CATEGORY),
    "@text-editor": lambda apps: (
        _default_id(apps, content_type="text/plain") or _first_with_category(apps, TEXT_EDITOR_CATEGORY)
    ),
}


def resolve(pinned: Sequence[str], apps: Sequence[App]) -> list[App]:
    """The installed apps for the configured pins, in order, without duplicates or missing apps."""
    by_id = {a.id: a for a in apps}
    result: list[App] = []
    for entry in pinned:
        app_id = ROLES[entry](apps) if entry in ROLES else entry
        app = by_id.get(app_id) if app_id else None
        if app is not None and app not in result:
            result.append(app)
    return result[: layout.MAX_PINS]


def pin(pinned: Sequence[str], app_id: str, apps: Sequence[App]) -> tuple[str, ...]:
    """The pin list with ``app_id`` added at the end (role tokens are kept as they are)."""
    if any(a.id == app_id for a in resolve(pinned, apps)):
        return tuple(pinned)
    return (*pinned, app_id)


def unpin(pinned: Sequence[str], app_id: str, apps: Sequence[App]) -> tuple[str, ...]:
    """The pin list without ``app_id`` (a role token resolving to it is removed too)."""
    return tuple(e for e in pinned if (ROLES[e](apps) if e in ROLES else e) != app_id)


def is_pinned(pinned: Sequence[str], app_id: str, apps: Sequence[App]) -> bool:
    """Whether ``app_id`` is on the dock."""
    return any(a.id == app_id for a in resolve(pinned, apps))
