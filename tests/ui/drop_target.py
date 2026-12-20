# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""An app that takes dropped files: a GTK window that writes the URI of each file dropped on it to a file.

Run in a test's headless session (``python -m tests.ui.drop_target RECORD``): it prints ``ready`` once its window is
shown, and appends one line per dropped file to RECORD, as an app receiving a drag would see it.
"""

import sys
from pathlib import Path

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, GObject, Gtk  # noqa: E402 - must follow gi.require_version

READY_MS = 500  # the window is on screen by then


def main() -> int:
    record = Path(sys.argv[1])
    app = Gtk.Application(application_id="org.neodesk.test.DropTarget")

    def dropped(_target: Gtk.DropTarget, value: GObject.Value, _x: float, _y: float) -> bool:
        files = value.get_files() if isinstance(value, Gdk.FileList) else []
        with record.open("a", encoding="utf-8") as out:
            out.writelines(f"{file.get_uri()}\n" for file in files)
        return bool(files)

    def activate(application: Gtk.Application) -> None:
        window = Gtk.ApplicationWindow(application=application, title="Drop here")
        target = Gtk.DropTarget.new(Gdk.FileList, Gdk.DragAction.COPY)
        target.connect("drop", dropped)
        label = Gtk.Label(label="Drop here")
        label.set_hexpand(True)
        label.set_vexpand(True)
        label.add_controller(target)
        window.set_child(label)
        window.present()

        def ready() -> bool:
            print("ready", flush=True)  # the test reads it on standard output
            return GLib.SOURCE_REMOVE

        GLib.timeout_add(READY_MS, ready)

    app.connect("activate", activate)
    return app.run([])


if __name__ == "__main__":
    sys.exit(main())
