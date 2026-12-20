// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Settings' connected backends and agents against services on a private bus, as NetworkManager and BlueZ drive
//! them (the Python `tests/integration/{network,bluetooth,agent}_scenario.py` against dbusmock): NetworkManager read
//! through the shared cache and changed through it, the password agent registered (and registered again when
//! NetworkManager restarts) and answering NetworkManager's calls, BlueZ read and changed with GDBus's own error
//! texts, and the pairing agent answering every call.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gio::prelude::*;
use neodesk_services::nm::Nm;
use neodesk_shell::settings::connected::backends::bluetooth::{self as bt, Bluetooth, BluetoothService};
use neodesk_shell::settings::connected::backends::network::{Network, NetworkService};
use neodesk_shell::settings::connected::backends::password_agent::{self as pa, Broker, SecretStore};
use neodesk_shell::settings::context::{Desktop, OnAnswer, Outbox};
use neodesk_shell::settings::view::{Answer, Effect, QuestionView};

const WAIT: Duration = Duration::from_secs(10);
/// How long a test waits to see that something does not happen.
const SETTLE: Duration = Duration::from_secs(1);
const NM: &str = "org.freedesktop.NetworkManager";
const UUID: &str = "11111111-1111-4111-8111-111111111111";

// A private bus and services on it ---------------------------------------------------------------------------------

struct PrivateBus {
    daemon: Child,
    address: String,
    _folder: tempfile::TempDir,
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn private_bus() -> PrivateBus {
    let folder = tempfile::Builder::new().prefix("nd-bus-").tempdir_in("/tmp").unwrap();
    let config = folder.path().join("bus.conf");
    std::fs::write(
        &config,
        format!(
            "<busconfig><type>system</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
             <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
            folder.path().display()
        ),
    )
    .unwrap();
    let mut daemon = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address=1"])
        .env_clear()
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
    assert!(address.starts_with("unix:"), "dbus-daemon did not start: {address:?}");
    PrivateBus { daemon, address: address.trim().to_owned(), _folder: folder }
}

fn connect(address: &str) -> gio::DBusConnection {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE).unwrap()
}

/// What a fake service answers: a reply (None: an empty one) or a D-Bus error (name, message).
type Reply = Result<Option<glib::Variant>, (String, String)>;
/// A fake object's method handler: (sender, method, parameters) → reply.
type Handler = Arc<dyn Fn(&str, &str, &glib::Variant) -> Reply + Send + Sync>;
/// A fake object's property setter: (property, value) → accepted.
type Setter = Arc<dyn Fn(&str, &glib::Variant) -> bool + Send + Sync>;
/// A fake object's property getter.
type Getter = Arc<dyn Fn(&str) -> glib::Variant + Send + Sync>;

/// One fake object: its path, its interfaces (XML), and how it answers.
struct Object {
    path: String,
    xml: String,
    methods: Handler,
    get: Option<Getter>,
    set: Option<Setter>,
}

fn object(path: &str, xml: &str, methods: Handler) -> Object {
    Object { path: path.to_owned(), xml: xml.to_owned(), methods, get: None, set: None }
}

/// A service on its own thread and main loop (as a real one is another process), owning `name`.
struct Service {
    connection: gio::DBusConnection,
    context: glib::MainContext,
    main_loop: glib::MainLoop,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Service {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        let _ = self.connection.close_sync(gio::Cancellable::NONE);
    }
}

impl Service {
    fn start(address: &str, name: &str, objects: Vec<Object>) -> Self {
        let (ready_tx, ready) = mpsc::channel();
        let (address, name) = (address.to_owned(), name.to_owned());
        let thread = std::thread::spawn(move || {
            let context = glib::MainContext::new();
            let main_loop = glib::MainLoop::new(Some(&context), false);
            context
                .with_thread_default(|| {
                    let connection = connect(&address);
                    let mut registrations = Vec::new();
                    for object in objects {
                        let node = gio::DBusNodeInfo::for_xml(&object.xml).unwrap();
                        for interface in node.interfaces() {
                            let (methods, get, set) = (object.methods.clone(), object.get.clone(), object.set.clone());
                            let mut builder = connection.register_object(&object.path, interface).method_call(
                                move |_, sender, _, _, method, params, invocation| match methods(
                                    sender.unwrap_or_default(),
                                    method,
                                    &params,
                                ) {
                                    Ok(value) => invocation.return_value(value.as_ref()),
                                    Err((error, message)) => invocation.return_dbus_error(&error, &message),
                                },
                            );
                            if let Some(get) = get {
                                builder = builder.property(move |_, _, _, _, property| get(property));
                            }
                            if let Some(set) = set {
                                builder =
                                    builder.set_property(move |_, _, _, _, property, value| set(property, &value));
                            }
                            registrations.push(builder.build().unwrap());
                        }
                    }
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(name.as_str(), 0_u32).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            5000,
                            gio::Cancellable::NONE,
                        )
                        .unwrap();
                    ready_tx.send((connection.clone(), context.clone(), main_loop.clone())).unwrap();
                    main_loop.run();
                    drop(registrations);
                })
                .unwrap();
        });
        let (connection, context, main_loop) = ready.recv_timeout(WAIT).unwrap();
        Self { connection, context, main_loop, thread: Some(thread) }
    }

    /// Call `method` on `destination`'s `path` from this service (as the daemon calls its agents): the reply, or the
    /// error's D-Bus name.
    fn call(
        &self,
        destination: &str,
        path: &str,
        interface: &str,
        method: &str,
        args: Option<glib::Variant>,
    ) -> Answered {
        let answered: Answered = Arc::new(Mutex::new(None));
        let (connection, destination, path, interface, method) =
            (self.connection.clone(), destination.to_owned(), path.to_owned(), interface.to_owned(), method.to_owned());
        let result = Arc::clone(&answered);
        self.context.invoke(move || {
            connection.call(
                Some(&destination),
                &path,
                &interface,
                &method,
                args.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                20_000,
                gio::Cancellable::NONE,
                move |reply| {
                    let shown = match reply {
                        Ok(value) => value.print(true).to_string(),
                        Err(err) => {
                            gio::DBusError::remote_error(&err).map_or_else(|| err.to_string(), |n| n.to_string())
                        }
                    };
                    *result.lock().unwrap() = Some(shown);
                },
            );
        });
        answered
    }
}

