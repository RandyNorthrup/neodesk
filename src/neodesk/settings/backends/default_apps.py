"""Default apps by role and by file type.

Kept in ``~/.config/mimeapps.list`` through GIO (the standard way, so every app respects it); the terminal in
``~/.config/xdg-terminals.list`` (xdg-terminal-exec's list).
"""

from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

TERMINAL_CATEGORY = "TerminalEmulator"


@dataclass(frozen=True)
class Role:
    """A kind of app; its first file type decides which apps qualify, every type gets the same default."""

    key: str
    label: str
    types: tuple[str, ...]


ROLES = (
    Role("web", "Web browser", ("x-scheme-handler/https", "x-scheme-handler/http", "text/html")),
    Role("mail", "Mail", ("x-scheme-handler/mailto",)),
    Role("calendar", "Calendar", ("text/calendar",)),
    Role("music", "Music", ("audio/mpeg", "audio/flac", "audio/ogg", "audio/x-wav", "audio/mp4")),
    Role("video", "Video", ("video/mp4", "video/x-matroska", "video/webm", "video/quicktime")),
    Role("images", "Images", ("image/png", "image/jpeg", "image/gif", "image/webp", "image/svg+xml")),
    Role("pdf", "PDF", ("application/pdf",)),
    Role(
        "documents",
        "Documents",
        (
            "application/vnd.oasis.opendocument.text",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
    ),
    Role("text", "Text editor", ("text/plain",)),
    Role("code", "Code editor", ("text/x-python", "application/x-shellscript", "text/x-csrc", "application/json")),
    Role("files", "File manager", ("inode/directory",)),
    Role(
        "archives",
        "Archives",
        ("application/zip", "application/x-tar", "application/x-7z-compressed", "application/gzip"),
    ),
)
TERMINAL = Role("terminal", "Terminal", ())


def desktop_info(app_id: str) -> Gio.DesktopAppInfo | None:
    """The installed app with this id (None: not installed; PyGObject raises instead of returning NULL)."""
    try:
        return Gio.DesktopAppInfo.new(app_id)
    except TypeError:
        return None


def app_name(app_id: str) -> str:
    """An app's name (its id when it is not installed)."""
    info = desktop_info(app_id)
    return info.get_display_name() if info is not None else app_id


class DefaultApps:
    """Reads and sets default apps for the user."""

    def __init__(self, config_home: Path) -> None:
        """``config_home`` holds xdg-terminals.list (GIO finds mimeapps.list itself)."""
        self.terminals = config_home / "xdg-terminals.list"

    # File types and roles -------------------------------------------------------------------------------------

    def capable(self, content_type: str) -> list[tuple[str, str]]:
        """(id, name) of apps that open ``content_type``."""
        found: dict[str, str] = {}
        for info in Gio.AppInfo.get_all_for_type(content_type):
            app_id = info.get_id()
            if app_id:
                found[app_id] = info.get_display_name()
        return sorted(found.items(), key=lambda item: item[1].lower())

    def default(self, content_type: str) -> str:
        """The app id that opens ``content_type`` ("" for none)."""
        info = Gio.AppInfo.get_default_for_type(content_type, False)  # noqa: FBT003 - GIO's positional flag
        return (info.get_id() or "") if info is not None else ""

    def set_default(self, content_type: str, app_id: str) -> None:
        """Open ``content_type`` with ``app_id``."""
        info = desktop_info(app_id)
        if info is None or app_id not in {i for i, _ in self.capable(content_type)}:
            msg = f"{app_id} cannot open {content_type}"
            raise SettingError(msg)
        try:
            info.set_as_default_for_type(content_type)
        except GLib.Error as err:
            msg = f"the default was not saved: {err.message}"
            raise SettingError(msg) from err

    def reset(self, content_type: str) -> None:
        """Back to the system's default for ``content_type`` (the user's choices for it are removed)."""
        Gio.AppInfo.reset_type_associations(content_type)

    def role_apps(self, role: Role) -> list[tuple[str, str]]:
        """Apps that can fill ``role``."""
        if role is TERMINAL:
            apps = [
                i
                for i in Gio.AppInfo.get_all()
                if isinstance(i, Gio.DesktopAppInfo) and TERMINAL_CATEGORY in (i.get_categories() or "").split(";")
            ]
            return sorted(((a.get_id() or "", a.get_display_name()) for a in apps), key=lambda x: x[1].lower())
        return self.capable(role.types[0])

    def role_default(self, role: Role) -> str:
        """The app filling ``role``."""
        if role is TERMINAL:
            return self.terminal()
        return self.default(role.types[0])

    def set_role(self, role: Role, app_id: str) -> None:
        """Use ``app_id`` for every type of ``role`` it can open."""
        if role is TERMINAL:
            self.set_terminal(app_id)
            return
        self.set_default(role.types[0], app_id)
        for content_type in role.types[1:]:
            if app_id in {i for i, _ in self.capable(content_type)}:
                self.set_default(content_type, app_id)

    def reset_role(self, role: Role) -> None:
        """Back to the system defaults for ``role``."""
        if role is TERMINAL:
            self.terminals.unlink(missing_ok=True)
            return
        for content_type in role.types:
            self.reset(content_type)

    def reset_all(self, content_types: Sequence[str]) -> int:
        """Reset every type in ``content_types`` (and the terminal); returns how many."""
        for content_type in content_types:
            self.reset(content_type)
        self.terminals.unlink(missing_ok=True)
        return len(content_types)

    def file_types(self, query: str, limit: int) -> list[str]:
        """Registered file types matching ``query`` (by type or description), at most ``limit``."""
        words = query.lower().split()
        found = []
        for content_type in sorted(Gio.content_types_get_registered()):
            text = f"{content_type} {Gio.content_type_get_description(content_type)}".lower()
            if all(w in text for w in words):
                found.append(content_type)
                if len(found) >= limit:
                    break
        return found

    # Terminal -------------------------------------------------------------------------------------------------

    def terminal(self) -> str:
        """The preferred terminal (the first entry of xdg-terminals.list), or ""."""
        try:
            lines = self.terminals.read_text(encoding="utf-8").splitlines()
        except OSError:
            return ""
        return next((line.strip() for line in lines if line.strip() and not line.startswith("#")), "")

    def set_terminal(self, app_id: str) -> None:
        """Prefer ``app_id`` as the terminal."""
        if app_id not in {i for i, _ in self.role_apps(TERMINAL)}:
            msg = f"{app_id} is not a terminal"
            raise SettingError(msg)
        self.terminals.parent.mkdir(parents=True, exist_ok=True)
        others = [line for line in self._lines() if line != app_id]
        self.terminals.write_text("\n".join([app_id, *others]) + "\n", encoding="utf-8")

    def _lines(self) -> list[str]:
        try:
            return [ln.strip() for ln in self.terminals.read_text(encoding="utf-8").splitlines() if ln.strip()]
        except OSError:
            return []
