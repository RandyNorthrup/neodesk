// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Non-blocking `calloop` Unix IPC sockets (`0600`) for `neodesk-comp`.
//!
//! - Control socket (`$XDG_RUNTIME_DIR/neodesk-comp.sock`): request/reply JSON protocol backing
//!   `neodesk_core::compositor::neodesk::NeoDeskComp`.
//! - Event socket (`$XDG_RUNTIME_DIR/neodesk-comp-events.sock`): zero-polling newline-delimited
//!   JSON event stream for `neodesk-shell` and `neodesk-bar`.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use neodesk_core::compositor::neodesk::{Reply, Request};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};

use crate::state::NeoDeskComp;

const SOCKET_MODE: u32 = 0o600;
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Return `true` if a live listener is actively accepting connections on `path`.
#[must_use]
pub fn socket_is_active(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

/// Bind a `0600` non-blocking Unix listener at `path`, removing a stale (dead) socket first while refusing to
/// overwrite a socket owned by an actively running compositor.
///
/// # Errors
/// Returns [`io::ErrorKind::AddrInUse`] if another live compositor is already listening on `path`, or another
/// `io::Error` if parent directories cannot be created or the socket cannot be bound.
pub fn bind_private_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        if socket_is_active(path) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("refusing to overwrite active compositor socket at {}", path.display()),
            ));
        }
        let _ = fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(SOCKET_MODE))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn accept_pending_subscribers(listener: &UnixListener, state: &mut NeoDeskComp) {
    while let Ok((stream, _)) = listener.accept() {
        let _ = stream.set_nonblocking(true);
        state.event_subscribers.push(stream);
    }
}

/// Register both the control socket and event broadcast socket on `loop_handle`.
///
/// # Errors
/// Returns an error if either socket fails to bind or register with `calloop`.
pub fn register_sockets(
    loop_handle: &LoopHandle<'static, NeoDeskComp>,
    control_path: &Path,
    events_path: &Path,
) -> io::Result<()> {
    let events = bind_private_socket(events_path)?;
    let events_for_control = events.try_clone()?;

    loop_handle
        .insert_source(Generic::new(events, Interest::READ, Mode::Level), |_, listener, state| {
            accept_pending_subscribers(listener, state);
            Ok(PostAction::Continue)
        })
        .map_err(|err| io::Error::other(err.to_string()))?;

    let control = bind_private_socket(control_path)?;
    loop_handle
        .insert_source(Generic::new(control, Interest::READ, Mode::Level), move |_, listener, state| {
            while let Ok((mut stream, _)) = listener.accept() {
                // Drain any pending event subscribers right before each control request so a client
                // connecting to the events socket immediately before sending a command never misses it.
                accept_pending_subscribers(&events_for_control, state);
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(CLIENT_IO_TIMEOUT));
                let reply = handle_stream(&mut stream, state);
                if let Ok(mut encoded) = serde_json::to_string(&reply) {
                    encoded.push('\n');
                    let _ = stream.write_all(encoded.as_bytes());
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| io::Error::other(err.to_string()))?;

    Ok(())
}

fn handle_stream(stream: &mut UnixStream, state: &mut NeoDeskComp) -> Reply {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) => Reply::Error { message: "empty request".to_owned() },
        Ok(_) => match serde_json::from_str::<Request>(&line) {
            Ok(request) => state.handle_request(request),
            Err(err) => Reply::Error { message: format!("invalid request JSON: {err}") },
        },
        Err(err) => Reply::Error { message: format!("failed reading request: {err}") },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_private_socket_refuses_to_overwrite_live_listener_and_cleans_stale_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("neodesk-comp.sock");

        let live = bind_private_socket(&sock).expect("initial bind succeeds");
        assert!(socket_is_active(&sock));

        let err = bind_private_socket(&sock).expect_err("must refuse overwriting active listener");
        assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
        assert!(socket_is_active(&sock), "live listener must remain untouched");

        // Once the listener drops, the leftover socket file is stale and may be replaced cleanly.
        drop(live);
        assert!(!socket_is_active(&sock));
        let rebound = bind_private_socket(&sock).expect("stale socket replaced cleanly");
        assert!(socket_is_active(&sock));
        drop(rebound);
    }
}