/// What a call from a service got back (filled when it answers).
type Answered = Arc<Mutex<Option<String>>>;

/// Run this thread's context until `done` (false after [`WAIT`]).
fn spin(context: &glib::MainContext, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(5)); // the service is answering on its own thread
        }
    }
    true
}

fn answered(context: &glib::MainContext, call: &Answered) -> String {
    assert!(spin(context, || call.lock().unwrap().is_some()), "no answer");
    call.lock().unwrap().clone().unwrap()
}

fn on_own_context(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context.with_thread_default(|| test(&context)).unwrap();
}

/// Calls a fake service received: (path, method, parameters as `GVariant` text).
type Calls = Arc<Mutex<Vec<(String, String, String)>>>;

fn recorded(calls: &Calls) -> Vec<(String, String, String)> {
    calls.lock().unwrap().clone()
}

// A fake NetworkManager ------------------------------------------------------------------------------------------

const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
<method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method></interface></node>"#;
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager">
<property name="WirelessEnabled" type="b" access="readwrite"/></interface></node>"#;
const NM_AGENT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.AgentManager">
<method name="RegisterWithCapabilities"><arg type="s" direction="in"/><arg type="u" direction="in"/></method>
<method name="Register"><arg type="s" direction="in"/></method><method name="Unregister"/></interface></node>"#;
const CONNECTION_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
<method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
<method name="Update2"><arg type="a{sa{sv}}" direction="in"/><arg type="u" direction="in"/>
<arg type="a{sv}" direction="in"/><arg type="a{sv}" direction="out"/></method>
<method name="Delete"/></interface></node>"#;

const MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
const CONNECTION_PATH: &str = "/org/freedesktop/NetworkManager/Settings/1";
const PROFILE: &str = "{'connection': {'id': <'Home'>, 'uuid': <'11111111-1111-4111-8111-111111111111'>, \
    'type': <'802-11-wireless'>}, '802-11-wireless': {'ssid': <[byte 0x48, 0x6f, 0x6d, 0x65]>}, \
    '802-11-wireless-security': {'key-mgmt': <'wpa-psk'>}, 'ipv4': {'method': <'auto'>}}";
const OBJECTS: &str = "{objectpath '/org/freedesktop/NetworkManager': {'org.freedesktop.NetworkManager': \
    {'WirelessEnabled': <true>, 'Connectivity': <uint32 4>, 'Devices': <[objectpath \
    '/org/freedesktop/NetworkManager/Devices/1']>, 'ActiveConnections': <@ao []>}}, objectpath \
    '/org/freedesktop/NetworkManager/Settings': {'org.freedesktop.NetworkManager.Settings': {'Connections': \
    <[objectpath '/org/freedesktop/NetworkManager/Settings/1']>}}, objectpath \
    '/org/freedesktop/NetworkManager/Settings/1': {'org.freedesktop.NetworkManager.Settings.Connection': @a{sv} {}}, \
    objectpath '/org/freedesktop/NetworkManager/Devices/1': {'org.freedesktop.NetworkManager.Device': \
    {'DeviceType': <uint32 2>, 'Interface': <'wlan0'>, 'State': <uint32 100>}, \
    'org.freedesktop.NetworkManager.Device.Wireless': {'AccessPoints': <[objectpath \
    '/org/freedesktop/NetworkManager/AccessPoint/1']>, 'ActiveAccessPoint': <objectpath \
    '/org/freedesktop/NetworkManager/AccessPoint/1'>}}, objectpath '/org/freedesktop/NetworkManager/AccessPoint/1': \
    {'org.freedesktop.NetworkManager.AccessPoint': {'Ssid': <[byte 0x48, 0x6f, 0x6d, 0x65]>, 'Strength': <byte 80>, \
    'Flags': <uint32 1>, 'WpaFlags': <uint32 0>, 'RsnFlags': <uint32 256>, 'HwAddress': <'00:11:22:33:44:55'>, \
    'Mode': <uint32 2>, 'Frequency': <uint32 2437>}}}";

fn variant(kind: &str, text: &str) -> glib::Variant {
    glib::Variant::parse(Some(glib::VariantTy::new(kind).unwrap()), text).unwrap()
}

