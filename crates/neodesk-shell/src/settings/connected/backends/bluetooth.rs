// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Bluetooth through BlueZ's D-Bus API: the adapter, devices, pairing (with a code-confirming agent), battery
//! (`neodesk.settings.backends.bluetooth`).
//!
//! Reads and quick changes are synchronous GDBus calls on Settings' thread, as the Python page made them; long
//! operations (pairing, connecting) are asynchronous and their outcome is reported through `on_done`.

use std::rc::Rc;

use gio::prelude::*;

use crate::settings::context::Desktop;
use crate::settings::controls::{Res, SettingError};
use crate::settings::tools;
use crate::settings::view::{Answer, FieldView, QuestionView};

/// BlueZ's bus name.
pub const BLUEZ: &str = "org.bluez";
/// An adapter.
pub const ADAPTER: &str = "org.bluez.Adapter1";
/// A device.
pub const DEVICE: &str = "org.bluez.Device1";
/// A device's battery.
pub const BATTERY: &str = "org.bluez.Battery1";
/// Where agents register.
pub const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
/// The agent manager's object.
pub const AGENT_MANAGER_PATH: &str = "/org/bluez";
/// The standard properties interface.
pub const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// The standard object manager interface.
pub const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
/// Where NeoDesk's pairing agent is.
pub const AGENT_PATH: &str = "/org/neodesk/bluetooth_agent";
/// The agent's interface.
pub const AGENT_INTERFACE: &str = "org.bluez.Agent1";
/// What the agent answers when the user says no.
pub const REJECTED: &str = "org.bluez.Error.Rejected";
/// The highest six-digit code.
pub const MAX_PASSKEY: u32 = 999_999;
/// How long a call may take.
pub const CALL_TIMEOUT_MS: i32 = 10_000;
/// How long pairing may take.
pub const PAIR_TIMEOUT_MS: i32 = 60_000;
/// The Bluetooth name limit, in bytes.
pub const MAX_ALIAS: usize = 248;
/// The agent's capability: it shows a code and asks yes or no.
pub const CAPABILITY: &str = "DisplayYesNo";
/// The agent's interface, as the Python agent registered it.
pub const AGENT_XML: &str = r#"
<node><interface name="org.bluez.Agent1">
  <method name="Release"/>
  <method name="RequestPinCode"><arg type="o" direction="in"/><arg type="s" direction="out"/></method>
  <method name="DisplayPinCode"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestPasskey"><arg type="o" direction="in"/><arg type="u" direction="out"/></method>
  <method name="DisplayPasskey">
    <arg type="o" direction="in"/><arg type="u" direction="in"/><arg type="q" direction="in"/>
  </method>
  <method name="RequestConfirmation"><arg type="o" direction="in"/><arg type="u" direction="in"/></method>
  <method name="RequestAuthorization"><arg type="o" direction="in"/></method>
  <method name="AuthorizeService"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="Cancel"/>
</interface></node>
"#;

/// What a finished operation tells the user.
pub type Done = Rc<dyn Fn(&str)>;

/// A paired or nearby device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Its object path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// Its address.
    pub address: String,
    /// It is paired.
    pub paired: bool,
    /// It is connected.
    pub connected: bool,
    /// It connects without asking.
    pub trusted: bool,
    /// Its icon name.
    pub icon: String,
    /// Its battery, percent.
    pub battery: Option<i64>,
}

