// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Every monitor's bar, fed from one set of sources (`neodesk.bar.bars`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use neodesk_core::compositor::Backend;
use neodesk_core::compositor::neodesk::Event as CompEvent;
use neodesk_core::config::{BarConfig, Config};
use neodesk_core::paths;
use neodesk_services::keep_awake::{self, KeepAwake};
use zbus::Connection;

use crate::audio::{self, Audio};
use crate::bluez::BlueZ;
use crate::dbus::notify::Notifier;
use crate::dbus::{self, Subscription};
use crate::flyouts::battery::BatteryFlyout;
use crate::flyouts::bluetooth::BluetoothFlyout;
use crate::flyouts::clock::{self, ClockFlyout};
use crate::flyouts::frame::{self, Anchor, Menu};
use crate::flyouts::network::NetworkFlyout;
use crate::flyouts::notifications::NotificationsFlyout;
use crate::flyouts::sound::SoundFlyout;
use crate::menubar::{self, MenuBarManager};
use crate::menubar_widgets;
use crate::nm::{self, Event, Nm};
use crate::notifications::Notifications;
use crate::power::Power;
use crate::privacy::{self, PrivacyIndicators};
use crate::recording::{self, Recording};
use crate::sources::{self, Coalesce, Hyprland, HyprlandBar, NeoDeskClient, Workspace, Workspaces};
use crate::text::NetworkState;
use crate::thumbnails::{self, Store};
use crate::timedate::TimeDate;
use crate::tooltip::Browse;
use crate::tray::Tray;
use crate::window::{self, Bar, Commands, State, Wiring};
use crate::{battery, log, traymenu};

/// The items with a built-in flyout.
pub const FLYOUT_ITEMS: [&str; 6] = ["clock", "volume", "battery", "bluetooth", "network", "notifications"];
/// The kernel's capacity also changes without UPower saying so.
const BATTERY_REFRESH: Duration = Duration::from_secs(60);
const UPOWER_DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";

/// Where the bar's state comes from (None: not available here, e.g. no NetworkManager).
pub struct Feeds {
    /// Native `neodesk-comp` IPC client (preferred when running under `neodesk-comp`).
    pub neodesk_comp: Option<NeoDeskClient>,
    /// Legacy Hyprland sockets (fallback when running under Hyprland).
    pub hyprland: Option<Hyprland>,
    /// NetworkManager.
    pub network: Option<Rc<Nm>>,
    /// The system bus.
    pub system_bus: Option<Connection>,
    /// The session bus.
    pub session_bus: Option<Connection>,
}

/// The open flyout.
#[derive(Clone)]
pub enum Flyout {
    /// The clock's.
    Clock(ClockFlyout),
    /// The volume item's.
    Sound(Rc<SoundFlyout>),
    /// The battery item's.
    Battery(Rc<BatteryFlyout>),
    /// The Bluetooth item's.
    Bluetooth(Rc<BluetoothFlyout>),
    /// The network item's.
    Network(NetworkFlyout),
    /// The Notification Centre bell's.
    Notifications(Rc<NotificationsFlyout>),
}

impl Flyout {
    /// What it has on screen: itself, or its menu and any follow-up (which device to forget...).
    fn menus(&self) -> Vec<Closable> {
        match self {
            Flyout::Clock(clock) => vec![Closable::Clock(clock.clone())],
            Flyout::Sound(sound) => vec![Closable::Menu(sound.menu.clone())],
            Flyout::Battery(power) => vec![Closable::Menu(power.menu.clone())],
            Flyout::Bluetooth(bluetooth) => {
                let mut menus = vec![Closable::Menu(bluetooth.menu.clone())];
                menus.extend(bluetooth.follow_up.borrow().clone().map(Closable::Menu));
                menus
            }
            Flyout::Network(network) => network.menus().into_iter().map(Closable::Menu).collect(),
            Flyout::Notifications(notifications) => vec![Closable::Menu(notifications.menu.clone())],
        }
    }
}

enum Closable {
    Clock(ClockFlyout),
    Menu(Menu),
}

impl Closable {
    fn is_open(&self) -> bool {
        match self {
            Closable::Clock(clock) => clock.is_open(),
            Closable::Menu(menu) => menu.is_open(),
        }
    }

    fn close(&self) {
        match self {
            Closable::Clock(clock) => clock.close(),
            Closable::Menu(menu) => menu.close(),
        }
    }
}

