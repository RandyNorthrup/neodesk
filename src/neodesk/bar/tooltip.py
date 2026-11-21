"""The bar's tooltips: Waybar's GTK 3 tooltip, its look, timing and placement, for the items and the previews.

Look (the owner's style.css over GTK 3's tooltip window, measured on Waybar itself): frosted rose gold glass with a
1 px border and 14 px corners; inside it, GTK 3's 6 px margin and the theme's 4 px padding (Adwaita's
``tooltip *``) on the box, then the content. Text has the theme's 4 px padding too, #e0bfb8 in DejaVu Sans 12 px
with Adwaita's ``text-shadow: 0 1px black``, and wraps at 70 characters (GTK 3's tooltip label). Hyprland blurs
behind it: GTK asks for blur itself (``backdrop-filter``), as the flyouts do, where Waybar needed a layer rule.

Timing (gtktooltip.c, GTK 3.24): a tooltip shows once the pointer has rested on its widget for HOVER_MS; any
motion restarts the wait. While browsing (a tooltip is up, or one hid less than BROWSE_DISABLE_MS ago) the wait is
BROWSE_MS. Leaving the widget or pressing a button hides it. GTK 3 keeps one tooltip per display, so the browsing
state is shared by every bar (``Browse``); each bar has its own window for it, on its monitor.

Placement (``gtk_tooltip_position``): the widget grown by 4 px is the anchor; the tooltip hangs from its bottom,
centred under it but never more than 32 px from the pointer, and slides sideways to stay on the monitor.
"""

