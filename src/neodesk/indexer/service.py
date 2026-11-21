"""The file-index service: a full scan at start and every RESCAN_MINUTES, live updates from inotify in between.

Changes arrive through Gio directory monitors and are written in small batches. inotify drops events when its
queue overflows (a huge copy, a big checkout) and Gio does not report that, so the periodic rescan reconciles the
index. The service answers ``status`` and ``rebuild`` on the ``indexer`` socket.
"""

import os
import signal
import time
from collections.abc import Callable
from typing import TYPE_CHECKING

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib, GLibUnix  # noqa: E402 - must follow gi.require_version

from neodesk import config, ipc, paths  # noqa: E402
from neodesk.indexer import store, walker  # noqa: E402

if TYPE_CHECKING:
    from pathlib import Path

FLUSH_MS = 300
RESCAN_MINUTES = 30
SOCKET_NAME = "indexer"
SECONDS_PER_MINUTE = 60

type Log = Callable[[str], None]
type LoadRules = Callable[[], walker.Rules]


def rules_from(cfg: config.Config, home: Path) -> walker.Rules:
    """Index rules from the config."""
    roots = tuple(config.expand_home(f, home) for f in cfg.search.indexed_folders)
    excluded = frozenset(os.path.normpath(config.expand_home(f, home)) for f in cfg.search.excluded_folders)
    return walker.Rules(roots=roots, excluded=excluded)