/// What the Bluetooth page asks of BlueZ (tests pass a fake).
pub trait BluetoothService {
    /// Whether Bluetooth is on.
    ///
    /// # Errors
    /// BlueZ did not answer.
    fn powered(&self) -> Res<bool>;
    /// Switch Bluetooth on or off.
    ///
    /// # Errors
    /// No adapter, or BlueZ refused.
    fn set_powered(&self, on: bool) -> Res<()>;
    /// Whether other devices can find this computer.
    ///
    /// # Errors
    /// BlueZ did not answer.
    fn discoverable(&self) -> Res<bool>;
    /// Let other devices find this computer.
    ///
    /// # Errors
    /// No adapter, or BlueZ refused.
    fn set_discoverable(&self, on: bool) -> Res<()>;
    /// The adapter's name others see.
    ///
    /// # Errors
    /// BlueZ did not answer.
    fn name(&self) -> Res<String>;
    /// Rename the adapter.
    ///
    /// # Errors
    /// Not a valid name, no adapter, or BlueZ refused.
    fn set_name(&self, alias: &str) -> Res<()>;
    /// Whether the adapter is looking for devices.
    ///
    /// # Errors
    /// BlueZ did not answer.
    fn scanning(&self) -> Res<bool>;
    /// Start or stop looking for nearby devices.
    ///
    /// # Errors
    /// No adapter, or BlueZ refused.
    fn scan(&self, on: bool) -> Res<()>;
    /// Paired devices first, then nearby ones with a name.
    fn devices(&self) -> Vec<Device>;
    /// Pair, then trust and connect.
    ///
    /// # Errors
    /// Never (the outcome is reported later); kept for the fakes' sake.
    fn pair(&self, path: &str) -> Res<String>;
    /// Connect a paired device.
    ///
    /// # Errors
    /// As [`Self::pair`].
    fn connect(&self, path: &str) -> Res<String>;
    /// Disconnect a device.
    ///
    /// # Errors
    /// As [`Self::pair`].
    fn disconnect(&self, path: &str) -> Res<String>;
    /// Unpair and remove a device.
    ///
    /// # Errors
    /// No adapter, or BlueZ refused.
    fn forget(&self, path: &str) -> Res<String>;
    /// A trusted device connects without asking.
    ///
    /// # Errors
    /// BlueZ refused.
    fn set_trusted(&self, path: &str, on: bool) -> Res<()>;
}

/// The value inside a `v`.
fn inner(value: &glib::Variant) -> glib::Variant {
    if value.type_() == glib::VariantTy::VARIANT {
        value.as_variant().unwrap_or_else(|| value.clone())
    } else {
        value.clone()
    }
}

/// An `a{sv}` as (name, value) pairs, in order.
fn entries(dict: &glib::Variant) -> Vec<(String, glib::Variant)> {
    dict.iter()
        .filter_map(|entry| {
            let key = entry.try_child_value(0)?.str()?.to_owned();
            Some((key, inner(&entry.try_child_value(1)?)))
        })
        .collect()
}

fn find<'a>(props: &'a [(String, glib::Variant)], name: &str) -> Option<&'a glib::Variant> {
    props.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

/// Python's truth of an unpacked value.
fn truthy(value: Option<&glib::Variant>) -> bool {
    let Some(value) = value else { return false };
    if let Some(flag) = value.get::<bool>() {
        return flag;
    }
    if let Some(text) = value.str() {
        return !text.is_empty();
    }
    integer(value).is_some_and(|n| n != 0) || (value.is_container() && value.n_children() > 0)
}

/// An integer of any D-Bus integer type (Python's `isinstance(x, int)` of an unpacked value, bool aside).
fn integer(value: &glib::Variant) -> Option<i64> {
    value
        .get::<u8>()
        .map(i64::from)
        .or_else(|| value.get::<i16>().map(i64::from))
        .or_else(|| value.get::<u16>().map(i64::from))
        .or_else(|| value.get::<i32>().map(i64::from))
        .or_else(|| value.get::<u32>().map(i64::from))
        .or_else(|| value.get::<i64>())
        .or_else(|| value.get::<u64>().and_then(|n| i64::try_from(n).ok()))
}

fn text(value: Option<&glib::Variant>) -> String {
    value.and_then(|v| v.str().map(str::to_owned)).unwrap_or_default()
}

/// `name or fallback` for unpacked strings.
fn text_or(value: Option<&glib::Variant>, fallback: &str) -> String {
    if truthy(value) { text(value) } else { fallback.to_owned() }
}

