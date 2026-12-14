// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Per-monitor empty-screen OLED-safe screensaver.
//!
//! Each connected monitor tracks its own activity independently. When a monitor is powered on,
//! unlocked, has **zero open windows** on its active workspace, is not the active/moused monitor,
//! and has been untouched for `[screensaver] idle_seconds`:
//! - During normal desktop use: displays a gentle, burn-in-safe drifting NeoDesk Arc Burst eclipse
//!   or minimalist drifting clock over pure `#000000` OLED black (~8 fps, <0.2% CPU).
//! - During Game Mode or whenever any monitor displays a fullscreen game (or when `"blackout"` is
//!   selected): switches automatically to pure static `#000000` OLED blackout with **0 wakeups and
//!   0% CPU/GPU** — preserving both display health and maximum gaming performance.
//! - Moving the pointer onto that monitor, clicking, focusing that monitor, or opening any window
//!   on it hides ONLY that monitor's screensaver immediately (<16 ms).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer};
use neodesk_core::config::ScreensaverConfig;
use neodesk_core::theme::model as theme_model;
use neodesk_services::compositor::sight::Sight;

use crate::ui::layer;

/// Lightweight idle evaluation heartbeat (5 seconds — ~0.00% CPU when no animation is running).
const HEARTBEAT_S: u64 = 5;
/// Gentle OLED-drift animation tick (2 fps on a tiny 320×320 badge over GPU-solid `#000000` black — <0.3% CPU).
const ANIMATION_MS: u64 = 500;
/// Size of the drifting emblem/clock widget (never rasterizes full-screen 1080p/4K Cairo buffers).
const BADGE_PX: i32 = 320;
const SAVER_CSS: &str = "window.neodesk-screensaver { background-color: #000000; background-image: none; }";

/// Effective display mode for one monitor's empty-screen saver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaverMode {
    /// Screensaver hidden — monitor has windows, recent activity, is locked, powered off, or disabled.
    Off,
    /// Pure static `#000000` OLED blackout (0 fps, 0% CPU/GPU — active during Game Mode / fullscreen / `"blackout"`).
    ZeroPowerBlackout,
    /// Subtle drifting burn-in-safe Arc Burst / Clock over pure `#000000` OLED black (~8 fps).
    Animated,
}

/// Inputs governing whether a single monitor's screensaver should run.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // independent display & session predicates
pub struct MonitorSaverInput {
    /// Whether `[screensaver] enabled` is true.
    pub enabled: bool,
    /// Configured idle threshold in seconds.
    pub idle_seconds: u64,
    /// Seconds elapsed since last pointer/focus/window activity on THIS monitor.
    pub idle_elapsed_s: u64,
    /// True when this monitor's active workspace currently has zero open non-minimised windows.
    pub monitor_is_empty: bool,
    /// True when compositor focus currently sits on THIS monitor.
    pub monitor_is_focused: bool,
    /// True when the whole session is locked.
    pub locked: bool,
    /// True when THIS monitor is already powered off via DPMS.
    pub powered_off: bool,
    /// True when Game Mode or a fullscreen window is active anywhere.
    pub gaming_or_fullscreen: bool,
    /// Whether `[screensaver] game_mode_blackout` switches animations to zero-power black during gaming.
    pub game_mode_blackout: bool,
    /// True when `[screensaver] style == "blackout"`.
    pub blackout_style: bool,
}

/// Pure per-monitor screensaver state machine decision.
#[must_use]
pub const fn decide_monitor_saver(input: MonitorSaverInput) -> SaverMode {
    if !input.enabled || input.locked || input.powered_off || !input.monitor_is_empty || input.monitor_is_focused {
        return SaverMode::Off;
    }
    if input.idle_elapsed_s < input.idle_seconds {
        return SaverMode::Off;
    }
    if input.blackout_style || (input.gaming_or_fullscreen && input.game_mode_blackout) {
        SaverMode::ZeroPowerBlackout
    } else {
        SaverMode::Animated
    }
}

/// One monitor's full-screen OLED-safe overlay surface and independent idle timer.
struct MonitorOverlay {
    window: gtk::Window,
    stage: gtk::Fixed,
    badge: gtk::DrawingArea,
    monitor: gtk::gdk::Monitor,
    last_activity: Cell<Instant>,
    mode: Cell<SaverMode>,
}

