// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Customizable frosted-glass smart widgets and right-side Settings Gear customizer for the
//! 30 px Top Bar Slide-Out Secondary Strip (`neodesk.bar.menubar_widgets`).
//!
//! All styling uses canonical Rose Gold palette tokens installed through [`crate::theming::install`]
//! so every pill, progress bar, alignment toggle, switch, and customization popover adapts natively
//! to all NeoDesk themes (`rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gtk4::glib;
use gtk4::prelude::*;
use neodesk_core::launching;
use neodesk_core::menubar::{ShiftMenuConfig, WidgetAlign, WidgetKind};
use neodesk_core::paths;
use neodesk_services::players::{MediaState, PLAYING};
use neodesk_services::strip_widgets::{
    NetSampler, NetworkSnapshot, PowerSnapshot, StorageSnapshot, SysSampler, SysSnapshot, WeatherSnapshot,
    control_media_blocking, ellipsize, fetch_weather_blocking, format_bytes_compact, format_rate_compact,
    format_uptime_compact, load_cached_weather, read_media_blocking, read_power, read_storage_blocking, statvfs_volume,
};

use crate::traymenu::Entry;

/// Stylesheet for the smart widget pills, right-side Settings Gear button, Weather detail card,
/// and frosted-glass customization popover (Rose Gold source tokens; auto-recoloured per theme).
pub const CSS: &str = "
.neodesk-menubar-strip.secondary-strip {
  min-height: 29px;
  padding: 0 8px;
  background: linear-gradient(90deg, rgba(36, 22, 26, 0.96), rgba(52, 33, 39, 0.96), rgba(36, 22, 26, 0.96));
  border-bottom: 1px solid rgba(224, 191, 184, 0.24);
  color: #f3dfd9;
}
.neodesk-menubar-strip.secondary-strip .strip-zone {
  min-height: 24px;
}
.neodesk-menubar-strip.secondary-strip .strip-pill {
  min-height: 20px;
  min-width: 0;
  padding: 0 9px;
  margin: 2px 0;
  border-radius: 999px;
  background: rgba(224, 191, 184, 0.08);
  border: 1px solid rgba(224, 191, 184, 0.16);
  color: #f0d4cf;
  font-family: \"DejaVu Sans\";
  font-size: 11px;
  font-feature-settings: \"tnum\";
  box-shadow: none;
  outline: none;
  transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
}
.neodesk-menubar-strip.secondary-strip button.strip-pill:hover,
.neodesk-menubar-strip.secondary-strip button.strip-pill.active,
.neodesk-menubar-strip.secondary-strip .strip-pill.strip-media:hover {
  background: rgba(183, 110, 121, 0.28);
  border-color: rgba(240, 212, 207, 0.36);
  color: #ffffff;
}
.neodesk-menubar-strip.secondary-strip .strip-pill.warn {
  background: rgba(232, 115, 124, 0.18);
  border-color: rgba(232, 115, 124, 0.62);
  color: #ffffff;
}
.neodesk-menubar-strip.secondary-strip .strip-pill-icon {
  color: #d79aa3;
  -gtk-icon-size: 13px;
}
.neodesk-menubar-strip.secondary-strip .strip-pill-dim {
  color: rgba(224, 191, 184, 0.68);
}
.neodesk-menubar-strip.secondary-strip .strip-pill-strong {
  font-weight: bold;
  color: #f6e4e0;
}
.neodesk-menubar-strip.secondary-strip .strip-media {
  padding: 0 6px 0 8px;
}
.neodesk-menubar-strip.secondary-strip .strip-media-dot {
  min-width: 6px;
  min-height: 6px;
  border-radius: 999px;
  background: rgba(224, 191, 184, 0.38);
}
.neodesk-menubar-strip.secondary-strip .strip-media-dot.playing {
  background: #d79aa3;
  box-shadow: 0 0 6px rgba(183, 110, 121, 0.90);
}
.neodesk-menubar-strip.secondary-strip button.strip-media-btn {
  min-width: 18px;
  min-height: 18px;
  padding: 0;
  margin: 0;
  border: none;
  border-radius: 999px;
  background: transparent;
  color: #f0d4cf;
  box-shadow: none;
  outline: none;
  -gtk-icon-size: 11px;
}
.neodesk-menubar-strip.secondary-strip button.strip-media-btn:hover {
  background: rgba(183, 110, 121, 0.45);
  color: #ffffff;
}
.neodesk-menubar-strip.secondary-strip button.strip-media-track {
  min-height: 18px;
  min-width: 0;
  padding: 0 4px;
  margin: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: #f0d4cf;
  font-family: \"DejaVu Sans\";
  font-size: 11px;
  box-shadow: none;
  outline: none;
}
.neodesk-menubar-strip.secondary-strip button.strip-media-track:hover {
  color: #ffffff;
}
.neodesk-menubar-strip.secondary-strip .strip-gear-sep {
  min-width: 1px;
  min-height: 14px;
  margin: 0 3px;
  background: rgba(224, 191, 184, 0.20);
}
.neodesk-menubar-strip.secondary-strip button.strip-gear-btn {
  min-width: 24px;
  min-height: 20px;
  padding: 0;
  margin: 2px 0;
  border-radius: 7px;
  border: 1px solid transparent;
  background: transparent;
  color: rgba(240, 212, 207, 0.80);
  box-shadow: none;
  outline: none;
  -gtk-icon-size: 13px;
  transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease;
}
.neodesk-menubar-strip.secondary-strip button.strip-gear-btn:hover,
.neodesk-menubar-strip.secondary-strip button.strip-gear-btn.active {
  background: rgba(183, 110, 121, 0.36);
  border-color: rgba(240, 212, 207, 0.32);
  color: #ffffff;
}
.neodesk-menubar-strip.secondary-strip button.menubar-item.shift-custom {
  border: 1px solid rgba(240, 212, 207, 0.24);
  background: rgba(240, 212, 207, 0.08);
}

