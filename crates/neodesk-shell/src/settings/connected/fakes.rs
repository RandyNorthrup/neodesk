// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! In-memory backends for the connected pages' tests (`tests/settings_fakes.py`: `FakeNetwork`, `FakeBluetooth`,
//! `Recorder`); the real backends are tested against private buses.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use super::backends::bluetooth::{BluetoothService, Device};
use super::backends::network::{
    ActiveNetworkSummary, ActiveShare, Details, IpConfig, ManualIp, NetworkService, Profile, ShareAdapter, ShareBus,
    ShareSpec, VpnSetupSpec, WifiAdapterInfo, WifiNetwork,
};
use super::backends::sound::InputMeter;
use crate::settings::controls::{Control, Level, PageSpec, Res, Row, RowAction, SettingError};
use crate::settings::tools::Runner;

/// The saved Wi-Fi connection.
pub const HOME_UUID: &str = "11111111-1111-4111-8111-111111111111";
/// The VPN.
pub const VPN_UUID: &str = "22222222-2222-4222-8222-222222222222";
/// The phone.
pub const PHONE: &str = "/org/bluez/hci0/dev_AA";
/// The speaker.
pub const SPEAKER: &str = "/org/bluez/hci0/dev_BB";
/// The watch.
pub const WATCH: &str = "/org/bluez/hci0/dev_CC";

/// A call the fake network recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// `set_ip(uuid, family, method, manual)`.
    SetIp(String, u8, String, Option<ManualIp>),
    /// `import_vpn(path)`.
    ImportVpn(String),
    /// `create_vpn(spec)`.
    CreateVpn(Box<VpnSetupSpec>),
    /// `delete_connection(uuid)`.
    DeleteConnection(String),
    /// `generate_wireguard_keypair()`.
    GenerateWgKeypair,
    /// `start_sharing(spec)`.
    StartSharing(Box<ShareSpec>),
    /// `stop_sharing(uuid)`.
    StopSharing(String),
    /// `save_hotspot_profile(id)`.
    SaveHotspotProfile(String),
    /// `delete_hotspot_profile(id)`.
    DeleteHotspotProfile(String),
    /// `start_hotspot_profile(id)`.
    StartHotspotProfile(String),
    /// `connect_wifi(ssid, password, hidden)`.
    ConnectWifi(String, String, bool),
    /// `forget(ssid)`.
    Forget(String),
    /// `toggle(uuid)`.
    Toggle(String),
    /// `set_monitor_mode(iface, enable)`.
    SetMonitorMode(String, bool),
    /// `set_zone(uuid, zone)`.
    SetZone(String, String),
    /// `start_speed_test()`.
    SpeedTest,
}

/// Records what the page asks for; refuses what the real backend refuses.
pub struct FakeNetwork {
    /// What was asked.
    pub calls: RefCell<Vec<Call>>,
    /// Wi-Fi is on.
    pub enabled: Cell<bool>,
    /// A login page was detected.
    pub login_page: Cell<bool>,
    /// The VPN is connected.
    pub vpn_active: Cell<bool>,
    /// The saved connection's settings.
    pub saved: RefCell<Details>,
    /// Detected Wi-Fi adapters.
    pub adapters: RefCell<Vec<WifiAdapterInfo>>,
    /// Saved Wi-Fi password returned by `connection_password`.
    pub secret: RefCell<Option<String>>,
    /// Active Internet sharing sessions.
    pub shares: RefCell<Vec<ActiveShare>>,
    /// Saved Wi-Fi Hotspot profiles.
    pub hotspot_store: RefCell<neodesk_core::hotspot::HotspotProfileStore>,
}

impl Default for FakeNetwork {
    fn default() -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            enabled: Cell::new(true),
            login_page: Cell::new(false),
            vpn_active: Cell::new(false),
            saved: RefCell::new(Details {
                autoconnect: true,
                metered: "unknown".to_owned(),
                zone: String::new(),
                mac_policy: String::new(),
                proxy: String::new(),
                ip4: IpConfig::new("auto"),
                ip6: IpConfig::new("auto"),
            }),
            adapters: RefCell::new(Vec::new()),
            secret: RefCell::new(None),
            shares: RefCell::new(Vec::new()),
            hotspot_store: RefCell::new(neodesk_core::hotspot::HotspotProfileStore::defaults_for_host("NeoDesk")),
        }
    }
}

