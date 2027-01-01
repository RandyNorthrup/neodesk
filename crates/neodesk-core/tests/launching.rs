// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::panic, clippy::unwrap_used, clippy::print_stdout)] // test helpers; the child reports on stdout
//! AC-LAUNCH-4 for the native launcher: things open in their own systemd scope with the desktop's defaults, no
//! process is left a zombie, and revealing a file asks the file manager over D-Bus or opens its folder. Mirrors
//! `tests/unit/test_launching.py`; `systemd-run` is a recording fake on `PATH` and the file manager lives on a
//! private bus, so nothing reaches the real desktop.

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gio::prelude::*;
use neodesk_core::launching::{self, SYSTEMD_RUN};

const DEADLINE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(20);

#[derive(Default)]
struct Recorder(Vec<Vec<String>>);

impl Recorder {
    fn run(&mut self) -> impl FnMut(&[String]) -> io::Result<()> + '_ {
        |argv: &[String]| {
            self.0.push(argv.to_vec());
            Ok(())
        }
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn apps_use_gio() {
    let mut recorder = Recorder::default();
    let mut run = recorder.run();
    launching::launch_app("/usr/share/applications/org.gnome.Calculator.desktop", &mut run, &[]).unwrap();
    launching::launch_app("/usr/share/applications/gimp.desktop", &mut run, &strings(&["/home/u/a b.png"])).unwrap();
    drop(run);
    assert_eq!(
        recorder.0,
        [
            strings(&["gio", "launch", "/usr/share/applications/org.gnome.Calculator.desktop"]),
            strings(&["gio", "launch", "/usr/share/applications/gimp.desktop", "/home/u/a b.png"]),
        ]
    );
}

/// Run by the test below in a fresh process that knows one app, for text files and web pages.
#[test]
#[ignore = "runs only as the child process of targets_open_only_when_an_app_is_there"]
fn open_targets_for_the_parent() {
    let folder = PathBuf::from(std::env::var("NEODESK_TEST_OUT").unwrap());
    let file = |name: &str, content: &[u8]| {
        fs::write(folder.join(name), content).unwrap();
        folder.join(name).to_string_lossy().into_owned()
    };
    let notes = file("notes.txt", b"text\n");
    let link = file("page.url", b"[InternetShortcut]\r\nURL=https://example.org/page\r\n");
    let mail = file("mail.url", b"[InternetShortcut]\r\nURL=mailto:a@example.org\r\n");
    let here = file("here.url", b"[InternetShortcut]\r\nURL=file:///usr/bin/true\r\n");
    let model = file("model.blend", b"BLENDER\0\x01\x02\xFF");

    let mut recorder = Recorder::default();
    let mut run = recorder.run();
    launching::open_target(&notes, &mut run).unwrap();
    launching::open_target(&gio::File::for_path(&notes).uri(), &mut run).unwrap();
    launching::open_target("https://example.org", &mut run).unwrap();
    launching::open_target(&link, &mut run).unwrap();
    launching::open_shortcut(&link, &mut run).unwrap();
    let refused = |target: &str, run: &mut dyn FnMut(&[String]) -> io::Result<()>| {
        let err = launching::open_target(target, run).unwrap_err();
        (err.kind(), err.to_string())
    };
    let no_app = io::ErrorKind::Unsupported;
    assert_eq!(refused(&model, &mut run), (no_app, "No installed app can open “model.blend”.".to_owned()));
    assert_eq!(refused(&mail, &mut run), (no_app, "No installed app can open “mailto:a@example.org”.".to_owned()));
    // An unregistered http scheme must fail locally with Unsupported even when text/html has a handler,
    // and must never probe the host over HTTP (#451).
    let probe_start = Instant::now();
    assert_eq!(
        refused("http://10.255.255.1/x", &mut run),
        (no_app, "No installed app can open “http://10.255.255.1/x”.".to_owned())
    );
    assert_eq!(
        refused("http://example.com/", &mut run),
        (no_app, "No installed app can open “http://example.com/”.".to_owned())
    );
    assert!(probe_start.elapsed() < Duration::from_secs(2), "default_app must not wait on the network");
    assert_eq!(refused(&here, &mut run).0, io::ErrorKind::InvalidData, "a shortcut starts nothing on this computer");
    assert_eq!(refused(&folder.join("gone.txt").to_string_lossy(), &mut run).0, io::ErrorKind::NotFound);
    drop(run);
    assert_eq!(
        recorder.0,
        [
            strings(&["gio", "open", &notes]),
            strings(&["gio", "open", &gio::File::for_path(&notes).uri()]),
            strings(&["gio", "open", "https://example.org"]),
            strings(&["gio", "open", "https://example.org/page"]),
            strings(&["gio", "open", "https://example.org/page"]),
        ]
    );
    println!("opened");
}

#[test]
fn targets_open_only_when_an_app_is_there() {
    let scratch = tempfile::tempdir().unwrap();
    let apps = scratch.path().join("share/applications");
    fs::create_dir_all(&apps).unwrap();
    fs::write(apps.join("reader.desktop"), "[Desktop Entry]\nType=Application\nName=Reader\nExec=true %U\n").unwrap();
    fs::write(
        apps.join("mimeapps.list"),
        "[Default Applications]\ntext/plain=reader.desktop\ntext/html=reader.desktop\nx-scheme-handler/https=reader.desktop\n",
    )
    .unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["open_targets_for_the_parent", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch.path())
        .env("XDG_DATA_HOME", scratch.path().join("share"))
        .env("XDG_DATA_DIRS", "/nonexistent")
        .env("XDG_CONFIG_DIRS", "/nonexistent")
        .env("NEODESK_TEST_OUT", scratch.path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("opened"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A systemd-run that records its arguments and runs the command (the real one would reach the user manager).
fn fake_systemd_run(folder: &Path) -> PathBuf {
    let bin = folder.join("fake-bin");
    fs::create_dir_all(&bin).unwrap();
    let record = folder.join("systemd-run.args");
    let script = bin.join("systemd-run");
    neodesk_test_program::write_program(
        &script,
        &format!(
            "#!/bin/sh\nprintf \"%s\\0\" \"$@\" > {}\nwhile [ \"$1\" != \"--\" ]; do shift; done; shift\nexec \"$@\"\n",
            record.display()
        ),
    )
    .unwrap();
    record
}

/// This process's children that ended but were never collected.
fn zombies() -> Vec<String> {
    let me = std::process::id().to_string();
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").unwrap().filter_map(Result::ok) {
        let Ok(status) = fs::read_to_string(entry.path().join("status")) else { continue };
        let field = |name: &str| {
            status.lines().find_map(|l| l.strip_prefix(name).map(|v| v.trim().to_owned())).unwrap_or_default()
        };
        if field("PPid:") == me && field("State:").starts_with('Z') {
            found.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    found
}

fn spin(mut done: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < DEADLINE {
        if done() {
            return true;
        }
        std::thread::sleep(POLL);
    }
    done()
}

fn recorded(record: &Path) -> Vec<String> {
    fs::read_to_string(record).unwrap().split('\0').map(str::to_owned).collect()
}

#[test]
fn spawn_wraps_in_a_user_scope_passes_the_environment_and_leaves_no_zombie() {
    let scratch = tempfile::tempdir().unwrap();
    let record = fake_systemd_run(scratch.path());
    let out = scratch.path().join("env");
    let env: HashMap<String, String> = [
        ("ONLY".to_owned(), "this".to_owned()),
        ("PATH".to_owned(), format!("{}:/usr/bin:/bin", scratch.path().join("fake-bin").display())),
    ]
    .into();
    let typed = format!("echo \"$ONLY\" > '{}'", out.display());
    launching::spawn(&strings(&["sh", "-c", &typed]), Some(&env)).unwrap();
    assert!(spin(|| fs::read_to_string(&out).is_ok_and(|t| t == "this\n") && zombies().is_empty()));
    let args = recorded(&record);
    assert_eq!(args[..SYSTEMD_RUN.len() - 1], SYSTEMD_RUN[1..]);
    assert_eq!(
        args[SYSTEMD_RUN.len() - 1..SYSTEMD_RUN.len() + 2],
        ["sh", "-c", typed.as_str()],
        "typed text stays one argument"
    );
    assert!(!args.iter().any(|a| a.starts_with("--unit=")), "raw commands keep a random systemd scope: {args:?}");
}

#[test]
fn desktop_app_launches_name_their_systemd_scope() {
    let scratch = tempfile::tempdir().unwrap();
    let record = fake_systemd_run(scratch.path());
    let out = scratch.path().join("ran");
    let fake_gio = scratch.path().join("fake-bin").join("gio");
    neodesk_test_program::write_program(&fake_gio, &format!("#!/bin/sh\necho ok > '{}'\n", out.display())).unwrap();
    let env: HashMap<String, String> =
        [("PATH".to_owned(), format!("{}:/usr/bin:/bin", scratch.path().join("fake-bin").display()))].into();

    let mut run = |argv: &[String]| launching::spawn(argv, Some(&env));
    launching::launch_app("/home/u/.local/share/applications/neodesk-win-calc.desktop", &mut run, &[]).unwrap();
    assert!(spin(|| fs::read_to_string(&out).is_ok_and(|t| t == "ok\n") && zombies().is_empty()));

    let args = recorded(&record);
    assert_eq!(&args[..5], &SYSTEMD_RUN[1..6]);
    assert!(
        args[5].starts_with(r"--unit=app-neodesk-neodesk\x2dwin\x2dcalc-") && args[5].strip_suffix(".scope").is_some(),
        "expected escaped desktop scope unit before `--`, got: {args:?}"
    );
    assert_eq!(
        &args[6..9],
        ["--", "gio", "launch"],
        "desktop launch should pass --unit before -- gio launch: {args:?}"
    );
}

#[test]
fn spawn_without_systemd_run_is_an_error() {
    let env: HashMap<String, String> = [("PATH".to_owned(), "/nonexistent".to_owned())].into();
    let err = launching::spawn(&strings(&["true"]), Some(&env)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

/// Run by the test below in a fresh process whose own `PATH` has the fake `systemd-run`.
#[test]
#[ignore = "runs only as the child process of spawn_uses_neodesks_own_environment_by_default"]
fn spawn_here_for_the_parent() {
    let out = std::env::var("NEODESK_TEST_OUT").unwrap();
    launching::spawn_here(&strings(&["sh", "-c", &format!("echo ran > '{out}'")])).unwrap();
    assert!(spin(|| Path::new(&out).is_file() && zombies().is_empty()), "ran, and was collected");
    println!("collected");
}

#[test]
fn spawn_uses_neodesks_own_environment_by_default() {
    let scratch = tempfile::tempdir().unwrap();
    let record = fake_systemd_run(scratch.path());
    let out = scratch.path().join("ran");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["spawn_here_for_the_parent", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", scratch.path().join("fake-bin").display()))
        .env("NEODESK_TEST_OUT", &out)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("collected"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(out).unwrap(), "ran\n");
    assert_eq!(recorded(&record)[..SYSTEMD_RUN.len() - 1], SYSTEMD_RUN[1..]);
}

#[test]
fn reveal_falls_back_to_opening_the_folder_without_a_session_bus() {
    let mut recorder = Recorder::default();
    let no_bus = Err(glib::Error::new(gio::IOErrorEnum::Failed, "no session bus"));
    launching::reveal_on(no_bus, "/home/u/Documents/report.pdf", &mut recorder.run()).unwrap();
    assert_eq!(recorder.0, [strings(&["gio", "open", "/home/u/Documents"])]);
}

/// A private message bus with no activatable services (so no real file manager can start).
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

/// Where the bus socket goes: a private folder with a short path (socket paths must stay under 108 bytes).
const SOCKET_ROOT: &str = "/tmp";

fn private_bus() -> PrivateBus {
    let folder = tempfile::Builder::new().prefix("nd-bus-").tempdir_in(SOCKET_ROOT).unwrap();
    let config = folder.path().join("bus.conf");
    fs::write(
        &config,
        format!(
            "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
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

const FILE_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.FileManager1">
<method name="ShowItems"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
</interface></node>"#;

/// A file manager on `bus` that records each `ShowItems` call and answers it (or refuses it).
fn file_manager(bus: &PrivateBus, refuse: bool) -> (mpsc::Receiver<(Vec<String>, String)>, glib::MainLoop) {
    let (calls_tx, calls) = mpsc::channel();
    let (ready_tx, ready) = mpsc::channel();
    let connection = connect(bus);
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        let main_loop = glib::MainLoop::new(Some(&context), false);
        context
            .with_thread_default(|| {
                let node = gio::DBusNodeInfo::for_xml(FILE_MANAGER_XML).unwrap();
                let interface = node.lookup_interface("org.freedesktop.FileManager1").unwrap();
                let _registration = connection
                    .register_object("/org/freedesktop/FileManager1", &interface)
                    .method_call(move |_, _, _, _, method, params, invocation| {
                        assert_eq!(method, "ShowItems");
                        calls_tx.send(params.get::<(Vec<String>, String)>().unwrap()).unwrap();
                        if refuse {
                            invocation.return_dbus_error("org.freedesktop.DBus.Error.Failed", "cannot show it");
                        } else {
                            invocation.return_value(None);
                        }
                    })
                    .build()
                    .unwrap();
                connection
                    .call_sync(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "RequestName",
                        Some(&("org.freedesktop.FileManager1", 0u32).to_variant()),
                        None,
                        gio::DBusCallFlags::NONE,
                        5000,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                ready_tx.send(main_loop.clone()).unwrap();
                main_loop.run();
            })
            .unwrap();
    });
    let main_loop = ready.recv_timeout(DEADLINE).unwrap();
    (calls, main_loop)
}

#[test]
fn reveal_asks_the_file_manager_to_show_the_item() {
    let bus = private_bus();
    let (calls, main_loop) = file_manager(&bus, false);
    let mut recorder = Recorder::default();
    launching::reveal_on(Ok(connect(&bus)), "/home/u/Documents/report x.pdf", &mut recorder.run()).unwrap();
    let call = calls.recv_timeout(DEADLINE).unwrap();
    main_loop.quit();
    assert_eq!(call, (strings(&["file:///home/u/Documents/report%20x.pdf"]), String::new()));
    assert!(recorder.0.is_empty(), "nothing else is opened");
}

#[test]
fn reveal_opens_the_folder_when_the_file_manager_refuses_or_is_absent() {
    let bus = private_bus();
    let mut recorder = Recorder::default();
    launching::reveal_on(Ok(connect(&bus)), "/home/u/report.pdf", &mut recorder.run()).unwrap();
    let (calls, main_loop) = file_manager(&bus, true);
    launching::reveal_on(Ok(connect(&bus)), "report.pdf", &mut recorder.run()).unwrap();
    assert!(calls.recv_timeout(DEADLINE).is_ok(), "the file manager was asked");
    main_loop.quit();
    assert_eq!(recorder.0, [strings(&["gio", "open", "/home/u"]), strings(&["gio", "open", "."])]);
}

/// Run by the test below in a fresh process whose `PATH` has a recording wl-copy, or none.
#[test]
#[ignore = "runs only as the child process of text_is_given_to_wl_copy_out_of_sight_and_it_may_stay"]
fn copy_for_the_parent() {
    let copy = if std::env::var_os("COPY_SECRET").is_some() { launching::copy_secret } else { launching::copy_text };
    match copy("it's -- \"text\"") {
        Ok(()) => println!("copied"),
        Err(err) => println!("error: {err}"),
    }
}

fn copy_in(path: &str, secret: bool) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["copy_for_the_parent", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env_clear()
        .env("PATH", path)
        .envs(secret.then_some(("COPY_SECRET", "1")))
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn text_is_given_to_wl_copy_out_of_sight_and_it_may_stay() {
    let scratch = tempfile::tempdir().unwrap();
    let [arguments, text] = ["wl-copy.args", "wl-copy.text"].map(|name| scratch.path().join(name));
    let background = neodesk_test_program::Background::new(scratch.path());
    // As the real one, it stays in the background to serve the clipboard and keeps its error output open.
    neodesk_test_program::write_program(
        &scratch.path().join("wl-copy"),
        &format!(
            "#!/bin/sh\nprintf \"%s\\0\" \"$@\" > {}\ncat > {}\n{}\n",
            arguments.display(),
            text.display(),
            background.leave("sleep 20 < /dev/null > /dev/null")
        ),
    )
    .unwrap();
    let path = format!("{}:/usr/bin:/bin", scratch.path().display());
    for (secret, expected) in
        [(false, &["--type", "text/plain", ""][..]), (true, &["--type", "text/plain", "--sensitive", ""])]
    {
        let start = Instant::now();
        assert!(copy_in(&path, secret).contains("copied"));
        assert!(start.elapsed() < Duration::from_secs(10), "it waited for wl-copy's background process");
        assert_eq!(recorded(&arguments), expected);
        assert_eq!(fs::read_to_string(&text).unwrap(), "it's -- \"text\"");
    }
    let empty = scratch.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let missing = copy_in(&empty.to_string_lossy(), false);
    assert!(missing.contains("error: wl-copy is not installed (pacman -S wl-clipboard)"));
}
