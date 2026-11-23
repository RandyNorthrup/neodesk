"""The power menu surface: fuzzel's window, as a GTK 4 layer surface of the warm host.

Like fuzzel it is an overlay-layer surface with exclusive keyboard focus, anchored nowhere (so the compositor centres
it on the focused output) and exactly as large as the menu; it shows the pixels ``render`` draws, at the output's
scale, one buffer pixel per device pixel. Keys go through fuzzel's bindings (``model.press``); the pointer selects
the row it moves onto and a left click chooses it, a right click cancels; losing the keyboard closes the menu, as
fuzzel exits then. ``toggle`` is the power key: it opens a fresh menu, or closes an open one without choosing
(the script's ``pkill -x fuzzel``).

One change from fuzzel, the owner's (2026-11-23): the menu is frosted glass like NeoDesk's other panels. fuzzel's
window is translucent and nothing blurred what was behind it, so a light, detailed wallpaper was readable through it;
a layer under the picture now asks the compositor to blur what is behind it (``backdrop-filter``, which GTK passes on
through ext-background-effect), clipped to fuzzel's rounded window. The pixels drawn are fuzzel's, unchanged: the
picture itself is neither clipped nor blurred.
"""

import logging
import sys
from collections.abc import Callable

from gi.repository import Gdk, GLib, Gtk

from neodesk.bar import theming
from neodesk.power_menu import model, render
from neodesk.power_menu.font import FontError
from neodesk.power_menu.native import NativeError
from neodesk.ui import a11y, layer_shell

log = logging.getLogger(__name__)

NAMESPACE = "neodesk-power-menu"
TITLE = "Power"
CSS_CLASS = "neodesk-power-menu"
FROST_BLUR_PX = 18  # the frost behind the menu: the blur the OSD's card and the flyouts ask for
FROST_CLASS = "frost"
# The window shows only fuzzel's pixels, translucency included, over a layer of frost as round as fuzzel's window.
CSS = (
    f"window.{CSS_CLASS} {{ background: none; }}\n"
    f"window.{CSS_CLASS} .{FROST_CLASS} {{ backdrop-filter: blur({FROST_BLUR_PX}px);"
    f" border-radius: {render.BORDER_RADIUS}px; }}"
)
BUTTON_LEFT, BUTTON_RIGHT = 1, 3  # a middle click pastes in fuzzel; there is nothing to paste into here
MODIFIERS = {
    Gdk.ModifierType.CONTROL_MASK: model.Key.CTRL,
    Gdk.ModifierType.ALT_MASK: model.Key.ALT,
    Gdk.ModifierType.SHIFT_MASK: model.Key.SHIFT,
}
TEXTURE_FORMAT = (
    Gdk.MemoryFormat.B8G8R8A8_PREMULTIPLIED if sys.byteorder == "little" else Gdk.MemoryFormat.A8R8G8B8_PREMULTIPLIED
)


def modifiers(state: Gdk.ModifierType, consumed: Gdk.ModifierType) -> frozenset[model.Key]:
    """The modifiers a binding sees: those held, minus those the layout used to make the key (Shift for "!")."""
    effective = state & ~consumed
    return frozenset(key for mask, key in MODIFIERS.items() if effective & mask)


def outputs() -> list[render.Output]:
    """Every output as fuzzel sees it (integer scale, mode size, physical size)."""
    display = Gdk.Display.get_default()
    if display is None:
        return []
    found = []
    monitors = display.get_monitors()
    for position in range(monitors.get_n_items()):
        monitor = monitors.get_item(position)
        if isinstance(monitor, Gdk.Monitor):
            geometry, scale = monitor.get_geometry(), monitor.get_scale_factor()
            found.append(
                render.Output(
                    scale,
                    geometry.width * scale,
                    geometry.height * scale,
                    monitor.get_width_mm(),
                    monitor.get_height_mm(),
                )
            )
    return found


def guess_scale() -> float:
    """Fuzzel's first guess before the compositor says: the outputs' scale if they all share one, else 1."""
    display = Gdk.Display.get_default()
    scales = set()
    if display is not None:
        monitors = display.get_monitors()
        for position in range(monitors.get_n_items()):
            monitor = monitors.get_item(position)
            if isinstance(monitor, Gdk.Monitor):
                scales.add(monitor.get_scale())
    return scales.pop() if len(scales) == 1 else 1.0