class Indexer:
    """Keeps the store in step with the filesystem."""

    def __init__(self, db: store.Store, rules: walker.Rules, log: Log, load_rules: LoadRules | None = None) -> None:
        """Index ``rules.roots`` into ``db``; ``load_rules`` reads them afresh when a rebuild is asked for."""
        self.db = db
        self.rules = rules
        self.log = log
        self.load_rules = load_rules
        self.monitors: dict[str, Gio.FileMonitor] = {}
        self.upserts: dict[str, walker.Entry] = {}
        self.removals: set[str] = set()
        self.removals_below: set[str] = set()
        self.flush_source: int | None = None
        self.last_scan_s = 0.0

    def rescan(self) -> bool:
        """Rebuild the whole index from the filesystem; keeps the periodic timer running.

        Each folder is watched as the walk enters it, before it is read, so nothing changed during or right after
        the scan is missed (watching after the scan lost such changes until the next rescan); the index reads
        ready only once every folder is watched.
        """
        started = time.monotonic()
        folders: list[str] = []

        def entries() -> object:
            for root in self.rules.roots:
                yield from walker.walk(str(root), root, self.rules, folders, self.watch_once)

        count = self.db.replace_all(entries())  # type: ignore[arg-type]  # generator of Entry
        for folder in set(self.monitors) - set(folders):
            self.monitors.pop(folder).cancel()
        self.db.set_state(store.IndexState.READY)
        self.last_scan_s = time.monotonic() - started
        self.log(f"indexed {count} entries, watching {len(self.monitors)} folders in {self.last_scan_s:.2f} s")
        return True

    def watch_once(self, folder: str) -> bool:
        """Watch ``folder`` unless it is watched already; whether a new watch was set up."""
        if folder in self.monitors:
            return False
        self.watch(folder)
        return folder in self.monitors

    def watch(self, folder: str) -> None:
        """Monitor ``folder`` for changes."""
        try:
            monitor = Gio.File.new_for_path(folder).monitor_directory(Gio.FileMonitorFlags.WATCH_MOVES, None)
        except GLib.Error as err:
            self.log(f"cannot watch {folder}: {err.message}")
            return
        monitor.connect("changed", self.changed, folder)
        self.monitors[folder] = monitor

    def changed(
        self, monitor: Gio.FileMonitor, file: Gio.File, other: Gio.File | None, event: Gio.FileMonitorEvent, folder: str
    ) -> None:
        """Queue the change a monitor reported.

        Events about the watched folder itself (it was moved or deleted) are ignored: the parent folder's monitor
        reports the same change with the right paths. So are events still queued from a cancelled monitor.
        """
        kind = Gio.FileMonitorEvent
        path = file.get_path()
        if path is None or monitor.is_cancelled() or path == folder or self.monitors.get(folder) is not monitor:
            return
        if event in (kind.CREATED, kind.MOVED_IN):
            self.added(path)
        elif event in (kind.DELETED, kind.MOVED_OUT):
            self.removed(path)
        elif event == kind.RENAMED:
            self.removed(path)
            new_path = other.get_path() if other is not None else None
            if new_path:
                self.added(new_path)
        elif event in (kind.CHANGES_DONE_HINT, kind.ATTRIBUTE_CHANGED):
            self.added(path, subtree=False)

    def added(self, path: str, *, subtree: bool = True) -> None:
        """Index ``path`` (and, for a new folder, everything in it)."""
        name, parent = os.path.basename(path), os.path.dirname(path)
        if name in walker.SKIP_MARKERS and not self.rules.is_root(parent):
            # The folder just became build output: drop what is inside it, the marker too, as a walk would. A root's
            # own contents are always indexed, so a marker there is an ordinary file.
            self.removed_below(parent)
            return
        root = self.rules.root_of(path)
        if root is None or not walker.indexable(name) or self.rules.is_excluded(path):
            return
        try:
            st = os.lstat(path)
        except OSError:
            return
        is_dir = os.path.isdir(path) and not os.path.islink(path)
        self.removals.discard(path)
        self.upserts[path] = walker.make_entry(path, is_dir, st.st_mtime, root)
        if is_dir and subtree:
            folders: list[str] = []
            entered: list[str] = []

            def enter(folder: str) -> None:
                if self.watch_once(folder):
                    entered.append(folder)

            for entry in walker.walk(path, root, self.rules, folders, enter):
                self.upserts[entry.path] = entry
            for folder in set(entered) - set(folders):  # found to be build output once read
                self.monitors.pop(folder).cancel()
        self.schedule()

    def removed(self, path: str) -> None:
        """Forget ``path`` and everything below it (a path that is not UTF-8 was never indexed)."""
        if not walker.storable(path):
            return
        for queued in [p for p in self.upserts if p == path or p.startswith(path + os.sep)]:
            del self.upserts[queued]
        self.removals.add(path)
        for folder in [f for f in self.monitors if f == path or f.startswith(path + os.sep)]:
            self.monitors.pop(folder).cancel()
        self.schedule()

    def removed_below(self, folder: str) -> None:
        """Forget what is inside ``folder`` but keep the folder."""
        for queued in [p for p in self.upserts if p.startswith(folder + os.sep)]:
            del self.upserts[queued]
        self.removals_below.add(folder)
        for watched in [f for f in self.monitors if f == folder or f.startswith(folder + os.sep)]:
            self.monitors.pop(watched).cancel()
        self.schedule()

    def schedule(self) -> None:
        """Write queued changes soon (changes within FLUSH_MS are batched)."""
        if self.flush_source is None:
            self.flush_source = GLib.timeout_add(FLUSH_MS, self.flush)

    def flush(self) -> bool:
        """Write queued changes now."""
        self.flush_source = None
        upserts, removals, below = self.upserts, self.removals, self.removals_below
        self.upserts, self.removals, self.removals_below = {}, set(), set()
        self.db.apply(upserts.values(), removals, below)
        return False

    def status(self, _args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: counts and timing."""
        files, folders = self.db.counts()
        return {
            "files": files,
            "folders": folders,
            "watched": len(self.monitors),
            "last_scan_s": round(self.last_scan_s, 3),
        }

    def rebuild(self, _args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
        """IPC: rescan now, with the folders the config names now (Settings changes them while this runs).

        An invalid config raises ConfigError, which the caller gets as the error reply; the index is left as it is.
        """
        if self.load_rules is not None:
            self.rules = self.load_rules()
        self.db.set_state(store.IndexState.BUILDING)
        GLib.idle_add(self.rescan_once)
        return "rebuilding"

    def rescan_once(self) -> bool:
        """Rescan from an idle callback (does not repeat)."""
        self.rescan()
        return False


def serve(dirs: paths.XdgDirs | None = None, log: Log | None = None) -> int:
    """Run the indexer until SIGTERM/SIGINT."""
    xdg = dirs or paths.resolve()
    emit = log or (lambda message: print(f"neodesk-indexer: {message}", flush=True))  # noqa: T201 - journal output
    cfg = config.load(xdg.config_file)
    db = store.Store(xdg.cache_dir / store.DB_NAME)
    if db.rebuilt_from_corruption:
        emit("the index was corrupt; it was moved aside and is being rebuilt")
    db.set_state(store.IndexState.BUILDING)
    indexer = Indexer(db, rules_from(cfg, xdg.home), emit, lambda: rules_from(config.load(xdg.config_file), xdg.home))
    loop = GLib.MainLoop()
    with ipc.listening(xdg.socket(SOCKET_NAME)) as server:
        handlers: dict[str, ipc.Handler] = {"status": indexer.status, "rebuild": indexer.rebuild}

        def on_client(*_args: object) -> bool:
            ipc.answer_one(server, handlers)
            return True

        GLib.io_add_watch(
            GLib.IOChannel.unix_new(server.fileno()), GLib.PRIORITY_DEFAULT, GLib.IOCondition.IN, on_client
        )

        def stop() -> bool:
            loop.quit()
            return False

        for signum in (signal.SIGTERM, signal.SIGINT):
            GLibUnix.signal_add(GLib.PRIORITY_DEFAULT, signum, stop)
        GLib.idle_add(indexer.rescan_once)
        GLib.timeout_add_seconds(RESCAN_MINUTES * SECONDS_PER_MINUTE, indexer.rescan)
        loop.run()
        if indexer.flush_source is not None:
            indexer.flush()
    db.close()
    return 0
