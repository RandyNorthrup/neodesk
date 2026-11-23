"""Drives the dock inside a real compositor and prints one result per line."""

import dataclasses
import math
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
from tests.ui.waiting import when  # noqa: E402

SETTLE_MS = 300
APPS_WAIT_S = 5.0  # GIO notices new desktop files through a file monitor
APPS_SETTLE_MS = 1500
LATER_ID = "test-later.desktop"
LATER_FILE = Path(os.environ["XDG_DATA_HOME"]) / "applications" / LATER_ID
LATER_ENTRY = "[Desktop Entry]\nType=Application\nName=Later\nExec=/usr/bin/true\n"
BURST_WAIT_MS = 900
BUTTON_ACTIVATE_MS = 500  # GtkButton emits clicked ~250 ms after it is activated
POLL_MS = 30
FRAME_WAIT_MS = 1000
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


def tile_bounds(dock: window.Dock) -> list[tuple[float, float, float]]:
    """Each tile as drawn: its centre (surface coordinates) and width."""
    found = []
    for tile, _app in dock.tiles:
        ok, rect = tile.compute_bounds(dock.fixed)
        assert ok
        found.append((rect.get_x() + rect.get_width() / 2, rect.get_y() + rect.get_height() / 2, rect.get_width()))
    return found


def picked_tile(dock: window.Dock, x: float, y: float) -> int | None:
    """Which tile a click at (x, y) lands on."""
    widget = dock.fixed.pick(x, y, Gtk.PickFlags.DEFAULT)
    tiles: list[Gtk.Widget] = [tile for tile, _app in dock.tiles]
    while widget is not None and widget not in tiles:
        widget = widget.get_parent()
    return None if widget is None else tiles.index(widget)


def after_frame(dock: window.Dock, then: Callable[[], None]) -> None:
    """Call ``then`` once the dock has laid out and painted a frame: transforms just set are then in effect.

    A change that draws nothing new damages nothing, and the compositor then sends no frame: after FRAME_WAIT_MS
    ``then`` runs anyway and measures the layout as it is, which is what the screen shows.
    """
    clock = dock.window.get_frame_clock()
    assert clock is not None
    done: list[bool] = []

    def step() -> bool:
        then()
        return False

    def once(*_args: object) -> bool:
        if not done:
            done.append(True)
            clock.disconnect(paint)
            GLib.idle_add(step)
        return False

    paint = clock.connect("after-paint", once)
    GLib.timeout_add(FRAME_WAIT_MS, once)
    dock.fixed.queue_draw()


def icon_of(dock: window.Dock, index: int) -> Gtk.Image:
    image = dock.tiles[index][0].get_child()
    assert isinstance(image, Gtk.Image)
    return image


def follow_icon_theme(dock: window.Dock, then: Callable[[], None]) -> None:
    """The icons are looked up once, for the largest tile: another icon theme looks them up again."""
    before = icon_of(dock, 0).get_paintable()
    settings = Gtk.Settings.get_default()
    assert settings is not None
    previous = settings.get_property("gtk-icon-theme-name")
    settings.set_property("gtk-icon-theme-name", "hicolor")

    def rethemed() -> bool:
        print(
            f"another icon theme renders the icons again: {icon_of(dock, 0).get_paintable() is not before}", flush=True
        )
        settings.set_property("gtk-icon-theme-name", previous)
        then()
        return False

    GLib.timeout_add(SETTLE_MS, rethemed)


def on_surface(dock: window.Dock) -> list[tuple[float, float]]:
    """The tiles' resting centres in surface coordinates."""
    cx, cy = dock.orb_centre
    return [(cx + s.x, cy + s.y) for s in dock.slots]


def move_then(dock: window.Dock, x: float, y: float, step: Callable[[], None]) -> bool:
    """Move the pointer to (x, y), then call ``step`` once the dock has drawn the result."""
    dock._moved(Gtk.EventControllerMotion(), x, y)
    after_frame(dock, step)
    return False


