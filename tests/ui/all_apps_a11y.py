"""Shows All applications for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.all_apps import window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui import scratch_home  # noqa: E402

RUN_FOR_MS = 20000
SHOWN_MS = 600


def announce() -> bool:
    print("mapped", flush=True)  # the probe waits for this line
    return False


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    overlay = window.AllApps(scratch_home.test_dirs(), lambda _pins: None, launch=lambda _f: None)
    overlay.open()
    GLib.timeout_add(SHOWN_MS, announce)
    loop = GLib.MainLoop()
    GLib.timeout_add(RUN_FOR_MS, loop.quit)
    loop.run()
    return 0


sys.exit(main())
