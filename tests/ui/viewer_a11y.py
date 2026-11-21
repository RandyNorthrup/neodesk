"""Shows the image viewer on a picture for the accessibility probe."""

import sys

import gi

gi.require_version("GdkPixbuf", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import GdkPixbuf, Gio, GLib  # noqa: E402

from neodesk.viewer import app  # noqa: E402
from tests.ui import scratch_home  # noqa: E402

RUN_FOR_MS = 20000


def main() -> int:
    image = scratch_home.test_dirs().home / "picture.png"
    pixbuf = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, False, 8, 64, 48)
    assert pixbuf is not None
    pixbuf.savev(str(image), "png", [], [])
    viewer_app = app.ViewerApp()

    def opened() -> None:
        shown = viewer_app.viewers[0].window  # presented by now, and perhaps already mapped
        if shown.get_mapped():
            print("mapped", flush=True)
        else:
            shown.connect("map", lambda *_: print("mapped", flush=True))
        GLib.timeout_add(RUN_FOR_MS, viewer_app.quit)

    viewer_app.connect_after("open", lambda *_: opened())
    return viewer_app.run([sys.argv[0], Gio.File.new_for_path(str(image)).get_uri()])


sys.exit(main())
