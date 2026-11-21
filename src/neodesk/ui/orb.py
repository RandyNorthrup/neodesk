"""The Arc Burst orb.

A dark disc with a feathered edge, a slowly turning glow, and Siri-style waveform lobes in the theme's orb colours
that pulse, rotate and twist.

What is drawn (``lobes``, ``spots``) is a pure function of time so it can be tested. ``OrbWidget`` draws it on the
GPU in one fragment-shader pass; each frame the CPU only computes the ten spots and hands them over as uniforms.
(Drawn on the CPU, or as GTK render nodes, the always-visible resting orb cost a third of a core.) At rest it is
drawn at a lower frame rate; with reduced motion it is a still image.
"""

import logging
import math
from dataclasses import dataclass

import gi

gi.require_version("Gdk", "4.0")
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.theme.model import Rgb, Theme  # noqa: E402
from neodesk.ui import gl  # noqa: E402

log = logging.getLogger(__name__)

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
FRAME_SLACK_US = 1000  # frame times jitter around the period: a 60 Hz frame 16 666 us after the last counts
MS_PER_S, US_PER_S = 1000, 1_000_000
GLOW_ALPHA = 0.55
GLOW_OFFSET = 0.45  # glow centres sit this far out (of the radius)
GLOW_REACH = 0.8  # and spread this far
REST_DIMMING = 0.5  # glow brightness at rest
REST_LOBES = 0.6  # lobe brightness at rest
LOBE_ALPHA = 0.85
MIN_LOBE_HEIGHT = 0.01  # a lobe never collapses to a line (the shader divides by its radii)
DISC_EDGE = Rgb(5, 4, 5)
DISC_DROP = 0.1  # the disc is lit this far (of the radius) below its centre
GLOWS = 4  # one per theme orb colour
SPOTS = GLOWS + LAYERS * LOBES_PER_LAYER
GLES_VERSION = (3, 0)
CHANNEL_MAX = 255
TRIANGLE = 3  # vertices

VERTEX_SHADER = """#version 300 es
// One triangle that covers the whole viewport, from the vertex index alone.
void main() {
    vec2 corner = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
}
"""

FRAGMENT_SHADER = f"""#version 300 es
precision highp float;
uniform vec2 size;            // the widget, in logical pixels
uniform vec2 buffer_size;     // the framebuffer, in device pixels
uniform vec3 deep, edge;      // the disc's centre and rim colours
uniform vec4 where[{SPOTS}];  // each spot's centre x, y and radii x, y (logical pixels)
uniform float turn[{SPOTS}];  // and how far it is turned (radians, clockwise on screen)
uniform vec4 look[{SPOTS}];   // and its colour and peak opacity
out vec4 colour;

// Screen-blend `top` at opacity `alpha` onto an opaque `below` (as GTK's blend nodes do).
vec3 screen(vec3 below, vec3 top, float alpha) {{
    return below * (1.0 - alpha) + alpha * (below + top - below * top);
}}

void main() {{
    vec2 p = vec2(gl_FragCoord.x, buffer_size.y - gl_FragCoord.y) * size / buffer_size;  // y down, like GTK
    vec2 centre = size / 2.0;
    float radius = min(size.x, size.y) / 2.0;
    float drop = radius * {DISC_DROP};
    vec3 rgb = mix(deep, edge, clamp(length(p - centre - vec2(0.0, drop)) / (radius + drop), 0.0, 1.0));
    for (int i = 0; i < {SPOTS}; i++) {{
        vec2 d = p - where[i].xy;
        float s = sin(turn[i]), c = cos(turn[i]);
        vec2 local = vec2(c * d.x + s * d.y, c * d.y - s * d.x);
        float fade = 1.0 - clamp(length(local / where[i].zw), 0.0, 1.0);
        rgb = screen(rgb, look[i].rgb, look[i].a * fade);
    }}
    float outer = clamp((length(p - centre) / radius - {FEATHER_START}) / (1.0 - {FEATHER_START}), 0.0, 1.0);
    colour = vec4(rgb, 1.0) * (1.0 - outer);  // premultiplied, as GTK expects
}}
"""


