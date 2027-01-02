// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The address at which X11 programs find the session: `DISPLAY=:N`.
//!
//! `NeoDesk` holds it from its start to its end, and each X server listens on duplicates of these sockets. So the
//! address is there before an X server is, and it stays the same when one X server follows another. Programs hand the
//! `DISPLAY` that they got to their children, and a sandbox has the socket file itself inside.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};

use smithay::reexports::rustix::io::Errno;
use smithay::reexports::rustix::process::{Pid, getpid, test_kill_process};

/// How many display numbers are tried, as many as Smithay and wlroots try.
const NUMBERS: u32 = 33;

/// The display number that belongs to this session, and its sockets.
#[derive(Debug)]
pub struct X11Address {
    number: u32,
    lock: PathBuf,
    socket: PathBuf,
    /// In the file system, and in Linux's own list of names, where libxcb looks first.
    listeners: [UnixListener; 2],
}

impl X11Address {
    /// Take the first display number that is free in `folder`, which is `/tmp` for every X11 program.
    ///
    /// # Errors
    /// No number is free, or `folder` has no place for X11 sockets.
    pub fn claim(folder: &Path) -> io::Result<Self> {
        let mut last = io::Error::from(ErrorKind::AddrInUse);
        for number in 0..NUMBERS {
            match Self::claim_number(folder, number) {
                Ok(address) => return Ok(address),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    fn claim_number(folder: &Path, number: u32) -> io::Result<Self> {
        let lock = folder.join(format!(".X{number}-lock"));
        let socket = folder.join(format!(".X11-unix/X{number}"));
        // One process can have this name, and it loses it when it ends, however it ends. So this comes first: two
        // sessions that start at the same moment can't both find that the number is left over from a third one.
        let by_name = UnixListener::bind_addr(&SocketAddr::from_abstract_name(socket.as_os_str().as_encoded_bytes())?)?;
        take_lock(&lock)?;
        let by_file = replace(&socket).inspect_err(|_| {
            let _ = fs::remove_file(&lock);
        })?;
        let address = Self { number, lock, socket, listeners: [by_file, by_name] };
        for listener in &address.listeners {
            listener.set_nonblocking(true)?;
        }
        Ok(address)
    }

    /// The number of the display, which no other session has at the same time.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.number
    }

    /// What `DISPLAY` is for the programs of this session.
    #[must_use]
    pub fn display(&self) -> String {
        format!(":{}", self.number)
    }

    /// The sockets that programs connect to.
    #[must_use]
    pub const fn listeners(&self) -> &[UnixListener; 2] {
        &self.listeners
    }

    /// Hang up on the programs that wait for an X server, which can't come.
    pub fn refuse_waiting(&self) {
        for listener in &self.listeners {
            while listener.accept().is_ok() {}
        }
    }
}

impl Drop for X11Address {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(&self.lock);
    }
}

/// X servers keep off a display number whose lock file names a process that runs.
fn take_lock(lock: &Path) -> io::Result<()> {
    let mut file = match File::create_new(lock) {
        Err(err) if err.kind() == ErrorKind::AlreadyExists && is_left_over(lock) => {
            fs::remove_file(lock)?;
            File::create_new(lock)?
        }
        created => created?,
    };
    writeln!(file, "{:>10}", getpid().as_raw_pid()).inspect_err(|_| {
        let _ = fs::remove_file(lock);
    })
}

/// The process that wrote the lock file is gone, so it crashed or was killed.
fn is_left_over(lock: &Path) -> bool {
    let owner = fs::read_to_string(lock).ok().and_then(|text| text.trim().parse().ok()).and_then(Pid::from_raw);
    owner.is_some_and(|pid| test_kill_process(pid) == Err(Errno::SRCH))
}

/// Listen at `socket`. A file that is there already is of an X server that crashed.
fn replace(socket: &Path) -> io::Result<UnixListener> {
    match fs::remove_file(socket) {
        Err(err) if err.kind() != ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    UnixListener::bind(socket)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    fn folder() -> tempfile::TempDir {
        let folder = tempfile::tempdir().expect("a folder");
        fs::create_dir(folder.path().join(".X11-unix")).expect("a folder for sockets");
        folder
    }

    #[test]
    fn two_sessions_get_two_numbers() {
        let folder = folder();
        let first = X11Address::claim(folder.path()).expect("an address");
        let second = X11Address::claim(folder.path()).expect("an address");
        assert_eq!((first.display(), second.display()), (":0".to_owned(), ":1".to_owned()));
        drop(first);
        assert_eq!(X11Address::claim(folder.path()).expect("an address").display(), ":0");
    }

    #[test]
    fn nothing_stays_behind() {
        let folder = folder();
        drop(X11Address::claim(folder.path()).expect("an address"));
        assert!(!folder.path().join(".X0-lock").exists());
        assert!(!folder.path().join(".X11-unix/X0").exists());
    }

    #[test]
    fn what_a_crash_left_is_taken_over() {
        let folder = folder();
        let mut done = std::process::Command::new("true").spawn().expect("a process");
        done.wait().expect("its end");
        fs::write(folder.path().join(".X0-lock"), format!("{:>10}\n", done.id())).expect("its lock");
        drop(UnixListener::bind(folder.path().join(".X11-unix/X0")).expect("its socket"));

        let address = X11Address::claim(folder.path()).expect("an address");
        assert_eq!(address.display(), ":0");
        UnixStream::connect(folder.path().join(".X11-unix/X0")).expect("somebody listens");
    }

    #[test]
    fn a_number_in_use_is_left_alone() {
        let folder = folder();
        let lock = folder.path().join(".X0-lock");
        // Of a running process, of one that is writing it, and of an X server without a lock file.
        fs::write(&lock, format!("{:>10}\n", std::process::id())).expect("a lock");
        fs::write(folder.path().join(".X1-lock"), "").expect("a lock");
        let name = folder.path().join(".X11-unix/X2");
        let name = SocketAddr::from_abstract_name(name.as_os_str().as_encoded_bytes()).expect("a name");
        let _other = UnixListener::bind_addr(&name).expect("a listener");

        assert_eq!(X11Address::claim(folder.path()).expect("an address").display(), ":3");
        assert!(lock.exists());
        assert!(!folder.path().join(".X2-lock").exists());
    }

    #[test]
    fn who_waits_in_vain_is_hung_up_on() {
        let folder = folder();
        let address = X11Address::claim(folder.path()).expect("an address");
        let mut waiting = UnixStream::connect(folder.path().join(".X11-unix/X0")).expect("a connection");
        waiting.set_read_timeout(Some(std::time::Duration::from_secs(5))).expect("a limit");
        address.refuse_waiting();
        assert_eq!(io::Read::read(&mut waiting, &mut [0]).expect("the end of the connection"), 0);
    }
}
