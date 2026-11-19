"""The drag-to-place drawing of the screens (Display > Arrangement)."""

from collections.abc import Callable
from dataclasses import dataclass

import cairo
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.settings import arrangement  # noqa: E402
from neodesk.settings import controls as c  # noqa: E402

WIDTH_PX, HEIGHT_PX = 320, 180
ROOM = 1.4  # the drawing leaves room around the screens to drag into
FILL, EDGE = 0.18, 0.7
LABEL_PX = 6


@dataclass(frozen=True)
class Fit:
    """How logical pixels map onto the drawing."""

    scale: float
    left: float
    top: float

    def to_view(self, x: float, y: float) -> tuple[float, float]:
        """A logical point on the drawing."""
        return (x - self.left) * self.scale, (y - self.top) * self.scale


def fit(screens: list[c.Screen]) -> Fit:
    """Scale and origin that show every screen with room around them."""
    if not screens:
        return Fit(1.0, 0.0, 0.0)
    left, top = min(s.x for s in screens), min(s.y for s in screens)
    width = max(s.x + s.width for s in screens) - left
    height = max(s.y + s.height for s in screens) - top
    scale = min(WIDTH_PX / (width * ROOM), HEIGHT_PX / (height * ROOM))
    centre_x, centre_y = left + width / 2, top + height / 2  # centred both ways, whichever side limits the scale
    return Fit(scale, centre_x - WIDTH_PX / (2 * scale), centre_y - HEIGHT_PX / (2 * scale))


class ArrangementView:
    """Draws the screens; a dragged screen snaps to another's edge and is reported through ``moved``."""

    def __init__(self, control: c.Arrangement, moved: Callable[[str, int, int], None]) -> None:
        """Build the drawing for ``control``."""
        self.control, self.moved = control, moved
        self.screens: list[c.Screen] = []
        self.dragging: c.Screen | None = None  # the screen being dragged, at its current drag position
        self.area = Gtk.DrawingArea(content_width=WIDTH_PX, content_height=HEIGHT_PX, focusable=True)
        self.area.set_draw_func(self.draw)
        drag = Gtk.GestureDrag()
        drag.connect("drag-begin", self.pressed)
        drag.connect("drag-update", self.dragged)
        drag.connect("drag-end", self.dropped)
        self.area.add_controller(drag)

    def refresh(self) -> None:
        """Re-read the screens."""
        self.screens = list(self.control.screens())
        self.area.queue_draw()

    def draw(self, _area: Gtk.DrawingArea, cr: cairo.Context[cairo.Surface], _width: int, _height: int) -> None:
        """Paint each screen as a labelled rectangle."""
        view = fit(self.screens)
        for screen in self.screens:
            shown = self.dragging if self.dragging is not None and self.dragging.name == screen.name else screen
            x, y = view.to_view(shown.x, shown.y)
            cr.rectangle(x, y, screen.width * view.scale, screen.height * view.scale)
            cr.set_source_rgba(1, 1, 1, FILL)
            cr.fill_preserve()
            cr.set_source_rgba(1, 1, 1, EDGE)
            cr.stroke()
            cr.move_to(x + LABEL_PX, y + 2 * LABEL_PX)
            cr.show_text(screen.name)

    def pressed(self, _gesture: Gtk.GestureDrag, px: float, py: float) -> None:
        """Pick up the screen under the pointer."""
        view = fit(self.screens)
        for screen in self.screens:
            x, y = view.to_view(screen.x, screen.y)
            if x <= px <= x + screen.width * view.scale and y <= py <= y + screen.height * view.scale:
                self.picked, self.dragging = screen, screen

    def dragged(self, _gesture: Gtk.GestureDrag, dx: float, dy: float) -> None:
        """Follow the pointer."""
        if self.dragging is not None:
            scale = fit(self.screens).scale
            self.dragging = c.Screen(
                self.picked.name,
                round(self.picked.x + dx / scale),
                round(self.picked.y + dy / scale),
                self.picked.width,
                self.picked.height,
            )
            self.area.queue_draw()

    def dropped(self, _gesture: Gtk.GestureDrag, _dx: float, _dy: float) -> None:
        """Snap into place and report the new position."""
        dropped, self.dragging = self.dragging, None
        if dropped is not None:
            others = [s for s in self.screens if s.name != dropped.name]
            x, y = arrangement.snap(dropped, dropped.x, dropped.y, others)
            if (x, y) != (self.picked.x, self.picked.y):
                self.moved(dropped.name, x, y)
        self.area.queue_draw()
