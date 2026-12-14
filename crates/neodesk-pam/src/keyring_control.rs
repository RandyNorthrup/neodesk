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
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

/// Root-only PAM service strictly checking `/etc/shadow` via `pam_unix.so` (never PIN or Touch ID).
pub const PASSWD_CHECK_SERVICE: &str = "neodesk-passwd-check";

const GKD_CONTROL_OP_UNLOCK: u32 = 1;
const GKD_CONTROL_RESULT_OK: u32 = 0;
const GKD_CONTROL_RESULT_DENIED: u32 = 1;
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

    let meta = match fs::symlink_metadata(control_socket) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(UnlockOutcome::Unavailable),
        Err(err) => return Err(format!("stat {}: {err}", control_socket.display())),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} is not a regular Unix socket", control_socket.display()));
    }

    let mut stream = match UnixStream::connect(control_socket) {
        Ok(stream) => stream,
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
            return Ok(UnlockOutcome::Unavailable);
        }
        Err(err) => return Err(format!("connect {}: {err}", control_socket.display())),
    };
    let _ = stream.set_read_timeout(Some(SOCKET_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));

    let pw = password.as_bytes();
    let pw_len = u32::try_from(pw.len()).map_err(|_| "password exceeds u32 length".to_owned())?;
    // Packet length covers: total_len (4) + op (4) + pw_len (4) + pw bytes.
    let total_len = 12u32.checked_add(pw_len).ok_or_else(|| "packet length overflow".to_owned())?;

    let mut wire = Vec::with_capacity(1 + usize::try_from(total_len).unwrap_or(0));
    wire.push(0u8); // Credentials handshake byte
    wire.extend_from_slice(&total_len.to_be_bytes());
    wire.extend_from_slice(&GKD_CONTROL_OP_UNLOCK.to_be_bytes());
    wire.extend_from_slice(&pw_len.to_be_bytes());
    wire.extend_from_slice(pw);

    let write_res = stream.write_all(&wire);
    volatile_zero(&mut wire);
    write_res.map_err(|err| format!("write {}: {err}", control_socket.display()))?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).map_err(|err| format!("read header {}: {err}", control_socket.display()))?;
    let resp_len = usize::try_from(u32::from_be_bytes(hdr)).unwrap_or(0);
    if !(8..=MAX_RESPONSE_BYTES).contains(&resp_len) {
        return Err(format!("unexpected gnome-keyring control response length: {resp_len}"));
    }
    let mut body = vec![0u8; resp_len - 4];
    stream.read_exact(&mut body).map_err(|err| format!("read body {}: {err}", control_socket.display()))?;
    let res_code = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);

    match res_code {
        GKD_CONTROL_RESULT_OK => Ok(UnlockOutcome::Unlocked),
        GKD_CONTROL_RESULT_DENIED => Ok(UnlockOutcome::Denied),
        _ => Ok(UnlockOutcome::Unavailable),
    }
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
        let Ok(meta) = fs::symlink_metadata(&sock) else { continue };
        if !meta.file_type().is_socket() {
            continue;
        }
        let Ok(mut stream) = UnixStream::connect(&sock) else { continue };
        let _ = stream.set_write_timeout(Some(SOCKET_IO_TIMEOUT));
        let mut buf = password.as_bytes().to_vec();
        let ok = stream.write_all(&buf).is_ok();
        volatile_zero(&mut buf);
        if ok {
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

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::thread;

    use super::*;

    #[test]
    fn unlock_gnome_keyring_speaks_exact_wire_protocol_for_ok_and_denied() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("control");
        let listener = UnixListener::bind(&sock).expect("bind unix socket");

        let server = thread::spawn(move || {
            for expected_rc in [GKD_CONTROL_RESULT_OK, GKD_CONTROL_RESULT_DENIED] {
                let (mut conn, _) = listener.accept().expect("accept");
                let mut cred_byte = [0xFFu8; 1];
                conn.read_exact(&mut cred_byte).expect("cred byte");
                assert_eq!(cred_byte[0], 0);

                let mut len_buf = [0u8; 4];
                conn.read_exact(&mut len_buf).expect("len");
                let total_len = usize::try_from(u32::from_be_bytes(len_buf)).expect("usize");
                let mut payload = vec![0u8; total_len - 4];
                conn.read_exact(&mut payload).expect("payload");

                let op = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let pw_len = usize::try_from(u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]))
                    .expect("pw_len");
                assert_eq!(op, GKD_CONTROL_OP_UNLOCK);
                assert_eq!(pw_len, payload.len() - 8);
                let pw = std::str::from_utf8(&payload[8..]).expect("utf8");

                let rc = if pw == "hunter2" { GKD_CONTROL_RESULT_OK } else { GKD_CONTROL_RESULT_DENIED };
                assert_eq!(rc, expected_rc);
                let mut reply = Vec::with_capacity(8);
                reply.extend_from_slice(&8u32.to_be_bytes());
                reply.extend_from_slice(&rc.to_be_bytes());
                conn.write_all(&reply).expect("reply");
            }
        });

        assert_eq!(unlock_gnome_keyring(&sock, "hunter2").expect("ok"), UnlockOutcome::Unlocked);
        assert_eq!(unlock_gnome_keyring(&sock, "wrong").expect("denied"), UnlockOutcome::Denied);
        server.join().expect("server thread");
    }

    #[test]
    fn refuses_symlink_and_handles_missing_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing-control");
        assert_eq!(unlock_gnome_keyring(&missing, "secret").expect("missing"), UnlockOutcome::Unavailable);

        let target = dir.path().join("real");
        let _listener = UnixListener::bind(&target).expect("bind");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert!(unlock_gnome_keyring(&link, "secret").is_err());
    }
}
