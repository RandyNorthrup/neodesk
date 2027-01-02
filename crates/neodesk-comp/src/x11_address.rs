// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The address at which X11 programs find the session: `DISPLAY=:N`.
//!
//! `NeoDesk` holds it from its start to its end, and each X server listens on duplicates of these sockets. So the
//! address is there before an X server is, and it stays the same when one X server follows another. Programs hand the
//! `DISPLAY` that they got to their children, and a sandbox has the socket file itself inside.

use std::fs::{self, File, Permissions};
use std::io::{self, ErrorKind, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};

use smithay::reexports::rustix::io::Errno;
use smithay::reexports::rustix::process::{Pid, geteuid, getpid, test_kill_process};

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
    /// No number is free, or `folder` has no safe place for X11 sockets.
    pub fn claim(folder: &Path) -> io::Result<Self> {
        let sockets = socket_folder(folder)?;
        let mut last = io::Error::from(ErrorKind::AddrInUse);
        for number in 0..NUMBERS {
            match Self::claim_number(folder, &sockets, number) {
                Ok(address) => return Ok(address),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    fn claim_number(folder: &Path, sockets: &Path, number: u32) -> io::Result<Self> {
        let lock = folder.join(format!(".X{number}-lock"));
        let socket = sockets.join(format!("X{number}"));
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

/// The folder for the sockets. It isn't there yet in a new container, or before any X server has run.
///
/// Another user must not be able to put a socket of their own in our place. So the folder belongs to this user or to
/// whoever `folder` belongs to, and others can't remove what isn't theirs.
fn socket_folder(folder: &Path) -> io::Result<PathBuf> {
    let sockets = folder.join(".X11-unix");
    match fs::create_dir(&sockets) {
        Ok(()) => fs::set_permissions(&sockets, Permissions::from_mode(0o1777))?,
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let found = fs::symlink_metadata(&sockets)?;
    let owners = [geteuid().as_raw(), fs::metadata(folder)?.uid()];
    let only_own_files = found.mode() & 0o1000 != 0 || found.mode() & 0o022 == 0;
    if found.is_dir() && owners.contains(&found.uid()) && only_own_files {
        Ok(sockets)
    } else {
        Err(io::Error::new(ErrorKind::PermissionDenied, format!("{} isn't safe", sockets.display())))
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
    use std::thread;
    use std::time::{Duration, Instant};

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
        // A test that starts a program at this moment has copies of the sockets until the program runs.
        let is_free = || X11Address::claim(folder.path()).is_ok_and(|address| address.number() == 0);
        let patience = Instant::now() + Duration::from_secs(10);
        while !is_free() {
            assert!(Instant::now() < patience, "the number of a session that ended stays taken");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_new_container_gets_a_folder_for_everybodys_sockets() {
        let folder = tempfile::tempdir().expect("a folder");
        let address = X11Address::claim(folder.path()).expect("an address");
        assert_eq!(address.display(), ":0");
        UnixStream::connect(folder.path().join(".X11-unix/X0")).expect("somebody listens");
        let sockets = fs::metadata(folder.path().join(".X11-unix")).expect("the folder");
        assert_eq!(sockets.mode() & 0o7777, 0o1777, "each user adds sockets and removes only their own");
    }

    #[test]
    fn a_folder_where_others_can_replace_the_socket_is_refused() {
        let folder = folder();
        let sockets = folder.path().join(".X11-unix");
        fs::set_permissions(&sockets, Permissions::from_mode(0o777)).expect("open to everybody");
        let refused = X11Address::claim(folder.path()).expect_err("an unsafe folder");
        assert_eq!(refused.kind(), ErrorKind::PermissionDenied);

        let elsewhere = tempfile::tempdir().expect("a folder");
        fs::remove_dir(&sockets).expect("no folder");
        std::os::unix::fs::symlink(elsewhere.path(), &sockets).expect("a link");
        assert!(X11Address::claim(folder.path()).is_err(), "a link leads to a folder of somebody else");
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
        // Linux never gives a process this number.
        fs::write(folder.path().join(".X0-lock"), format!("{:>10}\n", i32::MAX)).expect("its lock");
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
        waiting.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
        address.refuse_waiting();
        assert_eq!(io::Read::read(&mut waiting, &mut [0]).expect("the end of the connection"), 0);
    }
}
