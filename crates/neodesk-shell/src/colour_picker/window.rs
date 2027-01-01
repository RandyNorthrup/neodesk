// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fullscreen magnified pixel-loupe overlay (`neodesk colour-picker`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::cairo;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer};
use neodesk_core::paths::XdgDirs;

use super::model::{ColourFormat, Rgb, SwatchHistory, sample_pixel};
use crate::screenshot::Screenshots;
use crate::screenshot::pixels::{Pixels, Screen};
use crate::ui::layer;
use crate::ui::overlay::close_on_switching;

const NAMESPACE: &str = "neodesk-colour-picker";
const TITLE: &str = "Screen Color Picker";
/// Odd grid size of magnified pixels shown inside the circular loupe (`11x11`).
const LOUPE_CELLS: i32 = 11;
/// Size of each zoomed pixel cell inside the loupe in logical pixels.
const LOUPE_CELL_PX: f64 = 12.0;
/// Radius of the circular pixel loupe.
const LOUPE_RADIUS: f64 = (LOUPE_CELLS as f64 * LOUPE_CELL_PX) * 0.5;
/// Offset of the loupe from the cursor so it never covers the crosshair pixel.
const LOUPE_OFFSET: f64 = 24.0;
/// Width/height of each recent swatch square along the bottom bar.
const SWATCH_SIZE: f64 = 24.0;
const SWATCH_GAP: f64 = 8.0;
/// Maximum completed portal results retained until polled.
const MAX_PORTAL_RESULTS: usize = 32;
/// Prefix required on portal notification socket filenames inside `$XDG_RUNTIME_DIR`.
const PORTAL_NOTIFY_PREFIX: &str = "neodesk-pick-";
const NOTIFY_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
enum PickerMode {
    /// Normal desktop invocation (`neodesk colour-picker`): copies to clipboard and saves swatch history.
    Desktop,
    /// Portal `PickColor` invocation: returns `(r, g, b)` to the caller without touching clipboard or history.
    Portal { request_id: u64, notify_socket: Option<PathBuf> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortalOutcome {
    Pending,
    Picked(Rgb),
    Cancelled,
    Closed,
}

impl PortalOutcome {
    fn to_json(self) -> serde_json::Value {
        match self {
            Self::Pending => serde_json::json!({"status": "pending"}),
            Self::Picked(rgb) => serde_json::json!({"status": "picked", "r": rgb.r, "g": rgb.g, "b": rgb.b}),
            Self::Cancelled => serde_json::json!({"status": "cancelled"}),
            Self::Closed => serde_json::json!({"status": "closed"}),
        }
    }
}

struct SurfaceState {
    screen: Screen,
    pixels: Pixels,
    window: gtk::Window,
    area: gtk::DrawingArea,
    /// Where the pointer is, or the arrow keys moved the crosshair to (`None`: it is on another screen).
    cursor: Cell<Option<(f64, f64)>>,
}

impl SurfaceState {
    /// The crosshair, which starts in the middle when only the keyboard is used.
    fn crosshair(&self) -> (f64, f64) {
        self.cursor.get().unwrap_or((self.screen.width * 0.5, self.screen.height * 0.5))
    }
}

struct Inner {
    runtime_dir: Option<PathBuf>,
    screenshots: Option<Screenshots>,
    history: RefCell<SwatchHistory>,
    format: Cell<ColourFormat>,
    surfaces: RefCell<Vec<Rc<SurfaceState>>>,
    active_surface: RefCell<Option<Rc<SurfaceState>>>,
    last_picked: RefCell<Option<String>>,
    open: Cell<bool>,
    mode: RefCell<PickerMode>,
    next_request_id: Cell<u64>,
    portal_results: RefCell<HashMap<u64, PortalOutcome>>,
}

/// Resident native Screen Colour Picker reusing NeoDesk's `wlr-screencopy` pipeline.
#[derive(Clone)]
pub struct ColourPicker {
    inner: Rc<Inner>,
}

impl ColourPicker {
    /// Create the colour picker backed by `screenshots` (if available) and `dirs` state folder.
    #[must_use]
    pub fn new(dirs: &XdgDirs, screenshots: Option<Screenshots>) -> Self {
        Self {
            inner: Rc::new(Inner {
                runtime_dir: dirs.runtime_dir.clone(),
                screenshots,
                history: RefCell::new(SwatchHistory::load(&dirs.state_dir())),
                format: Cell::new(ColourFormat::Hex),
                surfaces: RefCell::new(Vec::new()),
                active_surface: RefCell::new(None),
                last_picked: RefCell::new(None),
                open: Cell::new(false),
                mode: RefCell::new(PickerMode::Desktop),
                next_request_id: Cell::new(1),
                portal_results: RefCell::new(HashMap::new()),
            }),
        }
    }

    /// Whether the colour picker overlay is currently active.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.inner.open.get()
    }

    /// Close any open colour-picker surfaces and free the frozen screen captures.
    pub fn close(&self) {
        self.finish_portal_if_active(PortalOutcome::Closed);
        self.close_windows();
    }

    fn cancel(&self) {
        self.finish_portal_if_active(PortalOutcome::Cancelled);
        self.close_windows();
    }

    fn close_windows(&self) {
        self.inner.open.set(false);
        self.inner.active_surface.replace(None);
        let surfaces: Vec<Rc<SurfaceState>> = self.inner.surfaces.borrow_mut().drain(..).collect();
        for surf in surfaces {
            surf.window.destroy();
        }
    }

    fn finish_portal_if_active(&self, outcome: PortalOutcome) {
        let prev = self.inner.mode.replace(PickerMode::Desktop);
        if let PickerMode::Portal { request_id, notify_socket } = prev {
            self.record_portal_outcome(request_id, outcome);
            if let Some(path) = notify_socket {
                notify_portal_socket(path, outcome);
            }
        }
    }

    fn record_portal_outcome(&self, request_id: u64, outcome: PortalOutcome) {
        let mut results = self.inner.portal_results.borrow_mut();
        if results.len() >= MAX_PORTAL_RESULTS && !results.contains_key(&request_id) {
            let oldest = results.keys().copied().min();
            if let Some(k) = oldest {
                results.remove(&k);
            }
        }
        results.insert(request_id, outcome);
    }

    /// Handle a warm-socket `colour-picker` request (`toggle`, `open`, `close`, `history`, `pick`,
    /// `portal-open`, `portal-cancel`, `portal-result`).
    ///
    /// # Errors
    /// Returns an error if the action, format, or portal arguments are invalid or screen capture is unavailable.
    pub fn handle_request(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let action = args.get("action").and_then(serde_json::Value::as_str).unwrap_or("toggle");
        let fmt_raw = args.get("format").and_then(serde_json::Value::as_str).unwrap_or("");
        if !fmt_raw.is_empty() {
            let fmt = ColourFormat::parse(fmt_raw)
                .ok_or_else(|| format!("colour-picker: unknown format {fmt_raw:?} (hex, rgb, hsl)"))?;
            self.inner.format.set(fmt);
        }
        match action {
            "" | "toggle" => {
                if self.is_open() {
                    self.close();
                    Ok(serde_json::json!({"open": false}))
                } else {
                    self.open(PickerMode::Desktop)?;
                    Ok(serde_json::json!({"open": true}))
                }
            }
            "open" => {
                self.open(PickerMode::Desktop)?;
                Ok(serde_json::json!({"open": true}))
            }
            "close" => {
                self.close();
                Ok(serde_json::json!({"open": false}))
            }
            "history" => {
                let items = self.inner.history.borrow().items().to_vec();
                Ok(serde_json::json!({
                    "history": items,
                    "last": self.inner.last_picked.borrow().clone(),
                    "format": self.inner.format.get().label(),
                    "open": self.is_open(),
                }))
            }
            "pick" => {
                let picked = self.pick_current();
                Ok(serde_json::json!({
                    "colour": picked,
                    "open": self.is_open(),
                }))
            }
            "portal-open" => self.handle_portal_open(args),
            "portal-cancel" => self.handle_portal_cancel(args),
            "portal-result" => self.handle_portal_result(args),
            other => Err(format!(
                "colour-picker: unknown action {} (toggle, open, close, history, pick, portal-open, portal-cancel, portal-result)",
                neodesk_core::pyrepr::string(other)
            )),
        }
    }

    fn handle_portal_open(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let notify_socket = match args.get("notify_socket").and_then(serde_json::Value::as_str) {
            Some(raw) if !raw.is_empty() => {
                let validated = validate_notify_socket(Path::new(raw), self.inner.runtime_dir.as_deref())
                    .ok_or_else(|| "colour-picker: invalid notify_socket path".to_owned())?;
                Some(validated)
            }
            _ => None,
        };
        let request_id = self.inner.next_request_id.get();
        self.inner.next_request_id.set(request_id.saturating_add(1).max(1));
        self.record_portal_outcome(request_id, PortalOutcome::Pending);
        if let Err(err) = self.open(PickerMode::Portal { request_id, notify_socket }) {
            self.record_portal_outcome(request_id, PortalOutcome::Closed);
            return Err(err);
        }
        Ok(serde_json::json!({"open": true, "request_id": request_id}))
    }

    fn handle_portal_cancel(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let request_id = args
            .get("request_id")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "colour-picker: portal-cancel requires numeric request_id".to_owned())?;
        let matches_active = matches!(
            *self.inner.mode.borrow(),
            PickerMode::Portal { request_id: cur, .. } if cur == request_id
        );
        if matches_active {
            self.close();
        }
        Ok(serde_json::json!({"closed": matches_active, "open": self.is_open()}))
    }

