// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Arc Burst orb.
//!
//! A dark disc with a feathered edge, a slowly turning glow, and Siri-style waveform lobes in the theme's orb colours
//! that pulse, rotate and twist.
//!
//! What is drawn ([`lobes`], [`spots`]) is a pure function of time so it can be tested. [`Orb`] draws it on the GPU in
//! one fragment-shader pass; each frame the CPU only computes the ten spots and hands them over as uniforms. At rest
//! it is drawn at a lower frame rate ([`REST_FPS`]); with reduced motion it is a still image. While it cannot be seen
//! (owner, 2026-11-24: "stop when not seen": its screen off, the session locked, a fullscreen window over it) no frame
//! is drawn at all, and it moves on at once when it can be seen again ([`Orb::set_seen`]).

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use neodesk_core::theme::model::{Rgb, Theme};

use super::gl;

const LOBES_PER_LAYER: usize = 3;
const LAYERS: usize = 2;
const WAVE_PERIOD_S: [f64; 2] = [1.7, 2.3]; // each layer pulses at its own speed so the lobes never sync up
const SPIN_PERIOD_S: [f64; 2] = [14.0, 9.0]; // layers turn in opposite directions: the "twist"
const GLOW_PERIOD_S: f64 = 18.0;
const LOBE_MIN_HEIGHT: f64 = 0.25;
const LOBE_WIDTH: f64 = 0.42; // of the radius
const WAVE_INSET: f64 = 0.18; // lobes stay inside the disc
/// The resting orb is drawn this many times a second before entering idle deep-sleep.
pub const REST_FPS: u32 = 12;
/// Seconds of uninterrupted rest before the orb freezes at 0 fps (0.0% CPU / 0 wakeups/s) until woken.
pub const REST_IDLE_SLEEP_S: u64 = 30;
/// The awake orb at most this many.
pub const ACTIVE_FPS: f64 = 60.0;
/// Frame times jitter around the display's period: a 60 Hz frame 16 666 µs after the last still counts.
pub const FRAME_SLACK_US: f64 = 1000.0;
const US_PER_S: f64 = 1_000_000.0;
const MS_PER: u32 = 1000;
const GLOW_ALPHA: f64 = 0.55;
const GLOW_OFFSET: f64 = 0.45; // glow centres sit this far out (of the radius)
const GLOW_REACH: f64 = 0.8; // and spread this far
const REST_DIMMING: f64 = 0.5; // glow brightness at rest
const REST_LOBES: f64 = 0.6; // lobe brightness at rest
const LOBE_ALPHA: f64 = 0.85;
const MIN_LOBE_HEIGHT: f64 = 0.01; // a lobe never collapses to a line (the shader divides by its radii)
const DISC_EDGE: Rgb = Rgb { r: 5, g: 4, b: 5 };
const GLOWS: usize = 4; // one per theme orb colour
/// Glows and lobes.
pub const SPOTS: usize = GLOWS + LAYERS * LOBES_PER_LAYER;
const CHANNEL_MAX: f64 = 255.0;

const VERTEX_SHADER: &str = "#version 300 es
// One triangle that covers the whole viewport, from the vertex index alone.
void main() {
    vec2 corner = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(corner * 2.0 - 1.0, 0.0, 1.0);
}
";

const FRAGMENT_SHADER: &str = "#version 300 es
precision highp float;
uniform vec2 size;            // the widget, in logical pixels
uniform vec2 buffer_size;     // the framebuffer, in device pixels
uniform vec3 deep, edge;      // the disc's centre and rim colours
uniform vec4 where[10];  // each spot's centre x, y and radii x, y (logical pixels)
uniform float turn[10];  // and how far it is turned (radians, clockwise on screen)
uniform vec4 look[10];   // and its colour and peak opacity
out vec4 colour;

// Screen-blend `top` at opacity `alpha` onto an opaque `below` (as GTK's blend nodes do).
vec3 screen(vec3 below, vec3 top, float alpha) {
    return below * (1.0 - alpha) + alpha * (below + top - below * top);
}

