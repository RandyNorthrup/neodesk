// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Interactive macOS/Windows-style drag-to-place display arrangement canvas
//! (`Display > Arrangement`; `neodesk.settings.arrangement_view`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::arrangement::{self, Fit, fit_in};
use super::controls::Screen;

const CANVAS_HEIGHT_PX: i32 = 236;
const COMPACT_CANVAS_WIDTH_PX: i32 = 240;
const COMPACT_CANVAS_HEIGHT_PX: i32 = 120;
const CLICK_THRESHOLD_PX: f64 = 6.0;
const CORNER_R: f64 = 10.0;

/// Told the name and new top-left corner of a screen that was dropped somewhere new.
pub type Moved = Rc<dyn Fn(String, i64, i64)>;
/// Told the name of a screen that was clicked to select it.
pub type Selected = Rc<dyn Fn(String)>;

#[derive(Default)]
struct State {
    screens: Vec<Screen>,
    /// Last allocated canvas size so hit-testing & drag math match the live draw size exactly.
    canvas_w: f64,
    canvas_h: f64,
    /// Currently hovered screen name.
    hovered: Option<String>,
    /// The screen picked up, as it was before dragging.
    picked: Option<Screen>,
    /// The screen being dragged, at its current live drag coordinates.
    dragging: Option<Screen>,
    /// Peak pointer distance from drag start (distinguishes click-to-select from drag-to-move).
    max_drag_px: f64,
}

/// Interactive visual display canvas: click any display to select it, or drag to reposition
/// with magnetic edge/center snapping and live snap preview guides.
#[derive(Clone)]
pub struct ArrangementView {
    area: gtk::DrawingArea,
    state: Rc<RefCell<State>>,
}

impl ArrangementView {
    /// Build the interactive display arrangement canvas.
    #[must_use]
    pub fn new(moved: Moved, selected: Selected) -> Self {
        let area = gtk::DrawingArea::builder()
            .content_width(480)
            .content_height(CANVAS_HEIGHT_PX)
            .hexpand(true)
            .focusable(true)
            .build();
        area.add_css_class("settings-arrangement-canvas");
        let view = Self { area, state: Rc::default() };

        let state = Rc::clone(&view.state);
        view.area.set_draw_func(move |widget, cr, w, h| {
            {
                let mut st = state.borrow_mut();
                st.canvas_w = f64::from(w.max(1));
                st.canvas_h = f64::from(h.max(1));
            }
            let accent = widget.color();
            draw(&state.borrow(), cr, f64::from(w), f64::from(h), accent);
        });

        let motion = gtk::EventControllerMotion::new();
        let (state, area_ref) = (Rc::clone(&view.state), view.area.clone());
        motion.connect_motion(move |_, px, py| {
            let hit = {
                let st = state.borrow();
                hit_test(&st, px, py).map(|s| s.name.clone())
            };
            let changed = {
                let mut st = state.borrow_mut();
                if st.hovered == hit {
                    false
                } else {
                    st.hovered.clone_from(&hit);
                    true
                }
            };
            if changed {
                let cursor_name = if state.borrow().dragging.is_some() {
                    Some("grabbing")
                } else if hit.is_some() {
                    Some("grab")
                } else {
                    None
                };
                area_ref.set_cursor_from_name(cursor_name);
                area_ref.queue_draw();
            }
        });
        let (state, area_ref) = (Rc::clone(&view.state), view.area.clone());
        motion.connect_leave(move |_| {
            let mut st = state.borrow_mut();
            if st.hovered.take().is_some() {
                area_ref.set_cursor_from_name(None);
                area_ref.queue_draw();
            }
        });
        view.area.add_controller(motion);

        let drag = gtk::GestureDrag::new();
        let (state, area_ref) = (Rc::clone(&view.state), view.area.clone());
        drag.connect_drag_begin(move |_, px, py| {
            pressed(&mut state.borrow_mut(), px, py);
            if state.borrow().picked.is_some() {
                area_ref.set_cursor_from_name(Some("grabbing"));
            }
            area_ref.queue_draw();
        });
        let (state, area_ref) = (Rc::clone(&view.state), view.area.clone());
        drag.connect_drag_update(move |_, dx, dy| {
            if dragged(&mut state.borrow_mut(), dx, dy) {
                area_ref.queue_draw();
            }
        });
        let (state, area_ref) = (Rc::clone(&view.state), view.area.clone());
        drag.connect_drag_end(move |_, _, _| {
            let outcome = dropped(&mut state.borrow_mut());
            area_ref.set_cursor_from_name(state.borrow().hovered.as_ref().map(|_| "grab"));
            match outcome {
                DropOutcome::Moved(name, x, y) => moved(name, x, y),
                DropOutcome::Selected(name) => selected(name),
                DropOutcome::None => {}
            }
            area_ref.queue_draw();
        });
        view.area.add_controller(drag);
        view
    }

