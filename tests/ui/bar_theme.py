"""Switches a running bar's theme and reports the colour drawn at its left edge, before and after."""

import os
import subprocess
import sys
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config  # noqa: E402
from neodesk.bar import bars, theming, thumbnails  # noqa: E402
from neodesk.theme import model  # noqa: E402

GRIM = "/usr/bin/grim"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
SETTLE_MS = 500


def left_edge() -> tuple[int, int, int]:
    plain = {k: v for k, v in os.environ.items() if k != "LD_PRELOAD"}  # this process preloads gtk4-layer-shell
    shot = subprocess.run([GRIM, "-t", "ppm", "-g", "0,10 1x1", "-"], check=True, capture_output=True, env=plain)  # noqa: S603
    image = thumbnails.decode_ppm(shot.stdout)
    assert image is not None
    r, g, b = image.get_pixels()[:3]
    return r, g, b


def main() -> int:
    Gtk.init()
    display = Gdk.Display.get_default()
    assert display is not None
    manager = bars.Bars(config.BarConfig(enabled=True), display, bars.Feeds(None, None, None, None), Path.home())
    manager.show()
    loop = GLib.MainLoop()

    def before() -> bool:
        print(f"rose gold: {left_edge()}", flush=True)
        theming.use(model.builtin("slate"))
        GLib.timeout_add(SETTLE_MS, after)
        return False

    def after() -> bool:
        print(f"slate: {left_edge()}", flush=True)
        loop.quit()
        return False

    GLib.timeout_add(SETTLE_MS * 2, before)
    GLib.timeout_add_seconds(20, loop.quit)
    loop.run()
    return 0


sys.exit(main())
