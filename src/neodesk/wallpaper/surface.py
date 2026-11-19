"""The desktop background: one background-layer surface per monitor, redrawn when settings or monitors change."""

from collections.abc import Callable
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
            if isinstance(monitor, Gdk.Monitor):
                present[self.connector(monitor)] = monitor
        for name in set(self.windows) - set(present):
            self.windows.pop(name)[0].destroy()
        for name, monitor in present.items():
            if name not in self.windows:
                self.windows[name] = self._surface(monitor, name)
            window, picture, provider = self.windows[name]
            chosen = wallpaper.background(self.settings, name, Path(self.home))
            provider.load_from_string(f"window.wallpaper-{_css_name(name)} {{ background: {chosen.colour}; }}")
            picture.set_content_fit(FITS.get(chosen.fit, Gtk.ContentFit.COVER))
            picture.set_file(Gio.File.new_for_path(str(chosen.image)) if chosen.image else None)
            window.present()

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
