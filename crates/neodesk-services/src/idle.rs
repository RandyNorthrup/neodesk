// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native session idle manager (`ext-idle-notify-v1` + `systemd-logind`).
//!
//! Replaces `hypridle`:
//! * Idle timeouts (`lock_minutes`, `screen_off_minutes`, `sleep_minutes`) are tracked via Wayland's
//!   `ext-idle-notify-v1` protocol on the process's own Wayland connection, watched on the GLib main loop.
//! * `systemd-logind` (`org.freedesktop.login1`) provides `BlockInhibited` (respecting `keep-awake.service` and
//!   other `systemd-inhibit` holders), `PrepareForSleep` (holding a `"sleep"` `"delay"` inhibitor until the lock
//!   screen is active before suspend), and `Session.Lock` (spawning the lock screen on `loginctl lock-session`).
//! * Display power management uses Hyprland's Lua table dispatcher (`hl.dsp.dpms({ action = "disable" / "enable" })`),
//!   because Hyprland reads any non-table argument as a toggle.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::fs;
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use serde::Deserialize;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use zbus::zvariant::{OwnedFd, OwnedValue};

use crate::compositor::{Hyprland, hyprland_dir};
use crate::dbus::{self, Subscription};
use crate::log;

/// Native idle configuration filename inside `$XDG_CONFIG_HOME/neodesk/`.
pub const CONFIG_FILE: &str = "idle.toml";
/// Longest idle timeout offered in Settings (12 hours).
pub const MAX_MINUTES: i64 = 720;
/// Milliseconds per minute for `ext-idle-notify-v1` timeouts.
pub const MS_PER_MINUTE: u32 = 60_000;
/// Safety ceiling (seconds) waiting for the lock screen before releasing a `PrepareForSleep` delay inhibitor.
pub const SLEEP_LOCK_TIMEOUT_S: u64 = 4;
/// Hyprland Lua dispatcher to power outputs off (table form avoids toggle behaviour).
pub const DPMS_OFF_DISPATCHER: &str = "hl.dsp.dpms({ action = \"disable\" })";
/// Hyprland Lua dispatcher to power outputs on (table form avoids toggle behaviour).
pub const DPMS_ON_DISPATCHER: &str = "hl.dsp.dpms({ action = \"enable\" })";

/// logind D-Bus constants.
pub const LOGIND: &str = "org.freedesktop.login1";
/// logind manager object path.
pub const LOGIND_PATH: &str = "/org/freedesktop/login1";
/// logind manager interface.
pub const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
/// logind session interface.
pub const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const SEAT_VERSION: u32 = 1;
const IDLE_NOTIFIER_VERSION: u32 = 1;
const HEADER: &str = "# Written by NeoDesk Settings (Power and Lock & login). Change it there.";

/// Minutes of idleness before each step (`0`: never), and whether going to sleep locks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleSettings {
    /// Lock the screen after this many idle minutes (`0` = never).
    pub lock_minutes: i64,
    /// Turn the screen off after this many idle minutes (`0` = never).
    pub screen_off_minutes: i64,
    /// Suspend the machine after this many idle minutes (`0` = never).
    pub sleep_minutes: i64,
    /// Lock the session before suspending.
    pub lock_on_suspend: bool,
}

impl Default for IdleSettings {
    fn default() -> Self {
        Self { lock_minutes: 10, screen_off_minutes: 15, sleep_minutes: 0, lock_on_suspend: true }
    }
}

impl IdleSettings {
    /// Nothing happens when idle or on suspend.
    pub const OFF: Self = Self { lock_minutes: 0, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: false };

    /// Validate all timeouts are within `0..=MAX_MINUTES`.
    ///
    /// # Errors
    /// Any minute value is negative or exceeds [`MAX_MINUTES`].
    pub fn validate(&self) -> Result<(), String> {
        for minutes in [self.lock_minutes, self.screen_off_minutes, self.sleep_minutes] {
            if !(0..=MAX_MINUTES).contains(&minutes) {
                return Err(format!("times are 0 (never) to {MAX_MINUTES} minutes"));
            }
        }
        Ok(())
    }

