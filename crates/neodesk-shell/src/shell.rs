// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Every resident surface, created once, and the requests that drive them.
//!
//! The warm socket answers every request here: `ping`, `stats`, `theme`, `dock`, `launcher`, `all-apps`, `settings`,
//! `osd`, `power-menu`, `switcher` and `screenshot`.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::compositor::hyprland_settings::{Bind, Store};
use neodesk_core::config::{self, Config, Value as ConfigValue};
use neodesk_core::desktop_entries::App;
use neodesk_core::ipc::{self, Handler};
use neodesk_core::paths::XdgDirs;
use neodesk_core::session::{self, Ending};
use neodesk_core::theme::model;
use neodesk_core::{launching, pyvalue};
use neodesk_services::compositor::Outputs;
use neodesk_services::idle::PowerButtonAction;
use neodesk_services::power_actions;
use serde_json::{Map, Value, json};

use crate::all_apps::sheet::{self, AllApps};
use crate::apps::Apps;
use crate::clipboard::ClipboardOverlay;
use crate::cluster::ClusterSurface;
use crate::colour_picker::ColourPicker;
use crate::config_watch::Follow;
use crate::device_manager::DeviceManager;
use crate::dock::pins::Roles;
use crate::dock::window::{self as dock_window, Dock};
use crate::drive_share::DriveShareSurface;
use crate::drives::DriveManager;
use crate::emoji::EmojiPicker;
use crate::help_overlay::HelpOverlay;
use crate::idle::IdleManager;
use crate::keyboard::OnScreenKeyboard;
use crate::latency::{self, Latency};
use crate::launcher::window::Launcher;
use crate::media::MediaManager;
use crate::night_light::NightLightManager;
use crate::not_responding;
use crate::notifications::NotificationDaemon;
use crate::osd::actions as osd_actions;
use crate::osd::card::Osd;
use crate::overview::WorkspaceOverview;
use crate::packages;
use crate::polkit::PolkitAgent;
use crate::power_menu::window::PowerMenu;
use crate::reminders::ReminderScheduler;
use crate::screensaver::ScreenSaver;
use crate::screenshot::{self, Screenshots};
use crate::session_end::SessionEnd;
use crate::settings::window::{Hooks, Settings};
use crate::snap::SnapZones;
use crate::switcher::model::{VIEWS, View};
use crate::switcher::window::{self as switcher_window, Switcher};
use crate::task_manager::{Tab as TaskManagerTab, TaskManager};
use crate::ui::prompt::Prompt;
use crate::ui::style::{NoDisplay, Stylesheet};
use crate::ui::warmup;
use crate::wallpaper::Wallpaper;

/// What `ping` reports as the version (the Python package's, which both implementations share).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The dock key: a tap of Super opens the dock.
pub const WAKE_KEYS: &str = "SUPER + SUPER_L";
/// What the dock key runs.
pub const WAKE_COMMAND: &str = "neodesk dock toggle";
/// Earlier versions bound the tap to only wake the orb.
pub const OLD_WAKE_COMMAND: &str = "neodesk dock wake";

/// Make Hyprland's key bindings match the `[dock] wake_key` setting; returns whether they changed.
///
/// # Errors
/// The bindings could not be saved, or Hyprland did not reload.
pub fn apply_wake_key(hypr: &mut Store, key: &str) -> Result<bool, String> {
    let wake = Bind { keys: WAKE_KEYS.to_owned(), command: WAKE_COMMAND.to_owned(), release: true };
    let others: Vec<Bind> = hypr
        .settings
        .binds
        .iter()
        .filter(|b| b.command != OLD_WAKE_COMMAND && b.command != WAKE_COMMAND)
        .cloned()
        .collect();
    let mut wanted = others;
    if key == "super-tap" {
        wanted.push(wake);
    }
    if screenshot::keys::same(&wanted, &hypr.settings.binds) {
        return Ok(false); // the same bindings (the screenshot keys may come first): nothing to reload
    }
    hypr.set_binds(wanted).map_err(|err| err.to_string())?;
    hypr.reload().map_err(|err| err.to_string())?;
    Ok(true)
}

/// Bind NeoDesk's own keys through `hypr` (the one store of NeoDesk's Hyprland settings): the dock key as `key`
/// asks ([`apply_wake_key`]), the screenshot keys ([`screenshot::keys`]) and Super+M, which minimises the focused
/// window into the dock ([`crate::dock::keys`]); a failure is logged, and that key does nothing.
pub fn bind_own_keys(hypr: &mut Store, key: &str) {
    if let Err(err) = apply_wake_key(hypr, key) {
        glib::g_warning!(
            "neodesk-shell",
            "could not bind the dock key in Hyprland; tapping Super will not open the dock: {err}"
        );
    }
    if let Err(err) = screenshot::keys::apply(hypr) {
        glib::g_warning!("neodesk-shell", "could not bind the screenshot keys in Hyprland: {err}");
    }
    if let Err(err) = crate::dock::keys::apply(hypr) {
        glib::g_warning!("neodesk-shell", "could not bind Super+M (minimise into the dock) in Hyprland: {err}");
    }
    if let Err(err) = crate::clipboard::keys::apply(hypr) {
        glib::g_warning!("neodesk-shell", "could not bind Super+Shift+V (clipboard history) in Hyprland: {err}");
    }
    if let Err(err) = crate::snap::keys::apply(hypr) {
        glib::g_warning!("neodesk-shell", "could not bind Super+Alt+S (window snap zones) in Hyprland: {err}");
    }
    if let Err(err) = crate::keyboard::keys::apply(hypr) {
        glib::g_warning!("neodesk-shell", "could not bind Super+Ctrl+K (on-screen keyboard) in Hyprland: {err}");
    }
}

