//! The system pages' backends against stand-ins for UPower, power-profiles-daemon, logind, fprintd and timedated
//! on a private bus (as `tests/integration/power_scenario.py` and `test_settings_services.py` run the Python
//! backends against python-dbusmock): what they read, what they send, what a refusal says, and that a refused
//! value never reaches the service.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gio::prelude::*;
use glib::Variant;
use neodesk_services::backlight::Backlight;
use neodesk_shell::settings::controls::SettingError;
use neodesk_shell::settings::interface::{Interface, SCHEMA};
use neodesk_shell::settings::system::backends::LazyBus;
use neodesk_shell::settings::system::backends::Light;
use neodesk_shell::settings::system::backends::datetime::{DateTime, DateTimeBackend};
use neodesk_shell::settings::system::backends::fingerprint::{Fingerprints, Prints};
use neodesk_shell::settings::system::backends::power::{Battery, Power, PowerBackend, PowerFiles};
use neodesk_shell::settings::tools::Helper;

const DEADLINE: Duration = Duration::from_secs(10);
/// How soon a released logind lock is closed in every copy (GDBus's worker threads close the ones in messages).
const RELEASE: Duration = Duration::from_secs(1);
/// Where the bus socket goes: a private folder with a short path (socket paths must stay under 108 bytes).
const SOCKET_ROOT: &str = "/tmp";
const DENIED: (&str, &str) =
    ("org.freedesktop.DBus.Error.InteractiveAuthorizationRequired", "Interactive authentication required.");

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
    let folder = tempfile::Builder::new().prefix("nd-bus-").tempdir_in(SOCKET_ROOT).unwrap();
    let config = folder.path().join("bus.conf");
    fs::write(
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

fn connect(bus: &PrivateBus) -> gio::DBusConnection {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(&bus.address, flags, None, gio::Cancellable::NONE).unwrap()
}

/// What a stand-in answers a call with.
enum Reply {
    Value(Option<Variant>),
    Error(&'static str, &'static str),
    WithFd(Variant, OwnedFd),
}

/// A call's method and its arguments as `GVariant` text.
type Calls = Arc<Mutex<Vec<(String, String)>>>;
/// The properties of every object, by (path, name).
type Properties = Arc<Mutex<HashMap<(String, String), Variant>>>;
type Handler = Box<dyn Fn(&gio::DBusConnection, &str, &str, &Variant, &Properties) -> Reply + Send>;

/// One object a stand-in serves: its path, its interface (XML) and how it answers.
struct Object {
    path: &'static str,
    xml: String,
    handler: Handler,
}

/// Stand-ins owning `names` on `bus`, running on their own thread until dropped.
struct Services {
    main_loop: glib::MainLoop,
    calls: Calls,
    properties: Properties,
}

impl Drop for Services {
    fn drop(&mut self) {
        self.main_loop.quit();
    }
}

impl Services {
    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn set(&self, path: &str, name: &str, value: Variant) {
        self.properties.lock().unwrap().insert((path.to_owned(), name.to_owned()), value);
    }

    fn get(&self, path: &str, name: &str) -> Variant {
        self.properties.lock().unwrap()[&(path.to_owned(), name.to_owned())].clone()
    }
}

fn serve(
    bus: &PrivateBus,
    names: &[&'static str],
    objects: Vec<Object>,
    properties: &[(&str, &str, Variant)],
) -> Services {
    let calls: Calls = Arc::new(Mutex::new(Vec::new()));
    let props: Properties = Arc::new(Mutex::new(
        properties.iter().map(|(p, n, v)| (((*p).to_owned(), (*n).to_owned()), v.clone())).collect(),
    ));
    let (ready_tx, ready) = mpsc::channel();
    let connection = connect(bus);
    let names: Vec<&'static str> = names.to_vec();
    let (recording, shared) = (Arc::clone(&calls), Arc::clone(&props));
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        let main_loop = glib::MainLoop::new(Some(&context), false);
        context
            .with_thread_default(|| {
                let mut registrations = Vec::new();
                for object in objects {
                    let node = gio::DBusNodeInfo::for_xml(&object.xml).unwrap();
                    let interface = node.interfaces()[0].clone();
                    let handler = Rc::new(object.handler);
                    let (calls, props, reading, writing) =
                        (Arc::clone(&recording), Arc::clone(&shared), Arc::clone(&shared), Arc::clone(&shared));
                    let path = object.path;
                    let id = connection
                        .register_object(path, &interface)
                        .method_call(move |conn, _, _, _, method, params, invocation| {
                            calls.lock().unwrap().push((method.to_owned(), params.print(false).to_string()));
                            match handler(&conn, path, method, &params, &props) {
                                Reply::Value(value) => invocation.return_value(value.as_ref()),
                                Reply::Error(name, message) => invocation.return_dbus_error(name, message),
                                Reply::WithFd(value, fd) => {
                                    let fds = gio::UnixFDList::new();
                                    fds.append(&fd).unwrap();
                                    drop(fd); // the list keeps its own copy
                                    invocation.return_value_with_unix_fd_list(Some(&value), Some(&fds));
                                }
                            }
                        })
                        .property(move |_, _, path, _, name| {
                            reading.lock().unwrap()[&(path.to_owned(), name.to_owned())].clone()
                        })
                        .set_property(move |_, _, path, _, name, value| {
                            writing.lock().unwrap().insert((path.to_owned(), name.to_owned()), value);
                            true
                        })
                        .build()
                        .unwrap();
                    registrations.push(id);
                }
                for name in &names {
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(*name, 0u32).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            5000,
                            gio::Cancellable::NONE,
                        )
                        .unwrap();
                }
                ready_tx.send(main_loop.clone()).unwrap();
                main_loop.run();
                drop(registrations);
            })
            .unwrap();
    });
    let main_loop = ready.recv_timeout(DEADLINE).unwrap();
    Services { main_loop, calls, properties: props }
}