void main() {
    vec2 p = vec2(gl_FragCoord.x, buffer_size.y - gl_FragCoord.y) * size / buffer_size;  // y down, like GTK
    vec2 centre = size / 2.0;
    float radius = min(size.x, size.y) / 2.0;
    float drop = radius * 0.1;
    vec3 rgb = mix(deep, edge, clamp(length(p - centre - vec2(0.0, drop)) / (radius + drop), 0.0, 1.0));
    for (int i = 0; i < 10; i++) {
        vec2 d = p - where[i].xy;
        float s = sin(turn[i]), c = cos(turn[i]);
        vec2 local = vec2(c * d.x + s * d.y, c * d.y - s * d.x);
        float fade = 1.0 - clamp(length(local / where[i].zw), 0.0, 1.0);
        rgb = screen(rgb, look[i].rgb, look[i].a * fade);
    }
    float outer = clamp((length(p - centre) / radius - 0.82) / (1.0 - 0.82), 0.0, 1.0);
    colour = vec4(rgb, 1.0) * (1.0 - outer);  // premultiplied, as GTK expects
}
";

/// One waveform lobe: an ellipse centred on the disc, rotated by `angle`, stretched by `height`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lobe {
    /// Radians.
    pub angle: f64,
    /// 0-1 of the available radius.
    pub height: f64,
    /// Its colour.
    pub colour: Rgb,
}

/// How far through a repeating motion of `period` seconds the time `t` is, from 0 up to (not including) 1.
///
/// Every motion is computed from this rather than from `t` itself, so the orb moves the same however large the
/// clock gets: angles stay within a turn or two, which a GPU's 32-bit floats handle exactly.
#[must_use]
pub fn cycle(t: f64, period: f64) -> f64 {
    (t % period) / period
}

#[allow(clippy::cast_precision_loss)] // small counts
fn float(n: usize) -> f64 {
    n as f64
}

/// The lobes at time `t` seconds.
#[must_use]
pub fn lobes(t: f64, theme: &Theme) -> Vec<Lobe> {
    let mut result = Vec::with_capacity(LAYERS * LOBES_PER_LAYER);
    for layer in 0..LAYERS {
        let sign = if layer == 0 { 1.0 } else { -1.0 };
        let spin = sign * 2.0 * PI * cycle(t, SPIN_PERIOD_S[layer]);
        for i in 0..LOBES_PER_LAYER {
            let phase = 2.0 * PI * (cycle(t, WAVE_PERIOD_S[layer]) + float(i) / float(LOBES_PER_LAYER));
            let height = LOBE_MIN_HEIGHT + (1.0 - LOBE_MIN_HEIGHT) * (0.5 + 0.5 * phase.sin());
            let angle = spin + float(i) * PI / float(LOBES_PER_LAYER) + float(layer) * PI / float(2 * LOBES_PER_LAYER);
            result.push(Lobe { angle, height, colour: theme.orb[(i + layer) % theme.orb.len()] });
        }
    }
    result
}

/// One soft ellipse screened onto the disc: `alpha` at its centre, fading out to nothing at its radii.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    /// Centre x.
    pub x: f64,
    /// Centre y.
    pub y: f64,
    /// Horizontal radius.
    pub rx: f64,
    /// Vertical radius.
    pub ry: f64,
    /// Radians, clockwise on screen.
    pub angle: f64,
    /// Its colour.
    pub colour: Rgb,
    /// Opacity at its centre.
    pub alpha: f64,
}

/// The glows (one per orb colour, circling slowly) and then the lobes, at time `t`.
#[must_use]
pub fn spots(t: f64, theme: &Theme, width: f64, height: f64, awake: bool) -> Vec<Spot> {
    let radius = width.min(height) / 2.0;
    let (cx, cy) = (width / 2.0, height / 2.0);
    let turn = 2.0 * PI * cycle(t, GLOW_PERIOD_S);
    let glow_alpha = GLOW_ALPHA * if awake { 1.0 } else { REST_DIMMING };
    let spread = radius * GLOW_REACH;
    let mut found = Vec::with_capacity(SPOTS);
    for (i, colour) in theme.orb.iter().enumerate() {
        let angle = turn + float(i) * PI / 2.0;
        let (x, y) = (cx + angle.cos() * radius * GLOW_OFFSET, cy + angle.sin() * radius * GLOW_OFFSET);
        found.push(Spot { x, y, rx: spread, ry: spread, angle: 0.0, colour: *colour, alpha: glow_alpha });
    }
    let reach = radius * (1.0 - WAVE_INSET);
    let lobe_alpha = LOBE_ALPHA * if awake { 1.0 } else { REST_LOBES };
    for lobe in lobes(t, theme) {
        let ry = reach * lobe.height.max(MIN_LOBE_HEIGHT);
        found.push(Spot {
            x: cx,
            y: cy,
            rx: reach * LOBE_WIDTH,
            ry,
            angle: lobe.angle,
            colour: lobe.colour,
            alpha: lobe_alpha,
        });
    }
    found
}

