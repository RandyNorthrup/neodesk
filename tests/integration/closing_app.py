# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""An app with unsaved work: asked to close, it stays open until the test lets it go.

``closing_app.py <folder>`` adds a line to ``asked`` in the folder each time its window is asked to close, and closes
once ``may-close`` exists there.
"""

import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402 - must follow gi.require_version

TICK_MS = 50


def main() -> None:
    """Show the window and wait."""
    folder = Path(sys.argv[1])
    loop = GLib.MainLoop()
    window = Gtk.Window(title="Unsaved work", default_width=400, default_height=300)

    def asked(_window: Gtk.Window) -> bool:
        with (folder / "asked").open("a", encoding="utf-8") as log:
            log.write("asked\n")
        return True  # it stays

    def look() -> bool:
        if not (folder / "may-close").exists():
            return True
        window.destroy()
        loop.quit()
        return False

    window.connect("close-request", asked)
    GLib.timeout_add(TICK_MS, look)
    window.present()
    loop.run()


if __name__ == "__main__":
    main()