/// The devices of a `GetManagedObjects` reply (`a{oa{sa{sv}}}`), as the page lists them: unnamed beacons left out,
/// paired ones first, then connected, then by name.
#[must_use]
pub fn devices_from(objects: &glib::Variant) -> Vec<Device> {
    let mut found = Vec::new();
    for object in objects.iter() {
        let (Some(path), Some(interfaces)) = (object.try_child_value(0), object.try_child_value(1)) else { continue };
        let path = path.str().unwrap_or_default().to_owned();
        let interfaces = entries_of_interfaces(&interfaces);
        let Some((_, props)) = interfaces.iter().find(|(name, _)| name == DEVICE) else { continue };
        let alias = find(props, "Alias");
        let name = if truthy(alias) { text(alias) } else { text_or(find(props, "Name"), "") };
        let paired = truthy(find(props, "Paired"));
        let address = text(find(props, "Address"));
        if name.is_empty() || (!paired && name.replace('-', ":") == address) {
            continue;
        }
        let battery = interfaces
            .iter()
            .find(|(name, _)| name == BATTERY)
            .and_then(|(_, b)| find(b, "Percentage").filter(|v| v.get::<bool>().is_none()).and_then(integer));
        found.push(Device {
            path,
            name,
            address,
            paired,
            connected: truthy(find(props, "Connected")),
            trusted: truthy(find(props, "Trusted")),
            icon: text_or(find(props, "Icon"), "bluetooth"),
            battery,
        });
    }
    found.sort_by(|a, b| {
        (!a.paired, !a.connected, a.name.to_lowercase()).cmp(&(!b.paired, !b.connected, b.name.to_lowercase()))
    });
    found
}

fn entries_of_interfaces(interfaces: &glib::Variant) -> Vec<(String, Vec<(String, glib::Variant)>)> {
    interfaces
        .iter()
        .filter_map(|entry| Some((entry.try_child_value(0)?.str()?.to_owned(), entries(&entry.try_child_value(1)?))))
        .collect()
}

/// The first adapter's path (sorted) in a `GetManagedObjects` reply.
#[must_use]
pub fn adapter_from(objects: &glib::Variant) -> Option<String> {
    let mut adapters: Vec<String> = objects
        .iter()
        .filter_map(|object| {
            let path = object.try_child_value(0)?.str()?.to_owned();
            let interfaces = entries_of_interfaces(&object.try_child_value(1)?);
            interfaces.iter().any(|(name, _)| name == ADAPTER).then_some(path)
        })
        .collect();
    adapters.sort();
    adapters.into_iter().next()
}

/// The adapter name a user typed is 1 to 248 bytes (checked before trimming, as the Python page checked it).
///
/// # Errors
/// It is not.
pub fn check_name(alias: &str) -> Res<String> {
    let trimmed = neodesk_core::pyrepr::strip(alias);
    if trimmed.is_empty() || alias.len() > MAX_ALIAS {
        return Err(SettingError(format!("the Bluetooth name has 1 to {MAX_ALIAS} bytes")));
    }
    Ok(trimmed.to_owned())
}

/// A typed six-digit pairing code.
///
/// # Errors
/// Not up to six decimal digits (Python's `ValueError` message).
pub fn passkey(text: &str) -> Result<u32, String> {
    let code = neodesk_core::pyrepr::strip(text);
    let wrong = || "the code is the 6 digits shown on the device".to_owned();
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(wrong());
    }
    let digits = code.trim_start_matches('0');
    if digits.len() > MAX_PASSKEY.to_string().len() {
        return Err(wrong());
    }
    let value: u32 = if digits.is_empty() { 0 } else { digits.parse().map_err(|_| wrong())? };
    if value > MAX_PASSKEY { Err(wrong()) } else { Ok(value) }
}

/// BlueZ for Settings (the first adapter).
pub struct Bluetooth {
    bus: gio::DBusConnection,
    on_done: Done,
}

impl Bluetooth {
    /// BlueZ on `bus` (the system bus; tests pass a private one).
    #[must_use]
    pub fn new(bus: gio::DBusConnection, on_done: Done) -> Self {
        Self { bus, on_done }
    }

    /// The bus BlueZ is on.
    #[must_use]
    pub fn bus(&self) -> &gio::DBusConnection {
        &self.bus
    }

    /// What finished operations tell the user.
    #[must_use]
    pub fn on_done(&self) -> Done {
        Rc::clone(&self.on_done)
    }

    fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<&glib::Variant>,
    ) -> Result<glib::Variant, glib::Error> {
        self.bus.call_sync(
            Some(BLUEZ),
            path,
            interface,
            method,
            args,
            None,
            gio::DBusCallFlags::NONE,
            CALL_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
    }

    fn objects(&self) -> Option<glib::Variant> {
        self.call("/", OBJECT_MANAGER, "GetManagedObjects", None).ok().and_then(|reply| reply.try_child_value(0))
    }

    /// The adapter's object path (None: no Bluetooth hardware or BlueZ not running).
    #[must_use]
    pub fn adapter(&self) -> Option<String> {
        self.objects().and_then(|objects| adapter_from(&objects))
    }

    fn require_adapter(&self) -> Res<String> {
        self.adapter().ok_or_else(|| SettingError::new("no Bluetooth adapter (is bluetooth.service running?)"))
    }

    fn get(&self, path: &str, interface: &str, name: &str) -> Res<glib::Variant> {
        let reply = self
            .call(path, PROPERTIES, "Get", Some(&(interface, name).to_variant()))
            .map_err(|err| SettingError(format!("Bluetooth: {}", tools::message(&err))))?;
        Ok(reply.try_child_value(0).map_or(reply, |v| inner(&v)))
    }

    fn set(&self, path: &str, interface: &str, name: &str, value: &glib::Variant) -> Res<()> {
        set_property(&self.bus, path, interface, name, value)
    }

    fn method(&self, path: &str, interface: &str, method: &str, args: Option<&glib::Variant>) -> Res<()> {
        self.call(path, interface, method, args)
            .map(|_| ())
            .map_err(|err| SettingError(format!("Bluetooth: {}", tools::message(&err))))
    }

    fn adapter_flag(&self, name: &str) -> Res<bool> {
        match self.adapter() {
            Some(path) => Ok(truthy(Some(&self.get(&path, ADAPTER, name)?))),
            None => Ok(false),
        }
    }

    /// A device's name for prompts (the end of its path when it cannot be read).
    #[must_use]
    pub fn device_name(&self, path: &str) -> String {
        match self.get(path, DEVICE, "Alias") {
            Ok(alias) => alias.str().map_or_else(|| alias.print(false).to_string(), str::to_owned),
            Err(_) => path.rsplit('/').next().unwrap_or(path).to_owned(),
        }
    }
}

