// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! 100% safe-Rust PTY allocation, shell spawning, event-driven output streaming, CWD tracking, and live resize.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use futures_channel::mpsc;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};

/// coreutils program that starts the next one with every signal unblocked and at its default (VTE does the same),
/// whatever this process was started with: a blocked `SIGINT` would make Ctrl+C do nothing.
const ENV: &str = "env";
/// Does that for all signals.
const ENV_DEFAULT_SIGNALS: &str = "--default-signal";
/// util-linux program that starts the shell in a new session.
const SETSID: &str = "setsid";
/// Makes the PTY (the child's stdin) its controlling terminal.
const SETSID_CTTY_FLAG: &str = "--ctty";
/// Shell used when `$SHELL` is unset.
const DEFAULT_SHELL: &str = "/bin/bash";
/// Short grace window after `SIGHUP` so interactive shells can flush history before forced exit.
const CLOSE_GRACE: Duration = Duration::from_millis(80);
/// Poll interval while waiting for clean shell shutdown.
const CLOSE_POLL: Duration = Duration::from_millis(10);

/// Bounded PTY read channel capacity (backpressure prevents OOM/latency spikes under fast floods, `M17`).
const PTY_READ_QUEUE_CAP: usize = 256;

/// Active PTY session bound to one user shell process.
pub struct PtySession {
    master_ctrl: Arc<Mutex<File>>,
    write_tx: std::sync::mpsc::Sender<Vec<u8>>,
    child: Mutex<Option<Child>>,
    child_pid: u32,
}

/// A new terminal device: the side the window keeps and the side the shell gets.
///
/// Both close when another program starts. A shell that held the window's side would never be told that its window is
/// gone, because the kernel hangs up only when the last copy is closed.
fn open_pty(size: Winsize) -> rustix::io::Result<(OwnedFd, OwnedFd)> {
    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
    let master = openpt(flags)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let slave = ioctl_tiocgptpeer(&master, flags)?;
    tcsetwinsize(&master, size)?;
    Ok((master, slave))
}