fn text_arg(args: &Map<String, Value>, key: &str) -> String {
    args.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Show the open windows in `dock`. Returns the connection to NeoDesk's own compositor, if the session runs on it.
fn follow_dock_windows(
    dock: &Dock,
    hyprland: Option<&neodesk_services::compositor::Hyprland>,
) -> Option<neodesk_services::compositor::NeoDeskClient> {
    let comp = neodesk_services::compositor::NeoDeskClient::of_session("dock running apps will not update live");
    if let Some(comp) = &comp {
        dock.follow_neodesk_comp(comp);
    } else if let Some(hyprland) = hyprland {
        dock.follow_windows(hyprland); // the open apps, and windows asked to be minimised
    }
    comp
}

fn set_surface_animations(launcher: &Launcher, snap: &SnapZones, osd: Option<&Osd>, full: bool) {
    launcher.set_animated(full);
    snap.set_animated(full);
    if let Some(osd) = osd {
        osd.set_animated(full);
    }
}

/// What the dock needs: starting apps, the installed apps and its pins, who windows belong to, and the compositor.
fn dock_env(dirs: &XdgDirs, dock: &Rc<RefCell<Option<Dock>>>, apps: &Apps) -> dock_window::Env {
    let config_home = dirs.clone();
    let pinning = Rc::downgrade(dock);
    let (pin_dirs, pin_apps) = (dirs.clone(), apps.clone());
    dock_window::Env {
        dirs: dirs.clone(),
        launch: Rc::new(launch_app),
        installed: Rc::new({
            let apps = apps.clone();
            move || apps.current().installed.clone()
        }),
        resolve: Rc::new(move |settings, apps| resolve_pins(settings, apps, &config_home)),
        on_pins_changed: Rc::new(move |pinned| {
            let Some(dock) = pinning.upgrade().and_then(|cell| cell.borrow().clone()) else { return };
            let settings = config::load(&pin_dirs.config_file())
                .and_then(|c| c.with_value("dock", "pinned", &ConfigValue::List(pinned)))
                .map(|c| c.dock);
            match settings {
                Ok(settings) => dock.set_pins(&resolve_pins(&settings, &pin_apps.current().installed, &pin_dirs)),
                Err(err) => glib::g_warning!("neodesk-shell", "the dock keeps its pins: {err}"),
            }
        }),
        apps: Rc::new({
            let apps = apps.clone();
            move || apps.current()
        }),
        compositor: Rc::new(switcher_window::compositor()),
    }
}

fn resolve_pins(settings: &config::DockConfig, apps: &[App], dirs: &XdgDirs) -> Vec<App> {
    Roles { apps, config_home: &dirs.config_home }.resolve(&settings.pinned)
}

struct Surfaces {
    latency: Latency,
    stylesheet: RefCell<Stylesheet>,
    wallpaper: Wallpaper,
    screensaver: ScreenSaver,
    launcher: Launcher,
    /// The key OSD (None: no session or system bus to reach the services through).
    osd: Option<Osd>,
    /// Native desktop notification daemon & frosted-glass toast stack (None without session bus).
    notifications: Option<NotificationDaemon>,
    /// Resident reminders due-alert poller and background calendar sync (`H269`).
    reminders: ReminderScheduler,
    /// Native Polkit authentication agent (None without system bus).
    _polkit: Option<PolkitAgent>,
    /// Native `UDisks2` removable-media CLI/eject manager (None without system bus).
    media: Option<MediaManager>,
    /// Resident OS-wide drive automounter, persistent drive-letter sync & Windows `AutoPlay` toast manager.
    drives: DriveManager,
    /// Native session idle manager (`ext-idle-notify-v1` + `systemd-logind`).
    idle: IdleManager,
    /// Native Wayland Night Light manager (`wlr-gamma-control-unstable-v1`).
    _night_light: NightLightManager,
    power_menu: PowerMenu,
    /// Has every app close before the session ends.
    session_end: SessionEnd,
    switcher: Switcher,
    /// Screenshots and recording (None, with a warning, when its worker could not start).
    screenshots: Option<Screenshots>,
    /// Native Clipboard History watcher & overlay (None, with a warning, if its store could not open).
    clipboard: Option<ClipboardOverlay>,
    /// Native Screen Colour Picker overlay (reuses `screenshots`' `wlr-screencopy` client).
    colour_picker: ColourPicker,
    dock: Dock,
    /// Synchronized secondary Dock instances for multi-monitor placement (`H77`), keyed by output connector.
    extra_docks: RefCell<HashMap<String, Dock>>,
    /// Display handle & live theme/sight references used when spawning/updating multi-monitor docks.
    display: gtk::gdk::Display,
    theme: RefCell<model::Theme>,
    sight: neodesk_services::compositor::sight::Sight,
    apps: Apps,
    applied: RefCell<Config>,
    /// The prompt Settings' agents and its keep-or-revert question ask with, and the one about an app that hangs.
    prompt: Prompt,
    /// Settings' overlay (made once the desktop is up, or by the first request for it or question).
    settings: OnceCell<Option<Settings>>,
    /// Settings' thread, with its backends and agents (started with the process).
    settings_thread: Option<crate::settings::Thread>,
    /// Built-in Task Manager overlay (created on first request, ticks only while open).
    task_manager: OnceCell<TaskManager>,
    /// Native frosted-glass Windows-style Device Manager (`neodesk devices`, `H237`).
    device_manager: OnceCell<DeviceManager>,
    /// Native full-screen Workspace Overview (created lazily on first request).
    overview: OnceCell<WorkspaceOverview>,
    /// Native Emoji & Symbol Picker overlay (created lazily on first request).
    emoji: OnceCell<EmojiPicker>,
    /// Native Keyboard Shortcuts & Help Overlay (`Super+/` / `Super+F1`, created lazily on first request).
    help_overlay: OnceCell<HelpOverlay>,
    /// Native On-Screen Keyboard (`zwp_virtual_keyboard_v1`, created lazily on first request).
    keyboard: OnceCell<OnScreenKeyboard>,
    /// Native Thunderbolt / USB-C Target Drive Share surface (`neodesk drive-share`, `H178`).
    drive_share: OnceCell<DriveShareSurface>,
    /// Native Thunderbolt Daisy-Chain Supercomputer Cluster surface (`neodesk cluster`, `H188`).
    cluster: OnceCell<ClusterSurface>,
    /// Visual frosted-glass Window Snap Zones overlay (`Super+Alt+S`, `neodesk snap`).
    snap: SnapZones,
    /// Shared active monitor tracker for lazily constructed surfaces.
    outputs: Option<Outputs>,
    /// XDG directories needed when lazily constructing surfaces.
    dirs: XdgDirs,
}

/// The desktop process: its surfaces and its socket.
pub struct Shell {
    _surfaces: Rc<Surfaces>,
    handlers: HashMap<String, Handler>,
    _follow: Option<Follow>,
    /// The dock, as All applications reaches it (its callbacks hold it weakly: it lives as long as the shell).
    _dock: Rc<RefCell<Option<Dock>>>,
}

/// The view (None: the one used last) and preview seconds (None: a normal opening) a `switcher` request asks for.
/// The program that checks the administrator's password. Only a test build takes another one (`NEODESK_POLKIT_HELPER`):
/// it gets the password.
fn password_check() -> PathBuf {
    let of_the_test = if cfg!(debug_assertions) { std::env::var_os("NEODESK_POLKIT_HELPER") } else { None };
    of_the_test.map_or_else(neodesk_services::polkit::default_helper_path, PathBuf::from)
}

fn switcher_args(args: &Map<String, Value>) -> Result<(Option<View>, Option<f64>), String> {
    let view = match args.get("view") {
        Some(Value::String(view)) if !view.is_empty() => Some(View::named(view).ok_or_else(|| {
            let names: Vec<&str> = VIEWS.iter().map(|v| v.name()).collect();
            format!("switcher: unknown view {} ({})", neodesk_core::pyrepr::string(view), names.join(", "))
        })?),
        _ => None,
    };
    let preview = match args.get("preview") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.as_f64().is_some_and(|s| s > 0.0) => n.as_f64(),
        Some(other) => {
            return Err(format!(
                "switcher: preview must be a number of seconds above 0, not {}",
                neodesk_core::pyrepr::json(other)
            ));
        }
    };
    Ok((view, preview))
}

