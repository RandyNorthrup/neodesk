// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The pages about the machine: Display, Power, Lock & login, Notifications, Keyboard & touchpad and Date & time,
//! with their backends.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use neodesk_core::devices::DeviceInventory;
use neodesk_core::ipc::{self, Request};
use neodesk_services::backlight::{Backlight, KEYBOARD_LIGHT, LEDS, SCREENS, SystemBus};
use neodesk_services::dbus;
use neodesk_services::keep_awake::{self, KeepAwake};

use super::Shared;
use super::context::Desktop;
use super::controls::PageSpec;
use super::interface::{Interface, SCHEMA};
use super::personal::pages::wallpaper::Wallpaper;
use super::tools;

pub mod backends;
pub mod pages;

use backends::LazyBus;
use backends::accessibility::RealAccessibility;
use backends::datetime::{self as dtb, DateTime};
use backends::display::{Display, Sunset};
use backends::fingerprint::Fingerprints;
use backends::idle::Idle;
use backends::keyboard::{EVDEV_LST, Keyboard};
use backends::notifications::Notifications;
use backends::power::{Power, PowerFiles};
use backends::printers::CupsBackend;
use backends::updates::ArchUpdatesBackend;
use backends::users::SystemUsersBackend;

/// The screen keeps a little light: 0 % would turn the panel off.
const SCREEN_MINIMUM: i64 = 1;

/// The bar's keep awake (one state, the user unit's) on the session bus, told to the open page when it changes.
fn keep_awake(desktop: &Rc<Desktop>) -> Rc<KeepAwake> {
    let context = glib::MainContext::ref_thread_default();
    let session = context.block_on(dbus::connect(zbus::Address::session())).ok(); // None: the page says so
    let (state_file, lid_file) = keep_awake::files(&desktop.dirs);
    let awake = KeepAwake::new(session, state_file, lid_file);
    let changed = Rc::clone(desktop);
    awake.listeners.add(Rc::new(move || changed.changed()));
    awake
}

