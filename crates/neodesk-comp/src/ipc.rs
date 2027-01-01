// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Non-blocking `calloop` Unix IPC sockets (`0600`) for `neodesk-comp`.
//!
//! - Control socket (`$XDG_RUNTIME_DIR/neodesk-comp.sock`): request/reply JSON protocol backing
//!   `neodesk_core::compositor::neodesk::NeoDeskComp`.
//! - Event socket (`$XDG_RUNTIME_DIR/neodesk-comp-events.sock`): zero-polling newline-delimited
//!   JSON event stream for `neodesk-shell` and `neodesk-bar`.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use neodesk_core::compositor::neodesk::{Reply, Request};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction};
use smithay::reexports::rustix::net::sockopt::socket_peercred;

use crate::state::NeoDeskComp;

const SOCKET_MODE: u32 = 0o600;
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(2);
const STACK_REQ_BUF: usize = 4096;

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
            let mut reply_buf = Vec::with_capacity(256);
            while let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT));
                let request = read_request(&mut stream);
                let reply = match request {
                    Ok(Request::Ping) => state.handle_request(Request::Ping, None),
                    Ok(req @ (Request::CaptureWindow { .. } | Request::CaptureWorkspace { .. })) => {
                        accept_pending_subscribers(&events_for_control, state);
                        state.queue_file_capture(req, stream);
                        continue;
                    }
                    Ok(req) => {
                        // Drain pending event subscribers right before mutating/query commands so a
                        // client connecting to the events socket just before a command never misses it.
                        accept_pending_subscribers(&events_for_control, state);
                        state.handle_request(req, socket_peercred(&stream).ok().map(|peer| peer.pid))
                    }
                    Err(message) => Reply::Error { message },
                };
                reply_buf.clear();
                if serde_json::to_writer(&mut reply_buf, &reply).is_ok() {
                    reply_buf.push(b'\n');
                    let _ = stream.write_all(&reply_buf);
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|err| io::Error::other(err.to_string()))?;

    Ok(())
}

fn read_request(stream: &mut UnixStream) -> Result<Request, String> {
    let mut stack = [0_u8; STACK_REQ_BUF];
    let mut filled = 0_usize;
    loop {
        match stream.read(&mut stack[filled..]) {
            Ok(0) => break,
            Ok(n) => {
                let prev = filled;
                filled += n;
                if stack[prev..filled].contains(&b'\n') {
                    break;
                }
                if filled == stack.len() {
                    let mut heap = stack.to_vec();
                    let mut extra = [0_u8; 4096];
                    loop {
                        match stream.read(&mut extra) {
                            Ok(0) => break,
                            Ok(m) => {
                                heap.extend_from_slice(&extra[..m]);
                                if extra[..m].contains(&b'\n') || heap.len() > 256 * 1024 {
                                    break;
                                }
                            }
                            Err(err) => return Err(format!("failed reading request: {err}")),
                        }
                    }
                    let slice = heap.split(|&b| b == b'\n').next().unwrap_or(&heap);
                    return serde_json::from_slice::<Request>(slice)
                        .map_err(|err| format!("invalid request JSON: {err}"));
                }
            }
            Err(err) => return Err(format!("failed reading request: {err}")),
        }
    }
    if filled == 0 {
        return Err("empty request".to_owned());
    }
    let slice = stack[..filled].split(|&b| b == b'\n').next().unwrap_or(&stack[..filled]);
    serde_json::from_slice::<Request>(slice).map_err(|err| format!("invalid request JSON: {err}"))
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