def magnify(dock: window.Dock, apps: list[desktop_entries.App], then: Callable[[], None]) -> None:
    """AC-DOCKSET-2: arc spacing and magnification, applied together by apply_settings, in the open dock.

    Each check moves the pointer, waits for the dock to draw that, and measures the tiles as laid out.
    """
    own = dataclasses.replace(dock.settings, pinned=tuple(a.id for a in apps), arc_spacing=1.0, magnification=1.0)
    seen: dict[str, float] = {}

    def gap(bounds: list[tuple[float, float, float]]) -> float:
        (ax, ay, _), (bx, by, _) = bounds[dock.apex - 1], bounds[dock.apex]
        return math.hypot(bx - ax, by - ay) - seen["width"]

    def all_own_size() -> bool:
        return all(abs(w - seen["width"]) < 0.5 for _x, _y, w in tile_bounds(dock))

    def at_own_settings() -> None:
        bounds = tile_bounds(dock)
        seen["width"] = dock.slots[0].size
        seen["gap"] = gap(bounds)
        print(f"at magnification 1 no tile grows under the pointer: {all_own_size()}", flush=True)
        dock.close()
        dock.apply_settings(dataclasses.replace(own, arc_spacing=1.6, magnification=2.0), apps)
        dock.open()
        GLib.timeout_add(BURST_WAIT_MS, lambda: move_then(dock, *on_surface(dock)[0], grown))  # the leftmost tile

    def grown() -> None:
        bounds = tile_bounds(dock)
        ratios = [w / seen["width"] for _x, _y, w in bounds]
        spaced = abs(gap(bounds) / seen["gap"] - 1.6) < 0.02
        print(f"arc spacing scales the gap between tiles: {spaced}", flush=True)
        # The rightmost tile is two tiles along the arc from the pointer: it does not grow.
        grows = abs(ratios[0] - 2.0) < 0.02 and 1.0 < ratios[1] < 2.0 and abs(ratios[2] - 1.0) < 0.01
        print(f"the tile under the pointer grows by the magnification, and less farther along: {grows}", flush=True)
        at = on_surface(dock)
        kept = all(abs(x - sx) < 0.5 and abs(y - sy) < 0.5 for (x, y, _w), (sx, sy) in zip(bounds, at, strict=True))
        print(f"growing tiles keep their centres: {kept}", flush=True)
        # Past the resting tile's edge (half a width out), inside the doubled tile (a width out): it takes the click.
        edge = picked_tile(dock, at[0][0] - 0.8 * seen["width"], at[0][1])
        print(f"the grown tile takes clicks on all of it: {edge == 0 and picked_tile(dock, *at[0]) == 0}", flush=True)
        paintable = icon_of(dock, 0).get_paintable()
        sharp = paintable is not None and paintable.get_intrinsic_width() >= int(seen["width"] * 0.6 * 2)
        print(f"icons are rendered for the grown tile, so they stay sharp: {sharp}", flush=True)
        move_then(dock, *dock.orb_centre, shrunk)  # down on the orb, off the row of tiles

    def shrunk() -> None:
        print(f"tiles shrink back when the pointer leaves them: {all_own_size()}", flush=True)
        dock.reduced_motion = True
        move_then(dock, *on_surface(dock)[0], still)

    def still() -> None:
        print(f"reduced motion turns magnification off: {all_own_size()}", flush=True)
        dock.close()
        dock.reduced_motion = False
        overlapping(dock, apps, dataclasses.replace(own, magnification=2.0), restore)

    def restore() -> None:
        dock._left(Gtk.EventControllerMotion())  # the orb rests, and stays resting through the change below
        when_settled(dock, settled)

    def settled() -> None:
        dock.apply_settings(own, apps)  # rebuilds the tiles and puts the orb back: it must stay where it is shown
        after_frame(dock, orb_in_place)

    def orb_in_place() -> None:
        ok, rect = dock.orb_button.compute_bounds(dock.fixed)
        cx, cy = dock.orb_centre_at(rect.get_width() / dock.settings.orb_size)  # wherever it is in its easing
        x, y = rect.get_x() + rect.get_width() / 2, rect.get_y() + rect.get_height() / 2
        kept = ok and abs(x - cx) < 0.5 and abs(y - cy) < 0.5
        print(f"the orb keeps its place when the settings change: {kept}", flush=True)
        then()

    dock.reduced_motion = False
    dock.apply_settings(own, apps)
    dock.open()
    GLib.timeout_add(BURST_WAIT_MS, lambda: move_then(dock, *on_surface(dock)[0], at_own_settings))