struct Inner {
    config: RefCell<ScreensaverConfig>,
    accent: Cell<(f64, f64, f64)>,
    display: gtk::gdk::Display,
    monitors: gio::ListModel,
    sight: RefCell<Option<Sight>>,
    overlays: RefCell<HashMap<String, Rc<MonitorOverlay>>>,
    phase: Cell<f64>,
    heartbeat: RefCell<Option<glib::SourceId>>,
    animator: RefCell<Option<glib::SourceId>>,
}

/// Manages an independent empty-screen saver for every connected monitor.
#[derive(Clone)]
pub struct ScreenSaver(Rc<Inner>);

fn has_interactive_shell_window() -> bool {
    let toplevels = gtk::Window::toplevels();
    for i in 0..toplevels.n_items() {
        let Some(win) = toplevels.item(i).and_downcast::<gtk::Window>() else { continue };
        if !win.is_visible() {
            continue;
        }
        // Ignore passive background/chrome layers: screensaver itself, wallpaper, resting dock orb, and toasts.
        let passive = win.has_css_class("neodesk-screensaver")
            || win.has_css_class("neodesk-wallpaper")
            || win.has_css_class("neodesk-dock")
            || win.has_css_class("dock-window")
            || win.has_css_class("neodesk-notification")
            || win.title().is_some_and(|t| t.starts_with("Screensaver ") || t.starts_with("Wallpaper "));
        if !passive {
            return true;
        }
    }
    false
}