fn set_property(bus: &gio::DBusConnection, path: &str, interface: &str, name: &str, value: &glib::Variant) -> Res<()> {
    bus.call_sync(
        Some(BLUEZ),
        path,
        PROPERTIES,
        "Set",
        Some(&(interface, name, value).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        CALL_TIMEOUT_MS,
        gio::Cancellable::NONE,
    )
    .map(|_| ())
    .map_err(|err| SettingError(format!("Bluetooth refused: {}", tools::message(&err))))
}

/// What to do when an asynchronous device call succeeds.
enum Then {
    /// Say this.
    Say(&'static str),
    /// Trust the device, then connect it.
    TrustAndConnect,
}

/// Call `method` on a device; report success (or go on) or the error without BlueZ's error name.
fn call_device(bus: &gio::DBusConnection, on_done: &Done, path: &str, method: &'static str, timeout: i32, then: Then) {
    let (finished_bus, on_done, device) = (bus.clone(), Rc::clone(on_done), path.to_owned());
    bus.call(
        Some(BLUEZ),
        path,
        DEVICE,
        method,
        None,
        None,
        gio::DBusCallFlags::NONE,
        timeout,
        gio::Cancellable::NONE,
        move |result| match (result, then) {
            (Err(err), _) => on_done(&format!("{method} failed: {}", tools::plain(&err))),
            (Ok(_), Then::Say(done)) => on_done(done),
            (Ok(_), Then::TrustAndConnect) => {
                if let Err(err) = set_property(&finished_bus, &device, DEVICE, "Trusted", &true.to_variant()) {
                    on_done(&err.0);
                    return;
                }
                call_device(
                    &finished_bus,
                    &on_done,
                    &device,
                    "Connect",
                    CALL_TIMEOUT_MS,
                    Then::Say("Paired and connected"),
                );
            }
        },
    );
}

impl BluetoothService for Bluetooth {
    fn powered(&self) -> Res<bool> {
        self.adapter_flag("Powered")
    }

    fn set_powered(&self, on: bool) -> Res<()> {
        if on {
            // Unblock soft-blocked Bluetooth radios before asking BlueZ to power the adapter on.
            let _ = std::process::Command::new("rfkill")
                .args(["unblock", "bluetooth"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        self.set(&self.require_adapter()?, ADAPTER, "Powered", &on.to_variant())
    }

    fn discoverable(&self) -> Res<bool> {
        self.adapter_flag("Discoverable")
    }

    fn set_discoverable(&self, on: bool) -> Res<()> {
        self.set(&self.require_adapter()?, ADAPTER, "Discoverable", &on.to_variant())
    }

    fn name(&self) -> Res<String> {
        match self.adapter() {
            Some(path) => {
                let alias = self.get(&path, ADAPTER, "Alias")?;
                Ok(alias.str().map_or_else(|| alias.print(false).to_string(), str::to_owned))
            }
            None => Ok(String::new()),
        }
    }

    fn set_name(&self, alias: &str) -> Res<()> {
        let trimmed = check_name(alias)?;
        self.set(&self.require_adapter()?, ADAPTER, "Alias", &trimmed.to_variant())
    }

    fn scanning(&self) -> Res<bool> {
        self.adapter_flag("Discovering")
    }

    fn scan(&self, on: bool) -> Res<()> {
        self.method(&self.require_adapter()?, ADAPTER, if on { "StartDiscovery" } else { "StopDiscovery" }, None)
    }

    fn devices(&self) -> Vec<Device> {
        self.objects().map_or_default(|objects| devices_from(&objects))
    }

    fn pair(&self, path: &str) -> Res<String> {
        call_device(&self.bus, &self.on_done, path, "Pair", PAIR_TIMEOUT_MS, Then::TrustAndConnect);
        Ok("Pairing…".to_owned())
    }

    fn connect(&self, path: &str) -> Res<String> {
        call_device(&self.bus, &self.on_done, path, "Connect", CALL_TIMEOUT_MS, Then::Say("Connected"));
        Ok("Connecting…".to_owned())
    }

    fn disconnect(&self, path: &str) -> Res<String> {
        call_device(&self.bus, &self.on_done, path, "Disconnect", CALL_TIMEOUT_MS, Then::Say("Disconnected"));
        Ok("Disconnecting…".to_owned())
    }

    fn forget(&self, path: &str) -> Res<String> {
        let device = glib::variant::ObjectPath::try_from(path.to_owned())
            .map_err(|_| SettingError(format!("Bluetooth: {path} is not an object path")))?;
        self.method(&self.require_adapter()?, ADAPTER, "RemoveDevice", Some(&(device,).to_variant()))?;
        Ok("Forgotten".to_owned())
    }

    fn set_trusted(&self, path: &str, on: bool) -> Res<()> {
        self.set(path, DEVICE, "Trusted", &on.to_variant())
    }
}

// The pairing agent -------------------------------------------------------------------------------------------------

/// What a prompt's answer becomes in the reply (None: an empty reply), or why it cannot.
type Reply = Box<dyn FnOnce(&Answer) -> Result<Option<glib::Variant>, String>>;

/// A `DisplayYesNo` pairing agent: shows the code and asks the user to confirm it matches.
pub struct Agent {
    _registration: gio::RegistrationId,
}

/// One agent method's question: title, message, fields and how the answer becomes the reply.
fn question(bluetooth: &Bluetooth, method: &str, params: &glib::Variant) -> Option<(QuestionView, Reply)> {
    let device = params.try_child_value(0).and_then(|p| p.str().map(str::to_owned));
    let name = device.as_deref().map_or_default(|d| bluetooth.device_name(d));
    let ask = |title: String, message: String, fields: Vec<FieldView>, reply: Reply| {
        Some((QuestionView { title, message, fields, confirm_label: "Pair".to_owned(), remember_label: None }, reply))
    };
    let field = |key: &str, label: &str| FieldView {
        key: key.to_owned(),
        label: label.to_owned(),
        secret: false,
        value: String::new(),
    };
    match method {
        "RequestConfirmation" => {
            let code = params.try_child_value(1).and_then(|c| c.get::<u32>()).unwrap_or(0);
            ask(
                format!("Pair with {name}?"),
                format!("Check that {name} shows {code:06}."),
                Vec::new(),
                Box::new(|_| Ok(None)),
            )
        }
        "RequestAuthorization" | "AuthorizeService" => {
            ask(format!("Allow {name}?"), format!("{name} wants to connect."), Vec::new(), Box::new(|_| Ok(None)))
        }
        "RequestPinCode" => ask(
            format!("Pair with {name}"),
            "Enter the PIN shown on the device (often 0000).".to_owned(),
            vec![field("pin", "PIN")],
            Box::new(|answer| Ok(Some((answer.value("pin"),).to_variant()))),
        ),
        "RequestPasskey" => ask(
            format!("Pair with {name}"),
            "Enter the 6-digit code shown on the device.".to_owned(),
            vec![field("code", "Code")],
            Box::new(|answer| passkey(&answer.value("code")).map(|code| Some((code,).to_variant()))),
        ),
        _ => None,
    }
}

impl Agent {
    /// Register on `bluetooth`'s bus as BlueZ's default agent; prompts go to `desktop`.
    ///
    /// # Errors
    /// The object cannot be registered, or BlueZ is not running or refused the agent.
    pub fn new(bluetooth: &Rc<Bluetooth>, desktop: &Rc<Desktop>) -> Result<Self, glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(AGENT_XML)?;
        let Some(interface) = node.lookup_interface(AGENT_INTERFACE) else {
            return Err(glib::Error::new(gio::IOErrorEnum::InvalidData, "the agent's interface is missing"));
        };
        let (answering, desktop) = (Rc::clone(bluetooth), Rc::clone(desktop));
        let registration = bluetooth
            .bus
            .register_object(AGENT_PATH, &interface)
            .method_call(move |_, _, _, _, method, params, invocation| {
                answer(&answering, &desktop, method, &params, invocation);
            })
            .build()?;
        let manager = |method: &str, args: glib::Variant| {
            bluetooth.bus.call_sync(
                Some(BLUEZ),
                AGENT_MANAGER_PATH,
                AGENT_MANAGER,
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                CALL_TIMEOUT_MS,
                gio::Cancellable::NONE,
            )
        };
        let path = glib::variant::ObjectPath::try_from(AGENT_PATH.to_owned())
            .map_err(|err| glib::Error::new(gio::IOErrorEnum::InvalidData, &err.to_string()))?;
        manager("RegisterAgent", (path.clone(), CAPABILITY).to_variant())?;
        manager("RequestDefaultAgent", (path,).to_variant())?;
        Ok(Self { _registration: registration })
    }
}

/// Answer one agent call; every call gets a reply (Rejected when the prompt is dismissed or the code is wrong), or
/// BlueZ waits for its timeout.
fn answer(
    bluetooth: &Rc<Bluetooth>,
    desktop: &Rc<Desktop>,
    method: &str,
    params: &glib::Variant,
    invocation: gio::DBusMethodInvocation,
) {
    if let Some((view, reply)) = question(bluetooth, method, params) {
        let on_done = bluetooth.on_done();
        desktop.ask(
            view,
            Box::new(move |answer| {
                let Some(answer) = answer else {
                    invocation.return_dbus_error(REJECTED, "rejected by the user");
                    return;
                };
                match reply(&answer) {
                    Ok(value) => invocation.return_value(value.as_ref()),
                    Err(err) => {
                        invocation.return_dbus_error(REJECTED, &err);
                        on_done(&format!("Pairing cancelled: {err}"));
                    }
                }
            }),
        );
        return;
    }
    if matches!(method, "DisplayPinCode" | "DisplayPasskey") {
        let device = params.try_child_value(0).and_then(|p| p.str().map(str::to_owned)).unwrap_or_default();
        let shown = params
            .try_child_value(1)
            .map(|code| code.str().map_or_else(|| code.print(false).to_string(), str::to_owned));
        bluetooth.on_done()(&format!("Type {} on {}", shown.unwrap_or_default(), bluetooth.device_name(&device)));
    }
    invocation.return_value(None); // Release, Cancel and the codes to type
}
