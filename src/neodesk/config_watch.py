"""Following the config file: a running process applies hand edits (and other processes' saves) at once.

A save is several file events (NeoDesk itself writes a finished copy and renames it over the file), so the file is
read once they have settled. A file that does not parse (half-edited, or wrong) is reported and ignored: the
process keeps the settings it has.
"""

import logging
from collections.abc import Callable
from pathlib import Path

from gi.repository import Gio, GLib  # Gio and GLib have one version: nothing to require

from neodesk import config

log = logging.getLogger(__name__)
SETTLE_MS = 100  # a save is several file events: read the file once they have settled
EVENTS = frozenset(
    {
        Gio.FileMonitorEvent.CHANGES_DONE_HINT,
        Gio.FileMonitorEvent.CREATED,
        Gio.FileMonitorEvent.MOVED_IN,
        Gio.FileMonitorEvent.RENAMED,  # NeoDesk saves the config by renaming a finished copy over it
    }
)


class Follow:
    """Calls ``apply`` with the config each time the file at ``path`` changes and still parses."""

    def __init__(self, path: Path, apply: Callable[[config.Config], None], who: str) -> None:
        """Watch ``path``; ``who`` names the process in the warning about a file that does not parse."""
        self.path, self.apply, self.who = path, apply, who
        self._pending = 0
        self.monitor = Gio.File.new_for_path(str(path)).monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, None)
        self.monitor.connect("changed", self._changed)

    def _changed(
        self, _monitor: Gio.FileMonitor, _file: Gio.File, _other: Gio.File | None, event: Gio.FileMonitorEvent
    ) -> None:
        if event not in EVENTS:
            return
        if self._pending:
            GLib.source_remove(self._pending)
        self._pending = GLib.timeout_add(SETTLE_MS, self._read)

    def _read(self) -> bool:
        self._pending = 0
        try:
            settings = config.parse(self.path.read_text(encoding="utf-8"), self.path)
        except (OSError, config.ConfigError) as error:
            log.warning("%s keeps its settings: %s", self.who, error)  # a half-edited file must not take it down
            return False
        self.apply(settings)
        return False