fn wifi(ssid: &str, strength: i64, secured: bool, active: bool, saved: bool) -> WifiNetwork {
    WifiNetwork { ssid: ssid.to_owned(), strength, secured, active, saved }
}

impl NetworkService for FakeNetwork {
    fn wifi_enabled(&self) -> bool {
        self.enabled.get()
    }

    fn set_wifi_enabled(&self, enabled: bool) -> Res<()> {
        self.enabled.set(enabled);
        Ok(())
    }

    fn networks(&self) -> Vec<WifiNetwork> {
        vec![
            wifi("HomeNet", 80, true, true, true),
            wifi("Library", 70, true, false, true),
            wifi("Cafe Secure", 60, true, false, false),
            wifi("Cafe Free", 50, false, false, false),
        ]
    }

    fn wired(&self) -> Vec<(String, String)> {
        vec![("eth0".to_owned(), "Cable unplugged".to_owned())]
    }

    fn vpns(&self) -> Vec<Profile> {
        vec![Profile {
            uuid: VPN_UUID.to_owned(),
            name: "Office".to_owned(),
            kind: "vpn".to_owned(),
            vpn_kind: "OpenVPN".to_owned(),
            active: self.vpn_active.get(),
        }]
    }

    fn portal(&self) -> bool {
        self.login_page.get()
    }

    fn profiles(&self) -> Vec<Profile> {
        let mut found = vec![Profile {
            uuid: HOME_UUID.to_owned(),
            name: "HomeNet".to_owned(),
            kind: "802-11-wireless".to_owned(),
            vpn_kind: String::new(),
            active: true,
        }];
        found.extend(self.vpns());
        found
    }

    fn details(&self, _uuid: &str) -> Res<Details> {
        Ok(self.saved.borrow().clone())
    }

    fn set_ip(&self, uuid: &str, family: u8, method: &str, manual: Option<ManualIp>) -> Res<()> {
        self.calls.borrow_mut().push(Call::SetIp(uuid.to_owned(), family, method.to_owned(), manual.clone()));
        let config = IpConfig { method: method.to_owned(), manual };
        let mut saved = self.saved.borrow_mut();
        if family == 4 {
            saved.ip4 = config;
        } else {
            saved.ip6 = config;
        }
        Ok(())
    }

    fn set_autoconnect(&self, _uuid: &str, enabled: bool) -> Res<()> {
        self.saved.borrow_mut().autoconnect = enabled;
        Ok(())
    }

    fn set_metered(&self, _uuid: &str, value: &str) -> Res<()> {
        value.clone_into(&mut self.saved.borrow_mut().metered);
        Ok(())
    }

    fn set_mac_policy(&self, _uuid: &str, policy: &str) -> Res<()> {
        policy.clone_into(&mut self.saved.borrow_mut().mac_policy);
        Ok(())
    }

    fn set_proxy(&self, _uuid: &str, pac_url: &str) -> Res<()> {
        pac_url.clone_into(&mut self.saved.borrow_mut().proxy);
        Ok(())
    }

    fn import_vpn(&self, path: &str) -> Res<String> {
        self.calls.borrow_mut().push(Call::ImportVpn(path.to_owned()));
        Ok("Imported".to_owned())
    }

    fn create_vpn(&self, spec: &VpnSetupSpec) -> Res<String> {
        self.calls.borrow_mut().push(Call::CreateVpn(Box::new(spec.clone())));
        Ok(format!("Created VPN '{}'", spec.name.trim()))
    }

    fn delete_connection(&self, uuid: &str) -> Res<String> {
        self.calls.borrow_mut().push(Call::DeleteConnection(uuid.to_owned()));
        Ok("Removing Office…".to_owned())
    }

