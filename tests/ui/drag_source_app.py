# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Another app's drag (OPS-16's tests): a window whose whole face drags the files named on its command line.

It stands in for any app that drags files out (a browser's download, another file manager): a GTK 4 drag source
offering a file list (``text/uri-list``), every action allowed. Started by a test, in the test's session only. Each
action the compositor says the place under the pointer took (the drag's ``selected-action``) is written as a line to
the file named by ``NEODESK_TEST_DRAG_ACTIONS``, so a test lets go only once it has been taken.
"""

import os
import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, GObject, Gtk  # noqa: E402 - after the versions are chosen

TITLE = "Drag source"
ACTIONS = "NEODESK_TEST_DRAG_ACTIONS"
NAMES = {Gdk.DragAction.MOVE: "move", Gdk.DragAction.COPY: "copy", Gdk.DragAction.LINK: "link"}
NONE = "none"


def told(drag: Gdk.Drag, _spec: GObject.ParamSpec) -> None:
    """Write the action the place under the pointer took ("none" for none)."""
    action = drag.get_selected_action()
    taken = [name for flag, name in NAMES.items() if action & flag]
    with Path(os.environ[ACTIONS]).open("a", encoding="utf-8") as out:
        out.write((taken[0] if taken else NONE) + "\n")


def main() -> None:
    """Show the window until it is closed or killed."""
    files = [Gio.File.new_for_path(path) for path in sys.argv[1:]]
    app = Gtk.Application(application_id="org.neodesk.tests.DragSource", flags=Gio.ApplicationFlags.NON_UNIQUE)

    def activate(app: Gtk.Application) -> None:
        face = Gtk.Label(label=TITLE, hexpand=True, vexpand=True)
        source = Gtk.DragSource(actions=Gdk.DragAction.COPY | Gdk.DragAction.MOVE | Gdk.DragAction.LINK)
        value = GObject.Value(Gdk.FileList.__gtype__, Gdk.FileList.new_from_array(files))
        source.connect("prepare", lambda *_: Gdk.ContentProvider.new_for_value(value))
        source.connect("drag-begin", lambda _source, drag: drag.connect("notify::selected-action", told))
        face.add_controller(source)
        window = Gtk.ApplicationWindow(application=app, title=TITLE, child=face)
        window.present()

    app.connect("activate", activate)
    app.run([])


if __name__ == "__main__":
    main()