    /// The drawing's widget.
    #[must_use]
    pub fn area(&self) -> &gtk::DrawingArea {
        &self.area
    }

    /// Show `screens` (read again).
    pub fn refresh(&self, screens: Vec<Screen>) {
        self.state.borrow_mut().screens = screens;
        self.area.queue_draw();
    }

    /// Shrink requested canvas size on compact portrait / 2× `HiDPI` sheets while keeping desktop sheets exact.
    pub fn set_compact(&self, compact: bool) {
        if compact {
            self.area.set_content_width(COMPACT_CANVAS_WIDTH_PX);
            self.area.set_content_height(COMPACT_CANVAS_HEIGHT_PX);
        } else {
            self.area.set_content_width(480);
            self.area.set_content_height(CANVAS_HEIGHT_PX);
        }
    }
}

enum DropOutcome {
    Moved(String, i64, i64),
    Selected(String),
    None,
}

fn current_fit(state: &State) -> Fit {
    let w = if state.canvas_w > 1.0 { state.canvas_w } else { 480.0 };
    let h = if state.canvas_h > 1.0 { state.canvas_h } else { f64::from(CANVAS_HEIGHT_PX) };
    fit_in(&state.screens, w, h)
}

#[allow(clippy::cast_precision_loss)]
fn hit_test(state: &State, px: f64, py: f64) -> Option<&Screen> {
    let view = current_fit(state);
    let mut matched = None;
    for screen in &state.screens {
        let (x, y) = view.to_view(screen.x as f64, screen.y as f64);
        let sw = screen.width as f64 * view.scale;
        let sh = screen.height as f64 * view.scale;
        if x <= px && px <= x + sw && y <= py && py <= y + sh {
            matched = Some(screen);
        }
    }
    matched
}

#[allow(clippy::many_single_char_names)]
fn rounded_rect(cr: &gtk::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -pi / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, pi / 2.0);
    cr.arc(x + r, y + h - r, r, pi / 2.0, pi);
    cr.arc(x + r, y + r, r, pi, 1.5 * pi);
    cr.close_path();
}

fn theme_accent_and_ink() -> ((f64, f64, f64), (f64, f64, f64)) {
    let theme = neodesk_services::theming::current().or_else(|| {
        neodesk_core::paths::resolve()
            .ok()
            .and_then(|dirs| neodesk_core::config::load(&dirs.config_file()).ok())
            .and_then(|cfg| neodesk_core::theme::model::builtin(&cfg.appearance.theme).ok())
    });
    match theme {
        Some(t) if t.key != "rose-gold" => (
            (
                f64::from(t.accent_text.r) / 255.0,
                f64::from(t.accent_text.g) / 255.0,
                f64::from(t.accent_text.b) / 255.0,
            ),
            (f64::from(t.bg.r) / 255.0, f64::from(t.bg.g) / 255.0, f64::from(t.bg.b) / 255.0),
        ),
        _ => ((0.93, 0.72, 0.68), (0.10, 0.06, 0.07)),
    }
}