fn interface(name: &str, body: &str) -> String {
    format!("<node><interface name=\"{name}\">{body}</interface></node>")
}

fn property(name: &str, kind: &str, access: &str) -> String {
    format!("<property name=\"{name}\" type=\"{kind}\" access=\"{access}\"/>")
}

fn method(name: &str, inputs: &str, outputs: &str) -> String {
    let args: String = inputs.chars().fold(String::new(), |mut out, c| {
        let _ = write!(out, "<arg type=\"{c}\" direction=\"in\"/>");
        out
    });
    let outs: String =
        if outputs.is_empty() { String::new() } else { format!("<arg type=\"{outputs}\" direction=\"out\"/>") };
    format!("<method name=\"{name}\">{args}{outs}</method>")
}

fn ok() -> Reply {
    Reply::Value(None)
}

fn no_helper() -> Helper {
    Rc::new(|_argv: &[String]| Ok((0, String::new())))
}

// Power -------------------------------------------------------------------------------------------------------------

const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const BATTERY: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const PROFILES: &str = "/org/freedesktop/UPower/PowerProfiles";

fn device_properties() -> String {
    ["Type:u", "IsPresent:b", "State:u", "TimeToEmpty:x", "TimeToFull:x", "Percentage:d", "Capacity:d"]
        .iter()
        .map(|p| {
            let (name, kind) = p.split_once(':').unwrap();
            property(name, kind, "read")
        })
        .collect()
}