impl Shell {
    /// The key OSD, its players on the session bus (None, with a warning, when there is none; the lights reach the
    /// system bus when a key needs it).
    fn osd(display: &gtk::gdk::Display) -> Option<Osd> {
        match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            Ok(session) => Some(Osd::new(display, osd_actions::system_lights(), session)),
            Err(err) => {
                glib::g_warning!("neodesk-shell", "the key OSD is not available: {}", err.message());
                None
            }
        }
    }

    /// Native desktop notification daemon (`org.freedesktop.Notifications` + `org.neodesk.Notifications`).
    fn notifications(display: &gtk::gdk::Display, config: config::NotificationsConfig) -> Option<NotificationDaemon> {
        match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .and_then(|session| NotificationDaemon::start(display, session, config))
        {
            Ok(daemon) => Some(daemon),
            Err(err) => {
                glib::g_warning!("neodesk-shell", "notifications are not available: {}", err.message());
                None
            }
        }
    }

    /// Native Polkit authentication agent (`org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus).
    fn polkit() -> Option<PolkitAgent> {
        let system = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
        match PolkitAgent::start(system, password_check()) {
            Ok(agent) => Some(agent),
            Err(err) => {
                glib::g_warning!("neodesk-shell", "polkit authentication agent is not available: {}", err.message());
                None
            }
        }
    }

    /// Create and show the resident surfaces; Settings starts once they are up.
    ///
    /// # Errors
    /// There is no display.
    #[allow(clippy::too_many_lines)] // constructs resident desktop surfaces once
    pub fn new(dirs: &XdgDirs, display: &gtk::gdk::Display) -> Result<Self, NoDisplay> {
        let cfg = Self::load_config(dirs);
        // Settings' thread next, off the main loop: its agents answer NetworkManager and BlueZ from the start, as
        // the Python host's did, and it binds the dock key with the Hyprland settings its pages change (one store);
        // its overlay waits for the start-up queue (or a request).
        let settings_thread = crate::settings::Thread::start(dirs, &cfg.dock.wake_key)
            .map_err(|err| glib::g_critical!("neodesk-shell", "Settings is not available: {err}"))
            .ok();
        let latency = Latency::default();
        let apps = Apps::new(); // read once here, again on a worker when they change; every surface shares them
        let theme =
            model::builtin(&cfg.appearance.theme).or_else(|_| model::builtin("slate")).map_err(|_| NoDisplay)?;
        let stylesheet = Stylesheet::new(theme.clone(), cfg.appearance.clone())?;
        crate::trace::startup("stylesheet");
        neodesk_services::theming::use_theme(theme.clone()); // the recreated surfaces (the key OSD) in the theme
        let osd = Self::osd(display);
        crate::trace::startup("key OSD made");
        let notifications = Self::notifications(display, cfg.notifications.clone());
        crate::trace::startup("notifications daemon started");
        let reminders = ReminderScheduler::start(notifications.clone());
        let polkit = Self::polkit();
        crate::trace::startup("polkit agent started");
        let media = MediaManager::start();
        let drives = DriveManager::start(dirs, notifications.clone());
        let session_end = SessionEnd::new(&apps);
        let ends = session_end.clone();
        let power_menu = PowerMenu::new(display, move |action| match action.ending() {
            Some(ending) => ends.begin(ending),
            None => power_actions::run(action),
        });
        crate::trace::startup("power menu made");
        let switcher = Switcher::new(display, Box::new(switcher_window::compositor()), dirs.state_dir(), apps.clone());
        crate::trace::startup("switcher made");
        let screenshots = Screenshots::new(dirs, latency.clone(), &cfg.screenshots.sound)
            .map_err(|err| glib::g_warning!("neodesk-shell", "screenshots are not available: {err}"))
            .ok();
        let clipboard = ClipboardOverlay::start(dirs)
            .map_err(|err| glib::g_warning!("neodesk-shell", "clipboard history is not available: {err}"))
            .ok();
        let colour_picker = ColourPicker::new(dirs, screenshots.clone());
        let wallpaper = Wallpaper::new(cfg.wallpaper.clone(), cfg.appearance.theme.clone(), dirs.home.clone(), display);
        wallpaper.sync();
        let screensaver = ScreenSaver::new(cfg.screensaver.clone(), &cfg.appearance.theme, display.clone());
        crate::trace::startup("wallpaper made");
        // one connection to Hyprland's events for the launcher's outputs and what the dock's orb can be seen on
        let hyprland = neodesk_services::compositor::Hyprland::of_session("outputs and fullscreen windows are missed");
        let outputs = hyprland.as_ref().map_or_else(Outputs::follow, |h| Some(Outputs::hyprland(h)));
        let launcher = Launcher::new(dirs.clone(), cfg.search.clone(), outputs.clone(), apps.clone());
        let snap = SnapZones::new(outputs.clone());
        set_surface_animations(&launcher, &snap, osd.as_ref(), cfg.appearance.animations == "full");
        let dock_cell: Rc<RefCell<Option<Dock>>> = Rc::default();
        let sheet = Self::all_apps(dirs, &dock_cell, &apps);
        let dock = Dock::new(
            theme.clone(),
            cfg.dock.clone(),
            cfg.appearance.animations != "full",
            dock_env(dirs, &dock_cell, &apps),
            sheet.clone(),
        );
        dock.set_sheet_radius(cfg.appearance.corner_radius);
        dock_cell.replace(Some(dock.clone()));
        crate::trace::startup("dock made");
        Self::warm_up(osd.as_ref(), &launcher, &sheet, &dock, &switcher, display);
        if let Some(screenshots) = &screenshots {
            warmup::add(screenshots.prepare_steps()); // after the surfaces of the keys pressed most
        }
        warmup::after_all(crate::memory::settle); // start-up's burst (shaders, the icon theme) frees most of its peak
        crate::memory::settle_when_windows_hide();
        dock.set_pins(&resolve_pins(&cfg.dock, &apps.current().installed, dirs));
        dock.follow_installed_apps(&apps);
        let prompt = Prompt::new();
        if let Some(comp) = follow_dock_windows(&dock, hyprland.as_ref()) {
            session_end.follow(&comp);
            not_responding::follow(&comp, &prompt, &apps, &session_end);
        }
        let sight = neodesk_services::compositor::sight::Sight::follow(hyprland);
        dock.follow_sight(sight.clone());
        wallpaper.follow_sight(sight.clone());
        screensaver.follow_sight(sight.clone());
        let idle = IdleManager::start(dirs, &sight);
        crate::trace::startup("idle manager started");
        crate::trace::startup_frame(dock.window(), "the dock");
        dock.show();
        crate::trace::startup("dock shown");
        let surfaces = Rc::new(Surfaces {
            latency,
            stylesheet: RefCell::new(stylesheet),
            wallpaper,
            screensaver,
            launcher,
            osd,
            notifications,
            reminders,
            _polkit: polkit,
            media,
            drives,
            idle,
            _night_light: NightLightManager::start(dirs),
            power_menu,
            session_end,
            switcher,
            screenshots,
            clipboard,
            colour_picker,
            dock,
            extra_docks: RefCell::new(HashMap::new()),
            display: display.clone(),
            theme: RefCell::new(theme),
            sight,
            apps,
            applied: RefCell::new(cfg.clone()),
            prompt,
            settings: OnceCell::new(),
            settings_thread,
            task_manager: OnceCell::new(),
            device_manager: OnceCell::new(),
            overview: OnceCell::new(),
            emoji: OnceCell::new(),
            help_overlay: OnceCell::new(),
            keyboard: OnceCell::new(),
            drive_share: OnceCell::new(),
            cluster: OnceCell::new(),
            snap,
            outputs,
            dirs: dirs.clone(),
        });
        Ok(Self::finish_init(dirs, &cfg.dock.wake_key, surfaces, dock_cell))
    }

    fn finish_init(
        dirs: &XdgDirs,
        wake_key: &str,
        surfaces: Rc<Surfaces>,
        dock_cell: Rc<RefCell<Option<Dock>>>,
    ) -> Self {
        surfaces.wire_launcher_actions();
        surfaces.sync_docks();
        {
            let weak = Rc::downgrade(&surfaces);
            surfaces.display.monitors().connect_items_changed(move |monitors, pos, _removed, added| {
                if let Some(s) = weak.upgrade() {
                    for i in pos..pos + added {
                        if let Some(m) = monitors.item(i).and_downcast::<gtk::gdk::Monitor>()
                            && m.connector().is_none()
                        {
                            let w2 = Rc::downgrade(&s);
                            m.connect_connector_notify(move |_| {
                                if let Some(s2) = w2.upgrade() {
                                    s2.sync_docks();
                                }
                            });
                        }
                    }
                    s.sync_docks();
                }
            });
        }
        surfaces.settings_later();
        let follow = Self::follow_config(dirs, &surfaces);
        if surfaces.settings_thread.is_none() {
            Self::bind_fallback_keys(dirs, wake_key);
        }
        let handlers = surfaces.handlers();
        Self { _surfaces: surfaces, handlers, _follow: follow, _dock: dock_cell }
    }

    fn load_config(dirs: &XdgDirs) -> Config {
        config::load(&dirs.config_file()).unwrap_or_else(|err| {
            // The reference crashed here (and systemd restarted it in a loop); the file is followed, so fixing it
            // applies at once.
            glib::g_warning!("neodesk-shell", "the desktop starts with the default settings: {err}");
            Config::default()
        })
    }

    fn follow_config(dirs: &XdgDirs, surfaces: &Rc<Surfaces>) -> Option<Follow> {
        let weak = Rc::downgrade(surfaces);
        Follow::new(dirs.config_file(), "the desktop process", move |changed| {
            if let Some(surfaces) = weak.upgrade() {
                surfaces.file_changed(changed);
            }
        })
        .map_err(|err| glib::g_warning!("neodesk-shell", "the config file is not followed: {err}"))
        .ok()
    }

    fn bind_fallback_keys(dirs: &XdgDirs, wake_key: &str) {
        // Without Settings' thread nothing else changes Hyprland's settings: the keys are bound from here.
        let mut hypr = Store::new(
            dirs.clone(),
            Box::new(|code| Hyprland::default().eval_lua(code)),
            Box::new(|| Hyprland::default().reload()),
        );
        bind_own_keys(&mut hypr, wake_key);
        crate::trace::startup("dock key bound");
    }

    /// The surfaces get ready in steps, below the socket, input and drawing ([`warmup`]): the key OSD first
    /// (its keys are the ones pressed right after login), then the launcher, the dock's All applications and the
    /// switcher.
    fn warm_up(
        osd: Option<&Osd>,
        launcher: &Launcher,
        sheet: &AllApps,
        dock: &Dock,
        switcher: &Switcher,
        display: &gtk::gdk::Display,
    ) {
        if let Some(osd) = osd.cloned() {
            warmup::add([warmup::named("the key OSD: looks listed", move || osd.prepare())]);
        }
        // The switcher next: opened before its views are drawn ahead it took 114 ms (1 s after start), the others
        // 24 to 71 ms; then the launcher, All applications and the dock's drawing of it.
        let prepared = switcher.clone();
        warmup::add([warmup::named("the switcher: prepared", move || {
            crate::trace::startup("warm-up: the switcher");
            prepared.prepare();
        })]);
        let warm = launcher.clone();
        warmup::add([warmup::named("the launcher: prepared", move || {
            crate::trace::startup("warm-up: the launcher");
            warm.prepare();
        })]);
        warmup::then(|| crate::trace::startup("warm-up: All applications"));
        let scaled = dock.clone();
        warmup::add(sheet.prepare_steps(display, move || scaled.window().scale_factor()));
        warmup::then(|| crate::trace::startup("warm-up: the dock draws All applications"));
        warmup::add(dock.rehearse_sheet());
    }

    fn all_apps(dirs: &XdgDirs, dock: &Rc<RefCell<Option<Dock>>>, apps: &Apps) -> AllApps {
        let (closing, pinning) = (Rc::downgrade(dock), Rc::downgrade(dock));
        let (pin_dirs, pin_apps) = (dirs.clone(), apps.clone());
        AllApps::new(sheet::Env {
            apps: apps.clone(),
            dirs: dirs.clone(),
            launch: Rc::new(launch_app),
            uninstall: Arc::new(|info| packages::uninstall(info, &neodesk_core::helper::run_status)),
            on_pins_changed: Rc::new(move |pinned| {
                let Some(dock) = pinning.upgrade().and_then(|cell| cell.borrow().clone()) else { return };
                let settings = config::load(&pin_dirs.config_file())
                    .and_then(|c| c.with_value("dock", "pinned", &ConfigValue::List(pinned)))
                    .map(|c| c.dock);
                match settings {
                    Ok(settings) => dock.set_pins(&resolve_pins(&settings, &pin_apps.current().installed, &pin_dirs)),
                    Err(err) => glib::g_warning!("neodesk-shell", "the dock keeps its pins: {err}"),
                }
            }),
            close: Rc::new(move || {
                if let Some(dock) = closing.upgrade().and_then(|cell| cell.borrow().clone()) {
                    dock.dismiss_sheet();
                }
            }),
        })
    }

    /// Answer one client of `listener`.
    pub fn serve_one(&self, listener: &UnixListener) {
        let Ok((mut stream, _)) = listener.accept() else { return };
        if stream.set_read_timeout(Some(ipc::CLIENT_TIMEOUT)).is_err() {
            return;
        }
        let raw = match ipc::receive(&mut stream) {
            Ok(raw) => raw,
            Err(err) => return send(stream, &ipc::reply_error(&err.to_string())),
        };
        let request = match ipc::parse_request(&raw) {
            Ok(request) => request,
            Err(err) => return send(stream, &ipc::reply_error(&err.to_string())),
        };
        if latency::is_stale(latency::started_of(&request.args), latency::now()) {
            glib::g_warning!("neodesk-shell", "dropped a stale {} request queued during a stall", request.cmd);
            return send(stream, &ipc::reply_error("stale request dropped"));
        }
        crate::trace::begin(&request.cmd, latency::started_of(&request.args));
        send(stream, &ipc::dispatch(&raw, &self.handlers));
    }
}