    /// Active Wayland idle notification timers as `(stage, timeout_ms)` pairs.
    #[must_use]
    pub fn timers_ms(&self) -> Vec<(IdleStage, u32)> {
        let mut timers = Vec::new();
        for (stage, minutes) in [
            (IdleStage::Lock, self.lock_minutes),
            (IdleStage::ScreenOff, self.screen_off_minutes),
            (IdleStage::Sleep, self.sleep_minutes),
        ] {
            if let Ok(mins) = u32::try_from(minutes)
                && mins > 0
            {
                timers.push((stage, mins.saturating_mul(MS_PER_MINUTE)));
            }
        }
        timers
    }

    /// Render settings as deterministic TOML.
    #[must_use]
    pub fn render_toml(&self) -> String {
        format!(
            "{HEADER}\nlock_minutes = {}\nscreen_off_minutes = {}\nsleep_minutes = {}\nlock_on_suspend = {}\n",
            self.lock_minutes, self.screen_off_minutes, self.sleep_minutes, self.lock_on_suspend
        )
    }

    /// Parse settings strictly from TOML text.
    ///
    /// # Errors
    /// Invalid TOML, unknown fields, wrong types, or out-of-range timeouts.
    pub fn parse_toml(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            #[serde(default)]
            lock_minutes: i64,
            #[serde(default)]
            screen_off_minutes: i64,
            #[serde(default)]
            sleep_minutes: i64,
            #[serde(default)]
            lock_on_suspend: bool,
        }
        let raw: Raw = toml::from_str(text).map_err(|err| format!("invalid idle configuration: {err}"))?;
        let settings = Self {
            lock_minutes: raw.lock_minutes,
            screen_off_minutes: raw.screen_off_minutes,
            sleep_minutes: raw.sleep_minutes,
            lock_on_suspend: raw.lock_on_suspend,
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Read settings from `path` (missing file returns [`IdleSettings::OFF`]).
    ///
    /// # Errors
    /// The file exists but is not valid UTF-8, cannot be read, or contains invalid configuration.
    pub fn read_file(path: &Path) -> Result<Self, String> {
        match fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", path.display()))?;
                Self::parse_toml(&text)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::OFF),
            Err(err) => Err(format!("could not read {}: {err}", path.display())),
        }
    }

    /// Validate and atomically write settings to `path`.
    ///
    /// # Errors
    /// Validation fails or the file cannot be written.
    pub fn write_file(path: &Path, settings: &Self) -> Result<(), String> {
        settings.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, settings.render_toml()).map_err(|err| format!("could not write {}: {err}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|err| {
            let _ = fs::remove_file(&tmp);
            format!("could not replace {}: {err}", path.display())
        })
    }
}

/// Which idle timeout stage elapsed or resumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdleStage {
    /// Session lock timeout.
    Lock,
    /// Display power-off (DPMS) timeout.
    ScreenOff,
    /// System suspend timeout.
    Sleep,
}

/// Active `systemd-logind` block inhibitors relevant to idle management.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Inhibitors {
    /// Something holds an `idle` block inhibitor (for example `keep-awake.service`).
    pub idle: bool,
    /// Something holds a `sleep` block inhibitor.
    pub sleep: bool,
}

impl Inhibitors {
    /// Parse logind's `BlockInhibited` colon-separated property value.
    #[must_use]
    pub fn parse_block_inhibited(raw: &str) -> Self {
        let mut out = Self::default();
        for token in raw.split(':') {
            match token.trim() {
                "idle" => out.idle = true,
                "sleep" => out.sleep = true,
                _ => {}
            }
        }
        out
    }
}

/// Inputs to the pure [`IdlePolicy`] state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    /// New settings loaded or saved.
    Configured(IdleSettings),
    /// logind `BlockInhibited` changed.
    InhibitorsChanged(Inhibitors),
    /// Wayland `ext-idle-notify-v1` fired `idled` for a stage.
    Timeout(IdleStage),
    /// Wayland `ext-idle-notify-v1` fired `resumed` for a stage.
    Resumed(IdleStage),
    /// logind emitted `Session.Lock`.
    SessionLock,
    /// Compositor reported the lock screen is active on all outputs.
    ScreenLocked,
    /// Compositor reported the lock screen was dismissed.
    ScreenUnlocked,
    /// logind emitted `Manager.PrepareForSleep(starting)`.
    PrepareForSleep(bool),
    /// Safety ceiling waiting for `ScreenLocked` before suspend expired.
    SleepLockTimedOut,
}