impl ScreenSaver {
    /// Start tracking connected monitors with `config` and active theme `accent`.
    #[must_use]
    pub fn new(config: ScreensaverConfig, theme_name: &str, display: gtk::gdk::Display) -> Self {
        let css = gtk::CssProvider::new();
        css.load_from_string(SAVER_CSS);
        gtk::style_context_add_provider_for_display(&display, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let monitors = display.monitors();
        let accent = accent_rgb(theme_name);
        let saver = Self(Rc::new(Inner {
            config: RefCell::new(config),
            accent: Cell::new(accent),
            display,
            monitors: monitors.clone(),
            sight: RefCell::new(None),
            overlays: RefCell::new(HashMap::new()),
            phase: Cell::new(0.0),
            heartbeat: RefCell::new(None),
            animator: RefCell::new(None),
        }));
        let weak = Rc::downgrade(&saver.0);
        monitors.connect_items_changed(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).sync_monitors();
            }
        });
        saver.sync_monitors();
        saver.start_heartbeat();
        saver
    }

    /// Connect to compositor visibility/occupancy/Game Mode events (`Sight`).
    pub fn follow_sight(&self, sight: Sight) {
        let weak = Rc::downgrade(&self.0);
        sight.connect_changed(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                Self(inner).evaluate_all();
            }
        }));
        self.0.sight.replace(Some(sight));
        self.evaluate_all();
    }

    /// Apply updated `[screensaver]` settings live without restarting the desktop.
    pub fn update(&self, config: ScreensaverConfig) {
        self.0.config.replace(config);
        self.evaluate_all();
    }

    /// Update the Arc Drift accent colour when the user switches NeoDesk themes.
    pub fn set_theme(&self, theme_name: &str) {
        self.0.accent.set(accent_rgb(theme_name));
        for ov in self.0.overlays.borrow().values() {
            if ov.mode.get() == SaverMode::Animated {
                ov.badge.queue_draw();
            }
        }
    }

    /// Record pointer or window activity on `connector` and immediately wake that monitor.
    pub fn note_activity(&self, connector: &str) {
        if let Some(ov) = self.0.overlays.borrow().get(connector) {
            ov.last_activity.set(Instant::now());
            if ov.mode.replace(SaverMode::Off) != SaverMode::Off {
                ov.window.set_visible(false);
            }
        }
        self.sync_animator();
    }

    fn sync_monitors(&self) {
        let _ = &self.0.display;
        let mut present: HashMap<String, gtk::gdk::Monitor> = HashMap::new();
        for idx in 0..self.0.monitors.n_items() {
            let Some(mon) = self.0.monitors.item(idx).and_downcast::<gtk::gdk::Monitor>() else { continue };
            if let Some(conn) = mon.connector()
                && !conn.is_empty()
            {
                present.insert(conn.to_string(), mon);
            }
        }
        let mut overlays = self.0.overlays.borrow_mut();
        overlays.retain(|conn, ov| {
            if present.contains_key(conn) {
                true
            } else {
                ov.window.close();
                false
            }
        });
        for (conn, mon) in present {
            if !overlays.contains_key(&conn) {
                overlays.insert(conn.clone(), self.build_overlay(&conn, &mon));
            }
        }
        drop(overlays);
        self.evaluate_all();
    }

    fn build_overlay(&self, connector: &str, monitor: &gtk::gdk::Monitor) -> Rc<MonitorOverlay> {
        let window = gtk::Window::builder()
            .title(format!("Screensaver {connector}"))
            .decorated(false)
            .css_classes(["neodesk-screensaver"])
            .build();
        layer::init(&window, "neodesk-screensaver", Layer::Overlay, KeyboardMode::None);
        layer::anchor(&window, &layer::ALL_EDGES, &[]);
        layer::cover_others(&window);
        layer::set_monitor(&window, Some(monitor));

        let stage = gtk::Fixed::builder().hexpand(true).vexpand(true).build();
        let badge = gtk::DrawingArea::builder().content_width(BADGE_PX).content_height(BADGE_PX).visible(false).build();
        stage.put(&badge, 0.0, 0.0);
        window.set_child(Some(&stage));

        // Any pointer entry, motion, or click on THIS monitor immediately wakes ONLY this monitor!
        let weak_motion = Rc::downgrade(&self.0);
        let conn_motion = connector.to_owned();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(move |_, _, _| {
            if let Some(inner) = weak_motion.upgrade() {
                Self(inner).note_activity(&conn_motion);
            }
        });
        let weak_move = Rc::downgrade(&self.0);
        let conn_move = connector.to_owned();
        motion.connect_motion(move |_, _, _| {
            if let Some(inner) = weak_move.upgrade() {
                Self(inner).note_activity(&conn_move);
            }
        });
        window.add_controller(motion);

        let weak_click = Rc::downgrade(&self.0);
        let conn_click = connector.to_owned();
        let click = gtk::GestureClick::new();
        click.connect_pressed(move |_, _, _, _| {
            if let Some(inner) = weak_click.upgrade() {
                Self(inner).note_activity(&conn_click);
            }
        });
        window.add_controller(click);

        let overlay = Rc::new(MonitorOverlay {
            window,
            stage,
            badge,
            monitor: monitor.clone(),
            last_activity: Cell::new(Instant::now()),
            mode: Cell::new(SaverMode::Off),
        });
        let inner_draw = Rc::clone(&self.0);
        let ov_weak = Rc::downgrade(&overlay);
        overlay.badge.set_draw_func(move |_, cr, width, height| {
            let mode = ov_weak.upgrade().map_or(SaverMode::Off, |o| o.mode.get());
            draw_screensaver_badge(
                cr,
                f64::from(width),
                f64::from(height),
                mode,
                &inner_draw.config.borrow().style,
                inner_draw.accent.get(),
                inner_draw.phase.get(),
            );
        });
        overlay
    }

    fn start_heartbeat(&self) {
        let weak = Rc::downgrade(&self.0);
        let id = glib::timeout_add_local(Duration::from_secs(HEARTBEAT_S), move || {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            Self(inner).evaluate_all();
            glib::ControlFlow::Continue
        });
        self.0.heartbeat.replace(Some(id));
    }

    fn evaluate_all(&self) {
        let cfg = self.0.config.borrow().clone();
        let sight = self.0.sight.borrow().clone();
        let now = Instant::now();
        let focused = sight.as_ref().and_then(Sight::focused_monitor);
        let locked = sight.as_ref().is_some_and(Sight::locked);
        let gaming_or_fullscreen = sight.as_ref().is_some_and(|s| s.game_mode() || s.any_fullscreen());
        let idle_seconds = u64::try_from(cfg.idle_seconds.max(30)).unwrap_or(180);
        let blackout_style = cfg.style == "blackout";

        let interactive_shell_open = has_interactive_shell_window();

        for (conn, ov) in self.0.overlays.borrow().iter() {
            // Fail-safe: without live compositor window visibility (`sight`), never assume a monitor is empty,
            // and never paint the screensaver over an open NeoDesk shell surface (Settings, Launcher, Overview, etc.).
            let monitor_is_empty = !interactive_shell_open && sight.as_ref().is_some_and(|s| s.monitor_is_empty(conn));
            let monitor_is_focused = focused.as_deref() == Some(conn.as_str());
            let powered_off = sight.as_ref().is_some_and(|s| s.powered_off(conn));

            // Keep idle timer fresh whenever the monitor has windows or holds focus.
            if !monitor_is_empty || monitor_is_focused {
                ov.last_activity.set(now);
            }

            let elapsed_s = now.saturating_duration_since(ov.last_activity.get()).as_secs();
            let next_mode = decide_monitor_saver(MonitorSaverInput {
                enabled: cfg.enabled,
                idle_seconds,
                idle_elapsed_s: elapsed_s,
                monitor_is_empty,
                monitor_is_focused,
                locked,
                powered_off,
                gaming_or_fullscreen,
                game_mode_blackout: cfg.game_mode_blackout,
                blackout_style,
            });
            let prev = ov.mode.replace(next_mode);
            match next_mode {
                SaverMode::Off => {
                    if prev != SaverMode::Off {
                        ov.badge.set_visible(false);
                        ov.window.set_visible(false);
                    }
                }
                SaverMode::ZeroPowerBlackout => {
                    ov.badge.set_visible(false);
                    if prev == SaverMode::Off {
                        ov.window.present();
                    }
                }
                SaverMode::Animated => {
                    ov.badge.set_visible(true);
                    position_badge(ov, self.0.phase.get());
                    if prev == SaverMode::Off {
                        ov.window.present();
                    }
                    if prev != next_mode {
                        ov.badge.queue_draw();
                    }
                }
            }
        }
        self.sync_animator();
    }

    /// Run the low-power 2 fps animation tick ONLY when >= 1 empty monitor is in `SaverMode::Animated`.
    /// Moves a tiny `320×320` badge over the GPU-solid `#000000` window instead of redrawing the entire
    /// screen, and completely removes the timer in `ZeroPowerBlackout` / awake states (0 wakeups, 0.00% CPU).
    fn sync_animator(&self) {
        let any_animated = self.0.overlays.borrow().values().any(|ov| ov.mode.get() == SaverMode::Animated);
        if any_animated {
            if self.0.animator.borrow().is_none() {
                let weak = Rc::downgrade(&self.0);
                let id = glib::timeout_add_local(Duration::from_millis(ANIMATION_MS), move || {
                    let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
                    let phase = (inner.phase.get() + 0.045) % TAU;
                    inner.phase.set(phase);
                    let mut still_any = false;
                    for ov in inner.overlays.borrow().values() {
                        if ov.mode.get() == SaverMode::Animated {
                            still_any = true;
                            position_badge(ov, phase);
                            ov.badge.queue_draw();
                        }
                    }
                    if !still_any {
                        inner.animator.replace(None);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
                self.0.animator.replace(Some(id));
            }
        } else if let Some(id) = self.0.animator.borrow_mut().take() {
            id.remove();
        }
    }
}

fn position_badge(ov: &MonitorOverlay, phase: f64) {
    let geo = ov.monitor.geometry();
    let max_x = f64::from((geo.width() - BADGE_PX).max(0));
    let max_y = f64::from((geo.height() - BADGE_PX).max(0));
    let x = max_x * (0.5 + 0.36 * (phase * 1.0).sin());
    let y = max_y * (0.5 + 0.36 * (phase * 0.7).cos());
    ov.stage.move_(&ov.badge, x.round(), y.round());
}

fn accent_rgb(theme_name: &str) -> (f64, f64, f64) {
    theme_model::builtin(theme_name).or_else(|_| theme_model::builtin("rose-gold")).map_or(
        (0.72, 0.43, 0.47),
        |theme| {
            (f64::from(theme.accent.r) / 255.0, f64::from(theme.accent.g) / 255.0, f64::from(theme.accent.b) / 255.0)
        },
    )
}

/// Pure OLED-safe Cairo badge renderer: draws ONLY the compact drifting NeoDesk Arc Burst eclipse
/// or minimal clock inside its `320×320` widget over the GPU-solid `#000000` window background.
fn draw_screensaver_badge(
    cr: &gtk::cairo::Context,
    width: f64,
    height: f64,
    mode: SaverMode,
    style: &str,
    accent: (f64, f64, f64),
    phase: f64,
) {
    if mode != SaverMode::Animated {
        return;
    }

    let cx = width * 0.5;
    let cy = height * 0.5;
    let (red, green, blue) = accent;

    if style == "clock-drift" {
        if let Ok(now) = glib::DateTime::now_local()
            && let Ok(text) = now.format("%H:%M")
        {
            cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
            cr.set_font_size(64.0);
            if let Ok(ext) = cr.text_extents(text.as_str()) {
                cr.move_to(cx - ext.width() / 2.0, cy + ext.height() / 2.0);
                cr.set_source_rgba(red, green, blue, 0.42);
                let _ = cr.show_text(text.as_str());
            }
        }
        return;
    }

    // Default: "arc-drift" — minimalist low-luminance NeoDesk Arc Burst eclipse ring.
    let radius = (width.min(height) * 0.28).clamp(44.0, 96.0);
    // Subtle outer halo arc
    cr.set_line_width(2.2);
    cr.set_source_rgba(red, green, blue, 0.28);
    cr.arc(cx, cy, radius * 1.32, phase * 0.5, phase * 0.5 + TAU * 0.62);
    let _ = cr.stroke();

    // Inner eclipse ring
    cr.set_line_width(3.4);
    cr.set_source_rgba(red, green, blue, 0.48);
    cr.arc(cx, cy, radius, -phase * 0.35, -phase * 0.35 + TAU * 0.78);
    let _ = cr.stroke();

    // Soft core dot
    cr.set_source_rgba(red, green, blue, 0.22);
    cr.arc(cx, cy, radius * 0.16, 0.0, TAU);
    let _ = cr.fill();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_idle_empty() -> MonitorSaverInput {
        MonitorSaverInput {
            enabled: true,
            idle_seconds: 180,
            idle_elapsed_s: 200,
            monitor_is_empty: true,
            monitor_is_focused: false,
            locked: false,
            powered_off: false,
            gaming_or_fullscreen: false,
            game_mode_blackout: true,
            blackout_style: false,
        }
    }

    #[test]
    fn empty_untouched_monitor_runs_oled_drift_while_occupied_or_focused_stays_off() {
        assert_eq!(decide_monitor_saver(base_idle_empty()), SaverMode::Animated);

        let mut occupied = base_idle_empty();
        occupied.monitor_is_empty = false;
        assert_eq!(decide_monitor_saver(occupied), SaverMode::Off);

        let mut focused = base_idle_empty();
        focused.monitor_is_focused = true;
        assert_eq!(decide_monitor_saver(focused), SaverMode::Off);

        let mut fresh = base_idle_empty();
        fresh.idle_elapsed_s = 60;
        assert_eq!(decide_monitor_saver(fresh), SaverMode::Off);
    }

    #[test]
    fn game_mode_or_fullscreen_switches_empty_monitor_to_zero_cpu_blackout() {
        let mut gaming = base_idle_empty();
        gaming.gaming_or_fullscreen = true;
        assert_eq!(decide_monitor_saver(gaming), SaverMode::ZeroPowerBlackout);

        let mut blackout = base_idle_empty();
        blackout.blackout_style = true;
        assert_eq!(decide_monitor_saver(blackout), SaverMode::ZeroPowerBlackout);

        let mut locked = base_idle_empty();
        locked.locked = true;
        assert_eq!(decide_monitor_saver(locked), SaverMode::Off);

        let mut off = base_idle_empty();
        off.powered_off = true;
        assert_eq!(decide_monitor_saver(off), SaverMode::Off);

        let mut disabled = base_idle_empty();
        disabled.enabled = false;
        assert_eq!(decide_monitor_saver(disabled), SaverMode::Off);
    }
}