/// NetworkManager with one Wi-Fi adapter, one network and its saved connection; `refuse_registration` refuses
/// agents. Every call is recorded.
fn networkmanager(address: &str, calls: &Calls, refuse_registration: bool) -> Service {
    let record = |calls: &Calls, path: &'static str| {
        let calls = Arc::clone(calls);
        move |method: &str, params: &glib::Variant| {
            calls.lock().unwrap().push((path.to_owned(), method.to_owned(), params.print(true).to_string()));
        }
    };
    let root = record(calls, "/org/freedesktop");
    let manager = record(calls, pa::AGENT_MANAGER_PATH);
    let connection = record(calls, CONNECTION_PATH);
    let setting = record(calls, MANAGER_PATH);
    let objects: Handler = Arc::new(move |_, method, params| {
        root(method, params);
        Ok(Some(glib::Variant::tuple_from_iter([variant("a{oa{sa{sv}}}", OBJECTS)])))
    });
    let agents: Handler = Arc::new(move |_, method, params| {
        manager(method, params);
        if refuse_registration {
            return Err(("org.freedesktop.NetworkManager.AgentManager.PermissionDenied".into(), "not you".into()));
        }
        Ok(None)
    });
    let profile: Handler = Arc::new(move |_, method, params| {
        connection(method, params);
        match method {
            "GetSettings" => Ok(Some(glib::Variant::tuple_from_iter([variant("a{sa{sv}}", PROFILE)]))),
            "Update2" => Ok(Some(glib::Variant::tuple_from_iter([variant("a{sv}", "@a{sv} {}")]))),
            _ => Ok(None),
        }
    });
    let mut manager_object = object(MANAGER_PATH, MANAGER_XML, Arc::new(|_, _, _| Ok(None)));
    manager_object.get = Some(Arc::new(|_| true.to_variant()));
    manager_object.set = Some(Arc::new(move |property, value| {
        setting(&format!("Set {property}"), value);
        true
    }));
    Service::start(
        address,
        NM,
        vec![
            object("/org/freedesktop", OBJECT_MANAGER_XML, objects),
            manager_object,
            object(pa::AGENT_MANAGER_PATH, NM_AGENT_MANAGER_XML, agents),
            object(CONNECTION_PATH, CONNECTION_XML, profile),
        ],
    )
}

type Notes = Rc<RefCell<Vec<String>>>;
type Note = Rc<dyn Fn(&str)>;

/// The account running the test, which owns the private bus's stand-in NetworkManager (in place of root).
fn us() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn notes() -> (Notes, Note) {
    let notes = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&notes);
    (notes, Rc::new(move |message: &str| kept.borrow_mut().push(message.to_owned())))
}

fn network(context: &glib::MainContext, address: &str, on_done: Rc<dyn Fn(&str)>) -> Network {
    let bus = context.block_on(neodesk_services::dbus::connect(zbus::Address::try_from(address))).unwrap();
    let nm = context.block_on(Nm::new(bus));
    Network::new(std::path::Path::new("/"), nm, connect(address), on_done)
}

#[test]
fn networkmanager_is_read_and_changed_through_the_cache() {
    let bus = private_bus();
    let calls: Calls = Arc::default();
    let _nm = networkmanager(&bus.address, &calls, false);
    on_own_context(|context| {
        let (notes, on_done) = notes();
        let network = network(context, &bus.address, on_done);
        let networks = network.networks();
        assert_eq!(networks.len(), 1);
        assert_eq!((networks[0].ssid.as_str(), networks[0].strength), ("Home", 80));
        assert!(networks[0].secured && networks[0].active && networks[0].saved);
        assert!(network.wifi_enabled());
        assert_eq!(network.wired(), []);
        assert!(!network.portal());
        assert_eq!(network.details(UUID).unwrap().metered, "unknown");
        assert_eq!(
            network.details("00000000-0000-0000-0000-000000000000").unwrap_err().0,
            "that connection no longer exists"
        );
        network.set_wifi_enabled(false).unwrap();
        assert!(recorded(&calls).iter().any(|(_, m, v)| m == "Set WirelessEnabled" && v == "false"));
        network.set_metered(UUID, "yes").unwrap();
        assert!(spin(context, || notes.borrow().contains(&"Saved".to_owned())));
        let saves: Vec<String> =
            recorded(&calls).into_iter().filter(|(_, m, _)| m == "Update2").map(|(_, _, v)| v).collect();
        assert_eq!(saves.len(), 1);
        assert!(saves[0].contains("'metered': <1>"), "{}", saves[0]);
        assert!(saves[0].contains(", uint32 1, "), "saved to disk: {}", saves[0]);
        network.set_ip(UUID, 4, "manual", Some(net_manual("192.168.7.20/24", "192.168.7.1", "1.1.1.1"))).unwrap();
        assert!(spin(context, || recorded(&calls).iter().filter(|(_, m, _)| m == "Update2").count() == 2));
        let fixed = recorded(&calls).into_iter().rev().find(|(_, m, _)| m == "Update2").unwrap().2;
        assert!(fixed.contains("'address-data': <[{'address': <'192.168.7.20'>, 'prefix': <uint32 24>}]>"), "{fixed}");
        assert!(fixed.contains("'gateway': <'192.168.7.1'>") && fixed.contains("'dns-data': <['1.1.1.1']>"), "{fixed}");
        assert_eq!(network.forget("Home").unwrap(), "Forgetting Home…");
        assert!(spin(context, || notes.borrow().contains(&"Forgotten".to_owned())));
        assert!(recorded(&calls).iter().any(|(p, m, _)| p == CONNECTION_PATH && m == "Delete"));
        assert_eq!(network.forget("Nowhere").unwrap_err().0, "Nowhere is not saved");
    });
}