/// Side-effect actions requested by [`IdlePolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    /// Replace Wayland `ext-idle-notify-v1` timers to match `IdleSettings`.
    ReconfigureTimers(IdleSettings),
    /// Acquire a logind `"sleep"` `"delay"` inhibitor fd.
    AcquireSleepInhibitor,
    /// Release the held logind `"sleep"` `"delay"` inhibitor fd.
    ReleaseSleepInhibitor,
    /// Arm the safety timeout waiting for `ScreenLocked` before suspend.
    ArmSleepLockTimeout,
    /// Cancel any pending safety timeout.
    CancelSleepLockTimeout,
    /// Call logind `LockSession("auto")`.
    RequestLockSession,
    /// Spawn the configured lock screen binary.
    SpawnLocker,
    /// Turn display outputs off via DPMS.
    DpmsOff,
    /// Turn display outputs on via DPMS.
    DpmsOn,
    /// Ask logind to suspend the machine.
    Suspend,
}

/// State of the `"sleep"` `"delay"` inhibitor held with `systemd-logind`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum SleepInhibitor {
    #[default]
    Released,
    Held,
    WaitingForLock,
}

/// Pure, deterministic state machine deciding what to do on idle, lock and sleep events.
#[derive(Debug, Default)]
pub struct IdlePolicy {
    settings: IdleSettings,
    inhibitors: Inhibitors,
    locked: bool,
    screen_off_by_idle: bool,
    sleep_inhibitor: SleepInhibitor,
}

impl IdlePolicy {
    /// Start with `settings` and current `locked` state.
    #[must_use]
    pub fn new(settings: IdleSettings, locked: bool) -> Self {
        Self {
            settings,
            inhibitors: Inhibitors::default(),
            locked,
            screen_off_by_idle: false,
            sleep_inhibitor: SleepInhibitor::Released,
        }
    }

    /// Current settings.
    #[must_use]
    pub const fn settings(&self) -> IdleSettings {
        self.settings
    }

    /// Process one `event` and return the ordered list of actions to perform.
    pub fn handle(&mut self, event: IdleEvent) -> Vec<IdleAction> {
        let mut actions = Vec::new();
        match event {
            IdleEvent::Configured(settings) => {
                self.settings = settings;
                actions.push(IdleAction::ReconfigureTimers(settings));
                if settings.lock_on_suspend && self.sleep_inhibitor == SleepInhibitor::Released {
                    self.sleep_inhibitor = SleepInhibitor::Held;
                    actions.push(IdleAction::AcquireSleepInhibitor);
                } else if !settings.lock_on_suspend && self.sleep_inhibitor != SleepInhibitor::Released {
                    self.sleep_inhibitor = SleepInhibitor::Released;
                    actions.push(IdleAction::CancelSleepLockTimeout);
                    actions.push(IdleAction::ReleaseSleepInhibitor);
                }
            }
            IdleEvent::InhibitorsChanged(inhibitors) => {
                self.inhibitors = inhibitors;
            }
            IdleEvent::Timeout(IdleStage::Lock) => {
                if !self.inhibitors.idle && !self.locked && self.settings.lock_minutes > 0 {
                    actions.push(IdleAction::RequestLockSession);
                }
            }
            IdleEvent::Timeout(IdleStage::ScreenOff) => {
                if !self.inhibitors.idle && self.settings.screen_off_minutes > 0 {
                    self.screen_off_by_idle = true;
                    actions.push(IdleAction::DpmsOff);
                }
            }
            IdleEvent::Timeout(IdleStage::Sleep) => {
                if !self.inhibitors.idle && !self.inhibitors.sleep && self.settings.sleep_minutes > 0 {
                    actions.push(IdleAction::Suspend);
                }
            }
            IdleEvent::Resumed(IdleStage::ScreenOff) => {
                if self.screen_off_by_idle {
                    self.screen_off_by_idle = false;
                    actions.push(IdleAction::DpmsOn);
                }
            }
            IdleEvent::Resumed(IdleStage::Lock | IdleStage::Sleep) => {}
            IdleEvent::SessionLock => {
                if !self.locked {
                    actions.push(IdleAction::SpawnLocker);
                }
            }
            IdleEvent::ScreenLocked => {
                self.locked = true;
                if self.sleep_inhibitor == SleepInhibitor::WaitingForLock {
                    self.sleep_inhibitor = SleepInhibitor::Released;
                    actions.push(IdleAction::CancelSleepLockTimeout);
                    actions.push(IdleAction::ReleaseSleepInhibitor);
                }
            }
            IdleEvent::ScreenUnlocked => {
                self.locked = false;
            }
            IdleEvent::PrepareForSleep(true) => {
                if self.settings.lock_on_suspend {
                    if self.locked {
                        if self.sleep_inhibitor != SleepInhibitor::Released {
                            self.sleep_inhibitor = SleepInhibitor::Released;
                            actions.push(IdleAction::ReleaseSleepInhibitor);
                        }
                    } else {
                        self.sleep_inhibitor = SleepInhibitor::WaitingForLock;
                        actions.push(IdleAction::RequestLockSession);
                        actions.push(IdleAction::ArmSleepLockTimeout);
                    }
                } else if self.sleep_inhibitor != SleepInhibitor::Released {
                    self.sleep_inhibitor = SleepInhibitor::Released;
                    actions.push(IdleAction::ReleaseSleepInhibitor);
                }
            }
            IdleEvent::SleepLockTimedOut => {
                if self.sleep_inhibitor == SleepInhibitor::WaitingForLock {
                    self.sleep_inhibitor = SleepInhibitor::Released;
                    actions.push(IdleAction::ReleaseSleepInhibitor);
                }
            }
            IdleEvent::PrepareForSleep(false) => {
                if self.sleep_inhibitor == SleepInhibitor::WaitingForLock {
                    self.sleep_inhibitor = SleepInhibitor::Released;
                }
                self.screen_off_by_idle = false;
                actions.push(IdleAction::CancelSleepLockTimeout);
                actions.push(IdleAction::DpmsOn);
                if self.settings.lock_on_suspend && self.sleep_inhibitor == SleepInhibitor::Released {
                    self.sleep_inhibitor = SleepInhibitor::Held;
                    actions.push(IdleAction::AcquireSleepInhibitor);
                }
            }
        }
        actions
    }
}

