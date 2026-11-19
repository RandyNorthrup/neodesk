"""Shows every Settings page (Advanced sections expanded) for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.settings_app import build  # noqa: E402

PAGE = sys.argv[1] if len(sys.argv) > 1 else "appearance"
RUN_FOR_MS = 20000


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("rose-gold"))
    settings, _desktop = build()
    settings.surface.window.connect("map", lambda *_: print("mapped", flush=True))
    settings.open(PAGE)
    page = settings.page(PAGE)
    if hasattr(page, "expander"):
        page.expander.set_expanded(True)
    loop = GLib.MainLoop()

    def stop() -> bool:
        loop.quit()
        return False

    GLib.timeout_add(RUN_FOR_MS, stop)
    loop.run()
    return 0


sys.exit(main())
