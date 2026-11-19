"""The Arc Burst orb, drawn with cairo.

A dark disc with a feathered edge, a slowly turning glow, and Siri-style waveform lobes in the theme's orb colours
that pulse, rotate and twist.

Geometry (``lobes``) is a pure function of time so it can be tested; ``OrbWidget`` only draws it with cairo.
At rest the orb is drawn at a lower frame rate; with reduced motion it is a still image.
"""

import math
from dataclasses import dataclass

import cairo
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.theme.model import Rgb, Theme  # noqa: E402

LOBES_PER_LAYER = 3
LAYERS = 2
WAVE_PERIOD_S = (1.7, 2.3)  # each layer pulses at its own speed so the lobes never sync up
SPIN_PERIOD_S = (14.0, 9.0)  # layers turn in opposite directions: the "twist"
GLOW_PERIOD_S = 18.0
LOBE_MIN_HEIGHT = 0.25
LOBE_WIDTH = 0.42  # of the radius
WAVE_INSET = 0.18  # lobes stay inside the disc
FEATHER_START = 0.82  # the disc is solid to 82 % of its radius, then fades out
REST_FPS = 20
ACTIVE_FPS = 60
MS_PER_S, US_PER_S = 1000, 1_000_000
MAX_CACHED_LAYERS = 8  # sizes x states; the dock uses at most a few
GLOW_ALPHA = 0.55
LOBE_ALPHA = 0.85
DISC_EDGE = Rgb(5, 4, 5)


@dataclass(frozen=True)
class Lobe:
    """One waveform lobe: an ellipse centred on the disc, rotated by ``angle``, stretched by ``height``."""

    angle: float  # radians
    height: float  # 0-1 of the available radius
    colour: Rgb


def lobes(t: float, theme: Theme) -> list[Lobe]:
    """The lobes at time ``t`` seconds."""
    result = []
    for layer in range(LAYERS):
        spin = (1 if layer == 0 else -1) * 2 * math.pi * t / SPIN_PERIOD_S[layer]
        for i in range(LOBES_PER_LAYER):
            phase = 2 * math.pi * (t / WAVE_PERIOD_S[layer] + i / LOBES_PER_LAYER)
            height = LOBE_MIN_HEIGHT + (1 - LOBE_MIN_HEIGHT) * (0.5 + 0.5 * math.sin(phase))
            angle = spin + i * math.pi / LOBES_PER_LAYER + layer * math.pi / (2 * LOBES_PER_LAYER)
            result.append(Lobe(angle, height, theme.orb[(i + layer) % len(theme.orb)]))
    return result


def _rgba(colour: Rgb, alpha: float) -> tuple[float, float, float, float]:
    return (colour.r / 255, colour.g / 255, colour.b / 255, alpha)