/// Set Hyprland display power (`enabled = true` turns screens on, `false` turns screens off).
///
/// # Errors
/// Not under Hyprland, or Hyprland's request socket could not be reached.
pub fn set_dpms(enabled: bool) -> Result<(), String> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok();
    let folder =
        hyprland_dir(runtime.as_deref(), signature.as_deref()).ok_or_else(|| "Hyprland is not running".to_owned())?;
    let dispatcher = if enabled { DPMS_ON_DISPATCHER } else { DPMS_OFF_DISPATCHER };
    Hyprland::new(folder, "")
        .request(&format!("dispatch {dispatcher}"))
        .map(|_| ())
        .map_err(|err| format!("Hyprland did not answer DPMS request: {err}"))
}

/// Callback invoked when Wayland or logind produces an [`IdleEvent`].
pub type EventCallback = Rc<dyn Fn(IdleEvent)>;

/// Wayland `ext-idle-notify-v1` client watched on the GLib main loop.
#[derive(Clone)]
pub struct WaylandIdle(Rc<WaylandInner>);

struct WaylandInner {
    wayland: RefCell<Option<(Connection, EventQueue<WaylandState>)>>,
    state: RefCell<WaylandState>,
    watch: RefCell<Option<glib::SourceId>>,
    on_event: EventCallback,
}

#[derive(Default)]
struct WaylandState {
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<ExtIdleNotifierV1>,
    notifications: Vec<ExtIdleNotificationV1>,
    pending_events: Vec<IdleEvent>,
}

impl WaylandIdle {
    /// Connect to `WAYLAND_DISPLAY`, bind `wl_seat` and `ext_idle_notifier_v1`, and watch events on the GLib loop.
    #[must_use]
    pub fn connect(on_event: EventCallback) -> Self {
        let client = Self(Rc::new(WaylandInner {
            wayland: RefCell::new(None),
            state: RefCell::new(WaylandState::default()),
            watch: RefCell::new(None),
            on_event,
        }));
        client.start();
        client
    }