    fn generate_wireguard_keypair(&self) -> Res<(String, String)> {
        self.calls.borrow_mut().push(Call::GenerateWgKeypair);
        Ok(("FAKE_WG_PRIVATE_KEY=".to_owned(), "FAKE_WG_PUBLIC_KEY=".to_owned()))
    }

    fn connect_wifi(&self, ssid: &str, password: &str, hidden: bool) -> Res<String> {
        if !password.is_empty() && password.chars().count() < 8 {
            return Err(SettingError::new("a Wi-Fi password has 8 to 63 characters"));
        }
        self.calls.borrow_mut().push(Call::ConnectWifi(ssid.to_owned(), password.to_owned(), hidden));
        Ok(format!("Connecting to {ssid}…"))
    }

    fn forget(&self, ssid: &str) -> Res<String> {
        self.calls.borrow_mut().push(Call::Forget(ssid.to_owned()));
        Ok(format!("Forgetting {ssid}…"))
    }

    fn toggle(&self, uuid: &str) -> Res<String> {
        self.calls.borrow_mut().push(Call::Toggle(uuid.to_owned()));
        self.vpn_active.set(!self.vpn_active.get());
        Ok(if self.vpn_active.get() { "Connecting Office…" } else { "Disconnecting Office…" }.to_owned())
    }

    fn wifi_adapters(&self) -> Vec<WifiAdapterInfo> {
        self.adapters.borrow().clone()
    }

    fn set_monitor_mode(&self, iface: &str, enable: bool) -> Res<String> {
        self.calls.borrow_mut().push(Call::SetMonitorMode(iface.to_owned(), enable));
        for adapter in self.adapters.borrow_mut().iter_mut() {
            if adapter.interface == iface {
                adapter.monitor_active = enable;
            }
        }
        Ok(format!("Monitor mode {} on {iface}", if enable { "enabled" } else { "disabled" }))
    }

    fn connection_password(&self, _uuid: &str) -> Res<Option<String>> {
        Ok(self.secret.borrow().clone())
    }

    fn set_zone(&self, uuid: &str, zone: &str) -> Res<()> {
        self.calls.borrow_mut().push(Call::SetZone(uuid.to_owned(), zone.to_owned()));
        zone.clone_into(&mut self.saved.borrow_mut().zone);
        Ok(())
    }

    fn active_summary(&self) -> Option<ActiveNetworkSummary> {
        let zone = self.saved.borrow().zone.clone();
        let active_zone = if zone == "home" { "home".to_owned() } else { "public".to_owned() };
        Some(ActiveNetworkSummary {
            name: "HomeNet".to_owned(),
            uuid: HOME_UUID.to_owned(),
            interface: "wlan0".to_owned(),
            zone: active_zone,
            summary_line: "HomeNet · wlan0 · 5 GHz (Ch 36) · 80% · 866 Mbps".to_owned(),
            addressing_line: "192.168.1.42/24 · Gateway 192.168.1.1 · DNS 1.1.1.1".to_owned(),
            is_wifi: true,
        })
    }

    fn start_speed_test(&self, on_update: Rc<dyn Fn(String)>) -> Res<String> {
        self.calls.borrow_mut().push(Call::SpeedTest);
        let summary = "Down 450.0 Mbps · Up 320.0 Mbps · Ping 12.0 ms (Jitter 1.4 ms) (Cloudflare)".to_owned();
        on_update(summary);
        Ok("Running Internet speed test…".to_owned())
    }

    fn share_adapters(&self) -> Vec<ShareAdapter> {
        vec![
            ShareAdapter {
                key: "wifi:wlan0".into(),
                interface: "wlan0".into(),
                bus: ShareBus::Wifi,
                label: "Wi-Fi Hotspot — wlan0".into(),
            },
            ShareAdapter {
                key: "thunderbolt:thunderbolt0".into(),
                interface: "thunderbolt0".into(),
                bus: ShareBus::Thunderbolt,
                label: "Thunderbolt PC-to-PC — thunderbolt0".into(),
            },
            ShareAdapter {
                key: "usb:enp66s0u2u4".into(),
                interface: "enp66s0u2u4".into(),
                bus: ShareBus::Usb,
                label: "USB / USB-C Connection — enp66s0u2u4".into(),
            },
            ShareAdapter {
                key: "ethernet:eth0".into(),
                interface: "eth0".into(),
                bus: ShareBus::Ethernet,
                label: "Ethernet NIC — eth0".into(),
            },
            ShareAdapter {
                key: "bluetooth:hci0".into(),
                interface: "hci0".into(),
                bus: ShareBus::Bluetooth,
                label: "Bluetooth Tethering (PAN) — hci0".into(),
            },
        ]
    }

