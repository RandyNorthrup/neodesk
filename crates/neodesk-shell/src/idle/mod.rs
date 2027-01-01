// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native session idle manager hosted inside `neodesk-shell`.
//!
//! Coordinates [`neodesk_services::idle::IdlePolicy`] with:
//! * `$XDG_CONFIG_HOME/neodesk/idle.toml` (live-watched via `gio::FileMonitor`),
//! * Wayland `ext-idle-notify-v1` ([`WaylandIdle`]),
//! * `systemd-logind` ([`LogindIdle`]),
//! * compositor lock state and the screens' power ([`Sight`]),
//! * session power actions (`power_actions`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use neodesk_core::launching;
use neodesk_core::paths::XdgDirs;
use neodesk_services::compositor::sight::Sight;
use neodesk_services::idle::{
    CONFIG_FILE, IdleAction, IdleEvent, IdlePolicy, IdleSettings, LogindIdle, PowerButtonAction, SLEEP_LOCK_TIMEOUT_S,
    WakingPress, WaylandIdle,
};
use neodesk_services::power_actions;

const SETTLE: Duration = Duration::from_millis(100);
/// Minimum gap between consecutive `neodesk-lock` spawn attempts while the compositor lock is arming.
const LOCKER_SPAWN_DEBOUNCE: Duration = Duration::from_secs(2);
/// Lock screen binary spawned on `Session.Lock`.
const LOCKER_BINARY: &str = "neodesk-lock";

/// Resident idle manager owned by `neodesk-shell`.
#[derive(Clone)]
pub struct IdleManager(Rc<Inner>);

struct Inner {
    path: PathBuf,
    policy: RefCell<IdlePolicy>,
    wayland: RefCell<Option<WaylandIdle>>,
    logind: RefCell<Option<Rc<LogindIdle>>>,
    sight: Sight,
    was_locked: Cell<bool>,
    waking: RefCell<WakingPress>,
    sleep_timeout: RefCell<Option<glib::SourceId>>,
    locker: RefCell<Option<Child>>,
    last_lock_spawn: Cell<Option<Instant>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    pending_reload: Rc<RefCell<Option<glib::SourceId>>>,
}