/// Whether the awake orb draws a frame at `now_us`, its last drawn at `last_us` (at most [`ACTIVE_FPS`] a second).
///
/// Frame times jitter around the display's period, so a frame counts if it is due within [`FRAME_SLACK_US`]: with
/// the exact period, a 60 Hz display's frames 16 666 µs apart missed the 16 666.7 µs mark and every other one was
/// dropped (fixed in both implementations).
#[must_use]
pub fn frame_due(now_us: i64, last_us: i64) -> bool {
    #[allow(clippy::cast_precision_loss)] // microseconds between frames
    let elapsed = (now_us - last_us) as f64;
    elapsed >= US_PER_S / ACTIVE_FPS - FRAME_SLACK_US
}

#[allow(clippy::cast_possible_truncation)] // uniforms are 32-bit floats, as the reference handed them over
fn f32_of(value: f64) -> f32 {
    value as f32
}

fn rgb(colour: Rgb) -> [f32; 3] {
    let channel = |c: u8| f32_of(f64::from(c) / CHANNEL_MAX);
    [channel(colour.r), channel(colour.g), channel(colour.b)]
}

struct State {
    theme: RefCell<Theme>,
    awake: Cell<bool>,
    reduced_motion: Cell<bool>,
    /// Whether it can be seen (no frames are drawn while it cannot).
    seen: Cell<bool>,
    /// How many frames it has drawn (`stats`).
    frames: Cell<u64>,
    t: Cell<f64>,
    last_frame_us: Cell<i64>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    timer: RefCell<Option<glib::SourceId>>,
    rest_started_us: Cell<i64>,
    program: Cell<u32>,
    vertices: Cell<u32>,
    uniforms: Cell<[i32; 7]>,
}

/// The orb widget; [`Orb::set_awake`] switches between the dim resting and the full awake look.
///
/// At rest a plain timer asks for [`REST_FPS`] frames, which lets GTK's frame clock sleep in between; awake, a tick
/// callback follows the display.
#[derive(Clone)]
pub struct Orb {
    area: gtk::GLArea,
    state: Rc<State>,
}

impl Orb {
    /// An orb in `theme`'s colours (an image to assistive technology; the dock wraps it in a button).
    #[must_use]
    pub fn new(theme: Theme) -> Self {
        let area = gtk::GLArea::builder()
            .accessible_role(gtk::AccessibleRole::Img)
            .has_depth_buffer(false)
            .has_stencil_buffer(false)
            .allowed_apis(gtk::gdk::GLAPI::GLES)
            .build();
        area.set_required_version(3, 0);
        let state = Rc::new(State {
            theme: RefCell::new(theme),
            awake: Cell::new(false),
            reduced_motion: Cell::new(false),
            seen: Cell::new(true),
            frames: Cell::new(0),
            t: Cell::new(0.0),
            last_frame_us: Cell::new(0),
            tick: RefCell::new(None),
            timer: RefCell::new(None),
            rest_started_us: Cell::new(0),
            program: Cell::new(0),
            vertices: Cell::new(0),
            uniforms: Cell::new([-1; 7]),
        });
        let orb = Self { area, state };
        orb.connect();
        orb
    }

    fn connect(&self) {
        let weak = Rc::downgrade(&self.state);
        self.area.connect_realize(move |area| {
            if let Some(state) = weak.upgrade() {
                realize(area, &state);
            }
        });
        let weak = Rc::downgrade(&self.state);
        self.area.connect_unrealize(move |area| {
            if let Some(state) = weak.upgrade() {
                area.make_current();
                if state.program.get() != 0 {
                    gl::delete_program(state.program.get());
                    gl::delete_vertex_array(state.vertices.get());
                }
                state.program.set(0);
                state.vertices.set(0);
            }
        });
        let weak = Rc::downgrade(&self.state);
        self.area.connect_render(move |area, _context| {
            weak.upgrade().map_or(glib::Propagation::Proceed, |state| render(area, &state))
        });
        let weak = Rc::downgrade(&self.state);
        let area = self.area.downgrade();
        self.area.connect_map(move |_| schedule(&weak, &area));
        let weak = Rc::downgrade(&self.state);
        self.area.connect_unmap(move |area| {
            if let Some(state) = weak.upgrade() {
                stop(area, &state);
            }
        });
    }

    /// The widget.
    #[must_use]
    pub fn widget(&self) -> &gtk::GLArea {
        &self.area
    }

