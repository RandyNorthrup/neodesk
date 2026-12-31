// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The service `systemd-resolved` asks before every name lookup (`io.systemd.Resolve.Hook`).
//!
//! `resolved` waits up to 30 seconds for an answer, so nothing here waits for a file: the lists are read before the
//! first question is taken, and again on their own thread when the service is told to reload. One thread answers all
//! questions; between them it sleeps in `poll(2)`, and tells systemd's watchdog that it isn't stuck.
//!
//! systemd owns the socket (`neodesk-adblock.socket`) and passes it as standard input: this service runs without any
//! rights, and questions that come while it restarts wait for it instead of getting past it.

use std::env;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener, UnixStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use neodesk_core::adblock::Files;
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, Signal};
use nix::sys::signalfd::{SfdFlags, SignalFd};
use nix::time::{ClockId, clock_gettime};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::list::Lists;

/// The DNS answer "no such name".
const NXDOMAIN: u8 = 3;
/// Every message ends with this byte.
const END: u8 = 0;
/// A question has a few hundred bytes; more than this isn't one.
const MESSAGE_LIMIT: usize = 1 << 20;
const READ_SIZE: usize = 4096;
/// Tell the watchdog this many times in the time it allows.
const WATCHDOG_BEATS: u32 = 3;

#[derive(Deserialize)]
struct Call {
    method: String,
    parameters: Option<Parameters>,
    #[serde(default)]
    more: bool,
    #[serde(default)]
    oneway: bool,
}

#[derive(Deserialize)]
struct Parameters {
    #[serde(default)]
    question: Vec<Question>,
}

#[derive(Deserialize)]
struct Question {
    key: Key,
}

#[derive(Deserialize)]
struct Key {
    name: String,
}

/// The reply to one message, or `None` if the caller wants none.
///
/// # Errors
/// The message isn't a call.
fn answer(lists: &Lists, message: &[u8]) -> serde_json::Result<Option<Value>> {
    let call: Call = serde_json::from_slice(message)?;
    let mut reply = match call.method.as_str() {
        // Every name with a dot. With "more", resolved keeps the connection and would take a changed filter later.
        "io.systemd.Resolve.Hook.QueryFilter" => json!({"parameters": {"filterLabelsMin": 2}}),
        "io.systemd.Resolve.Hook.ResolveRecord" => {
            let asked = call.parameters.map_or_else(Vec::new, |parameters| parameters.question);
            // An international name comes twice, in both spellings: allowing one of them is enough.
            let blocked = asked.iter().any(|question| lists.blocks(&question.key.name))
                && !asked.iter().any(|question| lists.allows(&question.key.name));
            if blocked { json!({"parameters": {"rcode": NXDOMAIN}}) } else { json!({"parameters": {}}) }
        }
        method => json!({"error": "org.varlink.service.MethodNotFound", "parameters": {"method": method}}),
    };
    if call.more && reply.get("error").is_none() {
        reply["continues"] = true.into();
    }
    Ok((!call.oneway).then_some(reply))
}

/// A connection from `resolved`, which keeps a few of them.
struct Client {
    stream: UnixStream,
    asked: Vec<u8>,
    replies: Vec<u8>,
}

impl Client {
    /// Read what came and answer it. Returns whether the connection goes on.
    fn turn(&mut self, lists: &Lists) -> bool {
        let mut open = true;
        let mut part = [0; READ_SIZE];
        loop {
            match self.stream.read(&mut part) {
                Ok(0) => {
                    open = false;
                    break;
                }
                Ok(size) => self.asked.extend_from_slice(&part[..size]),
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
            if self.asked.len() > MESSAGE_LIMIT {
                return false;
            }
        }
        while let Some(end) = self.asked.iter().position(|&byte| byte == END) {
            let message: Vec<u8> = self.asked.drain(..=end).collect();
            match answer(lists, &message[..end]) {
                Ok(Some(reply)) => {
                    self.replies.extend_from_slice(reply.to_string().as_bytes());
                    self.replies.push(END);
                }
                Ok(None) => {}
                Err(_) => return false,
            }
        }
        self.send() && open
    }

    /// Send as many of the replies as fit. Returns whether the connection goes on.
    fn send(&mut self) -> bool {
        while !self.replies.is_empty() {
            match self.stream.write(&self.replies) {
                Ok(size) => drop(self.replies.drain(..size)),
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) => return err.kind() == ErrorKind::WouldBlock,
            }
        }
        true
    }