    fn active_shares(&self) -> Vec<ActiveShare> {
        self.shares.borrow().clone()
    }

    fn start_sharing(&self, spec: &ShareSpec) -> Res<String> {
        self.calls.borrow_mut().push(Call::StartSharing(Box::new(spec.clone())));
        let iface = spec.target.split_once(':').map_or("", |(_, i)| i).to_owned();
        let name = if spec.name.trim().is_empty() { format!("NeoDesk Share ({iface})") } else { spec.name.clone() };
        self.shares.borrow_mut().push(ActiveShare {
            uuid: "share-uuid-1".into(),
            name: name.clone(),
            interface: iface.clone(),
            summary: format!("{} ({iface}) · {}", spec.target, spec.access_level),
            bluetooth_adapter: spec.target.starts_with("bluetooth:").then_some(iface),
        });
        Ok(format!("Sharing Internet over {name}"))
    }

    fn stop_sharing(&self, share: &ActiveShare) -> Res<String> {
        self.calls.borrow_mut().push(Call::StopSharing(share.uuid.clone()));
        self.shares.borrow_mut().retain(|s| s.uuid != share.uuid);
        Ok(format!("Stopped sharing '{}'", share.name))
    }

    fn hotspot_profiles(&self) -> neodesk_core::hotspot::HotspotProfileStore {
        self.hotspot_store.borrow().clone()
    }

    fn save_hotspot_profile(&self, profile: neodesk_core::hotspot::HotspotProfile) -> Res<String> {
        let name = profile.name.trim().to_owned();
        let id = self.hotspot_store.borrow_mut().upsert(profile).map_err(SettingError)?;
        self.calls.borrow_mut().push(Call::SaveHotspotProfile(id));
        Ok(format!("Saved hotspot profile '{name}'"))
    }

    fn delete_hotspot_profile(&self, id: &str) -> Res<String> {
        let removed = self.hotspot_store.borrow_mut().delete(id).map_err(SettingError)?;
        self.calls.borrow_mut().push(Call::DeleteHotspotProfile(id.to_owned()));
        Ok(format!("Deleted hotspot profile '{removed}'"))
    }

    fn start_hotspot_profile(&self, profile: &neodesk_core::hotspot::HotspotProfile) -> Res<String> {
        profile.validate().map_err(SettingError)?;
        self.calls.borrow_mut().push(Call::StartHotspotProfile(profile.id.clone()));
        Ok(format!("Starting {} Hotspot '{}'…", profile.name, profile.ssid))
    }
}

/// Records what the page asks for.
pub struct FakeBluetooth {
    /// (what, path) asked.
    pub calls: RefCell<Vec<(String, String)>>,
    /// Bluetooth is on.
    pub on: Cell<bool>,
    /// Visible to others.
    pub visible: Cell<bool>,
    /// The adapter's name.
    pub alias: RefCell<String>,
    /// Looking for devices.
    pub looking: Cell<bool>,
    /// The trusted devices.
    pub trusted: RefCell<BTreeSet<String>>,
}

impl Default for FakeBluetooth {
    fn default() -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            on: Cell::new(true),
            visible: Cell::new(false),
            alias: RefCell::new("laptop".to_owned()),
            looking: Cell::new(false),
            trusted: RefCell::new([SPEAKER.to_owned()].into_iter().collect()),
        }
    }
}

impl FakeBluetooth {
    fn record(&self, what: &str, path: &str, result: &str) -> String {
        self.calls.borrow_mut().push((what.to_owned(), path.to_owned()));
        result.to_owned()
    }
}

impl BluetoothService for FakeBluetooth {
    fn powered(&self) -> Res<bool> {
        Ok(self.on.get())
    }

