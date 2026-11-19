"""Drives the dock inside a real compositor and prints one result per line."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.dock import wake, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

SETTLE_MS = 300
BURST_WAIT_MS = 900


def main() -> int:
    Gtk.init()
    theme = model.builtin("rose-gold")
    style.Stylesheet(theme)
    launched: list[str] = []
    opened_all: list[bool] = []
    apps = desktop_entries.installed()
    dock = window.Dock(theme, config.DockConfig(), False, launched.append, lambda: opened_all.append(True))
    dock.set_pins(apps)
    dock.show()
    loop = GLib.MainLoop()
    keys = Gtk.EventControllerKey()
    motion = Gtk.EventControllerMotion()

    def visible_tiles() -> int:
        return sum(1 for tile, _ in dock.tiles if tile.get_visible() and tile.get_opacity() > 0.99)

    def step_rest() -> bool:
        cx, cy = dock.orb_centre
        print(f"tiles hidden at rest: {visible_tiles() == 0}", flush=True)
        far = dock.orb_button.get_opacity()
        dock._moved(motion, cx, cy - 60)
        near = dock.orb_button.get_opacity()
        print(
            f"orb brightens as the pointer approaches: {near > far and abs(far - wake.REST_OPACITY) < 0.01}", flush=True
        )
        dock._left(motion)
        print(
            f"orb rests when the pointer leaves: {abs(dock.orb_button.get_opacity() - wake.REST_OPACITY) < 0.01}",
            flush=True,
        )
        dock.toggle()
        GLib.timeout_add(BURST_WAIT_MS, step_open)
        return False

    def step_open() -> bool:
        print(f"open shows every tile: {visible_tiles() == len(apps) + 1}", flush=True)
        dock._key_pressed(keys, Gdk.KEY_Escape, 0, Gdk.ModifierType(0))
        GLib.timeout_add(BURST_WAIT_MS, step_closed)
        return False

    def step_closed() -> bool:
        print(f"esc folds the tiles back: {visible_tiles() == 0 and not dock.is_open}", flush=True)
        dock.reduced_motion = True
        dock.open()
        print(f"reduced motion opens instantly: {visible_tiles() == len(apps) + 1}", flush=True)
        app_tile = next(tile for tile, app in dock.tiles if app is not None)
        app_tile.emit("clicked")
        print(f"a tile launches its app and closes: {launched == [apps[0].filename] and not dock.is_open}", flush=True)
        dock.open()
        dock.tiles[dock.apex][0].emit("clicked")
        print(f"the apex tile opens All applications: {opened_all == [True]}", flush=True)
        dock.wake()
        print(f"wake makes the orb fully visible: {dock.orb_button.get_opacity() > 0.99}", flush=True)
        dock.set_pins(apps[:1])
        print(f"re-pinning rebuilds the tiles: {len(dock.tiles) == 2}", flush=True)
        loop.quit()
        return False

    GLib.timeout_add(SETTLE_MS, step_rest)
    loop.run()
    return 0


sys.exit(main())
