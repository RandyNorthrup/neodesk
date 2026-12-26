// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Bluetooth for the bar: BlueZ's adapters and devices, cached and kept current by BlueZ's own signals
//! (`neodesk.bar.bluez`).
//!
//! The objects are fetched once; after that every change BlueZ announces (a device appearing or going, a property
//! changing, a battery level) is applied to the cache, so reading it costs nothing. That matters while the Bluetooth
//! flyout scans: BlueZ then reports signal strengths several times a second. When bluetoothd restarts, the cache is
//! fetched again.
//!
//! Actions (connect, disconnect, pair, forget, power, scan) are asynchronous: the bar never waits for a device. Their
//! outcome is told the way desktop-menus' bt-menu told it, as a notification.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use indexmap::IndexMap;
use zbus::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::dbus::notify::Notifier;
use crate::dbus::{self, CallError, Props, Subscription};
use crate::sources::Listeners;
use crate::text::BluetoothState;

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
const AGENT_MANAGER_PATH: &str = "/org/bluez";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const PAIR_TIMEOUT: Duration = Duration::from_secs(60);
const UNBLOCK_SETTLE: Duration = Duration::from_millis(500);
/// Where the bar's pairing agent answers BlueZ.
pub const AGENT_PATH: &str = "/org/neodesk/bar/agent";
const HINTS: [(&str, &str); 6] = [
    ("AuthenticationFailed", "Pairing was refused. Put the device in pairing mode and try again."),
    ("AuthenticationCanceled", "Pairing was cancelled."),
    ("ConnectionAttemptFailed", "The device did not answer. Is it on and in range?"),
    ("br-connection-profile-unavailable", "No audio or input profile is available for it."),
    ("Timeout", "The device did not answer in time."),
    ("AlreadyExists", "It is already paired."),
];

/// An object's interfaces and their properties, in the order BlueZ gave them.
pub type Interfaces = IndexMap<String, Props>;

/// `GetManagedObjects`' answer, in BlueZ's order.
#[derive(serde::Deserialize)]
#[serde(transparent)]
struct Managed(IndexMap<OwnedObjectPath, IndexMap<String, HashMap<String, OwnedValue>>>);

impl zbus::zvariant::Type for Managed {
    const SIGNATURE: &'static zbus::zvariant::Signature =
        <HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>> as zbus::zvariant::Type>::SIGNATURE;
}

/// `InterfacesAdded`' arguments, in BlueZ's order.
#[derive(serde::Deserialize, zbus::zvariant::Type)]
struct Added(OwnedObjectPath, OrderedInterfaces);

#[derive(serde::Deserialize)]
#[serde(transparent)]
struct OrderedInterfaces(IndexMap<String, HashMap<String, OwnedValue>>);

impl zbus::zvariant::Type for OrderedInterfaces {
    const SIGNATURE: &'static zbus::zvariant::Signature =
        <HashMap<String, HashMap<String, OwnedValue>> as zbus::zvariant::Type>::SIGNATURE;
}

/// A device as the flyout shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Its object path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// BlueZ's icon name for it.
    pub icon: String,
    /// Whether it is paired.
    pub paired: bool,
    /// Whether it is connected.
    pub connected: bool,
    /// Signal strength, while scanning.
    pub rssi: Option<i64>,
    /// Its battery, when it reports one.
    pub battery: Option<i64>,
}

/// A BlueZ error in plain words, when it is a known one.
#[must_use]
pub fn explain(message: &str) -> String {
    HINTS
        .iter()
        .find(|(key, _)| message.contains(key))
        .map_or_else(|| message.to_owned(), |(_, hint)| (*hint).to_owned())
}

/// A pairing question: (title, question, the answer goes here: true for yes).
pub type Confirm = Rc<dyn Fn(String, String, oneshot::Sender<bool>)>;

/// What kind of Bluetooth pairing secret BlueZ is asking the user to enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    /// Legacy PIN code (1–16 UTF-8 bytes, e.g. `"0000"` or `"1234"`).
    PinCode,
    /// Numeric 6-digit passkey (`000000`–`999999`).
    Passkey,
}

impl SecretKind {
    /// Wire/diagnostic name for this secret prompt kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PinCode => "pin",
            Self::Passkey => "passkey",
        }
    }
}

