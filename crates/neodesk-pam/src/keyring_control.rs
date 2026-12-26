// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Direct Unix-socket client for unlocking a user's running `gnome-keyring-daemon` (and optional `KWallet`)
//! without spawning prompts or passing secrets via argv/environment.
//!
//! Speaks the exact `gkd-control` binary wire protocol used by `pam_gnome_keyring.so`:
//! 1. Connect to `$XDG_RUNTIME_DIR/keyring/control` (kernel supplies peer UID via `SO_PEERCRED`).
//! 2. Write one NUL credential byte (`0x00`).
//! 3. Write big-endian packet: `u32(total_len) || u32(1 /* OP_UNLOCK */) || u32(pw_len) || pw_bytes`.
//! 4. Read big-endian response: `u32(total_len) || u32(result_code)` (`0` = OK, `1` = Denied).

use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

/// Root-only PAM service strictly checking `/etc/shadow` via `pam_unix.so` (never PIN or Touch ID).
pub const PASSWD_CHECK_SERVICE: &str = "neodesk-passwd-check";

#[doc(hidden)]
pub const GKD_CONTROL_OP_UNLOCK: u32 = 1;
#[doc(hidden)]
pub const GKD_CONTROL_RESULT_OK: u32 = 0;
#[doc(hidden)]
pub const GKD_CONTROL_RESULT_DENIED: u32 = 1;
const MAX_PASSWORD_BYTES: usize = 4096;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const SOCKET_IO_TIMEOUT: Duration = Duration::from_secs(3);

/// Outcome of an attempt to unlock the user's running `login` keyring via the daemon control socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlockOutcome {
    /// The `login` keyring is now unlocked.
    Unlocked,
    /// The daemon rejected the supplied password.
    Denied,
    /// No running keyring daemon control socket was present.
    Unavailable,
}

/// Canonical `gnome-keyring-daemon` control socket path inside `runtime_dir`.
#[must_use]
pub fn gnome_keyring_control_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("keyring").join("control")
}

fn volatile_zero(buf: &mut [u8]) {
    for byte in buf {
        // SAFETY: Volatile write prevents dead-store elimination of sensitive password bytes.
        unsafe { ptr::write_volatile(byte, 0) };
    }
}

/// Query the kernel-enforced `(pid, uid)` of the listening peer on a connected Unix socket via `SO_PEERCRED`.
///
/// # Errors
/// Returns an error if `getsockopt(SO_PEERCRED)` fails or reports an invalid PID.
pub fn stream_peer_cred(stream: &UnixStream) -> Result<(u32, u32), String> {
    let mut cred = libc::ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `stream` holds a live Unix socket fd and `cred`/`len` are valid initialized pointers.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast::<libc::c_void>(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(format!("SO_PEERCRED failed: {}", std::io::Error::last_os_error()));
    }
    let pid = u32::try_from(cred.pid).map_err(|_| format!("invalid peer pid {}", cred.pid))?;
    if pid == 0 {
        return Err("SO_PEERCRED reported pid 0".to_owned());
    }
    Ok((pid, cred.uid))
}

/// Connect to a local keyring/wallet Unix socket (rejecting symlinks and non-sockets) and return the
/// connected stream plus its kernel `SO_PEERCRED` `(pid, uid)`.
///
/// Returns `Ok(None)` when the socket does not exist or refuses connection (daemon not running).
///
/// # Errors
/// Returns an error if the path is not a Unix socket or connecting/reading `SO_PEERCRED` fails.
pub fn connect_verified_socket(socket_path: &Path) -> Result<Option<(UnixStream, u32, u32)>, String> {
    let meta = match fs::symlink_metadata(socket_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("stat {}: {err}", socket_path.display())),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} is not a regular Unix socket", socket_path.display()));
    }
    let stream = match UnixStream::connect(socket_path) {
        Ok(stream) => stream,
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
            return Ok(None);
        }
        Err(err) => return Err(format!("connect {}: {err}", socket_path.display())),
    };
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
    let (pid, uid) = stream_peer_cred(&stream)?;
    Ok(Some((stream, pid, uid)))
}

