// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `Xwayland` runs while programs need it (#514), and comes back after a crash (#488). Each test asks a real
//! `neodesk-comp --headless` with a real `Xwayland`, as an X11 program does.

#![allow(clippy::unwrap_used)] // a failed step fails the test

use std::error::Error;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use neodesk_core::compositor::Backend as _;
use neodesk_core::compositor::neodesk::NeoDeskComp;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use smithay::reexports::x11rb::CURRENT_TIME;
use smithay::reexports::x11rb::connection::Connection as _;
use smithay::reexports::x11rb::protocol::Event as X11Event;
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

type TestResult = Result<(), Box<dyn Error>>;

/// A server that nobody uses ends after 10 to 15 seconds.
const UNUSED: Duration = Duration::from_secs(16);
const PATIENCE: Duration = Duration::from_secs(30);

/// A session without a screen, in folders of its own.
struct Session {
    compositor: Child,
    folder: tempfile::TempDir,
}

impl Session {
    fn start(path: Option<&Path>) -> Result<Self, Box<dyn Error>> {
        let folder = tempfile::tempdir()?;
        let root = folder.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_neodesk-comp"));
        command
            .args(["--headless", "--width", "1280", "--height", "800", "--socket", "wayland-x11-server"])
            .arg("--ipc-socket")
            .arg(root.join("control"))
            .arg("--events-socket")
            .arg(root.join("events"))
            .env("XDG_RUNTIME_DIR", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("NEODESK_HEADLESS_XWAYLAND", "1")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(path) = path {
            command.env("PATH", path);
        }
        let session = Self { compositor: command.spawn()?, folder };
        until("the compositor is up", || session.client().windows().is_ok())?;
        Ok(session)
    }

    fn client(&self) -> NeoDeskComp {
        NeoDeskComp::new(self.folder.path().join("control"))
    }

    fn windows(&self) -> Vec<String> {
        self.client().windows().unwrap().into_iter().map(|window| window.title).collect()
    }

    /// What `DISPLAY` is in this session: the lock file of a display number names the process that it belongs to.
    fn display(&self) -> Option<String> {
        let own = self.compositor.id().to_string();
        (0..33)
            .find(|number| fs::read_to_string(format!("/tmp/.X{number}-lock")).is_ok_and(|owner| owner.trim() == own))
            .map(|number| format!(":{number}"))
    }

    /// Connect as an X11 program does, which would wait forever for a server that never comes.
    fn connect(&self) -> Result<Program, Box<dyn Error>> {
        let display = self.display().ok_or("the session has no DISPLAY")?;
        let (answer, answered) = mpsc::channel();
        thread::spawn(move || {
            let _ = answer.send(RustConnection::connect(Some(&display)));
        });
        let (x11, screen) = answered.recv_timeout(PATIENCE).map_err(|_| "the program waits in vain")??;
        Ok(Program { x11, screen })
    }

    /// The `Xwayland` processes that the compositor started.
    fn servers(&self) -> Vec<i32> {
        let own = self.compositor.id().to_string();
        let started_by_us = |process: &PathBuf| {
            let stat = fs::read_to_string(process.join("stat")).unwrap_or_default();
            // pid (name) state parent
            stat.contains("(Xwayland) ")
                && !stat.contains(") Z ")
                && stat.rsplit_once(") ").and_then(|(_, rest)| rest.split(' ').nth(1)) == Some(own.as_str())
        };
        let processes = fs::read_dir("/proc").unwrap().flatten().map(|entry| entry.path());
        processes.filter(started_by_us).filter_map(|path| path.file_name()?.to_str()?.parse().ok()).collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.client().exit_session();
        let _ = self.compositor.wait();
    }
}

/// An X11 program.
struct Program {
    x11: RustConnection,
    screen: usize,
}

impl Program {
    fn open_window(&self, title: &str) -> Result<u32, Box<dyn Error>> {
        let screen = &self.x11.setup().roots[self.screen];
        let window = self.x11.generate_id()?;
        let (look, class) = (CreateWindowAux::new().background_pixel(screen.white_pixel), WindowClass::INPUT_OUTPUT);
        self.x11.create_window(0, window, screen.root, 0, 0, 300, 200, 0, class, screen.root_visual, &look)?;
        self.x11.change_property8(PropMode::REPLACE, window, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes())?;
        self.x11.map_window(window)?;
        self.x11.flush()?;
        Ok(window)
    }