impl PtySession {
    /// Allocate a PTY (`cols x rows`), spawn `$SHELL` (or `/bin/bash`) optionally inside `cwd`, and return the
    /// session + async output stream.
    ///
    /// Output is read on a dedicated blocking thread so the GTK main thread performs **zero polling** while idle,
    /// and writes drain on a dedicated writer thread so large pastes never block the GTK UI thread (`H7`).
    ///
    /// # Errors
    /// Returns an error if PTY allocation or shell spawn fails.
    pub fn spawn(
        cols: u16,
        rows: u16,
        command: Option<&[String]>,
        cwd: Option<&Path>,
    ) -> Result<(Self, mpsc::Receiver<Vec<u8>>), String> {
        let ws = Winsize { ws_row: rows.max(4), ws_col: cols.max(10), ws_xpixel: 0, ws_ypixel: 0 };
        let (master, slave) = open_pty(ws).map_err(|e| format!("could not open a terminal device: {e}"))?;

        let slave_in = slave.try_clone().map_err(|e| format!("dup slave stdin: {e}"))?;
        let slave_out = slave.try_clone().map_err(|e| format!("dup slave stdout: {e}"))?;
        let slave_err: OwnedFd = slave;

        // The child runs in a new session whose controlling terminal is the PTY (util-linux `setsid --ctty`), so
        // job control, Ctrl+C/Ctrl+Z and full-screen programs work, and it never inherits the compositor's VT.
        let mut cmd = Command::new(ENV);
        cmd.args([ENV_DEFAULT_SIGNALS, SETSID, SETSID_CTTY_FLAG]);
        if let Some(argv) = command
            && !argv.is_empty()
        {
            cmd.args(argv);
        } else {
            let shell =
                std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| DEFAULT_SHELL.to_owned());
            cmd.arg(shell);
        }
        if let Some(dir) = cwd
            && dir.is_dir()
        {
            cmd.current_dir(dir);
        }
        cmd.env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "NeoDesk-Terminal")
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        let child = cmd.spawn().map_err(|e| format!("failed to spawn shell: {e}"))?;
        let child_pid = child.id();

        let master_file = File::from(master);
        let mut reader = master_file.try_clone().map_err(|e| format!("dup master reader: {e}"))?;
        let mut writer = master_file.try_clone().map_err(|e| format!("dup master writer: {e}"))?;
        let (mut tx, rx) = mpsc::channel::<Vec<u8>>(PTY_READ_QUEUE_CAP);
        let (write_tx, write_rx) = std::sync::mpsc::channel::<Vec<u8>>();

        let _ = thread::Builder::new().name("neodesk-pty-read".to_owned()).spawn(move || {
            let mut buf = vec![0_u8; 65_536];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut payload = buf[..n].to_vec();
                        loop {
                            match tx.try_send(payload) {
                                Ok(()) => break,
                                Err(err) if err.is_full() => {
                                    payload = err.into_inner();
                                    thread::sleep(Duration::from_millis(1));
                                }
                                Err(_) => return,
                            }
                        }
                    }
                }
            }
        });

        let _ = thread::Builder::new().name("neodesk-pty-write".to_owned()).spawn(move || {
            while let Ok(chunk) = write_rx.recv() {
                if writer.write_all(&chunk).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
        });

        Ok((
            Self {
                master_ctrl: Arc::new(Mutex::new(master_file)),
                write_tx,
                child: Mutex::new(Some(child)),
                child_pid,
            },
            rx,
        ))
    }

    /// Enqueue raw UTF-8/ANSI key bytes for asynchronous delivery to the shell PTY (never blocks GTK UI
    /// and never drops paste bytes or `Ctrl+C`, `H7`).
    pub fn write_bytes(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // Split very large pastes into 16 KiB chunks so writer thread drains incrementally without dropping.
        for chunk in bytes.chunks(16_384) {
            if self.write_tx.send(chunk.to_vec()).is_err() {
                break;
            }
        }
    }

    /// Notify the kernel PTY driver of a new terminal grid size (`cols x rows`) and pixel geometry.
    pub fn resize(&self, cols: u16, rows: u16, xpixel: u16, ypixel: u16) {
        if let Ok(f) = self.master_ctrl.lock() {
            let ws = Winsize { ws_row: rows.max(4), ws_col: cols.max(10), ws_xpixel: xpixel, ws_ypixel: ypixel };
            let _ = tcsetwinsize(&*f, ws);
        }
    }

    /// Best-effort current working directory of the foreground shell in this PTY (for inheriting CWD on New Tab).
    #[must_use]
    pub fn current_cwd(&self) -> Option<PathBuf> {
        let direct = std::fs::read_link(format!("/proc/{}/cwd", self.child_pid)).ok();
        if let Ok(children) =
            std::fs::read_to_string(format!("/proc/{}/task/{}/children", self.child_pid, self.child_pid))
            && let Some(last_pid) = children.split_whitespace().last()
            && let Ok(child_cwd) = std::fs::read_link(format!("/proc/{last_pid}/cwd"))
            && child_cwd.is_dir()
        {
            return Some(child_cwd);
        }
        direct.filter(|p| p.is_dir())
    }

    /// Cleanly terminate the child shell (`SIGHUP` first so shell history flushes, then `SIGKILL` fallback).
    pub fn close(&self) {
        if let Ok(mut slot) = self.child.lock()
            && let Some(mut child) = slot.take()
        {
            if let Ok(raw) = i32::try_from(child.id()) {
                let _ = kill(Pid::from_raw(-raw), Signal::SIGHUP);
                let _ = kill(Pid::from_raw(raw), Signal::SIGHUP);
            }
            let deadline = std::time::Instant::now() + CLOSE_GRACE;
            loop {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    return;
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
                thread::sleep(CLOSE_POLL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    fn session(script: &str) -> (PtySession, mpsc::Receiver<Vec<u8>>) {
        PtySession::spawn(80, 24, Some(&["sh".to_owned(), "-c".to_owned(), script.to_owned()]), None).unwrap()
    }

    /// What the session prints up to and with `end`.
    fn read_until(output: &mut mpsc::Receiver<Vec<u8>>, end: &str) -> String {
        let started = Instant::now();
        let mut text = String::new();
        while !text.contains(end) {
            assert!(started.elapsed() < WAIT, "no {end:?} in {text:?}");
            match output.try_recv() {
                Ok(bytes) => text.push_str(&String::from_utf8_lossy(&bytes)),
                Err(_) => thread::sleep(CLOSE_POLL),
            }
        }
        text
    }

    #[test]
    fn ctrl_c_stops_a_program_when_the_terminal_was_started_with_sigint_blocked() {
        let mut blocked = nix::sys::signal::SigSet::empty();
        blocked.add(Signal::SIGINT);
        blocked.add(Signal::SIGTERM);
        let before = blocked.thread_swap_mask(nix::sys::signal::SigmaskHow::SIG_BLOCK).unwrap();
        let (pty, mut output) = session("grep SigBlk /proc/self/status; echo ready; sleep 60");
        before.thread_set_mask().unwrap();

        let text = read_until(&mut output, "ready");
        assert!(text.contains("SigBlk:\t0000000000000000"), "{text:?}");
        pty.write_bytes(b"\x03");
        let started = Instant::now();
        let mut child = pty.child.lock().unwrap().take().unwrap();
        while child.try_wait().unwrap().is_none() {
            assert!(started.elapsed() < WAIT, "still running after Ctrl+C");
            thread::sleep(CLOSE_POLL);
        }
    }

    #[test]
    fn a_shell_does_not_hold_the_window_side_of_any_terminal() {
        use std::os::fd::AsRawFd;

        let (first, _first_output) = session("sleep 60");
        let (second, mut output) = session("ls -l /proc/self/fd; echo ready");
        let first_fd = first.master_ctrl.lock().unwrap().as_raw_fd();
        let second_fd = second.master_ctrl.lock().unwrap().as_raw_fd();
        let text = read_until(&mut output, "ready");
        assert!(text.contains("/dev/pts/"), "{text:?}");
        assert!(
            !text.contains(&format!(" {first_fd} -> /dev/ptmx"))
                && !text.contains(&format!(" {second_fd} -> /dev/ptmx")),
            "child shell inherited PTY master fd ({first_fd} or {second_fd}): {text:?}"
        );
    }
}