/// This group's pages, built on Settings' thread.
#[must_use]
#[allow(clippy::too_many_lines)] // wires all System & Hardware Settings pages and backends
pub fn specs(shared: &Shared) -> Vec<PageSpec> {
    let desktop = &shared.desktop;
    let config_home: &Path = &desktop.dirs.config_home;
    let idle = Rc::new(Idle::new(config_home));
    let (desktop_ask, desktop_withdraw) = (Rc::clone(desktop), Rc::clone(desktop));
    let (compositor_read, compositor_write, hypr) =
        (Rc::clone(&shared.compositor), Rc::clone(&shared.compositor), Rc::clone(&shared.hypr));
    let display = Display::new(
        Box::new(move || compositor_read.monitors()),
        Box::new(move |name, fields| {
            if compositor_write.supports_configure_monitor() {
                let config = backends::display::monitor_config_from_fields(name, &fields)?;
                compositor_write.configure_monitor(&config).map_err(|err| err.to_string())
            } else {
                hypr.borrow_mut().set_monitor(name, fields).map_err(|err| err.to_string())
            }
        }),
        Box::new(Backlight::new("backlight", Path::new(SCREENS), "", SystemBus, SCREEN_MINIMUM)),
    );
    let display_page = pages::display::DisplayPage::new(
        display,
        Sunset::new(config_home),
        Rc::new(move |question, on_answer| desktop_ask.ask(question, on_answer)),
        Rc::new(move |id| desktop_withdraw.withdraw(id)),
        std::time::Duration::from_secs(backends::display::REVERT_S),
    );
    let power = Rc::new(Power::with_compositor(
        LazyBus::default(),
        tools::helper(),
        PowerFiles::default(),
        keep_awake(desktop),
        neodesk_services::compositor::NeoDeskClient::of_session("Kept awake by will not list Wayland apps live"),
    ));
    let changed_for_inhibitors = Rc::clone(desktop);
    power.watch_inhibitors(Rc::new(move || changed_for_inhibitors.changed()));
    let lock = pages::lock::LockPage::new(pages::lock::Sources {
        desktop: Rc::clone(desktop),
        idle: Rc::clone(&idle),
        prints: Rc::new(Fingerprints::system()),
        wallpaper: Wallpaper::new(desktop, tools::helper()),
        apply_login: pages::lock::apply_login_in_background(desktop),
        helper: tools::helper(),
        files: pages::lock::SystemFiles::default(),
    });
    let notifications = Notifications::session();
    let hypr_client = Rc::clone(&shared.hypr_client);
    let keyboard = Keyboard::new(
        Rc::clone(&shared.hypr),
        Rc::new(move |name: &str| hypr_client.option(name)),
        &config_home.join("hypr").join("hyprland.lua"),
        Path::new(EVDEV_LST),
    );
    let date_time = DateTime::new(
        Interface::new(SCHEMA),
        Rc::clone(&shared.hypr),
        LazyBus::default(),
        tools::helper(),
        dtb::TIMESYNCD_CONFIGS.iter().map(PathBuf::from).collect(),
        Rc::new(dtb::locale_facts),
    );
    let comp_for_inputs = Rc::clone(&shared.compositor);
    let dirs_for_dm = desktop.dirs.clone();
    let keyboard_devices = pages::keyboard::DeviceSources {
        connected_inputs: Rc::new(|| DeviceInventory::scan_system().connected_inputs().into_iter().cloned().collect()),
        monitors: Rc::new(move || {
            let mut opts = vec![(String::new(), "Automatic (Primary display)".to_owned())];
            if let Ok(monitors) = comp_for_inputs.monitors() {
                for m in monitors {
                    let label = if m.description.is_empty() {
                        m.name.clone()
                    } else {
                        format!("{} ({})", m.name, m.description)
                    };
                    opts.push((m.name, label));
                }
            }
            opts
        }),
        open_device_manager: Rc::new(move || {
            let req = Request::new("devices").with("action", "open");
            if let Ok(socket) = dirs_for_dm.socket(ipc::WARM_SOCKET)
                && ipc::call(&socket, &req, ipc::DEFAULT_TIMEOUT).is_ok()
            {
                return Ok(Some("Opened Device Manager".to_owned()));
            }
            neodesk_core::launching::spawn_here(&["neodesk".to_owned(), "devices".to_owned(), "open".to_owned()])
                .map_err(|err| super::controls::SettingError::new(err.to_string()))?;
            Ok(Some("Opened Device Manager".to_owned()))
        }),
    };
    let maintenance_page = pages::maintenance::MaintenancePage::new(Rc::new(
        pages::maintenance::RealMaintenanceBackend::new(desktop.dirs.clone()),
    ));
    vec![
        display_page.spec(),
        pages::power::PowerPage::new(power, idle).spec(),
        lock.spec(),
        pages::notifications::NotificationsPage::new(desktop, notifications).spec(),
        pages::keyboard::KeyboardPage::with_devices(
            keyboard,
            Rc::new(Backlight::new("leds", Path::new(LEDS), KEYBOARD_LIGHT, SystemBus, 0)),
            keyboard_devices,
        )
        .spec(),
        pages::datetime::DateTimePage::with_calendar(
            Rc::new(date_time),
            Rc::new(dtb::installed_locales),
            Rc::new(dtb::locale_facts),
            Rc::new(pages::datetime::RealCalendarAccounts::new(
                desktop.dirs.cache_dir().join(neodesk_services::calendar::CACHE_DB_NAME),
            )),
        )
        .spec(),
        pages::printers::PrintersPage::new(Rc::new(CupsBackend::default())).spec(),
        pages::users::UsersPage::new(Rc::new(SystemUsersBackend::default())).spec(),
        pages::accessibility::AccessibilityPage::new(Rc::new(RealAccessibility::new(Rc::clone(desktop)))).spec(),
        maintenance_page.spec(),
        maintenance_page.onedrive_spec(),
        pages::updates::UpdatesPage::new(Rc::new(ArchUpdatesBackend::default())).spec(),
    ]
}
