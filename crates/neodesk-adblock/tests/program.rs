// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The program as systemd runs it: its socket is standard input, and it talks to the service manager.

use std::error::Error;
use std::fs;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use neodesk_core::adblock::Files;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

type TestResult = Result<(), Box<dyn Error>>;
const PROGRAM: &str = env!("CARGO_BIN_EXE_neodesk-adblock");
const PATIENCE: Duration = Duration::from_secs(20);
const BLOCKED: &str = r#"{"parameters":{"rcode":3}}"#;
const GOES_ON: &str = r#"{"parameters":{}}"#;

struct Service {
    child: Child,
    socket: std::path::PathBuf,
    manager: UnixDatagram,
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Service {
    fn start(root: &Path) -> Result<Self, Box<dyn Error>> {
        let (socket, notify) = (root.join("hook"), root.join("notify"));
        let manager = UnixDatagram::bind(&notify)?;
        manager.set_read_timeout(Some(PATIENCE))?;
        let child = Command::new(PROGRAM)
            .arg("serve")
            .arg(root)
            .env("NOTIFY_SOCKET", &notify)
            .env("WATCHDOG_USEC", "300000")
            .stdin(Stdio::from(OwnedFd::from(UnixListener::bind(&socket)?)))
            .spawn()?;
        Ok(Self { child, socket, manager })
    }

    /// Wait until the service manager is told `state`.
    fn told(&self, state: &str) -> Result<String, Box<dyn Error>> {
        let mut message = [0; 512];
        let start = Instant::now();
        while start.elapsed() < PATIENCE {
            let size = self.manager.recv(&mut message).map_err(|err| format!("never told {state}: {err}"))?;
            let text = String::from_utf8(message[..size].to_vec())?;
            if text.starts_with(state) {
                return Ok(text);
            }
        }
        Err(format!("never told {state}, only other things").into())
    }

    fn connect(&self) -> Result<UnixStream, Box<dyn Error>> {
        let stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(PATIENCE))?;
        Ok(stream)
    }

    fn signal(&self, signal: Signal) -> TestResult {
        kill(Pid::from_raw(i32::try_from(self.child.id())?), signal)?;
        Ok(())
    }
}

fn question(name: &str) -> Vec<u8> {
    let key = format!(r#"{{"key":{{"class":1,"type":1,"name":"{name}"}}}}"#);
    let method = "io.systemd.Resolve.Hook.ResolveRecord";
    format!("{{\"method\":\"{method}\",\"parameters\":{{\"question\":[{key}]}}}}\0").into_bytes()
}

fn reply(stream: &mut UnixStream) -> Result<String, Box<dyn Error>> {
    let mut text = Vec::new();
    let mut byte = [0];
    loop {
        stream.read_exact(&mut byte)?;
        if byte[0] == 0 {
            return Ok(String::from_utf8(text)?);
        }
        text.push(byte[0]);
    }
}

fn ask(stream: &mut UnixStream, name: &str) -> Result<String, Box<dyn Error>> {
    stream.write_all(&question(name))?;
    reply(stream)
}

fn write(path: &Path, text: &str) -> TestResult {
    fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    fs::write(path, text)?;
    Ok(())
}

#[test]
fn the_service_answers_reloads_and_stops() -> TestResult {
    let dir = tempfile::tempdir()?;
    let files = Files::below(dir.path());
    write(&files.updated(), "# date: 2026-12-30T12:00:00Z\nads.example\ntrack.example\n")?;
    let mut service = Service::start(dir.path())?;
    assert!(service.told("READY=1")?.contains("2 names"));
    service.told("WATCHDOG=1")?;

    let (mut first, mut second) = (service.connect()?, service.connect()?);
    assert_eq!(ask(&mut first, "x.ads.example")?, BLOCKED);
    assert_eq!(ask(&mut second, "shop.example")?, GOES_ON);
    // Several questions at once, and one in two pieces.
    let both = [question("shop.example"), question("ads.example")].concat();
    first.write_all(&both[..both.len() - 9])?;
    assert_eq!(reply(&mut first)?, GOES_ON);
    first.write_all(&both[both.len() - 9..])?;
    assert_eq!(reply(&mut first)?, BLOCKED);
    // Nonsense ends the connection it came from and no other.
    let mut broken = service.connect()?;
    broken.write_all(b"nonsense\0")?;
    assert_eq!(broken.read(&mut [0])?, 0);
    assert_eq!(ask(&mut second, "ads.example")?, BLOCKED);

    write(&files.allowed(), "ads.example\n")?;
    service.signal(Signal::SIGHUP)?;
    assert!(service.told("RELOADING=1")?.contains("MONOTONIC_USEC="));
    service.told("READY=1")?;
    assert_eq!(ask(&mut second, "ads.example")?, GOES_ON);
    assert_eq!(ask(&mut second, "track.example")?, BLOCKED);

    // A list that can't be read any more changes nothing.
    fs::remove_file(files.updated())?;
    service.signal(Signal::SIGHUP)?;
    service.told("READY=1")?;
    assert_eq!(ask(&mut first, "track.example")?, BLOCKED);

    service.signal(Signal::SIGTERM)?;
    assert!(service.child.wait()?.success());
    Ok(())
}

#[test]
fn without_a_list_the_service_does_not_start() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut service = Service::start(dir.path())?;
    assert!(!service.child.wait()?.success());
    Ok(())
}

#[test]
fn an_update_replaces_the_list_only_with_a_good_one() -> TestResult {
    let dir = tempfile::tempdir()?;
    let files = Files::below(dir.path());
    fs::create_dir_all(files.updated().parent().ok_or("no folder")?)?;
    let filter = dir.path().join("filter.txt");
    let update = || -> Result<bool, Box<dyn Error>> {
        let source = format!("file://{}", filter.display());
        Ok(Command::new(PROGRAM).arg("update").arg(dir.path()).arg(source).status()?.success())
    };
    let names = (0..60_000).map(|n| format!("||ads{n}.example^\n")).collect::<Vec<_>>().concat();

    assert!(!update()?, "nothing to download");
    fs::write(&filter, format!("! Last modified: 2026-12-30T12:00:00Z\n{names}"))?;
    assert!(update()?);
    assert!(fs::read_to_string(files.updated())?.starts_with("# date: 2026-12-30T12:00:00Z\n"));
    assert!(files.status().list_date.is_some());
    let good = fs::read(files.updated())?;

    fs::write(&filter, "! Last modified: 2027-01-06T01:02:03Z\n||ads.example^\n")?;
    assert!(!update()?, "far too short");
    fs::write(&filter, format!("! Last modified: 2027-01-06T01:02:03Z\n{names}||google.com^\n"))?;
    assert!(!update()?, "blocks a name that people need");
    assert_eq!(fs::read(files.updated())?, good);
    Ok(())
}
