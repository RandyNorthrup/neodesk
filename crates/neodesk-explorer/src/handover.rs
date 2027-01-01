// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-explorer --open`: the folders go to the resident File Explorer, as with a second copy of explorer.exe.
//!
//! When it isn't running, for example in the two seconds after a crash, its service is started first. A process that
//! took its place would keep the service from starting, again and again, and would run without the service's limits.

use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use gtk::glib;
use neodesk_core::ipc::{self, IpcError, Listening, Request};
use neodesk_core::process;

/// The service of the resident process.
const SERVICE: &str = "neodesk-explorer.service";
const DISPLAY: &str = "WAYLAND_DISPLAY";
/// How long `systemctl` may take, and the service from its start until it answers: ceilings against a hang.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// How often the socket of a service that is starting is tried.
const TRY_EVERY: Duration = Duration::from_millis(10);

/// This process as the resident one, listening at `socket`. None when another one is: it has got the folders of `open`,
/// which this process was `started` for in the folder `cwd`.
///
/// # Errors
/// The socket can't be made, or what the other process says to the folders.
pub fn resident(
    socket: &Path,
    open: Option<&[String]>,
    cwd: &Path,
    started: Option<f64>,
) -> Result<Option<Listening>, IpcError> {
    let request = open.map(|paths| ipc::open_request(paths, cwd).with("started", started.unwrap_or_default()));
    if let Some(request) = &request
        && hand_over(socket, request, start_service)?
    {
        return Ok(None);
    }
    match Listening::at(socket) {
        // another one came first: not a failure, or systemd would start the service again and again while it runs
        Err(err) if err.kind() == ErrorKind::AddrInUse => {
            glib::g_message!("neodesk-explorer", "{err}");
            request.map_or(Ok(None), |request| ipc::call(socket, &request, ipc::DEFAULT_TIMEOUT).map(|_| None))
        }
        listening => Ok(Some(listening?)),
    }
}

/// Hand `request` to the resident File Explorer that listens at `socket`, which `start` starts when nobody does.
/// False when there is none and none could be started: this process is to be the resident one.
///
/// # Errors
/// What the resident process says to a request that it can't fulfill, or that it didn't answer.
fn hand_over(socket: &Path, request: &Request, start: impl FnOnce() -> bool) -> Result<bool, IpcError> {
    match ipc::call(socket, request, ipc::DEFAULT_TIMEOUT) {
        Err(err) if err.is_not_running() => {}
        answer => return answer.map(|_| true),
    }
    if !start() {
        return Ok(false);
    }
    let end = Instant::now() + START_TIMEOUT;
    loop {
        match ipc::call(socket, request, START_TIMEOUT) {
            Err(err) if err.is_not_running() => {
                if Instant::now() >= end {
                    return Ok(false);
                }
                std::thread::sleep(TRY_EVERY);
            }
            answer => return answer.map(|_| true),
        }
    }
}

/// Start File Explorer's service. False where its windows would not be on this display: in a session that systemd
/// doesn't know, or without the service.
fn start_service() -> bool {
    let Ok(display) = std::env::var(DISPLAY) else { return false };
    systemctl(&["show-environment"]).is_some_and(|environment| has_display(&environment, &display))
        && systemctl(&["start", SERVICE]).is_some()
}

/// What `systemctl --user` prints for `arguments`, when it succeeds.
fn systemctl(arguments: &[&str]) -> Option<String> {
    let argv: Vec<String> = ["systemctl", "--user"].iter().chain(arguments).map(|&word| word.to_owned()).collect();
    process::run(&argv, START_TIMEOUT).ok().filter(|output| output.code == 0).map(|output| output.stdout)
}