fn power_services(bus: &PrivateBus) -> Services {
    let device = || interface("org.freedesktop.UPower.Device", &device_properties());
    let objects = vec![
        Object {
            path: "/org/freedesktop/UPower",
            xml: interface("org.freedesktop.UPower", &method("EnumerateDevices", "", "ao")),
            handler: Box::new(|_, _, _, _, _| {
                Reply::Value(Some((vec![glib::variant::ObjectPath::try_from(BATTERY).unwrap()],).to_variant()))
            }),
        },
        Object { path: DISPLAY, xml: device(), handler: Box::new(|_, _, _, _, _| ok()) },
        Object { path: BATTERY, xml: device(), handler: Box::new(|_, _, _, _, _| ok()) },
        Object {
            path: PROFILES,
            xml: interface(
                "org.freedesktop.UPower.PowerProfiles",
                &(property("Profiles", "aa{sv}", "read") + &property("ActiveProfile", "s", "readwrite")),
            ),
            handler: Box::new(|_, _, _, _, _| ok()),
        },
        Object {
            path: "/org/freedesktop/login1",
            xml: interface("org.freedesktop.login1.Manager", &method("Inhibit", "ssss", "h")),
            handler: Box::new(|_, _, _, _, _| {
                let (read, write) = nix::unistd::pipe().unwrap();
                nix::fcntl::fcntl(&read, nix::fcntl::FcntlArg::F_SETFL(nix::fcntl::OFlag::O_NONBLOCK)).unwrap();
                LOCKS.lock().unwrap().push(read);
                Reply::WithFd((glib::variant::Handle(0),).to_variant(), write)
            }),
        },
    ];
    let profile = |name: &str| {
        let dict = glib::VariantDict::new(None);
        dict.insert("Profile", name);
        dict.insert("Driver", "fake");
        dict.end()
    };
    let profiles = Variant::array_from_iter_with_type(
        glib::VariantTy::VARDICT,
        ["power-saver", "balanced", "performance"].map(profile),
    );
    let mut properties: Vec<(&str, &str, Variant)> =
        vec![(PROFILES, "Profiles", profiles), (PROFILES, "ActiveProfile", "balanced".to_variant())];
    for (path, capacity) in [(DISPLAY, 0.0), (BATTERY, 87.5)] {
        properties.extend([
            (path, "Type", 2u32.to_variant()),
            (path, "IsPresent", true.to_variant()),
            (path, "State", 2u32.to_variant()),
            (path, "TimeToEmpty", 5400i64.to_variant()),
            (path, "TimeToFull", 0i64.to_variant()),
            (path, "Percentage", 42.5f64.to_variant()),
            (path, "Capacity", capacity.to_variant()),
        ]);
    }
    serve(
        bus,
        &["org.freedesktop.UPower", "org.freedesktop.UPower.PowerProfiles", "org.freedesktop.login1"],
        objects,
        &properties,
    )
}

/// The read ends of the locks logind handed out (EOF once every copy of the lock is closed).
static LOCKS: Mutex<Vec<OwnedFd>> = Mutex::new(Vec::new());

fn released(lock: &OwnedFd) -> bool {
    let mut buffer = [0u8; 1];
    matches!(nix::unistd::read(lock, &mut buffer), Ok(0))
}