struct Inner {
    settings: RefCell<BarConfig>,
    display: gdk::Display,
    home: PathBuf,
    neodesk_comp: Option<NeoDeskClient>,
    hyprland: Option<Hyprland>,
    network: Option<Rc<Nm>>,
    bluez: Rc<BlueZ>,
    timedate: Rc<TimeDate>,
    network_notify: Notifier,
    bars: RefCell<HashMap<String, Bar>>,
    state: RefCell<State>,
    tray: Tray,
    previews: Option<Rc<Store>>,
    volume: RefCell<Option<Rc<Audio>>>,
    power: Rc<Power>,
    notifications: Rc<Notifications>,
    keep_awake: Rc<KeepAwake>,
    flyout: RefCell<Option<Flyout>>,
    flyout_item: RefCell<Option<String>>,
    wiring: RefCell<Option<Wiring>>,
    waiting: RefCell<HashSet<gdk::Monitor>>,
    monitors: gio::ListModel,
    subscriptions: RefCell<Vec<Subscription>>,
    /// A screen recording's indicator, on every bar.
    recording: Recording,
    /// Live macOS-style microphone / camera privacy dots, on every bar.
    privacy: PrivacyIndicators,
    /// Slide-out App Menu Bar Tray manager (manual toggle via open bar space or Super+Alt+M).
    menubar: MenuBarManager,
}

/// Keeps one bar on every monitor and all of them up to date.
#[derive(Clone)]
pub struct Bars(Rc<Inner>);

fn sharpest_scale(display: &gdk::Display) -> i32 {
    let monitors = display.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gdk::Monitor>())
        .map(|m| m.scale_factor())
        .max()
        .unwrap_or(1)
}

fn start_previews(
    options: thumbnails::Options,
    display: &gdk::Display,
    neodesk_comp: Option<&NeoDeskClient>,
    hyprland: Option<&Hyprland>,
) -> Option<Rc<Store>> {
    let scale = sharpest_scale(display);
    let store = if let Some(comp) = neodesk_comp {
        Store::new_neodesk(comp.clone(), options, scale)
    } else {
        Store::new(hyprland?.clone(), options, scale)
    };
    thumbnails::install_css(display);
    store.start();
    Some(store)
}

fn now() -> Option<glib::DateTime> {
    glib::DateTime::now_local().ok()
}

impl Bars {
    /// Read everything once and start following changes (nothing is shown until `show`).
    #[must_use]
    pub fn new(settings: &BarConfig, display: &gdk::Display, feeds: Feeds, home: PathBuf) -> Self {
        let options = thumbnails::options_of(settings, &home);
        Self::build(settings, options, display, feeds, home)
    }

    /// Like [`Bars::new`], resolving workspace hover thumbnail backdrops from the full [`Config`]
    /// (mirroring `[wallpaper]` and `[appearance].theme` unless `[bar] preview_wallpaper` overrides it).
    #[must_use]
    pub fn new_with_config(config: &Config, display: &gdk::Display, feeds: Feeds, home: PathBuf) -> Self {
        let options = thumbnails::options_of_config(config, &home);
        let bars = Self::build(&config.bar, options, display, feeds, home);
        bars.0.menubar.set_reduced_motion(config.appearance.animations != "full");
        bars
    }