/// An interactive PIN or passkey prompt: `(title, prompt, kind, answer: None if cancelled)`.
pub type PromptSecret = Rc<dyn Fn(String, String, SecretKind, oneshot::Sender<Option<String>>)>;

/// Validate a Bluetooth legacy PIN code (1–16 UTF-8 bytes, matching BlueZ `Agent1.RequestPinCode`).
///
/// # Errors
/// Returns an error description if the PIN is empty or exceeds 16 bytes.
pub fn validate_pin_code(raw: &str) -> Result<String, &'static str> {
    let pin = raw.trim();
    if pin.is_empty() || pin.len() > 16 {
        return Err("PIN code must be 1 to 16 characters");
    }
    Ok(pin.to_owned())
}

/// Validate and parse a Bluetooth 6-digit numeric passkey (`0..=999_999`).
///
/// # Errors
/// Returns an error description if the passkey is not an integer in `0..=999_999`.
pub fn parse_passkey(raw: &str) -> Result<u32, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Passkey must be digits (000000–999999)");
    }
    trimmed.parse::<u32>().ok().filter(|&n| n <= 999_999).ok_or("Passkey must be between 000000 and 999999")
}

/// BlueZ's objects, cached; listeners hear about every change.
pub struct BlueZ {
    bus: Option<Connection>,
    /// Notifications as bt-menu's notify-send sent them.
    pub notify: Notifier,
    objects: RefCell<IndexMap<String, Interfaces>>,
    /// Connected devices' paths, in the order they connected (Waybar's order).
    connected: RefCell<Vec<String>>,
    /// The bar, and an open Bluetooth flyout.
    pub listeners: Listeners,
    subscriptions: RefCell<Vec<Subscription>>,
}

fn props_of(map: HashMap<String, OwnedValue>) -> Props {
    map
}

impl BlueZ {
    /// Follow BlueZ on the system `bus`; notifications go over the `session` bus.
    #[must_use]
    pub fn new(bus: Option<Connection>, session: Option<Connection>) -> Rc<Self> {
        let bluez = Rc::new(Self {
            bus: bus.clone(),
            notify: Notifier::new(session, "Bluetooth", "bluetooth"),
            objects: RefCell::new(IndexMap::new()),
            connected: RefCell::new(Vec::new()),
            listeners: Listeners::default(),
            subscriptions: RefCell::new(Vec::new()),
        });
        let Some(bus) = bus else { return bluez };
        let weak = Rc::downgrade(&bluez);
        let added = dbus::subscribe(
            &bus,
            dbus::rule(None, Some(dbus::OBJECT_MANAGER), Some("InterfacesAdded"), Some("/")),
            {
                let weak = weak.clone();
                move |message| {
                    if let (Some(bluez), Ok(Added(path, interfaces))) = (weak.upgrade(), message.body().deserialize()) {
                        bluez.added(path.as_str(), interfaces.0);
                    }
                }
            },
            || {},
        );
        let removed = dbus::subscribe(
            &bus,
            dbus::rule(None, Some(dbus::OBJECT_MANAGER), Some("InterfacesRemoved"), Some("/")),
            {
                let weak = weak.clone();
                move |message| {
                    if let (Some(bluez), Ok((path, interfaces))) =
                        (weak.upgrade(), message.body().deserialize::<(OwnedObjectPath, Vec<String>)>())
                    {
                        bluez.removed(path.as_str(), &interfaces);
                    }
                }
            },
            || {},
        );
        let changed = dbus::subscribe(
            &bus,
            dbus::rule_in(dbus::PROPERTIES, "PropertiesChanged", "/org/bluez"),
            {
                let weak = weak.clone();
                move |message| {
                    let path = message.header().path().map(ToString::to_string);
                    let body = message.body();
                    let args = body.deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>();
                    if let (Some(bluez), Some(path), Ok((interface, changed, gone))) = (weak.upgrade(), path, args) {
                        bluez.changed(&path, &interface, changed, &gone);
                    }
                }
            },
            || {},
        );
        let restarted = dbus::subscribe(
            &bus,
            dbus::rule(Some(dbus::DBUS), Some(dbus::DBUS), Some("NameOwnerChanged"), Some(dbus::DBUS_PATH)),
            {
                let weak = weak.clone();
                move |message| {
                    let name = message.body().deserialize::<(String, String, String)>().map(|(n, _, _)| n);
                    if let (Some(bluez), Ok(name)) = (weak.upgrade(), name)
                        && name == BLUEZ
                    {
                        bluez.fetch();
                    }
                }
            },
            move || {
                if let Some(bluez) = weak.upgrade() {
                    bluez.fetch();
                }
            },
        );
        bluez.subscriptions.replace(vec![added, removed, changed, restarted]);
        bluez
    }

