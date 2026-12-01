"""The Arc Burst dock: the orb at the bottom centre and the tiles that burst out of it onto an arc.

At rest only a small zone around the orb receives the pointer (the rest of the surface lets clicks through to the
windows below), and the orb grows as the pointer approaches. Clicking the orb (or Enter while it has focus) bursts
the pinned apps out; clicking a tile launches it and folds the dock back. Esc or leaving the dock closes it. While it
is open, the tiles near the pointer grow by the ``magnification`` setting (not with reduced motion). The
``tile_size`` setting sizes each tile as a whole: its glass and icon are built at the tile's size and its corners and
rim scale with it (``tile_scale``), so they keep their proportions.
"""

import functools
import math
from collections.abc import Callable, Sequence
from dataclasses import dataclass

import cairo
import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gio", "2.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gsk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, GLib, Graphene, Gsk, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk import config, desktop_entries  # noqa: E402
from neodesk.dock import layout, pins, wake  # noqa: E402
from neodesk.theme.model import Theme  # noqa: E402
from neodesk.ui import a11y, layer_shell, orb  # noqa: E402

BURST_MS = 380
STAGGER_MS = 45
SURFACE_MARGIN_PX = 24
BOTTOM_MARGIN_PX = 4  # the orb grows up from just above the screen edge
# While the dock is closed it takes pointer input only in a strip along the bottom of the screen this tall (a
# window's status line), so it never takes a click meant for a window's input line just above.
WAKE_STRIP_PX = 44
FOLDED_SCALE = 0.35
LEAVE_CLOSE_MS = 1200
ICON_FRACTION = 0.6
ALL_APPS_ICON = "view-app-grid-symbolic"
FALLBACK_ICON = "application-x-executable"  # an app without an icon of its own
MICROSECONDS_PER_MS = 1000
US_PER_S = 1_000_000
ORB_EASE_S = 0.12  # the orb covers ~95 % of a change in size or brightness in three of these
SETTLED = 0.002  # close enough to the target to stop easing
FALLBACK_FPS = 60  # the first eased frame has no previous frame to measure from
TILE_RADIUS_PX = 16  # a tile's corners at the default tile size
TILE_RIM_PX = 1  # its rim at the default tile size (the glass's own)
CSS_DECIMALS = 2  # sizes in the stylesheet are written to this many decimals


def tile_scale(tile_size: int) -> float:
    """How the ``tile_size`` setting scales a tile's corners and rim: the setting over the default size.

    A tile is built at its size (its glass and icon, a share of it), and its corners and rim are the default size's
    scaled by this, so every part keeps its proportion to the tile. The tile is drawn at its size, not scaled.
    """
    return tile_size / layout.TILE_PX


def _css_px(length: float) -> str:
    """A length for the stylesheet, rounded to CSS_DECIMALS (16, not 16.0)."""
    return f"{round(length, CSS_DECIMALS):g}px"


def css(tile_size: int) -> str:
    """The dock's own styling for tiles of ``tile_size``."""
    scale = tile_scale(tile_size)
    radius, rim = _css_px(TILE_RADIUS_PX * scale), _css_px(TILE_RIM_PX * scale)
    return f"""
.dock-tile {{ border-radius: {radius}; border-width: {rim}; padding: 0; min-width: 0; min-height: 0; }}
.dock-orb {{ background: none; border: none; padding: 0; border-radius: 999px; }}
.dock-orb:focus-visible {{ box-shadow: 0 0 0 2px #ffffff; }}
.dock-catcher {{ background: {layer_shell.CATCHER_BACKGROUND}; }}
"""


def placed(x: float, y: float, scale: float, half: float) -> Gsk.Transform:
    """A child transform centring a 2*half square at (x, y), scaled about its centre.

    Gsk returns None for an identity result, which here can only be the untransformed child: Gsk.Transform().
    """
    t = Gsk.Transform().translate(Graphene.Point().init(x, y)) or Gsk.Transform()
    t = t.scale(scale, scale) or Gsk.Transform()
    return t.translate(Graphene.Point().init(-half, -half)) or Gsk.Transform()