@dataclass(frozen=True)
class Lobe:
    """One waveform lobe: an ellipse centred on the disc, rotated by ``angle``, stretched by ``height``."""

    angle: float  # radians
    height: float  # 0-1 of the available radius
    colour: Rgb


def cycle(t: float, period: float) -> float:
    """How far through a repeating motion of ``period`` seconds the time ``t`` is, from 0 up to (not including) 1.

    Every motion is computed from this rather than from ``t`` itself, so the orb moves the same however large the
    clock gets (it counts from boot): angles stay within a turn or two, which any renderer, including a GPU's
    32-bit floats, handles exactly.
    """
    return (t % period) / period


def lobes(t: float, theme: Theme) -> list[Lobe]:
    """The lobes at time ``t`` seconds."""
    result = []
    for layer in range(LAYERS):
        spin = (1 if layer == 0 else -1) * 2 * math.pi * cycle(t, SPIN_PERIOD_S[layer])
        for i in range(LOBES_PER_LAYER):
            phase = 2 * math.pi * (cycle(t, WAVE_PERIOD_S[layer]) + i / LOBES_PER_LAYER)
            height = LOBE_MIN_HEIGHT + (1 - LOBE_MIN_HEIGHT) * (0.5 + 0.5 * math.sin(phase))
            angle = spin + i * math.pi / LOBES_PER_LAYER + layer * math.pi / (2 * LOBES_PER_LAYER)
            result.append(Lobe(angle, height, theme.orb[(i + layer) % len(theme.orb)]))
    return result


@dataclass(frozen=True)
class Spot:
    """One soft ellipse screened onto the disc: ``alpha`` at its centre, fading out to nothing at its radii."""

    x: float
    y: float
    rx: float
    ry: float
    angle: float  # radians, clockwise on screen
    colour: Rgb
    alpha: float


def spots(t: float, theme: Theme, width: float, height: float, *, awake: bool) -> list[Spot]:
    """The glows (one per orb colour, circling slowly) and then the lobes, at time ``t``."""
    radius = min(width, height) / 2
    cx, cy = width / 2, height / 2
    turn = 2 * math.pi * cycle(t, GLOW_PERIOD_S)
    glow_alpha = GLOW_ALPHA * (1 if awake else REST_DIMMING)
    spread = radius * GLOW_REACH
    found = []
    for i, colour in enumerate(theme.orb):
        angle = turn + i * math.pi / 2
        x, y = cx + math.cos(angle) * radius * GLOW_OFFSET, cy + math.sin(angle) * radius * GLOW_OFFSET
        found.append(Spot(x, y, spread, spread, 0.0, colour, glow_alpha))
    reach = radius * (1 - WAVE_INSET)
    lobe_alpha = LOBE_ALPHA * (1 if awake else REST_LOBES)
    for lobe in lobes(t, theme):
        ry = reach * max(lobe.height, MIN_LOBE_HEIGHT)
        found.append(Spot(cx, cy, reach * LOBE_WIDTH, ry, lobe.angle, lobe.colour, lobe_alpha))
    return found


def frame_due(now_us: int, last_us: int) -> bool:
    """Whether the awake orb draws a frame at ``now_us``, its last drawn at ``last_us`` (at most ACTIVE_FPS a second).

    Frame times jitter around the display's period, so a frame counts if it is due within FRAME_SLACK_US: with the
    exact period, a 60 Hz display's frames 16 666 us apart missed the 16 666.7 us mark and every other one was dropped.
    """
    return now_us - last_us >= US_PER_S / ACTIVE_FPS - FRAME_SLACK_US


def _rgb(colour: Rgb) -> tuple[float, float, float]:
    return colour.r / CHANNEL_MAX, colour.g / CHANNEL_MAX, colour.b / CHANNEL_MAX