    // The cache --------------------------------------------------------------------------------------------------

    /// Read every object again (at start, and when bluetoothd restarts).
    pub fn fetch(self: &Rc<Self>) {
        let Some(bus) = self.bus.clone() else { return };
        let weak = Rc::downgrade(self);
        dbus::spawn(async move {
            let reply: Result<Managed, CallError> =
                dbus::call_for(&bus, (BLUEZ, "/", dbus::OBJECT_MANAGER, "GetManagedObjects"), &(), CALL_TIMEOUT).await;
            let Some(bluez) = weak.upgrade() else { return };
            let objects: IndexMap<String, Interfaces> = reply.map_or_else(
                |_| IndexMap::new(),
                |Managed(found)| {
                    found
                        .into_iter()
                        .map(|(path, interfaces)| {
                            (
                                path.to_string(),
                                interfaces.into_iter().map(|(name, props)| (name, props_of(props))).collect(),
                            )
                        })
                        .collect()
                },
            );
            // already connected: in BlueZ's own order, as Waybar lists them at start
            let connected = objects
                .iter()
                .filter(|(_, interfaces)| interfaces.get(DEVICE).is_some_and(|p| dbus::boolean(p, "Connected")))
                .map(|(path, _)| path.clone())
                .collect();
            bluez.objects.replace(objects);
            bluez.connected.replace(connected);
            bluez.listeners.notify();
        });
    }

    fn added(&self, path: &str, interfaces: IndexMap<String, HashMap<String, OwnedValue>>) {
        let connected = interfaces.get(DEVICE).map(|p| dbus::boolean(p, "Connected"));
        {
            let mut objects = self.objects.borrow_mut();
            let held = objects.entry(path.to_owned()).or_default();
            for (name, props) in interfaces {
                held.insert(name, props);
            }
        }
        self.follow_connection(path, connected.unwrap_or(false));
        self.listeners.notify();
    }

    fn removed(&self, path: &str, interfaces: &[String]) {
        {
            let mut objects = self.objects.borrow_mut();
            let empty = objects.get_mut(path).is_none_or(|held| {
                for interface in interfaces {
                    held.shift_remove(interface);
                }
                held.is_empty()
            });
            if empty {
                objects.shift_remove(path);
            }
        }
        if interfaces.iter().any(|i| i == DEVICE) {
            self.follow_connection(path, false);
        }
        self.listeners.notify();
    }

    fn changed(&self, path: &str, interface: &str, changed: HashMap<String, OwnedValue>, gone: &[String]) {
        let connected = changed.get("Connected").map(|v| matches!(**v, Value::Bool(true)));
        {
            let mut objects = self.objects.borrow_mut();
            let Some(held) = objects.get_mut(path) else { return };
            let props = held.entry(interface.to_owned()).or_default();
            props.extend(changed);
            for name in gone {
                props.remove(name);
            }
        }
        if interface == DEVICE
            && let Some(connected) = connected
        {
            self.follow_connection(path, connected);
        }
        self.listeners.notify();
    }

    /// Keep the connected devices in connection order: a device that connects goes last.
    fn follow_connection(&self, path: &str, connected: bool) {
        let mut list = self.connected.borrow_mut();
        list.retain(|p| p != path);
        if connected {
            list.push(path.to_owned());
        }
    }

    // Reading ----------------------------------------------------------------------------------------------------

    /// The first adapter's path and properties (None and empty without one).
    #[must_use]
    pub fn adapter(&self) -> (Option<String>, Props) {
        let objects = self.objects.borrow();
        let mut paths: Vec<&String> =
            objects.iter().filter(|(_, interfaces)| interfaces.contains_key(ADAPTER)).map(|(p, _)| p).collect();
        paths.sort();
        match paths.first() {
            Some(path) => ((*path).clone().into(), objects[*path][ADAPTER].clone()),
            None => (None, Props::new()),
        }
    }

