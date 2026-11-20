"""A centred glass sheet over the whole screen (All applications, Settings, the launcher).

The surface is a full-screen overlay layer with exclusive keyboard focus: it sees every click, so a click outside
the sheet closes it, as do Esc and the window losing focus. Pointer input follows keyboard focus on Hyprland, so
an exclusive full-screen layer is what makes "click outside to close" reliable.
"""

from typing import TYPE_CHECKING

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Graphene, Gtk  # noqa: E402 - must follow gi.require_version

FADE_MS = 160  # how long a fading overlay takes to appear
US_PER_MS = 1000

from neodesk.ui import a11y, layer_shell  # noqa: E402

if TYPE_CHECKING:
    from collections.abc import Callable


class Overlay:
    """A full-screen layer with one centred child; ``open``/``close`` show and hide it."""

    def __init__(
        self, namespace: str, title: str, *, scrim: bool = True, on_closed: Callable[[], None] | None = None
    ) -> None:
        """Create (not show) the overlay; ``title`` is its accessible name."""
        self.window = Gtk.Window(title=title)
        self.window.add_css_class("neodesk-surface")
        layer_shell.init(self.window, namespace, layer_shell.Layer.OVERLAY, layer_shell.Keyboard.EXCLUSIVE)
        layer_shell.anchor(self.window, set(layer_shell.Edge))
        layer_shell.cover_others(self.window)
        self.backdrop = Gtk.Box()
        if scrim:
            self.backdrop.add_css_class("neodesk-scrim")
        self.content = Gtk.Box(halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER, hexpand=True, vexpand=True)
        overlay = Gtk.Overlay(child=self.backdrop)
        overlay.add_overlay(self.content)
        self.window.set_child(overlay)
        self.on_closed = on_closed
        a11y.name(self.window, title)

        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self._key_pressed)
        self.window.add_controller(keys)
        click = Gtk.GestureClick()
        click.connect("released", self._clicked)
        self.window.add_controller(click)
        self.window.connect("notify::is-active", self._focus_changed)
        self.window.connect("close-request", self._close_request)
        self._was_active = False
        self._fade_start_us = 0

    def place_at_top(self, margin_px: int) -> None:
        """Put the child ``margin_px`` below the top edge instead of centring it (the launcher's search pill)."""
        self.content.set_valign(Gtk.Align.START)
        self.content.set_margin_top(margin_px)

    def set_child(self, child: Gtk.Widget) -> None:
        """Put ``child`` (normally a glass sheet) in the centre."""
        while (old := self.content.get_first_child()) is not None:
            self.content.remove(old)
        self.content.append(child)

    @property
    def is_open(self) -> bool:
        """Whether the overlay is showing."""
        return self.window.get_visible()

    def open(self, *, fade: bool = False) -> None:
        """Show the overlay and take the keyboard; with ``fade`` its content fades in rather than appearing."""
        self._was_active = False
        if fade:
            self.content.set_opacity(0)
            self._fade_start_us = 0
            self.content.add_tick_callback(self._fade_in)
        else:
            self.content.set_opacity(1)
        self.window.present()

    def _fade_in(self, _widget: Gtk.Widget, clock: Gdk.FrameClock) -> bool:
        now = clock.get_frame_time()
        if not self._fade_start_us:
            self._fade_start_us = now  # from the first frame drawn, not from when open() was called
        t = min(1.0, (now - self._fade_start_us) / (FADE_MS * US_PER_MS))
        self.content.set_opacity(1 - (1 - t) ** 2)  # ease out
        return t < 1

    def close(self) -> None:
        """Hide the overlay (it can be opened again)."""
        if not self.window.get_visible():
            return
        self.window.set_visible(False)
        if self.on_closed is not None:
            self.on_closed()

    def toggle(self) -> None:
        """Open when closed, close when open."""
        if self.is_open:
            self.close()
        else:
            self.open()

    def _key_pressed(
        self, _controller: Gtk.EventControllerKey, keyval: int, _code: int, _state: Gdk.ModifierType
    ) -> bool:
        if keyval == Gdk.KEY_Escape:
            self.close()
            return True
        return False

    def _clicked(self, gesture: Gtk.GestureClick, _n: int, x: float, y: float) -> None:
        child = self.content.get_first_child()
        if child is None:
            self.close()
            return
        bounds = child.compute_bounds(self.window)
        inside = bounds[0] and bounds[1].contains_point(Graphene.Point().init(x, y))
        if not inside:
            gesture.set_state(Gtk.EventSequenceState.CLAIMED)
            self.close()

    def _focus_changed(self, *_args: object) -> None:
        if self.window.is_active():
            self._was_active = True
        elif self._was_active and not _popover_open(self.window):
            # Focus went elsewhere (another window, a click on the desktop). Opening one of our own menus (a
            # dropdown's list, a tile's menu) also moves focus, into the menu: that must not close the overlay.
            self.close()

    def _close_request(self, *_args: object) -> bool:
        self.close()
        return True  # keep the window for the next open


def _popover_open(widget: Gtk.Widget) -> bool:
    """Whether a popover (a menu) inside ``widget`` is showing."""
    child = widget.get_first_child()
    while child is not None:
        if (isinstance(child, Gtk.Popover) and child.get_visible()) or _popover_open(child):
            return True
        child = child.get_next_sibling()
    return False
