"""Shows a password prompt for the accessibility probe."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import prompt, style  # noqa: E402

RUN_FOR_MS = 20000


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("forest-green"))
    shown = prompt.Prompt()
    shown.window.connect("map", lambda *_: print("mapped", flush=True))
    fields = [prompt.Field("user", "User name", secret=False), prompt.Field("password", "Password")]
    shown.ask(prompt.Question("Office", "VPN: enter the password", fields, "Connect", "Save password"))
    loop = GLib.MainLoop()
    GLib.timeout_add(RUN_FOR_MS, loop.quit)
    loop.run()
    return 0


sys.exit(main())