def ease_out(t: float) -> float:
    """Cubic ease-out on 0-1."""
    return 1 - (1 - t) ** 3


def monitor_named(connector: str) -> Gdk.Monitor | None:
    """The connected monitor called ``connector`` (e.g. eDP-1), or None."""
    display = Gdk.Display.get_default()
    if not connector or display is None:
        return None
    monitors = display.get_monitors()
    for index in range(monitors.get_n_items()):
        monitor = monitors.get_item(index)
        if isinstance(monitor, Gdk.Monitor) and monitor.get_connector() == connector:
            return monitor
    return None


@dataclass(frozen=True)
class TileFrame:
    """Where a tile is drawn during the burst: offset from the orb centre, scale and opacity."""

    dx: float
    dy: float
    scale: float
    opacity: float


def burst_frame(slot: layout.Slot, apex: int, elapsed_ms: float, *, speed: float) -> TileFrame:
    """A tile's frame ``elapsed_ms`` into opening the dock (closing is instant); tiles near the apex move first."""
    order = abs(slot.index - apex)
    delay = order * STAGGER_MS / speed
    duration = BURST_MS / speed
    t = min(max((elapsed_ms - delay) / duration, 0.0), 1.0)
    p = ease_out(t)
    return TileFrame(slot.x * p, slot.y * p, FOLDED_SCALE + (1 - FOLDED_SCALE) * p, p)


def burst_total_ms(slots: Sequence[layout.Slot], apex: int, speed: float) -> float:
    """How long the whole burst takes (the farthest tile starts last)."""
    longest = max((abs(s.index - apex) for s in slots), default=0)
    return (longest * STAGGER_MS + BURST_MS) / speed


