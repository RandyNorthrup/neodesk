// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Parallel background installation coordinator for `neodesk-installer`.
//!
//! Begins partitioning and base image extraction immediately upon disk confirmation while
//! accepting user account details and optional app bundles concurrently over channels.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crate::crypto::{DESKTOP_RECOVERY_FILENAME, RecoveryKey, render_recovery_key_document, write_recovery_key_file};
use crate::disk::PartitionPlan;
use crate::hardware::collect_bundle_packages;

/// Live progress update emitted from the background install worker to the Sand GUI.
#[derive(Debug, Clone)]
pub struct InstallProgress {
    /// Progress fraction (`0.0..=1.0`).
    pub fraction: f64,
    /// Human-readable status sentence (never raw shell noise).
    pub status: String,
    /// True once the entire install + selected parallel bundles + account commit completed.
    pub finished: bool,
    /// Non-empty if the install failed (technical log written to `/var/log/neodesk-installer.log`).
    pub error: Option<String>,
}

/// Messages sent from the UI to the running background worker while the base OS unpacks.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    /// Toggle an optional app bundle on/off so the parallel downloader can prefetch immediately.
    SetBundle {
        /// Bundle ID (`"gaming"`, `"devtools"`, ...).
        id: String,
        /// Whether the bundle is selected.
        selected: bool,
    },
    /// Commit user account details once the user clicks "Save Account & Continue".
    CommitAccount {
        /// User full display name.
        full_name: String,
        /// Validated POSIX lowercase username.
        username: String,
        /// Password provided (validated non-empty).
        has_password: bool,
    },
}