#[test]
fn power_reads_upower_switches_profiles_and_holds_one_idle_lock() {
    let bus = private_bus();
    let services = power_services(&bus);
    let scratch = tempfile::tempdir().unwrap();
    let logind = scratch.path().join("logind");
    fs::create_dir_all(logind.join("conf.d")).unwrap();
    fs::write(logind.join("logind.conf"), "[Login]\nHandleLidSwitch=lock\n#HandlePowerKey=reboot\n").unwrap();
    fs::write(logind.join("conf.d").join("50-a.conf"), "[Login]\nHandleLidSwitch=hibernate\n").unwrap();
    fs::write(logind.join("conf.d").join("90-b.conf"), "[Login]\nHandlePowerKey=ignore\n").unwrap();
    let supply = scratch.path().join("ps").join("BAT0");
    fs::create_dir_all(&supply).unwrap();
    fs::write(supply.join("charge_control_end_threshold"), "80\n").unwrap();
    let asked: Rc<std::cell::RefCell<Vec<Vec<String>>>> = Rc::default();
    let seen = Rc::clone(&asked);
    let helper: Helper = Rc::new(move |argv: &[String]| {
        seen.borrow_mut().push(argv.to_vec());
        Ok(if argv.last().map(String::as_str) == Some("PowerOff") { (126, String::new()) } else { (0, String::new()) })
    });
    let files = PowerFiles {
        logind_configs: vec![logind.join("logind.conf"), logind.join("conf.d")],
        upower_configs: vec![scratch.path().join("none")],
        power_supply: scratch.path().join("ps"),
    };
    let power = Power::new(LazyBus::of(connect(&bus)), helper, files);
    let battery = Battery { percent: 42.0, state: "On battery".to_owned(), minutes_left: Some(90), health: Some(88.0) };
    assert_eq!(power.battery().unwrap(), Some(battery), "the battery, its health to the whole percent");
    assert_eq!(power.profiles(), ["power-saver", "balanced", "performance"]);
    assert_eq!(power.profile(), "balanced");
    power.set_profile("power-saver").unwrap();
    assert_eq!(services.get(PROFILES, "ActiveProfile").str(), Some("power-saver"));
    assert_eq!(power.profile(), "power-saver");
    services.clear();
    assert_eq!(power.set_profile("turbo"), Err(SettingError::new("'turbo' is not a power profile here")));
    assert!(services.calls().is_empty(), "a refused profile never reaches the daemon");
    assert_eq!(power.button("HandleLidSwitch"), "hibernate", "later drop-ins win, comments are skipped");
    assert_eq!(power.button("HandlePowerKey"), "ignore");
    assert_eq!(power.button("HandleSuspendKey"), "suspend", "logind's own default");
    assert_eq!(power.critical_action(), "HybridSleep");
    assert_eq!(power.charge_limit(), Some(80));
    power.set_button("HandleLidSwitch", "suspend").unwrap();
    power.set_charge_limit(60).unwrap();
    let helper_calls: Vec<Vec<String>> = asked.borrow().iter().map(|a| a[2..].to_vec()).collect();
    let expected: Vec<Vec<String>> = [&["logind", "HandleLidSwitch", "suspend"][..], &["charge-limit", "60"]]
        .iter()
        .map(|a| a.iter().map(|s| (*s).to_owned()).collect())
        .collect();
    assert_eq!(helper_calls, expected);
    assert_eq!(
        power.set_critical_action("PowerOff"),
        Err(SettingError::new("the low-battery action was not changed: the administrator password was not given"))
    );
    assert!(!power.keeping_awake());
    power.keep_awake(true).unwrap();
    power.keep_awake(true).unwrap(); // a second switch-on keeps one lock
    let inhibits = services.calls().iter().filter(|(m, _)| m == "Inhibit").count();
    assert_eq!(inhibits, 1);
    assert!(
        services.calls().contains(&(
            "Inhibit".to_owned(),
            "('idle', 'NeoDesk', 'Keep awake is on in Settings', 'block')".to_owned()
        ))
    );
    assert!(power.keeping_awake());
    {
        let locks = LOCKS.lock().unwrap();
        assert!(!released(locks.last().unwrap()), "the lock is held while keep awake is on");
    }
    power.keep_awake(false).unwrap();
    assert!(!power.keeping_awake());
    let locks = LOCKS.lock().unwrap();
    // The lock is released once every copy of its descriptor is closed. Ours closes now; the stand-in logind runs in
    // this process, and GDBus closes the copy in the reply it sent on its own worker thread, a moment after the
    // reply went out (measured: up to 0.2 ms after keep awake was switched off, in 1 run of 10 on a busy machine;
    // real logind's copy is in logind). So the test waits for the end of the pipe, briefly: a lock still held then
    // was leaked, and would keep the machine awake.
    let deadline = Instant::now() + RELEASE;
    while !released(locks.last().unwrap()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(released(locks.last().unwrap()), "switching it off closes the lock");
    let missing = Power::new(
        LazyBus::of(connect(&bus)),
        no_helper(),
        PowerFiles { power_supply: scratch.path().join("nothing"), ..PowerFiles::default() },
    );
    assert_eq!(missing.charge_limit(), None);
}

#[test]
fn a_missing_upower_is_reported_and_profiles_are_empty() {
    let bus = private_bus();
    let power = Power::new(LazyBus::of(connect(&bus)), no_helper(), PowerFiles::default());
    let refused = power.battery().unwrap_err();
    assert!(refused.0.starts_with("org.freedesktop.UPower did not answer: GDBus.Error:"), "{refused}");
    assert_eq!(power.profiles(), Vec::<String>::new());
    assert_eq!(power.profile(), "");
    let unreachable = Power::new(
        LazyBus::new(Box::new(|| Err(glib::Error::new(gio::IOErrorEnum::NotFound, "no bus here")))),
        no_helper(),
        PowerFiles::default(),
    );
    assert_eq!(unreachable.battery(), Err(SettingError::new("the system bus is not available: no bus here")));
}

// Fingerprints ------------------------------------------------------------------------------------------------------

const READER: &str = "/net/reactivated/Fprint/Device/0";

fn fprint_services(bus: &PrivateBus, outcome: &'static str) -> Services {
    let device = [
        method("Claim", "s", ""),
        method("Release", "", ""),
        method("EnrollStop", "", ""),
        method("ListEnrolledFingers", "s", "as"),
        method("DeleteEnrolledFinger", "s", ""),
        method("EnrollStart", "s", ""),
        "<signal name=\"EnrollStatus\"><arg type=\"s\"/><arg type=\"b\"/></signal>".to_owned(),
    ]
    .concat();
    let objects = vec![
        Object {
            path: "/net/reactivated/Fprint/Manager",
            xml: interface("net.reactivated.Fprint.Manager", &method("GetDefaultDevice", "", "o")),
            handler: Box::new(|_, _, _, _, _| {
                Reply::Value(Some((glib::variant::ObjectPath::try_from(READER).unwrap(),).to_variant()))
            }),
        },
        Object {
            path: READER,
            xml: interface("net.reactivated.Fprint.Device", &device),
            handler: Box::new(move |conn, path, method, _, _| match method {
                "ListEnrolledFingers" => Reply::Value(Some((vec!["right-index-finger"],).to_variant())),
                "EnrollStart" => {
                    for (result, done) in
                        [("enroll-stage-passed", false), ("enroll-retry-scan", false), (outcome, true)]
                    {
                        conn.emit_signal(
                            None,
                            path,
                            "net.reactivated.Fprint.Device",
                            "EnrollStatus",
                            Some(&(result, done).to_variant()),
                        )
                        .unwrap();
                    }
                    ok()
                }
                "DeleteEnrolledFinger" if outcome == "refuse" => {
                    Reply::Error("net.reactivated.Fprint.Error.PermissionDenied", "Not allowed")
                }
                _ => ok(),
            }),
        },
    ];
    serve(bus, &["net.reactivated.Fprint"], objects, &[])
}

#[test]
fn fingerprints_are_listed_removed_and_enrolled_with_progress() {
    let bus = private_bus();
    let services = fprint_services(&bus, "enroll-completed");
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let prints = Fingerprints::new(LazyBus::of(connect(&bus)), "tester");
            assert_eq!(prints.device().as_deref(), Some(READER));
            assert_eq!(prints.enrolled(), ["right-index-finger"]);
            assert_eq!(prints.next_finger().unwrap(), "left-index-finger");
            assert_eq!(prints.remove("right-index-finger").unwrap(), "Right index finger removed");
            let steps: Rc<std::cell::RefCell<Vec<String>>> = Rc::default();
            let outcome: Rc<std::cell::RefCell<Vec<(bool, String)>>> = Rc::default();
            let (progress, done) = (Rc::clone(&steps), Rc::clone(&outcome));
            prints
                .enroll(
                    "left-index-finger",
                    Rc::new(move |m: &str| progress.borrow_mut().push(m.to_owned())),
                    Rc::new(move |saved: bool, m: &str| done.borrow_mut().push((saved, m.to_owned()))),
                )
                .unwrap();
            let deadline = Instant::now() + DEADLINE;
            while outcome.borrow().is_empty() {
                assert!(Instant::now() < deadline, "enrolment did not finish");
                context.iteration(true);
            }
            assert_eq!(*outcome.borrow(), [(true, "Fingerprint saved".to_owned())]);
            assert_eq!(
                *steps.borrow(),
                ["Touch the sensor with your left index finger", "Touch the sensor again", "Touch the sensor again"]
            );
            let methods: Vec<String> = services.calls().into_iter().map(|(m, _)| m).collect();
            assert_eq!(methods[methods.len() - 2..], ["EnrollStop", "Release"], "the reader is freed");
            assert!(services.calls().contains(&("Claim".to_owned(), "('tester',)".to_owned())));
        })
        .unwrap();
}