class PowerMenu:
    """Owns the power menu's layer surface; ``toggle`` opens or closes it."""

    def __init__(self, run: Callable[[model.Action], None]) -> None:
        """Build the (hidden) surface; ``run`` carries out a chosen action."""
        self.run = run
        self.window = Gtk.Window(title=TITLE)
        self.window.add_css_class(CSS_CLASS)
        display = Gdk.Display.get_default()
        if display is not None:
            theming.install(display, "power menu", CSS)
        layer_shell.init(self.window, NAMESPACE, layer_shell.Layer.OVERLAY, layer_shell.Keyboard.EXCLUSIVE)
        layer_shell.anchor(self.window, set())
        a11y.name(self.window, TITLE)
        self.picture = Gtk.Picture(content_fit=Gtk.ContentFit.FILL, can_shrink=True)
        # The frost under the picture, as large as it (a layer of its own: frost on the picture would clip fuzzel's
        # antialiased corners to GTK's).
        frost = Gtk.Box(css_classes=[FROST_CLASS])
        layers = Gtk.Overlay(child=frost)
        layers.add_overlay(self.picture)
        layers.set_measure_overlay(self.picture, measure=True)
        self.window.set_child(layers)
        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key_pressed)
        self.window.add_controller(keys)
        motion = Gtk.EventControllerMotion()
        motion.connect("motion", self._moved)
        self.window.add_controller(motion)
        click = Gtk.GestureClick(button=0)
        click.connect("released", self._released)
        self.window.add_controller(click)
        self.window.connect("notify::is-active", self._focus_changed)
        self.window.connect("close-request", self._close_request)
        self.window.connect("realize", self._realized)
        self.menu = model.Menu()
        self.renderers: dict[tuple[float, float, float, str], render.Renderer] = {}  # by scale, points, dpi, theme
        self.renderer: render.Renderer | None = None
        self.pointer = (0, 0)
        self._was_active = False

    @property
    def is_open(self) -> bool:
        """Whether the menu is showing."""
        return self.window.get_visible()

    def toggle(self) -> bool:
        """Open a fresh menu, or close the open one without choosing; returns whether it is now open."""
        if self.is_open:
            self.close()
            return False
        self.menu, self.pointer, self._was_active = model.Menu(), (0, 0), False
        surface = self.window.get_surface()
        if not self._use_scale(surface.get_scale() if surface is not None else guess_scale()):
            return False
        for renderer in self.renderers.values():
            renderer.input_offset = 0  # fuzzel's per-window state starts over with each menu
        self.window.present()
        return True

    def close(self) -> None:
        """Hide the menu."""
        self.window.set_visible(False)

    def _use_scale(self, scale: float) -> bool:
        font = render.font_size(outputs(), scale)
        theme = theming.current()
        key = (scale, *font, theme.key)
        if key not in self.renderers:
            try:
                self.renderers[key] = render.Renderer(scale, font, render.themed(theme))
            except FontError, NativeError:
                log.exception("the power menu cannot load its font")
                return False
        self.renderer = self.renderers[key]
        width, height = self.renderer.logical_size
        self.window.set_default_size(width, height)
        self.picture.set_size_request(width, height)
        self.redraw()
        return True

    def _realized(self, *_args: object) -> None:
        surface = self.window.get_surface()
        if surface is not None:
            surface.connect("notify::scale", self._scale_changed)

    def _scale_changed(self, surface: Gdk.Surface, _pspec: object) -> None:
        if self.renderer is not None and surface.get_scale() != self.renderer.scale:
            self._use_scale(surface.get_scale())

    def redraw(self) -> None:
        """Show the menu's current state."""
        if self.renderer is None:
            return
        image = self.renderer.render(self.menu)
        try:
            pixels = GLib.Bytes.new(image.pixels())
            texture = Gdk.MemoryTexture.new(image.width, image.height, TEXTURE_FORMAT, pixels, image.stride)
        finally:
            image.close()
        self.picture.set_paintable(texture)

    def _finish(self, outcome: model.Outcome) -> None:
        if outcome is model.Outcome.OPEN:
            self.redraw()
            return
        self.close()
        if outcome is model.Outcome.CHOSEN and self.menu.choice is not None:
            action = model.action_for(self.menu.choice)
            if action is not None:
                self.run(action)

    def press(self, keyval: int, state: Gdk.ModifierType, consumed: Gdk.ModifierType) -> None:
        """A key press (keyval as GDK names it)."""
        name = Gdk.keyval_name(keyval) or ""
        codepoint = Gdk.keyval_to_unicode(keyval)
        self._finish(model.press(self.menu, name, modifiers(state, consumed), chr(codepoint) if codepoint else ""))

    def _key_pressed(
        self, controller: Gtk.EventControllerKey, keyval: int, _code: int, state: Gdk.ModifierType
    ) -> bool:
        event = controller.get_current_event()
        consumed = event.get_consumed_modifiers() if isinstance(event, Gdk.KeyEvent) else Gdk.ModifierType(0)
        self.press(keyval, state, consumed)
        return True

    def _buffer_point(self, x: float, y: float) -> tuple[int, int]:
        scale = self.renderer.scale if self.renderer is not None else 1.0
        return render.roundf(scale * int(x)), render.roundf(scale * int(y))  # fuzzel: wl_fixed_to_int, then scaled

    def _moved(self, _controller: Gtk.EventControllerMotion | None, x: float, y: float) -> None:
        before, self.pointer = self.pointer, self._buffer_point(x, y)
        if self.renderer is None or not (before[0] and before[1]):
            return  # fuzzel only follows the pointer once it has really moved
        page, selected = self.menu.page(model.LINES)
        row = self.renderer.row_at(*self.pointer, len(page))
        if row is not None and row != selected:
            self.menu.select_row(row, model.LINES)
            self.redraw()

    def _released(self, gesture: Gtk.GestureClick, _n: int, _x: float, _y: float) -> None:
        self.click(gesture.get_current_button())

    def move_pointer(self, x: float, y: float) -> None:
        """The pointer moved to (x, y) in the surface (logical pixels)."""
        self._moved(None, x, y)

    def click(self, button: int) -> None:
        """A mouse button was released: left chooses the row the pointer last moved onto, right cancels."""
        if button == BUTTON_RIGHT:
            self._finish(model.Outcome.CANCELLED)
        elif button == BUTTON_LEFT and self.renderer is not None:
            page, _selected = self.menu.page(model.LINES)
            row = self.renderer.row_at(*self.pointer, len(page))
            if row is not None:
                self.menu.select_row(row, model.LINES)
                self._finish(self.menu.execute())

    def _focus_changed(self, *_args: object) -> None:
        if self.window.is_active():
            self._was_active = True
        elif self._was_active and self.is_open:
            self.close()  # fuzzel exits when it loses the keyboard

    def _close_request(self, *_args: object) -> bool:
        self.close()
        return True  # keep the window for the next open
