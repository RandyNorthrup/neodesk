// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic keyring/wallet sealing and unlocking on screen unlock (password, PIN, and Touch ID).
//!
//! Invokes `/usr/lib/neodesk/neodesk-helper` via `pkexec` (authorized password-free for the active
//! local user by `50-neodesk-trusted.rules`) with a strict wall-clock timeout so lock-screen
//! teardown can never stall even if `polkitd` is unavailable.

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

/// Seal a verified Linux password (and unlock the session keyring/wallet), or fall back to
/// unsealing the existing machine-bound credential when `token` was a NeoDesk PIN.
pub fn sync_after_token_unlock(token: &str) {
    if !token.is_empty() && run_helper("keyring-seal", Some(token)) {
        return;
    }
    let _ = run_helper("keyring-unlock", None);
}

/// Unlock the active user's session keyring/wallet using their machine-sealed credential
/// after a biometric (Touch ID) unlock.
pub fn unlock_via_helper() {
    let _ = run_helper("keyring-unlock", None);
}