#[test]
fn a_refused_removal_still_frees_the_reader_and_a_failed_enrolment_says_why() {
    let bus = private_bus();
    let services = fprint_services(&bus, "refuse");
    let prints = Fingerprints::new(LazyBus::of(connect(&bus)), "tester");
    assert_eq!(
        prints.remove("right-index-finger"),
        Err(SettingError::new("the fingerprint reader refused: Not allowed"))
    );
    let methods: Vec<String> = services.calls().into_iter().map(|(m, _)| m).collect();
    assert_eq!(methods[methods.len() - 1], "Release");
    let empty = private_bus();
    let none = Fingerprints::new(LazyBus::of(connect(&empty)), "tester");
    assert_eq!(none.device(), None);
    assert_eq!(none.enrolled(), Vec::<String>::new());
    assert_eq!(none.remove("x"), Err(SettingError::new("there is no fingerprint reader")));
}

// Date and time -----------------------------------------------------------------------------------------------------

const TIMEDATE: &str = "/org/freedesktop/timedate1";

fn timedate_services(bus: &PrivateBus, denied: Arc<Mutex<bool>>) -> Services {
    let body = [
        property("Timezone", "s", "read"),
        property("NTP", "b", "read"),
        property("CanNTP", "b", "read"),
        method("ListTimezones", "", "as"),
        method("SetTimezone", "sb", ""),
        method("SetNTP", "bb", ""),
        method("SetTime", "xbb", ""),
    ]
    .concat();
    let objects = vec![Object {
        path: TIMEDATE,
        xml: interface("org.freedesktop.timedate1", &body),
        handler: Box::new(move |_, path, method, params, props| {
            if *denied.lock().unwrap() && method.starts_with("Set") {
                return Reply::Error(DENIED.0, DENIED.1);
            }
            let mut props = props.lock().unwrap();
            match method {
                "ListTimezones" => {
                    Reply::Value(Some((vec!["America/Los_Angeles", "Europe/Berlin", "Etc/UTC"],).to_variant()))
                }
                "SetTimezone" => {
                    props.insert((path.to_owned(), "Timezone".to_owned()), params.child_value(0));
                    ok()
                }
                "SetNTP" => {
                    props.insert((path.to_owned(), "NTP".to_owned()), params.child_value(0));
                    ok()
                }
                _ => ok(),
            }
        }),
    }];
    serve(
        bus,
        &["org.freedesktop.timedate1"],
        objects,
        &[
            (TIMEDATE, "Timezone", "Etc/UTC".to_variant()),
            (TIMEDATE, "NTP", true.to_variant()),
            (TIMEDATE, "CanNTP", true.to_variant()),
        ],
    )
}

