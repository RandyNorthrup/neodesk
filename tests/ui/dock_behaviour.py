"""Drives the dock inside a real compositor and prints one result per line."""

import sys
from collections.abc import Callable

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.dock import wake, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

SETTLE_MS = 300
BURST_WAIT_MS = 900
POLL_MS = 30


def when_settled(dock: window.Dock, then: Callable[[], object]) -> None:
    """Call ``then`` once the orb has finished easing (it grows and dims gradually)."""

    def poll() -> bool:
        if dock.orb_settling:
            return True
        then()
        return False

    GLib.timeout_add(POLL_MS, poll)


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

    far: list[float] = []

    def step_rest() -> bool:
        cx, cy = dock.orb_centre_at(wake.REST_SCALE)
        print(f"tiles hidden at rest: {visible_tiles() == 0}", flush=True)
        far.append(dock.orb_button.get_opacity())
        dock._moved(motion, cx + 40, cy)
        just_after = dock.orb_button.get_opacity()
        print(f"the orb does not jump when the pointer comes near: {just_after < far[0] + 0.05}", flush=True)
        when_settled(dock, step_near)
        return False

    def step_near() -> None:
        near = dock.orb_button.get_opacity()
        approached = near > far[0] and abs(far[0] - wake.REST_OPACITY) < 0.01
        print(f"orb brightens as the pointer approaches: {approached}", flush=True)
        dock._left(motion)
        when_settled(dock, step_left)

    def step_left() -> None:
        rested = abs(dock.orb_button.get_opacity() - wake.REST_OPACITY) < 0.01
        print(f"orb rests when the pointer leaves: {rested}", flush=True)
        dock.toggle()
        GLib.timeout_add(BURST_WAIT_MS, step_open)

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
        dock.reduced_motion = False
        dock.open()
        GLib.timeout_add(BURST_WAIT_MS, step_apex_animated)
        return False

    def step_apex_animated() -> bool:
        # The tiles fold back first and All applications appears once they are in, so it never opens over the
        # folding dock (or moves as the dock goes).
        dock.tiles[dock.apex][0].emit("clicked")
        waited = len(opened_all) == 1
        GLib.timeout_add(BURST_WAIT_MS, lambda: step_apex_opened(waited=waited))
        return False

    def step_apex_opened(*, waited: bool) -> bool:
        print(f"All applications opens once the dock has folded: {waited and opened_all == [True, True]}", flush=True)
        dock.reduced_motion = True
        dock.wake()
        when_settled(dock, step_woken)
        return False

    def step_woken() -> None:
        print(f"wake makes the orb fully visible: {dock.orb_button.get_opacity() > 0.99}", flush=True)
        dock.set_pins(apps[:1])
        print(f"re-pinning rebuilds the tiles: {len(dock.tiles) == 2}", flush=True)
        dock.open()
        print(f"opening shows the click catcher: {dock.catcher.get_visible()}", flush=True)
        click = next(c for c in dock.catcher.observe_controllers() if isinstance(c, Gtk.GestureClick))
        click.emit("pressed", 1, 10.0, 10.0)
        print(
            f"a click away from the dock closes it: {not dock.is_open and not dock.catcher.get_visible()}", flush=True
        )
        orb = dock.orb
        orb.set_awake(False)  # still awake from the wake() above
        print(
            f"the resting orb uses a timer, not the frame clock: {orb._timer is not None and orb._tick_id is None}",
            flush=True,
        )
        orb.set_awake(True)
        print(f"the awake orb follows the frame clock: {orb._tick_id is not None and orb._timer is None}", flush=True)
        orb.reduced_motion = True
        print(f"reduced motion stops the orb: {orb._tick_id is None and orb._timer is None}", flush=True)
        loop.quit()

    GLib.timeout_add(SETTLE_MS, step_rest)
    loop.run()
    return 0


sys.exit(main())
