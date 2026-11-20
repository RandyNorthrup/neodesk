"""Two faces of one card; ``flip`` turns the card edge-on, swaps the face and turns it back.

The turn is drawn by the card itself, one step per display frame: the face narrows about its vertical centre line
to nothing and the other face widens back out, the width following the cosine of the turn as a card seen
head-on does. It stays an upright rectangle throughout, so the glass keeps its backdrop blur (the compositor
blurs rectangles; under a 3D perspective the blur had to be dropped and the glass changed while it turned).
CSS transitions are not used: GTK blended a ``perspective() rotateY()`` transition as whole matrices, which made
the card tilt in its own plane.
"""

import math
from typing import override

import gi

gi.require_version("Graphene", "1.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Graphene, Gtk  # noqa: E402 - must follow gi.require_version

HALF_TURN_MS = 220  # edge-on after this long, back flat after twice this
EDGE_ON_DEG = 90.0
MIN_WIDTH = 0.01  # of the face: thinner than this is not drawn (edge-on)
US_PER_MS = 1000
PENDING = -1  # a flip asked for, not yet drawn


def angle_at(elapsed_ms: float) -> float | None:
    """The card's turn (degrees) ``elapsed_ms`` into a flip; None once it is over.

    The first half eases in from flat to edge-on (the old face), the second eases out from edge-on (the new
    face, from the other side) back to flat, so the card turns one way throughout.
    """
    if elapsed_ms >= 2 * HALF_TURN_MS:
        return None
    if elapsed_ms < HALF_TURN_MS:
        t = elapsed_ms / HALF_TURN_MS
        return EDGE_ON_DEG * t * t  # ease in
    t = (elapsed_ms - HALF_TURN_MS) / HALF_TURN_MS
    return -EDGE_ON_DEG * (1 - t) * (1 - t)  # ease out


def width_at(angle: float) -> float:
    """How wide (0-1) a face turned by ``angle`` degrees looks from the front."""
    return abs(math.cos(math.radians(angle)))


class FlipCard(Gtk.Stack):
    """A stack of a front and a back face with a flip animation (instant under reduced motion)."""

    def __init__(self, front: Gtk.Widget, back: Gtk.Widget) -> None:
        """Hold ``front`` (shown) and ``back``."""
        super().__init__(transition_type=Gtk.StackTransitionType.NONE)
        self.add_named(front, "front")
        self.add_named(back, "back")
        self.set_visible_child_name("front")
        self.reduced_motion = False
        self._angle = 0.0
        self._started_us: int | None = None
        self._target = "front"

    @property
    def showing_back(self) -> bool:
        """Whether the back face is showing."""
        return self.get_visible_child_name() == "back"

    @property
    def busy(self) -> bool:
        """Whether a flip is running (another flip is ignored until it ends)."""
        return self._started_us is not None

    def flip(self) -> None:
        """Show the other face; ignored while a flip is running."""
        if self.busy:
            return
        self._target = "front" if self.showing_back else "back"
        if self.reduced_motion or not self.get_mapped():
            self.set_visible_child_name(self._target)
            return
        self._started_us = PENDING  # timed from the first frame: an idle frame clock's last time can be old
        self.add_tick_callback(self._tick)

    def _tick(self, _widget: Gtk.Widget, clock: object) -> bool:
        now = clock.get_frame_time()  # type: ignore[attr-defined]  # Gdk.FrameClock
        if self._started_us == PENDING:
            self._started_us = now
        elapsed_ms = (now - (self._started_us or now)) / US_PER_MS
        angle = angle_at(elapsed_ms)
        if angle is not None and angle < 0 and self.get_visible_child_name() != self._target:
            self.set_visible_child_name(self._target)  # edge-on: swap the faces
        if angle is None:
            self.set_visible_child_name(self._target)
            self._angle, self._started_us = 0.0, None
            self.queue_draw()
            return False
        self._angle = angle
        self.queue_draw()
        return True

    @override
    def do_snapshot(self, snapshot: Gtk.Snapshot) -> None:
        """Draw the shown face, narrowed by the flip's current turn."""
        if self._angle == 0:
            Gtk.Stack.do_snapshot(self, snapshot)
            return
        width = width_at(self._angle)
        if width < MIN_WIDTH:
            return  # edge-on: nothing to see
        cx = self.get_width() / 2
        snapshot.save()
        snapshot.translate(Graphene.Point().init(cx, 0))
        snapshot.scale(width, 1)
        snapshot.translate(Graphene.Point().init(-cx, 0))
        Gtk.Stack.do_snapshot(self, snapshot)
        snapshot.restore()