fn net_manual(
    address: &str,
    gateway: &str,
    dns: &str,
) -> neodesk_shell::settings::connected::backends::network::ManualIp {
    neodesk_shell::settings::connected::backends::network::ManualIp {
        address: address.into(),
        gateway: gateway.into(),
        dns: dns.into(),
    }
}

// The password agent ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Keyring(RefCell<HashMap<String, String>>);

impl SecretStore for Keyring {
    fn get(&self, _uuid: &str, _setting: &str, key: &str) -> Option<String> {
        self.0.borrow().get(key).cloned()
    }

    fn put(&self, _uuid: &str, _setting: &str, key: &str, value: &str, _label: &str) -> Result<(), String> {
        self.0.borrow_mut().insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn clear(&self, _uuid: &str, _setting: Option<&str>, _key: Option<&str>) {
        self.0.borrow_mut().clear();
    }
}

type Prompts = Rc<RefCell<Vec<(QuestionView, Option<OnAnswer>)>>>;

fn broker(keyring: &Rc<Keyring>, prompts: &Prompts, withdrawn: &Rc<RefCell<Vec<u64>>>) -> Rc<Broker> {
    let (asked, gone) = (Rc::clone(prompts), Rc::clone(withdrawn));
    Broker::new(
        Rc::new(move |question, on_answer| {
            asked.borrow_mut().push((question, Some(on_answer)));
            u64::try_from(asked.borrow().len()).unwrap()
        }),
        Rc::new(move |id| gone.borrow_mut().push(id)),
        Rc::clone(keyring) as Rc<dyn SecretStore>,
        Rc::new(|_, _, _| {}),
        Rc::new(|_| {}),
    )
}

fn get_secrets(service: &Service, agent: &str, flags: u32) -> Answered {
    let args = glib::Variant::tuple_from_iter([
        variant("a{sa{sv}}", PROFILE),
        variant("o", &format!("'{CONNECTION_PATH}'")),
        "802-11-wireless-security".to_variant(),
        Vec::<String>::new().to_variant(),
        flags.to_variant(),
    ]);
    service.call(agent, pa::AGENT_PATH, pa::AGENT_INTERFACE, "GetSecrets", Some(args))
}

#[test]
fn the_password_agent_registers_answers_networkmanager_and_registers_again_after_a_restart() {
    let bus = private_bus();
    let calls: Calls = Arc::default();
    let nm = networkmanager(&bus.address, &calls, false);
    on_own_context(|context| {
        let system = connect(&bus.address);
        let agent_name = system.unique_name().unwrap().to_string();
        let (keyring, prompts, withdrawn) = (Rc::new(Keyring::default()), Prompts::default(), Rc::default());
        let (reported, report) = notes();
        let agent = pa::Agent::start(&system, broker(&keyring, &prompts, &withdrawn), report, us()).unwrap();
        assert!(spin(context, || agent.registered()));
        let registrations = || {
            recorded(&calls)
                .into_iter()
                .filter(|(_, m, _)| m == "RegisterWithCapabilities")
                .map(|c| c.2)
                .collect::<Vec<_>>()
        };
        assert_eq!(registrations(), ["('org.neodesk.password-agent', uint32 1)"]);

        let quiet = get_secrets(&nm, &agent_name, 0);
        assert_eq!(answered(context, &quiet), "org.freedesktop.NetworkManager.SecretAgent.NoSecrets");
        assert!(prompts.borrow().is_empty(), "nothing was asked");
        let interactive = get_secrets(&nm, &agent_name, pa::ALLOW_INTERACTION);
        assert!(spin(context, || !prompts.borrow().is_empty()), "the prompt appears");
        let on_answer = prompts.borrow_mut()[0].1.take().unwrap();
        on_answer(Some(Answer { values: vec![("psk".into(), "correct horse".into())], remember: true }));
        assert_eq!(answered(context, &interactive), "({'802-11-wireless-security': {'psk': <'correct horse'>}},)");
        assert_eq!(keyring.get(UUID, "802-11-wireless-security", "psk").as_deref(), Some("correct horse"));
        let again = get_secrets(&nm, &agent_name, 0);
        assert_eq!(answered(context, &again), "({'802-11-wireless-security': {'psk': <'correct horse'>}},)");
        assert_eq!(prompts.borrow().len(), 1, "next time it comes from the keyring");

        let pending = get_secrets(&nm, &agent_name, pa::ALLOW_INTERACTION | pa::REQUEST_NEW);
        assert!(spin(context, || prompts.borrow().len() == 2));
        let cancel = nm.call(
            &agent_name,
            pa::AGENT_PATH,
            pa::AGENT_INTERFACE,
            "CancelGetSecrets",
            Some(glib::Variant::tuple_from_iter([
                variant("o", &format!("'{CONNECTION_PATH}'")),
                "802-11-wireless-security".to_variant(),
            ])),
        );
        assert_eq!(answered(context, &cancel), "()");
        assert_eq!(answered(context, &pending), "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled");
        assert_eq!(*withdrawn.borrow(), [2], "the prompt is withdrawn");

        let deleted = nm.call(
            &agent_name,
            pa::AGENT_PATH,
            pa::AGENT_INTERFACE,
            "DeleteSecrets",
            Some(glib::Variant::tuple_from_iter([
                variant("a{sa{sv}}", PROFILE),
                variant("o", &format!("'{CONNECTION_PATH}'")),
            ])),
        );
        assert_eq!(answered(context, &deleted), "()");
        assert!(keyring.0.borrow().is_empty(), "deleting the connection forgets the password");

        let stranger = Service::start(&bus.address, "org.neodesk.Stranger", Vec::new());
        let refused = get_secrets(&stranger, &agent_name, pa::ALLOW_INTERACTION);
        assert_eq!(answered(context, &refused), "org.freedesktop.NetworkManager.SecretAgent.PermissionDenied");

        drop(nm); // NetworkManager stops …
        assert!(spin(context, || !agent.registered()));
        let _restarted = networkmanager(&bus.address, &calls, false); // … and starts again
        assert!(spin(context, || registrations().len() == 2), "registered again");
        assert!(spin(context, || agent.registered()));
        assert!(reported.borrow().is_empty(), "nothing went wrong");
    });
}

#[test]
fn the_password_agent_registers_only_with_a_networkmanager_run_by_its_account() {
    // libnm's agent registers only with a NetworkManager owned by root ("Not validated as NetworkManager service"):
    // with any other owner it registers nothing, reports nothing and answers none of its calls. The native agent
    // registered with any owner, and in the scenery (a NetworkManager run by the user, without its agent manager)
    // reported a refusal on whichever Settings page there was, which the reference never did.
    let bus = private_bus();
    let calls: Calls = Arc::default();
    let nm = networkmanager(&bus.address, &calls, false);
    on_own_context(|context| {
        let system = connect(&bus.address);
        let agent_name = system.unique_name().unwrap().to_string();
        let (keyring, prompts, withdrawn) = (Rc::new(Keyring::default()), Prompts::default(), Rc::default());
        let (reported, report) = notes();
        let agent = pa::Agent::start(&system, broker(&keyring, &prompts, &withdrawn), report, us() + 1).unwrap();
        // Nothing is to happen: long enough for the owner's account to be asked and a registration to be sent
        // (the agent with the right account registers within a few milliseconds here).
        let settled = Instant::now() + SETTLE;
        spin(context, || Instant::now() > settled);
        let asked = get_secrets(&nm, &agent_name, pa::ALLOW_INTERACTION);
        assert_eq!(answered(context, &asked), "org.freedesktop.NetworkManager.SecretAgent.PermissionDenied");
        assert!(!agent.registered());
        assert!(recorded(&calls).iter().all(|(_, method, _)| method != "RegisterWithCapabilities"));
        assert!(reported.borrow().is_empty(), "nothing reported");
        assert!(prompts.borrow().is_empty(), "nothing asked");
    });
}

#[test]
fn a_refused_first_registration_is_reported() {
    let bus = private_bus();
    let calls: Calls = Arc::default();
    let _nm = networkmanager(&bus.address, &calls, true);
    on_own_context(|context| {
        let system = connect(&bus.address);
        let (keyring, prompts, withdrawn) = (Rc::new(Keyring::default()), Prompts::default(), Rc::default());
        let (reported, report) = notes();
        let agent = pa::Agent::start(&system, broker(&keyring, &prompts, &withdrawn), report, us()).unwrap();
        assert!(spin(context, || !reported.borrow().is_empty()));
        assert_eq!(*reported.borrow(), ["Wi-Fi and VPN passwords cannot be asked for: not you"]);
        assert!(!agent.registered());
    });
}

// The keyring ----------------------------------------------------------------------------------------------------

#[test]
fn passwords_are_kept_in_the_secret_service_with_nm_applets_schema() {
    // a private gnome-keyring on this test session's private session bus (never the owner's keyring)
    let told = tempfile::NamedTempFile::new().unwrap(); // what the daemon says, for a failure
    let mut daemon = Command::new("gnome-keyring-daemon")
        .args(["--unlock", "--components=secrets", "--foreground"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(told.reopen().unwrap())
        .spawn()
        .expect("gnome-keyring is needed");
    {
        use std::io::Write as _;
        let mut stdin = daemon.stdin.take().unwrap();
        stdin.write_all(b"test").unwrap(); // a throwaway keyring in the test session's own home
    }
    // Wait for the unlocked login collection with calls that cannot prompt: a store into a collection that is not
    // there yet asks the Secret Service to prompt for one, and libsecret's sync call waits for that prompt for ever
    // (no one answers it in a test session).
    let deadline = Instant::now() + WAIT;
    while default_collection().is_none() {
        let said = || std::fs::read_to_string(told.path()).unwrap_or_default();
        assert!(daemon.try_wait().unwrap().is_none(), "gnome-keyring-daemon ended: {}", said());
        assert!(Instant::now() < deadline, "the login collection was not created; gnome-keyring said: {}", said());
        std::thread::sleep(Duration::from_millis(50)); // gnome-keyring creates it shortly after it starts
    }
    let keyring = pa::Keyring::default();
    assert_eq!(keyring.get(UUID, "802-11-wireless-security", "psk"), None);
    keyring.put(UUID, "802-11-wireless-security", "psk", "correct horse", "Network secret for Home").unwrap();
    keyring.put(UUID, "vpn", "password", "p", "Network secret for Home/vpn/password").unwrap();
    assert_eq!(keyring.get(UUID, "802-11-wireless-security", "psk").as_deref(), Some("correct horse"));
    keyring.clear(UUID, Some("802-11-wireless-security"), Some("psk"));
    assert_eq!(keyring.get(UUID, "802-11-wireless-security", "psk"), None);
    assert_eq!(keyring.get(UUID, "vpn", "password").as_deref(), Some("p"), "only that key was forgotten");
    keyring.clear(UUID, None, None);
    assert_eq!(keyring.get(UUID, "vpn", "password"), None);
    let _ = daemon.kill();
    let _ = daemon.wait();
}

/// The Secret Service's "default" collection, once it is there and unlocked; never prompts, and each call gives up
/// after [`SETTLE`].
fn default_collection() -> Option<String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let timeout = i32::try_from(SETTLE.as_millis()).unwrap_or(i32::MAX);
    let call = |path: &str, interface: &str, method: &str, args: glib::Variant| {
        // NO_AUTO_START: the daemon this test started, not one the bus would start without its unlocked keyring
        let flags = gio::DBusCallFlags::NO_AUTO_START;
        let none = gio::Cancellable::NONE;
        bus.call_sync(Some("org.freedesktop.secrets"), path, interface, method, Some(&args), None, flags, timeout, none)
            .ok()
    };
    let service = "org.freedesktop.Secret.Service";
    let (path,) = call("/org/freedesktop/secrets", service, "ReadAlias", ("default",).to_variant())?
        .get::<(glib::variant::ObjectPath,)>()?;
    let path = path.as_str().to_owned();
    if path == "/" {
        return None; // not created yet
    }
    let property = ("org.freedesktop.Secret.Collection", "Locked").to_variant();
    let locked = call(&path, "org.freedesktop.DBus.Properties", "Get", property)?.child_value(0).as_variant()?;
    (!locked.get::<bool>()?).then_some(path)
}

// BlueZ ------------------------------------------------------------------------------------------------------------

const BLUEZ_ROOT_XML: &str = OBJECT_MANAGER_XML;
const ADAPTER_XML: &str = r#"<node><interface name="org.bluez.Adapter1">
<property name="Powered" type="b" access="readwrite"/><property name="Discoverable" type="b" access="readwrite"/>
<property name="Alias" type="s" access="readwrite"/><property name="Discovering" type="b" access="read"/>
<method name="StartDiscovery"/><method name="StopDiscovery"/>
<method name="RemoveDevice"><arg type="o" direction="in"/></method></interface></node>"#;
const DEVICE_XML: &str = r#"<node><interface name="org.bluez.Device1">
<property name="Alias" type="s" access="read"/><property name="Trusted" type="b" access="readwrite"/>
<method name="Pair"/><method name="Connect"/><method name="Disconnect"/></interface></node>"#;
const AGENT_MANAGER_XML: &str = r#"<node><interface name="org.bluez.AgentManager1">
<method name="RegisterAgent"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
<method name="RequestDefaultAgent"><arg type="o" direction="in"/></method></interface></node>"#;
const PHONE: &str = "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01";
const BLUEZ_OBJECTS: &str = "{objectpath '/org/bluez/hci0': {'org.bluez.Adapter1': {'Alias': <'laptop'>}}, \
    objectpath '/org/bluez/hci0/dev_AA_BB_CC_DD_EE_01': {'org.bluez.Device1': {'Alias': <'Phone'>, 'Address': \
    <'AA:BB:CC:DD:EE:01'>, 'Paired': <false>}}, objectpath '/org/bluez/hci0/dev_AA_BB_CC_DD_EE_03': \
    {'org.bluez.Device1': {'Alias': <'AA-BB-CC-DD-EE-03'>, 'Address': <'AA:BB:CC:DD:EE:03'>}}}";

#[allow(clippy::struct_excessive_bools)] // the adapter's and the phone's switches, as BlueZ keeps them
struct Adapter {
    powered: bool,
    discoverable: bool,
    alias: String,
    discovering: bool,
    trusted: bool,
}

/// BlueZ with one adapter, a phone and an unnamed beacon; the phone's Connect fails (as dbusmock's does not
/// update Connected, the outcome is what is checked).
fn bluez(address: &str, calls: &Calls) -> (Service, Arc<Mutex<Adapter>>) {
    let state = Arc::new(Mutex::new(Adapter {
        powered: true,
        discoverable: false,
        alias: "laptop".into(),
        discovering: false,
        trusted: false,
    }));
    let note = |path: &'static str| {
        let calls = Arc::clone(calls);
        move |method: &str, params: &glib::Variant| {
            calls.lock().unwrap().push((path.to_owned(), method.to_owned(), params.print(true).to_string()));
        }
    };
    let (root, adapter_note, device_note, agents_note) =
        (note("/"), note("/org/bluez/hci0"), note(PHONE), note("/org/bluez"));
    let discovery = Arc::clone(&state);
    let adapter_methods: Handler = Arc::new(move |_, method, params| {
        adapter_note(method, params);
        match method {
            "StartDiscovery" => discovery.lock().unwrap().discovering = true,
            "StopDiscovery" => discovery.lock().unwrap().discovering = false,
            _ => return Err(("org.bluez.Error.DoesNotExist".into(), "Does Not Exist".into())),
        }
        Ok(None)
    });
    let (read, written) = (Arc::clone(&state), Arc::clone(&state));
    let mut adapter = object("/org/bluez/hci0", ADAPTER_XML, adapter_methods);
    adapter.get = Some(Arc::new(move |property| {
        let state = read.lock().unwrap();
        match property {
            "Powered" => state.powered.to_variant(),
            "Discoverable" => state.discoverable.to_variant(),
            "Discovering" => state.discovering.to_variant(),
            _ => state.alias.to_variant(),
        }
    }));
    adapter.set = Some(Arc::new(move |property, value| {
        let mut state = written.lock().unwrap();
        match property {
            "Powered" => state.powered = value.get().unwrap(),
            "Discoverable" => state.discoverable = value.get().unwrap(),
            _ => state.alias = value.get().unwrap(),
        }
        true
    }));
    let device_methods: Handler = Arc::new(move |_, method, params| {
        device_note(method, params);
        match method {
            "Connect" => Err(("org.bluez.Error.Failed".into(), "br-connection-profile-unavailable".into())),
            _ => Ok(None),
        }
    });
    let (trust_read, trust_written) = (Arc::clone(&state), Arc::clone(&state));
    let mut device = object(PHONE, DEVICE_XML, device_methods);
    device.get = Some(Arc::new(move |property| match property {
        "Trusted" => trust_read.lock().unwrap().trusted.to_variant(),
        _ => "Phone".to_variant(),
    }));
    device.set = Some(Arc::new(move |_, value| {
        trust_written.lock().unwrap().trusted = value.get().unwrap();
        true
    }));
    let objects: Handler = Arc::new(move |_, method, params| {
        root(method, params);
        Ok(Some(glib::Variant::tuple_from_iter([variant("a{oa{sa{sv}}}", BLUEZ_OBJECTS)])))
    });
    let agents: Handler = Arc::new(move |_, method, params| {
        agents_note(method, params);
        Ok(None)
    });
    let service = Service::start(
        address,
        bt::BLUEZ,
        vec![object("/", BLUEZ_ROOT_XML, objects), adapter, device, object("/org/bluez", AGENT_MANAGER_XML, agents)],
    );
    (service, state)
}

#[test]
fn bluez_is_read_and_changed_with_gdbus_own_words() {
    let bus = private_bus();
    let calls: Calls = Arc::default();
    on_own_context(|context| {
        let (notes, on_done) = notes();
        let without = Bluetooth::new(connect(&bus.address), Rc::clone(&on_done));
        assert_eq!(without.adapter(), None);
        assert!(!without.powered().unwrap() && !without.discoverable().unwrap() && !without.scanning().unwrap());
        assert_eq!(without.name().unwrap(), "");
        assert_eq!(without.set_powered(true).unwrap_err().0, "no Bluetooth adapter (is bluetooth.service running?)");
        let (_bluez, state) = bluez(&bus.address, &calls);
        let backend = Bluetooth::new(connect(&bus.address), on_done);
        assert_eq!(backend.adapter().as_deref(), Some("/org/bluez/hci0"));
        let names: Vec<(String, bool)> = backend.devices().into_iter().map(|d| (d.name, d.paired)).collect();
        assert_eq!(names, [("Phone".to_owned(), false)], "the unnamed beacon is left out");
        assert!(backend.powered().unwrap());
        backend.set_powered(false).unwrap();
        assert!(!backend.powered().unwrap());
        backend.set_discoverable(true).unwrap();
        assert!(backend.discoverable().unwrap());
        backend.set_name("  Randy's laptop ").unwrap();
        assert_eq!(state.lock().unwrap().alias, "Randy's laptop");
        assert_eq!(backend.set_name(&"x".repeat(249)).unwrap_err().0, "the Bluetooth name has 1 to 248 bytes");
        backend.scan(true).unwrap();
        assert!(backend.scanning().unwrap());
        backend.scan(false).unwrap();
        assert_eq!(backend.pair(PHONE).unwrap(), "Pairing…");
        assert!(spin(context, || !notes.borrow().is_empty()));
        assert_eq!(
            *notes.borrow(),
            ["Connect failed: br-connection-profile-unavailable"],
            "paired, trusted, then connect"
        );
        assert!(state.lock().unwrap().trusted);
        notes.borrow_mut().clear();
        assert_eq!(backend.disconnect(PHONE).unwrap(), "Disconnecting…");
        assert!(spin(context, || *notes.borrow() == ["Disconnected"]));
        let forgotten = backend.forget(PHONE).unwrap_err().0;
        assert_eq!(forgotten, "Bluetooth: GDBus.Error:org.bluez.Error.DoesNotExist: Does Not Exist");
        let vanished = backend.set_trusted("/org/bluez/hci0/dev_gone", true).unwrap_err().0;
        assert!(
            vanished.starts_with("Bluetooth refused: GDBus.Error:org.freedesktop.DBus.Error.UnknownMethod"),
            "{vanished}"
        );
        assert_eq!(backend.device_name("/org/bluez/hci0/dev_gone"), "dev_gone");
    });
}

/// A desktop whose prompts arrive on a channel (the answer goes back through `answered`).
fn desktop() -> (Rc<Desktop>, futures_channel::mpsc::UnboundedReceiver<Effect>, tempfile::TempDir) {
    let home = tempfile::tempdir().unwrap();
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), home.path().display().to_string()),
        ("XDG_RUNTIME_DIR".to_owned(), home.path().join("run").display().to_string()),
    ]
    .into_iter()
    .collect();
    let dirs = neodesk_core::paths::resolve_from(&environ).unwrap();
    let (effects, received) = futures_channel::mpsc::unbounded();
    (Desktop::new(dirs, Outbox::new(effects)), received, home)
}