    /// Whether the first adapter is powered.
    #[must_use]
    pub fn powered(&self) -> bool {
        dbus::boolean(&self.adapter().1, "Powered")
    }

    /// Devices with a name (unnamed ones are beacons and other noise), as the flyout lists them.
    #[must_use]
    pub fn devices(&self) -> Vec<DeviceInfo> {
        let objects = self.objects.borrow();
        let mut found = Vec::new();
        for (path, interfaces) in objects.iter() {
            let Some(props) = interfaces.get(DEVICE) else { continue };
            let paired = dbus::boolean(props, "Paired");
            let address = dbus::string(props, "Address");
            let alias = dbus::string(props, "Alias");
            let name = if alias.is_empty() { dbus::string(props, "Name") } else { alias };
            if props.is_empty() || name.is_empty() || (!paired && name.replace('-', ":") == address) {
                continue;
            }
            found.push(DeviceInfo {
                path: path.clone(),
                name,
                icon: dbus::string(props, "Icon"),
                paired,
                connected: dbus::boolean(props, "Connected"),
                rssi: props.get("RSSI").and_then(|v| dbus::value_integer(v)),
                battery: interfaces.get(BATTERY).and_then(|b| dbus::integer(b, "Percentage")),
            });
        }
        found
    }

    /// What the bar's Bluetooth item shows: power, and a connected device (None: no adapter).
    ///
    /// Waybar's choice: of the devices connected to the adapter, the one that connected last (those connected before
    /// the bar started in BlueZ's order), named by its alias.
    #[must_use]
    pub fn state(&self) -> Option<BluetoothState> {
        let (path, adapter) = self.adapter();
        let path = path?;
        let powered = dbus::boolean(&adapter, "Powered");
        let objects = self.objects.borrow();
        for device in self.connected.borrow().iter().rev() {
            let Some(interfaces) = objects.get(device) else { continue };
            let Some(props) = interfaces.get(DEVICE) else { continue };
            let belongs = props.get("Adapter").map_or(path.clone(), |v| dbus::value_string(v));
            if !dbus::boolean(props, "Connected") || belongs != path {
                continue;
            }
            let name = ["Alias", "Name", "Address"]
                .iter()
                .map(|key| dbus::string(props, key))
                .find(|n| !n.is_empty())
                .unwrap_or_default();
            let battery = interfaces.get(BATTERY).and_then(|b| dbus::integer(b, "Percentage"));
            return Some(BluetoothState { powered, device: name, battery });
        }
        Some(BluetoothState { powered, ..BluetoothState::default() })
    }

    // Acting -----------------------------------------------------------------------------------------------------

