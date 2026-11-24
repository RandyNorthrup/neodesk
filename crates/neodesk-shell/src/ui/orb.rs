//! The Arc Burst orb.
//!
//! A dark disc with a feathered edge, a slowly turning glow, and Siri-style waveform lobes in the theme's orb colours
//! that pulse, rotate and twist.
//!
//! What is drawn ([`lobes`], [`spots`]) is a pure function of time so it can be tested. [`Orb`] draws it on the GPU in
//! one fragment-shader pass; each frame the CPU only computes the ten spots and hands them over as uniforms. At rest
//! it is drawn at a lower frame rate ([`REST_FPS`]); with reduced motion it is a still image.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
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
/// The resting orb is drawn this many times a second.
pub const REST_FPS: u32 = 20;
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
    vec2 p = gl_FragCoord.xy * size / buffer_size;  // the texture's first row is its top, as GTK draws a GL texture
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
    t: Cell<f64>,
    last_frame_us: Cell<i64>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    timer: RefCell<Option<glib::SourceId>>,
    gpu: RefCell<Option<Gpu>>,
    /// Drawn textures GTK has let go of, kept to draw into again: (name, width, height).
    spare: Rc<Spare>,
}

/// Drawn textures GTK has let go of, kept to draw into again: (name, width, height).
type Spare = RefCell<Vec<(u32, i32, i32)>>;

/// What the orb draws with, made once in the pictures' GL context (`ui/pictures.rs`).
struct Gpu {
    context: gtk::gdk::GLContext,
    program: u32,
    vertices: u32,
    framebuffer: u32,
    uniforms: [i32; 7],
}

/// The widget the orb is drawn in: each frame its snapshot draws the orb into a texture and shows it.
mod imp {
    use std::cell::RefCell;
    use std::rc::Weak;

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Default)]
    pub struct OrbArea {
        pub(super) state: RefCell<Weak<super::State>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OrbArea {
        const NAME: &'static str = "NeoDeskOrb";
        type Type = super::OrbArea;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for OrbArea {}

    impl WidgetImpl for OrbArea {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            if let Some(state) = self.state.borrow().upgrade()
                && let Some(texture) = super::render(widget.upcast_ref(), &state)
            {
                let (width, height) = (widget.width(), widget.height());
                #[allow(clippy::cast_precision_loss)] // the orb's size in pixels
                let bounds = gtk::graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
                snapshot.append_texture(&texture, &bounds);
            }
        }
    }
}