/// Whether the programs that systemd starts with `environment` show their windows on `display`.
fn has_display(environment: &str, display: &str) -> bool {
    environment.lines().filter_map(|line| line.split_once('=')).any(|(name, value)| name == DISPLAY && value == display)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::mpsc;

    use neodesk_core::ipc::Handler;
    use serde_json::Value;

    use super::*;

    /// A resident process that starts listening `after` a while and answers one request, which it sends to `heard`.
    fn explorer(socket: PathBuf, after: Duration, answer: Result<Value, String>, heard: mpsc::Sender<Value>) {
        std::thread::spawn(move || {
            std::thread::sleep(after);
            let served = Listening::at(&socket).unwrap();
            let mut handlers: HashMap<String, Handler> = HashMap::new();
            handlers.insert(
                "open".to_owned(),
                Box::new(move |arguments| {
                    heard.send(Value::Object(arguments.clone())).unwrap();
                    answer.clone()
                }),
            );
            ipc::answer_one(&served.listener, &handlers).unwrap();
        });
    }

    #[test]
    fn a_resident_process_that_is_not_running_is_started_and_opens_the_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let socket = scratch.path().join("explorer.sock");
        let request = Request::new("open").with("paths", vec!["/home/me/Documents".to_owned()]);
        let (heard, requests) = mpsc::channel();
        let served = socket.clone();
        let start = move || {
            explorer(served, Duration::from_millis(100), Ok(Value::Null), heard);
            true
        };
        assert!(hand_over(&socket, &request, start).unwrap());
        assert_eq!(requests.recv().unwrap(), Value::Object(request.args));
    }

    #[test]
    fn a_resident_process_that_runs_is_not_started_again_and_its_refusal_is_told() {
        let scratch = tempfile::tempdir().unwrap();
        let socket = scratch.path().join("explorer.sock");
        let (heard, requests) = mpsc::channel();
        explorer(socket.clone(), Duration::ZERO, Err("no such folder".to_owned()), heard);
        while !socket.exists() {
            std::thread::sleep(TRY_EVERY);
        }
        let refused = hand_over(&socket, &Request::new("open"), || panic!("it runs already")).unwrap_err();
        assert_eq!(refused.to_string(), "open: no such folder");
        assert!(requests.recv().is_ok());
    }

    #[test]
    fn a_folder_is_meant_from_where_the_command_was_given() {
        let scratch = tempfile::tempdir().unwrap();
        let socket = scratch.path().join("explorer.sock");
        let (heard, requests) = mpsc::channel();
        explorer(socket.clone(), Duration::ZERO, Ok(Value::Null), heard);
        while !socket.exists() {
            std::thread::sleep(TRY_EVERY);
        }
        let open = ["./Documents".to_owned(), "trash:///".to_owned()];
        assert!(resident(&socket, Some(&open), Path::new("/home/me"), None).unwrap().is_none());
        assert_eq!(requests.recv().unwrap()["paths"], serde_json::json!(["/home/me/./Documents", "trash:///"]));
    }

    #[test]
    fn without_a_service_this_process_is_the_resident_one() {
        let scratch = tempfile::tempdir().unwrap();
        assert!(!hand_over(&scratch.path().join("explorer.sock"), &Request::new("open"), || false).unwrap());
    }

    #[test]
    fn a_service_that_finds_another_resident_process_ends_without_a_failure() {
        let scratch = tempfile::tempdir().unwrap();
        let socket = scratch.path().join("explorer.sock");
        let cwd = Path::new("/");
        let first = resident(&socket, None, cwd, None).unwrap();
        assert!(first.is_some());
        assert!(resident(&socket, None, cwd, None).unwrap().is_none());
        drop(first);
        assert!(resident(&socket, None, cwd, None).unwrap().is_some());
        let file = scratch.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(resident(&file.join("explorer.sock"), None, cwd, None).is_err());
    }

    #[test]
    fn the_service_is_used_only_on_the_display_of_its_session() {
        let environment = "HOME=/home/me\nWAYLAND_DISPLAY=wayland-1\nXDG_SESSION_TYPE=wayland\n";
        assert!(has_display(environment, "wayland-1"));
        assert!(!has_display(environment, "wayland-2"));
        assert!(!has_display("HOME=/home/me\nNOT_WAYLAND_DISPLAY=wayland-1\n", "wayland-1"));
    }
}
