# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Helper run in its own process: shows a full-screen red layer surface and reports when it is mapped."""

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tests.ui import layer_shell  # noqa: E402

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402 - after the preload re-exec

RED_CSS = "window { background: rgb(255, 0, 0); }"
SHOW_FOR_MS = 4000


def main() -> int:
    Gtk.init()
    if not layer_shell.is_supported():
        print("unsupported", flush=True)
        return 1
    provider = Gtk.CssProvider()
    provider.load_from_string(RED_CSS)
    window = Gtk.Window()
    display = window.get_display()
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    layer_shell.init(window, "neodesk-test", layer_shell.Layer.OVERLAY, layer_shell.Keyboard.NONE)
    layer_shell.anchor(window, set(layer_shell.Edge))
    loop = GLib.MainLoop()
    window.connect("map", lambda *_: print("mapped", flush=True))

    def stop() -> bool:
        loop.quit()
        return False

    GLib.timeout_add(SHOW_FOR_MS, stop)
    window.present()
    loop.run()
    return 0


sys.exit(main())