impl IdleManager {
    /// Start the native idle manager for this session.
    #[must_use]
    pub fn start(dirs: &XdgDirs, sight: &Sight) -> Self {
        let path = dirs.config_home.join("neodesk").join(CONFIG_FILE);
        let initial = match IdleSettings::read_file(&path) {
            Ok(settings) => settings,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "idle manager uses off defaults: {err}");
                IdleSettings::OFF
            }
        };
        let locked = sight.locked();
        let manager = Self(Rc::new(Inner {
            path,
            policy: RefCell::new(IdlePolicy::new(IdleSettings::OFF, locked)),
            wayland: RefCell::new(None),
            logind: RefCell::new(None),
            sight: sight.clone(),
            was_locked: Cell::new(locked),
            waking: RefCell::default(),
            sleep_timeout: RefCell::new(None),
            locker: RefCell::new(None),
            last_lock_spawn: Cell::new(None),
            monitor: RefCell::new(None),
            pending_reload: Rc::default(),
        }));

        let weak_wl = Rc::downgrade(&manager.0);
        let wayland = WaylandIdle::connect(Rc::new(move |event| {
            if let Some(inner) = weak_wl.upgrade() {
                Self(inner).dispatch(event);
            }
        }));
        manager.0.wayland.replace(Some(wayland));

        let weak_logind = Rc::downgrade(&manager.0);
        let logind = LogindIdle::start(Rc::new(move |event| {
            if let Some(inner) = weak_logind.upgrade() {
                Self(inner).dispatch(event);
            }
        }));
        logind.set_locked_hint(locked);
        manager.0.logind.replace(Some(logind));

        let weak_sight = Rc::downgrade(&manager.0);
        sight.connect_changed(Rc::new(move || {
            let Some(inner) = weak_sight.upgrade() else { return };
            let now_locked = inner.sight.locked();
            let prev = inner.was_locked.replace(now_locked);
            if now_locked != prev {
                let event = if now_locked { IdleEvent::ScreenLocked } else { IdleEvent::ScreenUnlocked };
                Self(inner).dispatch(event);
            }
        }));

        manager.watch_file();
        manager.dispatch(IdleEvent::Configured(initial));
        manager
    }

    /// Current idle settings applied by the manager.
    #[must_use]
    pub fn settings(&self) -> IdleSettings {
        self.0.policy.borrow().settings()
    }

    /// Configured power-button action, reading `idle.toml` fresh when valid so a change in Settings takes effect
    /// immediately without waiting for the file-monitor settle debounce.
    #[must_use]
    pub fn power_button(&self) -> PowerButtonAction {
        IdleSettings::read_file(&self.0.path).map_or_else(|_| self.settings().power_button, |s| s.power_button)
    }

    /// Whether a press of the power button that comes now only woke the PC.
    #[must_use]
    pub fn press_only_woke_the_pc(&self) -> bool {
        self.0.waking.borrow().is_one(Instant::now())
    }

    fn watch_file(&self) {
        let monitor = match gio::File::for_path(&self.0.path)
            .monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(err) => {
                glib::g_warning!("neodesk-shell", "idle.toml is not followed: {err}");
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
        match IdleSettings::read_file(&self.0.path) {
            Ok(settings) => {
                if settings != self.0.policy.borrow().settings() {
                    self.dispatch(IdleEvent::Configured(settings));
                }
            }
            Err(err) => glib::g_warning!("neodesk-shell", "idle manager keeps its settings: {err}"),
        }
    }

    fn dispatch(&self, event: IdleEvent) {
        self.0.waking.borrow_mut().note(event, Instant::now());
        let actions = self.0.policy.borrow_mut().handle(event);
        for action in actions {
            self.execute(action);
        }
    }

    fn execute(&self, action: IdleAction) {
        match action {
            IdleAction::ReconfigureTimers(settings) => {
                if let Some(wayland) = self.0.wayland.borrow().as_ref() {
                    wayland.set_timers(&settings.timers_ms());
                }
            }
            IdleAction::RestartTimer(stage) => {
                let timers = self.settings().timers_ms();
                if let Some(wayland) = self.0.wayland.borrow().as_ref()
                    && let Some((_, timeout_ms)) = timers.into_iter().find(|(which, _)| *which == stage)
                {
                    wayland.restart_timer(stage, timeout_ms);
                }
            }
            IdleAction::SetLockedHint(locked) => {
                if let Some(logind) = self.0.logind.borrow().as_ref() {
                    logind.set_locked_hint(locked);
                }
            }
            IdleAction::AcquireSleepInhibitor => {
                if let Some(logind) = self.0.logind.borrow().as_ref() {
                    logind.acquire_sleep_inhibitor();
                }
            }
            IdleAction::ReleaseSleepInhibitor => {
                if let Some(logind) = self.0.logind.borrow().as_ref() {
                    logind.release_sleep_inhibitor();
                }
            }
            IdleAction::ArmSleepLockTimeout => {
                self.cancel_sleep_timeout();
                let weak = Rc::downgrade(&self.0);
                let source =
                    glib::timeout_add_seconds_local_once(u32::try_from(SLEEP_LOCK_TIMEOUT_S).unwrap_or(4), move || {
                        if let Some(inner) = weak.upgrade() {
                            inner.sleep_timeout.borrow_mut().take();
                            Self(inner).dispatch(IdleEvent::SleepLockTimedOut);
                        }
                    });
                self.0.sleep_timeout.replace(Some(source));
            }
            IdleAction::CancelSleepLockTimeout => self.cancel_sleep_timeout(),
            IdleAction::RequestLockSession => power_actions::run(power_actions::Action::Lock),
            IdleAction::SpawnLocker => self.spawn_locker(),
            IdleAction::DpmsOff => {
                if let Err(err) = self.0.sight.set_power(false) {
                    glib::g_warning!("neodesk-shell", "idle manager could not turn screen off: {err}");
                }
            }
            IdleAction::DpmsOn => {
                if let Err(err) = self.0.sight.set_power(true) {
                    glib::g_warning!("neodesk-shell", "idle manager could not turn screen on: {err}");
                }
            }
            IdleAction::Suspend => power_actions::run(power_actions::Action::Sleep),
        }
    }

    fn cancel_sleep_timeout(&self) {
        if let Some(source) = self.0.sleep_timeout.borrow_mut().take() {
            source.remove();
        }
    }

    fn spawn_locker(&self) {
        if self.0.sight.locked() {
            return;
        }
        if self.0.last_lock_spawn.get().is_some_and(|at| at.elapsed() < LOCKER_SPAWN_DEBOUNCE) {
            return;
        }
        let mut locker = self.0.locker.borrow_mut();
        if let Some(child) = locker.as_mut() {
            match child.try_wait() {
                Ok(None) => return, // already running
                Ok(Some(_)) | Err(_) => {
                    locker.take();
                }
            }
        }
        // Launch `neodesk-lock` in its own transient systemd scope (`app.slice`) so a `neodesk-shell` restart or
        // crash can NEVER terminate the active `ext-session-lock-v1` process and trigger Hyprland's crash screen.
        if launching::spawn_here(&[LOCKER_BINARY.to_owned()]).is_ok() {
            self.0.last_lock_spawn.set(Some(Instant::now()));
            return;
        }
        // Headless test environments without a systemd user manager spawn directly instead.
        match Command::new(LOCKER_BINARY).spawn() {
            Ok(child) => {
                self.0.last_lock_spawn.set(Some(Instant::now()));
                locker.replace(child);
            }
            Err(err) => glib::g_warning!("neodesk-shell", "idle manager could not start {LOCKER_BINARY}: {err}"),
        }
    }
}