    fn handle_portal_result(
        &self,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let request_id = args
            .get("request_id")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| "colour-picker: portal-result requires numeric request_id".to_owned())?;
        let outcome = {
            let mut results = self.inner.portal_results.borrow_mut();
            match results.get(&request_id).copied() {
                Some(PortalOutcome::Pending) => Some(PortalOutcome::Pending),
                Some(done) => {
                    results.remove(&request_id);
                    Some(done)
                }
                None => None,
            }
        };
        Ok(outcome.map_or_else(|| serde_json::json!({"status": "unknown"}), PortalOutcome::to_json))
    }

    fn open(&self, mode: PickerMode) -> Result<(), String> {
        let screenshots = self
            .inner
            .screenshots
            .as_ref()
            .ok_or_else(|| "colour-picker: screen capture is not available".to_owned())?;
        self.close();
        self.inner.mode.replace(mode);
        self.inner.open.set(true);
        let weak = Rc::downgrade(&self.inner);
        screenshots.capture_pixels(move |result| {
            let Some(inner) = weak.upgrade() else { return };
            let this = Self { inner };
            if !this.inner.open.get() {
                return;
            }
            match result {
                Ok(frames) if !frames.is_empty() => this.present(frames),
                Ok(_) => {
                    glib::g_warning!("neodesk-shell", "colour-picker: no outputs captured");
                    this.close();
                }
                Err(err) => {
                    glib::g_warning!("neodesk-shell", "colour-picker capture failed: {err}");
                    this.close();
                }
            }
        });
        Ok(())
    }

    fn present(&self, frames: Vec<(Screen, Pixels)>) {
        let Some(display) = gtk::gdk::Display::default() else {
            self.close();
            return;
        };
        let monitors = display.monitors();
        let mut built = Vec::with_capacity(frames.len());

        for (screen, pixels) in frames {
            let window = gtk::Window::builder().title(TITLE).decorated(false).build();
            window.add_css_class("neodesk-surface");
            layer::init(&window, NAMESPACE, Layer::Overlay, KeyboardMode::Exclusive);
            layer::anchor(&window, &[Edge::Top, Edge::Bottom, Edge::Left, Edge::Right], &[]);
            gtk4_layer_shell::LayerShell::set_exclusive_zone(&window, -1);
            if let Some(monitor) = find_monitor(&monitors, &screen.name) {
                gtk4_layer_shell::LayerShell::set_monitor(&window, Some(&monitor));
            }
            window.update_property(&[gtk::accessible::Property::Label(TITLE)]);
            window.set_cursor_from_name(Some("crosshair"));

            #[allow(clippy::cast_possible_truncation)]
            let area = gtk::DrawingArea::builder()
                .content_width(screen.width.round() as i32)
                .content_height(screen.height.round() as i32)
                .hexpand(true)
                .vexpand(true)
                .build();
            area.update_property(&[gtk::accessible::Property::Label("Screen color canvas")]);
            window.set_child(Some(&area));

            let surf = Rc::new(SurfaceState { screen, pixels, window, area, cursor: Cell::new(None) });
            self.wire_surface(&surf);
            surf.window.present();
            built.push(surf);
        }

        if let Some(first) = built.first() {
            self.inner.active_surface.replace(Some(Rc::clone(first)));
        }
        self.inner.surfaces.replace(built);
    }

    fn wire_surface(&self, surf: &Rc<SurfaceState>) {
        let weak_inner = Rc::downgrade(&self.inner);
        let weak_surf = Rc::downgrade(surf);
        surf.area.set_draw_func(move |_, cr, width, height| {
            let (Some(inner), Some(surf)) = (weak_inner.upgrade(), weak_surf.upgrade()) else { return };
            draw_surface(cr, width, height, &surf, &inner);
        });

        let motion = gtk::EventControllerMotion::new();
        let weak_inner = Rc::downgrade(&self.inner);
        let weak_surf = Rc::downgrade(surf);
        let pointed = move |x: f64, y: f64| {
            if let (Some(inner), Some(surf)) = (weak_inner.upgrade(), weak_surf.upgrade()) {
                surf.cursor.set(Some((x, y)));
                inner.active_surface.replace(Some(Rc::clone(&surf)));
                surf.area.queue_draw();
            }
        };
        let entered = pointed.clone();
        motion.connect_enter(move |_, x, y| entered(x, y));
        motion.connect_motion(move |_, x, y| pointed(x, y));
        let weak_surf = Rc::downgrade(surf);
        motion.connect_leave(move |_| {
            if let Some(surf) = weak_surf.upgrade() {
                surf.cursor.set(None);
                surf.area.queue_draw();
            }
        });
        surf.area.add_controller(motion);

        let click = gtk::GestureClick::new();
        click.set_button(0);
        let weak_inner = Rc::downgrade(&self.inner);
        let weak_surf = Rc::downgrade(surf);
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(inner), Some(surf)) = (weak_inner.upgrade(), weak_surf.upgrade()) else { return };
            let this = Self { inner };
            if gesture.current_button() == 3 {
                this.cancel();
                return;
            }
            if gesture.current_button() != 1 {
                return;
            }
            if matches!(*this.inner.mode.borrow(), PickerMode::Desktop)
                && let Some(swatch) = hit_recent_swatch(x, y, &surf.screen, this.inner.history.borrow().items())
            {
                this.commit_colour(swatch);
                return;
            }
            surf.cursor.set(Some((x, y)));
            this.inner.active_surface.replace(Some(surf));
            let _ = this.pick_current();
        });
        surf.area.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak_inner = Rc::downgrade(&self.inner);
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(inner) = weak_inner.upgrade() else { return glib::Propagation::Proceed };
            let this = Self { inner };
            let step = if mods.contains(gtk::gdk::ModifierType::SHIFT_MASK) { 10.0 } else { 1.0 };
            match key {
                gtk::gdk::Key::Escape => {
                    this.cancel();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter => {
                    let _ = this.pick_current();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Tab | gtk::gdk::Key::space => {
                    this.inner.format.set(this.inner.format.get().next());
                    this.redraw_pointed();
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Left => {
                    this.nudge(-step, 0.0);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Right => {
                    this.nudge(step, 0.0);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Up => {
                    this.nudge(0.0, -step);
                    glib::Propagation::Stop
                }
                gtk::gdk::Key::Down => {
                    this.nudge(0.0, step);
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        surf.window.add_controller(keys);

        let weak_inner = Rc::downgrade(&self.inner);
        surf.window.connect_close_request(move |_| {
            if let Some(inner) = weak_inner.upgrade() {
                Self { inner }.cancel();
            }
            glib::Propagation::Stop
        });
        close_on_switching(&surf.window);
    }

    fn pick_current(&self) -> Option<String> {
        let surf = self.inner.active_surface.borrow().clone()?;
        let (x, y) = surf.crosshair();
        let colour = sample_pixel(&surf.pixels, x, y, &surf.screen)?;
        Some(self.commit_colour(colour))
    }

    /// Move the crosshair with the keyboard, on the screen where it is.
    fn nudge(&self, dx: f64, dy: f64) {
        let Some(surf) = self.inner.active_surface.borrow().clone() else { return };
        let (x, y) = surf.crosshair();
        let nx = (x + dx).clamp(0.0, (surf.screen.width - 1.0).max(0.0));
        let ny = (y + dy).clamp(0.0, (surf.screen.height - 1.0).max(0.0));
        surf.cursor.set(Some((nx, ny)));
        surf.area.queue_draw();
    }

    fn redraw_pointed(&self) {
        if let Some(surf) = self.inner.active_surface.borrow().as_ref() {
            surf.area.queue_draw();
        }
    }

    fn commit_colour(&self, colour: Rgb) -> String {
        let formatted = colour.format(self.inner.format.get());
        if matches!(*self.inner.mode.borrow(), PickerMode::Portal { .. }) {
            // Portal PickColor: return the colour to the requesting app without modifying clipboard or history.
            self.finish_portal_if_active(PortalOutcome::Picked(colour));
            self.close_windows();
            return formatted;
        }
        if let Some(display) = gtk::gdk::Display::default() {
            display.clipboard().set_text(&formatted);
        }
        self.inner.history.borrow_mut().record(colour);
        self.inner.last_picked.replace(Some(formatted.clone()));
        self.close();
        formatted
    }
}

/// Ensure a portal notification socket path lives directly inside `$XDG_RUNTIME_DIR` (or temp dir fallback)
/// with the expected `neodesk-pick-` prefix so callers cannot redirect writes to arbitrary paths.
fn validate_notify_socket(path: &Path, runtime_dir: Option<&Path>) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    if !file_name.starts_with(PORTAL_NOTIFY_PREFIX) || file_name.contains('/') || file_name.contains("..") {
        return None;
    }
    let expected_dir = runtime_dir.map_or_else(std::env::temp_dir, Path::to_path_buf);
    let expected_canon = std::fs::canonicalize(&expected_dir).unwrap_or(expected_dir);
    let parent_canon = std::fs::canonicalize(path.parent()?).ok()?;
    if parent_canon != expected_canon {
        return None;
    }
    Some(parent_canon.join(file_name))
}

fn notify_portal_socket(path: PathBuf, outcome: PortalOutcome) {
    let payload = outcome.to_json().to_string();
    std::thread::spawn(move || {
        if let Ok(mut stream) = UnixStream::connect(&path) {
            let _ = stream.set_write_timeout(Some(NOTIFY_TIMEOUT));
            let _ = stream.write_all(payload.as_bytes());
        }
    });
}

fn find_monitor(monitors: &gio::ListModel, connector: &str) -> Option<gtk::gdk::Monitor> {
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .find(|m| m.connector().as_deref() == Some(connector))
}

fn draw_surface(cr: &cairo::Context, width: i32, height: i32, surf: &SurfaceState, inner: &Inner) {
    let w = f64::from(width.max(1));
    let h = f64::from(height.max(1));
    // Paint frozen screen background via Cairo ImageSurface from pixels.
    let _ = draw_frozen_frame(cr, w, h, surf);
    if let Some((cx, cy)) = surf.cursor.get()
        && let Some(sampled) = sample_pixel(&surf.pixels, cx, cy, &surf.screen)
    {
        draw_loupe(cr, w, h, cx, cy, surf, sampled, inner.format.get());
    }
    if matches!(*inner.mode.borrow(), PickerMode::Desktop) {
        draw_recent_bar(cr, w, h, inner.history.borrow().items());
    }
}

fn draw_frozen_frame(cr: &cairo::Context, w: f64, h: f64, surf: &SurfaceState) -> Result<(), cairo::Error> {
    let Ok(pw) = i32::try_from(surf.pixels.width) else { return Ok(()) };
    let Ok(ph) = i32::try_from(surf.pixels.height) else { return Ok(()) };
    let stride = cairo::Format::ARgb32.stride_for_width(surf.pixels.width)?;
    let surface =
        cairo::ImageSurface::create_for_data(surf.pixels.data.clone(), cairo::Format::ARgb32, pw, ph, stride)?;
    cr.save()?;
    cr.scale(w / f64::from(pw.max(1)), h / f64::from(ph.max(1)));
    cr.set_source_surface(&surface, 0.0, 0.0)?;
    cr.paint()?;
    cr.restore()
}

#[allow(clippy::too_many_arguments, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn draw_loupe(
    cr: &cairo::Context,
    width: f64,
    height: f64,
    cx: f64,
    cy: f64,
    surf: &SurfaceState,
    sampled: Rgb,
    format: ColourFormat,
) {
    let pill_h = 34.0;
    let mut lx = cx + LOUPE_OFFSET + LOUPE_RADIUS;
    let mut ly = cy + LOUPE_OFFSET + LOUPE_RADIUS;
    if lx + LOUPE_RADIUS + 12.0 > width {
        lx = cx - LOUPE_OFFSET - LOUPE_RADIUS;
    }
    if ly + LOUPE_RADIUS + pill_h + 18.0 > height {
        ly = cy - LOUPE_OFFSET - LOUPE_RADIUS - pill_h;
    }

    // Clip to circular lens and paint zoomed 11x11 neighbourhood.
    let _ = cr.save();
    cr.arc(lx, ly, LOUPE_RADIUS, 0.0, std::f64::consts::TAU);
    cr.clip();

    let scale_x = f64::from(surf.pixels.width) / surf.screen.width.max(1.0);
    let scale_y = f64::from(surf.pixels.height) / surf.screen.height.max(1.0);
    let base_col = (cx * scale_x).floor() as i64;
    let base_row = (cy * scale_y).floor() as i64;
    let half = LOUPE_CELLS / 2;
    let max_x = i64::from(surf.pixels.width.saturating_sub(1));
    let max_y = i64::from(surf.pixels.height.saturating_sub(1));

    for dy in -half..=half {
        for dx in -half..=half {
            let px = (base_col + i64::from(dx)).clamp(0, max_x) as u32;
            let py = (base_row + i64::from(dy)).clamp(0, max_y) as u32;
            let (red, green, blue) = Rgb::from_bgra(surf.pixels.at(px, py)).normalized();
            cr.set_source_rgb(red, green, blue);
            let cell_x = lx + (f64::from(dx) - 0.5) * LOUPE_CELL_PX;
            let cell_y = ly + (f64::from(dy) - 0.5) * LOUPE_CELL_PX;
            cr.rectangle(cell_x, cell_y, LOUPE_CELL_PX, LOUPE_CELL_PX);
            let _ = cr.fill();
        }
    }

    // Subtle pixel grid + crisp center target square.
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.18);
    cr.set_line_width(0.75);
    for idx in -half..=half {
        let offset = (f64::from(idx) - 0.5) * LOUPE_CELL_PX;
        cr.move_to(lx + offset, ly - LOUPE_RADIUS);
        cr.line_to(lx + offset, ly + LOUPE_RADIUS);
        cr.move_to(lx - LOUPE_RADIUS, ly + offset);
        cr.line_to(lx + LOUPE_RADIUS, ly + offset);
    }
    let _ = cr.stroke();

    cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    cr.set_line_width(2.0);
    cr.rectangle(lx - LOUPE_CELL_PX * 0.5, ly - LOUPE_CELL_PX * 0.5, LOUPE_CELL_PX, LOUPE_CELL_PX);
    let _ = cr.stroke();
    let _ = cr.restore();

    // Outer glass ring coloured with the active sampled pixel.
    let (sr, sg, sb) = sampled.normalized();
    cr.set_source_rgb(sr, sg, sb);
    cr.set_line_width(4.0);
    cr.arc(lx, ly, LOUPE_RADIUS + 2.0, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
    cr.set_line_width(1.5);
    cr.arc(lx, ly, LOUPE_RADIUS + 4.5, 0.0, std::f64::consts::TAU);
    let _ = cr.stroke();

    // Floating value pill below the loupe.
    let text = format!("{} · {}", sampled.format(format), format.label());
    let pill_w = 178.0;
    let pill_x = (lx - pill_w * 0.5).clamp(12.0, (width - pill_w - 12.0).max(12.0));
    let pill_y = ly + LOUPE_RADIUS + 10.0;
    rounded_rect(cr, pill_x, pill_y, pill_w, pill_h, 12.0);
    cr.set_source_rgba(0.08, 0.08, 0.11, 0.88);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Swatch dot inside pill.
    cr.set_source_rgb(sr, sg, sb);
    cr.arc(pill_x + 16.0, pill_y + pill_h * 0.5, 7.0, 0.0, std::f64::consts::TAU);
    let _ = cr.fill();

    cr.set_source_rgba(0.96, 0.96, 0.98, 1.0);
    cr.select_font_face("monospace", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(12.0);
    cr.move_to(pill_x + 30.0, pill_y + 21.0);
    let _ = cr.show_text(&text);
}

fn recent_bar_origin(w: f64, h: f64, count: usize) -> (f64, f64, f64, f64) {
    let n = f64::from(u32::try_from(count).unwrap_or(0));
    let pad = 12.0;
    let bar_w = n * SWATCH_SIZE + (n - 1.0).max(0.0) * SWATCH_GAP + pad * 2.0;
    let bar_h = SWATCH_SIZE + pad * 2.0;
    ((w - bar_w) * 0.5, h - bar_h - 24.0, bar_w, bar_h)
}

fn draw_recent_bar(cr: &cairo::Context, width: f64, height: f64, swatches: &[String]) {
    if swatches.is_empty() {
        return;
    }
    let (bx, by, bw, bh) = recent_bar_origin(width, height, swatches.len());
    rounded_rect(cr, bx, by, bw, bh, 14.0);
    cr.set_source_rgba(0.08, 0.08, 0.11, 0.86);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.2);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    for (idx, hex) in swatches.iter().enumerate() {
        let Some(rgb) = Rgb::from_hex(hex) else { continue };
        let (red, green, blue) = rgb.normalized();
        let sx = bx + 12.0 + f64::from(u32::try_from(idx).unwrap_or(0)) * (SWATCH_SIZE + SWATCH_GAP);
        let sy = by + 12.0;
        rounded_rect(cr, sx, sy, SWATCH_SIZE, SWATCH_SIZE, 6.0);
        cr.set_source_rgb(red, green, blue);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.45);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }
}

fn hit_recent_swatch(x: f64, y: f64, screen: &Screen, swatches: &[String]) -> Option<Rgb> {
    if swatches.is_empty() {
        return None;
    }
    let (bx, by, _, _) = recent_bar_origin(screen.width, screen.height, swatches.len());
    let sy = by + 12.0;
    if y < sy || y > sy + SWATCH_SIZE {
        return None;
    }
    for (idx, hex) in swatches.iter().enumerate() {
        let sx = bx + 12.0 + f64::from(u32::try_from(idx).unwrap_or(0)) * (SWATCH_SIZE + SWATCH_GAP);
        if x >= sx && x <= sx + SWATCH_SIZE {
            return Rgb::from_hex(hex);
        }
    }
    None
}

fn rounded_rect(cr: &cairo::Context, left: f64, top: f64, width: f64, height: f64, radius: f64) {
    let rad = radius.min(width * 0.5).min(height * 0.5);
    cr.new_sub_path();
    cr.arc(left + width - rad, top + rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(left + width - rad, top + height - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(left + rad, top + height - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(left + rad, top + rad, rad, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_socket_validation_accepts_only_runtime_dir_pick_sockets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ok = dir.path().join("neodesk-pick-123-1.sock");
        assert!(validate_notify_socket(&ok, Some(dir.path())).is_some());

        let wrong_prefix = dir.path().join("other.sock");
        assert!(validate_notify_socket(&wrong_prefix, Some(dir.path())).is_none());

        let outside = PathBuf::from("/etc/neodesk-pick-1.sock");
        assert!(validate_notify_socket(&outside, Some(dir.path())).is_none());

        let traversal = dir.path().join("../neodesk-pick-1.sock");
        assert!(validate_notify_socket(&traversal, Some(dir.path())).is_none());
    }

    #[test]
    fn portal_outcome_serializes_expected_fields() {
        assert_eq!(
            PortalOutcome::Picked(Rgb { r: 10, g: 20, b: 30 }).to_json(),
            serde_json::json!({"status": "picked", "r": 10, "g": 20, "b": 30})
        );
        assert_eq!(PortalOutcome::Cancelled.to_json(), serde_json::json!({"status": "cancelled"}));
        assert_eq!(PortalOutcome::Closed.to_json(), serde_json::json!({"status": "closed"}));
        assert_eq!(PortalOutcome::Pending.to_json(), serde_json::json!({"status": "pending"}));
    }
}
