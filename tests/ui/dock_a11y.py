"""Shows the open dock for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.dock import window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

RUN_FOR_MS = 20000


def main() -> int:
    Gtk.init()
    theme = model.builtin("forest-green")
    style.Stylesheet(theme)
    dock = window.Dock(theme, config.DockConfig(), True, lambda _f: None, lambda: None)
    dock.set_pins(desktop_entries.installed())
    dock.window.connect("map", lambda *_: print("mapped", flush=True))
    dock.show()
    dock.open()
    loop = GLib.MainLoop()

    def stop() -> bool:
        loop.quit()
        return False

    GLib.timeout_add(RUN_FOR_MS, stop)
    loop.run()
    return 0


sys.exit(main())