    /// The colours drawn.
    #[must_use]
    pub fn theme(&self) -> Theme {
        self.state.theme.borrow().clone()
    }

    /// Whether the orb is awake.
    #[must_use]
    pub fn awake(&self) -> bool {
        self.state.awake.get()
    }

    /// Whether the orb is still.
    #[must_use]
    pub fn reduced_motion(&self) -> bool {
        self.state.reduced_motion.get()
    }

    /// A still orb (no animation at all), or animated again.
    pub fn set_reduced_motion(&self, still: bool) {
        self.state.reduced_motion.set(still);
        schedule(&Rc::downgrade(&self.state), &self.area.downgrade());
    }

    /// Whether it can be seen: while it cannot, no frame is drawn; once it can, it moves on from where the time is.
    pub fn set_seen(&self, seen: bool) {
        if seen != self.state.seen.replace(seen) {
            schedule(&Rc::downgrade(&self.state), &self.area.downgrade());
            if seen {
                #[allow(clippy::cast_precision_loss)] // microseconds since boot
                self.state.t.set(glib::monotonic_time() as f64 / US_PER_S);
                self.area.queue_render();
            }
        }
    }

    /// Whether it can be seen.
    #[must_use]
    pub fn seen(&self) -> bool {
        self.state.seen.get()
    }

    /// How many frames it has drawn since it was made.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.state.frames.get()
    }

    /// Recolour (drawn in the new colours once it can be seen).
    pub fn set_theme(&self, theme: Theme) {
        self.state.theme.replace(theme);
        self.draw_if_seen();
    }

    /// Full brightness and frame rate when awake.
    pub fn set_awake(&self, awake: bool) {
        if awake != self.state.awake.get() {
            self.state.awake.set(awake);
            schedule(&Rc::downgrade(&self.state), &self.area.downgrade());
            self.draw_if_seen();
        }
    }

    /// A frame for a change of look, unless no one can see it (it is drawn as it then is once it can be).
    fn draw_if_seen(&self) {
        if self.state.seen.get() {
            self.area.queue_render();
        }
    }
}

fn stop(area: &gtk::GLArea, state: &State) {
    let _ = area;
    if let Some(tick) = state.tick.take() {
        tick.remove();
    }
    if let Some(timer) = state.timer.take() {
        timer.remove();
    }
}

fn schedule(weak: &Weak<State>, area: &glib::WeakRef<gtk::GLArea>) {
    let (Some(state), Some(widget)) = (weak.upgrade(), area.upgrade()) else { return };
    stop(&widget, &state);
    if state.reduced_motion.get() || !state.seen.get() || !widget.is_mapped() {
        return;
    }
    if state.awake.get() {
        let weak = Rc::downgrade(&state);
        let id = widget.add_tick_callback(move |area, clock| {
            let Some(state) = weak.upgrade() else { return glib::ControlFlow::Break };
            let now = clock.frame_time();
            #[allow(clippy::cast_precision_loss)] // microseconds since boot
            if frame_due(now, state.last_frame_us.get()) {
                state.t.set(now as f64 / US_PER_S);
                state.last_frame_us.set(now);
                area.queue_render();
            }
            glib::ControlFlow::Continue
        });
        state.tick.replace(Some(id));
    } else {
        let weak = Rc::downgrade(&state);
        let area = widget.downgrade();
        state.rest_started_us.set(glib::monotonic_time());
        let period = std::time::Duration::from_millis(u64::from(MS_PER / REST_FPS));
        let sleep_us = i64::try_from(REST_IDLE_SLEEP_S).unwrap_or(30) * 1_000_000;
        let id = glib::timeout_add_local(period, move || {
            let (Some(state), Some(area)) = (weak.upgrade(), area.upgrade()) else { return glib::ControlFlow::Break };
            let now = glib::monotonic_time();
            if now.saturating_sub(state.rest_started_us.get()) >= sleep_us {
                // Deep idle: keep the glowing resting frame visible with zero timer wakeups until woken.
                state.timer.replace(None);
                return glib::ControlFlow::Break;
            }
            #[allow(clippy::cast_precision_loss)] // microseconds since boot
            state.t.set(now as f64 / US_PER_S);
            area.queue_render();
            glib::ControlFlow::Continue
        });
        state.timer.replace(Some(id));
    }
}

