"""Two faces of one card; ``flip`` turns the card edge-on, swaps the face and turns it back."""

import gi

gi.require_version("GLib", "2.0")
gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402 - must follow gi.require_version

HALF_TURN_MS = 220  # matches the transitions of .flip-out / .flip-in in ui.style


class FlipCard(Gtk.Stack):
    """A stack of a front and a back face with a flip animation (instant under reduced motion)."""

    def __init__(self, front: Gtk.Widget, back: Gtk.Widget) -> None:
        """Hold ``front`` (shown) and ``back``."""
        super().__init__(transition_type=Gtk.StackTransitionType.NONE)
        self.add_named(front, "front")
        self.add_named(back, "back")
        self.set_visible_child_name("front")
        self.reduced_motion = False
        self._busy = False

    @property
    def showing_back(self) -> bool:
        """Whether the back face is showing."""
        return self.get_visible_child_name() == "back"

    def flip(self) -> None:
        """Show the other face; ignored while a flip is running."""
        if self._busy:
            return
        other = "front" if self.showing_back else "back"
        if self.reduced_motion:
            self.set_visible_child_name(other)
            return
        self._busy = True
        self.add_css_class("flip-out")

        def halfway() -> bool:
            self.remove_css_class("flip-out")
            self.set_visible_child_name(other)
            self.add_css_class("flip-start")
            GLib.idle_add(turn_back)
            return False

        def turn_back() -> bool:
            self.remove_css_class("flip-start")
            self.add_css_class("flip-in")
            GLib.timeout_add(HALF_TURN_MS, done)
            return False

        def done() -> bool:
            self.remove_css_class("flip-in")
            self._busy = False
            return False

        GLib.timeout_add(HALF_TURN_MS, halfway)
