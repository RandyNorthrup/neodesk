# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Test clients for scenarios on the nested Hyprland: a plain window and a panel over it, each a known picture.

``python -m tests.ui.pictured_windows window CLASS WIDTH HEIGHT SALT``: an undecorated GTK window of WIDTH x HEIGHT
logical pixels whose every device pixel differs from its neighbours (``colour``: red x, green y, blue the 256-pixel
block plus SALT), drawn one picture pixel to one device pixel at the output's scale.
``python -m tests.ui.pictured_windows fullscreen CLASS RED GREEN BLUE``: a fullscreen window of that one colour.
(Run it as a program: importing it re-runs the interpreter with gtk4-layer-shell preloaded.)
``python -m tests.ui.pictured_windows panel X Y WIDTH HEIGHT``: a solid blue layer surface on the top layer (where
panels and docks are) at (X, Y) logical pixels from the top-left corner.
``python -m tests.ui.pictured_windows app CLASS TITLE``: a plain solid window of app CLASS called TITLE (an open app).
Each prints ``ready`` once it is mapped and stays until its input closes.
"""

import sys

from tests.ui import layer_shell

layer_shell.ensure_preloaded()

import cairo  # noqa: E402 - after the preload re-exec
from gi.repository import GLib, Gtk  # noqa: E402

SOLID = (32, 64, 224)  # the panel's and the fullscreen window's colour
APP_SIZE = (480, 320)  # an app window's size (logical pixels; tiled, it fills its place)
APP_COLOUR = (96, 160, 96)
PANEL_CSS = "window {{ background: rgb({}, {}, {}); }}".format(*SOLID)


def colour(x: int, y: int, salt: int) -> tuple[int, int, int]:
    """The picture's colour (red, green, blue) at device pixel (x, y)."""
    return (x + salt) & 255, y & 255, ((x >> 8) * 40 + (y >> 8) * 7 + salt) & 255


def _pattern(width: int, height: int, salt: int) -> bytearray:
    """BGRA rows of the picture (cairo's ARGB32 on a little-endian machine)."""
    out = bytearray()
    for y in range(height):
        for x in range(width):
            red, green, blue = colour(x, y, salt)
            out += bytes((blue, green, red, 255))
    return out


def _window(klass: str, width: int, height: int, salt: int) -> Gtk.Window:
    window = Gtk.Window(decorated=False, title=klass)
    window.set_default_size(width, height)
    area = Gtk.DrawingArea()
    pictures: dict[int, cairo.ImageSurface] = {}

    def draw(_area: Gtk.DrawingArea, context: cairo.Context[cairo.ImageSurface], w: int, h: int) -> None:
        surface = window.get_surface()
        scale = surface.get_scale_factor() if surface is not None else 1
        if scale not in pictures:
            data = _pattern(w * scale, h * scale, salt)
            picture = cairo.ImageSurface.create_for_data(data, cairo.FORMAT_ARGB32, w * scale, h * scale)
            picture.set_device_scale(scale, scale)
            pictures[scale] = picture
        context.set_source_surface(pictures[scale], 0, 0)
        context.get_source().set_filter(cairo.FILTER_NEAREST)
        context.paint()

    area.set_draw_func(draw)
    window.set_child(area)
    return window


def _solid(window: Gtk.Window, css: str = PANEL_CSS) -> None:
    provider = Gtk.CssProvider()
    provider.load_from_string(css)
    Gtk.StyleContext.add_provider_for_display(window.get_display(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER)


def _fullscreen(klass: str, rgb: tuple[int, ...]) -> Gtk.Window:
    window = Gtk.Window(decorated=False, title=klass)
    _solid(window, "window {{ background: rgb({}, {}, {}); }}".format(*rgb))
    window.fullscreen()
    return window


def _panel(x: int, y: int, width: int, height: int) -> Gtk.Window:
    window = Gtk.Window(decorated=False)
    layer_shell.init(window, "neodesk-test-panel", layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
    layer_shell.anchor(
        window, {layer_shell.Edge.LEFT, layer_shell.Edge.TOP}, {layer_shell.Edge.LEFT: x, layer_shell.Edge.TOP: y}
    )
    window.set_default_size(width, height)
    _solid(window)
    return window


def _app(title: str) -> Gtk.Window:
    window = Gtk.Window(decorated=False, title=title)
    window.set_default_size(*APP_SIZE)
    _solid(window, "window {{ background: rgb({}, {}, {}); }}".format(*APP_COLOUR))
    return window


def main() -> int:
    """Show the window or the panel the arguments ask for, until the input closes."""
    kind, args = sys.argv[1], sys.argv[2:]
    if kind in {"window", "fullscreen", "app"}:
        GLib.set_prgname(args[0])  # the app id Hyprland calls its class
    Gtk.init()
    if kind == "window":
        window = _window(args[0], *(int(v) for v in args[1:4]))
    elif kind == "fullscreen":
        window = _fullscreen(args[0], tuple(int(v) for v in args[1:4]))
    elif kind == "app":
        window = _app(args[1])
    else:
        window = _panel(*(int(v) for v in args))
    loop = GLib.MainLoop()
    mapped: list[int] = []

    def ready(*_: object) -> None:
        if not mapped:  # once: a window shown again maps again
            mapped.append(1)
            print("ready", flush=True)

    window.connect("map", ready)

    def closed(*_: object) -> bool:
        loop.quit()
        return False

    GLib.io_add_watch(
        GLib.IOChannel.unix_new(0), GLib.PRIORITY_DEFAULT, GLib.IOCondition.HUP | GLib.IOCondition.IN, closed
    )
    window.present()
    loop.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
