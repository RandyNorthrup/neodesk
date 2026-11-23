//! Settings: the desktop's settings app, an overlay of the desktop process (`neodesk.settings`).
//!
//! Two halves, one on each side of a thread boundary:
//!
//! - On GTK's thread, the overlay ([`window::Settings`]): the sidebar of [`PAGES`] and each page's widgets
//!   ([`page::Page`]), built from the page's layout.
//! - On Settings' own thread ([`service`]), everything the pages read and change: their controls ([`controls`]),
//!   the backends behind them (NetworkManager, BlueZ, PipeWire, logind, timedated, the config file, Hyprland's
//!   settings …) and the agents that ask for Wi-Fi passwords and Bluetooth codes. They run as the Python page ran
//!   them, in the same order, but a backend that waits never holds up the desktop's other surfaces or its socket.
//!
//! The pages are in three groups, each with its backends: [`connected`] (Network, Bluetooth, Sound), [`system`]
//! (Display, Power, Lock & login, Notifications, Keyboard & touchpad, Date & time) and [`personal`] (Appearance,
//! Dock, Installed apps, Default apps, Wallpaper, Search & privacy, About).

use std::cell::RefCell;
use std::rc::Rc;

use futures_util::StreamExt;
use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::compositor::hyprland_settings::Store;
use neodesk_core::paths::XdgDirs;

pub mod arrangement;
pub mod arrangement_view;
pub mod connected;
pub mod context;
pub mod controls;
pub mod interface;
pub mod page;
pub mod personal;
pub mod service;
#[cfg(test)]
pub mod structure;
pub mod system;
pub mod tools;
pub mod view;
pub mod window;

use context::Desktop;
use controls::PageSpec;

/// A page in the sidebar: what GTK's thread knows of it before Settings' thread has built it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageInfo {
    /// Its id (`neodesk settings PAGE`).
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// Its icon.
    pub icon: &'static str,
}

const fn info(id: &'static str, title: &'static str, icon: &'static str) -> PageInfo {
    PageInfo { id, title, icon }
}

/// Every page, in sidebar order (the Python `Rest`'s list).
pub const PAGES: [PageInfo; 16] = [
    info("appearance", "Appearance", "preferences-desktop-appearance-symbolic"),
    info("dock", "Dock", "view-app-grid-symbolic"),
    info("network", "Network", "network-wireless-symbolic"),
    info("bluetooth", "Bluetooth", "bluetooth-symbolic"),
    info("sound", "Sound", "audio-volume-high-symbolic"),
    info("display", "Display", "video-display-symbolic"),
    info("power", "Power", "battery-good-symbolic"),
    info("lock", "Lock & login", "system-lock-screen-symbolic"),
    info("notifications", "Notifications", "preferences-system-notifications-symbolic"),
    info("keyboard", "Keyboard & touchpad", "input-keyboard-symbolic"),
    info("datetime", "Date & time", "preferences-system-time-symbolic"),
    info("installed-apps", "Installed apps", "view-app-grid-symbolic"),
    info("default-apps", "Default apps", "applications-system-symbolic"),
    info("wallpaper", "Wallpaper", "preferences-desktop-wallpaper-symbolic"),
    info("privacy", "Search & privacy", "system-search-symbolic"),
    info("about", "About", "help-about-symbolic"),
];

/// What several pages share on Settings' thread: the desktop, NeoDesk's Hyprland settings and the compositor.
pub struct Shared {
    /// The running desktop as Settings sees it.
    pub desktop: Rc<Desktop>,
    /// NeoDesk's Hyprland settings (`~/.config/neodesk/generated/hyprland-settings.lua`).
    pub hypr: Rc<RefCell<Store>>,
    /// The running compositor.
    pub compositor: Rc<Hyprland>,
}

impl Shared {
    /// What the pages of `desktop` share, talking to the running Hyprland.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Self {
        let store = Store::new(
            desktop.dirs.clone(),
            Box::new(|code| Hyprland::default().eval_lua(code)),
            Box::new(|| Hyprland::default().reload()),
        );
        Self {
            desktop: Rc::clone(desktop),
            hypr: Rc::new(RefCell::new(store)),
            compositor: Rc::new(Hyprland::default()),
        }
    }
}

/// Every page and what the pages share (agents, watchers), built on Settings' thread in sidebar order.
#[must_use]
pub fn build(desktop: &Rc<Desktop>) -> Vec<PageSpec> {
    let shared = Shared::new(desktop);
    let mut specs = Vec::new();
    specs.extend(personal::specs(&shared));
    specs.extend(connected::specs(&shared));
    specs.extend(system::specs(&shared));
    specs.sort_by_key(|spec| PAGES.iter().position(|p| p.id == spec.id));
    specs
}

/// Start Settings: its thread (pages, backends, agents) and its overlay (hidden until asked for), whose first page is
/// then prepared in an idle moment.
///
/// # Errors
/// Settings' thread could not be started.
pub fn start(
    dirs: &XdgDirs,
    prompt: crate::ui::prompt::Prompt,
    hooks: window::Hooks,
) -> std::io::Result<window::Settings> {
    let (effects, mut received) = futures_channel::mpsc::unbounded();
    let service = service::Service::start(dirs.clone(), effects, Box::new(|desktop: &Rc<Desktop>| build(desktop)))?;
    let send: page::Send = Rc::new(move |command| service.send(command));
    let settings = window::Settings::new(send, prompt, hooks);
    let shown = settings.clone();
    glib::MainContext::default().spawn_local(async move {
        while let Some(effect) = received.next().await {
            shown.effect(effect);
        }
    });
    settings.prepare();
    Ok(settings)
}