    /// What to wait for.
    fn events(&self) -> PollFlags {
        if self.replies.is_empty() { PollFlags::POLLIN } else { PollFlags::POLLIN | PollFlags::POLLOUT }
    }
}

/// The service manager, which is told when the service is ready and that it isn't stuck.
struct Manager {
    socket: Option<UnixDatagram>,
}

impl Manager {
    fn connect() -> io::Result<Self> {
        let Some(name) = env::var_os("NOTIFY_SOCKET") else { return Ok(Self { socket: None }) };
        let address = match name.to_str().and_then(|name| name.strip_prefix('@')) {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(&name)?,
        };
        let socket = UnixDatagram::unbound()?;
        socket.connect_addr(&address)?;
        Ok(Self { socket: Some(socket) })
    }

    /// Without a manager, or if it is just restarting, there is nobody to tell.
    fn tell(&self, state: &str) {
        if let Some(socket) = &self.socket {
            let _ = socket.send(state.as_bytes());
        }
    }

    fn ready(&self, lists: &Lists) {
        self.tell(&format!("READY=1\nSTATUS={} names blocked", lists.blocked().len()));
    }

    fn reloading(&self) {
        if let Ok(now) = clock_gettime(ClockId::CLOCK_MONOTONIC) {
            self.tell(&format!("RELOADING=1\nMONOTONIC_USEC={}", Duration::from(now).as_micros()));
        }
    }

    /// How long the service may sleep before it has to give a sign of life.
    fn heartbeat() -> Option<Duration> {
        let allowed = env::var("WATCHDOG_USEC").ok()?.parse().ok()?;
        Some(Duration::from_micros(allowed) / WATCHDOG_BEATS)
    }
}

/// Reads the lists again on a thread of its own.
struct Reload {
    files: Files,
    busy: bool,
    /// Told to reload while busy: the thread may have read a file before it changed.
    again: bool,
    lists: Receiver<Result<Lists, String>>,
    send: Sender<Result<Lists, String>>,
    /// Becomes readable when the thread is done.
    done: UnixStream,
    wake: UnixStream,
}

impl Reload {
    fn new(files: Files) -> io::Result<Self> {
        let (send, lists) = mpsc::channel();
        let (done, wake) = UnixStream::pair()?;
        Ok(Self { files, busy: false, again: false, lists, send, done, wake })
    }

    fn start(&mut self) -> io::Result<()> {
        if self.busy {
            self.again = true;
            return Ok(());
        }
        let (files, send, mut wake) = (self.files.clone(), self.send.clone(), self.wake.try_clone()?);
        thread::Builder::new().name("lists".to_owned()).spawn(move || {
            let _ = send.send(Lists::load(&files));
            let _ = wake.write_all(b"1");
        })?;
        self.busy = true;
        Ok(())
    }

    fn finish(&mut self) -> io::Result<Option<Result<Lists, String>>> {
        self.done.read_exact(&mut [0])?;
        self.busy = false;
        if std::mem::take(&mut self.again) {
            let _ = self.lists.try_recv();
            self.start()?;
            return Ok(None);
        }
        Ok(self.lists.try_recv().ok())
    }
}

fn complain(text: &str) {
    let _ = writeln!(io::stderr().lock(), "neodesk-adblock: {text}");
}