fn date_time(bus: &PrivateBus, root: &Path, helper: Helper) -> DateTime {
    let environ: HashMap<String, String> = [
        ("HOME".to_owned(), root.join("home").display().to_string()),
        ("XDG_RUNTIME_DIR".to_owned(), root.join("run").display().to_string()),
    ]
    .into_iter()
    .collect();
    let dirs = neodesk_core::paths::resolve_from(&environ).unwrap();
    let store =
        neodesk_core::compositor::hyprland_settings::Store::new(dirs, Box::new(|_| Ok(())), Box::new(|| Ok(())));
    fs::write(root.join("timesyncd.conf"), "[Time]\n#NTP=\nNTP=a.example b.example\n").unwrap();
    DateTime::new(
        Interface::in_memory(SCHEMA),
        Rc::new(std::cell::RefCell::new(store)),
        LazyBus::of(connect(bus)),
        helper,
        vec![root.join("timesyncd.conf")],
        Rc::new(|_name: &str| None),
    )
}

#[test]
fn the_time_zone_automatic_and_manual_time_go_through_timedated() {
    let bus = private_bus();
    let denied = Arc::new(Mutex::new(false));
    let services = timedate_services(&bus, Arc::clone(&denied));
    let scratch = tempfile::tempdir().unwrap();
    let asked: Rc<std::cell::RefCell<Vec<Vec<String>>>> = Rc::default();
    let seen = Rc::clone(&asked);
    let helper: Helper = Rc::new(move |argv: &[String]| {
        seen.borrow_mut().push(argv[2..].to_vec());
        Ok((0, String::new()))
    });
    let backend = date_time(&bus, scratch.path(), helper);
    assert_eq!((backend.timezone().unwrap(), backend.automatic().unwrap()), ("Etc/UTC".to_owned(), true));
    backend.set_timezone("Europe/Berlin").unwrap();
    assert_eq!(services.get(TIMEDATE, "Timezone").str(), Some("Europe/Berlin"));
    assert!(services.calls().contains(&("SetTimezone".to_owned(), "('Europe/Berlin', true)".to_owned())));
    assert_eq!(backend.set_time(1_798_752_600), Err(SettingError::new("turn automatic time off first")));
    backend.set_automatic(false).unwrap();
    assert!(!backend.automatic().unwrap());
    backend.set_time(1_798_752_600).unwrap();
    assert!(services.calls().contains(&("SetTime".to_owned(), "(1798752600000000, false, true)".to_owned())));
    services.set(TIMEDATE, "Timezone", "America/Los_Angeles".to_variant()); // changed elsewhere (timedatectl)
    assert_eq!(backend.timezone().unwrap(), "America/Los_Angeles");
    services.clear();
    assert_eq!(backend.set_timezone("Mars/Base"), Err(SettingError::new("'Mars/Base' is not a time zone")));
    assert!(services.calls().iter().all(|(m, _)| !m.starts_with("Set")), "nothing reached timedated");
    services.set(TIMEDATE, "CanNTP", false.to_variant());
    assert_eq!(
        backend.set_automatic(true),
        Err(SettingError::new("no network time service is installed (systemd-timesyncd)"))
    );
    *denied.lock().unwrap() = true; // the password prompt was dismissed
    assert_eq!(
        backend.set_timezone("Etc/UTC"),
        Err(SettingError::new("the time zone was not changed: Interactive authentication required."))
    );
    assert_eq!(backend.timezone().unwrap(), "America/Los_Angeles", "nothing changed");
    assert_eq!(backend.time_servers(), "a.example b.example");
    backend.set_time_servers("  0.pool.ntp.org   1.pool.ntp.org ").unwrap();
    assert_eq!(*asked.borrow(), [vec!["time-servers".to_owned(), "0.pool.ntp.org 1.pool.ntp.org".to_owned()]]);
    backend.set_clock_format("12h").unwrap();
    assert_eq!(backend.clock_format().unwrap(), "12h");
    assert_eq!(backend.set_clock_format("13h"), Err(SettingError::new("the clock is 12h or 24h")));
}