fn realize(area: &gtk::GLArea, state: &State) {
    area.make_current();
    if let Some(error) = area.error() {
        glib::g_critical!("neodesk-shell", "no OpenGL ES 3.0 context for the orb: {error}");
        return; // GTK shows the error in place of the orb
    }
    let program = match gl::program(VERTEX_SHADER, FRAGMENT_SHADER) {
        Ok(program) => program,
        Err(error) => {
            glib::g_critical!("neodesk-shell", "the orb's shader was rejected by the driver: {error}");
            area.set_error(Some(&glib::Error::new(
                gtk::gdk::GLError::CompilationFailed,
                &format!("orb shader: {error}"),
            )));
            return;
        }
    };
    state.program.set(program);
    state.vertices.set(gl::vertex_array());
    let names = ["size", "buffer_size", "deep", "edge", "where", "turn", "look"];
    state.uniforms.set(names.map(|name| gl::uniform_location(program, name)));
}

/// Pack the 10 orb spots directly into fixed stack buffers so `render()` makes zero heap allocations per frame.
fn pack_spot_uniforms(found: &[Spot]) -> ([f32; SPOTS * 4], [f32; SPOTS], [f32; SPOTS * 4]) {
    let mut where_buf = [0.0_f32; SPOTS * 4];
    let mut turn_buf = [0.0_f32; SPOTS];
    let mut look_buf = [0.0_f32; SPOTS * 4];
    for (i, s) in found.iter().take(SPOTS).enumerate() {
        let w = i * 4;
        where_buf[w] = f32_of(s.x);
        where_buf[w + 1] = f32_of(s.y);
        where_buf[w + 2] = f32_of(s.rx);
        where_buf[w + 3] = f32_of(s.ry);
        turn_buf[i] = f32_of(s.angle);
        let [r, g, b] = rgb(s.colour);
        look_buf[w] = r;
        look_buf[w + 1] = g;
        look_buf[w + 2] = b;
        look_buf[w + 3] = f32_of(s.alpha);
    }
    (where_buf, turn_buf, look_buf)
}

fn render(area: &gtk::GLArea, state: &State) -> glib::Propagation {
    if state.program.get() == 0 {
        return glib::Propagation::Proceed;
    }
    state.frames.set(state.frames.get() + 1);
    let (width, height) = (area.width(), area.height());
    let theme = state.theme.borrow();
    let found = spots(state.t.get(), &theme, f64::from(width), f64::from(height), state.awake.get());
    let (spots_where, spots_turn, spots_look) = pack_spot_uniforms(&found);
    let (buffer_width, buffer_height) = gl::viewport_size();
    #[allow(clippy::cast_precision_loss)] // pixel sizes
    gl::draw(&gl::Draw {
        program: state.program.get(),
        vertices: state.vertices.get(),
        uniforms: state.uniforms.get(),
        size: [width as f32, height as f32],
        buffer_size: [buffer_width as f32, buffer_height as f32],
        deep: rgb(theme.deep),
        edge: rgb(DISC_EDGE),
        spots_where: &spots_where,
        spots_turn: &spots_turn,
        spots_look: &spots_look,
    });
    glib::Propagation::Stop
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_awake_orb_draws_every_frame_of_a_60_hz_display() {
        let frames = [0, 16_666, 33_333, 50_000, 66_666];
        assert!(frames.windows(2).all(|pair| frame_due(pair[1], pair[0])));
        assert!(!frame_due(8_333, 0), "a 120 Hz display's next frame is too soon");
    }

    #[test]
    fn the_orb_is_ten_spots_dimmer_at_rest() {
        let theme = neodesk_core::theme::model::builtin("rose-gold").unwrap();
        let awake = spots(12.5, &theme, 72.0, 72.0, true);
        let rest = spots(12.5, &theme, 72.0, 72.0, false);
        assert_eq!(awake.len(), SPOTS);
        assert!((awake[0].alpha - GLOW_ALPHA).abs() < 1e-12 && (rest[0].alpha - GLOW_ALPHA / 2.0).abs() < 1e-12);
        assert!(awake[4..].iter().all(|s| s.ry >= 72.0 / 2.0 * (1.0 - WAVE_INSET) * MIN_LOBE_HEIGHT));
        assert!((cycle(1e9 + 0.85, 1.7) - (1e9 + 0.85) % 1.7 / 1.7).abs() < 1e-12);
        let (where_buf, turn_buf, look_buf) = pack_spot_uniforms(&rest);
        assert_eq!(where_buf.len(), SPOTS * 4);
        assert_eq!(turn_buf.len(), SPOTS);
        assert!((f64::from(look_buf[3]) - GLOW_ALPHA / 2.0).abs() < 1e-6);
    }
}