    fn atom(&self, name: &str) -> Result<u32, Box<dyn Error>> {
        Ok(self.x11.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    /// Whether tray icons have a place to go.
    fn sees_a_tray(&self) -> bool {
        let tray = self.atom(&format!("_NET_SYSTEM_TRAY_S{}", self.screen)).unwrap();
        self.x11.get_selection_owner(tray).unwrap().reply().unwrap().owner != 0
    }

    /// Paste text from the clipboard.
    fn paste(&self) -> Result<String, Box<dyn Error>> {
        let (clipboard, text, place) = (self.atom("CLIPBOARD")?, self.atom("UTF8_STRING")?, self.atom("PASTED")?);
        let window = self.open_window("paste")?;
        // Programs are told when somebody has copied something, so one that is as early as this one looks again then.
        until("the clipboard has an owner", || {
            self.x11.get_selection_owner(clipboard).is_ok_and(|owner| owner.reply().is_ok_and(|owner| owner.owner != 0))
        })?;
        self.x11.convert_selection(window, clipboard, text, place, CURRENT_TIME)?;
        self.x11.flush()?;
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            match self.x11.poll_for_event()? {
                Some(X11Event::SelectionNotify(answer)) if answer.property == place => {
                    let text = self.x11.get_property(true, window, place, AtomEnum::ANY, 0, 1024)?.reply()?;
                    return Ok(String::from_utf8(text.value)?);
                }
                Some(X11Event::SelectionNotify(_)) => return Err("the clipboard has no text".into()),
                _ => thread::sleep(Duration::from_millis(10)),
            }
        }
        Err("nobody answered for the clipboard".into())
    }
}

fn until(what: &str, mut is_so: impl FnMut() -> bool) -> TestResult {
    let deadline = Instant::now() + PATIENCE;
    while !is_so() {
        if Instant::now() > deadline {
            return Err(format!("not within {} seconds: {what}", PATIENCE.as_secs()).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// A native program that copies text.
struct Copier;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Copier {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Copier {
    fn event(
        _: &mut Self,
        _: &ExtDataControlDeviceV1,
        _: ext_data_control_device_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Self, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ())
    ]);
}

impl Dispatch<ExtDataControlSourceV1, &'static str> for Copier {
    fn event(
        _: &mut Self,
        _: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        text: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_source_v1::Event::Send { fd, .. } = event {
            File::from(fd).write_all(text.as_bytes()).unwrap();
        }
    }
}

delegate_noop!(Copier: ignore ExtDataControlOfferV1);
delegate_noop!(Copier: ignore wl_seat::WlSeat);
delegate_noop!(Copier: ExtDataControlManagerV1);

/// Copy `text` in a native program, which goes on in a thread of its own.
fn copy(session: &Session, text: &'static str) -> TestResult {
    let socket = std::os::unix::net::UnixStream::connect(session.folder.path().join("wayland-x11-server"))?;
    let connection = Connection::from_socket(socket)?;
    let (globals, mut queue) = registry_queue_init::<Copier>(&connection)?;
    let handle = queue.handle();
    let manager: ExtDataControlManagerV1 = globals.bind(&handle, 1..=1, ())?;
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ())?;
    let source = manager.create_data_source(&handle, text);
    source.offer("text/plain;charset=utf-8".to_owned());
    manager.get_data_device(&seat, &handle, ()).set_selection(Some(&source));
    queue.roundtrip(&mut Copier)?;
    assert!(source.is_alive());
    thread::spawn(move || while queue.blocking_dispatch(&mut Copier).is_ok() {});
    Ok(())
}

#[test]
fn the_server_runs_only_while_a_program_needs_it() -> TestResult {
    let session = Session::start(None)?;
    let display = session.display();
    assert!(display.is_some(), "programs must know where to connect before the server runs");
    assert!(session.servers().is_empty(), "nobody has asked for X11 yet");

    // Two at once, before there is a server.
    let (first, second) = thread::scope(|scope| {
        let first = scope.spawn(|| session.connect().map_err(|err| err.to_string()));
        let second = scope.spawn(|| session.connect().map_err(|err| err.to_string()));
        (first.join().unwrap(), second.join().unwrap())
    });
    let (first, second) = (first?, second?);
    let [server] = session.servers()[..] else { return Err("not one server for both programs".into()) };
    first.open_window("first")?;
    second.open_window("second")?;
    until("both windows are there", || session.windows().len() == 2)?;

    // One without a window is enough to keep it.
    drop(first);
    let quiet = session.connect()?;
    drop(second);
    thread::sleep(UNUSED);
    assert_eq!(session.servers(), [server], "a program is still connected");
    quiet.atom("STILL_THERE")?;

    drop(quiet);
    until("the server has ended", || session.servers().is_empty())?;
    assert_eq!(session.display(), display, "programs pass the DISPLAY that they know on");

    let later = session.connect()?;
    later.open_window("later")?;
    until("the next program has its window", || session.windows() == ["later"])
}

#[test]
fn programs_start_again_after_a_crash_of_the_server() -> TestResult {
    let session = Session::start(None)?;
    let display = session.display();
    for round in ["first", "second"] {
        let program = session.connect()?;
        program.open_window(round)?;
        until("its window is there", || session.windows() == [round])?;
        until("there is a place for its tray icon", || program.sees_a_tray())?;
        let [server] = session.servers()[..] else { return Err("there is not one server".into()) };
        kill(Pid::from_raw(server), Signal::SIGKILL)?;
        until("its window is gone", || session.windows().is_empty())?;
        assert!(program.atom("STILL_THERE").is_err());
    }
    assert_eq!(session.display(), display, "programs pass the DISPLAY that they know on");
    Ok(())
}

#[test]
fn a_program_that_starts_the_server_can_paste_what_was_copied_before() -> TestResult {
    let session = Session::start(None)?;
    copy(&session, "copied before")?;
    assert!(session.servers().is_empty(), "copying needs no X11");
    assert_eq!(session.connect()?.paste()?, "copied before");

    let [server] = session.servers()[..] else { return Err("there is not one server".into()) };
    kill(Pid::from_raw(server), Signal::SIGKILL)?;
    until("the server is gone", || !session.servers().contains(&server))?;
    assert_eq!(session.connect()?.paste()?, "copied before");
    Ok(())
}

#[test]
fn a_server_that_fails_keeps_nobody_waiting() -> TestResult {
    let programs = tempfile::tempdir()?;
    let server = programs.path().join("Xwayland");
    fs::write(&server, "#!/bin/sh\necho start >> \"$0.log\"\nexit 1\n")?;
    fs::set_permissions(&server, fs::Permissions::from_mode(0o755))?;
    let session = Session::start(Some(programs.path()))?;
    let starts = || fs::read_to_string(programs.path().join("Xwayland.log")).unwrap_or_default().lines().count();

    for attempt in 1..=2 {
        let refused = session.connect().err().ok_or("there is no server, but the program is connected")?;
        assert!(!refused.to_string().contains("in vain"), "the program must hear that there is no server");
        thread::sleep(Duration::from_millis(500));
        assert_eq!(starts(), attempt, "one try for each program");
    }

    let path = std::env::var_os("PATH").ok_or("no PATH")?;
    let real = std::env::split_paths(&path).map(|folder| folder.join("Xwayland")).find(|program| program.exists());
    fs::remove_file(&server)?;
    symlink(real.ok_or("no Xwayland")?, &server)?;
    let program = session.connect()?;
    program.open_window("repaired")?;
    until("its window is there", || session.windows() == ["repaired"])
}

#[test]
fn without_xwayland_programs_see_no_display() -> TestResult {
    let nothing = tempfile::tempdir()?;
    let session = Session::start(Some(nothing.path()))?;
    assert_eq!(session.display(), None);
    Ok(())
}

#[test]
fn nothing_stays_in_tmp_after_the_session() -> TestResult {
    let mut session = Session::start(None)?;
    let number = session.display().ok_or("no DISPLAY")?.split_off(1);
    let _program = session.connect()?;
    let socket = PathBuf::from(format!("/tmp/.X11-unix/X{number}"));
    assert!(socket.exists());
    session.client().exit_session()?;
    assert!(session.compositor.wait()?.success());
    assert!(!socket.exists());
    assert!(!PathBuf::from(format!("/tmp/.X{number}-lock")).exists());
    Ok(())
}