#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
fn draw(state: &State, cr: &gtk::cairo::Context, width: f64, height: f64, fg: gtk::gdk::RGBA) {
    let ((ar, ag, ab), (ir, ig, ib)) = theme_accent_and_ink();
    // 1. Dark frosted canvas tray with subtle architectural dot-grid.
    rounded_rect(cr, 0.5, 0.5, width - 1.0, height - 1.0, 14.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10);
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
    let step = 18.0;
    let mut gx = step;
    while gx < width - 8.0 {
        let mut gy = step;
        while gy < height - 8.0 {
            cr.arc(gx, gy, 1.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            gy += step;
        }
        gx += step;
    }

    if state.screens.is_empty() {
        cr.select_font_face("Adwaita Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
        cr.set_font_size(12.0);
        cr.set_source_rgba(f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()), 0.55);
        let msg = "No active displays detected";
        if let Ok(ext) = cr.text_extents(msg) {
            cr.move_to((width - ext.width()) / 2.0, f64::midpoint(height, ext.height()));
            let _ = cr.show_text(msg);
        }
        return;
    }

    let view = fit_in(&state.screens, width, height);

    // 2. If actively dragging, draw dashed magnetic snap target & alignment guides first.
    if let Some(dragging) = &state.dragging
        && state.max_drag_px >= CLICK_THRESHOLD_PX
    {
        let others: Vec<Screen> = state.screens.iter().filter(|s| s.name != dragging.name).cloned().collect();
        if !others.is_empty() {
            let (sx, sy) = arrangement::snap(dragging, dragging.x, dragging.y, &others);
            let (vx, vy) = view.to_view(sx as f64, sy as f64);
            let vw = dragging.width as f64 * view.scale;
            let vh = dragging.height as f64 * view.scale;

            // Alignment guide lines where snapped edge matches another monitor's edge or center.
            cr.save().ok();
            cr.set_source_rgba(ar, ag, ab, 0.55);
            cr.set_line_width(1.0);
            cr.set_dash(&[4.0, 4.0], 0.0);
            for o in &others {
                let (ox, oy) = view.to_view(o.x as f64, o.y as f64);
                let ow = o.width as f64 * view.scale;
                let oh = o.height as f64 * view.scale;
                if sy == o.y {
                    cr.move_to(vx.min(ox) - 12.0, vy);
                    cr.line_to((vx + vw).max(ox + ow) + 12.0, vy);
                    let _ = cr.stroke();
                }
                if sy + dragging.height == o.y + o.height {
                    cr.move_to(vx.min(ox) - 12.0, vy + vh);
                    cr.line_to((vx + vw).max(ox + ow) + 12.0, vy + vh);
                    let _ = cr.stroke();
                }
                if sx == o.x {
                    cr.move_to(vx, vy.min(oy) - 12.0);
                    cr.line_to(vx, (vy + vh).max(oy + oh) + 12.0);
                    let _ = cr.stroke();
                }
                if sx + dragging.width == o.x + o.width {
                    cr.move_to(vx + vw, vy.min(oy) - 12.0);
                    cr.line_to(vx + vw, (vy + vh).max(oy + oh) + 12.0);
                    let _ = cr.stroke();
                }
            }
            // Snap ghost box
            rounded_rect(cr, vx, vy, vw, vh, CORNER_R);
            cr.set_source_rgba(ar, ag, ab, 0.14);
            let _ = cr.fill_preserve();
            cr.set_source_rgba(ar, ag, ab, 0.85);
            cr.set_line_width(1.6);
            cr.set_dash(&[6.0, 4.0], 0.0);
            let _ = cr.stroke();
            let _ = cr.restore();
        }
    }

    // 3. Draw non-dragged screens first, then the actively dragged screen on top.
    let dragging_name = state.dragging.as_ref().map(|d| d.name.as_str());
    for (idx, screen) in state.screens.iter().enumerate() {
        if dragging_name == Some(screen.name.as_str()) {
            continue;
        }
        draw_monitor(
            cr,
            &view,
            screen,
            idx + 1,
            state.hovered.as_deref() == Some(screen.name.as_str()),
            false,
            fg,
            (ar, ag, ab),
            (ir, ig, ib),
        );
    }
    if let Some(dragging) = &state.dragging {
        let idx = state.screens.iter().position(|s| s.name == dragging.name).unwrap_or(0) + 1;
        draw_monitor(
            cr,
            &view,
            dragging,
            idx,
            true,
            state.max_drag_px >= CLICK_THRESHOLD_PX,
            fg,
            (ar, ag, ab),
            (ir, ig, ib),
        );
    }

    // 4. Helper hint at bottom of canvas.
    cr.select_font_face("Adwaita Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(10.0);
    let hint = if state.dragging.is_some() && state.max_drag_px >= CLICK_THRESHOLD_PX {
        let d = state.dragging.as_ref();
        d.map_or_else(
            || "Release to snap display into position".to_owned(),
            |s| format!("{} · position ({}, {})", s.name, s.x, s.y),
        )
    } else if state.screens.len() > 1 {
        "Click a display to configure it · Drag to reposition like macOS / Windows".to_owned()
    } else {
        "Connect a second display to drag and arrange monitors side-by-side".to_owned()
    };
    cr.set_source_rgba(f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()), 0.50);
    if let Ok(ext) = cr.text_extents(&hint) {
        cr.move_to((width - ext.width()) / 2.0, height - 10.0);
        let _ = cr.show_text(&hint);
    }
}

#[allow(clippy::cast_precision_loss, clippy::too_many_lines, clippy::too_many_arguments)] // Cairo single-pass monitor tile drawing
fn draw_monitor(
    cr: &gtk::cairo::Context,
    view: &Fit,
    screen: &Screen,
    number: usize,
    hovered: bool,
    is_dragging: bool,
    fg: gtk::gdk::RGBA,
    accent: (f64, f64, f64),
    ink: (f64, f64, f64),
) {
    let (ar, ag, ab) = accent;
    let (ir, ig, ib) = ink;
    let (x, y) = view.to_view(screen.x as f64, screen.y as f64);
    let w = (screen.width as f64 * view.scale).max(48.0);
    let h = (screen.height as f64 * view.scale).max(34.0);

    // Subtle stand foot beneath the bezel.
    let neck_w = (w * 0.14).clamp(10.0, 22.0);
    let base_w = (w * 0.34).clamp(24.0, 56.0);
    cr.set_source_rgba(1.0, 1.0, 1.0, if screen.selected { 0.32 } else { 0.16 });
    cr.rectangle(x + (w - neck_w) / 2.0, y + h, neck_w, 5.0);
    let _ = cr.fill();
    rounded_rect(cr, x + (w - base_w) / 2.0, y + h + 4.5, base_w, 3.0, 1.5);
    let _ = cr.fill();

    // Soft drop shadow.
    rounded_rect(cr, x + 2.0, y + 4.0, w, h, CORNER_R);
    cr.set_source_rgba(0.0, 0.0, 0.0, if is_dragging { 0.42 } else { 0.24 });
    let _ = cr.fill();

    // Monitor body fill.
    rounded_rect(cr, x, y, w, h, CORNER_R);
    if is_dragging {
        cr.set_source_rgba(ar, ag, ab, 0.26);
    } else if screen.selected {
        cr.set_source_rgba(ar, ag, ab, 0.20);
    } else if hovered {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.16);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.09);
    }
    let _ = cr.fill_preserve();

    // Clip interior for the macOS-style primary top menu-bar strip and text (`clip()` consumes the
    // preserved body path so the top strip rectangle only paints the top bar, never the whole monitor).
    cr.save().ok();
    cr.clip();
    if screen.primary {
        let strip_h = (h * 0.11).clamp(6.0, 10.0);
        cr.set_source_rgba(ar, ag, ab, 0.82);
        cr.rectangle(x, y, w, strip_h);
        let _ = cr.fill();
    }

    // Numbered circular badge (like Windows & macOS display identifiers).
    let badge_r = (h * 0.12).clamp(9.0, 13.0);
    let badge_center_x = x + w / 2.0;
    let badge_center_y = y + (if screen.primary { h * 0.36 } else { h * 0.32 });
    cr.arc(badge_center_x, badge_center_y, badge_r, 0.0, std::f64::consts::TAU);
    if screen.selected {
        cr.set_source_rgba(ar, ag, ab, 0.92);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
    }
    let _ = cr.fill();

    cr.select_font_face("Adwaita Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
    cr.set_font_size((badge_r * 1.1).clamp(9.5, 13.0));
    let num_str = number.to_string();
    if let Ok(ext) = cr.text_extents(&num_str) {
        if screen.selected {
            cr.set_source_rgba(ir, ig, ib, 0.96);
        } else {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.94);
        }
        cr.move_to(badge_center_x - ext.width() / 2.0 - ext.x_bearing(), badge_center_y + ext.height() / 2.0);
        let _ = cr.show_text(&num_str);
    }

    // Display name (friendly description or connector).
    let title = if screen.description.is_empty() { screen.name.as_str() } else { screen.description.as_str() };
    cr.select_font_face("Adwaita Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
    cr.set_font_size((h * 0.105).clamp(9.5, 12.0));
    cr.set_source_rgba(f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()), 0.95);
    let title_y = badge_center_y + badge_r + 14.0;
    if title_y < y + h - 8.0
        && let Ok(ext) = cr.text_extents(title)
    {
        cr.move_to((x + (w - ext.width()) / 2.0).max(x + 6.0), title_y);
        let _ = cr.show_text(title);
    }

    // Technical subtitle: resolution · Hz · scale (or mirroring status).
    let sub = if let Some(ref root) = screen.mirror_of {
        format!("Mirrors {root}")
    } else {
        let hz = screen.refresh_mhz as f64 / 1000.0;
        let hz_str =
            if (hz - hz.round()).abs() < 0.05 { format!("{:.0} Hz", hz.round()) } else { format!("{hz:.2} Hz") };
        let (pw, ph) = if screen.physical_width > 0 && screen.physical_height > 0 {
            (screen.physical_width, screen.physical_height)
        } else {
            (screen.width, screen.height)
        };
        format!("{pw}×{ph} · {hz_str} · {}%", screen.scale_percent)
    };
    cr.select_font_face("Adwaita Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size((h * 0.082).clamp(8.5, 10.0));
    cr.set_source_rgba(f64::from(fg.red()), f64::from(fg.green()), f64::from(fg.blue()), 0.68);
    let sub_y = title_y + 13.0;
    if sub_y < y + h - 5.0
        && let Ok(ext) = cr.text_extents(&sub)
    {
        cr.move_to((x + (w - ext.width()) / 2.0).max(x + 6.0), sub_y);
        let _ = cr.show_text(&sub);
    }
    let _ = cr.restore();

    // Monitor border stroke on top of clipped content.
    rounded_rect(cr, x, y, w, h, CORNER_R);
    if is_dragging || screen.selected {
        cr.set_source_rgba(ar, ag, ab, 0.96);
        cr.set_line_width(2.2);
    } else if hovered {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.68);
        cr.set_line_width(1.6);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.34);
        cr.set_line_width(1.2);
    }
    let _ = cr.stroke();
}