glib::wrapper! {
    /// The widget the orb is drawn in.
    pub struct OrbArea(ObjectSubclass<imp::OrbArea>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The orb widget; [`Orb::set_awake`] switches between the dim resting and the full awake look.
///
/// At rest a plain timer asks for [`REST_FPS`] frames, which lets GTK's frame clock sleep in between; awake, a tick
/// callback follows the display. Each frame the shader draws into a texture of the pictures' GL context, which GTK
/// draws as it draws any GL texture: a `GtkGLArea` drew into a texture of its own context and handed it over as a
/// dmabuf, which made the resting orb's frame cost about twice as much CPU (idle, 2026-11-23).
#[derive(Clone)]
pub struct Orb {
    area: OrbArea,
    state: Rc<State>,
}

impl Orb {
    /// An orb in `theme`'s colours (an image to assistive technology; the dock wraps it in a button).
    #[must_use]
    pub fn new(theme: Theme) -> Self {
        let area: OrbArea = glib::Object::builder().property("accessible-role", gtk::AccessibleRole::Img).build();
        let state = Rc::new(State {
            theme: RefCell::new(theme),
            awake: Cell::new(false),
            reduced_motion: Cell::new(false),
            t: Cell::new(0.0),
            last_frame_us: Cell::new(0),
            tick: RefCell::new(None),
            timer: RefCell::new(None),
            gpu: RefCell::new(None),
            spare: Rc::new(Spare::default()),
        });
        area.imp().state.replace(Rc::downgrade(&state));
        let orb = Self { area, state };
        orb.connect();
        orb
    }

    fn connect(&self) {
        let weak = Rc::downgrade(&self.state);
        let area = self.area.downgrade();
        self.area.connect_map(move |_| schedule(&weak, &area));
        let weak = Rc::downgrade(&self.state);
        self.area.connect_unmap(move |_| {
            if let Some(state) = weak.upgrade() {
                stop(&state);
            }
        });
    }

    /// The widget.
    #[must_use]
    pub fn widget(&self) -> &OrbArea {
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

    /// Recolour.
    pub fn set_theme(&self, theme: Theme) {
        self.state.theme.replace(theme);
        self.area.queue_draw();
    }

    /// Full brightness and frame rate when awake.
    pub fn set_awake(&self, awake: bool) {
        if awake != self.state.awake.get() {
            self.state.awake.set(awake);
            schedule(&Rc::downgrade(&self.state), &self.area.downgrade());
            self.area.queue_draw();
        }
    }
}

fn stop(state: &State) {
    if let Some(tick) = state.tick.take() {
        tick.remove();
    }
    if let Some(timer) = state.timer.take() {
        timer.remove();
    }
}

fn schedule(weak: &Weak<State>, area: &glib::WeakRef<OrbArea>) {
    let (Some(state), Some(widget)) = (weak.upgrade(), area.upgrade()) else { return };
    stop(&state);
    if state.reduced_motion.get() || !widget.is_mapped() {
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
                area.queue_draw();
            }
            glib::ControlFlow::Continue
        });
        state.tick.replace(Some(id));
    } else {
        let weak = Rc::downgrade(&state);
        let area = widget.downgrade();
        let period = std::time::Duration::from_millis(u64::from(MS_PER / REST_FPS));
        let id = glib::timeout_add_local(period, move || {
            let (Some(state), Some(area)) = (weak.upgrade(), area.upgrade()) else { return glib::ControlFlow::Break };
            #[allow(clippy::cast_precision_loss)] // microseconds since boot
            state.t.set(glib::monotonic_time() as f64 / US_PER_S);
            area.queue_draw();
            glib::ControlFlow::Continue
        });
        state.timer.replace(Some(id));
    }
}

/// The program, vertex array and framebuffer in the pictures' context (made current by the caller), once.
fn gpu(display: &gtk::gdk::Display) -> Result<Gpu, String> {
    let context = super::pictures::context(display).map_err(str::to_owned)?;
    context.make_current();
    let program = gl::program(VERTEX_SHADER, FRAGMENT_SHADER).map_err(|err| err.to_string())?;
    let names = ["size", "buffer_size", "deep", "edge", "where", "turn", "look"];
    Ok(Gpu {
        program,
        vertices: gl::vertex_array(),
        framebuffer: gl::framebuffer(),
        uniforms: names.map(|name| gl::uniform_location(program, name)),
        context,
    })
}