/// Send the `gkd-control` `OP_UNLOCK` packet over an already-connected, peer-verified `UnixStream`.
///
/// # Errors
/// Returns an error if the password is invalid or socket I/O fails.
pub fn send_gnome_keyring_unlock(stream: &mut UnixStream, password: &str) -> Result<UnlockOutcome, String> {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES || password.as_bytes().contains(&0) {
        return Err("invalid keyring password".to_owned());
    }
    let pw = password.as_bytes();
    let pw_len = u32::try_from(pw.len()).map_err(|_| "password exceeds u32 length".to_owned())?;
    let total_len = 12u32.checked_add(pw_len).ok_or_else(|| "packet length overflow".to_owned())?;

    let mut wire = Vec::with_capacity(1 + usize::try_from(total_len).unwrap_or(0));
    wire.push(0u8); // Credentials handshake byte
    wire.extend_from_slice(&total_len.to_be_bytes());
    wire.extend_from_slice(&GKD_CONTROL_OP_UNLOCK.to_be_bytes());
    wire.extend_from_slice(&pw_len.to_be_bytes());
    wire.extend_from_slice(pw);

    let write_res = stream.write_all(&wire);
    volatile_zero(&mut wire);
    write_res.map_err(|err| format!("write gnome-keyring control socket: {err}"))?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).map_err(|err| format!("read gnome-keyring header: {err}"))?;
    let resp_len = usize::try_from(u32::from_be_bytes(hdr)).unwrap_or(0);
    if !(8..=MAX_RESPONSE_BYTES).contains(&resp_len) {
        return Err(format!("unexpected gnome-keyring control response length: {resp_len}"));
    }
    let mut body = vec![0u8; resp_len - 4];
    stream.read_exact(&mut body).map_err(|err| format!("read gnome-keyring body: {err}"))?;
    let res_code = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);

    match res_code {
        GKD_CONTROL_RESULT_OK => Ok(UnlockOutcome::Unlocked),
        GKD_CONTROL_RESULT_DENIED => Ok(UnlockOutcome::Denied),
        _ => Ok(UnlockOutcome::Unavailable),
    }
}

/// Write the unlock password over an already-connected, peer-verified KWallet `UnixStream`.
pub fn send_kwallet_unlock(stream: &mut UnixStream, password: &str) -> bool {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES || password.as_bytes().contains(&0) {
        return false;
    }
    let mut buf = password.as_bytes().to_vec();
    let ok = stream.write_all(&buf).is_ok();
    volatile_zero(&mut buf);
    ok
}

/// Unlock the user's running `gnome-keyring-daemon` over `control_socket` using `password`.
///
/// Must be called with the same effective UID as the daemon owner so `SO_PEERCRED` matches.
///
/// # Errors
/// Returns an error if the password is empty/oversized, `control_socket` is a symlink/non-socket,
/// or socket I/O fails unexpectedly.
pub fn unlock_gnome_keyring(control_socket: &Path, password: &str) -> Result<UnlockOutcome, String> {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES || password.as_bytes().contains(&0) {
        return Err("invalid keyring password".to_owned());
    }
    let Some((mut stream, _, _)) = connect_verified_socket(control_socket)? else {
        return Ok(UnlockOutcome::Unavailable);
    };
    send_gnome_keyring_unlock(&mut stream, password)
}

/// Best-effort unlock of any running `kwalletd6` / `kwalletd5` PAM socket inside `runtime_dir`.
///
/// Returns `true` if a KWallet socket was found and written cleanly.
#[must_use]
pub fn unlock_kwallet(runtime_dir: &Path, password: &str) -> bool {
    if password.is_empty() || password.len() > MAX_PASSWORD_BYTES || password.as_bytes().contains(&0) {
        return false;
    }
    let mut sent = false;
    for name in ["kwallet6.socket", "kwallet5.socket"] {
        let sock = runtime_dir.join(name);
        let Ok(Some((mut stream, _, _))) = connect_verified_socket(&sock) else { continue };
        if send_kwallet_unlock(&mut stream, password) {
            sent = true;
        }
    }
    sent
}

/// Unlock the user's running GNOME Keyring (and KWallet if active) inside `runtime_dir`.
///
/// # Errors
/// Propagates unexpected GNOME Keyring control socket errors.
pub fn unlock_session_keyrings(runtime_dir: &Path, password: &str) -> Result<UnlockOutcome, String> {
    let outcome = unlock_gnome_keyring(&gnome_keyring_control_path(runtime_dir), password)?;
    let _ = unlock_kwallet(runtime_dir, password);
    Ok(outcome)
}