/* Frosted-glass Settings Gear Customizer & Weather Popover (matches all NeoDesk flyouts) */
popover.strip-popover > contents {
  background: linear-gradient(170deg, rgba(74, 44, 51, 0.96) 0%, rgba(20, 12, 14, 0.97) 48%, rgba(13, 8, 9, 0.99) 100%);
  border: 1px solid rgba(224, 191, 184, 0.34);
  border-radius: 16px;
  padding: 12px 14px;
  color: #e0bfb8;
  box-shadow: 0 18px 46px rgba(0, 0, 0, 0.56), inset 0 1px rgba(255, 255, 255, 0.10);
}
popover.strip-popover > arrow {
  background: rgba(58, 34, 40, 0.96);
  border: 1px solid rgba(224, 191, 184, 0.34);
}
popover.strip-popover .cust-title {
  font-size: 11pt;
  font-weight: bold;
  color: #f0d4cf;
}
popover.strip-popover .cust-section {
  font-size: 8pt;
  font-weight: bold;
  letter-spacing: 0.9px;
  color: #b76e79;
  margin-top: 4px;
  margin-bottom: 2px;
}
popover.strip-popover .cust-row {
  padding: 4px 9px;
  border-radius: 10px;
  background: rgba(255, 255, 255, 0.045);
  border: 1px solid rgba(224, 191, 184, 0.14);
}
popover.strip-popover .cust-row-title {
  font-size: 9.5pt;
  font-weight: 600;
  color: #f0d4cf;
}
popover.strip-popover .cust-row-sub {
  font-size: 8pt;
  color: rgba(224, 191, 184, 0.62);
}
popover.strip-popover .cust-row-icon {
  color: #d79aa3;
  -gtk-icon-size: 15px;
}
popover.strip-popover .cust-seg {
  background: rgba(26, 16, 19, 0.90);
  border: 1px solid rgba(183, 110, 121, 0.36);
  border-radius: 9px;
  padding: 2px;
}
popover.strip-popover button.cust-seg-btn {
  min-height: 22px;
  min-width: 24px;
  padding: 0 7px;
  border: none;
  border-radius: 7px;
  background: transparent;
  color: rgba(224, 191, 184, 0.78);
  font-size: 8.5pt;
  font-weight: 600;
  box-shadow: none;
  outline: none;
}
popover.strip-popover button.cust-seg-btn:hover {
  background: rgba(224, 191, 184, 0.12);
  color: #f6e4e0;
}
popover.strip-popover button.cust-seg-btn.active {
  background: linear-gradient(180deg, #d79aa3, #b76e79);
  color: #1a0f12;
  font-weight: bold;
}
popover.strip-popover button.cust-order-btn {
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 6px;
  border: 1px solid rgba(224, 191, 184, 0.16);
  background: rgba(255, 255, 255, 0.04);
  color: #e0bfb8;
  font-size: 9pt;
  font-weight: bold;
  box-shadow: none;
  outline: none;
}
popover.strip-popover button.cust-order-btn:hover:not(:disabled) {
  background: rgba(183, 110, 121, 0.32);
  border-color: rgba(240, 212, 207, 0.34);
  color: #ffffff;
}
popover.strip-popover button.cust-order-btn:disabled {
  opacity: 0.28;
}
popover.strip-popover button.cust-pill-btn {
  min-height: 26px;
  padding: 0 10px;
  border-radius: 8px;
  background: rgba(26, 16, 19, 0.90);
  border: 1px solid rgba(183, 110, 121, 0.44);
  color: #e0bfb8;
  font-size: 8.5pt;
  font-weight: 600;
  box-shadow: none;
  outline: none;
}
popover.strip-popover button.cust-pill-btn:hover {
  background: rgba(183, 110, 121, 0.28);
  border-color: #e0bfb8;
  color: #ffffff;
}
popover.strip-popover entry.cust-entry {
  min-height: 26px;
  padding: 0 8px;
  border-radius: 8px;
  background: rgba(26, 16, 19, 0.94);
  border: 1px solid rgba(183, 110, 121, 0.44);
  color: #f0d4cf;
  font-size: 9pt;
  caret-color: #b76e79;
  box-shadow: none;
  outline: none;
}
popover.strip-popover entry.cust-entry:focus-within {
  border-color: #d79aa3;
}
popover.strip-popover switch {
  background: rgba(224, 191, 184, 0.18);
  border: none;
  border-radius: 13px;
  box-shadow: none;
}
popover.strip-popover switch:checked {
  background: #b76e79;
}
popover.strip-popover switch slider {
  background: #f0d4cf;
  border: none;
  border-radius: 11px;
  min-width: 18px;
  min-height: 18px;
  box-shadow: none;
}
popover.strip-popover .weather-big {
  font-size: 20pt;
  font-weight: bold;
  color: #f6e4e0;
}
popover.strip-popover .weather-city {
  font-size: 10.5pt;
  font-weight: bold;
  color: #f0d4cf;
}
popover.strip-popover .weather-meta {
  font-size: 8.5pt;
  color: rgba(224, 191, 184, 0.72);
}
";

/// Latest combined live sensor readings shared across every monitor's secondary strip.
#[derive(Debug, Clone, Default)]
pub struct TelemetryData {
    /// CPU %, RAM GiB, CPU temp, load, uptime.
    pub sys: SysSnapshot,
    /// Root SSD & mounted external drive usage.
    pub storage: StorageSnapshot,
    /// Active non-loopback network down/up rates.
    pub net: NetworkSnapshot,
    /// Battery wattage & percentage (or AC).
    pub power: PowerSnapshot,
    /// Active MPRIS2 media player state, if any.
    pub media: Option<MediaState>,
    /// Live Open-Meteo weather snapshot, if available.
    pub weather: Option<WeatherSnapshot>,
}

type TelemetryListener = Box<dyn Fn(&TelemetryData)>;

struct TelemetryInner {
    data: RefCell<TelemetryData>,
    sys_sampler: RefCell<SysSampler>,
    net_sampler: RefCell<NetSampler>,
    cache_path: Option<PathBuf>,
    weather_location: RefCell<String>,
    timer: RefCell<Option<glib::SourceId>>,
    tick_count: Cell<u32>,
    storage_busy: Arc<AtomicBool>,
    media_busy: Arc<AtomicBool>,
    weather_busy: Arc<AtomicBool>,
    listeners: RefCell<Vec<(u64, TelemetryListener)>>,
    next_id: Cell<u64>,
}

/// Shared, zero-idle-cost telemetry engine feeding every monitor's secondary widget strip.
#[derive(Clone)]
pub struct StripTelemetry(Rc<TelemetryInner>);

impl StripTelemetry {
    /// Create the telemetry hub, priming weather instantaneously from disk cache if recent.
    #[must_use]
    pub fn new(initial_weather_location: &str) -> Self {
        let cache_path = paths::resolve().ok().map(|d| d.cache_home.join(paths::APP_NAME).join("weather.json"));
        let cached_weather = cache_path.as_deref().and_then(|p| load_cached_weather(p, initial_weather_location));
        let mut sys_sampler = SysSampler::default();
        let mut net_sampler = NetSampler::default();
        let initial = TelemetryData {
            sys: sys_sampler.sample(),
            storage: StorageSnapshot { root: statvfs_volume("System", std::path::Path::new("/")), extra: Vec::new() },
            net: net_sampler.sample(),
            power: read_power(),
            media: None,
            weather: cached_weather,
        };
        Self(Rc::new(TelemetryInner {
            data: RefCell::new(initial),
            sys_sampler: RefCell::new(sys_sampler),
            net_sampler: RefCell::new(net_sampler),
            cache_path,
            weather_location: RefCell::new(initial_weather_location.trim().to_owned()),
            timer: RefCell::new(None),
            tick_count: Cell::new(0),
            storage_busy: Arc::new(AtomicBool::new(false)),
            media_busy: Arc::new(AtomicBool::new(false)),
            weather_busy: Arc::new(AtomicBool::new(false)),
            listeners: RefCell::new(Vec::new()),
            next_id: Cell::new(1),
        }))
    }

    /// Snapshot of the latest sensor data.
    #[must_use]
    pub fn snapshot(&self) -> TelemetryData {
        self.0.data.borrow().clone()
    }

    /// Register a UI listener called whenever telemetry updates; returns a handle ID for removal.
    pub fn subscribe(&self, cb: impl Fn(&TelemetryData) + 'static) -> u64 {
        let id = self.0.next_id.get();
        self.0.next_id.set(id + 1);
        self.0.listeners.borrow_mut().push((id, Box::new(cb)));
        id
    }

    /// Remove a previously registered listener.
    pub fn unsubscribe(&self, id: u64) {
        self.0.listeners.borrow_mut().retain(|(k, _)| *k != id);
    }

    /// Enable or pause periodic polling (paused whenever the slide-out strip is closed for 0% idle CPU).
    pub fn set_active(&self, active: bool) {
        if active {
            if self.0.timer.borrow().is_none() {
                self.sample_fast();
                self.spawn_storage_probe();
                self.spawn_media_probe();
                if self.0.data.borrow().weather.is_none() {
                    self.spawn_weather_probe();
                }
                let weak = Rc::downgrade(&self.0);
                let id = glib::timeout_add_seconds_local(2, move || {
                    let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
                    let hub = Self(inner);
                    let n = hub.0.tick_count.get().wrapping_add(1);
                    hub.0.tick_count.set(n);
                    hub.sample_fast();
                    hub.spawn_media_probe();
                    if n.is_multiple_of(8) {
                        hub.spawn_storage_probe();
                    }
                    if n.is_multiple_of(450) {
                        hub.spawn_weather_probe();
                    }
                    glib::ControlFlow::Continue
                });
                self.0.timer.replace(Some(id));
            }
        } else if let Some(id) = self.0.timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// Update the configured weather city (triggers a background fetch when the city changes).
    pub fn set_weather_location(&self, location: &str) {
        let trimmed = location.trim();
        if self.0.weather_location.borrow().as_str() == trimmed {
            return;
        }
        self.0.weather_location.replace(trimmed.to_owned());
        let cached = self.0.cache_path.as_deref().and_then(|p| load_cached_weather(p, trimmed));
        self.0.data.borrow_mut().weather = cached;
        self.notify();
        if self.0.data.borrow().weather.is_none() {
            self.spawn_weather_probe();
        }
    }

    /// Force an immediate background weather refresh (e.g. from the Weather popover).
    pub fn refresh_weather_now(&self) {
        self.spawn_weather_probe();
    }

    /// Send an MPRIS2 media control command off-thread and return as soon as the player reflects the change.
    pub fn control_media(&self, action: &'static str) {
        let weak = Rc::downgrade(&self.0);
        let before = self.0.data.borrow().media.clone();
        let (tx, rx) = std::sync::mpsc::channel::<Option<MediaState>>();
        std::thread::spawn(move || {
            control_media_blocking(action);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            let mut latest = read_media_blocking();
            while latest == before && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(15));
                latest = read_media_blocking();
            }
            let _ = tx.send(latest);
        });
        glib::timeout_add_local(std::time::Duration::from_millis(25), move || match rx.try_recv() {
            Ok(state) => {
                if let Some(inner) = weak.upgrade() {
                    inner.data.borrow_mut().media = state;
                    Self(inner).notify();
                }
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }

    fn sample_fast(&self) {
        {
            let mut d = self.0.data.borrow_mut();
            d.sys = self.0.sys_sampler.borrow_mut().sample();
            d.net = self.0.net_sampler.borrow_mut().sample();
            d.power = read_power();
        }
        self.notify();
    }

    fn spawn_storage_probe(&self) {
        if self.0.storage_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let busy = Arc::clone(&self.0.storage_busy);
        let weak = Rc::downgrade(&self.0);
        let (tx, rx) = std::sync::mpsc::channel::<StorageSnapshot>();
        std::thread::spawn(move || {
            let snap = read_storage_blocking();
            busy.store(false, Ordering::Release);
            let _ = tx.send(snap);
        });
        glib::timeout_add_local(std::time::Duration::from_millis(80), move || match rx.try_recv() {
            Ok(snap) => {
                if let Some(inner) = weak.upgrade() {
                    inner.data.borrow_mut().storage = snap;
                    Self(inner).notify();
                }
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }

    fn spawn_media_probe(&self) {
        if self.0.media_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let busy = Arc::clone(&self.0.media_busy);
        let weak = Rc::downgrade(&self.0);
        let (tx, rx) = std::sync::mpsc::channel::<Option<MediaState>>();
        std::thread::spawn(move || {
            let state = read_media_blocking();
            busy.store(false, Ordering::Release);
            let _ = tx.send(state);
        });
        glib::timeout_add_local(std::time::Duration::from_millis(80), move || match rx.try_recv() {
            Ok(state) => {
                if let Some(inner) = weak.upgrade()
                    && inner.data.borrow().media != state
                {
                    inner.data.borrow_mut().media = state;
                    Self(inner).notify();
                }
                glib::ControlFlow::Break
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
        });
    }

    fn spawn_weather_probe(&self) {
        if self.0.weather_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let busy = Arc::clone(&self.0.weather_busy);
        let location = self.0.weather_location.borrow().clone();
        let cache = self.0.cache_path.clone();
        let weak = Rc::downgrade(&self.0);
        let (tx, rx) = std::sync::mpsc::channel::<Option<WeatherSnapshot>>();
        std::thread::spawn(move || {
            let snap = fetch_weather_blocking(&location, cache.as_deref());
            busy.store(false, Ordering::Release);
            let _ = tx.send(snap);
        });
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || match rx.try_recv() {
            Ok(Some(snap)) => {
                if let Some(inner) = weak.upgrade() {
                    inner.data.borrow_mut().weather = Some(snap);
                    Self(inner).notify();
                }
                glib::ControlFlow::Break
            }
            Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => glib::ControlFlow::Break,
            Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
        });
    }

    fn notify(&self) {
        let snap = self.0.data.borrow().clone();
        let count = self.0.listeners.borrow().len();
        for idx in 0..count {
            let borrowed = self.0.listeners.borrow();
            if let Some((_, cb)) = borrowed.get(idx) {
                cb(&snap);
            }
        }
    }
}

/// Callback invoked when the user clicks a Quick Actions dropdown group button.
pub type OpenGroupFn = Rc<dyn Fn(&gtk4::Button, i32, &[Entry], &Rc<HashMap<i32, Vec<String>>>)>;
/// Callback invoked when the user hovers a Quick Actions button while another group dropdown is open.
pub type HoverGroupFn = Rc<dyn Fn(&gtk4::Button, i32, &[Entry], &Rc<HashMap<i32, Vec<String>>>)>;
/// Callback invoked when a custom shortcut pill runs (closes any open dropdown).
pub type CloseMenusFn = Rc<dyn Fn()>;
/// Callback invoked whenever the user edits layout/widget settings in the Gear popover.
pub type ConfigMutatedFn = Rc<dyn Fn(ShiftMenuConfig)>;

struct LiveRefs {
    media_box: Option<MediaWidgets>,
    weather_btn: Option<WeatherWidgets>,
    sysmon_btn: Option<SysMonWidgets>,
    storage_btn: Option<StorageWidgets>,
    network_btn: Option<NetworkWidgets>,
    power_btn: Option<PowerWidgets>,
    uptime_btn: Option<UptimeWidgets>,
}

struct MediaWidgets {
    container: gtk4::Box,
    dot: gtk4::Box,
    play_btn: gtk4::Button,
    track_label: gtk4::Label,
    hide_when_idle: bool,
}

struct WeatherWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
    fahrenheit: bool,
}

struct SysMonWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
    show_temp: bool,
}

struct StorageWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
    fraction: Rc<Cell<f64>>,
    meter: gtk4::DrawingArea,
}

struct NetworkWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
}

struct PowerWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
}

struct UptimeWidgets {
    button: gtk4::Button,
    label: gtk4::Label,
}

struct StripInner {
    root: gtk4::CenterBox,
    left_box: gtk4::Box,
    center_box: gtk4::Box,
    right_box: gtk4::Box,
    gear_sep: gtk4::Box,
    gear_btn: gtk4::Button,
    telemetry: StripTelemetry,
    sub_id: Cell<Option<u64>>,
    config: RefCell<ShiftMenuConfig>,
    live: RefCell<LiveRefs>,
    active_popover: RefCell<Option<gtk4::Popover>>,
    on_popover_changed: Rc<dyn Fn()>,
    on_config_changed: ConfigMutatedFn,
    open_group: OpenGroupFn,
    hover_group: HoverGroupFn,
    close_menus: CloseMenusFn,
}

/// The 30 px frosted-glass customizable Secondary Widget & Actions Strip with Left/Center/Right
/// zones and a permanently pinned right-side Settings Gear customizer button.
#[derive(Clone)]
pub struct SecondaryStrip(Rc<StripInner>);

impl SecondaryStrip {
    /// Construct a new secondary strip bound to shared `telemetry`.
    #[must_use]
    pub fn new(
        telemetry: &StripTelemetry,
        initial_config: ShiftMenuConfig,
        on_popover_changed: Rc<dyn Fn()>,
        on_config_changed: ConfigMutatedFn,
        open_group: OpenGroupFn,
        hover_group: HoverGroupFn,
        close_menus: CloseMenusFn,
    ) -> Self {
        let root = gtk4::CenterBox::builder()
            .css_classes(["neodesk-menubar-strip", "secondary-strip"])
            .height_request(crate::window::HEIGHT_PX)
            .hexpand(true)
            .build();

        let left_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::Center)
            .css_classes(["strip-zone"])
            .build();
        let center_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .css_classes(["strip-zone"])
            .build();
        let right_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .halign(gtk4::Align::End)
            .valign(gtk4::Align::Center)
            .css_classes(["strip-zone"])
            .build();
        let gear_sep = gtk4::Box::builder().css_classes(["strip-gear-sep"]).valign(gtk4::Align::Center).build();

        let gear_btn = gtk4::Button::from_icon_name("emblem-system-symbolic");
        gear_btn.add_css_class("strip-gear-btn");
        gear_btn.set_valign(gtk4::Align::Center);
        gear_btn.set_tooltip_text(Some("Customize Slide-Out Bar Widgets & Alignment"));
        gear_btn.update_property(&[gtk4::accessible::Property::Label("Customize Slide-Out Bar")]);

        let end_wrap = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .halign(gtk4::Align::End)
            .valign(gtk4::Align::Center)
            .build();
        end_wrap.append(&right_box);
        end_wrap.append(&gear_sep);
        end_wrap.append(&gear_btn);

        root.set_start_widget(Some(&left_box));
        root.set_center_widget(Some(&center_box));
        root.set_end_widget(Some(&end_wrap));

        let strip = Self(Rc::new(StripInner {
            root,
            left_box,
            center_box,
            right_box,
            gear_sep,
            gear_btn: gear_btn.clone(),
            telemetry: telemetry.clone(),
            sub_id: Cell::new(None),
            config: RefCell::new(initial_config),
            live: RefCell::new(LiveRefs {
                media_box: None,
                weather_btn: None,
                sysmon_btn: None,
                storage_btn: None,
                network_btn: None,
                power_btn: None,
                uptime_btn: None,
            }),
            active_popover: RefCell::new(None),
            on_popover_changed,
            on_config_changed,
            open_group,
            hover_group,
            close_menus,
        }));

        let weak_gear = Rc::downgrade(&strip.0);
        gear_btn.connect_clicked(move |_| {
            if let Some(inner) = weak_gear.upgrade() {
                Self(inner).toggle_customizer();
            }
        });

        let weak_tel = Rc::downgrade(&strip.0);
        let sub_id = telemetry.subscribe(move |data| {
            if let Some(inner) = weak_tel.upgrade() {
                Self(inner).apply_telemetry(data);
            }
        });
        strip.0.sub_id.set(Some(sub_id));
        strip.rebuild_widgets();
        strip
    }

    /// Root GTK widget to mount as the back face of the tray's `FlipCard`.
    #[must_use]
    pub fn widget(&self) -> gtk4::Widget {
        self.0.root.clone().upcast()
    }

    /// Whether the right-side Settings Gear customizer or Weather details popover is currently open.
    #[must_use]
    pub fn has_open_popover(&self) -> bool {
        self.0.active_popover.borrow().is_some()
    }

    /// Close any open customizer or weather detail popover.
    pub fn close_popover(&self) {
        let pop = self.0.active_popover.borrow_mut().take();
        if let Some(pop) = pop {
            pop.popdown();
        }
        self.0.gear_btn.remove_css_class("active");
    }

    /// Open (or close if already open) the right-side Settings Gear customization popover.
    pub fn open_customizer(&self) {
        if self.0.active_popover.borrow().is_none() {
            self.toggle_customizer();
        }
    }

    /// Clean up telemetry subscription and popovers when a monitor detaches.
    pub fn teardown(&self) {
        self.close_popover();
        if let Some(id) = self.0.sub_id.take() {
            self.0.telemetry.unsubscribe(id);
        }
    }

    /// Replace configuration and rebuild all widget zones immediately.
    pub fn apply_config(&self, config: &ShiftMenuConfig) {
        self.0.config.replace(config.clone());
        self.rebuild_widgets();
    }

    fn container_for(&self, align: WidgetAlign) -> &gtk4::Box {
        match align {
            WidgetAlign::Left => &self.0.left_box,
            WidgetAlign::Center => &self.0.center_box,
            WidgetAlign::Right => &self.0.right_box,
        }
    }

    #[allow(clippy::too_many_lines)] // builds each enabled widget kind into its configured Left/Center/Right zone
    fn rebuild_widgets(&self) {
        clear_box(&self.0.left_box);
        clear_box(&self.0.center_box);
        clear_box(&self.0.right_box);
        {
            let mut live = self.0.live.borrow_mut();
            live.media_box = None;
            live.weather_btn = None;
            live.sysmon_btn = None;
            live.storage_btn = None;
            live.network_btn = None;
            live.power_btn = None;
            live.uptime_btn = None;
        }

        let cfg = self.0.config.borrow().clone();
        let widgets = cfg.normalized_widgets();
        let settings = cfg.widget_settings.clone();

        for entry in widgets {
            if !entry.enabled {
                continue;
            }
            let zone = self.container_for(entry.align);
            match entry.kind {
                WidgetKind::Actions => self.append_actions_widget(zone, &cfg),
                WidgetKind::Media => {
                    let mw = self.build_media_widget(settings.media_hide_when_idle);
                    zone.append(&mw.container);
                    self.0.live.borrow_mut().media_box = Some(mw);
                }
                WidgetKind::Weather => {
                    let ww = self.build_weather_widget(settings.weather_fahrenheit);
                    zone.append(&ww.button);
                    self.0.live.borrow_mut().weather_btn = Some(ww);
                }
                WidgetKind::SystemMonitor => {
                    let sw = Self::build_sysmon_widget(settings.sysmon_show_temp);
                    zone.append(&sw.button);
                    self.0.live.borrow_mut().sysmon_btn = Some(sw);
                }
                WidgetKind::Storage => {
                    let stw = Self::build_storage_widget();
                    zone.append(&stw.button);
                    self.0.live.borrow_mut().storage_btn = Some(stw);
                }
                WidgetKind::Network => {
                    let nw = Self::build_network_widget();
                    zone.append(&nw.button);
                    self.0.live.borrow_mut().network_btn = Some(nw);
                }
                WidgetKind::Power => {
                    let pw = Self::build_power_widget();
                    zone.append(&pw.button);
                    self.0.live.borrow_mut().power_btn = Some(pw);
                }
                WidgetKind::Uptime => {
                    let uw = Self::build_uptime_widget();
                    zone.append(&uw.button);
                    self.0.live.borrow_mut().uptime_btn = Some(uw);
                }
            }
        }

        self.apply_telemetry(&self.0.telemetry.snapshot());
    }

    fn append_actions_widget(&self, zone: &gtk4::Box, config: &ShiftMenuConfig) {
        let holder = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .valign(gtk4::Align::Center)
            .build();
        let mut next_group_id: i32 = 10_000;
        let mut next_action_id: i32 = 20_000;

        for group in &config.groups {
            let mut entries = Vec::new();
            let mut commands: HashMap<i32, Vec<String>> = HashMap::new();
            for item in &group.items {
                if !item.enabled || item.label.trim().is_empty() || item.argv.is_empty() {
                    continue;
                }
                let id = next_action_id;
                next_action_id += 1;
                let mut entry = Entry::item(id, &item.label);
                entry.accelerator.clone_from(&item.shortcut);
                entries.push(entry);
                commands.insert(id, item.argv.clone());
            }
            if entries.is_empty() {
                continue;
            }
            let group_id = next_group_id;
            next_group_id += 1;
            let commands = Rc::new(commands);
            let btn = gtk4::Button::builder().label(&group.title).css_classes(["menubar-item"]).build();
            btn.update_property(&[gtk4::accessible::Property::Label(&group.title)]);

            let open_cb = Rc::clone(&self.0.open_group);
            let btn_click = btn.clone();
            let click_entries = entries.clone();
            let click_cmds = Rc::clone(&commands);
            let weak_pop = Rc::downgrade(&self.0);
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak_pop.upgrade() {
                    Self(inner).close_popover();
                }
                open_cb(&btn_click, group_id, &click_entries, &click_cmds);
            });

            let motion = gtk4::EventControllerMotion::new();
            let hover_cb = Rc::clone(&self.0.hover_group);
            let btn_hover = btn.clone();
            motion.connect_enter(move |_, _, _| {
                hover_cb(&btn_hover, group_id, &entries, &commands);
            });
            btn.add_controller(motion);
            holder.append(&btn);
        }

        for custom in &config.custom {
            if !custom.enabled || custom.label.trim().is_empty() || custom.argv.is_empty() {
                continue;
            }
            let btn =
                gtk4::Button::builder().label(&custom.label).css_classes(["menubar-item", "shift-custom"]).build();
            btn.update_property(&[gtk4::accessible::Property::Label(&custom.label)]);
            let argv = custom.argv.clone();
            let close_cb = Rc::clone(&self.0.close_menus);
            btn.connect_clicked(move |_| {
                close_cb();
                let _ = launching::spawn(&argv, None::<&HashMap<String, String>>);
            });
            holder.append(&btn);
        }

        zone.append(&holder);
    }

    fn build_media_widget(&self, hide_when_idle: bool) -> MediaWidgets {
        let container = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk4::Align::Center)
            .css_classes(["strip-pill", "strip-media"])
            .build();
        let dot = gtk4::Box::builder().css_classes(["strip-media-dot"]).valign(gtk4::Align::Center).build();

        let prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        prev_btn.add_css_class("strip-media-btn");
        prev_btn.set_tooltip_text(Some("Previous Track"));
        prev_btn.update_property(&[gtk4::accessible::Property::Label("Previous Track")]);

        let play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.add_css_class("strip-media-btn");
        play_btn.set_tooltip_text(Some("Play / Pause"));
        play_btn.update_property(&[gtk4::accessible::Property::Label("Play or Pause")]);

        let next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        next_btn.add_css_class("strip-media-btn");
        next_btn.set_tooltip_text(Some("Next Track"));
        next_btn.update_property(&[gtk4::accessible::Property::Label("Next Track")]);

        let track_label = gtk4::Label::builder().label("No Media").single_line_mode(true).build();
        let track_btn = gtk4::Button::builder()
            .child(&track_label)
            .css_classes(["strip-media-track"])
            .tooltip_text("Click to Toggle Play / Pause")
            .build();

        let tel_prev = self.0.telemetry.clone();
        prev_btn.connect_clicked(move |_| tel_prev.control_media("previous"));
        let tel_play = self.0.telemetry.clone();
        play_btn.connect_clicked(move |_| tel_play.control_media("play-pause"));
        let tel_next = self.0.telemetry.clone();
        next_btn.connect_clicked(move |_| tel_next.control_media("next"));
        let tel_track = self.0.telemetry.clone();
        track_btn.connect_clicked(move |_| tel_track.control_media("play-pause"));

        container.append(&dot);
        container.append(&prev_btn);
        container.append(&play_btn);
        container.append(&next_btn);
        container.append(&track_btn);

        MediaWidgets { container, dot, play_btn, track_label, hide_when_idle }
    }

    fn build_weather_widget(&self, fahrenheit: bool) -> WeatherWidgets {
        let label = gtk4::Label::builder().label("\u{2601} --\u{00b0}").single_line_mode(true).build();
        let button = gtk4::Button::builder()
            .child(&label)
            .css_classes(["strip-pill"])
            .tooltip_text("Live Weather — Click for Details")
            .build();
        button.update_property(&[gtk4::accessible::Property::Label("Weather")]);

        let weak = Rc::downgrade(&self.0);
        let btn_ref = button.clone();
        button.connect_clicked(move |_| {
            if let Some(inner) = weak.upgrade() {
                Self(inner).toggle_weather_popover(&btn_ref);
            }
        });
        WeatherWidgets { button, label, fahrenheit }
    }

    fn build_sysmon_widget(show_temp: bool) -> SysMonWidgets {
        let row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(5).build();
        let icon = gtk4::Image::from_icon_name("power-profile-performance-symbolic");
        icon.add_css_class("strip-pill-icon");
        let label = gtk4::Label::builder().label("CPU 0% · RAM 0G").single_line_mode(true).build();
        row.append(&icon);
        row.append(&label);
        let button =
            gtk4::Button::builder().child(&row).css_classes(["strip-pill"]).tooltip_text("Open Task Manager").build();
        button.update_property(&[gtk4::accessible::Property::Label("System Monitor")]);
        button.connect_clicked(|_| spawn_cmd(&["neodesk", "task-manager"]));
        SysMonWidgets { button, label, show_temp }
    }

    fn build_storage_widget() -> StorageWidgets {
        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(5)
            .valign(gtk4::Align::Center)
            .build();
        let icon = gtk4::Image::from_icon_name("drive-harddisk-symbolic");
        icon.add_css_class("strip-pill-icon");
        let label = gtk4::Label::builder().label("SSD --").single_line_mode(true).build();
        let fraction = Rc::new(Cell::new(0.0_f64));
        let meter =
            gtk4::DrawingArea::builder().content_width(28).content_height(5).valign(gtk4::Align::Center).build();
        let frac_draw = Rc::clone(&fraction);
        meter.set_draw_func(move |_, cr, w, h| {
            draw_storage_meter(cr, f64::from(w), f64::from(h), frac_draw.get());
        });
        row.append(&icon);
        row.append(&label);
        row.append(&meter);
        let button =
            gtk4::Button::builder().child(&row).css_classes(["strip-pill"]).tooltip_text("Open File Explorer").build();
        button.update_property(&[gtk4::accessible::Property::Label("Storage")]);
        button.connect_clicked(|_| spawn_cmd(&["neodesk-explorer"]));
        StorageWidgets { button, label, fraction, meter }
    }

    fn build_network_widget() -> NetworkWidgets {
        let row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(5).build();
        let icon = gtk4::Image::from_icon_name("network-transmit-receive-symbolic");
        icon.add_css_class("strip-pill-icon");
        let label = gtk4::Label::builder().label("\u{2193} 0 KB/s \u{2191} 0 KB/s").single_line_mode(true).build();
        row.append(&icon);
        row.append(&label);
        let button = gtk4::Button::builder()
            .child(&row)
            .css_classes(["strip-pill"])
            .tooltip_text("Open Network Settings")
            .build();
        button.update_property(&[gtk4::accessible::Property::Label("Network Speed")]);
        button.connect_clicked(|_| spawn_cmd(&["neodesk", "settings", "network"]));
        NetworkWidgets { button, label }
    }

    fn build_power_widget() -> PowerWidgets {
        let row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(5).build();
        let icon = gtk4::Image::from_icon_name("battery-good-symbolic");
        icon.add_css_class("strip-pill-icon");
        let label = gtk4::Label::builder().label("AC").single_line_mode(true).build();
        row.append(&icon);
        row.append(&label);
        let button =
            gtk4::Button::builder().child(&row).css_classes(["strip-pill"]).tooltip_text("Open Power Settings").build();
        button.update_property(&[gtk4::accessible::Property::Label("Power")]);
        button.connect_clicked(|_| spawn_cmd(&["neodesk", "settings", "power"]));
        PowerWidgets { button, label }
    }

    fn build_uptime_widget() -> UptimeWidgets {
        let row = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(5).build();
        let icon = gtk4::Image::from_icon_name("preferences-system-time-symbolic");
        icon.add_css_class("strip-pill-icon");
        let label = gtk4::Label::builder().label("Up 0m").single_line_mode(true).build();
        row.append(&icon);
        row.append(&label);
        let button =
            gtk4::Button::builder().child(&row).css_classes(["strip-pill"]).tooltip_text("Open Task Manager").build();
        button.update_property(&[gtk4::accessible::Property::Label("System Uptime")]);
        button.connect_clicked(|_| spawn_cmd(&["neodesk", "task-manager"]));
        UptimeWidgets { button, label }
    }

    #[allow(clippy::too_many_lines)] // updates all active live widget labels, meters, and tooltips
    fn apply_telemetry(&self, data: &TelemetryData) {
        let live = self.0.live.borrow();

        if let Some(mw) = &live.media_box {
            if let Some(state) = &data.media {
                let playing = state.status == PLAYING;
                mw.container.set_visible(true);
                if playing {
                    mw.dot.add_css_class("playing");
                    mw.play_btn.set_icon_name("media-playback-pause-symbolic");
                } else {
                    mw.dot.remove_css_class("playing");
                    mw.play_btn.set_icon_name("media-playback-start-symbolic");
                }
                let raw = if !state.title.is_empty() && !state.artist.is_empty() {
                    format!("{} \u{2014} {}", state.title, state.artist)
                } else if !state.title.is_empty() {
                    state.title.clone()
                } else {
                    state.player.clone()
                };
                mw.track_label.set_label(&ellipsize(&raw, 26));
                mw.container.set_tooltip_text(Some(&format!("{} ({})\n{raw}", state.player, state.status)));
            } else {
                mw.dot.remove_css_class("playing");
                mw.play_btn.set_icon_name("media-playback-start-symbolic");
                mw.track_label.set_label("No Media");
                mw.container.set_tooltip_text(Some("No active media player"));
                mw.container.set_visible(!mw.hide_when_idle);
            }
        }

        if let Some(ww) = &live.weather_btn {
            if let Some(w) = &data.weather {
                let (glyph, cond) = w.condition();
                let unit = if ww.fahrenheit { "\u{00b0}F" } else { "\u{00b0}C" };
                let temp = w.display_temp(ww.fahrenheit);
                let feels = w.display_feels_like(ww.fahrenheit);
                ww.label.set_label(&format!("{glyph} {temp}{unit} \u{00b7} {}", ellipsize(&w.city, 14)));
                ww.button.set_tooltip_text(Some(&format!(
                    "{} \u{2014} {cond}\nTemperature: {temp}{unit} (Feels like {feels}{unit})\nHumidity: {}% \u{00b7} Wind: {:.0} km/h\nClick for details or refresh",
                    w.city, w.humidity, w.wind_kmh
                )));
            } else {
                ww.label.set_label("\u{2601} Weather");
                ww.button.set_tooltip_text(Some("Click to refresh live weather"));
            }
        }

        if let Some(sw) = &live.sysmon_btn {
            let sys = &data.sys;
            let mut text = format!("CPU {}% \u{00b7} RAM {:.1}G", sys.cpu_percent, sys.ram_used_gib);
            if sw.show_temp
                && let Some(c) = sys.temp_c
            {
                let _ = write!(text, " \u{00b7} {:.0}\u{00b0}C", c.round());
            }
            sw.label.set_label(&text);
            let hot = sys.cpu_percent >= 90 || sys.ram_percent >= 92 || sys.temp_c.is_some_and(|t| t >= 95.0);
            if hot {
                sw.button.add_css_class("warn");
            } else {
                sw.button.remove_css_class("warn");
            }
            let temp_tip = sys.temp_c.map_or_else(String::new, |c| format!("\nPackage Temp: {c:.1}\u{00b0}C"));
            sw.button.set_tooltip_text(Some(&format!(
                "CPU: {}% (Load {:.2})\nMemory: {:.1} / {:.1} GiB ({}%){temp_tip}\nClick to open Task Manager",
                sys.cpu_percent, sys.load_1m, sys.ram_used_gib, sys.ram_total_gib, sys.ram_percent
            )));
        }

        if let Some(stw) = &live.storage_btn {
            if let Some(root) = &data.storage.root {
                let free = format_bytes_compact(root.free_bytes);
                stw.label.set_label(&format!("{free} free"));
                stw.fraction.set(f64::from(root.percent_used) / 100.0);
                stw.meter.queue_draw();
                if root.percent_used >= 90 {
                    stw.button.add_css_class("warn");
                } else {
                    stw.button.remove_css_class("warn");
                }
                let mut tip = format!(
                    "System (/): {free} free of {} ({}% used)",
                    format_bytes_compact(root.total_bytes),
                    root.percent_used
                );
                for ext in &data.storage.extra {
                    let _ = write!(
                        tip,
                        "\n{}: {} free of {} ({}% used)",
                        ext.label,
                        format_bytes_compact(ext.free_bytes),
                        format_bytes_compact(ext.total_bytes),
                        ext.percent_used
                    );
                }
                tip.push_str("\nClick to open File Explorer");
                stw.button.set_tooltip_text(Some(&tip));
            } else {
                stw.label.set_label("SSD --");
                stw.fraction.set(0.0);
                stw.meter.queue_draw();
            }
        }

        if let Some(nw) = &live.network_btn {
            let n = &data.net;
            if n.online {
                nw.label.set_label(&format!(
                    "\u{2193} {} \u{2191} {}",
                    format_rate_compact(n.rx_bytes_per_sec),
                    format_rate_compact(n.tx_bytes_per_sec)
                ));
                nw.button.set_tooltip_text(Some(&format!(
                    "Interface: {}\nDownload: {} \u{00b7} Upload: {}\nClick to open Network Settings",
                    n.interface,
                    format_rate_compact(n.rx_bytes_per_sec),
                    format_rate_compact(n.tx_bytes_per_sec)
                )));
            } else {
                nw.label.set_label("Offline");
                nw.button.set_tooltip_text(Some("No active network link — Click to open Network Settings"));
            }
        }

        if let Some(pw) = &live.power_btn {
            let p = &data.power;
            if p.has_battery {
                let prefix = if p.status == "Charging" { "\u{26a1} " } else { "" };
                let text = match p.watts {
                    Some(w) => format!("{prefix}{w:.1}W \u{00b7} {}%", p.percent),
                    None => format!("{prefix}{}%", p.percent),
                };
                pw.label.set_label(&text);
                if p.percent <= 15 && p.status == "Discharging" {
                    pw.button.add_css_class("warn");
                } else {
                    pw.button.remove_css_class("warn");
                }
                pw.button.set_tooltip_text(Some(&format!(
                    "Battery: {}% ({}){}\nClick to open Power Settings",
                    p.percent,
                    p.status,
                    p.watts.map_or_else(String::new, |w| format!(" \u{00b7} {w:.1} W"))
                )));
            } else {
                pw.label.set_label("AC Power");
                pw.button.remove_css_class("warn");
                pw.button.set_tooltip_text(Some("AC Power — Click to open Power Settings"));
            }
        }

        if let Some(uw) = &live.uptime_btn {
            uw.label.set_label(&format!("Up {}", format_uptime_compact(data.sys.uptime_secs)));
            uw.button.set_tooltip_text(Some(&format!(
                "Uptime: {} \u{00b7} Load average (1m): {:.2}",
                format_uptime_compact(data.sys.uptime_secs),
                data.sys.load_1m
            )));
        }

        // Only show the vertical hairline divider next to the Settings Gear when the right zone has visible widgets.
        let mut right_visible = false;
        let mut child = self.0.right_box.first_child();
        while let Some(c) = child {
            if c.is_visible() {
                right_visible = true;
                break;
            }
            child = c.next_sibling();
        }
        self.0.gear_sep.set_visible(right_visible);
    }

    fn attach_popover(&self, parent: &impl IsA<gtk4::Widget>, popover: &gtk4::Popover, mark_gear_active: bool) {
        self.close_popover();
        (self.0.close_menus)();
        popover.add_css_class("strip-popover");
        popover.set_position(gtk4::PositionType::Bottom);
        popover.set_has_arrow(true);
        popover.set_autohide(true);
        popover.set_parent(parent);

        if mark_gear_active {
            self.0.gear_btn.add_css_class("active");
        }
        self.0.active_popover.replace(Some(popover.clone()));
        (self.0.on_popover_changed)();

        let weak = Rc::downgrade(&self.0);
        let pop_ref = popover.clone();
        popover.connect_closed(move |pop| {
            if let Some(inner) = weak.upgrade() {
                inner.gear_btn.remove_css_class("active");
                let matches = inner.active_popover.borrow().as_ref() == Some(&pop_ref);
                if matches {
                    inner.active_popover.borrow_mut().take();
                }
                let on_changed = Rc::clone(&inner.on_popover_changed);
                let pop_idle = pop.clone();
                glib::idle_add_local_once(move || {
                    if pop_idle.parent().is_some() {
                        pop_idle.unparent();
                    }
                    on_changed();
                });
            }
        });
        popover.popup();
    }

    fn toggle_weather_popover(&self, button: &gtk4::Button) {
        if self.0.active_popover.borrow().is_some() {
            self.close_popover();
            return;
        }
        let cfg = self.0.config.borrow().clone();
        let fahrenheit = cfg.widget_settings.weather_fahrenheit;
        let data = self.0.telemetry.snapshot();

        let root = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(8).width_request(240).build();
        if let Some(w) = data.weather {
            let (glyph, cond) = w.condition();
            let unit = if fahrenheit { "\u{00b0}F" } else { "\u{00b0}C" };
            let head = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(10).build();
            let temp_lbl = gtk4::Label::builder()
                .label(format!("{glyph} {}{unit}", w.display_temp(fahrenheit)))
                .css_classes(["weather-big"])
                .build();
            let meta_col = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(2)
                .valign(gtk4::Align::Center)
                .build();
            meta_col.append(&gtk4::Label::builder().label(&w.city).xalign(0.0).css_classes(["weather-city"]).build());
            meta_col.append(&gtk4::Label::builder().label(cond).xalign(0.0).css_classes(["weather-meta"]).build());
            head.append(&temp_lbl);
            head.append(&meta_col);
            root.append(&head);

            let detail = gtk4::Label::builder()
                .label(format!(
                    "Feels like {}{unit}  \u{00b7}  Humidity {}%  \u{00b7}  Wind {:.0} km/h",
                    w.display_feels_like(fahrenheit),
                    w.humidity,
                    w.wind_kmh
                ))
                .xalign(0.0)
                .css_classes(["weather-meta"])
                .build();
            root.append(&detail);
        } else {
            root.append(
                &gtk4::Label::builder()
                    .label("Fetching live weather…")
                    .xalign(0.0)
                    .css_classes(["weather-meta"])
                    .build(),
            );
        }

        let actions = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
        let refresh = gtk4::Button::builder().label("Refresh Now").css_classes(["cust-pill-btn"]).build();
        let tel = self.0.telemetry.clone();
        let weak = Rc::downgrade(&self.0);
        refresh.connect_clicked(move |_| {
            tel.refresh_weather_now();
            if let Some(inner) = weak.upgrade() {
                Self(inner).close_popover();
            }
        });
        let customize = gtk4::Button::builder().label("Location…").css_classes(["cust-pill-btn"]).build();
        let weak_cust = Rc::downgrade(&self.0);
        customize.connect_clicked(move |_| {
            if let Some(inner) = weak_cust.upgrade() {
                let strip = Self(inner);
                strip.close_popover();
                glib::idle_add_local_once(move || strip.open_customizer());
            }
        });
        actions.append(&refresh);
        actions.append(&customize);
        root.append(&actions);

        let popover = gtk4::Popover::builder().child(&root).build();
        self.attach_popover(button, &popover, false);
    }

    fn toggle_customizer(&self) {
        if self.0.active_popover.borrow().is_some() {
            self.close_popover();
            return;
        }
        let body = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(6).width_request(396).build();
        self.populate_customizer_body(&body);
        let popover = gtk4::Popover::builder().child(&body).build();
        self.attach_popover(&self.0.gear_btn, &popover, true);
    }

    fn commit_config_change(&self, updated: ShiftMenuConfig, body: &gtk4::Box) {
        self.0.config.replace(updated.clone());
        self.0.telemetry.set_weather_location(&updated.widget_settings.weather_location);
        (self.0.on_config_changed)(updated);
        self.populate_customizer_body(body);
    }

    #[allow(clippy::too_many_lines)] // full frosted-glass customizer popover with layout, ordering, per-widget align & options
    fn populate_customizer_body(&self, body: &gtk4::Box) {
        clear_box(body);
        let cfg = self.0.config.borrow().clone();
        let widgets = cfg.normalized_widgets();
        let uniform = cfg.uniform_alignment();

        // Header row: title + Reset defaults
        let header = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
        let title = gtk4::Label::builder()
            .label("Customize Slide-Out Bar")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["cust-title"])
            .build();
        let reset_btn = gtk4::Button::builder().label("Reset").css_classes(["cust-pill-btn"]).build();
        reset_btn.set_tooltip_text(Some("Restore default widgets and Smart Split alignment"));
        {
            let weak = Rc::downgrade(&self.0);
            let body_ref = body.clone();
            reset_btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    next.widgets = neodesk_core::menubar::default_widgets();
                    next.widget_settings = neodesk_core::menubar::WidgetSettings::default();
                    strip.commit_config_change(next, &body_ref);
                }
            });
        }
        header.append(&title);
        header.append(&reset_btn);
        body.append(&header);

        // Quick global alignment preset bar: Left | Center | Right | Split
        let align_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(8)
            .valign(gtk4::Align::Center)
            .css_classes(["cust-row"])
            .build();
        let align_lbl =
            gtk4::Label::builder().label("Alignment").xalign(0.0).hexpand(true).css_classes(["cust-row-title"]).build();
        let seg = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .css_classes(["cust-seg"])
            .build();
        for (label, target, is_active) in [
            ("Left", Some(WidgetAlign::Left), uniform == Some(WidgetAlign::Left)),
            ("Center", Some(WidgetAlign::Center), uniform == Some(WidgetAlign::Center)),
            ("Right", Some(WidgetAlign::Right), uniform == Some(WidgetAlign::Right)),
            ("Split", None, uniform.is_none()),
        ] {
            let btn = gtk4::Button::builder().label(label).css_classes(["cust-seg-btn"]).build();
            if is_active {
                btn.add_css_class("active");
            }
            let weak = Rc::downgrade(&self.0);
            let body_ref = body.clone();
            btn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    match target {
                        Some(a) => next.set_all_alignment(a),
                        None => next.apply_smart_split(),
                    }
                    strip.commit_config_change(next, &body_ref);
                }
            });
            seg.append(&btn);
        }
        align_row.append(&align_lbl);
        align_row.append(&seg);
        body.append(&align_row);

        // Widgets section: order, L/C/R placement, enable switch
        body.append(
            &gtk4::Label::builder()
                .label("WIDGETS  \u{00b7}  ARRANGE & ALIGN (L / C / R)")
                .xalign(0.0)
                .css_classes(["cust-section"])
                .build(),
        );

        let list_box = gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(4).build();
        let total = widgets.len();
        for (idx, entry) in widgets.iter().enumerate() {
            let kind = entry.kind;
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(8)
                .valign(gtk4::Align::Center)
                .css_classes(["cust-row"])
                .build();

            let icon = gtk4::Image::from_icon_name(kind.icon_name());
            icon.add_css_class("cust-row-icon");
            row.append(&icon);

            let text_col =
                gtk4::Box::builder().orientation(gtk4::Orientation::Vertical).spacing(1).hexpand(true).build();
            text_col.append(
                &gtk4::Label::builder().label(kind.title()).xalign(0.0).css_classes(["cust-row-title"]).build(),
            );
            text_col.append(
                &gtk4::Label::builder().label(kind.subtitle()).xalign(0.0).css_classes(["cust-row-sub"]).build(),
            );
            row.append(&text_col);

            // Reorder up / down buttons
            let order_box = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(2).build();
            let up_btn = gtk4::Button::builder()
                .label("\u{2191}")
                .css_classes(["cust-order-btn"])
                .sensitive(idx > 0)
                .tooltip_text("Move Up")
                .build();
            let down_btn = gtk4::Button::builder()
                .label("\u{2193}")
                .css_classes(["cust-order-btn"])
                .sensitive(idx + 1 < total)
                .tooltip_text("Move Down")
                .build();
            {
                let weak = Rc::downgrade(&self.0);
                let body_ref = body.clone();
                up_btn.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        let strip = Self(inner);
                        let mut next = strip.0.config.borrow().clone();
                        if next.move_widget(kind, -1) {
                            strip.commit_config_change(next, &body_ref);
                        }
                    }
                });
            }
            {
                let weak = Rc::downgrade(&self.0);
                let body_ref = body.clone();
                down_btn.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        let strip = Self(inner);
                        let mut next = strip.0.config.borrow().clone();
                        if next.move_widget(kind, 1) {
                            strip.commit_config_change(next, &body_ref);
                        }
                    }
                });
            }
            order_box.append(&up_btn);
            order_box.append(&down_btn);
            row.append(&order_box);

            // Per-widget L | C | R zone segmented pill
            let zone_seg = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Horizontal)
                .spacing(1)
                .css_classes(["cust-seg"])
                .build();
            for zone in [WidgetAlign::Left, WidgetAlign::Center, WidgetAlign::Right] {
                let zbtn = gtk4::Button::builder()
                    .label(zone.short_label())
                    .css_classes(["cust-seg-btn"])
                    .tooltip_text(format!("Align {} to {}", kind.title(), zone.label()))
                    .build();
                if entry.align == zone {
                    zbtn.add_css_class("active");
                }
                let weak = Rc::downgrade(&self.0);
                let body_ref = body.clone();
                zbtn.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        let strip = Self(inner);
                        let mut next = strip.0.config.borrow().clone();
                        next.set_widget_align(kind, zone);
                        strip.commit_config_change(next, &body_ref);
                    }
                });
                zone_seg.append(&zbtn);
            }
            row.append(&zone_seg);

            // Enable/disable toggle
            let toggle = gtk4::Switch::builder().active(entry.enabled).valign(gtk4::Align::Center).build();
            toggle.update_property(&[gtk4::accessible::Property::Label(&format!("Enable {}", kind.title()))]);
            {
                let weak = Rc::downgrade(&self.0);
                let body_ref = body.clone();
                toggle.connect_state_set(move |_, active| {
                    if let Some(inner) = weak.upgrade() {
                        let strip = Self(inner);
                        let mut next = strip.0.config.borrow().clone();
                        next.set_widget_enabled(kind, active);
                        strip.commit_config_change(next, &body_ref);
                    }
                    glib::Propagation::Proceed
                });
            }
            row.append(&toggle);
            list_box.append(&row);
        }
        body.append(&list_box);

        // Smart widget options section
        body.append(&gtk4::Label::builder().label("SMART OPTIONS").xalign(0.0).css_classes(["cust-section"]).build());

        // Weather city & unit row
        let weather_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk4::Align::Center)
            .css_classes(["cust-row"])
            .build();
        let city_entry = gtk4::Entry::builder()
            .text(&cfg.widget_settings.weather_location)
            .placeholder_text("Weather city (blank = Auto)")
            .hexpand(true)
            .css_classes(["cust-entry"])
            .build();
        let apply_city = gtk4::Button::builder().label("Set").css_classes(["cust-pill-btn"]).build();
        {
            let weak = Rc::downgrade(&self.0);
            let entry_ref = city_entry.clone();
            let body_ref = body.clone();
            let apply_fn = Rc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    entry_ref.text().trim().clone_into(&mut next.widget_settings.weather_location);
                    strip.commit_config_change(next, &body_ref);
                }
            });
            let apply_click = Rc::clone(&apply_fn);
            apply_city.connect_clicked(move |_| apply_click());
            city_entry.connect_activate(move |_| apply_fn());
        }
        let unit_seg = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(1)
            .css_classes(["cust-seg"])
            .build();
        for (lbl, is_f) in [("\u{00b0}F", true), ("\u{00b0}C", false)] {
            let ubtn = gtk4::Button::builder().label(lbl).css_classes(["cust-seg-btn"]).build();
            if cfg.widget_settings.weather_fahrenheit == is_f {
                ubtn.add_css_class("active");
            }
            let weak = Rc::downgrade(&self.0);
            let body_ref = body.clone();
            ubtn.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    next.widget_settings.weather_fahrenheit = is_f;
                    strip.commit_config_change(next, &body_ref);
                }
            });
            unit_seg.append(&ubtn);
        }
        weather_row.append(&city_entry);
        weather_row.append(&apply_city);
        weather_row.append(&unit_seg);
        body.append(&weather_row);

        // Hide Media When Idle + Show CPU Temp toggles in a compact row
        let opts_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(10)
            .valign(gtk4::Align::Center)
            .css_classes(["cust-row"])
            .build();
        let media_lbl = gtk4::Label::builder().label("Auto-hide idle media").css_classes(["cust-row-sub"]).build();
        let media_sw = gtk4::Switch::builder()
            .active(cfg.widget_settings.media_hide_when_idle)
            .valign(gtk4::Align::Center)
            .build();
        {
            let weak = Rc::downgrade(&self.0);
            let body_ref = body.clone();
            media_sw.connect_state_set(move |_, active| {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    next.widget_settings.media_hide_when_idle = active;
                    strip.commit_config_change(next, &body_ref);
                }
                glib::Propagation::Proceed
            });
        }
        let spacer = gtk4::Box::builder().hexpand(true).build();
        let temp_lbl = gtk4::Label::builder().label("CPU temp").css_classes(["cust-row-sub"]).build();
        let temp_sw =
            gtk4::Switch::builder().active(cfg.widget_settings.sysmon_show_temp).valign(gtk4::Align::Center).build();
        {
            let weak = Rc::downgrade(&self.0);
            let body_ref = body.clone();
            temp_sw.connect_state_set(move |_, active| {
                if let Some(inner) = weak.upgrade() {
                    let strip = Self(inner);
                    let mut next = strip.0.config.borrow().clone();
                    next.widget_settings.sysmon_show_temp = active;
                    strip.commit_config_change(next, &body_ref);
                }
                glib::Propagation::Proceed
            });
        }
        opts_row.append(&media_lbl);
        opts_row.append(&media_sw);
        opts_row.append(&spacer);
        opts_row.append(&temp_lbl);
        opts_row.append(&temp_sw);
        body.append(&opts_row);

        // Footer: Edit Custom Actions (TOML)
        let footer = gtk4::Box::builder().orientation(gtk4::Orientation::Horizontal).spacing(8).build();
        let edit_btn = gtk4::Button::builder()
            .label("Edit Custom Actions (TOML)\u{2026}")
            .css_classes(["cust-pill-btn"])
            .hexpand(true)
            .build();
        let weak_close = Rc::downgrade(&self.0);
        edit_btn.connect_clicked(move |_| {
            if let Some(inner) = weak_close.upgrade() {
                Self(inner).close_popover();
            }
            spawn_cmd(&["neodesk", "bar", "menubar", "edit-shift"]);
        });
        footer.append(&edit_btn);
        body.append(&footer);
    }
}

