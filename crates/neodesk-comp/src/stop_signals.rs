// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `SIGINT` and `SIGTERM` as something the event loop can wait for.
//!
//! The signals get a handler and are never blocked. A blocked signal stays blocked in every program started from
//! here (`signalfd(2)` needs that), so Ctrl+C would do nothing in a Terminal opened with a shortcut and it would not
//! end at shutdown. A handler is reset to the default when another program starts.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::OnceLock;

use nix::errno::Errno;
use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

/// The signals that end the session.
const STOP_SIGNALS: [Signal; 2] = [Signal::SIGINT, Signal::SIGTERM];

/// The end the handler writes to; set once, before the handler is installed.
static WAKE: OnceLock<UnixStream> = OnceLock::new();

extern "C" fn wake(_signal: nix::libc::c_int) {
    let errno = Errno::last_raw();
    if let Some(mut stream) = WAKE.get() {
        let _ = stream.write(&[1]);
    }
    Errno::set_raw(errno);
}

/// Handle the stop signals from now on. The returned stream has something to read once one of them came.
///
/// # Errors
/// The stream or a handler could not be set up, or this was called before.
#[allow(unsafe_code)] // installing a signal handler; see the comment there
pub fn watch() -> std::io::Result<UnixStream> {
    let (readable, writable) = UnixStream::pair()?;
    readable.set_nonblocking(true)?;
    writable.set_nonblocking(true)?;
    WAKE.set(writable).map_err(|_| std::io::Error::from(std::io::ErrorKind::AlreadyExists))?;
    let action = SigAction::new(SigHandler::Handler(wake), SaFlags::SA_RESTART, SigSet::empty());
    let mut unblocked = SigSet::empty();
    for signal in STOP_SIGNALS {
        // SAFETY: `wake` only does what is allowed in a signal handler: it reads an atomic (`WAKE` is set above and
        // never changes), makes one write(2) that cannot wait on an open socket, and puts errno back.
        unsafe { sigaction(signal, &action) }?;
        unblocked.add(signal);
    }
    // Whoever started the compositor may have blocked them.
    unblocked.thread_unblock()?;
    Ok(readable)
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::process::Command;
    use std::time::Duration;

    use super::*;

    /// The blocked signals of a program started from here (`SigBlk` in proc(5)).
    fn blocked_in_a_child() -> u64 {
        let out = Command::new("cat").arg("/proc/self/status").output().unwrap();
        let status = String::from_utf8(out.stdout).unwrap();
        let mask = status.lines().find_map(|line| line.strip_prefix("SigBlk:")).unwrap();
        u64::from_str_radix(mask.trim(), 16).unwrap()
    }

    #[test]
    fn stop_signals_wake_the_loop_and_stay_usable_in_started_programs() {
        let mut parent_blocks = SigSet::empty();
        parent_blocks.add(Signal::SIGINT);
        parent_blocks.thread_block().unwrap();

        let mut stop = watch().unwrap();
        assert_eq!(blocked_in_a_child(), 0);

        let mut byte = [0_u8];
        assert_eq!(stop.read(&mut byte).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        stop.set_nonblocking(false).unwrap();
        stop.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for signal in STOP_SIGNALS {
            nix::sys::signal::raise(signal).unwrap();
            assert_eq!(stop.read(&mut byte).unwrap(), 1, "{signal}");
        }
    }
}