/// The next prompt the desktop shows.
fn prompt(
    context: &glib::MainContext,
    effects: &mut futures_channel::mpsc::UnboundedReceiver<Effect>,
) -> (u64, QuestionView) {
    let found: Rc<RefCell<Option<(u64, QuestionView)>>> = Rc::default();
    let deadline = Instant::now() + WAIT;
    while found.borrow().is_none() {
        assert!(Instant::now() < deadline, "no prompt");
        match effects.try_recv() {
            Ok(Effect::Ask(id, question)) => *found.borrow_mut() = Some((id, question)),
            Ok(_) | Err(futures_channel::mpsc::TryRecvError::Empty) => {
                if !context.iteration(false) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            Err(futures_channel::mpsc::TryRecvError::Closed) => panic!("the desktop went away"),
        }
    }
    found.borrow_mut().take().unwrap()
}

fn agent_call(service: &Service, agent: &str, method: &str, args: Option<glib::Variant>) -> Answered {
    service.call(agent, bt::AGENT_PATH, bt::AGENT_INTERFACE, method, args)
}

fn path(value: &str) -> glib::Variant {
    variant("o", &format!("'{value}'"))
}

#[test]
fn the_pairing_agent_answers_every_call() {
    let bus = private_bus();
    let calls: Calls = Arc::default();
    let (bluez_service, _state) = bluez(&bus.address, &calls);
    on_own_context(|context| {
        let (desktop, mut effects, _home) = desktop();
        let (notes, on_done) = notes();
        let backend = Rc::new(Bluetooth::new(connect(&bus.address), on_done));
        let agent_name = backend.bus().unique_name().unwrap().to_string();
        let _agent = bt::Agent::new(&backend, &desktop).unwrap();
        let registered: Vec<(String, String)> =
            recorded(&calls).into_iter().filter(|(p, _, _)| p == "/org/bluez").map(|(_, m, v)| (m, v)).collect();
        assert_eq!(
            registered,
            [
                ("RegisterAgent".to_owned(), "(objectpath '/org/neodesk/bluetooth_agent', 'DisplayYesNo')".to_owned()),
                ("RequestDefaultAgent".to_owned(), "(objectpath '/org/neodesk/bluetooth_agent',)".to_owned()),
            ]
        );
        let mut reply = |method: &str, args: glib::Variant, answer: Option<Answer>| {
            let call = agent_call(&bluez_service, &agent_name, method, Some(args));
            let (id, question) = prompt(context, &mut effects);
            desktop.answered(id, answer);
            (question, answered(context, &call))
        };
        let yes = || Some(Answer { values: Vec::new(), remember: false });
        let typed = |key: &str, value: &str| Some(Answer { values: vec![(key.into(), value.into())], remember: false });
        let confirmation = glib::Variant::tuple_from_iter([path(PHONE), 42_u32.to_variant()]);
        let (question, outcome) = reply("RequestConfirmation", confirmation.clone(), yes());
        assert_eq!(
            (question.title.as_str(), question.message.as_str()),
            ("Pair with Phone?", "Check that Phone shows 000042.")
        );
        assert_eq!((question.confirm_label.as_str(), question.remember_label.as_deref()), ("Pair", None));
        assert_eq!(outcome, "()");
        assert_eq!(reply("RequestConfirmation", confirmation, None).1, "org.bluez.Error.Rejected");
        let passkey = glib::Variant::tuple_from_iter([path(PHONE)]);
        let (question, outcome) = reply("RequestPasskey", passkey.clone(), typed("code", "123456"));
        assert_eq!(question.fields[0].key, "code");
        assert!(!question.fields[0].secret);
        assert_eq!(outcome, "(uint32 123456,)");
        for wrong in ["12a456", "1234567"] {
            assert_eq!(reply("RequestPasskey", passkey.clone(), typed("code", wrong)).1, "org.bluez.Error.Rejected");
        }
        assert_eq!(
            notes.borrow().last().map(String::as_str),
            Some("Pairing cancelled: the code is the 6 digits shown on the device")
        );
        assert_eq!(reply("RequestPinCode", passkey.clone(), typed("pin", "0000")).1, "('0000',)");
        let service =
            glib::Variant::tuple_from_iter([path(PHONE), "0000110b-0000-1000-8000-00805f9b34fb".to_variant()]);
        let (question, outcome) = reply("AuthorizeService", service, yes());
        assert_eq!((question.title.as_str(), question.message.as_str()), ("Allow Phone?", "Phone wants to connect."));
        assert_eq!(outcome, "()");
        notes.borrow_mut().clear();
        let shown = glib::Variant::tuple_from_iter([path(PHONE), 123_456_u32.to_variant(), 0_u16.to_variant()]);
        let display = agent_call(&bluez_service, &agent_name, "DisplayPasskey", Some(shown));
        assert_eq!(answered(context, &display), "()");
        assert_eq!(*notes.borrow(), ["Type 123456 on Phone"]);
        let release = agent_call(&bluez_service, &agent_name, "Release", None);
        assert_eq!(answered(context, &release), "()");
    });
}