/// The orb at `state`'s time, drawn at `widget`'s size in device pixels (None: there is no GL to draw it with).
fn render(widget: &gtk::Widget, state: &State) -> Option<gtk::gdk::Texture> {
    let (width, height) = (widget.width(), widget.height());
    let scale = widget.native().and_then(|native| native.surface()).map_or(1.0, |surface| surface.scale());
    #[allow(clippy::cast_possible_truncation)] // pixel sizes
    let buffer = ((f64::from(width) * scale).ceil() as i32, (f64::from(height) * scale).ceil() as i32);
    if width <= 0 || height <= 0 || buffer.0 <= 0 || buffer.1 <= 0 {
        return None;
    }
    let previous = gtk::gdk::GLContext::current();
    if state.gpu.borrow().is_none() {
        match gpu(&widget.display()) {
            Ok(made) => {
                state.gpu.replace(Some(made));
            }
            Err(error) => {
                glib::g_critical!("neodesk-shell", "the orb cannot be drawn: {error}");
                restore(previous.as_ref());
                return None;
            }
        }
    }
    let gpu = state.gpu.borrow();
    let gpu = gpu.as_ref()?;
    gpu.context.make_current();
    let reused = {
        let mut spare = state.spare.borrow_mut();
        let found = spare.iter().position(|(_, w, h)| (*w, *h) == buffer);
        let reused = found.map(|index| spare.swap_remove(index).0);
        for (stale, _, _) in spare.drain(..) {
            gl::delete_target(stale); // drawn at a size the orb no longer has
        }
        reused
    };
    let Some(texture) = reused.or_else(|| gl::target(buffer.0, buffer.1)) else {
        restore(previous.as_ref());
        return None;
    };
    let theme = state.theme.borrow();
    let found = spots(state.t.get(), &theme, f64::from(width), f64::from(height), state.awake.get());
    let spots_where: Vec<f32> = found.iter().flat_map(|s| [s.x, s.y, s.rx, s.ry]).map(f32_of).collect();
    let spots_turn: Vec<f32> = found.iter().map(|s| f32_of(s.angle)).collect();
    let spots_look: Vec<f32> = found
        .iter()
        .flat_map(|s| {
            let [r, g, b] = rgb(s.colour);
            [r, g, b, f32_of(s.alpha)]
        })
        .collect();
    #[allow(clippy::cast_precision_loss)] // pixel sizes
    let draw = gl::Draw {
        program: gpu.program,
        vertices: gpu.vertices,
        uniforms: gpu.uniforms,
        size: [width as f32, height as f32],
        buffer_size: [buffer.0 as f32, buffer.1 as f32],
        deep: rgb(theme.deep),
        edge: rgb(DISC_EDGE),
        spots_where: &spots_where,
        spots_turn: &spots_turn,
        spots_look: &spots_look,
    };
    let fence = gl::draw_into(gpu.framebuffer, texture, buffer, &draw);
    restore(previous.as_ref());
    let Some(fence) = fence else {
        state.spare.borrow_mut().push((texture, buffer.0, buffer.1));
        return None;
    };
    let builder = gtk::gdk::GLTextureBuilder::new()
        .set_context(Some(&gpu.context))
        .set_id(texture)
        .set_width(buffer.0)
        .set_height(buffer.1)
        .set_format(gtk::gdk::MemoryFormat::R8g8b8a8Premultiplied)
        .set_sync(Some(fence as *const std::ffi::c_void));
    let spare = glib::thread_guard::ThreadGuard::new(Rc::downgrade(&state.spare));
    let context = glib::thread_guard::ThreadGuard::new(gpu.context.clone());
    // SAFETY (of the builder's contract): the texture is a complete 2D texture of the context, in the format and
    // size given, which nothing writes to until GTK lets it go; GTK waits on the fence before reading it, and calls
    // the release function once it no longer reads it.
    #[allow(unsafe_code)]
    let made = unsafe { builder.build_with_release_func(move || released(context, spare, texture, buffer, fence)) };
    Some(made)
}

/// GTK let go of a drawn texture: its fence goes, and the texture is kept to draw into again (on the main loop,
/// with the context it was made in current; GTK may let go while it draws with its own context).
fn released(
    context: glib::thread_guard::ThreadGuard<gtk::gdk::GLContext>,
    spare: glib::thread_guard::ThreadGuard<Weak<Spare>>,
    texture: u32,
    size: (i32, i32),
    fence: usize,
) {
    glib::idle_add_once(move || {
        let previous = gtk::gdk::GLContext::current();
        context.get_ref().make_current();
        gl::delete_fence(fence);
        match spare.get_ref().upgrade() {
            Some(spare) => spare.borrow_mut().push((texture, size.0, size.1)),
            None => gl::delete_target(texture),
        }
        restore(previous.as_ref());
    });
}

fn restore(previous: Option<&gtk::gdk::GLContext>) {
    match previous {
        Some(previous) => previous.make_current(),
        None => gtk::gdk::GLContext::clear_current(),
    }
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
    }
}
