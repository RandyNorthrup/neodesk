// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic keyring/wallet sealing on password screen unlock.
//!
//! Invokes `/usr/lib/neodesk/neodesk-helper keyring-seal` via `pkexec` (authorized password-free
//! for the active local user by `50-neodesk-trusted.rules`, after verifying the stdin password
//! against `/etc/shadow`) with a strict wall-clock timeout so lock-screen teardown can never
//! stall even if `polkitd` is unavailable.

use std::io::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PKEXEC: &str = "/usr/bin/pkexec";
const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
const HELPER_TIMEOUT: Duration = Duration::from_millis(1200);
const POLL_INTERVAL: Duration = Duration::from_millis(15);

fn wait_bounded(child: &mut Child, timeout: Duration) -> Option<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.success()),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(_) => return None,
        }
    }
}

fn run_helper(action: &str, stdin_secret: Option<&str>) -> bool {
    if !Path::new(PKEXEC).is_file() || !Path::new(HELPER).is_file() {
        return false;
    }
    let mut cmd = Command::new(PKEXEC);
    cmd.arg(HELPER)
        .arg(action)
        .stdin(if stdin_secret.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    if let Some(secret) = stdin_secret
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(secret.as_bytes());
    }
    wait_bounded(&mut child, HELPER_TIMEOUT).unwrap_or(false)
}

/// Seal a verified Linux password (and unlock the session keyring/wallet) after a password unlock.
///
/// PIN and biometric unlocks no longer call `keyring-unlock` via `pkexec` (`C1`: unsealing without
/// admin auth would expose the login password over the user-owned runtime socket); initial login
/// keyring unlock is handled directly by `pam_neodesk_pin.so` (`keyring_load`) inside `greetd`.
pub fn sync_after_token_unlock(token: &str) {
    if !token.is_empty() {
        let _ = run_helper("keyring-seal", Some(token));
    }
}

/// No-op after biometric (Touch ID) unlock: `greetd`'s root PAM session unlocks the login keyring
/// at sign-in without exposing a prompt-free `keyring-unlock` helper to unprivileged user processes.
pub const fn unlock_via_helper() {}