fn send(mut stream: std::os::unix::net::UnixStream, reply: &[u8]) {
    use std::io::Write;
    let _ = stream.write_all(reply); // the client gave up waiting: nothing else to tell it
}

fn launch_app(desktop_file: &str) {
    if let Err(err) = launching::launch_app(desktop_file, &mut launching::spawn_here, &[]) {
        glib::g_warning!("neodesk-shell", "{desktop_file} did not start: {err}");
    }
}

impl Surfaces {
    fn restyle(&self, theme: model::Theme, look: Option<config::AppearanceConfig>) {
        if let Some(look) = &look {
            self.dock.set_sheet_radius(look.corner_radius);
            for extra in self.extra_docks.borrow().values() {
                extra.set_sheet_radius(look.corner_radius);
            }
        }
        self.wallpaper.set_theme(theme.key.clone());
        self.screensaver.set_theme(&theme.key);
        self.stylesheet.borrow_mut().set(theme.clone(), look);
        neodesk_services::theming::use_theme(theme.clone());
        self.theme.replace(theme.clone());
        for extra in self.extra_docks.borrow().values() {
            extra.orb().set_theme(theme.clone());
        }
        self.dock.orb().set_theme(theme);
    }

    /// Synchronize primary + secondary Dock instances across all displays selected in `[dock].monitors`.
    fn sync_docks(&self) {
        let monitors = self.display.monitors();
        let connected: Vec<String> = (0..monitors.n_items())
            .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
            .filter_map(|m| m.connector().map(|c| c.to_string()))
            .collect();
        if connected.is_empty() {
            return;
        }
        let primary = crate::ui::layer::primary_connector();
        let cfg = self.applied.borrow().clone();
        let targets = cfg.dock.target_monitors(&connected, primary.as_deref());
        let Some(first) = targets.first() else {
            return;
        };
        self.dock.set_forced_monitor(Some(first.clone()));

        let wanted_extras: Vec<String> = targets.iter().skip(1).cloned().collect();
        let mut extras = self.extra_docks.borrow_mut();
        extras.retain(|conn, dock| {
            if wanted_extras.iter().any(|w| w == conn) {
                true
            } else {
                dock.hide_permanently();
                false
            }
        });
        let installed = self.apps.current().installed.clone();
        let pins = resolve_pins(&cfg.dock, &installed, &self.dirs);
        let theme = self.theme.borrow().clone();
        let reduced = cfg.appearance.animations != "full";
        for conn in wanted_extras {
            if extras.contains_key(&conn) {
                continue;
            }
            let cell: Rc<RefCell<Option<Dock>>> = Rc::default();
            let sheet = Shell::all_apps(&self.dirs, &cell, &self.apps);
            let extra =
                Dock::new(theme.clone(), cfg.dock.clone(), reduced, dock_env(&self.dirs, &cell, &self.apps), sheet);
            extra.set_sheet_radius(cfg.appearance.corner_radius);
            extra.set_forced_monitor(Some(conn.clone()));
            cell.replace(Some(extra.clone()));
            extra.set_pins(&pins);
            extra.follow_installed_apps(&self.apps);
            follow_dock_windows(&extra, None);
            extra.follow_sight(self.sight.clone());
            extra.show();
            extras.insert(conn, extra);
        }
    }

