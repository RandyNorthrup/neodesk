// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Resident Night Light manager hosted inside `neodesk-shell`.
//!
//! Watches `$XDG_CONFIG_HOME/neodesk/night-light.toml` via `gio::FileMonitor`, drives Wayland
//! `wlr-gamma-control-unstable-v1` through [`WaylandGamma`], and arms a single one-shot timer only
//! for the exact next `start`/`end` schedule transition (zero periodic polling).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use neodesk_core::paths::XdgDirs;
use neodesk_services::night_light::{
    CONFIG_FILE, MAX_KELVIN, NightLightConfig, WaylandGamma, effective_kelvin, effective_kelvin_smooth, parse_hhmm,
    seconds_until_next_boundary,
};

const SETTLE: Duration = Duration::from_millis(100);
/// Smooth twilight transition window (minutes) after start and before end.
const TWILIGHT_RAMP_MIN: u16 = 30;
/// Step cadence while gliding smoothly through the twilight transition (zero timers outside twilight).
const TWILIGHT_STEP_S: u32 = 60;

/// Resident Night Light manager owned by `neodesk-shell`.
#[derive(Clone)]
pub struct NightLightManager(Rc<Inner>);

struct Inner {
    path: PathBuf,
    config: RefCell<NightLightConfig>,
    gamma: WaylandGamma,
    boundary_timer: RefCell<Option<glib::SourceId>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    pending_reload: Rc<RefCell<Option<glib::SourceId>>>,
}

fn current_local_minute_and_second() -> (u16, u16) {
    let Ok(now) = glib::DateTime::now_local() else {
        return (0, 0);
    };
    let hour = u16::try_from(now.hour()).unwrap_or(0);
    let minute = u16::try_from(now.minute()).unwrap_or(0);
    let second = u16::try_from(now.second()).unwrap_or(0);
    (hour * 60 + minute, second)
}

impl NightLightManager {
    /// Start the native Night Light manager for this session.
    #[must_use]
    pub fn start(dirs: &XdgDirs) -> Self {
        let path = dirs.config_home.join("neodesk").join(CONFIG_FILE);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let initial = match NightLightConfig::read_file(&path) {
            Ok(cfg) => cfg,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "night light uses off defaults: {err}");
                NightLightConfig::default()
            }
        };
        let manager = Self(Rc::new(Inner {
            path,
            config: RefCell::new(initial),
            gamma: WaylandGamma::connect(),
            boundary_timer: RefCell::new(None),
            monitor: RefCell::new(None),
            pending_reload: Rc::default(),
        }));
        manager.watch_file();
        manager.sync();
        manager
    }

    fn watch_file(&self) {
        let monitor = match gio::File::for_path(&self.0.path)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "night-light.toml is not followed: {err}");
                return;
            }
        };
        let weak = Rc::downgrade(&self.0);
        let pending = Rc::clone(&self.0.pending_reload);
        monitor.connect_changed(move |_, _, _, event| {
            if !matches!(
                event,
                gio::FileMonitorEvent::Changed
                    | gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::Renamed
                    | gio::FileMonitorEvent::Deleted
            ) {
                return;
            }
            if let Some(source) = pending.borrow_mut().take() {
                source.remove();
            }
            let weak_reload = weak.clone();
            let done = Rc::clone(&pending);
            let source = glib::timeout_add_local_once(SETTLE, move || {
                done.borrow_mut().take();
                if let Some(inner) = weak_reload.upgrade() {
                    Self(inner).reload_from_disk();
                }
            });
            pending.borrow_mut().replace(source);
        });
        self.0.monitor.replace(Some(monitor));
    }

    fn reload_from_disk(&self) {
        match NightLightConfig::read_file(&self.0.path) {
            Ok(cfg) => {
                if cfg != *self.0.config.borrow() {
                    self.0.config.replace(cfg);
                    self.sync();
                }
            }
            Err(err) => glib::g_warning!("neodesk-shell", "night light keeps its settings: {err}"),
        }
    }

    fn sync(&self) {
        if let Some(source) = self.0.boundary_timer.borrow_mut().take() {
            source.remove();
        }
        let cfg = self.0.config.borrow().clone();
        let (minute, second) = current_local_minute_and_second();
        let target = if !cfg.enabled {
            None
        } else if !cfg.schedule {
            effective_kelvin(&cfg, minute)
        } else if let (Ok(start), Ok(end)) = (parse_hhmm(&cfg.start), parse_hhmm(&cfg.end)) {
            effective_kelvin_smooth(minute, start, end, cfg.temperature, TWILIGHT_RAMP_MIN)
        } else {
            effective_kelvin(&cfg, minute)
        };
        self.0.gamma.set_temperature(target);

        let mid_twilight = target.is_some_and(|k| k != MAX_KELVIN && k != cfg.temperature);
        let next_delay = if mid_twilight {
            Some(u64::from(TWILIGHT_STEP_S))
        } else {
            seconds_until_next_boundary(&cfg, minute, second)
        };
        if let Some(delay_s) = next_delay {
            let weak = Rc::downgrade(&self.0);
            let secs = u32::try_from(delay_s).unwrap_or(u32::MAX);
            let source = glib::timeout_add_seconds_local_once(secs, move || {
                if let Some(inner) = weak.upgrade() {
                    inner.boundary_timer.borrow_mut().take();
                    Self(inner).sync();
                }
            });
            self.0.boundary_timer.replace(Some(source));
        }
    }
}
