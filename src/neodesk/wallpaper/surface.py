"""The desktop background: one background-layer surface per monitor, redrawn when settings or monitors change."""

import logging
from collections.abc import Callable
from concurrent.futures import Future, ThreadPoolExecutor
from pathlib import Path

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config  # noqa: E402
from neodesk.settings.backends import wallpaper  # noqa: E402
from neodesk.ui import layer_shell  # noqa: E402

FITS = {
    "fill": Gtk.ContentFit.COVER,
    "fit": Gtk.ContentFit.CONTAIN,
    "centre": Gtk.ContentFit.SCALE_DOWN,
    "stretch": Gtk.ContentFit.FILL,
}
SLIDESHOW_CHECK_S = 60
log = logging.getLogger(__name__)


class Wallpaper:
    """Background surfaces for every monitor."""

    def __init__(
        self, settings: config.WallpaperConfig, home_dir: str, connector: Callable[[Gdk.Monitor], str] | None = None
    ) -> None:
        """Create the surfaces (call ``show``)."""
        self.settings = settings
        self.home = home_dir
        self.connector = connector or (lambda m: m.get_connector() or "")
        self.windows: dict[str, tuple[Gtk.Window, Gtk.Picture, Gtk.CssProvider]] = {}
        # Images are decoded on a worker (a 2560x1600 wallpaper took ~0.2 s, all of it holding up the desktop's
        # main loop at login), and only when the image a surface shows changes: the slideshow check asked again
        # every minute.
        self._images: dict[str, tuple[str, float] | None] = {}
        self._decoder = ThreadPoolExecutor(1, "wallpaper")
        self._unnamed: set[Gdk.Monitor] = set()  # monitors whose name GTK does not know yet
        display = Gdk.Display.get_default()
        if display is None:
            msg = "no display"
            raise RuntimeError(msg)
        self.monitors = display.get_monitors()
        self.monitors.connect("items-changed", lambda *_: self.sync())
        GLib.timeout_add_seconds(SLIDESHOW_CHECK_S, self._tick)

    def show(self) -> None:
        """Put a surface on every monitor."""
        self.sync()

    def update(self, settings: config.WallpaperConfig) -> None:
        """Redraw with new settings."""
        self.settings = settings
        self.sync()

    def _tick(self) -> bool:
        if self.settings.slideshow_folder:
            self.sync()
        return True

    def sync(self) -> None:
        """Match the surfaces to the monitors and draw the right background on each."""
        present = {}
        for index in range(self.monitors.get_n_items()):
            monitor = self.monitors.get_item(index)
            if not isinstance(monitor, Gdk.Monitor):
                continue
            name = self.connector(monitor)
            if not name:
                # GTK lists a new monitor before it knows its name: its surface is made once it does (made without
                # a name, it stayed nameless and a second surface came for the name, a stray window on hot-plug).
                if monitor not in self._unnamed:
                    self._unnamed.add(monitor)
                    monitor.connect("notify::connector", lambda *_: self.sync())
                continue
            present[name] = monitor
        for name in set(self.windows) - set(present):
            self.windows.pop(name)[0].destroy()
            self._images.pop(name, None)
        for name, monitor in present.items():
            if name not in self.windows:
                self.windows[name] = self._surface(monitor, name)
            window, picture, provider = self.windows[name]
            chosen = wallpaper.background(self.settings, name, Path(self.home))
            provider.load_from_string(f"window.wallpaper-{_css_name(name)} {{ background: {chosen.colour}; }}")
            picture.set_content_fit(FITS.get(chosen.fit, Gtk.ContentFit.COVER))
            self._show_image(name, picture, chosen.image)
            window.present()

    def _show_image(self, name: str, picture: Gtk.Picture, image: Path | None) -> None:
        """Show ``image`` on ``picture``, decoded off the main loop; nothing to do when it is already shown."""
        try:
            wanted = (str(image), image.stat().st_mtime) if image is not None else None
        except OSError:
            wanted = None  # gone: the colour shows, as for no image
        if self._images.get(name, False) == wanted:
            return
        self._images[name] = wanted
        if wanted is None:
            picture.set_paintable(None)
            return

        def decode() -> Gdk.Texture:  # on the worker
            return Gdk.Texture.new_from_file(Gio.File.new_for_path(wanted[0]))

        def decoded(future: Future[Gdk.Texture]) -> None:  # on the worker: hand over to the main loop
            GLib.idle_add(self._decoded, name, picture, wanted, future)

        self._decoder.submit(decode).add_done_callback(decoded)

    def _decoded(self, name: str, picture: Gtk.Picture, wanted: tuple[str, float], future: Future[Gdk.Texture]) -> bool:
        if self._images.get(name) != wanted:
            return False  # another image was asked for meanwhile
        try:
            picture.set_paintable(future.result())
        except GLib.Error as error:
            log.warning("the wallpaper %s could not be shown: %s", wanted[0], error.message)
            picture.set_paintable(None)
        return False

    def _surface(self, monitor: Gdk.Monitor, name: str) -> tuple[Gtk.Window, Gtk.Picture, Gtk.CssProvider]:
        window = Gtk.Window(title=f"Wallpaper {name}")
        window.add_css_class(f"wallpaper-{_css_name(name)}")
        layer_shell.init(window, "neodesk-wallpaper", layer_shell.Layer.BACKGROUND, layer_shell.Keyboard.NONE)
        layer_shell.anchor(window, set(layer_shell.Edge))
        layer_shell.cover_others(window)
        layer_shell.set_monitor(window, monitor)
        picture = Gtk.Picture(can_shrink=True, hexpand=True, vexpand=True)
        window.set_child(picture)
        provider = Gtk.CssProvider()
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 2)
        return window, picture, provider


def _css_name(output: str) -> str:
    return "".join(ch if ch.isalnum() else "-" for ch in output) or "default"