    fn set_powered(&self, on: bool) -> Res<()> {
        self.on.set(on);
        Ok(())
    }

    fn discoverable(&self) -> Res<bool> {
        Ok(self.visible.get())
    }

    fn set_discoverable(&self, on: bool) -> Res<()> {
        self.visible.set(on);
        Ok(())
    }

    fn name(&self) -> Res<String> {
        Ok(self.alias.borrow().clone())
    }

    fn set_name(&self, alias: &str) -> Res<()> {
        alias.clone_into(&mut self.alias.borrow_mut());
        Ok(())
    }

    fn scanning(&self) -> Res<bool> {
        Ok(self.looking.get())
    }

    fn scan(&self, on: bool) -> Res<()> {
        self.looking.set(on);
        Ok(())
    }

    fn devices(&self) -> Vec<Device> {
        let trusted = self.trusted.borrow();
        let device = |path: &str, name: &str, address: &str, paired, connected, icon: &str, battery| Device {
            path: path.to_owned(),
            name: name.to_owned(),
            address: address.to_owned(),
            paired,
            connected,
            trusted: trusted.contains(path),
            icon: icon.to_owned(),
            battery,
        };
        vec![
            device(SPEAKER, "Speaker", "BB", true, true, "audio-speakers", Some(80)),
            device(PHONE, "Phone", "AA", true, false, "phone", None),
            Device { trusted: false, ..device(WATCH, "Watch", "CC", false, false, "watch", None) },
        ]
    }

    fn pair(&self, path: &str) -> Res<String> {
        Ok(self.record("pair", path, "Pairing…"))
    }

    fn connect(&self, path: &str) -> Res<String> {
        Ok(self.record("connect", path, "Connecting…"))
    }

    fn disconnect(&self, path: &str) -> Res<String> {
        Ok(self.record("disconnect", path, "Disconnecting…"))
    }

    fn forget(&self, path: &str) -> Res<String> {
        Ok(self.record("forget", path, "Forgotten"))
    }

    fn set_trusted(&self, path: &str, on: bool) -> Res<()> {
        let mut trusted = self.trusted.borrow_mut();
        if on {
            trusted.insert(path.to_owned());
        } else {
            trusted.remove(path);
        }
        Ok(())
    }
}

/// The PipeWire fixture the Python tests read (`tests/fixtures/pipewire/dump.json`).
///
/// # Panics
/// It cannot be read (a test's failure).
#[must_use]
pub fn pipewire_dump() -> String {
    let path =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../tests/fixtures/pipewire/dump.json");
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// Stands in for the PipeWire tools: answers pw-dump from `dump` and records every other command.
#[derive(Clone)]
pub struct Recorder {
    /// What pw-dump prints.
    pub dump: String,
    /// Every other command.
    pub calls: Rc<RefCell<Vec<Vec<String>>>>,
}

impl Recorder {
    /// Answering pw-dump with `dump`.
    #[must_use]
    pub fn new(dump: &str) -> Self {
        Self { dump: dump.to_owned(), calls: Rc::new(RefCell::new(Vec::new())) }
    }

    /// As a tool runner.
    #[must_use]
    pub fn runner(&self) -> Runner {
        let (dump, calls) = (self.dump.clone(), Rc::clone(&self.calls));
        Rc::new(move |args: &[&str]| {
            if args == ["pw-dump"] {
                return Ok(dump.clone());
            }
            calls.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
            Ok(String::new())
        })
    }

    /// The recorded commands.
    #[must_use]
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.borrow().clone()
    }
}

/// A meter that remembers its targets and reads a quarter level.
#[derive(Default)]
pub struct FakeMeter {
    /// Where it was asked to listen.
    pub targets: RefCell<Vec<String>>,
    level: Level,
}

impl InputMeter for FakeMeter {
    fn level(&self) -> Level {
        self.level.clone()
    }

    fn start(&self, target: &str) {
        self.targets.borrow_mut().push(target.to_owned());
        self.level.set(0.25);
    }

    fn stop(&self) {
        self.level.set(0.0);
    }
}