/// Answer `resolved` on the socket at standard input until SIGTERM or SIGINT; SIGHUP reads the lists again.
///
/// # Errors
/// No block list can be read, or standard input isn't a listening socket.
pub fn serve(files: Files) -> Result<(), String> {
    let mut lists = Lists::load(&files)?;
    let trouble = |what: &str| {
        let what = what.to_owned();
        move |err: io::Error| format!("{what}: {err}")
    };
    let listener = UnixListener::from(io::stdin().as_fd().try_clone_to_owned().map_err(trouble("standard input"))?);
    listener.set_nonblocking(true).map_err(trouble("standard input"))?;
    let manager = Manager::connect().map_err(trouble("the service manager"))?;
    let heartbeat = Manager::heartbeat();
    let mut signals = SigSet::empty();
    for signal in [Signal::SIGTERM, Signal::SIGINT, Signal::SIGHUP] {
        signals.add(signal);
    }
    let signals = signals
        .thread_block()
        .and_then(|()| SignalFd::with_flags(&signals, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC))
        .map_err(|err| format!("signals: {err}"))?;
    let mut reload = Reload::new(files).map_err(trouble("reloading"))?;
    let mut clients: Vec<Client> = Vec::new();
    let sleep = heartbeat.map_or(PollTimeout::NONE, |time| PollTimeout::try_from(time).unwrap_or(PollTimeout::MAX));

    manager.ready(&lists);
    loop {
        let ready: Vec<bool> = {
            let mut fds = vec![
                PollFd::new(signals.as_fd(), PollFlags::POLLIN),
                PollFd::new(reload.done.as_fd(), PollFlags::POLLIN),
                PollFd::new(listener.as_fd(), PollFlags::POLLIN),
            ];
            fds.extend(clients.iter().map(|client| PollFd::new(client.stream.as_fd(), client.events())));
            match poll(&mut fds, sleep) {
                Ok(_) | Err(Errno::EINTR) => {}
                Err(err) => return Err(format!("cannot wait for questions: {err}")),
            }
            fds.iter().map(|fd| fd.revents().is_some_and(|events| !events.is_empty())).collect()
        };
        let mut at = ready[3..].iter();
        clients.retain_mut(|client| !at.next().is_some_and(|&ready| ready) || client.turn(&lists));
        if ready[2] {
            match listener.accept() {
                Ok((stream, _)) => {
                    if stream.set_nonblocking(true).is_ok() {
                        clients.push(Client { stream, asked: Vec::new(), replies: Vec::new() });
                    }
                }
                Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::ConnectionAborted) => {}
                Err(err) => return Err(format!("cannot take questions: {err}")),
            }
        }
        if ready[1] {
            match reload.finish().map_err(trouble("reloading"))? {
                Some(Ok(new)) => lists = new,
                Some(Err(err)) => complain(&format!("{err}; the list in use stays")),
                None => {}
            }
            if !reload.busy {
                manager.ready(&lists);
            }
        }
        if ready[0] {
            while let Ok(Some(signal)) = signals.read_signal() {
                if Signal::try_from(signal.ssi_signo.cast_signed()) != Ok(Signal::SIGHUP) {
                    manager.tell("STOPPING=1");
                    return Ok(());
                }
                manager.reloading();
                reload.start().map_err(trouble("reloading"))?;
            }
        }
        if heartbeat.is_some() {
            manager.tell("WATCHDOG=1");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(names: &[&str]) -> Vec<u8> {
        let question: Vec<Value> =
            names.iter().map(|name| json!({"key": {"class": 1, "type": 1, "name": name}})).collect();
        json!({"method": "io.systemd.Resolve.Hook.ResolveRecord", "parameters": {"question": question}})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn blocked_names_do_not_exist_and_others_go_on() {
        let lists = Lists::read("ads.example\nxn--bcher-kva.example\n", "ok.ads.example\n");
        let blocked = Some(json!({"parameters": {"rcode": 3}}));
        let goes_on = Some(json!({"parameters": {}}));
        assert_eq!(answer(&lists, &asked(&["ads.example", "ads.example"])).unwrap(), blocked);
        assert_eq!(answer(&lists, &asked(&["xn--bcher-kva.example", "bücher.example"])).unwrap(), blocked);
        assert_eq!(answer(&lists, &asked(&["shop.example"])).unwrap(), goes_on);
        assert_eq!(answer(&lists, &asked(&["ok.ads.example"])).unwrap(), goes_on);
        assert_eq!(answer(&lists, &asked(&[])).unwrap(), goes_on);
    }

    #[test]
    fn calls_follow_varlinks_rules() {
        let lists = Lists::default();
        let call = |text: &str| answer(&lists, text.as_bytes());
        assert_eq!(
            call(r#"{"method":"io.systemd.Resolve.Hook.QueryFilter","more":true}"#).unwrap(),
            Some(json!({"parameters": {"filterLabelsMin": 2}, "continues": true}))
        );
        assert_eq!(call(r#"{"method":"io.systemd.Resolve.Hook.QueryFilter","oneway":true}"#).unwrap(), None);
        assert_eq!(
            call(r#"{"method":"org.example.Other","parameters":{"a":1},"more":true}"#).unwrap(),
            Some(json!({"error": "org.varlink.service.MethodNotFound", "parameters": {"method": "org.example.Other"}}))
        );
        for broken in ["", "{}", "[1]", r#"{"method":1}"#] {
            assert!(call(broken).is_err(), "{broken}");
        }
    }
}
