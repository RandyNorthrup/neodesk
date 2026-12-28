// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged machine-sealed keyring sealing and active-session unlocking for `neodesk-helper`.
//!
//! - `keyring-seal`: resolves the calling human user strictly from `PKEXEC_UID` (or `SUDO_UID`),
//!   verifies the stdin-supplied password against `/etc/shadow` via `/etc/pam.d/neodesk-passwd-check`,
//!   seals it `0600 root:root` under `/var/lib/neodesk/keyring-seal/<user>.cred` using `systemd-creds`,
//!   and unlocks the caller's running `gnome-keyring-daemon` (and optional `KWallet`).
//! - `keyring-unlock`: resolves the calling human user strictly from `PKEXEC_UID` (or `SUDO_UID`),
//!   unseals `/var/lib/neodesk/keyring-seal/<user>.cred`, and unlocks only that user's running
//!   keyring daemon after dropping privileges (`uid`/`gid`/`groups`) — never outputting secrets.
//! - `keyring-unlock-client <runtime-dir>`: internal unprivileged helper dropped to the caller's UID/GID
//!   that speaks the `gkd-control` Unix socket protocol directly to `$XDG_RUNTIME_DIR/keyring/control`.

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_pam::keyring_control::{self, UnlockOutcome};
use neodesk_pam::keyring_seal;
use neodesk_pam::pin::is_valid_username;

use crate::{Environment, HelperError};

const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65534;
const MAX_PASSWORD_READ: u64 = 4097;

fn resolve_caller_uid(env: &Environment<'_>) -> Result<u32, HelperError> {
    if let Some(uid) = env.caller_uid_override {
        if uid < MIN_HUMAN_UID || uid == NOBODY_UID {
            return Err(HelperError::Refused(format!("refusing keyring operation for non-human UID {uid}")));
        }
        return Ok(uid);
    }
    let raw = std::env::var("PKEXEC_UID")
        .or_else(|_| std::env::var("SUDO_UID"))
        .map_err(|_| HelperError::Refused("missing PKEXEC_UID/SUDO_UID caller identity".to_owned()))?;
    let uid: u32 = raw.trim().parse().map_err(|_| HelperError::Refused(format!("invalid caller UID {raw:?}")))?;
    if uid < MIN_HUMAN_UID || uid == NOBODY_UID {
        return Err(HelperError::Refused(format!("refusing keyring operation for non-human UID {uid}")));
    }
    Ok(uid)
}

fn lookup_user_by_uid(passwd_file: &Path, target_uid: u32) -> Result<(String, u32, u32), HelperError> {
    let text = fs::read_to_string(passwd_file)?;
    for line in text.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 6
            && let Ok(uid) = parts[2].parse::<u32>()
            && uid == target_uid
        {
            let username = parts[0];
            if !is_valid_username(username) {
                return Err(HelperError::Refused(format!("invalid username {username:?} for UID {target_uid}")));
            }
            let gid: u32 = parts[3]
                .parse()
                .map_err(|_| HelperError::Failed(format!("invalid GID in passwd for UID {target_uid}")))?;
            return Ok((username.to_owned(), uid, gid));
        }
    }
    Err(HelperError::Refused(format!("no passwd entry for UID {target_uid}")))
}

fn read_password_stdin(env: &mut Environment<'_>) -> Result<String, HelperError> {
    let mut raw = if let Some(preset) = env.pin_stdin.take() {
        preset
    } else {
        let mut buf = String::new();
        std::io::stdin().take(MAX_PASSWORD_READ).read_to_string(&mut buf)?;
        buf
    };
    while raw.ends_with('\n') || raw.ends_with('\r') {
        raw.pop();
    }
    Ok(raw)
}

