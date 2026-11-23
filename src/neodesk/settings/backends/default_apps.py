"""Default apps by role and by file type.

Kept in ``~/.config/mimeapps.list`` (the standard place, so every app respects it; GIO reads it back) and the terminal
in ``~/.config/xdg-terminals.list`` (xdg-terminal-exec's list). Only the chosen types' lines in [Default
Applications] are written: GIO's own setters also add the app to [Added Associations], reset drops the user's
associations of the type from every group, and their rewrite loses the file's comments.
"""

from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path

import gi

from neodesk import paths

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402 - must follow gi.require_version

from neodesk.settings.controls import SettingError  # noqa: E402

TERMINAL_CATEGORY = "TerminalEmulator"
MIMEAPPS = "mimeapps.list"
DEFAULTS_GROUP = "Default Applications"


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


def _group_of(line: str) -> str | None:
    """The group a ``[Group]`` header line opens (None: not a header)."""
    text = line.strip()
    return text[1:-1] if text.startswith("[") and text.endswith("]") else None


def _key_of(line: str) -> str | None:
    """The key of a ``key=value`` line (None: a comment, blank line or header)."""
    text = line.strip()
    if not text or text.startswith(("#", "[")) or "=" not in text:
        return None
    return text.split("=", 1)[0].strip()


def with_defaults(text: str, choices: Mapping[str, str | None]) -> str:
    """mimeapps.list ``text`` with only the [Default Applications] lines of ``choices``' types changed.

    A type mapped to an app id gets ``type=app`` (in place of its old line, else at the end of the group); a type
    mapped to None loses its line. Every other line (other groups, other types, comments, blank lines) is kept as
    it was, byte for byte.
    """
    kept: list[str] = []
    placed: set[str] = set()
    group: str | None = None
    left_first_defaults = False
    insert_at: int | None = None  # after the last line of the first [Default Applications] group
    for line in text.splitlines(keepends=True):
        header = _group_of(line)
        if header is not None:
            left_first_defaults = left_first_defaults or group == DEFAULTS_GROUP
            group = header
        in_first = group == DEFAULTS_GROUP and not left_first_defaults
        key = _key_of(line) if group == DEFAULTS_GROUP else None
        if key is not None and key in choices:
            app_id = choices[key]
            if app_id is not None and key not in placed:
                kept.append(f"{key}={app_id}\n")
                placed.add(key)
                insert_at = len(kept) if in_first else insert_at
            continue
        kept.append(line)
        if in_first and line.strip():
            insert_at = len(kept)
    new = [f"{key}={app_id}\n" for key, app_id in choices.items() if app_id is not None and key not in placed]
    if not new:
        return "".join(kept)
    if insert_at is None:  # no [Default Applications] group yet: a new one at the end
        insert_at = len(kept)
        new = [*(["\n"] if kept and kept[-1].strip() else []), f"[{DEFAULTS_GROUP}]\n", *new]
    head = kept[:insert_at]
    if head and not head[-1].endswith("\n"):  # the file's last line had no line break
        head[-1] += "\n"
    return "".join([*head, *new, *kept[insert_at:]])


def app_name(app_id: str) -> str:
    """An app's name (its id when it is not installed)."""
    info = desktop_info(app_id)
    return info.get_display_name() if info is not None else app_id


class DefaultApps:
    """Reads and sets default apps for the user."""

    def __init__(self, config_home: Path) -> None:
        """``config_home`` holds mimeapps.list (where GIO reads the user's choices) and xdg-terminals.list."""
        self.mimeapps = config_home / MIMEAPPS
        self.terminals = config_home / "xdg-terminals.list"

    def _change_defaults(self, choices: Mapping[str, str | None]) -> None:
        """Set (app id) or remove (None) the user's default for each type, leaving the rest of mimeapps.list as is."""
        try:
            text = self.mimeapps.read_text(encoding="utf-8")
        except FileNotFoundError:
            text = ""
        except (OSError, UnicodeDecodeError) as err:
            msg = f"{self.mimeapps} cannot be read: {err}"
            raise SettingError(msg) from err
        changed = with_defaults(text, choices)
        if changed == text:
            return
        # Workaround for GIO: it caches mimeapps.list and re-reads it at once only after one of its own setters
        # (another program's write is noticed later, through a file monitor, so reading the default straight after
        # writing the file returned the old one about one time in ten). One GIO reset of a chosen type runs first
        # to drop that cache; the file is then replaced with the wanted text, which GIO reads on its next lookup.
        # (Only for the file GIO reads: GIO's reset writes the mimeapps.list of its own config folder.)
        if self.mimeapps == Path(GLib.get_user_config_dir()) / MIMEAPPS:
            Gio.AppInfo.reset_type_associations(next(iter(choices)))
        try:
            paths.write_atomic(self.mimeapps, changed)
        except OSError as err:
            msg = f"the default was not saved: {err}"
            raise SettingError(msg) from err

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
        self._change_defaults({content_type: app_id})

    def reset(self, content_type: str) -> None:
        """Back to the system's default for ``content_type`` (the user's default for it is removed)."""
        self._change_defaults({content_type: None})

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
            self._forget_terminal()
            return
        self._change_defaults(dict.fromkeys(role.types))

    def reset_all(self, content_types: Sequence[str]) -> int:
        """Reset every type in ``content_types`` (and the terminal); returns how many."""
        self._change_defaults(dict.fromkeys(content_types))
        self._forget_terminal()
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
        except OSError, UnicodeDecodeError:  # unreadable or not text: no preference
            return ""
        return next((line.strip() for line in lines if line.strip() and not line.startswith("#")), "")

    def set_terminal(self, app_id: str) -> None:
        """Prefer ``app_id`` as the terminal."""
        if app_id not in {i for i, _ in self.role_apps(TERMINAL)}:
            msg = f"{app_id} is not a terminal"
            raise SettingError(msg)
        others = [line for line in self._lines() if line != app_id]
        try:
            self.terminals.parent.mkdir(parents=True, exist_ok=True)
            self.terminals.write_text("\n".join([app_id, *others]) + "\n", encoding="utf-8")
        except OSError as err:
            raise SettingError(str(err)) from err

    def _forget_terminal(self) -> None:
        try:
            self.terminals.unlink(missing_ok=True)
        except OSError as err:
            raise SettingError(str(err)) from err

    def _lines(self) -> list[str]:
        try:
            return [ln.strip() for ln in self.terminals.read_text(encoding="utf-8").splitlines() if ln.strip()]
        except OSError, UnicodeDecodeError:
            return []