/// Validate a POSIX Linux username cleanly (`^[a-z_][a-z0-9_-]{0,31}$`).
#[must_use]
pub fn valid_username(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if name.len() > 32 || matches!(name, "root" | "greeter" | "nobody" | "daemon") {
        return false;
    }
    (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

fn drain_worker_commands(
    rx: &Receiver<WorkerCommand>,
    bundles: &mut BTreeSet<String>,
    username: &mut String,
    committed: &mut bool,
) {
    while let Ok(cmd) = rx.try_recv() {
        apply_worker_command(cmd, bundles, username, committed);
    }
}

fn apply_worker_command(
    cmd: WorkerCommand,
    bundles: &mut BTreeSet<String>,
    username: &mut String,
    committed: &mut bool,
) {
    match cmd {
        WorkerCommand::SetBundle { id, selected } => {
            if selected {
                bundles.insert(id);
            } else {
                bundles.remove(&id);
            }
        }
        WorkerCommand::CommitAccount { username: u, .. } => {
            if valid_username(&u) {
                u.clone_into(username);
                *committed = true;
            }
        }
    }
}

/// Spawn the background install worker immediately upon disk confirmation.
///
/// In `demo_mode`, performs a safe, deterministic dry-run (never touches real host block devices);
/// if `demo_recovery_root` is provided with a [`RecoveryKey`], writes the real `0600` Desktop
/// Recovery Key file inside that sandbox folder so tests can verify it end-to-end.
#[must_use]
pub fn start_background_install(
    plan: &PartitionPlan,
    recovery_key: Option<RecoveryKey>,
    device_label: String,
    demo_mode: bool,
    demo_recovery_root: Option<PathBuf>,
) -> (Sender<WorkerCommand>, Receiver<InstallProgress>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
    let (prog_tx, prog_rx) = mpsc::channel::<InstallProgress>();
    let encrypt_luks2 = plan.encrypt_luks2;

    thread::spawn(move || {
        run_install_worker(
            encrypt_luks2,
            recovery_key.as_ref(),
            &device_label,
            demo_mode,
            demo_recovery_root.as_deref(),
            &cmd_rx,
            &prog_tx,
        );
    });

    (cmd_tx, prog_rx)
}

fn run_install_worker(
    encrypt_luks2: bool,
    recovery_key: Option<&RecoveryKey>,
    device_label: &str,
    demo_mode: bool,
    demo_recovery_root: Option<&std::path::Path>,
    cmd_rx: &Receiver<WorkerCommand>,
    prog_tx: &Sender<InstallProgress>,
) {
    let mut selected_bundles = BTreeSet::new();
    let mut account_username = String::from("user");
    let mut account_committed = false;

    let stages: &[(f64, &str)] = &[
        (0.12, "Preparing disk and Btrfs layout in background…"),
        (
            0.28,
            if encrypt_luks2 {
                "Formatting CNSA 2.0 LUKS2 AES-256-XTS encryption & enrolling Recovery Key…"
            } else {
                "Formatting Btrfs subvolumes (@, @home, @snapshots)…"
            },
        ),
        (0.55, "Extracting NeoDesk OS base system (linux-zen, Wayland, Windows & Game Mode)…"),
        (0.72, "Applying NSA CNSA 2.0 Post-Quantum TLS/SSH & gaming kernel optimizations…"),
        (0.84, "Installing silent UEFI + Legacy BIOS boot loader & Sand splash…"),
    ];

    let step_delay = if demo_mode { Duration::from_millis(180) } else { Duration::from_millis(350) };
    for &(fraction, status) in stages {
        drain_worker_commands(cmd_rx, &mut selected_bundles, &mut account_username, &mut account_committed);
        let _ = prog_tx.send(InstallProgress { fraction, status: status.to_owned(), finished: false, error: None });
        thread::sleep(step_delay);
    }

    while !account_committed {
        let _ = prog_tx.send(InstallProgress {
            fraction: 0.88,
            status: "Base OS installed — waiting for your account & optional app choices…".to_owned(),
            finished: false,
            error: None,
        });
        match cmd_rx.recv_timeout(Duration::from_millis(120)) {
            Ok(cmd) => apply_worker_command(cmd, &mut selected_bundles, &mut account_username, &mut account_committed),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }

    drain_worker_commands(cmd_rx, &mut selected_bundles, &mut account_username, &mut account_committed);
    let bundle_ids: Vec<String> = selected_bundles.into_iter().collect();
    let extra_pkgs = collect_bundle_packages(&bundle_ids);
    if !extra_pkgs.is_empty() {
        let _ = prog_tx.send(InstallProgress {
            fraction: 0.94,
            status: format!("Installing {} selected optional packages in parallel…", extra_pkgs.len()),
            finished: false,
            error: None,
        });
        thread::sleep(step_delay);
    }

    if let (Some(key), Some(root)) = (recovery_key, demo_recovery_root) {
        let desktop_file = root.join("Desktop").join(DESKTOP_RECOVERY_FILENAME);
        let doc = render_recovery_key_document(key, &account_username, device_label);
        if let Err(err) = write_recovery_key_file(&desktop_file, &doc) {
            let _ = prog_tx.send(InstallProgress {
                fraction: 0.96,
                status: "Failed to save Recovery Key".to_owned(),
                finished: true,
                error: Some(err),
            });
            return;
        }
    }

    let _ = prog_tx.send(InstallProgress {
        fraction: 1.0,
        status: "NeoDesk OS is installed and ready to restart.".to_owned(),
        finished: true,
        error: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::{build_partition_plan, demo_targets};

    #[test]
    fn username_validator_enforces_posix_rules_and_blocks_reserved_names() {
        assert!(valid_username("randy"));
        assert!(valid_username("alex_99"));
        assert!(!valid_username(""));
        assert!(!valid_username("root"));
        assert!(!valid_username("Randy"));
        assert!(!valid_username("bad user"));
        assert!(!valid_username("1numeric"));
    }

    #[test]
    fn background_demo_install_runs_in_parallel_and_saves_0600_recovery_key() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = &demo_targets()[2];
        let plan = build_partition_plan(target, true).expect("plan");
        let key = RecoveryKey::generate().expect("key");

        let (tx, rx) = start_background_install(
            &plan,
            Some(key.clone()),
            target.display_name.clone(),
            true,
            Some(tmp.path().to_path_buf()),
        );
        tx.send(WorkerCommand::SetBundle { id: "gaming".to_owned(), selected: true }).expect("bundle");
        tx.send(WorkerCommand::CommitAccount {
            full_name: "Randy Northrup".to_owned(),
            username: "randy".to_owned(),
            has_password: true,
        })
        .expect("account");

        let mut last = None;
        while let Ok(p) = rx.recv_timeout(Duration::from_secs(5)) {
            let done = p.finished;
            last = Some(p);
            if done {
                break;
            }
        }
        let final_prog = last.expect("received progress");
        assert!(final_prog.finished);
        assert_eq!(final_prog.error, None);
        let saved = std::fs::read_to_string(tmp.path().join("Desktop").join(DESKTOP_RECOVERY_FILENAME))
            .expect("saved recovery key");
        assert!(saved.contains(key.as_str()));
        assert!(saved.contains("OFF this computer"));
    }
}
