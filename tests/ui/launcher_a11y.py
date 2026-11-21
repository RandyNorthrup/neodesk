"""Shows the launcher with results for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.launcher import window  # noqa: E402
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
    dirs = scratch_home.test_dirs()
    launcher = window.Launcher(window.Environment(dirs, config.SearchConfig(web_suggestions=False), None))
    launcher.toggle()
    launcher.entry.set_text("calc")  # results to walk: the calculator app and the calculator row
    GLib.timeout_add(SHOWN_MS, announce)
    loop = GLib.MainLoop()
    GLib.timeout_add(RUN_FOR_MS, loop.quit)
    loop.run()
    return 0


sys.exit(main())