fn unlock_user_runtime_keyrings(uid: u32, gid: u32, password: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let runtime_dir: PathBuf = env.runtime_root.join(uid.to_string());
    if !runtime_dir.is_dir() {
        return Ok(());
    }

    #[cfg(test)]
    if env.is_test_mock() {
        match keyring_control::unlock_session_keyrings(&runtime_dir, password) {
            Ok(UnlockOutcome::Unlocked | UnlockOutcome::Unavailable) => return Ok(()),
            Ok(UnlockOutcome::Denied) => {
                return Err(HelperError::Failed("login keyring rejected the supplied password".to_owned()));
            }
            Err(err) => return Err(HelperError::Failed(err)),
        }
    }

    let exe = std::env::current_exe().map_err(|err| HelperError::Failed(format!("resolve helper path: {err}")))?;
    let mut child = Command::new(exe)
        .arg("keyring-unlock-client")
        .arg(&runtime_dir)
        .uid(uid)
        .gid(gid)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| HelperError::Failed(format!("spawn keyring-unlock-client: {err}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(password.as_bytes());
    }
    let status = child.wait().map_err(|err| HelperError::Failed(format!("wait keyring-unlock-client: {err}")))?;
    if !status.success() {
        return Err(HelperError::Failed(format!("keyring unlock failed (exit {:?})", status.code())));
    }
    Ok(())
}

/// Verify the caller's Linux password via `pam_unix.so`, seal it with `systemd-creds`,
/// and immediately unlock the caller's active session keyring/wallet.
pub(crate) fn keyring_seal(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let caller_uid = resolve_caller_uid(env)?;
    let (username, uid, gid) = lookup_user_by_uid(&env.passwd_file, caller_uid)?;
    let password = read_password_stdin(env)?;
    if password.is_empty() || password.as_bytes().contains(&0) {
        return Err(HelperError::Refused("empty or invalid password".to_owned()));
    }

    #[cfg(test)]
    let verified = match &env.mock_verify_password {
        Some(expected) => expected == &password,
        None => neodesk_pam::verify_unix_password(&username, &password).is_ok(),
    };
    #[cfg(not(test))]
    let verified = neodesk_pam::verify_unix_password(&username, &password).is_ok();
    if !verified {
        return Err(HelperError::Refused("password did not match Linux account".to_owned()));
    }

    keyring_seal::seal_password_with_bin(&env.systemd_creds_bin, &env.keyring_seal_dir, &username, &password)
        .map_err(HelperError::Failed)?;

    // Best-effort unlock of the caller's already-running session keyring/wallet; sealing itself succeeded.
    let _ = unlock_user_runtime_keyrings(uid, gid, &password, env);
    Ok(())
}

/// Unseal the caller's machine-bound keyring credential and unlock only their own active session keyring/wallet.
pub(crate) fn keyring_unlock(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let caller_uid = resolve_caller_uid(env)?;
    let (username, uid, gid) = lookup_user_by_uid(&env.passwd_file, caller_uid)?;

    let Some(secret) = keyring_seal::unseal_password_with_bin(&env.systemd_creds_bin, &env.keyring_seal_dir, &username)
        .map_err(HelperError::Failed)?
    else {
        // No sealed credential exists yet — clean non-fatal no-op.
        return Ok(());
    };
    let Some(password) = secret.as_str() else {
        return Err(HelperError::Failed("unsealed keyring credential was not valid UTF-8".to_owned()));
    };
    unlock_user_runtime_keyrings(uid, gid, password, env)
}

/// Internal unprivileged client invoked with dropped UID/GID to send `OP_UNLOCK` to `$XDG_RUNTIME_DIR/keyring/control`
/// (and optional `KWallet` sockets). Access to `keyring-unlock` requires admin authentication in Polkit (`C1`).
pub(crate) fn keyring_unlock_client(runtime_dir_str: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let runtime_dir = Path::new(runtime_dir_str);
    if !runtime_dir.is_absolute() || !runtime_dir.is_dir() {
        return Err(HelperError::Refused(format!("invalid runtime dir {runtime_dir_str:?}")));
    }
    let password = read_password_stdin(env)?;
    if password.is_empty() {
        return Err(HelperError::Refused("empty keyring secret".to_owned()));
    }
    match keyring_control::unlock_session_keyrings(runtime_dir, &password) {
        Ok(UnlockOutcome::Unlocked | UnlockOutcome::Unavailable) => Ok(()),
        Ok(UnlockOutcome::Denied) => Err(HelperError::Failed("keyring rejected password".to_owned())),
        Err(err) => Err(HelperError::Failed(err)),
    }
}