/// A page's controls by label (the Python tests' `controls`).
#[must_use]
pub fn controls(spec: &PageSpec) -> Vec<(String, Control)> {
    (spec.basic)()
        .into_iter()
        .chain((spec.advanced)())
        .flat_map(|section| section.controls)
        .map(|control| (control.label().to_owned(), control))
        .collect()
}

/// The control labelled `label`.
///
/// # Panics
/// There is none (a test's failure).
#[must_use]
pub fn control(spec: &PageSpec, label: &str) -> Control {
    controls(spec).into_iter().find(|(l, _)| l == label).map_or_else(|| panic!("no {label}"), |(_, c)| c)
}

/// A Rows control's rows.
///
/// # Panics
/// It is not a Rows control, or cannot be read.
#[must_use]
pub fn rows_of(control: &Control) -> Vec<Row> {
    let Control::Rows(rows) = control else { panic!("{} is not a list", control.label()) };
    (rows.rows)().unwrap_or_else(|err| panic!("{err}"))
}

/// The action labelled `label` on `row`.
///
/// # Panics
/// There is none.
#[must_use]
pub fn action_of(row: &Row, label: &str) -> RowAction {
    row.actions.iter().find(|a| a.label == label).cloned().unwrap_or_else(|| panic!("no {label} on {}", row.title))
}

/// Run a row action with `text`.
///
/// # Panics
/// It failed.
#[must_use]
pub fn run(action: &RowAction, text: &str) -> String {
    (action.run)(text.to_owned()).unwrap_or_else(|err| panic!("{err}")).unwrap_or_default()
}

/// What a control reads, as text (a switch "true"/"false", a slider its number), or its problem.
///
/// # Errors
/// The control's problem.
///
/// # Panics
/// The control reads nothing (a button, a meter, a list).
pub fn read(control: &Control) -> Result<String, String> {
    let shown = match control {
        Control::Toggle(c) => (c.get)().map(|v| v.to_string()),
        Control::Choice(c) => (c.get)(),
        Control::Slider(c) => (c.get)().map(crate::settings::controls::fmt_g),
        Control::Text(c) => (c.get)(),
        Control::Info(c) => (c.get)(),
        Control::Items(c) => (c.get)().map(|items| items.join("|")),
        other => panic!("{} reads nothing", other.label()),
    };
    shown.map_err(|err| err.0)
}

/// Apply `value` to a control (a switch takes "true"/"false", a slider a number).
///
/// # Errors
/// The control refused it.
///
/// # Panics
/// The control takes nothing typed.
pub fn change(control: &Control, value: &str) -> Res<()> {
    match control {
        Control::Toggle(c) => (c.set)(value == "true"),
        Control::Choice(c) => (c.set)(value.to_owned()),
        Control::Slider(c) => (c.set)(value.parse().unwrap_or_else(|err| panic!("{value}: {err}"))),
        Control::Text(c) => (c.set)(value.to_owned()),
        Control::Items(c) => (c.set)(value.split('|').map(str::to_owned).collect()),
        other => panic!("{} takes nothing", other.label()),
    }
}

/// A menu's options.
///
/// # Panics
/// It is not a menu, or cannot be read.
#[must_use]
pub fn options_of(control: &Control) -> Vec<(String, String)> {
    let Control::Choice(choice) = control else { panic!("{} is not a menu", control.label()) };
    (choice.options)().unwrap_or_else(|err| panic!("{err}"))
}

/// A group's controls.
///
/// # Panics
/// It is not a group, or cannot be read.
#[must_use]
pub fn children(control: &Control) -> Vec<Control> {
    let Control::Group(group) = control else { panic!("{} is not a group", control.label()) };
    (group.controls)().unwrap_or_else(|err| panic!("{err}"))
}

/// Press a button; its message.
///
/// # Errors
/// It failed.
///
/// # Panics
/// It is not a button.
pub fn press(control: &Control) -> Result<String, String> {
    let Control::Action(action) = control else { panic!("{} is not a button", control.label()) };
    (action.run)().map(Option::unwrap_or_default).map_err(|err| err.0)
}