    /// Replace active Wayland idle timers with `timers` (`(stage, timeout_ms)`).
    pub fn set_timers(&self, timers: &[(IdleStage, u32)]) {
        let mut wayland = self.0.wayland.borrow_mut();
        let Some((connection, queue)) = wayland.as_mut() else { return };
        let mut state = self.0.state.borrow_mut();
        for notification in state.notifications.drain(..) {
            notification.destroy();
        }
        let (Some(notifier), Some(seat)) = (state.notifier.clone(), state.seat.clone()) else {
            let _ = connection.flush();
            return;
        };
        let handle = queue.handle();
        for &(stage, timeout_ms) in timers {
            if timeout_ms > 0 {
                let notification = notifier.get_idle_notification(timeout_ms, &seat, &handle, stage);
                state.notifications.push(notification);
            }
        }
        if let Err(err) = connection.flush() {
            log::warn(&format!("idle manager could not flush Wayland timers: {err}"));
        }
    }

    fn start(&self) {
        let made = Connection::connect_to_env().map_err(|err| err.to_string()).and_then(|connection| {
            let mut queue = connection.new_event_queue::<WaylandState>();
            connection.display().get_registry(&queue.handle(), ());
            let mut state = self.0.state.borrow_mut();
            queue.roundtrip(&mut *state).map_err(|err| err.to_string())?;
            Ok((connection, queue))
        });
        let (connection, queue) = match made {
            Ok(made) => made,
            Err(problem) => {
                log::warn(&format!("idle manager could not connect to Wayland: {problem}"));
                return;
            }
        };
        if self.0.state.borrow().notifier.is_none() {
            log::warn("compositor does not advertise ext-idle-notify-v1; idle timers are inactive");
        }
        let fd = connection.as_fd().as_raw_fd();
        self.0.wayland.replace(Some((connection, queue)));
        let weak = Rc::downgrade(&self.0);
        let condition = glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR;
        let source = glib_unix::unix_fd_add_local(fd, condition, move |_, condition| {
            let Some(inner) = weak.upgrade() else { return glib::ControlFlow::Break };
            Self(inner).read(condition)
        });
        self.0.watch.replace(Some(source));
    }

