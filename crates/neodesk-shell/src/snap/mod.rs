// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Visual frosted-glass **Window Snap Zones** overlay (`neodesk snap`, `Super+Alt+S`).
//!
//! Displays a sleek Windows 11-inspired Snap Layout picker over the active monitor with a live screen-space
//! frosted-glass preview rectangle that highlights the exact destination region as you hover or navigate with
//! keys `1`–`8` / arrows. Clicking a zone or pressing `Enter` floats, resizes, and positions the active Hyprland
//! window cleanly with `[theme] gaps` preserved.

pub mod keys;
pub mod layout;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use neodesk_services::compositor::Outputs;
use serde_json::{Map, Value, json};

use self::layout::{Rect, WorkArea, Zone, zone_rect};
use crate::ui::{a11y, overlay::Overlay, style};

const BAR_HEIGHT_PX: i64 = 36;
const FALLBACK_WIDTH: i64 = 1280;
const FALLBACK_HEIGHT: i64 = 800;
const DEFAULT_GAP: i64 = 12;

const CSS: &str = "
.snap-card { padding: 20px 24px 18px 24px; border-radius: 22px; min-width: 540px; }
.snap-title { font-weight: bold; font-size: 13pt; }
.snap-subtitle { font-size: 9.5pt; opacity: 0.72; }
.snap-group-label { font-weight: bold; font-size: 8.5pt; letter-spacing: 0.8px; opacity: 0.68; margin-top: 4px; }
button.snap-tile {
    padding: 10px 12px;
    border-radius: 14px;
    background: rgba(255, 255, 255, 0.06);
    border: 1px solid rgba(255, 255, 255, 0.14);
    min-width: 112px;
    min-height: 76px;
}
button.snap-tile:hover, button.snap-tile.snap-active {
    background: rgba(255, 255, 255, 0.16);
    border-color: rgba(255, 255, 255, 0.42);
}
.snap-tile-label { font-weight: 600; font-size: 9.5pt; }
.snap-tile-key { font-size: 8.5pt; opacity: 0.65; }
.snap-hint { font-size: 9pt; opacity: 0.68; margin-top: 6px; }
";

struct Inner {
    surface: Overlay,
    outputs: Option<Outputs>,
    preview: gtk::DrawingArea,
    tiles: RefCell<Vec<(Zone, gtk::Button)>>,
    hovered: Cell<Option<Zone>>,
    work_area: Cell<WorkArea>,
    monitor_origin: Cell<(i64, i64)>,
    gap: Cell<i64>,
    target_window: RefCell<Option<(String, bool)>>,
    _provider: gtk::CssProvider,
}

/// Resident visual Window Snap Zones overlay.
#[derive(Clone)]
pub struct SnapZones {
    inner: Rc<Inner>,
}

impl SnapZones {
    /// Build the hidden snap-zones overlay.
    #[must_use]
    pub fn new(outputs: Option<Outputs>) -> Self {
        let provider = style::add_provider(CSS, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1);
        let surface = Overlay::new("neodesk-snap", "Window Snap Zones", true);
        surface.fill();

        let preview = gtk::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .can_target(false)
            .accessible_role(gtk::AccessibleRole::None)
            .build();

        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        card.add_css_class("neodesk-glass");
        card.add_css_class("snap-card");

        let header = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let title = gtk::Label::builder().label("Snap Window").xalign(0.0).build();
        title.add_css_class("snap-title");
        let subtitle = gtk::Label::builder()
            .label("Hover or press 1–8 to preview and place the active window")
            .xalign(0.0)
            .build();
        subtitle.add_css_class("snap-subtitle");
        header.append(&title);
        header.append(&subtitle);
        card.append(&header);

        let grid = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let halves_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
        let quarters_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();
        let focus_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(10).homogeneous(true).build();

        let layers = gtk::Overlay::builder().child(&preview).hexpand(true).vexpand(true).build();
        layers.add_overlay(&card);
        surface.set_child(&layers);

        let inner = Rc::new(Inner {
            surface,
            outputs,
            preview,
            tiles: RefCell::new(Vec::new()),
            hovered: Cell::new(Some(Zone::Left)),
            work_area: Cell::new(WorkArea {
                x: 0,
                y: BAR_HEIGHT_PX,
                width: FALLBACK_WIDTH,
                height: FALLBACK_HEIGHT - BAR_HEIGHT_PX,
            }),
            monitor_origin: Cell::new((0, 0)),
            gap: Cell::new(DEFAULT_GAP),
            target_window: RefCell::new(None),
            _provider: provider,
        });

        let snap = Self { inner };
        snap.populate_tiles(&grid, &halves_row, &quarters_row, &focus_row);
        card.append(&grid);

        let hint = gtk::Label::builder()
            .label("1–8 snap immediately  ·  ← → choose  ·  Enter apply  ·  Esc cancel")
            .xalign(0.5)
            .build();
        hint.add_css_class("snap-hint");
        card.append(&hint);

        snap.wire_preview_draw();
        snap.wire_keys();
        snap.wire_outside_click(&card);
        snap
    }