/// Pick up the screen under the pointer.
fn pressed(state: &mut State, px: f64, py: f64) {
    state.max_drag_px = 0.0;
    let picked = hit_test(state, px, py).cloned();
    state.picked.clone_from(&picked);
    state.dragging = picked;
}

/// Follow the pointer; whether anything moved.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn dragged(state: &mut State, dx: f64, dy: f64) -> bool {
    let (Some(_), Some(picked)) = (&state.dragging, &state.picked) else { return false };
    let dist = dx.hypot(dy);
    if dist > state.max_drag_px {
        state.max_drag_px = dist;
    }
    if state.max_drag_px < CLICK_THRESHOLD_PX {
        return false;
    }
    let scale = current_fit(state).scale;
    let at = |origin: i64, delta: f64| (origin as f64 + delta / scale).round_ties_even() as i64;
    state.dragging = Some(Screen { x: at(picked.x, dx), y: at(picked.y, dy), ..picked.clone() });
    true
}

/// Snap the dragged screen into place (or report click-to-select if the pointer barely moved).
fn dropped(state: &mut State) -> DropOutcome {
    let Some(dropped) = state.dragging.take() else {
        state.picked = None;
        return DropOutcome::None;
    };
    let Some(picked) = state.picked.take() else {
        return DropOutcome::None;
    };
    if state.max_drag_px < CLICK_THRESHOLD_PX {
        return DropOutcome::Selected(picked.name);
    }
    let others: Vec<Screen> = state.screens.iter().filter(|s| s.name != dropped.name).cloned().collect();
    let (x, y) = arrangement::snap(&dropped, dropped.x, dropped.y, &others);
    if (x, y) == (picked.x, picked.y) {
        DropOutcome::Selected(picked.name)
    } else {
        DropOutcome::Moved(dropped.name, x, y)
    }
}