    fn call(
        &self,
        target: (String, String, String, &'static str),
        timeout: Duration,
        then: impl FnOnce(Result<(), CallError>) + 'static,
    ) {
        self.call_with(target, (), timeout, then);
    }

    fn call_with<B>(
        &self,
        target: (String, String, String, &'static str),
        body: B,
        timeout: Duration,
        then: impl FnOnce(Result<(), CallError>) + 'static,
    ) where
        B: serde::Serialize + zbus::zvariant::DynamicType + 'static,
    {
        let Some(bus) = self.bus.clone() else { return };
        dbus::spawn(async move {
            let (name, path, interface, method) = &target;
            let result = dbus::call(&bus, (name, path, interface, method), &body, timeout).await.map(|_| ());
            then(result);
        });
    }

    /// Start or stop looking for devices (the flyout scans while it is open).
    pub fn scan(&self, on: bool) {
        let (Some(path), _) = self.adapter() else { return };
        let method = if on { "StartDiscovery" } else { "StopDiscovery" };
        self.call((BLUEZ.into(), path, ADAPTER.into(), method), CALL_TIMEOUT, |_| {});
    }

    /// Turn Bluetooth on or off (unblocking it first, as bt-menu did with rfkill), then `then`.
    pub fn power(self: &Rc<Self>, on: bool, then: Option<Box<dyn FnOnce()>>) {
        let (Some(path), _) = self.adapter() else { return };
        if self.bus.is_none() {
            return;
        }
        let this = Rc::clone(self);
        let set_power = move || {
            let notify = this.notify.clone();
            let body = (ADAPTER, "Powered", Value::from(on));
            this.call_with((BLUEZ.into(), path, dbus::PROPERTIES.into(), "Set"), body, CALL_TIMEOUT, move |result| {
                if let Err(err) = result {
                    notify.send("Could not change Bluetooth power", &err.message, None, -1);
                    return;
                }
                notify.say(&format!("Bluetooth {}", if on { "on" } else { "off" }));
                if let Some(then) = then {
                    then();
                }
            });
        };
        if on { unblock(Box::new(set_power)) } else { set_power() }
    }

    /// Connect a paired device (switching Bluetooth on first if needed).
    pub fn connect(self: &Rc<Self>, path: &str, name: &str) {
        if !self.powered() {
            let (this, path, name) = (Rc::clone(self), path.to_owned(), name.to_owned());
            self.power(true, Some(Box::new(move || this.connect(&path, &name))));
            return;
        }
        self.scan(false);
        self.device_call(path, "Connect", format!("Connected to {name}"), format!("Could not connect to {name}"));
    }

    /// Disconnect a device.
    pub fn disconnect(&self, path: &str, name: &str) {
        self.device_call(path, "Disconnect", format!("Disconnected {name}"), format!("Could not disconnect {name}"));
    }

    fn device_call(&self, path: &str, method: &'static str, success: String, failure: String) {
        let notify = self.notify.clone();
        self.call((BLUEZ.into(), path.into(), DEVICE.into(), method), CONNECT_TIMEOUT, move |result| match result {
            Err(err) => notify.send(&failure, &explain(&err.message), None, -1),
            Ok(()) => notify.say(&success),
        });
    }

    /// Unpair and remove a device.
    pub fn forget(&self, path: &str, name: &str) {
        let (Some(adapter), _) = self.adapter() else { return };
        let Ok(device) = zbus::zvariant::ObjectPath::try_from(path.to_owned()) else { return };
        let (notify, name) = (self.notify.clone(), name.to_owned());
        let body = (device,);
        self.call_with((BLUEZ.into(), adapter, ADAPTER.into(), "RemoveDevice"), body, CALL_TIMEOUT, move |result| {
            match result {
                Err(err) => notify.send(&format!("Could not forget {name}"), &explain(&err.message), None, -1),
                Ok(()) => {
                    notify.send(&format!("Forgot {name}"), "Pair it again from Available devices to use it.", None, -1);
                }
            }
        });
    }

    /// Pair, then trust and connect; a pairing agent of the bar's own confirms codes through `confirm` and asks for
    /// PINs / passkeys through `prompt_secret`.
    pub fn pair(self: &Rc<Self>, path: &str, name: &str, confirm: Confirm, prompt_secret: PromptSecret) {
        let Some(bus) = self.bus.clone() else { return };
        self.scan(false);
        let (this, path, name) = (Rc::clone(self), path.to_owned(), name.to_owned());
        dbus::spawn(async move { pair(this, bus, path, name, confirm, prompt_secret).await });
    }
}

/// `rfkill unblock bluetooth`, then `then` once the adapter has had a moment to come up (as bt-menu did).
fn unblock(then: Box<dyn FnOnce()>) {
    let process = gio::Subprocess::newv(
        &[std::ffi::OsStr::new("rfkill"), std::ffi::OsStr::new("unblock"), std::ffi::OsStr::new("bluetooth")],
        gio::SubprocessFlags::STDERR_SILENCE,
    );
    let Ok(process) = process else {
        then();
        return;
    };
    process.wait_async(gio::Cancellable::NONE, move |_| {
        glib::timeout_add_local_once(UNBLOCK_SETTLE, then);
    });
}

/// What the agent asks the bar to do, answered on the main loop.
enum AgentEvent {
    Ask { question: String, answer: oneshot::Sender<bool> },
    AskSecret { prompt: String, kind: SecretKind, answer: oneshot::Sender<Option<String>> },
    Notify { summary: String, body: String },
}

/// A BlueZ pairing agent for one `Pair()` call (served by zbus on its own thread; it asks the bar through a channel).
///
/// A code the device shows is confirmed in a flyout; PINs and passkeys are entered in an interactive prompt; a code
/// to type on the device is shown as a notification.
pub struct Agent {
    device: String,
    name: String,
    events: mpsc::UnboundedSender<AgentEvent>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

impl Agent {
    fn check(&self, device: &zbus::zvariant::ObjectPath<'_>) -> Result<(), AgentError> {
        if device.as_str() == self.device {
            Ok(())
        } else {
            Err(AgentError::Rejected("Not the device being paired".to_owned()))
        }
    }

    async fn ask(&self, question: String, refusal: &str) -> Result<(), AgentError> {
        let (answer, answered) = oneshot::channel();
        let _ = self.events.unbounded_send(AgentEvent::Ask { question, answer });
        match answered.await {
            Ok(true) => Ok(()),
            _ => Err(AgentError::Rejected(refusal.to_owned())),
        }
    }

    async fn ask_secret(&self, prompt: String, kind: SecretKind) -> Result<String, AgentError> {
        let (answer, answered) = oneshot::channel();
        let _ = self.events.unbounded_send(AgentEvent::AskSecret { prompt, kind, answer });
        match answered.await {
            Ok(Some(secret)) => Ok(secret),
            _ => Err(AgentError::Rejected("Pairing cancelled".to_owned())),
        }
    }

    fn tell(&self, summary: String, body: String) {
        let _ = self.events.unbounded_send(AgentEvent::Notify { summary, body });
    }
}

// The method signatures are BlueZ's Agent1 interface: arguments that are not used are still part of it.
// The shape zbus's interface macro requires.
#[allow(clippy::unused_self, clippy::needless_pass_by_value, clippy::used_underscore_binding)]
#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self) {}

    async fn request_pin_code(&self, device: zbus::zvariant::ObjectPath<'_>) -> Result<String, AgentError> {
        self.check(&device)?;
        let raw = self.ask_secret(format!("Enter the PIN code for {}", self.name), SecretKind::PinCode).await?;
        validate_pin_code(&raw).map_err(|msg| AgentError::Rejected(msg.to_owned()))
    }

    fn display_pin_code(&self, device: zbus::zvariant::ObjectPath<'_>, pincode: String) -> Result<(), AgentError> {
        self.check(&device)?;
        self.tell(format!("Pairing with {}", self.name), format!("Type {pincode} on it, then press Enter."));
        Ok(())
    }

    async fn request_passkey(&self, device: zbus::zvariant::ObjectPath<'_>) -> Result<u32, AgentError> {
        self.check(&device)?;
        let raw =
            self.ask_secret(format!("Enter the 6-digit passkey shown on {}", self.name), SecretKind::Passkey).await?;
        parse_passkey(&raw).map_err(|msg| AgentError::Rejected(msg.to_owned()))
    }

    fn display_passkey(
        &self,
        device: zbus::zvariant::ObjectPath<'_>,
        passkey: u32,
        entered: u16,
    ) -> Result<(), AgentError> {
        let _ = entered; // how many digits were typed: the notification says what to type
        self.check(&device)?;
        self.tell(format!("Pairing with {}", self.name), format!("Type {passkey:06} on it, then press Enter."));
        Ok(())
    }

    async fn request_confirmation(
        &self,
        device: zbus::zvariant::ObjectPath<'_>,
        passkey: u32,
    ) -> Result<(), AgentError> {
        self.check(&device)?;
        self.ask(format!("Does {} show {passkey:06}?", self.name), "Code did not match").await
    }

    async fn request_authorization(&self, device: zbus::zvariant::ObjectPath<'_>) -> Result<(), AgentError> {
        self.check(&device)?;
        self.ask(format!("Pair with {}?", self.name), "Declined").await
    }

    fn authorize_service(&self, device: zbus::zvariant::ObjectPath<'_>, uuid: String) -> Result<(), AgentError> {
        let _ = uuid; // any service of the device being paired
        self.check(&device)
    }

    fn cancel(&self) {}
}

/// The bar's pairing agent while it is served: dropping it stops answering (`end` takes it off the bus).
pub struct ServedAgent {
    bus: Connection,
    served: bool,
    answering: glib::JoinHandle<()>,
}

impl ServedAgent {
    /// Take the agent off the bus.
    pub async fn end(self) {
        if self.served {
            let _ = self.bus.object_server().remove::<Agent, _>(AGENT_PATH).await;
        }
        self.answering.abort();
    }
}

/// Serve a pairing agent for the device at `path` on `bus`: confirmation prompts go to `confirm`, PIN/passkey
/// prompts go to `prompt_secret`, and display-only codes go out as notifications (`PairingAgent.serve`).
pub async fn serve_agent(
    bluez: &Rc<BlueZ>,
    bus: &Connection,
    path: &str,
    name: &str,
    confirm: Confirm,
    prompt_secret: PromptSecret,
) -> ServedAgent {
    let (events, mut received) = mpsc::unbounded();
    let agent = Agent { device: path.to_owned(), name: name.to_owned(), events };
    let served = bus.object_server().at(AGENT_PATH, agent).await.unwrap_or(false);
    let (bluez, name) = (Rc::clone(bluez), name.to_owned());
    let answering = dbus::spawn(async move {
        while let Some(event) = received.next().await {
            match event {
                AgentEvent::Notify { summary, body } => bluez.notify.send(&summary, &body, None, -1),
                AgentEvent::Ask { question, answer } => confirm(format!("Pair with {name}"), question, answer),
                AgentEvent::AskSecret { prompt, kind, answer } => {
                    prompt_secret(format!("Pair with {name}"), prompt, kind, answer);
                }
            }
        }
    });
    ServedAgent { bus: bus.clone(), served, answering }
}

/// Register the agent, pair, and clean up when BlueZ answers (all without blocking the bar).
async fn pair(
    bluez: Rc<BlueZ>,
    bus: Connection,
    path: String,
    name: String,
    confirm: Confirm,
    prompt_secret: PromptSecret,
) {
    let agent = serve_agent(&bluez, &bus, &path, &name, confirm, prompt_secret).await;
    let Ok(agent_path) = zbus::zvariant::ObjectPath::try_from(AGENT_PATH) else { return };
    let register = (BLUEZ, AGENT_MANAGER_PATH, AGENT_MANAGER, "RegisterAgent");
    let _ = dbus::call(&bus, register, &(agent_path.clone(), "KeyboardDisplay"), CALL_TIMEOUT).await;
    let paired = dbus::call(&bus, (BLUEZ, &path, DEVICE, "Pair"), &(), PAIR_TIMEOUT).await;
    // finish: the agent goes, whatever the answer
    {
        let bus = bus.clone();
        dbus::spawn(async move {
            let unregister = (BLUEZ, AGENT_MANAGER_PATH, AGENT_MANAGER, "UnregisterAgent");
            let _ = dbus::call(&bus, unregister, &(agent_path,), CALL_TIMEOUT).await;
        });
    }
    agent.end().await;
    if let Err(err) = paired
        && !err.message.contains("AlreadyExists")
    {
        bluez.notify.send(&format!("Could not pair with {name}"), &explain(&err.message), None, -1);
        return;
    }
    let trust = (DEVICE, "Trusted", Value::from(true));
    let _ = dbus::call(&bus, (BLUEZ, &path, dbus::PROPERTIES, "Set"), &trust, CALL_TIMEOUT).await;
    bluez.notify.say(&format!("Paired with {name}"));
    bluez.connect(&path, &name);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_errors_are_explained() {
        assert_eq!(explain("GDBus.Error:org.bluez.Error.Failed: br-connection-profile-unavailable"), HINTS[3].1);
        assert_eq!(explain("something else"), "something else");
    }

    #[test]
    fn validates_pin_codes_and_passkeys() {
        assert_eq!(validate_pin_code("0000"), Ok("0000".to_owned()));
        assert_eq!(validate_pin_code(" 1234 "), Ok("1234".to_owned()));
        assert!(validate_pin_code("").is_err());
        assert!(validate_pin_code("12345678901234567").is_err());

        assert_eq!(parse_passkey("000042"), Ok(42));
        assert_eq!(parse_passkey("999999"), Ok(999_999));
        assert_eq!(parse_passkey("0"), Ok(0));
        assert!(parse_passkey("1000000").is_err());
        assert!(parse_passkey("12ab").is_err());
        assert!(parse_passkey("").is_err());
    }
}
