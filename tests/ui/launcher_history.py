"""The launcher opens without waiting for the browsers' history; websites join its results once read."""

import sqlite3
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.launcher import window  # noqa: E402
from tests.ui import scratch_home  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

VISITS = 20_000  # a well used browser: reading and weighing these is what used to hold the launcher up


def chrome_history(config_home: Path) -> None:
    profile = config_home / "google-chrome" / "Default"
    profile.mkdir(parents=True)
    conn = sqlite3.connect(profile / "History")
    conn.execute(
        "CREATE TABLE urls (url TEXT, title TEXT, visit_count INT, typed_count INT, last_visit_time INT, hidden INT)"
    )
    rows = [(f"https://site{i}.example/page", f"Page {i}", i % 50, 0, 0, 0) for i in range(VISITS)]
    rows.append(("https://zebra-crossing.example/", "Zebra crossing guide", 90, 5, 0, 0))
    conn.executemany("INSERT INTO urls VALUES (?, ?, ?, ?, ?, ?)", rows)
    conn.commit()
    conn.close()


def main() -> int:
    Gtk.init()
    dirs = scratch_home.test_dirs()
    chrome_history(dirs.config_home)
    launcher = window.Launcher(window.Environment(dirs, config.SearchConfig(browsers=("google-chrome",)), None))
    loop = GLib.MainLoop()
    GLib.timeout_add_seconds(30, loop.quit)

    def sites() -> list[str]:
        return [r.title for _, r in launcher.rows]

    def first_open() -> bool:
        launcher.toggle("zebra")
        print(f"it opens without waiting for the history: {launcher.is_open and launcher.websites is None}", flush=True)
        when(lambda: launcher.websites is not None, read)
        return False

    def read() -> None:
        print(f"the history's sites then join the results: {'Zebra crossing guide' in sites()}", flush=True)
        launcher.toggle()  # close: the history goes with it
        launcher.toggle("zebra")
        launcher.toggle()  # closed again before that read could finish
        GLib.timeout_add(1500, closed)

    def closed() -> bool:
        print(f"a launcher closed meanwhile keeps none of it: {launcher.websites is None}", flush=True)
        loop.quit()
        return False

    GLib.timeout_add(300, first_open)
    loop.run()
    return 0


sys.exit(main())