    fn read(&self, condition: glib::IOCondition) -> glib::ControlFlow {
        let mut events = Vec::new();
        let going = {
            let mut wayland = self.0.wayland.borrow_mut();
            let Some((connection, queue)) = wayland.as_mut() else { return glib::ControlFlow::Break };
            let mut state = self.0.state.borrow_mut();
            let read = queue.prepare_read().map_or(Ok(0), wayland_client::backend::ReadEventsGuard::read);
            let read = match read {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(0),
                other => other,
            };
            let dispatched = read.and_then(|_| {
                queue.dispatch_pending(&mut *state).map_err(|err| match err {
                    wayland_client::DispatchError::Backend(backend) => backend,
                    wayland_client::DispatchError::BadMessage { .. } => {
                        WaylandError::Io(std::io::Error::other(err.to_string()))
                    }
                })
            });
            events.append(&mut state.pending_events);
            let flushed = dispatched.and_then(|_| match connection.flush() {
                Err(WaylandError::Io(err)) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
                other => other,
            });
            match flushed {
                Ok(()) if !condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) => true,
                Ok(()) => false,
                Err(problem) => {
                    log::warn(&format!("idle manager lost its Wayland connection: {problem}"));
                    false
                }
            }
        };
        if !going {
            self.0.wayland.replace(None);
            self.0.watch.replace(None);
        }
        for event in events {
            (self.0.on_event)(event);
        }
        if going { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(SEAT_VERSION), handle, ()));
                }
                "ext_idle_notifier_v1" if state.notifier.is_none() => {
                    state.notifier = Some(registry.bind(name, version.min(IDLE_NOTIFIER_VERSION), handle, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ExtIdleNotifierV1, ()> for WaylandState {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, IdleStage> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        which: &IdleStage,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.pending_events.push(IdleEvent::Timeout(*which)),
            ext_idle_notification_v1::Event::Resumed => state.pending_events.push(IdleEvent::Resumed(*which)),
            _ => {}
        }
    }
}

/// System D-Bus connection to `org.freedesktop.login1` for sleep delay inhibitors, `PrepareForSleep`,
/// `Session.Lock` and `BlockInhibited`.
pub struct LogindIdle {
    bus: RefCell<Option<zbus::Connection>>,
    sleep_inhibitor: RefCell<Option<OwnedFd>>,
    want_sleep_inhibitor: RefCell<bool>,
    subscriptions: RefCell<Vec<Subscription>>,
    on_event: EventCallback,
}

impl LogindIdle {
    /// Connect asynchronously to the system bus (if available) and subscribe to logind signals.
    #[must_use]
    pub fn start(on_event: EventCallback) -> Rc<Self> {
        let logind = Rc::new(Self {
            bus: RefCell::new(None),
            sleep_inhibitor: RefCell::new(None),
            want_sleep_inhibitor: RefCell::new(false),
            subscriptions: RefCell::new(Vec::new()),
            on_event,
        });
        let weak = Rc::downgrade(&logind);
        dbus::spawn(async move {
            let Ok(bus) = dbus::connect(zbus::Address::system()).await else {
                return;
            };
            let Some(logind) = weak.upgrade() else { return };
            logind.attach(bus).await;
        });
        logind
    }

    /// Acquire a `"sleep"` `"delay"` inhibitor fd so suspend waits for the lock screen.
    pub fn acquire_sleep_inhibitor(self: &Rc<Self>) {
        *self.want_sleep_inhibitor.borrow_mut() = true;
        if self.sleep_inhibitor.borrow().is_some() {
            return;
        }
        let Some(bus) = self.bus.borrow().clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let res: Result<(OwnedFd,), _> = dbus::call_for(
                &bus,
                (LOGIND, LOGIND_PATH, LOGIND_MANAGER, "Inhibit"),
                &("sleep", "NeoDesk", "Lock screen before sleep", "delay"),
                CALL_TIMEOUT,
            )
            .await;
            let Some(logind) = weak.upgrade() else { return };
            match res {
                Ok((fd,)) => {
                    if *logind.want_sleep_inhibitor.borrow() {
                        logind.sleep_inhibitor.replace(Some(fd));
                    }
                }
                Err(err) => log::warn(&format!("idle manager could not acquire sleep inhibitor: {err}")),
            }
        });
    }

    /// Release the held `"sleep"` `"delay"` inhibitor fd.
    pub fn release_sleep_inhibitor(&self) {
        *self.want_sleep_inhibitor.borrow_mut() = false;
        self.sleep_inhibitor.replace(None);
    }

    async fn attach(self: &Rc<Self>, bus: zbus::Connection) {
        self.bus.replace(Some(bus.clone()));
        let mut subs = Vec::new();

        // PrepareForSleep(bool)
        let weak_sleep = Rc::downgrade(self);
        subs.push(dbus::subscribe(
            &bus,
            dbus::rule(None, Some(LOGIND_MANAGER), Some("PrepareForSleep"), Some(LOGIND_PATH)),
            move |msg| {
                if let (Some(logind), Ok((starting,))) = (weak_sleep.upgrade(), msg.body().deserialize::<(bool,)>()) {
                    (logind.on_event)(IdleEvent::PrepareForSleep(starting));
                }
            },
            || {},
        ));

        // BlockInhibited property changes on Manager
        let weak_props = Rc::downgrade(self);
        subs.push(dbus::subscribe(
            &bus,
            dbus::rule_arg0(dbus::PROPERTIES, "PropertiesChanged", LOGIND_PATH, LOGIND_MANAGER),
            move |msg| {
                if let Some(logind) = weak_props.upgrade()
                    && let Ok((_iface, changed, _invalidated)) =
                        msg.body().deserialize::<(String, dbus::Props, Vec<String>)>()
                    && changed.contains_key("BlockInhibited")
                {
                    let raw = dbus::string(&changed, "BlockInhibited");
                    (logind.on_event)(IdleEvent::InhibitorsChanged(Inhibitors::parse_block_inhibited(&raw)));
                }
            },
            || {},
        ));

        // Derive current session object path locally (zero GetSession D-Bus calls on Manager).
        let session_path = current_session_object_path();

        let weak_lock = Rc::downgrade(self);
        subs.push(dbus::subscribe(
            &bus,
            dbus::rule(None, Some(LOGIND_SESSION), Some("Lock"), session_path.as_deref()),
            move |_msg| {
                if let Some(logind) = weak_lock.upgrade() {
                    (logind.on_event)(IdleEvent::SessionLock);
                }
            },
            || {},
        ));

        self.subscriptions.replace(subs);

        // Read initial BlockInhibited value
        if let Ok((value,)) = dbus::call_for::<_, (OwnedValue,)>(
            &bus,
            (LOGIND, LOGIND_PATH, dbus::PROPERTIES, "Get"),
            &(LOGIND_MANAGER, "BlockInhibited"),
            CALL_TIMEOUT,
        )
        .await
        {
            let raw = dbus::value_string(&value);
            (self.on_event)(IdleEvent::InhibitorsChanged(Inhibitors::parse_block_inhibited(&raw)));
        }

        // If policy already asked for the sleep inhibitor before the bus finished connecting, acquire it now.
        if *self.want_sleep_inhibitor.borrow() {
            self.acquire_sleep_inhibitor();
        }
    }
}