    fn weak(&self) -> Weak<Inner> {
        Rc::downgrade(&self.inner)
    }

    fn with(weak: &Weak<Inner>, run: impl FnOnce(&Self)) {
        if let Some(inner) = weak.upgrade() {
            run(&Self { inner });
        }
    }

    fn populate_tiles(&self, grid: &gtk::Box, halves_row: &gtk::Box, quarters_row: &gtk::Box, focus_row: &gtk::Box) {
        let groups: [(&str, &gtk::Box, &[Zone]); 3] = [
            ("SPLIT HALVES", halves_row, &[Zone::Left, Zone::Right]),
            ("QUARTERS", quarters_row, &[Zone::TopLeft, Zone::TopRight, Zone::BottomLeft, Zone::BottomRight]),
            ("FOCUS & FULL", focus_row, &[Zone::Center, Zone::Maximize]),
        ];
        for (heading, row_box, zones) in groups {
            let lbl = gtk::Label::builder().label(heading).xalign(0.0).build();
            lbl.add_css_class("snap-group-label");
            grid.append(&lbl);
            for &zone in zones {
                let tile = self.build_tile(zone);
                row_box.append(&tile);
                self.inner.tiles.borrow_mut().push((zone, tile));
            }
            grid.append(row_box);
        }
    }

    fn build_tile(&self, zone: Zone) -> gtk::Button {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let mini = gtk::DrawingArea::builder().content_width(64).content_height(36).build();
        mini.set_draw_func(move |_, cr, w, h| draw_mini_zone(cr, f64::from(w), f64::from(h), zone));
        content.append(&mini);

        let text_row =
            gtk::Box::builder().orientation(gtk::Orientation::Horizontal).spacing(6).halign(gtk::Align::Center).build();
        let lbl = gtk::Label::new(Some(zone.label()));
        lbl.add_css_class("snap-tile-label");
        let key = gtk::Label::new(Some(zone.key_digit()));
        key.add_css_class("snap-tile-key");
        text_row.append(&lbl);
        text_row.append(&key);
        content.append(&text_row);

        let btn = gtk::Button::builder().child(&content).build();
        btn.add_css_class("snap-tile");
        a11y::name(&btn, &format!("Snap {}, key {}", zone.label(), zone.key_digit()), None);

        let weak = self.weak();
        btn.connect_clicked(move |_| Self::with(&weak, |s| s.apply_zone_and_close(zone)));

        let motion = gtk::EventControllerMotion::new();
        let weak = self.weak();
        motion.connect_enter(move |_, _, _| Self::with(&weak, |s| s.set_hovered(Some(zone))));
        btn.add_controller(motion);

        btn
    }

    fn wire_preview_draw(&self) {
        let weak = self.weak();
        self.inner.preview.set_draw_func(move |_, cr, w, h| {
            let Some(inner) = weak.upgrade() else { return };
            let Some(zone) = inner.hovered.get() else { return };
            let area = inner.work_area.get();
            let (ox, oy) = inner.monitor_origin.get();
            let rect = zone_rect(area, zone, inner.gap.get());
            draw_screen_preview(cr, f64::from(w), f64::from(h), rect, ox, oy);
        });
    }