class OrbWidget(Gtk.GLArea):
    """Draws the orb; call ``set_awake`` to switch between the dim resting and the full awake look.

    At rest a plain timer asks for REST_FPS frames, which lets GTK's frame clock sleep in between; awake, a tick
    callback follows the display.
    """

    def __init__(self, theme: Theme) -> None:
        """An orb in ``theme``'s colours (an image to assistive technology; the dock wraps it in a button)."""
        super().__init__(accessible_role=Gtk.AccessibleRole.IMG, has_depth_buffer=False, has_stencil_buffer=False)
        self.set_allowed_apis(Gdk.GLAPI.GLES)
        self.set_required_version(*GLES_VERSION)
        self.theme = theme
        self.awake = False
        self._reduced_motion = False
        self._t = 0.0
        self._last_frame_us = 0
        self._tick_id: int | None = None
        self._timer: int | None = None
        self._program = 0
        self._vertices = 0
        self._uniforms: dict[str, int] = {}
        self.connect("realize", self._realize)
        self.connect("unrealize", self._unrealize)
        self.connect("render", self._render)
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
        self.queue_render()

    def set_awake(self, awake: bool) -> None:  # noqa: FBT001 - plain state switch
        """Full brightness and frame rate when awake."""
        if awake != self.awake:
            self.awake = awake
            self._schedule()
            self.queue_render()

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
        self.queue_render()
        return True

    def _tick(self, _widget: Gtk.Widget, clock: object) -> bool:
        now = clock.get_frame_time()  # type: ignore[attr-defined]  # Gdk.FrameClock
        if frame_due(now, self._last_frame_us):
            self._t = now / US_PER_S
            self._last_frame_us = now
            self.queue_render()
        return True

    def _realize(self, _area: Gtk.GLArea) -> None:
        self.make_current()
        if self.get_error() is not None:
            log.error("no OpenGL ES %s context for the orb: %s", GLES_VERSION, self.get_error())
            return  # GTK shows the error in place of the orb
        try:
            self._program = gl.program(VERTEX_SHADER, FRAGMENT_SHADER)
        except gl.GlError as error:
            log.exception("the orb's shader was rejected by the driver")
            self.set_error(GLib.Error(f"orb shader: {error}"))
            return
        self._vertices = gl.vertex_array()
        names = ("size", "buffer_size", "deep", "edge", "where", "turn", "look")
        self._uniforms = {name: gl.gl.glGetUniformLocation(self._program, name.encode()) for name in names}

    def _unrealize(self, _area: Gtk.GLArea) -> None:
        self.make_current()
        if self._program:
            gl.gl.glDeleteProgram(self._program)
            gl.delete_vertex_array(self._vertices)
        self._program = self._vertices = 0

    def _render(self, _area: Gtk.GLArea, _context: Gdk.GLContext) -> bool:
        if not self._program:
            return False
        width, height = self.get_width(), self.get_height()
        found = spots(self._t, self.theme, width, height, awake=self.awake)
        u, call = self._uniforms, gl.gl
        call.glUseProgram(self._program)
        call.glUniform2f(u["size"], width, height)
        call.glUniform2f(u["buffer_size"], *gl.viewport_size())
        call.glUniform3f(u["deep"], *_rgb(self.theme.deep))
        call.glUniform3f(u["edge"], *_rgb(DISC_EDGE))
        call.glUniform4fv(u["where"], SPOTS, gl.floats([v for s in found for v in (s.x, s.y, s.rx, s.ry)]))
        call.glUniform1fv(u["turn"], SPOTS, gl.floats([s.angle for s in found]))
        call.glUniform4fv(u["look"], SPOTS, gl.floats([v for s in found for v in (*_rgb(s.colour), s.alpha)]))
        call.glDisable(gl.BLEND)
        call.glBindVertexArray(self._vertices)
        call.glDrawArrays(gl.TRIANGLES, 0, TRIANGLE)
        return True
