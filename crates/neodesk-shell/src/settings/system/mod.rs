//! The pages about the machine: Display, Power, Lock & login, Notifications, Keyboard & touchpad and Date & time,
//! with their backends.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use neodesk_core::compositor::Backend;
use neodesk_core::paths::APP_NAME;
use neodesk_core::theme::{apply, model};
use neodesk_services::backlight::{Backlight, KEYBOARD_LIGHT, LEDS, SCREENS, SystemBus};
use neodesk_services::dbus;
use neodesk_services::keep_awake::{self, KeepAwake};

use super::Shared;
use super::context::Desktop;
use super::controls::{PageSpec, Res, SettingError};
use super::interface::{Interface, SCHEMA};
use super::personal::pages::wallpaper::Wallpaper;
use super::tools;

pub mod backends;
pub mod pages;

use backends::LazyBus;
use backends::datetime::{self as dtb, DateTime};
use backends::display::{Display, Sunset};
use backends::fingerprint::Fingerprints;
use backends::idle::Idle;
use backends::keyboard::{EVDEV_LST, Keyboard};
use backends::notifications::Notifications;
use backends::power::{Power, PowerFiles};

/// The screen keeps a little light: 0 % would turn the panel off.
const SCREEN_MINIMUM: i64 = 1;

/// Render mako's themed template with the current theme (NeoDesk themes mako); problems are shown on the page.
fn mako_rerender(desktop: &Rc<Desktop>) -> backends::notifications::Rerender {
    let desktop = Rc::clone(desktop);
    Box::new(move || -> Res<()> {
        let failed = |err: &dyn std::fmt::Display| SettingError(err.to_string());
        let theme = model::builtin(&desktop.load()?.appearance.theme).map_err(|e| failed(&e))?;
        let state = apply::load_state(&desktop.dirs).map_err(|e| failed(&e))?;
        let mut ctx = apply::Context::new(desktop.dirs.clone(), state);
        let report = apply::apply_theme(&theme, &["mako".to_owned()], &mut ctx, &theme).map_err(|e| failed(&e))?;
        for (_, problem) in report.failed {
            desktop.notify(&problem);
        }
        Ok(())
    })
}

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
pub fn specs(shared: &Shared) -> Vec<PageSpec> {
    let desktop = &shared.desktop;
    let config_home: &Path = &desktop.dirs.config_home;
    let idle = Rc::new(Idle::new(config_home, tools::runner()));
    let (desktop_ask, desktop_withdraw) = (Rc::clone(desktop), Rc::clone(desktop));
    let (compositor, hypr) = (Rc::clone(&shared.compositor), Rc::clone(&shared.hypr));
    let display = Display::new(
        Box::new(move || compositor.monitors()),
        Box::new(move |name, fields| hypr.borrow_mut().set_monitor(name, fields).map_err(|err| err.to_string())),
        Box::new(Backlight::new("backlight", Path::new(SCREENS), "", SystemBus, SCREEN_MINIMUM)),
    );
    let display_page = pages::display::DisplayPage::new(
        display,
        Sunset::new(config_home, tools::runner()),
        Rc::new(move |question, on_answer| desktop_ask.ask(question, on_answer)),
        Rc::new(move |id| desktop_withdraw.withdraw(id)),
        std::time::Duration::from_secs(backends::display::REVERT_S),
    );
    let power = Rc::new(Power::new(LazyBus::default(), tools::helper(), PowerFiles::default(), keep_awake(desktop)));
    let lock = pages::lock::LockPage::new(pages::lock::Sources {
        desktop: Rc::clone(desktop),
        idle: Rc::clone(&idle),
        prints: Rc::new(Fingerprints::system()),
        wallpaper: Wallpaper::new(desktop, tools::helper()),
        apply_login: pages::lock::apply_login_in_background(desktop),
        helper: tools::helper(),
        files: pages::lock::SystemFiles::default(),
    });
    let templates = config_home.join(APP_NAME).join("templates");
    let mako = Notifications::new(
        &config_home.join("mako").join("config"),
        &templates.join("mako"),
        mako_rerender(desktop),
        tools::runner(),
    );
    let compositor = Rc::clone(&shared.compositor);
    let keyboard = Keyboard::new(
        Rc::clone(&shared.hypr),
        Rc::new(move |name: &str| compositor.option(name)),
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
    vec![
        display_page.spec(),
        pages::power::PowerPage::new(power, idle).spec(),
        lock.spec(),
        pages::notifications::NotificationsPage::new(desktop, mako).spec(),
        pages::keyboard::KeyboardPage::new(
            keyboard,
            Rc::new(Backlight::new("leds", Path::new(LEDS), KEYBOARD_LIGHT, SystemBus, 0)),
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
    ]
}