    /// The config file changed (by hand, or another process): apply what differs.
    fn file_changed(&self, changed: Config) {
        if changed == *self.applied.borrow() {
            return; // Settings' own save, already applied
        }
        let previous = self.applied.borrow().clone();
        self.config_changed(&changed);
        if changed.appearance != previous.appearance
            && let Ok(theme) = model::builtin(&changed.appearance.theme)
        {
            self.restyle(theme, Some(changed.appearance));
        }
    }

    /// Follow a changed config (Settings saved it, or the file changed); Settings restyles by itself.
    fn config_changed(&self, changed: &Config) {
        let previous = self.applied.replace(changed.clone());
        if changed.dock != previous.dock {
            let installed = &self.apps.current().installed;
            self.dock.apply_settings(changed.dock.clone(), installed);
            for extra in self.extra_docks.borrow().values() {
                extra.apply_settings(changed.dock.clone(), installed);
            }
            self.sync_docks();
        }
        let full_anim = changed.appearance.animations == "full";
        self.dock.set_reduced_motion(!full_anim); // All applications reads it on opening
        for extra in self.extra_docks.borrow().values() {
            extra.set_reduced_motion(!full_anim);
        }
        if let Some(keyboard) = self.keyboard.get() {
            keyboard.set_reduced_motion(!full_anim);
        }
        set_surface_animations(&self.launcher, &self.snap, self.osd.as_ref(), full_anim);
        if changed.search != previous.search {
            self.launcher.set_settings(changed.search.clone());
        }
        if changed.wallpaper != previous.wallpaper {
            self.wallpaper.update(changed.wallpaper.clone());
        }
        if changed.screensaver != previous.screensaver {
            self.screensaver.update(changed.screensaver.clone());
        }
        if changed.appearance.theme != previous.appearance.theme {
            self.wallpaper.set_theme(changed.appearance.theme.clone());
            self.screensaver.set_theme(&changed.appearance.theme);
        }
        if changed.screenshots != previous.screenshots
            && let Some(screenshots) = &self.screenshots
        {
            screenshots.set_sound(&changed.screenshots.sound);
        }
        if changed.notifications != previous.notifications
            && let Some(notifications) = &self.notifications
        {
            notifications.apply_config(changed.notifications.clone());
        }
    }

    /// Settings, started on first use (None, with a message, when its thread could not start).
    /// Settings' overlay is made in the start-up queue, after the surfaces a key needs (its thread and agents
    /// started with the process); a request for it, or an agent's question, makes it at once.
    fn settings_later(self: &Rc<Self>) {
        if let Some(thread) = &self.settings_thread {
            let weak = Rc::downgrade(self);
            thread.deliver(Box::new(move |make| {
                let surfaces = weak.upgrade()?;
                if make { surfaces.settings().cloned() } else { surfaces.settings.get().cloned().flatten() }
            }));
        }
        let starting = Rc::downgrade(self);
        warmup::add([warmup::named("Settings: made", move || {
            if let Some(surfaces) = starting.upgrade() {
                crate::trace::startup("warm-up: Settings");
                surfaces.settings();
            }
        })]);
    }

