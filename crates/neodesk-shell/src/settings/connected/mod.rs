// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The pages that connect the computer: Network, Bluetooth and Sound, with their backends and agents.
//!
//! Everything is created on Settings' thread when the desktop starts, as the Python `Rest` created it: the Wi-Fi
//! and VPN password agent and the Bluetooth pairing agent are registered from the start (not when Settings first
//! opens), and changes of NetworkManager, BlueZ, PipeWire and the ad blocker refresh the open page.

use std::any::Any;
use std::rc::Rc;

use neodesk_core::adblock;
use neodesk_services::dbus;
use neodesk_services::nm::Nm;

use super::Shared;
use super::context::Desktop;
use super::controls::PageSpec;
use super::interface::Interface;
use super::tools;

pub mod backends;
pub mod connectivity;
#[cfg(test)]
pub mod fakes;
pub mod pages;

use backends::bluetooth::{self as bt, Bluetooth, BluetoothService};
use backends::network::{Network, NetworkService};
use backends::password_agent;
use backends::sound::{Meter, Sound, Watch};
use connectivity::Connectivity;
use pages::bluetooth::BluetoothPage;
use pages::network::{NetworkPage, Opener};
use pages::sound::{SOUND_SCHEMA, SoundPage};

/// NetworkManager on the system bus (None without a system bus, as libnm's client could not be created then).
///
/// libnm's `NMClient.new` filled its cache before it returned, and so does [`Nm::new`]: Settings' loop is not
/// running yet while the pages are built, so the cache is read here, holding up Settings' thread only.
fn network(desktop: &Rc<Desktop>, notify: &Rc<dyn Fn(&str)>) -> Option<Rc<Network>> {
    let system = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
    let context = glib::MainContext::ref_thread_default();
    let nm = context.block_on(async {
        let bus = dbus::connect(zbus::Address::system()).await.ok()?;
        Some(Nm::new(bus).await)
    })?;
    Some(Rc::new(Network::new(&desktop.dirs.home, nm, system, Rc::clone(notify))))
}

/// BlueZ on the system bus (None without a system bus).
fn bluetooth(notify: &Rc<dyn Fn(&str)>) -> Option<Rc<Bluetooth>> {
    let system = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE).ok()?;
    Some(Rc::new(Bluetooth::new(system, Rc::clone(notify))))
}

/// What keeps running for Settings' life: the agents, the watchers and the refresh.
pub struct Services {
    _connectivity: Rc<Connectivity>,
    _password_agent: Option<password_agent::Agent>,
    _bluetooth_agent: Option<bt::Agent>,
    _network_listener: Option<(Rc<Nm>, u64)>,
    _bluez_signals: Vec<gio::SignalSubscription>,
    _ad_blocker_watch: Vec<gio::FileMonitor>,
    _sound_watch: Watch,
}

impl Services {
    /// Register the agents and watch for changes; either service may be missing, the rest still works.
    #[must_use]
    pub fn start(
        desktop: &Rc<Desktop>,
        network: Option<&Rc<Network>>,
        bluetooth: Option<&Rc<Bluetooth>>,
        open: Opener,
    ) -> Self {
        let changed: Rc<dyn Fn()> = {
            let desktop = Rc::clone(desktop);
            Rc::new(move || desktop.changed())
        };
        let report: Rc<dyn Fn(&str)> = {
            let desktop = Rc::clone(desktop);
            Rc::new(move |message| desktop.notify(message))
        };
        let portal: Rc<dyn Fn() -> bool> = match network {
            Some(network) => {
                let network = Rc::clone(network);
                Rc::new(move || network.portal())
            }
            None => Rc::new(|| false),
        };
        let reading = Rc::clone(desktop);
        // a config that cannot be read opens nothing (the Python services stopped refreshing then)
        let open_login_pages = Rc::new(move || reading.load().is_ok_and(|config| config.network.open_login_pages));
        let connectivity = Connectivity::new(portal, open_login_pages, open, Rc::clone(&report), changed);
        let mut password_agent = None;
        let mut network_listener = None;
        if let Some(network) = network {
            let broker = password_agent::broker(desktop, network.nm(), network.on_done());
            password_agent = password_agent::Agent::start(
                network.system(),
                broker,
                network.on_done(),
                password_agent::NETWORK_MANAGER_UID,
            )
            .ok();
            let refresh = Rc::clone(&connectivity);
            let key = network.nm().listen(Rc::new(move |event| {
                if connectivity::relevant(event) {
                    refresh.schedule();
                }
            }));
            network_listener = Some((Rc::clone(network.nm()), key));
        }
        let mut bluetooth_agent = None;
        let mut bluez_signals = Vec::new();
        if let Some(bluetooth) = bluetooth {
            bluetooth_agent = bt::Agent::new(bluetooth, desktop).ok(); // BlueZ is not running: the page says so
            for (interface, member) in [(bt::PROPERTIES, Some("PropertiesChanged")), (bt::OBJECT_MANAGER, None)] {
                let refresh = Rc::clone(&connectivity);
                bluez_signals.push(bluetooth.bus().subscribe_to_signal(
                    Some(bt::BLUEZ),
                    Some(interface),
                    member,
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_| refresh.schedule(),
                ));
            }
        }
        let refresh = Rc::clone(&connectivity);
        let ad_blocker_watch = adblock::Files::default().watch(move || refresh.schedule());
        Self {
            _connectivity: connectivity,
            _password_agent: password_agent,
            _bluetooth_agent: bluetooth_agent,
            _network_listener: network_listener,
            _bluez_signals: bluez_signals,
            _ad_blocker_watch: ad_blocker_watch,
            _sound_watch: Watch::new({
                let desktop = Rc::clone(desktop);
                Rc::new(move || desktop.changed())
            }),
        }
    }
}

/// `spec` with `keep` held for as long as the page is (Settings' life: its pages are never dropped).
fn holding(spec: PageSpec, keep: Rc<dyn Any>) -> PageSpec {
    let basic = Rc::clone(&spec.basic);
    PageSpec {
        basic: Rc::new(move || {
            let _held = &keep;
            basic()
        }),
        ..spec
    }
}

/// This group's pages (and agents), built on Settings' thread.
#[must_use]
pub fn specs(shared: &Shared) -> Vec<PageSpec> {
    let desktop = &shared.desktop;
    let notify: Rc<dyn Fn(&str)> = {
        let desktop = Rc::clone(desktop);
        Rc::new(move |message| desktop.notify(message))
    };
    let network = network(desktop, &notify);
    let bluetooth = bluetooth(&notify);
    let open = pages::network::opener();
    let services: Rc<dyn Any> =
        Rc::new(Services::start(desktop, network.as_ref(), bluetooth.as_ref(), Rc::clone(&open)));
    let sound = SoundPage::new(
        Sound::new(&desktop.dirs.config_home, tools::runner()),
        Interface::new(SOUND_SCHEMA),
        Rc::new(Meter::default()),
    );
    let network_page =
        NetworkPage::with_desktop(network.map(|n| n as Rc<dyn NetworkService>), open, Rc::clone(desktop));
    let bluetooth_page = BluetoothPage::new(bluetooth.map(|b| b as Rc<dyn BluetoothService>), Some(Rc::clone(&sound)));
    vec![holding(network_page.spec(), services), bluetooth_page.spec(), sound.spec()]
}
