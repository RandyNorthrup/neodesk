"""Notifications through mako: do not disturb, position, per-app mute, timeout and history.

NeoDesk's settings are written as two marked blocks in mako's configuration: global options just before the
first section (so they win over the user's own globals) and per-app and do-not-disturb sections at the end. When
NeoDesk themes mako, the blocks go into its template and the theme is re-rendered, so a theme change keeps them.
"""

import json
import re
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path

from neodesk import config
from neodesk.settings.backends.tools import Runner, run_tool
from neodesk.settings.controls import SettingError

DND = "do-not-disturb"
TOP_START, TOP_END = "# >>> NeoDesk notifications (global)", "# <<< NeoDesk notifications (global)"
END_START, END_END = "# >>> NeoDesk notifications (apps)", "# <<< NeoDesk notifications (apps)"
MS_PER_S = 1000
_BLOCK = re.compile(r"(?ms)^# >>> NeoDesk notifications \((global|apps)\)\n.*?^# <<< NeoDesk notifications \(\1\)\n?")
_APP_NAME = re.compile(r"[^\]\"\n]{1,100}")

type Rerender = Callable[[], None]


@dataclass(frozen=True)
class Note:
    """A notification in the history."""

    app: str
    summary: str


def render_blocks(settings: config.NotificationsConfig) -> tuple[str, str]:
    """(global block, apps block) for ``settings``."""
    top = [TOP_START]
    if settings.position:
        top.append(f"anchor={settings.position}")
    if settings.timeout_seconds >= 0:
        top.append(f"default-timeout={settings.timeout_seconds * MS_PER_S}")
    if settings.history >= 0:
        top.append(f"max-history={settings.history}")
    end = [END_START, f"[mode={DND}]", "invisible=1"]
    for app in settings.muted:
        end += [f'[app-name="{app}"]', "invisible=1"]
    return "\n".join([*top, TOP_END]) + "\n", "\n".join([*end, END_END]) + "\n"


def with_blocks(text: str, settings: config.NotificationsConfig) -> str:
    """The configuration ``text`` with NeoDesk's blocks replaced (everything else kept as it was)."""
    text = _BLOCK.sub("", text)
    top, end = render_blocks(settings)
    lines = text.splitlines(keepends=True)
    first_section = next((i for i, line in enumerate(lines) if line.lstrip().startswith("[")), len(lines))
    body = "".join(lines[:first_section]) + top + "".join(lines[first_section:])
    return body + ("" if body.endswith("\n") or not body else "\n") + end


def effective(text: str, key: str) -> str | None:
    """A global option's value as mako reads it (the last one before the first section)."""
    value = None
    for line in text.splitlines():
        if line.lstrip().startswith("["):
            break
        name, sep, found = line.partition("=")
        if sep and name.strip() == key:
            value = found.strip()
    return value


class Notifications:
    """mako for Settings."""

    def __init__(self, config_file: Path, template: Path, rerender: Rerender, run: Runner = run_tool) -> None:
        """``config_file`` is mako's configuration; ``template`` NeoDesk's themed copy (used when it exists)."""
        self.config_file, self.template, self.rerender, self.run = config_file, template, rerender, run

    def _source(self) -> Path:
        return self.template if self.template.exists() else self.config_file

    def text(self) -> str:
        """The configuration NeoDesk edits."""
        try:
            return self._source().read_text(encoding="utf-8")
        except OSError:
            return ""

    def apply(self, settings: config.NotificationsConfig) -> None:
        """Write ``settings`` into mako's configuration and reload mako."""
        for app in settings.muted:
            if not _APP_NAME.fullmatch(app):
                msg = f"{app!r} is not an app name mako can match"
                raise SettingError(msg)
        source = self._source()
        source.parent.mkdir(parents=True, exist_ok=True)
        source.write_text(with_blocks(self.text(), settings), encoding="utf-8")
        if source == self.template:
            self.rerender()  # renders the template to mako's config and reloads mako
        else:
            self.run(["makoctl", "reload"])

    def position(self) -> str:
        """Where notifications appear now."""
        return effective(self.text(), "anchor") or "top-right"

    def timeout_seconds(self) -> int:
        """Seconds a notification stays (0: until dismissed)."""
        value = effective(self.text(), "default-timeout") or "0"
        return int(value) // MS_PER_S if value.isdigit() else 0

    def history_size(self) -> int:
        """How many notifications the history keeps."""
        value = effective(self.text(), "max-history") or "5"
        return int(value) if value.isdigit() else 5

    def dnd(self) -> bool:
        """Whether do not disturb is on."""
        try:
            return DND in self.run(["makoctl", "mode"]).split()
        except SettingError:
            return False

    def set_dnd(self, on: bool) -> None:  # noqa: FBT001 - a switch
        """Turn do not disturb on or off (until the next login)."""
        self.run(["makoctl", "mode", "-a" if on else "-r", DND])

    def history(self) -> list[Note]:
        """Recent notifications, newest first."""
        try:
            items = json.loads(self.run(["makoctl", "history", "-j"]) or "[]")
        except SettingError, ValueError:
            return []
        if not isinstance(items, list):  # makoctl printed something else (a number, null): no history
            return []
        return [
            Note(str(i.get("app_name") or "Unknown app"), str(i.get("summary") or ""))
            for i in items
            if isinstance(i, dict)
        ]

    def restore(self) -> str:
        """Show the most recent notification again."""
        self.run(["makoctl", "restore"])
        return "Shown again"