    fn settings(self: &Rc<Self>) -> Option<&Settings> {
        self.settings
            .get_or_init(|| {
                let (saved, restyled) = (Rc::downgrade(self), Rc::downgrade(self));
                let hooks = Hooks {
                    config_saved: Box::new(move |config| {
                        if let Some(surfaces) = saved.upgrade() {
                            surfaces.config_changed(&config);
                        }
                    }),
                    restyle: Box::new(move |theme, look| {
                        if let Some(surfaces) = restyled.upgrade() {
                            surfaces.restyle(theme, Some(look));
                        }
                    }),
                };
                self.settings_thread.as_ref().map(|thread| thread.window(self.prompt.clone(), hooks))
            })
            .as_ref()
    }

    fn task_manager(&self) -> &TaskManager {
        self.task_manager.get_or_init(|| TaskManager::new(&self.dirs))
    }

    fn device_manager(self: &Rc<Self>) -> &DeviceManager {
        self.device_manager.get_or_init(|| {
            let weak = Rc::downgrade(self);
            DeviceManager::new(Rc::new(move || {
                if let Some(surfaces) = weak.upgrade()
                    && let Some(settings) = surfaces.settings()
                {
                    let _ = settings.toggle(Some("keyboard"), Box::new(|| {}));
                }
            }))
        })
    }

    fn overview(&self) -> &WorkspaceOverview {
        self.overview.get_or_init(|| WorkspaceOverview::new(Box::new(switcher_window::compositor()), self.apps.clone()))
    }

    fn emoji(&self) -> &EmojiPicker {
        self.emoji.get_or_init(|| EmojiPicker::new(&self.dirs))
    }

    fn shortcuts_overlay(self: &Rc<Self>) -> &HelpOverlay {
        self.help_overlay.get_or_init(|| {
            let weak = Rc::downgrade(self);
            HelpOverlay::new(&self.dirs, move || {
                if let Some(surfaces) = weak.upgrade()
                    && let Some(settings) = surfaces.settings()
                {
                    let _ = settings.toggle(Some("keyboard"), Box::new(|| {}));
                }
            })
        })
    }

    fn keyboard(&self) -> &OnScreenKeyboard {
        self.keyboard.get_or_init(|| {
            let reduced_motion = self.applied.borrow().appearance.animations != "full";
            OnScreenKeyboard::new(&self.dirs, self.outputs.clone(), reduced_motion)
        })
    }

    fn drive_share(&self) -> &DriveShareSurface {
        self.drive_share.get_or_init(|| DriveShareSurface::new(&self.dirs, &self.display))
    }

    fn cluster(&self) -> &ClusterSurface {
        self.cluster.get_or_init(|| ClusterSurface::new(&self.dirs, &self.display))
    }

    /// `stats`: the key-to-screen figures, and whether the orb can be seen and how many frames it has drawn.
    fn stats(&self) -> Value {
        let orb = self.dock.orb();
        json!({"latency": self.latency.stats(), "orb": {"seen": orb.seen(), "frames": orb.frames()}})
    }

    fn handlers(self: &Rc<Self>) -> HashMap<String, Handler> {
        let mut handlers: HashMap<String, Handler> = HashMap::new();
        handlers.insert("ping".to_owned(), Box::new(|_| Ok(json!({"pid": std::process::id(), "version": VERSION}))));
        let surfaces = Rc::clone(self);
        handlers.insert("stats".to_owned(), Box::new(move |_| Ok(surfaces.stats())));
        let surfaces = Rc::clone(self);
        handlers.insert(
            "theme".to_owned(),
            Box::new(move |args| {
                let Some(Value::String(key)) = args.get("theme") else {
                    return Err("theme: expected a theme name".to_owned());
                };
                let theme = model::builtin(key).map_err(|err| err.to_string())?;
                surfaces.restyle(theme, None);
                Ok(json!({"theme": key}))
            }),
        );
        if self.osd.is_some() {
            let surfaces = Rc::clone(self);
            handlers.insert(
                "osd".to_owned(),
                self.timed(
                    "osd",
                    move |args| surfaces.osd.as_ref().map_or_else(|| Err("no key OSD".to_owned()), |o| o.request(args)),
                    |s| s.osd.as_ref().map_or_else(gtk::Window::new, |o| o.window().clone()),
                ),
            );
        }
        let surfaces = Rc::clone(self);
        handlers.insert(
            "switcher".to_owned(),
            self.timed(
                "switcher",
                move |args| {
                    let (view, preview) = switcher_args(args)?;
                    Ok(json!({"open": surfaces.switcher.toggle(view, preview)}))
                },
                |s| s.switcher.window().clone(),
            ),
        );
        let (settings_name, settings_handler) = self.settings_handler();
        handlers.insert(settings_name, settings_handler);
        handlers.insert(self.task_manager_handler().0, self.task_manager_handler().1);
        handlers.insert(self.devices_handler().0, self.devices_handler().1);
        handlers.insert(self.overview_handler().0, self.overview_handler().1);
        handlers.insert(self.emoji_handler().0, self.emoji_handler().1);
        handlers.insert(self.help_overlay_handler().0, self.help_overlay_handler().1);
        handlers.insert(self.game_mode_handler().0, self.game_mode_handler().1);
        handlers.insert(self.keyboard_handler().0, self.keyboard_handler().1);
        handlers.insert(self.snap_handler().0, self.snap_handler().1);
        handlers.insert(self.dock_handler().0, self.dock_handler().1);
        handlers.extend(self.screenshot_handler());
        handlers.extend(self.media_handler());
        handlers.insert(self.drives_handler().0, self.drives_handler().1);
        handlers.insert(self.drive_share_handler().0, self.drive_share_handler().1);
        handlers.insert(self.cluster_handler().0, self.cluster_handler().1);
        handlers.extend(self.clipboard_handler());
        handlers.insert(self.colour_picker_handler().0, self.colour_picker_handler().1);
        handlers.extend(self.notifications_handler());
        handlers.insert(self.reminders_handler().0, self.reminders_handler().1);
        let surfaces = Rc::clone(self);
        handlers.insert(
            session::REQUEST.to_owned(),
            Box::new(move |args| {
                let name = text_arg(args, session::ARGUMENT);
                let ending = Ending::named(&name).ok_or_else(|| format!("session: unknown action {name}"))?;
                surfaces.session_end.begin(ending);
                Ok(json!({"waiting": surfaces.session_end.is_under_way()}))
            }),
        );
        let surfaces = Rc::clone(self);
        handlers.insert(
            "power-menu".to_owned(),
            self.timed(
                "power-menu",
                move |_args| Ok(json!({"open": surfaces.power_menu.toggle()})),
                |s| s.power_menu.window().clone(),
            ),
        );
        handlers.insert(self.power_button_handler().0, self.power_button_handler().1);
        let surfaces = Rc::clone(self);
        handlers.insert(
            "launcher".to_owned(),
            self.timed(
                "launcher",
                move |args| Ok(json!({"open": surfaces.launcher.toggle(&text_arg(args, "query"))})),
                |s| s.launcher.window().clone(),
            ),
        );
        let surfaces = Rc::clone(self);
        handlers.insert(
            "all-apps".to_owned(),
            self.timed(
                "all-apps",
                move |_| Ok(json!({"open": surfaces.dock_for_active_monitor().toggle_sheet()})),
                |s| s.dock_for_active_monitor().window().clone(),
            ),
        );
        handlers
    }

