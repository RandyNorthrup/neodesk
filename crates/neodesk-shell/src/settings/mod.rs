// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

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
use neodesk_core::compositor::{Backend, active_backend};
use neodesk_core::paths::XdgDirs;

pub mod arrangement;
pub mod arrangement_view;
pub mod connected;
pub mod context;
pub mod controls;
pub mod interface;
pub mod page;
pub mod personal;
pub mod search;
pub mod service;
#[cfg(test)]
pub mod structure;
pub mod system;
pub mod tools;
pub mod view;
pub mod window;

use context::Desktop;
use controls::PageSpec;
use view::Effect;

/// A page in the sidebar: what GTK's thread knows of it before Settings' thread has built it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageInfo {
    /// Its id (`neodesk settings PAGE`).
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// Its icon.
    pub icon: &'static str,
    /// Category header shown in the sidebar.
    pub group: &'static str,
    /// Search keywords matched by the sidebar search box.
    pub keywords: &'static str,
}

const fn info(
    id: &'static str,
    title: &'static str,
    icon: &'static str,
    group: &'static str,
    keywords: &'static str,
) -> PageInfo {
    PageInfo { id, title, icon, group, keywords }
}

/// Every page, organized intuitively by category in sidebar order.
pub const PAGES: [PageInfo; 25] = [
    info(
        "appearance",
        "Appearance",
        "preferences-desktop-appearance-symbolic",
        "Personalize",
        "theme color font icons cursor animations glass blur",
    ),
    info(
        "wallpaper",
        "Wallpaper",
        "preferences-desktop-wallpaper-symbolic",
        "Personalize",
        "background live video gif wallpaper engine lively slideshow lock",
    ),
    info("dock", "Dock", "view-app-grid-symbolic", "Personalize", "launcher pins icons auto hide size"),
    info("bar", "Bar", "focus-top-bar-symbolic", "Personalize", "top bar panel clock workspaces status"),
    info(
        "display",
        "Display",
        "video-display-symbolic",
        "Displays & Audio",
        "monitor screen resolution refresh rate hz scale rotation mirror arrangement vrr night light brightness",
    ),
    info(
        "sound",
        "Sound",
        "audio-volume-high-symbolic",
        "Displays & Audio",
        "audio volume speakers microphone headphones pipewire codec",
    ),
    info(
        "network",
        "Network",
        "network-wireless-symbolic",
        "Connectivity",
        "wifi ethernet vpn hotspot proxy ip dns adblock ads trackers",
    ),
    info(
        "bluetooth",
        "Bluetooth",
        "bluetooth-symbolic",
        "Connectivity",
        "wireless pair headphones controller mouse keyboard speaker",
    ),
    info(
        "keyboard",
        "Keyboard & touchpad",
        "input-keyboard-symbolic",
        "Hardware & Power",
        "mouse smooth scroll wheel pointer speed natural scroll trackpad touchpad touchscreen smart pencil stylus pen drawing tablet keyboard layout shortcuts device manager",
    ),
    info(
        "power",
        "Power",
        "battery-good-symbolic",
        "Hardware & Power",
        "battery sleep lid performance balanced power saver suspend",
    ),
    info("printers", "Printers & scanners", "printer-symbolic", "Hardware & Power", "print cups scan"),
    info(
        "accessibility",
        "Accessibility",
        "preferences-desktop-accessibility-symbolic",
        "Hardware & Power",
        "contrast text zoom screen reader motion",
    ),
    info(
        "gaming",
        "Gaming & Consoles",
        "input-gaming-symbolic",
        "Apps & Gaming",
        "game mode vrr screensaver oled roms emulators proton windows android",
    ),
    info(
        "installed-apps",
        "Installed apps",
        "view-app-grid-symbolic",
        "Apps & Gaming",
        "uninstall remove packages flatpak modify",
    ),
    info(
        "default-apps",
        "Default apps",
        "applications-system-symbolic",
        "Apps & Gaming",
        "browser terminal files editor mime",
    ),
    info("screenshots", "Screenshots", "camera-photo-symbolic", "Apps & Gaming", "capture record screen video folder"),
    info(
        "lock",
        "Lock & login",
        "system-lock-screen-symbolic",
        "System",
        "pin password touch id fingerprint greeter autolock",
    ),
    info(
        "notifications",
        "Notifications",
        "preferences-system-notifications-symbolic",
        "System",
        "alerts do not disturb timeout mute",
    ),
    info("datetime", "Date & time", "preferences-system-time-symbolic", "System", "clock timezone ntp format calendar"),
    info("users", "Users & accounts", "system-users-symbolic", "System", "account password fingerprint avatar admin"),
    info(
        "privacy",
        "Security & privacy",
        "security-high-symbolic",
        "System",
        "firewall dns flatpak permissions encryption secure boot index folders history",
    ),
    info(
        "maintenance",
        "Storage & Diagnostics",
        "drive-harddisk-symbolic",
        "System",
        "disk cleanup trim defrag optimize smart scan repair fsck troubleshoot diagnose fix self heal",
    ),
    info("onedrive", "OneDrive", "folder-remote-symbolic", "System", "onedrive cloud sync backup microsoft 365 files"),
    info("updates", "System updates", "software-update-available-symbolic", "System", "pacman upgrade security"),
    info("about", "About", "help-about-symbolic", "System", "version hardware cpu gpu os neodesk"),
];