// The keyboard backlight --------------------------------------------------------------------------------------------

#[test]
fn the_keyboard_backlight_goes_through_logind() {
    let bus = private_bus();
    let scratch = tempfile::tempdir().unwrap();
    let leds = scratch.path().join("leds");
    let light = leds.join("apple::kbd_backlight");
    fs::create_dir_all(&light).unwrap();
    fs::write(light.join("max_brightness"), "255\n").unwrap();
    fs::write(light.join("brightness"), "51\n").unwrap();
    let denied = Arc::new(Mutex::new(false));
    let refusing = Arc::clone(&denied);
    let folder: PathBuf = leds.clone();
    let services = serve(
        &bus,
        &["org.freedesktop.login1"],
        vec![Object {
            path: "/org/freedesktop/login1/session/auto",
            xml: interface("org.freedesktop.login1.Session", &method("SetBrightness", "ssu", "")),
            handler: Box::new(move |_, _, _, params, _| {
                if *refusing.lock().unwrap() {
                    return Reply::Error(DENIED.0, DENIED.1);
                }
                // What the kernel does when logind sets the level: the new value appears in sysfs.
                let (_, name, value) = params.get::<(String, String, u32)>().unwrap();
                fs::write(folder.join(name).join("brightness"), format!("{value}\n")).unwrap();
                ok()
            }),
        }],
        &[],
    );
    let level = Backlight::new("leds", &leds, "kbd_backlight", connect(&bus), 0);
    assert_eq!(Light::percent(&level), Some(20));
    Light::set_percent(&level, 60.0).unwrap();
    assert_eq!(services.calls(), [("SetBrightness".to_owned(), "('leds', 'apple::kbd_backlight', 153)".to_owned())]);
    assert_eq!(Light::percent(&level), Some(60));
    fs::write(light.join("brightness"), "255\n").unwrap(); // changed elsewhere (the keyboard's own keys)
    assert_eq!(Light::percent(&level), Some(100));
    services.clear();
    for bad in [-5.0, 120.0] {
        assert_eq!(Light::set_percent(&level, bad), Err(SettingError::new("the level is 0 to 100 %")));
    }
    assert!(services.calls().is_empty(), "a refused level never reaches logind");
    *denied.lock().unwrap() = true;
    let refused = Light::set_percent(&level, 10.0).unwrap_err();
    assert_eq!(refused.0, "the level was not changed: Interactive authentication required.");
    assert_eq!(Light::percent(&level), Some(100), "nothing changed");
}