fn spawn_cmd(argv: &[&str]) {
    let owned: Vec<String> = argv.iter().map(|s| (*s).to_owned()).collect();
    let _ = launching::spawn(&owned, None::<&HashMap<String, String>>);
}

fn clear_box(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn draw_pill_path(cr: &cairo::Context, left: f64, top: f64, width: f64, height: f64) {
    let radius = (height / 2.0).min(width / 2.0).max(0.0);
    let pi = std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(left + width - radius, top + radius, radius, -pi / 2.0, pi / 2.0);
    cr.arc(left + radius, top + radius, radius, pi / 2.0, 1.5 * pi);
    cr.close_path();
}

/// Track and fill gradient stops for [`draw_storage_meter`].
struct StorageMeterPalette {
    track: (f64, f64, f64),
    start: (f64, f64, f64),
    end: (f64, f64, f64),
}

/// Compute the track and fill gradient stops for [`draw_storage_meter`].
fn storage_meter_palette(theme: Option<&neodesk_core::theme::model::Theme>, fraction: f64) -> StorageMeterPalette {
    let (lr, lg, lb, ar, ag, ab) = theme.map_or((0.878, 0.749, 0.722, 0.718, 0.431, 0.475), |t| {
        (
            f64::from(t.light.r) / 255.0,
            f64::from(t.light.g) / 255.0,
            f64::from(t.light.b) / 255.0,
            f64::from(t.accent.r) / 255.0,
            f64::from(t.accent.g) / 255.0,
            f64::from(t.accent.b) / 255.0,
        )
    });
    if fraction >= 0.90 {
        let warn = (0.910, 0.451, 0.486); // fixed semantic warning red #e8737c
        StorageMeterPalette { track: (lr, lg, lb), start: warn, end: warn }
    } else {
        StorageMeterPalette { track: (lr, lg, lb), start: (ar, ag, ab), end: (lr, lg, lb) }
    }
}

/// Draw the crisp theme-matched rounded storage capacity micro-bar directly from [`crate::theming::current`].
fn draw_storage_meter(cr: &cairo::Context, w: f64, h: f64, fraction: f64) {
    let frac = fraction.clamp(0.0, 1.0);
    let pal = storage_meter_palette(crate::theming::current().as_ref(), frac);
    draw_pill_path(cr, 0.0, 0.0, w, h);
    cr.set_source_rgba(pal.track.0, pal.track.1, pal.track.2, 0.22);
    let _ = cr.fill();

    let fill_w = (w * frac).max(if frac > 0.0 { h } else { 0.0 }).min(w);
    if fill_w > 0.0 {
        draw_pill_path(cr, 0.0, 0.0, fill_w, h);
        let grad = cairo::LinearGradient::new(0.0, 0.0, w, 0.0);
        grad.add_color_stop_rgb(0.0, pal.start.0, pal.start.1, pal.start.2);
        grad.add_color_stop_rgb(1.0, pal.end.0, pal.end.1, pal.end.2);
        let _ = cr.set_source(&grad);
        let _ = cr.fill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neodesk_core::theme::{model, recolour};

    #[test]
    fn secondary_strip_css_recolours_cleanly_for_every_builtin_theme() {
        for key in ["slate", "powder-blue", "forest-green", "sand"] {
            let theme = model::builtin(key).unwrap();
            let themed = recolour::recolour(CSS, &theme).unwrap();
            for stale in ["#b76e79", "#e0bfb8", "#f0d4cf", "#d79aa3", "183, 110, 121", "224, 191, 184"] {
                assert!(!themed.contains(stale), "{key} secondary-strip CSS still has Rose Gold colour {stale}");
            }
            assert!(
                themed.contains(&theme.accent.hex()) || themed.contains(&theme.light.hex()),
                "{key} secondary-strip CSS must carry its active theme colours"
            );
            let normal = storage_meter_palette(Some(&theme), 0.5);
            assert!(
                (normal.start.0 - f64::from(theme.accent.r) / 255.0).abs() < 1e-6
                    && (normal.end.2 - f64::from(theme.light.b) / 255.0).abs() < 1e-6,
                "{key} storage meter must follow active theme accent and light stops"
            );
            let warn = storage_meter_palette(Some(&theme), 0.92);
            assert_eq!(warn.start, (0.910, 0.451, 0.486), "semantic warning red must remain fixed in {key}");
            assert_eq!(warn.end, (0.910, 0.451, 0.486));
        }
    }
}