/// Compute systemd-logind's D-Bus object path for `session_id` (e.g. `"2"` → `"/org/freedesktop/login1/session/_32"`).
#[must_use]
pub fn session_object_path(session_id: &str) -> Option<String> {
    let sid = session_id.trim();
    if sid.is_empty() {
        return None;
    }
    let mut escaped = String::with_capacity(sid.len() * 3);
    for (idx, b) in sid.bytes().enumerate() {
        let needs_escape = !b.is_ascii_alphanumeric() || (idx == 0 && b.is_ascii_digit());
        if needs_escape {
            let _ = write!(escaped, "_{b:02x}");
        } else {
            escaped.push(char::from(b));
        }
    }
    Some(format!("/org/freedesktop/login1/session/{escaped}"))
}

fn current_session_object_path() -> Option<String> {
    if let Ok(sid) = std::env::var("XDG_SESSION_ID")
        && let Some(path) = session_object_path(&sid)
    {
        return Some(path);
    }
    let path = format!("/run/systemd/users/{}", crate::polkit::current_uid());
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("DISPLAY=")
            && let Some(obj) = session_object_path(rest)
        {
            return Some(obj);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip_and_validation() {
        let settings =
            IdleSettings { lock_minutes: 5, screen_off_minutes: 10, sleep_minutes: 30, lock_on_suspend: true };
        let rendered = settings.render_toml();
        assert_eq!(IdleSettings::parse_toml(&rendered), Ok(settings));

        let bad_negative = IdleSettings { lock_minutes: -1, ..settings };
        assert!(bad_negative.validate().is_err());

        let bad_high = IdleSettings { sleep_minutes: MAX_MINUTES + 1, ..settings };
        assert!(bad_high.validate().is_err());

        assert!(IdleSettings::parse_toml("unknown_key = 5\n").is_err());
        assert!(IdleSettings::parse_toml("lock_minutes = \"ten\"\n").is_err());
    }

    #[test]
    fn file_read_missing_is_off_and_write_reads_back() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("neodesk").join(CONFIG_FILE);
        assert_eq!(IdleSettings::read_file(&path), Ok(IdleSettings::OFF));

        let saved = IdleSettings { lock_minutes: 2, screen_off_minutes: 5, sleep_minutes: 0, lock_on_suspend: true };
        assert_eq!(IdleSettings::write_file(&path, &saved), Ok(()));
        assert_eq!(IdleSettings::read_file(&path), Ok(saved));
    }

    #[test]
    fn inhibitors_parse_colon_list() {
        assert_eq!(Inhibitors::parse_block_inhibited(""), Inhibitors { idle: false, sleep: false });
        assert_eq!(Inhibitors::parse_block_inhibited("idle"), Inhibitors { idle: true, sleep: false });
        assert_eq!(
            Inhibitors::parse_block_inhibited("idle:sleep:handle-lid-switch"),
            Inhibitors { idle: true, sleep: true }
        );
        assert_eq!(Inhibitors::parse_block_inhibited("shutdown:sleep"), Inhibitors { idle: false, sleep: true });
    }

    #[test]
    fn idle_inhibitor_blocks_all_idle_timeouts() {
        let settings =
            IdleSettings { lock_minutes: 5, screen_off_minutes: 10, sleep_minutes: 30, lock_on_suspend: true };
        let mut policy = IdlePolicy::new(settings, false);
        assert_eq!(policy.handle(IdleEvent::InhibitorsChanged(Inhibitors { idle: true, sleep: false })), []);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Lock)), []);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::ScreenOff)), []);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Sleep)), []);

        // Once inhibitor clears, timeouts act normally.
        policy.handle(IdleEvent::InhibitorsChanged(Inhibitors::default()));
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Lock)), vec![IdleAction::RequestLockSession]);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::ScreenOff)), vec![IdleAction::DpmsOff]);
        assert_eq!(policy.handle(IdleEvent::Resumed(IdleStage::ScreenOff)), vec![IdleAction::DpmsOn]);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Sleep)), vec![IdleAction::Suspend]);
    }

    #[test]
    fn sleep_inhibitor_blocks_only_sleep_timeout() {
        let settings =
            IdleSettings { lock_minutes: 5, screen_off_minutes: 10, sleep_minutes: 30, lock_on_suspend: false };
        let mut policy = IdlePolicy::new(settings, false);
        policy.handle(IdleEvent::InhibitorsChanged(Inhibitors { idle: false, sleep: true }));
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Lock)), vec![IdleAction::RequestLockSession]);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::ScreenOff)), vec![IdleAction::DpmsOff]);
        assert_eq!(policy.handle(IdleEvent::Timeout(IdleStage::Sleep)), []);
    }

    #[test]
    fn prepare_for_sleep_locks_before_releasing_inhibitor_and_wakes_dpms() {
        let settings = IdleSettings { lock_minutes: 0, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: true };
        let mut policy = IdlePolicy::new(IdleSettings::OFF, false);
        assert_eq!(
            policy.handle(IdleEvent::Configured(settings)),
            vec![IdleAction::ReconfigureTimers(settings), IdleAction::AcquireSleepInhibitor]
        );

        // Suspend starts while unlocked: request lock and arm safety timeout; do NOT release inhibitor yet.
        assert_eq!(
            policy.handle(IdleEvent::PrepareForSleep(true)),
            vec![IdleAction::RequestLockSession, IdleAction::ArmSleepLockTimeout]
        );
        assert_eq!(policy.handle(IdleEvent::SessionLock), vec![IdleAction::SpawnLocker]);

        // Compositor confirms lock screen is covering outputs: cancel timeout and release sleep inhibitor.
        assert_eq!(
            policy.handle(IdleEvent::ScreenLocked),
            vec![IdleAction::CancelSleepLockTimeout, IdleAction::ReleaseSleepInhibitor]
        );

        // Resume from sleep: turn screen on and re-acquire sleep inhibitor for next suspend.
        assert_eq!(
            policy.handle(IdleEvent::PrepareForSleep(false)),
            vec![IdleAction::CancelSleepLockTimeout, IdleAction::DpmsOn, IdleAction::AcquireSleepInhibitor]
        );
    }

    #[test]
    fn prepare_for_sleep_releases_immediately_when_already_locked() {
        let settings = IdleSettings { lock_minutes: 0, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: true };
        let mut policy = IdlePolicy::new(IdleSettings::OFF, true);
        policy.handle(IdleEvent::Configured(settings));
        assert_eq!(policy.handle(IdleEvent::PrepareForSleep(true)), vec![IdleAction::ReleaseSleepInhibitor]);
    }

    #[test]
    fn sleep_lock_timeout_releases_inhibitor_so_suspend_never_hangs() {
        let settings = IdleSettings { lock_minutes: 0, screen_off_minutes: 0, sleep_minutes: 0, lock_on_suspend: true };
        let mut policy = IdlePolicy::new(IdleSettings::OFF, false);
        policy.handle(IdleEvent::Configured(settings));
        policy.handle(IdleEvent::PrepareForSleep(true));
        assert_eq!(policy.handle(IdleEvent::SleepLockTimedOut), vec![IdleAction::ReleaseSleepInhibitor]);
    }

    #[test]
    fn dpms_dispatchers_use_hyprland_table_syntax() {
        assert!(DPMS_OFF_DISPATCHER.contains("action = \"disable\""));
        assert!(DPMS_ON_DISPATCHER.contains("action = \"enable\""));
        assert_eq!(session_object_path("2").as_deref(), Some("/org/freedesktop/login1/session/_32"));
        assert_eq!(session_object_path("c1").as_deref(), Some("/org/freedesktop/login1/session/c1"));
        assert_eq!(session_object_path(""), None);
    }
}