from collections.abc import Callable
from dataclasses import dataclass

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("GLib", "2.0")
gi.require_version("Graphene", "1.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Graphene, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.bar.label import BarLabel, Shadow  # noqa: E402
from neodesk.ui import layer_shell  # noqa: E402

HOVER_MS = 500
BROWSE_MS = 60
BROWSE_DISABLE_MS = 500
ANCHOR_PADDING_PX = 4  # the widget is grown by MAX (4, cursor size - 32): 4 px for cursors up to 36 px
CURSOR_ALLOWANCE_PX = 32
DEFAULT_CURSOR_PX = 32  # GTK 3's Wayland cursor size when none is set
MAX_POINTER_DISTANCE_PX = 32  # how far the tooltip's centre may be from the pointer
MAX_WIDTH_CHARS = 70  # GTK 3's tooltip label wraps beyond this
NAMESPACE = "neodesk-bar-tooltip"
FRAME = "bar-tooltip"
TEXT_SHADOW = Shadow(Gdk.RGBA(red=0, green=0, blue=0, alpha=1), 0, 1)  # Adwaita: text-shadow: 0 1px black
CSS = f"""
window.{NAMESPACE} {{ background: transparent; }}
.{FRAME} {{
  background: linear-gradient(170deg, rgba(74, 44, 51, 0.70) 0%, rgba(20, 12, 14, 0.66) 45%,
                                      rgba(13, 8, 9, 0.74) 100%);
  border: 1px solid rgba(224, 191, 184, 0.32); border-radius: 14px; padding: 9px;
  box-shadow: inset 0 1px rgba(255, 255, 255, 0.10), inset 0 -1px rgba(183, 110, 121, 0.35);
  backdrop-filter: blur(18px);
}}
.{FRAME} > label {{ font-family: "DejaVu Sans"; font-size: 12px; color: #e0bfb8; padding: 4px; }}
"""

type Query = Callable[[], Gtk.Widget | None]  # what to show now (None: nothing, as a false query-tooltip)


class Browse:
    """GTK 3's browse mode, one per display: after a tooltip, the next one shows after BROWSE_MS."""

    def __init__(self) -> None:
        """Not browsing."""
        self.browsing = False
        self._expiry = 0

    def wait_ms(self) -> int:
        """How long the pointer must rest before a tooltip shows."""
        return BROWSE_MS if self.browsing else HOVER_MS

    def shown(self) -> None:
        """A tooltip is up: browsing until BROWSE_DISABLE_MS after it hides."""
        self.browsing = True
        if self._expiry:
            GLib.source_remove(self._expiry)
            self._expiry = 0

    def hidden(self) -> None:
        """A tooltip hid: browsing ends BROWSE_DISABLE_MS from now, unless another shows first."""
        if not self._expiry:
            self._expiry = GLib.timeout_add(BROWSE_DISABLE_MS, self._expire)

    def _expire(self) -> bool:
        self._expiry = 0
        self.browsing = False
        return False


@dataclass(frozen=True)
class Placement:
    """Where a tooltip goes: its left edge on the bar, and its gap under the bar's reserved space."""

    left: int
    top: int


def placement(
    widget: Graphene.Rect, pointer_x: float, size: tuple[int, int], bar: tuple[int, int], padding: int
) -> Placement:
    """GTK 3's ``gtk_tooltip_position`` for a tooltip of ``size`` over ``widget`` (both in bar coordinates).

    ``bar`` is the bar's width and height; the tooltip's top is given below the bar, which reserves its height.
    ``padding`` grows the widget into the anchor (``anchor_padding``). The bar's items are 30 px tall, so the
    anchor is never taller than GTK 3's 56 px limit, past which it would hang from the pointer instead.
    """
    x, width = round(widget.get_x()) - padding, round(widget.get_width()) + 2 * padding
    bottom = round(widget.get_y() + widget.get_height()) + padding
    centre = x + width // 2
    distance = round(pointer_x) - centre
    offset = 0
    if distance > MAX_POINTER_DISTANCE_PX:
        offset = distance - MAX_POINTER_DISTANCE_PX
    elif distance < -MAX_POINTER_DISTANCE_PX:
        offset = distance + MAX_POINTER_DISTANCE_PX
    tooltip_width, _height = size
    bar_width, bar_height = bar
    left = centre + offset - tooltip_width // 2  # the compositor centres the popup on the anchor point
    return Placement(max(0, min(left, bar_width - tooltip_width)), bottom - bar_height)  # slid onto the monitor


def anchor_padding(settings: Gtk.Settings) -> int:
    """GTK 3's anchor padding for the cursor size set: MAX (4, size - 32)."""
    size = settings.props.gtk_cursor_theme_size or DEFAULT_CURSOR_PX
    return max(ANCHOR_PADDING_PX, size - CURSOR_ALLOWANCE_PX)


class Tooltip:
    """A bar's tooltip window: one at a time, for whichever item or button the pointer rests on."""

    def __init__(self, monitor: Gdk.Monitor, bar: Gtk.Window, browse: Browse) -> None:
        """A hidden tooltip for the bar ``bar`` on ``monitor``."""
        self.bar, self.browse = bar, browse
        self.window = Gtk.Window(title="Tooltip", decorated=False)
        self.window.add_css_class(NAMESPACE)
        layer_shell.init(self.window, NAMESPACE, layer_shell.Layer.TOP, layer_shell.Keyboard.NONE)
        layer_shell.set_monitor(self.window, monitor)
        self.window.set_can_target(False)  # the pointer stays with the bar under it
        self.frame = Gtk.Box(css_classes=[FRAME])
        self.window.set_child(self.frame)
        self.label = BarLabel(shadow=TEXT_SHADOW, max_width_chars=MAX_WIDTH_CHARS)
        self.owner: Gtk.Widget | None = None  # whose tooltip is on screen
        self._waiting: tuple[Gtk.Widget, Query] | None = None
        self._pointer_x = 0.0
        self._timer = 0

    @property
    def content(self) -> Gtk.Widget | None:
        """What the tooltip shows (None while hidden)."""
        return self.frame.get_first_child() if self.owner is not None else None

    def text(self, shown: str) -> Gtk.Widget | None:
        """The tooltip's label showing ``shown``, or None for no tooltip (Waybar's empty tooltip)."""
        if not shown:
            return None
        self.label.set_label(shown)
        return self.label

    def hover(self, widget: Gtk.Widget, x: float, query: Query) -> None:
        """The pointer entered or moved on ``widget`` (at ``x`` in it): (re)start the wait for its tooltip."""
        ok, point = widget.compute_point(self.bar, Graphene.Point().init(x, 0))
        self._pointer_x = point.x if ok else x
        if self.owner is widget:
            return
        self.hide()
        self._cancel()
        self._waiting = (widget, query)
        self._timer = GLib.timeout_add(self.browse.wait_ms(), self._due)

    def leave(self, widget: Gtk.Widget) -> None:
        """The pointer left ``widget``: no tooltip for it."""
        if self._waiting is not None and self._waiting[0] is widget:
            self._cancel()
        if self.owner is widget:
            self.hide()

    def hide(self) -> None:
        """Take the tooltip away (and stop waiting for one), as a button press or leaving did in GTK 3."""
        self._cancel()
        if self.owner is None:
            return
        self.owner = None
        self.window.set_visible(False)
        self.browse.hidden()

    def refresh(self, widget: Gtk.Widget, query: Query) -> None:
        """``widget``'s tooltip changed: show the new one at once if it is up (Waybar's live tooltips)."""
        if self.owner is not widget:
            return
        content = query()
        if content is None:
            self.hide()
            return
        self._show(widget, content)

    def close(self) -> None:
        """Remove the tooltip (its bar is going away)."""
        self._cancel()
        self.window.destroy()

    def _cancel(self) -> None:
        self._waiting = None
        if self._timer:
            GLib.source_remove(self._timer)
            self._timer = 0

    def _due(self) -> bool:
        self._timer = 0
        waiting, self._waiting = self._waiting, None
        if waiting is not None:
            widget, query = waiting
            content = query()
            if content is not None:
                self._show(widget, content)
        return False

    def _show(self, widget: Gtk.Widget, content: Gtk.Widget) -> None:
        if self.frame.get_first_child() is not content:
            while (child := self.frame.get_first_child()) is not None:
                self.frame.remove(child)
            self.frame.append(content)
        self.owner = widget
        self.browse.shown()
        _minimum, natural = self.frame.get_preferred_size()
        size = (natural.width, natural.height)
        ok, bounds = widget.compute_bounds(self.bar)
        if not ok:
            bounds = Graphene.Rect().init(0, 0, 0, 0)
        bar = (self.bar.get_width(), self.bar.get_height())
        where = placement(bounds, self._pointer_x, size, bar, anchor_padding(self.bar.get_settings()))
        layer_shell.anchor(
            self.window,
            {layer_shell.Edge.TOP, layer_shell.Edge.LEFT},
            {layer_shell.Edge.TOP: where.top, layer_shell.Edge.LEFT: where.left},
        )
        self.window.set_default_size(*size)  # a shorter text shrinks the tooltip
        self.window.present()


def install_css(display: Gdk.Display) -> Gtk.CssProvider:
    """The tooltip's look (the Waybar tooltip's frosted rose gold glass)."""
    provider = Gtk.CssProvider()
    provider.load_from_string(CSS)
    Gtk.StyleContext.add_provider_for_display(display, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
    return provider