class Dock:
    """The dock surface. ``set_pins`` rebuilds the tiles; ``toggle`` opens/closes; ``wake`` wakes the orb."""

    pins_stale = False  # apps changed while the dock was open: rebuild when it closes
    _stacking: list[int]  # tile indices from the bottom of the drawing order to the top (set by set_pins)
    _grown: list[float]  # how much each tile was last drawn grown (set by _place_tiles)
    _app_monitor: Gio.AppInfoMonitor | None = None  # set by follow_installed_apps

    def __init__(
        self,
        theme: Theme,
        settings: config.DockConfig,
        reduced_motion: bool,  # noqa: FBT001
        launch: Callable[[str], None],
        open_all_apps: Callable[[], None],
    ) -> None:
        """Build the dock for ``settings`` (call ``show`` to put it on screen)."""
        self.settings = settings
        self.reduced_motion = reduced_motion
        self.launch = launch
        self.open_all_apps = open_all_apps
        self.is_open = False
        self.slots: list[layout.Slot] = []
        self.apex = 0
        self.tiles: list[tuple[Gtk.Button, desktop_entries.App | None]] = []
        self._installed: Callable[[], Sequence[desktop_entries.App]] = desktop_entries.installed
        self.pointer: tuple[float, float] | None = None
        self.awake_until = 0.0
        self._look = wake.Look(wake.REST_SCALE, wake.REST_OPACITY)  # what is shown
        self._target = self._look  # what the pointer (or the dock's state) asks for
        self._look_tick: int | None = None
        self._look_frame_us = 0
        self._animation_start: int | None = None
        self._tick_id: int | None = None
        self._finish_source: int | None = None
        self._leave_source: int | None = None
        self.window = Gtk.Window(title="Dock")
        self.window.add_css_class("neodesk-surface")
        layer_shell.init(self.window, "neodesk-dock", layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        layer_shell.anchor(self.window, {layer_shell.Edge.BOTTOM})
        provider = self._provider = Gtk.CssProvider()
        provider.load_from_string(css(settings.tile_size))
        display = Gdk.Display.get_default()
        if display is not None:
            Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        self.fixed = Gtk.Fixed()
        self.window.set_child(self.fixed)
        self.orb = orb.OrbWidget(theme)
        self.orb.reduced_motion = reduced_motion
        self.orb.set_size_request(settings.orb_size, settings.orb_size)
        self.orb_button = Gtk.Button(child=self.orb)
        self.orb_button.add_css_class("dock-orb")
        a11y.name(self.orb_button, "NeoDesk dock", "Opens the pinned apps and All applications")
        self.orb_button.connect("clicked", lambda *_: self.toggle())
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._moved)
        motion.connect("leave", self._left)
        motion.connect("enter", self._entered)
        self.window.add_controller(motion)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key_pressed)
        self.window.add_controller(keys)
        self.window.connect("realize", lambda *_: self._update_input_region())
        self.catcher = self._click_catcher()
        self.set_pins([])
        self._follow_display(display)

    def _click_catcher(self) -> Gtk.Window:
        """An invisible full-screen surface under the open dock: a click anywhere else on screen closes it."""
        catcher = Gtk.Window(title="Dock outside")
        catcher.add_css_class("dock-catcher")
        layer_shell.init(catcher, "neodesk-dock-outside", layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        layer_shell.anchor(catcher, set(layer_shell.Edge))
        layer_shell.cover_others(catcher)
        click = Gtk.GestureClick(button=0)  # any button
        click.connect("pressed", lambda *_: self.close())
        catcher.add_controller(click)
        catcher.set_child(Gtk.Box())
        return catcher

    def set_reduced_motion(self, reduced: bool) -> None:  # noqa: FBT001 - one setting, named by the method
        """Animations off (or on again) for the burst and the orb, at once."""
        self.reduced_motion = reduced
        self.orb.reduced_motion = reduced

    def apply_settings(self, settings: config.DockConfig, apps: Sequence[desktop_entries.App]) -> None:
        """Use new dock settings (sizes, spacing, magnification, wake behaviour, pins, monitor) at once."""
        if settings.tile_size != self.settings.tile_size:
            self._provider.load_from_string(css(settings.tile_size))  # the corners and rim
        self.settings = settings
        self.orb.set_size_request(settings.orb_size, settings.orb_size)
        self.set_pins(resolve_pins(settings, apps))
        self._update_input_region()
        self._place_on_monitor()

    def _follow_display(self, display: Gdk.Display | None) -> None:
        """Keep the dock on its configured output as monitors come and go, and its icons sharp.

        The icons are looked up once for the tiles' largest size, so they are looked up again when the icon theme
        or the screen's scale changes.
        """
        Gtk.IconTheme.get_for_display(self.window.get_display()).connect("changed", lambda *_: self._refresh_icons())
        self.window.connect("notify::scale-factor", lambda *_: self._refresh_icons())
        if display is not None:
            display.get_monitors().connect("items-changed", self._monitors_changed)
        self._place_on_monitor()

    def _monitors_changed(self, monitors: Gio.ListModel, position: int, _removed: int, added: int) -> None:
        # GTK lists a new monitor before it knows its name: place the dock again once it does
        for index in range(position, position + added):
            monitor = monitors.get_item(index)
            if isinstance(monitor, Gdk.Monitor) and not monitor.get_connector():
                monitor.connect("notify::connector", lambda *_: self._place_on_monitor())
        self._place_on_monitor()

    def _place_on_monitor(self) -> None:
        """Show the dock on the configured output; empty, or that output not connected: the compositor chooses."""
        monitor = monitor_named(self.settings.monitor)
        for window in (self.window, self.catcher):
            layer_shell.set_monitor(window, monitor)

    # Geometry ---------------------------------------------------------------------------------------------

    @property
    def size(self) -> tuple[int, int]:
        """The surface size: room for the arc above the orb, and for its tiles at their largest."""
        width, height = layout.extent(self.slots, self.magnification)  # room for the tiles as they can grow
        orb_px = self.settings.orb_size
        return (
            math.ceil(max(width, self.settings.wake_distance * 2) + 2 * SURFACE_MARGIN_PX),
            math.ceil(height + layout.ORB_TO_APEX_PX + orb_px / 2 + BOTTOM_MARGIN_PX + SURFACE_MARGIN_PX),
        )

    @property
    def orb_centre(self) -> tuple[float, float]:
        """The awake orb's centre in surface coordinates (the tiles burst from here)."""
        return self.orb_centre_at(1.0)

    def orb_centre_at(self, scale: float) -> tuple[float, float]:
        """The orb's centre at ``scale``: it sits on the bottom margin and grows upwards."""
        width, height = self.size
        return width / 2, height - BOTTOM_MARGIN_PX - scale * self.settings.orb_size / 2

    def set_pins(self, apps: Sequence[desktop_entries.App]) -> None:
        """Rebuild the tiles for ``apps`` (All applications is added at the apex)."""
        for tile, _app in self.tiles:
            self.fixed.remove(tile)
        if self.orb_button.get_parent() is not None:
            self.fixed.remove(self.orb_button)
        self.slots, self.apex = layout.arc(len(apps), self.settings.arc_spacing, self.settings.tile_size)
        ordered: list[desktop_entries.App | None] = [*apps[: self.apex], None, *apps[self.apex :]]
        self.tiles = []
        for slot, app in zip(self.slots, ordered, strict=True):
            tile = self._tile(app, slot.size)
            self.fixed.put(tile, 0, 0)
            self.tiles.append((tile, app))
        self._stacking = list(range(len(self.tiles)))
        width, height = self.size
        self.window.set_default_size(width, height)
        self.fixed.set_size_request(width, height)
        self.fixed.put(self.orb_button, 0, 0)
        # put() leaves the orb untransformed in the corner; _place_orb only moves it when its look changes
        self._show_look(self._look)
        self._place_orb()
        self._place_tiles(elapsed_ms=None)

    def follow_installed_apps(
        self, installed: Callable[[], Sequence[desktop_entries.App]] = desktop_entries.installed
    ) -> None:
        """Re-resolve the pins whenever an app is installed or removed.

        Pins such as @terminal resolve to whichever app fills the role; without this, removing that app left a tile
        that did nothing, and a newly installed choice only appeared after NeoDesk restarted.
        """
        self._installed = installed
        installed()  # GIO reports changes only to a process that has listed the apps
        self._app_monitor = Gio.AppInfoMonitor.get()
        self._app_monitor.connect("changed", lambda *_: self.apps_changed())

    def apps_changed(self) -> None:
        """Rebuild the tiles if the pins now resolve to other apps (when closed: never under the pointer)."""
        if self.is_open:
            self.pins_stale = True
            return
        self.pins_stale = False
        wanted = resolve_pins(self.settings, self._installed())
        if [a.id for a in wanted] != [a.id for _tile, a in self.tiles if a is not None]:
            self.set_pins(wanted)

    def _icon(self, app: desktop_entries.App | None, size: float) -> Gtk.IconPaintable:
        """A tile's icon, drawn at ``size`` but rendered for the tile at its largest, so a grown tile stays sharp."""
        if app is not None and app.icon is not None:
            icon = app.icon
        else:
            icon = Gio.ThemedIcon.new(ALL_APPS_ICON if app is None else FALLBACK_ICON)
        return Gtk.IconTheme.get_for_display(self.window.get_display()).lookup_by_gicon(
            icon,
            round(size * ICON_FRACTION * self.settings.magnification),
            self.window.get_scale_factor(),
            Gtk.TextDirection.NONE,
            Gtk.IconLookupFlags(0),
        )

    def _refresh_icons(self) -> None:
        """Look the icons up again (another icon theme, another screen scale)."""
        for (tile, app), slot in zip(self.tiles, self.slots, strict=True):
            image = tile.get_child()
            if isinstance(image, Gtk.Image):
                image.set_from_paintable(self._icon(app, slot.size))

    def _tile(self, app: desktop_entries.App | None, size: float) -> Gtk.Button:
        label = app.name if app is not None else "All applications"
        image = Gtk.Image.new_from_paintable(self._icon(app, size))
        image.set_pixel_size(round(size * ICON_FRACTION))
        tile = Gtk.Button(child=image)
        tile.add_css_class("neodesk-glass")
        tile.add_css_class("dock-tile")
        tile.set_size_request(round(size), round(size))
        a11y.name(tile, label)
        tile.set_tooltip_text(label)
        tile.connect("clicked", functools.partial(self._activated, app))
        return tile

    @property
    def orb_settling(self) -> bool:
        """Whether the orb is still easing towards its target size and brightness."""
        return self._look_tick is not None

    def _place_orb(self) -> None:
        look = wake.look(self._distance(), self.settings.wake_distance, self.settings.orb_size / 2)
        if self.is_open or self._awake():
            look = wake.Look(1.0, 1.0)
        self._target = look
        awake = look.scale > wake.REST_SCALE + 0.1
        if awake != self.orb.awake:
            self.orb.set_awake(awake)
            self._update_input_region()  # the awake orb reaches above the strip and must take its clicks
        if self.reduced_motion or not self.window.get_mapped():
            self._show_look(look)
        elif self._look_tick is None and look != self._look:
            self._look_frame_us = 0
            self._look_tick = self.window.add_tick_callback(self._ease_orb)

    def _ease_orb(self, _widget: Gtk.Widget, clock: object) -> bool:
        """Move the shown look towards the target, a little every frame.

        The pointer is only seen inside the wake strip, so the distance can jump (coming down from above, the
        first position is already close): easing keeps the growth gradual whatever the pointer does.
        """
        now = clock.get_frame_time()  # type: ignore[attr-defined]  # Gdk.FrameClock
        dt_s = (now - self._look_frame_us) / US_PER_S if self._look_frame_us else 1 / FALLBACK_FPS
        self._look_frame_us = now
        step = 1 - math.exp(-dt_s / ORB_EASE_S)
        current, target = self._look, self._target
        scale = current.scale + (target.scale - current.scale) * step
        opacity = current.opacity + (target.opacity - current.opacity) * step
        settled = abs(target.scale - scale) < SETTLED and abs(target.opacity - opacity) < SETTLED
        self._show_look(target if settled else wake.Look(scale, opacity))
        if settled:
            self._look_tick = None
            return False
        return True

    def _show_look(self, look: wake.Look) -> None:
        self._look = look
        half = self.settings.orb_size / 2
        cx, cy = self.orb_centre_at(look.scale)
        self.fixed.set_child_transform(self.orb_button, placed(cx, cy, look.scale, half))
        self.orb_button.set_opacity(look.opacity)

    @property
    def magnification(self) -> float:
        """How much the tile under the pointer grows: the setting, or 1 (none) when magnify is off or motion reduced."""
        return 1.0 if self.reduced_motion or not self.settings.magnify else self.settings.magnification

    def tile_scales(self) -> list[float]:
        """How much each tile grows for the pointer where it is now (all 1 while the dock is closed)."""
        cx, cy = self.orb_centre
        pointer = (self.pointer[0] - cx, self.pointer[1] - cy) if self.is_open and self.pointer is not None else None
        return layout.magnified(self.slots, pointer, self.magnification)

    def _place_tiles(self, elapsed_ms: float | None) -> None:
        cx, cy = self.orb_centre
        grown = self._grown = self.tile_scales()
        for (tile, _app), slot, grow in zip(self.tiles, self.slots, grown, strict=True):
            if elapsed_ms is None:
                frame = TileFrame(slot.x, slot.y, 1.0, 1.0) if self.is_open else TileFrame(0, 0, FOLDED_SCALE, 0)
            else:
                frame = burst_frame(slot, self.apex, elapsed_ms, speed=self.settings.animation_speed)
            half = slot.size / 2
            transform = placed(cx + frame.dx, cy + frame.dy, frame.scale * grow, half)
            self.fixed.set_child_transform(tile, transform)
            tile.set_opacity(frame.opacity)
            tile.set_visible(frame.opacity > 0)
            tile.set_can_target(self.is_open)
        self._stack(grown)

    def _stack(self, grown: list[float]) -> None:
        """Draw larger tiles over smaller ones, so a grown tile is whole and takes the clicks on all of it."""
        order = sorted(range(len(self.tiles)), key=lambda i: grown[i])  # stable: equal tiles stay left to right
        if order == self._stacking:
            return
        for index in order:
            self.tiles[index][0].insert_before(self.fixed, self.orb_button)  # the orb stays on top
        self._stacking = order

    def _update_input_region(self) -> None:
        surface = self.window.get_surface()
        if surface is None:
            return
        width, height = self.size
        if self.is_open:
            region = cairo.Region(cairo.RectangleInt(0, 0, width, height))
        else:
            cx, _cy = self.orb_centre
            half = self.settings.orb_size / 2
            reach = self.settings.wake_distance if self.settings.wake_on_approach else half
            region = cairo.Region(
                cairo.RectangleInt(round(cx - reach), height - WAKE_STRIP_PX, round(2 * reach), WAKE_STRIP_PX)
            )
            if self.orb.awake:
                top = round(height - BOTTOM_MARGIN_PX - 2 * half)
                region.union(cairo.RectangleInt(round(cx - half), top, round(2 * half), height - top))
        surface.set_input_region(region)

    # State --------------------------------------------------------------------------------------------------

    def show(self) -> None:
        """Put the dock on screen."""
        self.window.present()

    def _awake(self) -> bool:
        return GLib.get_monotonic_time() / 1_000_000 < self.awake_until

    def wake(self) -> None:
        """Wake the orb (the wake key): full size for a moment and keyboard focus so Enter opens the dock."""
        self.awake_until = GLib.get_monotonic_time() / 1_000_000 + wake.WAKE_HOLD_S
        layer_shell.set_keyboard(self.window, layer_shell.Keyboard.ON_DEMAND)
        self.orb_button.grab_focus()
        self._place_orb()

        def rest() -> bool:
            if not self.is_open and not self._awake():
                layer_shell.set_keyboard(self.window, layer_shell.Keyboard.NONE)
                self._place_orb()
            return False

        GLib.timeout_add(round(wake.WAKE_HOLD_S * 1000) + 50, rest)

    def toggle(self) -> bool:
        """Open or close the dock; returns whether it is now open."""
        if self.is_open:
            self.close()
        else:
            self.open()
        return self.is_open

    def open(self) -> None:
        """Burst the tiles out."""
        if self.is_open:
            return
        self.is_open = True
        layer_shell.set_layer(self.window, layer_shell.Layer.OVERLAY)  # above the catcher
        layer_shell.set_keyboard(self.window, layer_shell.Keyboard.ON_DEMAND)
        self._update_input_region()
        self._animate()
        self._show_catcher_under()
        self.tiles[self.apex][0].grab_focus()

    def _show_catcher_under(self) -> None:
        """Show the click catcher once the dock's frame on the overlay layer is committed: it maps under the dock.

        Shown at once (the dock's layer change is committed only with its next frame), it mapped above the dock for
        a moment: a pointer resting on the dock left it for the catcher, and the open dock closed itself with the
        pointer still on it (the compositor sends no enter until the pointer moves).
        """
        clock = self.window.get_frame_clock()
        if clock is None:
            self.catcher.set_visible(True)
            return
        handler = 0

        def painted(painted_clock: Gdk.FrameClock) -> None:
            painted_clock.disconnect(handler)
            if self.is_open:
                self.catcher.set_visible(True)

        handler = clock.connect("after-paint", painted)

    def close(self) -> None:
        """Hide the tiles at once (closing is instant: only opening is animated)."""
        if not self.is_open:
            return
        self.is_open = False
        self._stop_animation()
        self.catcher.set_visible(False)
        layer_shell.set_layer(self.window, layer_shell.Layer.TOP)
        layer_shell.set_keyboard(self.window, layer_shell.Keyboard.NONE)
        self._place_tiles(elapsed_ms=None)
        self._place_orb()
        self._update_input_region()
        if self.pins_stale:
            self.apps_changed()

    def _animate(self) -> None:
        """Run the opening burst on the frame clock.

        A timer guarantees the final state even if frames stop arriving (an output that sleeps, a compositor that
        throttles a surface), so the dock is never left half open.
        """
        self._place_orb()
        self._stop_animation()
        if self.reduced_motion:
            self._place_tiles(elapsed_ms=None)
            return
        self._animation_start = None

        def tick(_widget: Gtk.Widget, clock: Gdk.FrameClock) -> bool:
            now = clock.get_frame_time()
            if self._animation_start is None:
                self._animation_start = now
            self._place_tiles((now - self._animation_start) / MICROSECONDS_PER_MS)
            return True

        def finish() -> bool:
            self._finish_source = None
            self._stop_animation()
            self._place_tiles(elapsed_ms=None)
            return False

        self._tick_id = self.fixed.add_tick_callback(tick)
        self._finish_source = GLib.timeout_add(
            round(burst_total_ms(self.slots, self.apex, self.settings.animation_speed)), finish
        )

    def _stop_animation(self) -> None:
        if self._tick_id is not None:
            self.fixed.remove_tick_callback(self._tick_id)
            self._tick_id = None
        if self._finish_source is not None:
            GLib.source_remove(self._finish_source)
            self._finish_source = None

    def _activated(self, app: desktop_entries.App | None, _button: Gtk.Button) -> None:
        self.close()  # at once, so All applications never appears over the dock (or moves as it goes)
        if app is None:
            self.open_all_apps()
        else:
            self.launch(app.filename)

    # Input --------------------------------------------------------------------------------------------------

    def _regrow(self) -> None:
        """Re-place the open tiles if the pointer changed how much they grow (during the burst, its frames do)."""
        if self.is_open and self._tick_id is None and self.tile_scales() != self._grown:
            self._place_tiles(elapsed_ms=None)

    def _distance(self) -> float | None:
        if self.pointer is None or not self.settings.wake_on_approach:
            return None
        cx, cy = self.orb_centre_at(wake.REST_SCALE)  # from the resting orb, the one the pointer approaches
        return math.hypot(self.pointer[0] - cx, self.pointer[1] - cy)

    def _moved(self, _controller: Gtk.EventControllerMotion, x: float, y: float) -> None:
        self.pointer = (x, y)
        self._place_orb()
        self._regrow()

    def _entered(self, _controller: Gtk.EventControllerMotion, x: float, y: float) -> None:
        if self._leave_source is not None:
            GLib.source_remove(self._leave_source)
            self._leave_source = None
        self._moved(_controller, x, y)

    def _left(self, _controller: Gtk.EventControllerMotion) -> None:
        self.pointer = None
        self._place_orb()
        self._regrow()
        if self.is_open and self._leave_source is None:

            def close_if_still_away() -> bool:
                self._leave_source = None
                if self.pointer is None:
                    self.close()
                return False

            self._leave_source = GLib.timeout_add(LEAVE_CLOSE_MS, close_if_still_away)

    def _key_pressed(self, _c: Gtk.EventControllerKey, keyval: int, _code: int, _state: Gdk.ModifierType) -> bool:
        if keyval == Gdk.KEY_Escape and self.is_open:
            self.close()
            return True
        if self.is_open and keyval in (Gdk.KEY_Left, Gdk.KEY_Right):
            focused = next((i for i, (tile, _) in enumerate(self.tiles) if tile.has_focus()), self.apex)
            step = -1 if keyval == Gdk.KEY_Left else 1
            self.tiles[max(0, min(len(self.tiles) - 1, focused + step))][0].grab_focus()
            return True
        return False


def resolve_pins(settings: config.DockConfig, apps: Sequence[desktop_entries.App]) -> list[desktop_entries.App]:
    """The pinned apps for ``settings``."""
    return pins.resolve(settings.pinned, apps)
