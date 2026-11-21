"""AC-DOCKSET-1, -2: the running dock acts on wake on approach, the wake distance and the animation speed."""

import sys
import time

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.dock import wake, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402
from tests.ui.waiting import when  # noqa: E402

NEAR_PX = 60  # inside the default wake distance (90)
SPEEDS = (4.0, 0.25)
GIVE_UP_S = 30


def awake(dock: window.Dock, distance: float) -> bool:
    """Whether the orb is told to wake with the pointer ``distance`` px to the right of the resting orb."""
    cx, cy = dock.orb_centre_at(wake.REST_SCALE)
    dock._moved(Gtk.EventControllerMotion(), cx + distance, cy)
    woken = dock._target.scale > wake.REST_SCALE
    dock._left(Gtk.EventControllerMotion())
    return woken


def grown(dock: window.Dock, settings: config.DockConfig) -> float:
    """How much the tile under the pointer grows with ``settings``, the dock open and the pointer on the first tile."""
    dock.apply_settings(settings, desktop_entries.installed())
    dock.open()
    cx, cy = dock.orb_centre
    slot = dock.slots[0]
    dock.pointer = (cx + slot.x, cy + slot.y)
    largest = max(dock.tile_scales())
    dock.close()
    return largest


def main() -> int:
    Gtk.init()
    theme = model.builtin("rose-gold")
    style.Stylesheet(theme)
    apps = desktop_entries.installed()
    dock = window.Dock(theme, config.DockConfig(), False, lambda _f: None, lambda: None)
    dock.set_pins(apps)
    dock.show()
    loop = GLib.MainLoop()
    GLib.timeout_add_seconds(GIVE_UP_S, loop.quit)  # a step that fails must still end the scenario

    def pinned(**changes: float | bool) -> config.DockConfig:
        """Dock settings with the fixture apps pinned (applying settings resolves the pins again)."""
        return config.DockConfig(pinned=tuple(app.id for app in apps), **changes)  # type: ignore[arg-type]

    timings: list[float] = []
    speeds: list[float] = []  # the speed each burst frame was drawn at
    drawn = window.burst_frame

    def frame(*args: object, speed: float) -> object:
        speeds.append(speed)
        return drawn(*args, speed=speed)  # type: ignore[arg-type]

    window.burst_frame = frame  # type: ignore[assignment]  # records the speed the dock draws at

    def settings() -> bool:
        print(f"by default the pointer near the orb wakes it: {awake(dock, NEAR_PX)}", flush=True)
        dock.apply_settings(pinned(wake_on_approach=False), apps)
        print(f"with wake on approach off it does not: {not awake(dock, NEAR_PX)}", flush=True)
        dock.apply_settings(pinned(wake_distance=40), apps)
        print(f"a shorter wake distance leaves it asleep there: {not awake(dock, NEAR_PX)}", flush=True)
        dock.apply_settings(pinned(wake_distance=200), apps)
        print(f"a longer one wakes it from farther: {awake(dock, 150)}", flush=True)
        print(
            f"magnify on: the tile under the pointer grows: {grown(dock, pinned(magnification=1.8)) > 1.5}", flush=True
        )
        off = grown(dock, pinned(magnify=False, magnification=1.8))
        print(f"magnify off: it does not: {off == 1.0}", flush=True)
        burst(0)
        return False

    def burst(index: int) -> None:
        if index == len(SPEEDS):
            fast, slow = timings
            planned = window.burst_total_ms(dock.slots, dock.apex, SPEEDS[1]) / 1000
            # 16 times as long planned; a quarter of it is still far more than any frame-to-frame slack
            paced = set(SPEEDS) <= set(speeds)  # every frame is drawn at the set speed, not only the end timed
            print(
                f"the animation speed sets how long the burst takes: {fast < slow / 4 < planned and paced}", flush=True
            )
            loop.quit()
            return
        dock.apply_settings(pinned(animation_speed=SPEEDS[index]), apps)
        started = time.monotonic()
        dock.open()

        def done() -> None:
            timings.append(time.monotonic() - started)
            dock.close()
            when(lambda: not dock.is_open and dock._tick_id is None, lambda: burst(index + 1))

        when(lambda: dock._tick_id is None, done)

    GLib.timeout_add(800, settings)
    loop.run()
    return 0


sys.exit(main())