    fn build(
        settings: &BarConfig,
        preview_options: thumbnails::Options,
        display: &gdk::Display,
        feeds: Feeds,
        home: PathBuf,
    ) -> Self {
        let Feeds { neodesk_comp, hyprland, network, system_bus, session_bus } = feeds;
        let bluez = BlueZ::new(system_bus.clone(), session_bus.clone());
        let timedate = TimeDate::new(system_bus.clone());
        let network_notify = Notifier::new(session_bus.clone(), "Network", "network-wireless-symbolic");
        window::install_css(display);
        let workspaces = if let Some(comp) = neodesk_comp.as_ref() {
            read_neodesk_workspaces(comp, &Workspaces::default())
        } else {
            hyprland.as_ref().map_or_else(Workspaces::default, |h| read_workspaces(h, &Workspaces::default()))
        };
        let state = State {
            workspaces,
            now: now(),
            bluetooth: None, // known once BlueZ has answered
            network: network.as_ref().map_or_else(NetworkState::offline, |n| nm::network_state(n)),
            volume: None,
            battery: battery::read(std::path::Path::new(battery::POWER_SUPPLY)),
            notifications: None,
            output: String::new(),
        };
        let tray = Tray::new(session_bus.clone());
        traymenu::install_css(display);
        let previews = start_previews(preview_options, display, neodesk_comp.as_ref(), hyprland.as_ref());
        let xdg = paths::resolve().ok();
        let (awake_state, awake_lid) = xdg.as_ref().map_or_default(keep_awake::files);
        // The recording state file lives in the runtime folder (beside the warm socket); without one, the state home.
        let runtime =
            xdg.as_ref().and_then(|x| x.runtime_dir.clone().or_else(|| Some(x.state_home.clone()))).unwrap_or_default();
        let bars = Self(Rc::new(Inner {
            settings: RefCell::new(settings.clone()),
            display: display.clone(),
            home,
            neodesk_comp,
            hyprland: hyprland.clone(),
            network: network.clone(),
            bluez,
            timedate,
            network_notify,
            bars: RefCell::new(HashMap::new()),
            state: RefCell::new(state),
            tray,
            previews,
            volume: RefCell::new(None),
            power: Power::new(system_bus.clone()),
            notifications: Notifications::new(session_bus.clone()),
            keep_awake: KeepAwake::new(session_bus.clone(), awake_state, awake_lid),
            flyout: RefCell::new(None),
            flyout_item: RefCell::new(None),
            wiring: RefCell::new(None),
            waiting: RefCell::new(HashSet::new()),
            monitors: display.monitors(),
            subscriptions: RefCell::new(Vec::new()),
            recording: Recording::new(
                runtime.join(neodesk_core::ipc::RECORDING_FILE),
                xdg.as_ref().and_then(|x| x.socket(neodesk_core::ipc::WARM_SOCKET).ok()),
            ),
            privacy: PrivacyIndicators::new(),
            menubar: MenuBarManager::start(session_bus),
        }));
        crate::theming::install(display, "bar-recording", recording::CSS, crate::theming::ABOVE_APPLICATION);
        crate::theming::install(display, "bar-privacy", privacy::CSS, crate::theming::ABOVE_APPLICATION);
        crate::theming::install(display, "bar-menubar", menubar::CSS, crate::theming::ABOVE_APPLICATION);
        crate::theming::install(
            display,
            "bar-menubar-widgets",
            menubar_widgets::CSS,
            crate::theming::ABOVE_APPLICATION,
        );
        let weak_mb = Rc::downgrade(&bars.0);
        bars.0.menubar.on_state_changed(move |available, open, focused_monitor| {
            if let Some(inner) = weak_mb.upgrade() {
                for (name, bar) in inner.bars.borrow().iter() {
                    let on_this_monitor = focused_monitor.as_deref().is_none_or(|m| m == name);
                    bar.set_menubar_indicator(available && on_this_monitor, open && on_this_monitor);
                }
            }
        });
        let weak = Rc::downgrade(&bars.0);
        let volume = Audio::new(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                Bars(inner).volume_changed();
            }
        }));
        bars.0.volume.replace(Some(volume));
        bars.follow_sources();
        bars.watch_battery(system_bus.as_ref());
        let wiring = bars.wiring(settings);
        bars.0.wiring.replace(Some(wiring));
        let weak = Rc::downgrade(&bars.0);
        bars.0.monitors.connect_items_changed(move |_, _, _, _| {
            if let Some(inner) = weak.upgrade() {
                Bars(inner).sync();
            }
        });
        bars
    }

    fn follow_compositor(&self) {
        if let Some(comp) = &self.0.neodesk_comp {
            let weak = Rc::downgrade(&self.0);
            comp.listen(Rc::new(move |event| {
                let Some(inner) = weak.upgrade() else { return };
                match event {
                    CompEvent::WorkspaceChanged { workspace } => {
                        let bars = Bars(inner);
                        bars.sync_menubar_focus_from_comp();
                        bars.refresh_workspaces_hint(Some(workspace.as_str()));
                        bars.refresh();
                    }
                    CompEvent::WindowOpened { window } => {
                        let bars = Bars(inner);
                        bars.refresh_workspaces_hint(Some(window.workspace.as_str()));
                        bars.refresh();
                    }
                    CompEvent::WindowClosed { .. } => {
                        let bars = Bars(inner);
                        bars.sync_menubar_focus_from_comp();
                        bars.refresh_workspaces();
                        bars.refresh();
                    }
                    CompEvent::ActiveWindowChanged { wm_class, pid, .. } => {
                        let monitor = inner
                            .neodesk_comp
                            .as_ref()
                            .and_then(|c| c.active_window().ok().flatten())
                            .map(|w| w.monitor)
                            .filter(|m| !m.is_empty());
                        inner.menubar.set_focus_with_context(wm_class.clone(), None, *pid, monitor);
                        let bars = Bars(inner);
                        bars.refresh_workspaces();
                        bars.refresh();
                    }
                    CompEvent::WorkspaceUrgent { .. } => {
                        let bars = Bars(inner);
                        bars.refresh_workspaces();
                        bars.refresh();
                    }
                    CompEvent::ShiftStateChanged { pressed } => {
                        inner.menubar.set_shift_pressed(*pressed);
                        for bar in inner.bars.borrow().values() {
                            bar.set_preview_zoom(*pressed);
                        }
                    }
                    // The user goes on to another window. A dialog that has the keyboard to itself doesn't notice.
                    CompEvent::WindowSwitching { address: Some(_) } => frame::close_all(),
                    CompEvent::LockChanged { .. }
                    | CompEvent::GameModeChanged { .. }
                    | CompEvent::IdleInhibitorsChanged
                    | CompEvent::EscapePressed
                    | CompEvent::WindowNotResponding { .. }
                    | CompEvent::WindowResponding { .. }
                    | CompEvent::WindowSwitching { address: None }
                    | CompEvent::WindowFullscreenChanged { .. }
                    | CompEvent::PanelsCoveredChanged { .. }
                    | CompEvent::WindowGeometryChanged { .. } => {}
                }
            }));
            self.sync_menubar_focus_from_comp();
        } else if let Some(hyprland) = &self.0.hyprland {
            let weak = Rc::downgrade(&self.0);
            hyprland.watch(
                Rc::new(move || {
                    if let Some(inner) = weak.upgrade() {
                        let bars = Bars(inner);
                        bars.refresh_workspaces();
                        bars.refresh();
                    }
                }),
                &sources::WORKSPACE_EVENTS,
            );
            let weak_focus = Rc::downgrade(&self.0);
            hyprland.watch(
                Rc::new(move || {
                    if let Some(inner) = weak_focus.upgrade()
                        && let Some(hypr) = inner.hyprland.as_ref()
                    {
                        let (app_id, xid, pid) = read_active_window(hypr);
                        inner.menubar.set_focus_with_pid(app_id, xid, pid);
                    }
                }),
                &["activewindow", "activewindowv2", "closewindow"],
            );
            let (app_id, xid, pid) = read_active_window(hyprland);
            self.0.menubar.set_focus_with_pid(app_id, xid, pid);
        }
    }

    /// Follow every source that changes what the bars show: `neodesk-comp` (or Hyprland), clock, BlueZ, NM.
    fn follow_sources(&self) {
        self.follow_compositor();
        let weak = Rc::downgrade(&self.0);
        sources::watch_minutes(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                if let Some(now) = now() {
                    inner.state.borrow_mut().now = Some(now);
                }
                Bars(inner).refresh();
            }
        }));
        let weak = Rc::downgrade(&self.0);
        self.0.bluez.listeners.add(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                let state = inner.bluez.state();
                inner.state.borrow_mut().bluetooth = state;
                Bars(inner).refresh();
            }
        }));
        let weak = Rc::downgrade(&self.0);
        self.0.notifications.listeners.add(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                let state = inner.notifications.current();
                inner.state.borrow_mut().notifications = state;
                Bars(inner).refresh();
            }
        }));
        if let Some(network) = &self.0.network {
            let weak = Rc::downgrade(&self.0);
            let coalesce = Coalesce::new(Rc::new(move || {
                if let Some(inner) = weak.upgrade() {
                    let state = inner.network.as_ref().map_or_else(NetworkState::offline, |n| nm::network_state(n));
                    inner.state.borrow_mut().network = state;
                    Bars(inner).refresh();
                }
            }));
            network.listen(Rc::new(move |event| {
                let shown = match event {
                    Event::Manager(props) => {
                        props.iter().any(|p| matches!(p.as_str(), "PrimaryConnection" | "State" | "ActiveConnections"))
                    }
                    // the status icon's fan follows the signal of the network in use (docs/native/bar-icons.md)
                    Event::Device(_, props) => props.iter().any(|p| p == "ActiveAccessPoint"),
                    Event::AccessPoint(_, props) => props.iter().any(|p| p == "Strength"),
                    Event::DeviceState(..) => true,
                    _ => false,
                };
                if shown {
                    coalesce.poke();
                }
            }));
        }
    }

    /// What the bars' items do.
    fn wiring(&self, settings: &BarConfig) -> Wiring {
        let weak = Rc::downgrade(&self.0);
        let open: window::OpenFlyout =
            Rc::new(move |item, anchor| weak.upgrade().is_some_and(|inner| Bars(inner).open_flyout(item, anchor)));
        let weak = Rc::downgrade(&self.0);
        Wiring {
            commands: Commands::of(settings),
            switch_to: Rc::new(move |monitor, workspace| {
                if let Some(inner) = weak.upgrade() {
                    if let Some(comp) = inner.neodesk_comp.as_ref() {
                        let _ = comp.backend().switch_workspace_on(&workspace.to_string(), Some(monitor));
                    } else if let Some(hyprland) = inner.hyprland.as_ref() {
                        hyprland.switch_to(workspace);
                    }
                }
            }),
            run: Rc::new(window::run_command),
            previews: self.0.previews.clone(),
            flyout: Some(open),
            close_flyout: Some(Rc::new({
                let weak = Rc::downgrade(&self.0);
                move || {
                    if let Some(inner) = weak.upgrade() {
                        let bars = Bars(inner);
                        let was_open = bars.open_item().is_some();
                        bars.close_flyout();
                        return was_open;
                    }
                    false
                }
            })),
            toggle_menubar: Some(Rc::new({
                let weak = Rc::downgrade(&self.0);
                move || {
                    if let Some(inner) = weak.upgrade() {
                        let _ = inner.menubar.toggle();
                    }
                }
            })),
            browse: Rc::new(Browse::default()),
        }
    }

    /// Call the battery's refresh when UPower reports a change, and every minute in any case.
    fn watch_battery(&self, bus: Option<&Connection>) {
        let weak = Rc::downgrade(&self.0);
        let coalesce = Coalesce::new(Rc::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.state.borrow_mut().battery = battery::read(std::path::Path::new(battery::POWER_SUPPLY));
                Bars(inner).refresh();
            }
        }));
        if let Some(bus) = bus {
            let poke = coalesce.clone();
            let subscription = dbus::subscribe(
                bus,
                dbus::rule(None, Some(dbus::PROPERTIES), Some("PropertiesChanged"), Some(UPOWER_DISPLAY)),
                move |_| poke.poke(),
                || {},
            );
            self.0.subscriptions.borrow_mut().push(subscription);
            for signal in ["DeviceAdded", "DeviceRemoved"] {
                let poke = coalesce.clone();
                let sub = dbus::subscribe(
                    bus,
                    dbus::rule(None, Some("org.freedesktop.UPower"), Some(signal), Some("/org/freedesktop/UPower")),
                    move |_| poke.poke(),
                    || {},
                );
                self.0.subscriptions.borrow_mut().push(sub);
            }
        }
        glib::timeout_add_local(BATTERY_REFRESH, move || {
            coalesce.poke();
            glib::ControlFlow::Continue
        });
    }

    /// Put a bar on every monitor.
    pub fn show(&self) {
        self.sync();
    }

    /// The bars, by connector.
    #[must_use]
    pub fn bars(&self) -> HashMap<String, Bar> {
        self.0.bars.borrow().clone()
    }

    /// The state the bars show.
    #[must_use]
    pub fn state(&self) -> State {
        self.0.state.borrow().clone()
    }

    /// One bar per monitor: add bars for new monitors, drop those of monitors that went away.
    pub fn sync(&self) {
        if let Some(previews) = &self.0.previews {
            previews.set_scale(sharpest_scale(&self.0.display));
        }
        let mut present: HashMap<String, gdk::Monitor> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for index in 0..self.0.monitors.n_items() {
            let Some(monitor) = self.0.monitors.item(index).and_downcast::<gdk::Monitor>() else { continue };
            match monitor.connector() {
                Some(connector) if !connector.is_empty() => {
                    order.push(connector.to_string());
                    present.insert(connector.to_string(), monitor);
                }
                _ => {
                    // GTK lists a new monitor before it knows its name: wait for it
                    if self.0.waiting.borrow_mut().insert(monitor.clone()) {
                        let weak = Rc::downgrade(&self.0);
                        monitor.connect_connector_notify(move |monitor| {
                            if let Some(inner) = weak.upgrade() {
                                inner.waiting.borrow_mut().remove(monitor);
                                Bars(inner).sync();
                            }
                        });
                    }
                }
            }
        }
        let gone: Vec<String> =
            self.0.bars.borrow().keys().filter(|name| !present.contains_key(*name)).cloned().collect();
        let added = order.iter().any(|name| !self.0.bars.borrow().contains_key(name));
        let topology_changed = !gone.is_empty() || added;
        if topology_changed {
            self.refresh_workspaces();
        }
        for name in gone {
            self.0.menubar.detach_monitor(&name);
            let bar = self.0.bars.borrow_mut().remove(&name);
            if let Some(bar) = bar {
                bar.close();
            }
        }
        let Some(wiring) = self.0.wiring.borrow().clone() else { return };
        let (menu_avail, menu_open, focused_monitor) = self.0.menubar.state_with_monitor();
        for name in order {
            if self.0.bars.borrow().contains_key(&name) {
                continue;
            }
            let Some(monitor) = present.get(&name) else { continue };
            let bar = Bar::new(monitor, &name, &wiring);
            bar.update(&self.0.state.borrow());
            let on_this_monitor = focused_monitor.as_deref().is_none_or(|m| m == name);
            bar.set_menubar_indicator(menu_avail && on_this_monitor, menu_open && on_this_monitor);
            if let Some(right) = bar.tray().parent().and_downcast::<gtk4::Box>() {
                self.0.privacy.attach(&right);
                self.0.recording.attach(&right); // first on the right, as macOS shows it
            }
            self.0.tray.widgets(bar.tray());
            bar.show();
            self.0.menubar.attach_monitor(&name, monitor);
            self.0.bars.borrow_mut().insert(name, bar);
        }
        if topology_changed {
            self.refresh();
        }
    }

    fn sync_menubar_focus_from_comp(&self) {
        let Some(comp) = &self.0.neodesk_comp else { return };
        match comp.active_window() {
            Ok(Some(win)) => {
                let app_id = (!win.wm_class.is_empty()).then_some(win.wm_class);
                let monitor = (!win.monitor.is_empty()).then_some(win.monitor);
                self.0.menubar.set_focus_with_context(app_id, None, win.pid, monitor);
            }
            Ok(None) => {
                self.0.menubar.set_focus_with_context(None, None, None, None);
            }
            Err(_) => {}
        }
    }

    fn refresh_workspaces(&self) {
        self.refresh_workspaces_hint(None);
    }

    fn refresh_workspaces_hint(&self, hint_workspace: Option<&str>) {
        let previous = self.0.state.borrow().workspaces.clone();
        let updated = if let Some(comp) = self.0.neodesk_comp.as_ref() {
            read_neodesk_workspaces_or_hint(comp, &previous, hint_workspace)
        } else if let Some(hyprland) = self.0.hyprland.as_ref() {
            read_workspaces(hyprland, &previous)
        } else {
            return;
        };
        self.0.state.borrow_mut().workspaces = updated;
    }

    /// New `[bar]` settings, at once: the click commands and the thumbnails (the items and look are fixed).
    pub fn apply_settings(&self, settings: &BarConfig) {
        self.apply_bar_and_previews(settings, thumbnails::options_of(settings, &self.0.home));
    }

    /// Apply full [`Config`] updates live: click commands plus workspace thumbnail backdrops synced to `[wallpaper]`
    /// and `[appearance].theme`.
    pub fn apply_config(&self, config: &Config) {
        self.0.menubar.set_reduced_motion(config.appearance.animations != "full");
        self.apply_bar_and_previews(&config.bar, thumbnails::options_of_config(config, &self.0.home));
    }

    fn apply_bar_and_previews(&self, settings: &BarConfig, preview_options: thumbnails::Options) {
        self.0.settings.replace(settings.clone());
        let commands = Commands::of(settings);
        if let Some(wiring) = self.0.wiring.borrow_mut().as_mut() {
            wiring.commands = commands.clone();
        }
        for bar in self.0.bars.borrow().values() {
            bar.set_commands(commands.clone());
        }
        if let Some(previews) = &self.0.previews {
            previews.use_options(preview_options);
        }
    }

    /// Open `item`'s built-in flyout under it, or close it when it is already open; false when it has none.
    ///
    /// As Waybar's menus did: a second click on the item closes its flyout, a click on another item swaps them.
    #[allow(clippy::must_use_candidate)] // the click that opens a flyout has nothing to do with the answer
    pub fn open_flyout(&self, item: &str, anchor: Anchor) -> bool {
        if !FLYOUT_ITEMS.contains(&item) || (item == "network" && self.0.network.is_none()) {
            return false;
        }
        let was_open = self.open_item();
        self.close_flyout();
        if was_open.as_deref() == Some(item) {
            return true;
        }
        let anchor = Some(anchor);
        let flyout = match item {
            "clock" => Flyout::Clock(ClockFlyout::new(self.0.timedate.clone(), anchor, clock::system_now())),
            "volume" => {
                let Some(volume) = self.0.volume.borrow().clone() else { return false };
                Flyout::Sound(SoundFlyout::new(volume, anchor))
            }
            "battery" => {
                Flyout::Battery(BatteryFlyout::new(Rc::clone(&self.0.power), Rc::clone(&self.0.keep_awake), anchor))
            }
            "bluetooth" => Flyout::Bluetooth(BluetoothFlyout::new(&self.0.bluez, anchor)),
            "notifications" => {
                Flyout::Notifications(NotificationsFlyout::new(Rc::clone(&self.0.notifications), anchor))
            }
            _ => {
                let Some(network) = self.0.network.clone() else { return false };
                Flyout::Network(NetworkFlyout::new(network, anchor, self.0.network_notify.clone(), None))
            }
        };
        self.0.flyout_item.replace(Some(item.to_owned()));
        self.0.flyout.replace(Some(flyout.clone()));
        match flyout {
            Flyout::Clock(clock) => clock.open(),
            Flyout::Sound(sound) => sound.open(),
            Flyout::Battery(power) => power.open(),
            Flyout::Bluetooth(bluetooth) => bluetooth.open(),
            Flyout::Network(network) => network.open(),
            Flyout::Notifications(notifications) => notifications.open(),
        }
        true
    }

    fn menus(&self) -> Vec<Closable> {
        self.0.flyout.borrow().as_ref().map_or_default(Flyout::menus)
    }

    /// The item whose flyout (or a follow-up of it) is on screen.
    #[must_use]
    pub fn open_item(&self) -> Option<String> {
        if self.menus().iter().any(Closable::is_open) { self.0.flyout_item.borrow().clone() } else { None }
    }

    /// The open flyout.
    #[must_use]
    pub fn flyout(&self) -> Option<Flyout> {
        self.0.flyout.borrow().clone()
    }

    /// Close the open flyout and its follow-ups.
    pub fn close_flyout(&self) {
        if let Some(Flyout::Network(network)) = self.0.flyout.borrow().clone() {
            network.close();
            return;
        }
        for menu in self.menus() {
            menu.close();
        }
    }

    fn refresh(&self) {
        let state = self.0.state.borrow().clone();
        for bar in self.0.bars.borrow().values() {
            bar.update(&state);
        }
    }

    fn volume_changed(&self) {
        let Some(volume) = self.0.volume.borrow().clone() else { return };
        {
            let mut state = self.0.state.borrow_mut();
            state.volume = volume.state.get();
            state.output = volume.default(audio::SINK).map_or_default(|d| d.description);
        }
        self.refresh();
    }

    /// The display the bars are on.
    #[must_use]
    pub fn display(&self) -> &gdk::Display {
        &self.0.display
    }
}