/// What several pages share on Settings' thread: the desktop, NeoDesk's Hyprland settings and the compositor.
pub struct Shared {
    /// The running desktop as Settings sees it.
    pub desktop: Rc<Desktop>,
    /// NeoDesk's Hyprland settings (`~/.config/neodesk/generated/hyprland-settings.lua`).
    pub hypr: Rc<RefCell<Store>>,
    /// The active compositor (`neodesk-comp` when live, else Hyprland).
    pub compositor: Rc<dyn Backend>,
    /// Legacy Hyprland socket client (used only for Hyprland-specific option queries).
    pub hypr_client: Rc<Hyprland>,
}

impl Shared {
    /// What the pages of `desktop` share, talking to the active compositor.
    #[must_use]
    pub fn new(desktop: &Rc<Desktop>) -> Self {
        let compositor: Rc<dyn Backend> = Rc::from(active_backend());
        let store = if compositor.supports_configure_monitor() {
            Store::new_neodesk(
                desktop.dirs.clone(),
                Box::new(|| {
                    neodesk_core::compositor::neodesk::NeoDeskComp::from_env()
                        .ok_or_else(|| neodesk_core::compositor::CompositorError("neodesk-comp is not running".into()))?
                        .reload_config()
                }),
            )
        } else {
            Store::new(
                desktop.dirs.clone(),
                Box::new(|code| Hyprland::default().eval_lua(code)),
                Box::new(|| Hyprland::default().reload()),
            )
        };
        Self {
            desktop: Rc::clone(desktop),
            hypr: Rc::new(RefCell::new(store)),
            compositor,
            hypr_client: Rc::new(Hyprland::default()),
        }
    }
}

/// Every page and what the pages share (agents, watchers), built on Settings' thread in sidebar order.
#[must_use]
pub fn build(desktop: &Rc<Desktop>) -> Vec<PageSpec> {
    specs_of(&Shared::new(desktop))
}

/// Every page over `shared`, in sidebar order.
fn specs_of(shared: &Shared) -> Vec<PageSpec> {
    let mut specs = Vec::new();
    specs.extend(personal::specs(shared));
    specs.extend(connected::specs(shared));
    specs.extend(system::specs(shared));
    specs.sort_by_key(|spec| PAGES.iter().position(|p| p.id == spec.id));
    specs
}

/// Settings' thread: the pages' backends, the session's services and the agents that answer NetworkManager and
/// BlueZ. It starts with the desktop process ([`Thread::start`]), as the Python host's did, on its own thread: the
/// main loop pays only for starting a thread. The overlay comes later ([`Thread::window`]).
pub struct Thread {
    service: Rc<service::Service>,
    effects: RefCell<Option<futures_channel::mpsc::UnboundedReceiver<Effect>>>,
}

/// The overlay, when it has been made (`make`: make it now, as a question needs it).
pub type Overlay = Box<dyn Fn(bool) -> Option<window::Settings>>;

impl Thread {
    /// Start Settings' thread: its pages are built there, with their backends, watchers and agents. First it binds
    /// the dock key as `wake_key` asks, in the Hyprland settings its pages change: one store holds them, as in the
    /// Python host (a second one, read before the key was bound, wrote the settings back without it when the
    /// touchpad or a monitor was changed: tapping Super no longer opened the dock).
    ///
    /// # Errors
    /// The thread could not be started.
    pub fn start(dirs: &XdgDirs, wake_key: &str) -> std::io::Result<Self> {
        let (effects, received) = futures_channel::mpsc::unbounded();
        let wake_key = wake_key.to_owned();
        let pages = Box::new(move |desktop: &Rc<Desktop>| {
            let shared = Shared::new(desktop);
            if !shared.compositor.supports_configure_monitor() {
                crate::shell::bind_own_keys(&mut shared.hypr.borrow_mut(), &wake_key);
            }
            specs_of(&shared)
        });
        let service = service::Service::start(dirs.clone(), effects, pages)?;
        Ok(Self { service: Rc::new(service), effects: RefCell::new(Some(received)) })
    }

    /// Deliver what the thread does to the overlay `overlay` gives (once; later calls do nothing). Before the
    /// overlay is made there is no page: what would be shown on one goes, as in the Python window before its first
    /// page was built; a question (an agent asking for a password or a code) makes the overlay at once.
    pub fn deliver(&self, overlay: Overlay) {
        let Some(mut received) = self.effects.take() else { return };
        glib::MainContext::default().spawn_local(async move {
            while let Some(effect) = received.next().await {
                let question = matches!(effect, Effect::Ask(..) | Effect::Withdraw(..));
                if let Some(settings) = overlay(question) {
                    settings.effect(effect);
                }
            }
        });
    }

    /// Make the overlay (hidden until asked for) on this thread; its first page is then prepared in an idle moment.
    #[must_use]
    pub fn window(&self, prompt: crate::ui::prompt::Prompt, hooks: window::Hooks) -> window::Settings {
        let service = Rc::clone(&self.service);
        let send: page::Send = Rc::new(move |command| service.send(command));
        let settings = window::Settings::new(send, prompt, hooks);
        settings.prepare();
        settings
    }
}
