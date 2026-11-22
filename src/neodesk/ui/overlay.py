"""A centred glass sheet over the whole screen (All applications, Settings, the launcher, the window switcher).

The surface is a full-screen overlay layer with exclusive keyboard focus: it sees every click, so a click outside
the sheet closes it, as do Esc and the window losing focus. Pointer input follows keyboard focus on Hyprland, so
an exclusive full-screen layer is what makes "click outside to close" reliable. A surface whose child fills the
screen (the window switcher) says itself which clicks are on the background.
"""

from typing import TYPE_CHECKING

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Graphene, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.ui import a11y, layer_shell  # noqa: E402

if TYPE_CHECKING:
    from collections.abc import Callable

type Outside = Callable[[float, float], bool]  # whether a click at (x, y) in the window is on the background


class Overlay:
    """A full-screen layer with one centred child; ``open``/``close`` show and hide it."""

    def __init__(
        self, namespace: str, title: str, *, scrim: bool = True, on_closed: Callable[[], None] | None = None
    ) -> None:
        """Create (not show) the overlay; ``title`` is its accessible name.

        Set ``outside`` to replace "outside the child" as the test of which clicks close it, and
        ``close_on_focus_loss`` to False to keep it open when another surface takes the keyboard.
        """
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
        self.outside: Outside | None = None
        self.close_on_focus_loss = True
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

    def place_at_top(self, margin_px: int) -> None:
        """Put the child ``margin_px`` below the top edge instead of centring it (the launcher's search pill)."""
        self.content.set_valign(Gtk.Align.START)
        self.content.set_margin_top(margin_px)

    def fill(self) -> None:
        """Let the child fill the whole screen instead of centring it at its own size."""
        self.content.set_halign(Gtk.Align.FILL)
        self.content.set_valign(Gtk.Align.FILL)

    def set_keyboard(self, keyboard: layer_shell.Keyboard) -> None:
        """Take the keyboard exclusively (the default) or not at all (a preview that only shows)."""
        layer_shell.set_keyboard(self.window, keyboard)

    def set_child(self, child: Gtk.Widget) -> None:
        """Put ``child`` (normally a glass sheet) in the centre."""
        while (old := self.content.get_first_child()) is not None:
            self.content.remove(old)
        self.content.append(child)

    @property
    def is_open(self) -> bool:
        """Whether the overlay is showing."""
        return self.window.get_visible()

    def open(self) -> None:
        """Show the overlay and take the keyboard."""
        self._was_active = False
        self.window.present()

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
        if self.outside is not None:
            if self.outside(x, y):
                gesture.set_state(Gtk.EventSequenceState.CLAIMED)
                self.close()
            return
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
            # WORKAROUND (GTK 4.24, gtktext.c): a text field focused before its window became active is drawn
            # again only by its caret blink; with blinking off (ui.style) nothing redraws it, so its caret stayed
            # hidden until the first key. Redraw the focused widget once the window has the keyboard.
            focused = self.window.get_focus()
            if focused is not None:
                focused.queue_draw()
        elif self.close_on_focus_loss and self._was_active:
            # Focus went elsewhere (another window, a click on the desktop): close, once the events that came with
            # the loss are handled. A compositor that re-focuses the surface (Sway does when layers are arranged)
            # sends the leave and the enter together, and the overlay closed on the leave.
            GLib.idle_add(self._focus_lost)

    def _focus_lost(self) -> bool:
        # Opening one of our own menus (a dropdown's list, a tile's menu) also moves focus, into the menu: that must
        # not close the overlay.
        window = self.window
        if window.get_visible() and not window.is_active() and self._was_active and not _popover_open(window):
            self.close()
        return GLib.SOURCE_REMOVE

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