/// The workspaces from `neodesk-comp`, falling back to `previous` on transient IPC failure.
fn read_neodesk_workspaces(comp: &NeoDeskClient, previous: &Workspaces) -> Workspaces {
    read_neodesk_workspaces_or_hint(comp, previous, None)
}

fn read_neodesk_workspaces_or_hint(
    comp: &NeoDeskClient,
    previous: &Workspaces,
    hint_workspace: Option<&str>,
) -> Workspaces {
    let Ok((list, active_name)) = comp.workspaces() else {
        let mut fallback = previous.clone();
        if let Some(raw) = hint_workspace
            && let Ok(id) = raw.trim().parse::<i64>()
            && id > 0
        {
            if !fallback.all.iter().any(|w| w.id == id) {
                let monitor = fallback.active.keys().next().cloned().unwrap_or_default();
                fallback.all.push(Workspace { id, name: id.to_string(), monitor, urgent: false });
                fallback.all.sort_by_key(|w| w.id);
            }
            if fallback.active.len() == 1
                && let Some(val) = fallback.active.values_mut().next()
            {
                *val = id;
            }
        }
        return fallback;
    };
    let mut all = Vec::with_capacity(list.len());
    let mut active = HashMap::new();
    for ws in list {
        if ws.id > 0 {
            if !ws.monitor.is_empty() && (ws.active || ws.name == active_name) {
                active.insert(ws.monitor.clone(), ws.id);
            }
            all.push(Workspace { id: ws.id, name: ws.name, monitor: ws.monitor, urgent: ws.urgent });
        }
    }
    Workspaces { all, active }
}