class OrbWidget(Gtk.DrawingArea):
    """Draws the orb; call ``set_awake`` to switch between the dim resting and the full awake look.

    The disc and the glow never change shape, so they are drawn once per size, theme and state and the glow is
    painted turned; only the lobes are drawn each frame. At rest a plain timer asks for REST_FPS frames, which
    lets GTK's frame clock sleep in between; awake, a tick callback follows the display.
    """

    def __init__(self, theme: Theme) -> None:
        """An orb in ``theme``'s colours (an image to assistive technology; the dock wraps it in a button)."""
        super().__init__(accessible_role=Gtk.AccessibleRole.IMG)
        self.theme = theme
        self.awake = False
        self._reduced_motion = False
        self._t = 0.0
        self._last_frame_us = 0
        self._tick_id: int | None = None
        self._timer: int | None = None
        self._layers: dict[tuple[str, int, int, str, bool], cairo.Surface] = {}
        self.set_draw_func(self._draw)
        self.connect("map", lambda *_: self._schedule())
        self.connect("unmap", lambda *_: self._stop())

    @property
    def reduced_motion(self) -> bool:
        """A still orb (no animation at all)."""
        return self._reduced_motion

    @reduced_motion.setter
    def reduced_motion(self, still: bool) -> None:
        self._reduced_motion = still
        self._schedule()

    def set_theme(self, theme: Theme) -> None:
        """Recolour."""
        self.theme = theme
        self._layers.clear()
        self.queue_draw()

    def set_awake(self, awake: bool) -> None:  # noqa: FBT001 - plain state switch
        """Full brightness and frame rate when awake."""
        if awake != self.awake:
            self.awake = awake
            self._schedule()
            self.queue_draw()

    def _stop(self) -> None:
        if self._tick_id is not None:
            self.remove_tick_callback(self._tick_id)
            self._tick_id = None
        if self._timer is not None:
            GLib.source_remove(self._timer)
            self._timer = None

    def _schedule(self) -> None:
        self._stop()
        if self._reduced_motion or not self.get_mapped():
            return
        if self.awake:
            self._tick_id = self.add_tick_callback(self._tick)
        else:
            self._timer = GLib.timeout_add(round(MS_PER_S / REST_FPS), self._rest_frame)

    def _rest_frame(self) -> bool:
        self._t = GLib.get_monotonic_time() / US_PER_S
        self.queue_draw()
        return True

    def _tick(self, _widget: Gtk.Widget, clock: object) -> bool:
        now = clock.get_frame_time()  # type: ignore[attr-defined]  # Gdk.FrameClock
        if now - self._last_frame_us >= US_PER_S / ACTIVE_FPS:
            self._t = now / US_PER_S
            self._last_frame_us = now
            self.queue_draw()
        return True

    def _layer(self, cr: cairo.Context[cairo.Surface], kind: str, width: int, height: int) -> cairo.Surface:
        key = (kind, width, height, self.theme.key, self.awake)
        if key not in self._layers:
            if len(self._layers) > MAX_CACHED_LAYERS:
                self._layers.clear()
            surface = cr.get_target().create_similar(cairo.CONTENT_COLOR_ALPHA, width, height)
            layer = cairo.Context(surface)
            radius, cx, cy = min(width, height) / 2, width / 2, height / 2
            if kind == "disc":
                disc = cairo.RadialGradient(cx, cy * 1.1, 0, cx, cy, radius)
                disc.add_color_stop_rgba(0, *_rgba(self.theme.deep, 1))
                disc.add_color_stop_rgba(1, *_rgba(DISC_EDGE, 1))
                layer.set_source(disc)
                layer.arc(cx, cy, radius, 0, 2 * math.pi)
                layer.fill()
            else:
                self._draw_glow(layer, cx, cy, radius, turn=0.0)
            self._layers[key] = surface
        return self._layers[key]

    def _draw(self, _area: Gtk.DrawingArea, cr: cairo.Context[cairo.Surface], width: int, height: int) -> None:
        radius = min(width, height) / 2
        cx, cy = width / 2, height / 2
        cr.push_group()
        cr.set_source_surface(self._layer(cr, "disc", width, height), 0, 0)
        cr.paint()
        cr.save()
        cr.translate(cx, cy)
        cr.rotate(2 * math.pi * self._t / GLOW_PERIOD_S)
        cr.translate(-cx, -cy)
        cr.set_operator(cairo.OPERATOR_SCREEN)
        cr.set_source_surface(self._layer(cr, "glow", width, height), 0, 0)
        cr.paint()
        cr.restore()
        self._draw_lobes(cr, cx, cy, radius)
        cr.pop_group_to_source()
        feather = cairo.RadialGradient(cx, cy, radius * FEATHER_START, cx, cy, radius)
        feather.add_color_stop_rgba(0, 0, 0, 0, 1)
        feather.add_color_stop_rgba(1, 0, 0, 0, 0)
        cr.mask(feather)

    def _draw_glow(self, cr: cairo.Context[cairo.Surface], cx: float, cy: float, radius: float, turn: float) -> None:
        cr.set_operator(cairo.OPERATOR_SCREEN)
        for i, colour in enumerate(self.theme.orb):
            angle = turn + i * math.pi / 2
            gx, gy = cx + math.cos(angle) * radius * 0.45, cy + math.sin(angle) * radius * 0.45
            glow = cairo.RadialGradient(gx, gy, 0, gx, gy, radius * 0.8)
            glow.add_color_stop_rgba(0, *_rgba(colour, GLOW_ALPHA * (1 if self.awake else 0.5)))
            glow.add_color_stop_rgba(1, *_rgba(colour, 0))
            cr.set_source(glow)
            cr.arc(cx, cy, radius, 0, 2 * math.pi)
            cr.fill()

    def _draw_lobes(self, cr: cairo.Context[cairo.Surface], cx: float, cy: float, radius: float) -> None:
        reach = radius * (1 - WAVE_INSET)
        alpha = LOBE_ALPHA if self.awake else LOBE_ALPHA * 0.6
        cr.set_operator(cairo.OPERATOR_SCREEN)
        for lobe in lobes(self._t, self.theme):
            cr.save()
            cr.translate(cx, cy)
            cr.rotate(lobe.angle)
            cr.scale(LOBE_WIDTH, max(lobe.height, 0.01))
            shape = cairo.RadialGradient(0, 0, 0, 0, 0, reach)
            shape.add_color_stop_rgba(0, *_rgba(lobe.colour, alpha))
            shape.add_color_stop_rgba(1, *_rgba(lobe.colour, 0))
            cr.set_source(shape)
            cr.arc(0, 0, reach, 0, 2 * math.pi)
            cr.fill()
            cr.restore()
