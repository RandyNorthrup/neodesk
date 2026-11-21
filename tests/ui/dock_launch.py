"""AC-DOCK-4 through the dock's real launch path, as Surfaces wires it.

A tile starts its app with launching.launch_app (gio launch in a systemd scope; the test's systemd-run runs the
command and records how it was asked), and the dock folds back.
"""

import os
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries, launching  # noqa: E402
from neodesk.dock import window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

LAUNCHED = Path(os.environ["NEODESK_TEST_LAUNCHED"])  # the fixture app writes here when it runs
RECORD = Path(os.environ["NEODESK_TEST_SYSTEMD_RUN"])  # the test's systemd-run writes its arguments here


def main() -> int:
    Gtk.init()
    theme = model.builtin("rose-gold")
    style.Stylesheet(theme)
    apps = [app for app in desktop_entries.installed() if app.name == "Launch Probe"]
    dock = window.Dock(theme, config.DockConfig(), True, launching.launch_app, lambda: None)  # as Surfaces builds it
    dock.set_pins(apps)
    dock.show()
    loop = GLib.MainLoop()

    def press() -> bool:
        dock.open()
        tile = next(tile for tile, app in dock.tiles if app is not None)
        tile.grab_focus()
        tile.activate()  # Enter on the focused tile
        when(LAUNCHED.is_file, finished)
        return False

    def finished() -> None:
        ran = LAUNCHED.is_file() and LAUNCHED.read_text(encoding="utf-8").strip() == "ran"
        print(f"the tile starts its app: {ran}", flush=True)
        asked = RECORD.read_text(encoding="utf-8").split("\0") if RECORD.is_file() else []
        scoped = asked[: len(launching.SYSTEMD_RUN) - 1] == list(launching.SYSTEMD_RUN[1:])
        print(f"in its own systemd scope, through gio launch: {scoped and 'gio' in asked}", flush=True)
        print(f"and the dock folds back into the orb: {not dock.is_open}", flush=True)
        loop.quit()

    GLib.timeout_add(500, press)
    loop.run()
    return 0


sys.exit(main())