/// The workspaces now: none when Hyprland's socket failed, `previous` when its answer could not be read.
fn read_workspaces(hyprland: &Hyprland, previous: &Workspaces) -> Workspaces {
    match hyprland.workspaces() {
        Ok(workspaces) => workspaces,
        Err(err) => {
            log::warn(&format!("could not ask Hyprland for its workspaces\n{err}"));
            if err.io { Workspaces::default() } else { previous.clone() }
        }
    }
}

/// Active window class, optional X11 window ID, and Unix PID from `j/activewindow` (called only on focus events).
fn read_active_window(hyprland: &Hyprland) -> (Option<String>, Option<u32>, Option<u32>) {
    let Ok(raw) = hyprland.request("j/activewindow") else {
        return (None, None, None);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return (None, None, None);
    };
    let class = val.get("class").and_then(serde_json::Value::as_str).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
    let xid = val
        .get("address")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|hex| u32::from_str_radix(hex, 16).ok());
    let pid = val.get("pid").and_then(serde_json::Value::as_u64).and_then(|p| u32::try_from(p).ok());
    (class, xid, pid)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::thread;

    use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply, WireWorkspace};

    use super::*;

    #[test]
    fn read_neodesk_workspaces_maps_each_monitor_and_preserves_previous_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let control = dir.path().join("control.sock");
        let listener = UnixListener::bind(&control).unwrap();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
            let reply = Reply::Workspaces {
                workspaces: vec![
                    WireWorkspace {
                        id: 1,
                        name: "1".into(),
                        monitor: "eDP-1".into(),
                        windows: 1,
                        active: true,
                        urgent: false,
                    },
                    WireWorkspace {
                        id: 2,
                        name: "2".into(),
                        monitor: "DP-3".into(),
                        windows: 0,
                        active: true,
                        urgent: false,
                    },
                    WireWorkspace {
                        id: 3,
                        name: "3".into(),
                        monitor: String::new(),
                        windows: 2,
                        active: false,
                        urgent: true,
                    },
                    WireWorkspace {
                        id: 4,
                        name: "4".into(),
                        monitor: "DP-1".into(),
                        windows: 0,
                        active: true,
                        urgent: false,
                    },
                ],
                active: "1".into(),
            };
            writeln!(stream, "{}", serde_json::to_string(&reply).unwrap()).unwrap();
        });

        let client = NeoDeskClient::new(NeoDeskComp::new(&control), "test");
        let parsed = read_neodesk_workspaces(&client, &Workspaces::default());
        server.join().unwrap();

        assert_eq!(parsed.all_sorted().iter().map(|w| w.id).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(parsed.active.get("eDP-1"), Some(&1));
        assert_eq!(parsed.active.get("DP-3"), Some(&2));
        assert_eq!(parsed.active.get("DP-1"), Some(&4));
        assert!(parsed.shown_on_other("eDP-1", 2));
        assert!(parsed.shown_on_other("eDP-1", 4));
        assert!(!parsed.shown_on_other("eDP-1", 1));
        assert!(!parsed.shown_on_other("eDP-1", 3), "background parked workspace is not active on another monitor");
        assert!(parsed.all_sorted().iter().find(|w| w.id == 3).is_some_and(|w| w.urgent));

        // Socket gone: transient IPC failure preserves the last known workspaces, and with an explicit
        // workspace event hint still surfaces the newly switched workspace on a single-monitor setup.
        let offline = NeoDeskClient::new(NeoDeskComp::new(dir.path().join("missing.sock")), "test");
        assert_eq!(read_neodesk_workspaces(&offline, &parsed), parsed);
        let single_mon = Workspaces {
            all: vec![Workspace { id: 1, name: "1".into(), monitor: "eDP-1".into(), urgent: false }],
            active: HashMap::from([("eDP-1".into(), 1)]),
        };
        let hinted = read_neodesk_workspaces_or_hint(&offline, &single_mon, Some("2"));
        assert_eq!(hinted.all_sorted().iter().map(|w| w.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(hinted.active.get("eDP-1"), Some(&2));
    }
}