    fn wire_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.weak();
        keys.connect_key_pressed(move |_, keyval, _, _| {
            let mut handled = false;
            Self::with(&weak, |s| handled = s.on_key(keyval));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.inner.surface.window().add_controller(keys);
    }

    fn wire_outside_click(&self, card: &gtk::Box) {
        let card = card.clone();
        let win = self.inner.surface.window().clone();
        self.inner.surface.set_outside(move |x, y| {
            #[expect(clippy::cast_possible_truncation, reason = "pointer position in logical pixels")]
            let pt = gtk::graphene::Point::new(x as f32, y as f32);
            !card.compute_bounds(&win).is_some_and(|b| b.contains_point(&pt))
        });
    }

    fn on_key(&self, key: gtk::gdk::Key) -> bool {
        use gtk::gdk::Key;
        let digit_zone = match key {
            Key::_1 | Key::KP_1 => Some(Zone::Left),
            Key::_2 | Key::KP_2 => Some(Zone::Right),
            Key::_3 | Key::KP_3 => Some(Zone::TopLeft),
            Key::_4 | Key::KP_4 => Some(Zone::TopRight),
            Key::_5 | Key::KP_5 => Some(Zone::BottomLeft),
            Key::_6 | Key::KP_6 => Some(Zone::BottomRight),
            Key::_7 | Key::KP_7 => Some(Zone::Center),
            Key::_8 | Key::KP_8 => Some(Zone::Maximize),
            _ => None,
        };
        if let Some(zone) = digit_zone {
            self.apply_zone_and_close(zone);
            return true;
        }
        match key {
            Key::Escape => {
                self.inner.surface.close();
                true
            }
            Key::Return | Key::KP_Enter => {
                if let Some(zone) = self.inner.hovered.get() {
                    self.apply_zone_and_close(zone);
                }
                true
            }
            Key::Left | Key::Up => {
                self.step_hovered(-1);
                true
            }
            Key::Right | Key::Down | Key::Tab => {
                self.step_hovered(1);
                true
            }
            _ => false,
        }
    }

    fn step_hovered(&self, delta: isize) {
        let len = Zone::ALL.len();
        let idx = self.inner.hovered.get().and_then(|cur| Zone::ALL.iter().position(|z| *z == cur)).unwrap_or(0);
        let next = if delta < 0 { (idx + len - 1) % len } else { (idx + 1) % len };
        self.set_hovered(Some(Zone::ALL[next]));
        self.focus_hovered();
    }

    fn set_hovered(&self, zone: Option<Zone>) {
        self.inner.hovered.set(zone);
        for (z, btn) in self.inner.tiles.borrow().iter() {
            if Some(*z) == zone {
                btn.add_css_class("snap-active");
            } else {
                btn.remove_css_class("snap-active");
            }
        }
        self.inner.preview.queue_draw();
    }

    fn focus_hovered(&self) {
        let hovered = self.inner.hovered.get();
        if let Some((_, btn)) = self.inner.tiles.borrow().iter().find(|(z, _)| Some(*z) == hovered) {
            btn.grab_focus();
        }
    }

    /// Update the outer/inner snap gap (mirrors `[theme] gaps`).
    pub fn set_gap(&self, gap: i64) {
        self.inner.gap.set(gap.clamp(0, 64));
    }

    /// Enable or disable the subtle open micro-animation (`animations = "full"`).
    pub fn set_animated(&self, animated: bool) {
        self.inner.surface.set_animated(animated);
    }

    /// Open or close the visual snap-zones overlay (moving onto the active monitor/workspace if open elsewhere).
    #[must_use]
    pub fn toggle(&self) -> bool {
        if self.inner.surface.is_open() && !self.inner.surface.is_open_on_other_target() {
            self.inner.surface.close();
            false
        } else {
            self.open();
            true
        }
    }

    /// Open the overlay, snapshotting the currently focused window and monitor work area first.
    pub fn open(&self) {
        self.refresh_monitor();
        let target = active_window_state();
        self.inner.target_window.replace(target);
        self.set_hovered(Some(Zone::Left));
        self.inner.surface.open();
        self.focus_hovered();
    }

    /// Close the overlay.
    pub fn close(&self) {
        self.inner.surface.close();
    }

    fn refresh_monitor(&self) {
        let (x, y, w, h) = self.inner.outputs.as_ref().and_then(Outputs::focused).map_or(
            (0, 0, FALLBACK_WIDTH, FALLBACK_HEIGHT),
            |m| {
                let (lw, lh) = m.logical_size();
                (m.x, m.y, lw, lh)
            },
        );
        self.inner.monitor_origin.set((x, y));
        self.inner.work_area.set(WorkArea { x, y: y + BAR_HEIGHT_PX, width: w, height: (h - BAR_HEIGHT_PX).max(200) });
    }

    fn apply_zone_and_close(&self, zone: Zone) {
        self.inner.surface.close();
        let target = self.inner.target_window.borrow_mut().take().or_else(active_window_state);
        let Some((address, floating)) = target else { return };
        let rect = zone_rect(self.inner.work_area.get(), zone, self.inner.gap.get());
        if let Err(err) = snap_window_to_rect(&address, floating, rect) {
            glib::g_warning!("neodesk-shell", "could not snap window to {}: {err}", zone.name());
        }
    }

    /// IPC handler for `neodesk snap [toggle|open|close|<zone>]`.
    ///
    /// # Errors
    /// Unknown snap action.
    pub fn request(&self, args: &Map<String, Value>) -> Result<Value, String> {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("toggle");
        match action {
            "toggle" => Ok(json!({ "open": self.toggle() })),
            "open" => {
                self.open();
                Ok(json!({ "open": true }))
            }
            "close" => {
                self.close();
                Ok(json!({ "open": false }))
            }
            other => {
                let Some(zone) = Zone::from_name(other) else {
                    return Err(format!("unknown snap action {other:?}"));
                };
                self.refresh_monitor();
                let target = active_window_state();
                self.inner.target_window.replace(target);
                self.apply_zone_and_close(zone);
                Ok(json!({ "snapped": zone.name() }))
            }
        }
    }
}

fn active_window_state() -> Option<(String, bool)> {
    if let Some(comp) = NeoDeskComp::from_env() {
        return comp.active_window().ok().flatten().map(|w| (w.address, w.floating));
    }
    Hyprland::default().active_window_state().ok().flatten()
}

fn snap_window_to_rect(
    address: &str,
    floating: bool,
    rect: Rect,
) -> Result<(), neodesk_core::compositor::CompositorError> {
    if let Some(comp) = NeoDeskComp::from_env() {
        let x = i32::try_from(rect.x).unwrap_or(0);
        let y = i32::try_from(rect.y).unwrap_or(0);
        let w = i32::try_from(rect.width).unwrap_or(640);
        let h = i32::try_from(rect.height).unwrap_or(480);
        return comp.snap_window(address, floating, x, y, w, h);
    }
    Hyprland::default().snap_window(address, floating, rect.x, rect.y, rect.width, rect.height)
}

fn rounded_rect(cr: &gtk::cairo::Context, left: f64, top: f64, width: f64, height: f64, radius: f64) {
    let rad = radius.min(width / 2.0).min(height / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(left + width - rad, top + rad, rad, -pi / 2.0, 0.0);
    cr.arc(left + width - rad, top + height - rad, rad, 0.0, pi / 2.0);
    cr.arc(left + rad, top + height - rad, rad, pi / 2.0, pi);
    cr.arc(left + rad, top + rad, rad, pi, 1.5 * pi);
    cr.close_path();
}

#[expect(clippy::cast_precision_loss, reason = "logical pixel coordinates fit comfortably in f64")]
fn draw_screen_preview(cr: &gtk::cairo::Context, surface_w: f64, surface_h: f64, rect: Rect, ox: i64, oy: i64) {
    let x = ((rect.x - ox) as f64).clamp(0.0, surface_w);
    let y = ((rect.y - oy) as f64).clamp(0.0, surface_h);
    let w = (rect.width as f64).min((surface_w - x).max(0.0));
    let h = (rect.height as f64).min((surface_h - y).max(0.0));
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let (red, green, blue) = crate::task_manager::charts::theme_accent();
    rounded_rect(cr, x, y, w, h, 16.0);
    cr.set_source_rgba(red, green, blue, 0.16);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(red, green, blue, 0.68);
    cr.set_line_width(2.0);
    let _ = cr.stroke();
}

fn draw_mini_zone(cr: &gtk::cairo::Context, w: f64, h: f64, zone: Zone) {
    // Outer miniature screen frame
    rounded_rect(cr, 1.0, 1.0, w - 2.0, h - 2.0, 6.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    // Highlighted target zone inside the miniature screen
    let pad = 4.0;
    let iw = w - 2.0 * pad;
    let ih = h - 2.0 * pad;
    let hw = (iw - 3.0) / 2.0;
    let hh = (ih - 3.0) / 2.0;
    let (zx, zy, zw, zh) = match zone {
        Zone::Left => (pad, pad, hw, ih),
        Zone::Right => (pad + hw + 3.0, pad, hw, ih),
        Zone::TopLeft => (pad, pad, hw, hh),
        Zone::TopRight => (pad + hw + 3.0, pad, hw, hh),
        Zone::BottomLeft => (pad, pad + hh + 3.0, hw, hh),
        Zone::BottomRight => (pad + hw + 3.0, pad + hh + 3.0, hw, hh),
        Zone::Center => (pad + iw * 0.15, pad + ih * 0.1, iw * 0.7, ih * 0.8),
        Zone::Maximize => (pad, pad, iw, ih),
    };
    let (red, green, blue) = crate::task_manager::charts::theme_accent();
    rounded_rect(cr, zx, zy, zw, zh, 3.5);
    cr.set_source_rgba(red, green, blue, 0.82);
    let _ = cr.fill();
}
