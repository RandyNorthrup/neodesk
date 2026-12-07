// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! 100% safe-Rust PTY allocation, shell spawning, event-driven output streaming, and live resize.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use futures_channel::mpsc;
use nix::pty::{OpenptyResult, Winsize, openpty};
use rustix::termios::{Winsize as RustixWinsize, tcsetwinsize};

/// Active PTY session bound to one user shell process.
pub struct PtySession {
    master_writer: Arc<Mutex<File>>,
    child: Mutex<Option<Child>>,
}

impl PtySession {
    /// Allocate a PTY (`cols x rows`), spawn `$SHELL` (or `/bin/bash`), and return the session + async output stream.
    ///
    /// Output is read on a dedicated blocking thread so the GTK main thread performs **zero polling** while idle.
    ///
    /// # Errors
    /// Returns an error if PTY allocation or shell spawn fails.
    pub fn spawn(
        cols: u16,
        rows: u16,
        command: Option<&[String]>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Vec<u8>>), String> {
        let ws = Winsize { ws_row: rows.max(4), ws_col: cols.max(10), ws_xpixel: 0, ws_ypixel: 0 };
        let OpenptyResult { master, slave } = openpty(Some(&ws), None).map_err(|e| format!("openpty failed: {e}"))?;

        let slave_in = slave.try_clone().map_err(|e| format!("dup slave stdin: {e}"))?;
        let slave_out = slave.try_clone().map_err(|e| format!("dup slave stdout: {e}"))?;
        let slave_err: OwnedFd = slave;

        let mut cmd = if let Some(argv) = command
            && let Some((prog, rest)) = argv.split_first()
        {
            let mut c = Command::new(prog);
            c.args(rest);
            c
        } else {
            let shell = std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".to_owned());
            Command::new(shell)
        };
        cmd.env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        let child = cmd.spawn().map_err(|e| format!("failed to spawn shell: {e}"))?;

        let master_file = File::from(master);
        let mut reader = master_file.try_clone().map_err(|e| format!("dup master reader: {e}"))?;
        let (tx, rx) = mpsc::unbounded::<Vec<u8>>();

        let _ = thread::Builder::new().name("neodesk-pty-read".to_owned()).spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.unbounded_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Ok((Self { master_writer: Arc::new(Mutex::new(master_file)), child: Mutex::new(Some(child)) }, rx))
    }

    /// Write raw UTF-8/ANSI key bytes to the shell PTY.
    pub fn write_bytes(&self, bytes: &[u8]) {
        if let Ok(mut f) = self.master_writer.lock() {
            let _ = f.write_all(bytes);
            let _ = f.flush();
        }
    }

    /// Notify the kernel PTY driver of a new terminal grid size (`cols x rows`).
    pub fn resize(&self, cols: u16, rows: u16) {
        if let Ok(f) = self.master_writer.lock() {
            let ws = RustixWinsize { ws_row: rows.max(4), ws_col: cols.max(10), ws_xpixel: 0, ws_ypixel: 0 };
            let _ = tcsetwinsize(&*f, ws);
        }
    }

    /// Cleanly terminate the child shell when the tab or window closes.
    pub fn close(&self) {
        if let Ok(mut slot) = self.child.lock()
            && let Some(mut child) = slot.take()
        {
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
