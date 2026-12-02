"""``neodesk view FILE…``: the image viewer application, the default app for pictures.

One process per session, as the prototype was: a second ``neodesk view`` hands its files over D-Bus to the viewer
already running, which opens each in its own window, and the process ends when its last window closes.
"""

import sys
from collections.abc import Sequence
from typing import override

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config, paths  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.theme import recolour as theming  # noqa: E402
from neodesk.viewer import window  # noqa: E402

APP_ID = "org.neodesk.ImageViewer"
USAGE = "neodesk view FILE\N{HORIZONTAL ELLIPSIS}   open each file in its own window\n"


class ViewerApp(Gtk.Application):
    """Opens a viewer window for each file it is given."""

    def __init__(self) -> None:
        """The application (``run`` it with the files)."""
        super().__init__(application_id=APP_ID, flags=Gio.ApplicationFlags.HANDLES_OPEN)
        self.viewers: list[window.Viewer] = []
        # Not the window's "destroy": that comes only once nothing holds the window, and Python still does.
        self.connect("window-removed", lambda _app, closed: self._removed(closed))

    @override
    def do_startup(self) -> None:
        Gtk.Application.do_startup(self)
        display = Gdk.Display.get_default()
        if display is None:
            msg = "no display: the image viewer needs the graphical session"
            raise RuntimeError(msg)
        window.install_style(display)

    @override
    def do_open(self, files: Sequence[Gio.File], _n_files: int, _hint: str) -> None:
        for file in files:
            path = file.get_path()
            if path:  # only local files (a URL has no path)
                viewer = window.Viewer(self, path)
                self.viewers.append(viewer)
                viewer.present()

    def _removed(self, closed: Gtk.Window) -> None:
        for viewer in [v for v in self.viewers if v.window is closed]:
            self.viewers.remove(viewer)
            viewer.closed()

    @override
    def do_activate(self) -> None:
        if not self.get_windows():  # started without files: nothing to show
            sys.stderr.write(USAGE)


def run(files: Sequence[str]) -> int:
    """Show ``files`` (each in its own window) until the last window closes; returns the exit status."""
    # As URIs: GApplication reads its arguments as options first, and a file name may start with "-".
    uris = [Gio.File.new_for_commandline_arg(name).get_uri() for name in files]
    theming.use(model.builtin(_theme()))  # the desktop's theme (each start reads it)
    return ViewerApp().run([sys.argv[0], *uris])


def _theme() -> str:
    try:
        return config.load(paths.resolve().config_file).appearance.theme
    except config.ConfigError:
        return config.DEFAULT.appearance.theme  # a broken config still shows pictures