    fn power_button_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| {
            let locked = surfaces.sight.locked() || args.get("locked").and_then(Value::as_bool).unwrap_or(false);
            if surfaces.idle.press_only_woke_the_pc() {
                return Ok(json!({"action": PowerButtonAction::Nothing.as_str(), "locked": locked}));
            }
            let configured = surfaces.idle.power_button();
            let effective = power_actions::effective_power_button_action(configured, locked);
            if locked {
                let sight = surfaces.sight.clone();
                let turn_screens_off = move || {
                    if let Err(err) = sight.set_power(false) {
                        glib::g_warning!("neodesk-shell", "could not turn screens off on locked power press: {err}");
                    }
                };
                match effective {
                    PowerButtonAction::Sleep => power_actions::run_locked_sleep(turn_screens_off),
                    PowerButtonAction::Hibernate => power_actions::run_locked_hibernate(turn_screens_off),
                    PowerButtonAction::Nothing
                    | PowerButtonAction::PowerMenu
                    | PowerButtonAction::ShutDown
                    | PowerButtonAction::Lock => {}
                }
                return Ok(json!({"action": effective.as_str(), "locked": true}));
            }
            match effective {
                PowerButtonAction::PowerMenu => {
                    let open = surfaces.power_menu.toggle();
                    if open {
                        surfaces.latency.watch("power-menu", surfaces.power_menu.window(), latency::started_of(args));
                    }
                    Ok(json!({"action": effective.as_str(), "locked": false, "open": open}))
                }
                PowerButtonAction::Sleep => {
                    power_actions::run(power_actions::Action::Sleep);
                    Ok(json!({"action": effective.as_str(), "locked": false}))
                }
                PowerButtonAction::Hibernate => {
                    power_actions::run(power_actions::Action::Hibernate);
                    Ok(json!({"action": effective.as_str(), "locked": false}))
                }
                PowerButtonAction::ShutDown => {
                    surfaces.session_end.begin(Ending::ShutDown);
                    Ok(json!({
                        "action": effective.as_str(),
                        "locked": false,
                        "waiting": surfaces.session_end.is_under_way(),
                    }))
                }
                PowerButtonAction::Lock => {
                    power_actions::run(power_actions::Action::Lock);
                    Ok(json!({"action": effective.as_str(), "locked": false}))
                }
                PowerButtonAction::Nothing => Ok(json!({"action": effective.as_str(), "locked": false})),
            }
        });
        ("power-button".to_owned(), handler)
    }

    fn dock_for_active_monitor(&self) -> Dock {
        if let Some(active) = crate::ui::layer::active_target().monitor
            && let Some(extra) = self.extra_docks.borrow().get(&active)
        {
            return extra.clone();
        }
        self.dock.clone()
    }

    fn dock_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "dock",
            move |args| {
                let target = surfaces.dock_for_active_monitor();
                match args.get("action") {
                    Some(Value::String(action)) if action == "wake" => target.wake(),
                    Some(Value::String(action)) if action == "toggle" => drop(target.toggle_with_key()),
                    other => {
                        let shown = other.map_or_else(|| "None".to_owned(), pyvalue::repr);
                        return Err(format!("dock: unknown action {shown} (wake, toggle)"));
                    }
                }
                Ok(json!({"open": target.is_open()}))
            },
            |s| s.dock.window().clone(),
        );
        ("dock".to_owned(), handler)
    }

    fn drives_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| surfaces.drives.handle_request(args));
        ("drives".to_owned(), handler)
    }

    fn drive_share_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "drive-share",
            move |args| surfaces.drive_share().handle_request(&text_arg(args, "action")),
            |s| s.drive_share().window().clone(),
        );
        ("drive-share".to_owned(), handler)
    }

    fn cluster_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "cluster",
            move |args| surfaces.cluster().handle_request(&text_arg(args, "action")),
            |s| s.cluster().window().clone(),
        );
        ("cluster".to_owned(), handler)
    }

    fn devices_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "devices",
            move |args| surfaces.device_manager().handle_request(&text_arg(args, "action")),
            |s| s.device_manager.get().map_or_else(gtk::Window::new, |d| d.window().clone()),
        );
        ("devices".to_owned(), handler)
    }

    fn task_manager_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "task-manager",
            move |args| {
                let tab_str = text_arg(args, "tab");
                let tab = if tab_str.is_empty() {
                    None
                } else {
                    Some(TaskManagerTab::parse(&tab_str).ok_or_else(|| {
                        format!(
                            "task-manager: unknown tab {} (processes, performance, startup, users, details, services)",
                            neodesk_core::pyrepr::string(&tab_str)
                        )
                    })?)
                };
                Ok(json!({"open": surfaces.task_manager().toggle(tab)}))
            },
            |s| s.task_manager().window().clone(),
        );
        ("task-manager".to_owned(), handler)
    }

    fn overview_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "overview",
            move |_args| Ok(json!({"open": surfaces.overview().toggle()})),
            |s| s.overview().window().clone(),
        );
        ("overview".to_owned(), handler)
    }

    fn emoji_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "emoji",
            move |_args| Ok(json!({"open": surfaces.emoji().toggle()})),
            |s| s.emoji().window().clone(),
        );
        ("emoji".to_owned(), handler)
    }

    fn help_overlay_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "shortcuts",
            move |args| {
                let overlay = surfaces.shortcuts_overlay();
                let open = match text_arg(args, "action").as_str() {
                    "open" => {
                        overlay.open();
                        true
                    }
                    "close" => {
                        overlay.close();
                        false
                    }
                    "" | "toggle" => overlay.toggle(),
                    other => {
                        return Err(format!(
                            "shortcuts: unknown action {} (toggle, open, close)",
                            neodesk_core::pyrepr::string(other)
                        ));
                    }
                };
                Ok(json!({"open": open}))
            },
            |s| s.help_overlay.get().map_or_else(gtk::Window::new, |h| h.window().clone()),
        );
        ("shortcuts".to_owned(), handler)
    }

    fn game_mode_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| surfaces.handle_game_mode(&text_arg(args, "action")));
        ("game-mode".to_owned(), handler)
    }

    fn handle_game_mode(&self, action: &str) -> Result<Value, String> {
        use neodesk_core::compositor::neodesk::{NeoDeskComp, Reply as CompReply, Request as CompRequest};

        let (current, vrr_active) = NeoDeskComp::from_env()
            .and_then(|c| c.send(&CompRequest::GameModeState).ok())
            .and_then(|r| match r {
                CompReply::GameModeState { enabled, vrr_active } => Some((enabled, vrr_active)),
                _ => None,
            })
            .unwrap_or_else(|| (self.applied.borrow().compositor.game_mode, false));

        if action == "status" {
            return Ok(json!({ "enabled": current, "vrr_active": vrr_active }));
        }
        let next = match action {
            "" | "toggle" => !current,
            "on" => true,
            "off" => false,
            other => {
                return Err(format!(
                    "game-mode: unknown action {} (toggle, on, off, status)",
                    neodesk_core::pyrepr::string(other)
                ));
            }
        };
        let mut updated = config::load(&self.dirs.config_file()).unwrap_or_else(|_| self.applied.borrow().clone());
        updated.compositor.game_mode = next;
        config::write(&updated, &self.dirs.config_file()).map_err(|err| err.to_string())?;
        self.applied.replace(updated);
        if let Some(comp) = NeoDeskComp::from_env() {
            let _ = comp.send(&CompRequest::SetGameMode { enabled: next });
        }
        if let Some(osd) = &self.osd {
            osd.show_game_mode(next);
        }
        Ok(json!({ "enabled": next }))
    }

    fn keyboard_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "keyboard",
            move |args| {
                let pos = args.get("position").and_then(Value::as_str);
                surfaces.keyboard().handle_request(&text_arg(args, "action"), pos)
            },
            |s| s.keyboard().window().clone(),
        );
        ("keyboard".to_owned(), handler)
    }

    fn snap_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| surfaces.snap.request(args));
        ("snap".to_owned(), handler)
    }

    fn wire_launcher_actions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.launcher.set_action_runner(Rc::new(move |action| {
            let Some(surfaces) = weak.upgrade() else { return };
            match action {
                "emoji" => {
                    let _ = surfaces.emoji().toggle();
                }
                "colour-picker" => {
                    let mut args = Map::new();
                    args.insert("action".to_owned(), Value::String("toggle".to_owned()));
                    let _ = surfaces.colour_picker.handle_request(&args);
                }
                "clipboard" => {
                    if let Some(cb) = &surfaces.clipboard {
                        let mut args = Map::new();
                        args.insert("action".to_owned(), Value::String("toggle".to_owned()));
                        let _ = cb.handle_request(&args);
                    }
                }
                "overview" => {
                    let _ = surfaces.overview().toggle();
                }
                "snap" => {
                    let _ = surfaces.snap.toggle();
                }
                "keyboard" => {
                    let _ = surfaces.keyboard().handle_request("toggle", None);
                }
                "store" => {
                    let _ = launching::spawn_here(&["neodesk-store".to_owned()]);
                }
                "lock" => {
                    let _ = launching::spawn_here(&["neodesk-lock".to_owned()]);
                }
                "terminal" => {
                    let _ = launching::spawn_here(&["neodesk-terminal".to_owned()]);
                }
                "edit" => {
                    let _ = launching::spawn_here(&["neodesk-edit".to_owned()]);
                }
                "camera" => {
                    let _ = launching::spawn_here(&["neodesk-camera".to_owned()]);
                }
                "player" => {
                    let _ = launching::spawn_here(&["neodesk-player".to_owned()]);
                }
                "task-manager" => {
                    let _ = surfaces.task_manager().toggle(None);
                }
                "devices" => {
                    let _ = surfaces.device_manager().toggle();
                }
                "game-mode" => {
                    let _ = surfaces.handle_game_mode("toggle");
                }
                "settings" => {
                    if let Some(settings) = surfaces.settings() {
                        let _ = settings.toggle(None, Box::new(|| {}));
                    }
                }
                _ => {}
            }
        }));
    }

    fn settings_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| {
            let settings = surfaces.settings().ok_or_else(|| "Settings is not available".to_owned())?;
            if text_arg(args, "action") == "ellipsized-dropdowns" {
                let found: Vec<Value> = settings
                    .ellipsized_dropdowns()
                    .into_iter()
                    .map(|(control, text)| json!({"control": control, "text": text}))
                    .collect();
                return Ok(json!({"ellipsized": found}));
            }
            let page = text_arg(args, "page");
            // Timed to the frame that shows the page with its values (it may still be being read: then later).
            let (latency, window, started) =
                (surfaces.latency.clone(), settings.window().clone(), latency::started_of(args));
            let watch = Box::new(move || latency.watch("settings", &window, started));
            Ok(json!({"open": settings.toggle((!page.is_empty()).then_some(page.as_str()), watch)?}))
        });
        ("settings".to_owned(), handler)
    }

    /// The `screenshot` request (None without screenshots). It times itself: its surfaces show once the screen is
    /// copied, after the request is answered.
    fn screenshot_handler(self: &Rc<Self>) -> Option<(String, Handler)> {
        self.screenshots.as_ref()?;
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| {
            surfaces.screenshots.as_ref().map_or_else(|| Err("no screenshots".to_owned()), |s| s.request(args))
        });
        Some(("screenshot".to_owned(), handler))
    }

    fn media_handler(self: &Rc<Self>) -> Option<(String, Handler)> {
        self.media.as_ref()?;
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| {
            surfaces
                .media
                .as_ref()
                .map_or_else(|| Err("removable media service is not available".to_owned()), |m| m.handle_request(args))
        });
        Some(("media".to_owned(), handler))
    }

    fn clipboard_handler(self: &Rc<Self>) -> Option<(String, Handler)> {
        self.clipboard.as_ref()?;
        let surfaces = Rc::clone(self);
        let handler = self.timed(
            "clipboard",
            move |args| {
                surfaces
                    .clipboard
                    .as_ref()
                    .map_or_else(|| Err("clipboard history is not available".to_owned()), |c| c.handle_request(args))
            },
            |s| s.clipboard.as_ref().map_or_else(gtk::Window::new, |c| c.window().clone()),
        );
        Some(("clipboard".to_owned(), handler))
    }

    fn colour_picker_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| surfaces.colour_picker.handle_request(args));
        ("colour-picker".to_owned(), handler)
    }

    fn reminders_handler(self: &Rc<Self>) -> (String, Handler) {
        let surfaces = Rc::clone(self);
        ("reminders".to_owned(), Box::new(move |_args| Ok(json!({"fired": surfaces.reminders.check_now()}))))
    }

    fn notifications_handler(self: &Rc<Self>) -> Option<(String, Handler)> {
        self.notifications.as_ref()?;
        let surfaces = Rc::clone(self);
        let handler: Handler = Box::new(move |args| {
            surfaces.notifications.as_ref().map_or_else(
                || Err("notifications are not available".to_owned()),
                |n| n.handle_request(&text_arg(args, "action")),
            )
        });
        Some(("notifications".to_owned(), handler))
    }

    /// `handler`, and the time from the key press to the frame that shows what it opened.
    fn timed(
        self: &Rc<Self>,
        kind: &'static str,
        handler: impl Fn(&Map<String, Value>) -> Result<Value, String> + 'static,
        window: impl Fn(&Self) -> gtk::Window + 'static,
    ) -> Handler {
        let surfaces = Rc::clone(self);
        Box::new(move |args| {
            let result = handler(args)?;
            if result.get("open") != Some(&Value::Bool(false)) {
                // nothing appeared when it closed
                surfaces.latency.watch(kind, &window(&surfaces), latency::started_of(args));
            }
            Ok(result)
        })
    }
}