def overlapping(
    dock: window.Dock, apps: list[desktop_entries.App], settings: config.DockConfig, then: Callable[[], None]
) -> None:
    """At the dock's own spacing, grown neighbours overlap: the tile under the pointer is drawn (and clicked) on top."""

    def on_top() -> None:
        (x, y), (nx, _ny) = on_surface(dock)[dock.apex], on_surface(dock)[dock.apex + 1]
        width = dock.slots[dock.apex].size
        overlap = x + 0.9 * width  # inside the doubled apex tile
        neighbour = tile_bounds(dock)[dock.apex + 1][2]
        on_both = overlap > nx - neighbour / 2  # the point is on the grown neighbour too
        drawn_over = on_both and picked_tile(dock, overlap, y) == dock.apex
        print(f"the tile under the pointer is drawn over its neighbours: {drawn_over}", flush=True)
        dock.close()
        follow_icon_theme(dock, then)

    dock.apply_settings(settings, apps)
    dock.open()
    GLib.timeout_add(BURST_WAIT_MS, lambda: move_then(dock, *on_surface(dock)[dock.apex], on_top))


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


def apex(dock: window.Dock, opened_all: list[bool], then: Callable[[], bool]) -> None:
    """The apex tile opens All applications; then the burst again, animated."""
    dock.open()
    dock.tiles[dock.apex][0].emit("clicked")
    print(f"the apex tile opens All applications: {opened_all == [True]}", flush=True)
    dock.reduced_motion = False
    dock.open()
    GLib.timeout_add(BURST_WAIT_MS, then)


def enter_and_close(
    dock: window.Dock, launched: list[str], expected: str, visible_tiles: Callable[[], int], then: Callable[[], None]
) -> None:
    """Enter on a tile launches it; with reduced motion the dock closes at once."""
    dock.open()
    app_tile = next(tile for tile, app in dock.tiles if app is not None)
    app_tile.grab_focus()
    launches = len(launched)
    app_tile.activate()  # what Enter (and Space) on the focused tile does; GTK clicks it once it shows pressed

    def entered() -> bool:
        print(f"enter on a tile launches its app: {launched[launches:] == [expected] and not dock.is_open}", flush=True)
        dock.open()
        dock.close()
        print(f"with reduced motion it closes at once: {visible_tiles() == 0 and dock._tick_id is None}", flush=True)
        then()
        return False

    GLib.timeout_add(BUTTON_ACTIVATE_MS, entered)


def catcher_under(dock: window.Dock, then: Callable[[], object]) -> None:
    """Check the click catcher of the dock just opened, then run ``then``.

    It is shown once the dock's frame on the overlay layer is out (under the dock, never above it), and a click on it
    closes the dock.
    """
    print(f"the click catcher waits for the dock's frame: {not dock.catcher.get_visible()}", flush=True)

    def caught() -> None:
        print(f"opening shows the click catcher: {dock.catcher.get_visible()}", flush=True)
        click = next(c for c in dock.catcher.observe_controllers() if isinstance(c, Gtk.GestureClick))
        click.emit("pressed", 1, 10.0, 10.0)
        print(
            f"a click away from the dock closes it: {not dock.is_open and not dock.catcher.get_visible()}", flush=True
        )
        then()

    when(dock.catcher.get_visible, caught)


def orb_rates(dock: window.Dock, apps: list[desktop_entries.App], loop: GLib.MainLoop) -> None:
    """The orb's drawing rates (resting, awake, reduced motion); then the magnification and following scenarios."""
    orb = dock.orb
    orb.set_awake(False)  # still awake from the wake() above
    print(
        f"the resting orb uses a timer, not the frame clock: {orb._timer is not None and orb._tick_id is None}",
        flush=True,
    )
    orb.set_awake(True)
    print(f"the awake orb follows the frame clock: {orb._tick_id is not None and orb._timer is None}", flush=True)
    dock.set_reduced_motion(True)  # what turning Animations off in Settings does
    print(f"reduced motion stops the orb: {orb._tick_id is None and orb._timer is None}", flush=True)
    magnify(dock, apps, lambda: follow_monitor(dock, apps, lambda: follow_installs(dock, loop)))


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
        enter_and_close(
            dock, launched, apps[0].filename, visible_tiles, lambda: apex(dock, opened_all, step_apex_animated)
        )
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
        catcher_under(dock, lambda: orb_rates(dock, apps, loop))

    GLib.timeout_add(SETTLE_MS, step_rest)
    loop.run()
    return 0


sys.exit(main())
