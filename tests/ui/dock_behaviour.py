"""Drives the dock inside a real compositor and prints one result per line."""

import dataclasses
import os
import subprocess
import sys
import time
from collections.abc import Callable
from pathlib import Path

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.bar import thumbnails  # noqa: E402
from neodesk.dock import wake, window  # noqa: E402
from neodesk.theme import model  # noqa: E402
from neodesk.ui import style  # noqa: E402

SETTLE_MS = 300
APPS_WAIT_S = 5.0  # GIO notices new desktop files through a file monitor
APPS_SETTLE_MS = 1500
LATER_ID = "test-later.desktop"
LATER_FILE = Path(os.environ["XDG_DATA_HOME"]) / "applications" / LATER_ID
LATER_ENTRY = "[Desktop Entry]\nType=Application\nName=Later\nExec=/usr/bin/true\n"
BURST_WAIT_MS = 900
POLL_MS = 30
TWO_OUTPUTS = 2
SWAYMSG = "/usr/bin/swaymsg"  # by full path: the tests shadow the user's tools, and this is the test's own Sway
GRIM = "/usr/bin/grim"
ORB_AREA_PX = 160  # the resting orb sits in this square at the bottom centre


def monitors() -> list[str]:
    display = Gdk.Display.get_default()
    assert display is not None
    found = [display.get_monitors().get_item(i) for i in range(display.get_monitors().get_n_items())]
    return [m.get_connector() or "" for m in found if isinstance(m, Gdk.Monitor)]


def orb_drawn_on(output: str) -> bool:
    """Whether the orb's pixels are on ``output``: its bottom centre differs from the empty corner (a screenshot)."""
    plain = {k: v for k, v in os.environ.items() if k != "LD_PRELOAD"}  # this process preloads gtk4-layer-shell
    shot = subprocess.run([GRIM, "-t", "ppm", "-o", output, "-"], check=True, capture_output=True, env=plain)  # noqa: S603
    image = thumbnails.decode_ppm(shot.stdout)
    assert image is not None
    pixels, stride, channels = image.get_pixels(), image.get_rowstride(), image.get_n_channels()

    def at(x: int, y: int) -> bytes:
        start = y * stride + x * channels
        return bytes(pixels[start : start + 3])

    corner = at(0, image.get_height() - 1)
    middle = image.get_width() // 2
    return any(
        at(x, y) != corner
        for y in range(image.get_height() - ORB_AREA_PX, image.get_height())
        for x in range(middle - ORB_AREA_PX // 2, middle + ORB_AREA_PX // 2)
    )


def follow_monitor(dock: window.Dock, apps: list[desktop_entries.App], then: Callable[[], None]) -> None:
    """The dock goes to the output its settings name, and back to the compositor's choice when that is empty."""
    socket = str(next(Path(os.environ["XDG_RUNTIME_DIR"]).glob("sway-ipc.*.sock")))
    plain = {k: v for k, v in os.environ.items() if k != "LD_PRELOAD"}  # this process preloads gtk4-layer-shell
    subprocess.run([SWAYMSG, "-s", socket, "create_output"], check=True, capture_output=True, env=plain)  # noqa: S603
    deadline = time.monotonic() + APPS_WAIT_S

    def added() -> bool:
        named = [m for m in monitors() if m]  # GTK learns a new output's name a moment after listing it
        if len(named) < TWO_OUTPUTS and time.monotonic() < deadline:
            return True
        target = monitors()[-1]  # the output just created: the dock is not on it yet
        dock.apply_settings(dataclasses.replace(dock.settings, monitor=target), apps)
        GLib.timeout_add(SETTLE_MS * 2, lambda: moved(target))
        return False

    def moved(target: str) -> bool:
        first = next(m for m in monitors() if m != target)
        moved_there = orb_drawn_on(target) and not orb_drawn_on(first)
        print(f"the dock moves to the monitor its settings name: {moved_there}", flush=True)
        dock.apply_settings(dataclasses.replace(dock.settings, monitor="NOT-CONNECTED-9"), apps)
        GLib.timeout_add(SETTLE_MS * 2, absent)
        return False

    def absent() -> bool:
        on_one = sum(orb_drawn_on(m) for m in monitors()) == 1
        print(f"a monitor that is not connected leaves the choice to the compositor: {on_one}", flush=True)
        then()
        return False

    GLib.timeout_add(POLL_MS, added)


def follow_installs(dock: window.Dock, loop: GLib.MainLoop) -> None:
    """Pins follow apps being installed and removed, and never change while the dock is open."""

    def pinned_ids() -> list[str]:
        return [app.id for _tile, app in dock.tiles if app is not None]

    def step_installed() -> None:
        print(f"installing it adds its tile: {pinned_ids() == [LATER_ID]}", flush=True)
        dock.open()
        LATER_FILE.unlink()
        GLib.timeout_add(APPS_SETTLE_MS, step_removed_while_open)

    def step_removed_while_open() -> bool:
        print(f"tiles never change under the pointer: {pinned_ids() == [LATER_ID] and dock.pins_stale}", flush=True)
        dock.close()
        print(f"removing it takes its tile away, once the dock closes: {pinned_ids() == []}", flush=True)
        loop.quit()
        return False

    deadline = time.monotonic() + APPS_WAIT_S

    def poll_installed() -> bool:
        if pinned_ids() == [LATER_ID] or time.monotonic() > deadline:
            step_installed()
            return False
        return True

    # A pin for an app that is not installed yet.
    dock.apply_settings(config.DockConfig(pinned=(LATER_ID,)), desktop_entries.installed())
    dock.follow_installed_apps()
    print(f"a pinned app that is not installed has no tile: {pinned_ids() == []}", flush=True)
    LATER_FILE.write_text(LATER_ENTRY, encoding="utf-8")
    GLib.timeout_add(POLL_MS, poll_installed)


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
    tiles_when_opened: list[int] = []

    def open_all() -> None:
        opened_all.append(True)
        tiles_when_opened.append(visible_tiles())

    dock = window.Dock(theme, config.DockConfig(), False, launched.append, open_all)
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
        print(f"esc closes the dock at once: {visible_tiles() == 0 and not dock.is_open}", flush=True)
        GLib.timeout_add(SETTLE_MS, step_closed)
        return False

    def step_closed() -> bool:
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
        # The dock is gone before All applications opens, so the menu never appears over it (or moves as it goes).
        tiles_when_opened.clear()
        dock.tiles[dock.apex][0].emit("clicked")
        gone_first = tiles_when_opened == [0] and not dock.is_open
        print(f"the dock is gone the moment All applications opens: {gone_first}", flush=True)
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
        follow_monitor(dock, apps, lambda: follow_installs(dock, loop))

    GLib.timeout_add(SETTLE_MS, step_rest)
    loop.run()
    return 0


sys.exit(main())
