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
use crate::disk::{FreeSpaceSide, PartitionPlan, format_bytes};
use crate::hardware::{collect_selected_packages, packages_for_bundle};
use crate::live::{self, AccountSpec, ExtraUser, GUEST_USERNAME, PinSetup, RegionConfig};
use neodesk_pam::pin::{PinKind, validate_pin};

/// How long the install worker waits for a UI command before checking progress again.
const COMMAND_WAIT: Duration = Duration::from_millis(120);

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

/// Committed account, PIN, and region/keyboard payload sent from the UI to the install worker.
#[derive(Debug, Clone)]
pub struct CommittedAccount {
    /// Primary administrator full display name.
    pub full_name: String,
    /// Validated POSIX lowercase username.
    pub username: String,
    /// Account password (piped strictly over stdin in live mode; never logged).
    pub password: String,
    /// Additional standard or administrator accounts created alongside the primary user.
    pub extra_users: Vec<ExtraUser>,
    /// Whether to enable the sandboxed Guest account.
    pub enable_guest: bool,
    /// Optional quick-unlock PIN for the primary administrator account (`H282`).
    pub primary_pin: Option<PinSetup>,
    /// Optional PIN protecting the Guest account from unwanted entry (`H282`).
    pub guest_pin: Option<PinSetup>,
    /// Selected time zone and keyboard layout (`#111`).
    pub region: RegionConfig,
}

/// Messages sent from the UI to the running background worker while the base OS unpacks.
#[derive(Debug, Clone)]
pub enum WorkerCommand {
    /// Toggle an entire optional app bundle on/off so the parallel downloader can prefetch immediately.
    SetBundle {
        /// Bundle ID (`"gaming"`, `"devtools"`, ...).
        id: String,
        /// Whether the bundle is selected.
        selected: bool,
    },
    /// Toggle a single curated optional package on/off from a category dropdown checkbox.
    SetPackage {
        /// Official Arch package name (`"steam"`, `"zed"`, ...).
        package: String,
        /// Whether the package is selected.
        selected: bool,
    },
    /// Commit primary administrator, optional additional users, optional PINs, region, and guest account setting.
    CommitAccount(Box<CommittedAccount>),
}

/// Validate an optional PIN setup form (`label`, `enabled`, `kind`, `pin`, `confirm`) (`H282`).
///
/// # Errors
/// Returns a user-facing validation error if the PIN is enabled and invalid or confirmation differs.
pub fn validate_pin_setup(
    label: &str,
    enabled: bool,
    kind: PinKind,
    pin: &str,
    confirm: &str,
) -> Result<Option<PinSetup>, String> {
    if !enabled {
        return Ok(None);
    }
    if pin.is_empty() {
        return Err(format!("{label}: enter a {} or turn off the PIN switch.", kind.label()));
    }
    validate_pin(kind, pin).map_err(|err| format!("{label}: {err}"))?;
    if pin != confirm {
        return Err(format!("{label}: PIN and confirmation do not match."));
    }
    Ok(Some(PinSetup { kind, pin: pin.to_owned() }))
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

/// Validate the primary administrator, any additional user accounts, and Guest account collision rules.
///
/// # Errors
/// Returns a clear user-facing validation message if any username is invalid/duplicated or a password is blank.
pub fn validate_account_plan(
    primary_username: &str,
    primary_password: &str,
    extra_users: &[ExtraUser],
    enable_guest: bool,
) -> Result<(), String> {
    if !valid_username(primary_username) {
        return Err("Enter a valid lowercase username (letters, digits, '_' or '-', not 'root').".to_owned());
    }
    if enable_guest && primary_username == GUEST_USERNAME {
        return Err("Username 'guest' is reserved when the Guest account is enabled.".to_owned());
    }
    if primary_password.is_empty() {
        return Err("Enter a password for your primary administrator account.".to_owned());
    }
    let mut seen = BTreeSet::from([primary_username.to_owned()]);
    for (idx, user) in extra_users.iter().enumerate() {
        let num = idx + 2;
        if !valid_username(&user.username) {
            return Err(format!("User #{num}: enter a valid lowercase username (letters, digits, '_' or '-')."));
        }
        if enable_guest && user.username == GUEST_USERNAME {
            return Err(format!("User #{num}: username 'guest' is reserved when the Guest account is enabled."));
        }
        if !seen.insert(user.username.clone()) {
            return Err(format!("Duplicate username '{}': every user must have a unique username.", user.username));
        }
        if user.password.is_empty() {
            return Err(format!("User #{num} ({}): enter a password.", user.username));
        }
    }
    Ok(())
}

struct PendingAccount {
    full_name: String,
    username: String,
    password: String,
    extra_users: Vec<ExtraUser>,
    enable_guest: bool,
    primary_pin: Option<PinSetup>,
    guest_pin: Option<PinSetup>,
    region: RegionConfig,
    committed: bool,
}

fn drain_worker_commands(rx: &Receiver<WorkerCommand>, packages: &mut BTreeSet<String>, acct: &mut PendingAccount) {
    while let Ok(cmd) = rx.try_recv() {
        apply_worker_command(cmd, packages, acct);
    }
}

fn apply_worker_command(cmd: WorkerCommand, packages: &mut BTreeSet<String>, acct: &mut PendingAccount) {
    match cmd {
        WorkerCommand::SetBundle { id, selected } => {
            for pkg in packages_for_bundle(&id) {
                if selected {
                    packages.insert((*pkg).to_owned());
                } else {
                    packages.remove(*pkg);
                }
            }
        }
        WorkerCommand::SetPackage { package, selected } => {
            if selected {
                packages.insert(package);
            } else {
                packages.remove(&package);
            }
        }
        WorkerCommand::CommitAccount(payload) => {
            let CommittedAccount {
                full_name,
                username,
                password,
                extra_users,
                enable_guest,
                primary_pin,
                guest_pin,
                region,
            } = *payload;
            if validate_account_plan(&username, &password, &extra_users, enable_guest).is_ok() {
                acct.full_name = full_name;
                acct.username = username;
                acct.password = password;
                acct.extra_users = extra_users;
                acct.enable_guest = enable_guest;
                acct.primary_pin = primary_pin;
                acct.guest_pin = if enable_guest { guest_pin } else { None };
                acct.region = region;
                acct.committed = true;
            }
        }
    }
}

/// Spawn the background install worker immediately upon disk confirmation.
///
/// In `demo_mode`, performs a safe, deterministic dry-run (never touches real host block devices);
/// in live ISO mode (`!demo_mode`), delegates to [`crate::live`] which enforces root + live-ISO
/// safety before touching any block device.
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
    let plan_owned = plan.clone();

    thread::spawn(move || {
        if demo_mode {
            run_demo_worker(
                &plan_owned,
                recovery_key.as_ref(),
                &device_label,
                demo_recovery_root.as_deref(),
                &cmd_rx,
                &prog_tx,
            );
        } else {
            run_live_worker(&plan_owned, recovery_key.as_ref(), &device_label, &cmd_rx, &prog_tx);
        }
    });

    (cmd_tx, prog_rx)
}

fn run_live_worker(
    plan: &PartitionPlan,
    recovery_key: Option<&RecoveryKey>,
    device_label: &str,
    cmd_rx: &Receiver<WorkerCommand>,
    prog_tx: &Sender<InstallProgress>,
) {
    let mut selected_bundles = BTreeSet::new();
    let mut acct = PendingAccount {
        full_name: String::new(),
        username: String::from("user"),
        password: String::new(),
        extra_users: Vec::new(),
        enable_guest: false,
        primary_pin: None,
        guest_pin: None,
        region: RegionConfig::default(),
        committed: false,
    };

    // Wait briefly if LUKS2 encryption is enabled so the user's passphrase is used for slot 0.
    while plan.encrypt_luks2 && !acct.committed {
        let _ = prog_tx.send(InstallProgress {
            fraction: 0.08,
            status: "Enter your account password to encrypt the drive with CNSA 2.0 LUKS2…".to_owned(),
            finished: false,
            error: None,
        });
        match cmd_rx.recv_timeout(COMMAND_WAIT) {
            Ok(cmd) => apply_worker_command(cmd, &mut selected_bundles, &mut acct),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }

    let mut emit = |fraction: f64, status: &str| {
        let _ = prog_tx.send(InstallProgress { fraction, status: status.to_owned(), finished: false, error: None });
    };
    let mounted = match live::prepare_and_unpack_base(plan, &acct.password, recovery_key, &mut emit) {
        Ok(m) => m,
        Err(err) => {
            let _ = prog_tx.send(InstallProgress {
                fraction: 0.0,
                status: "Installation stopped safely".to_owned(),
                finished: true,
                error: Some(err),
            });
            return;
        }
    };

    while !acct.committed {
        emit(0.70, "Base OS installed — waiting for your account & optional app choices…");
        match cmd_rx.recv_timeout(COMMAND_WAIT) {
            Ok(cmd) => apply_worker_command(cmd, &mut selected_bundles, &mut acct),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
    drain_worker_commands(cmd_rx, &mut selected_bundles, &mut acct);
    let extra_pkgs = collect_selected_packages(&selected_bundles);
    let spec = AccountSpec {
        username: &acct.username,
        full_name: &acct.full_name,
        password: &acct.password,
        device_label,
        extra_users: &acct.extra_users,
        enable_guest: acct.enable_guest,
        primary_pin: acct.primary_pin.as_ref(),
        guest_pin: acct.guest_pin.as_ref(),
        region: &acct.region,
    };
    match live::finalize_live_target(plan, &mounted, &spec, recovery_key, &extra_pkgs, &mut emit) {
        Ok(()) => {
            let _ = prog_tx.send(InstallProgress {
                fraction: 1.0,
                status: "NeoDesk OS is installed and ready to restart.".to_owned(),
                finished: true,
                error: None,
            });
        }
        Err(err) => {
            let _ = prog_tx.send(InstallProgress {
                fraction: 0.95,
                status: "Finalization error".to_owned(),
                finished: true,
                error: Some(err),
            });
        }
    }
}

fn build_demo_stages(plan: &PartitionPlan) -> Vec<(f64, String)> {
    let mut stages: Vec<(f64, String)> = Vec::new();
    if let Some(op) = &plan.resize_move {
        stages.push((
            0.08,
            format!(
                "Checking & shrinking {} from {} to {} non-destructively…",
                op.source_partition,
                format_bytes(op.original_bytes),
                format_bytes(op.new_kept_bytes)
            ),
        ));
        if op.free_space_side == FreeSpaceSide::Before {
            stages.push((
                0.14,
                format!(
                    "Shifting {} right (+{}) safely to free space at the front…",
                    op.source_partition,
                    format_bytes(op.freed_for_neodesk_bytes)
                ),
            ));
        }
        stages.push((
            0.18,
            format!(
                "Creating new {} NeoDesk OS partition alongside existing data…",
                format_bytes(op.freed_for_neodesk_bytes)
            ),
        ));
    } else {
        stages.push((0.12, "Preparing disk and Btrfs layout in background…".to_owned()));
    }
    stages.push((
        0.28,
        if plan.encrypt_luks2 {
            "Formatting CNSA 2.0 LUKS2 AES-256-XTS encryption & enrolling Recovery Key…".to_owned()
        } else {
            "Formatting Btrfs subvolumes (@, @home, @snapshots)…".to_owned()
        },
    ));
    stages.push((0.55, "Extracting NeoDesk OS base system (linux-zen, Wayland, Windows & Game Mode)…".to_owned()));
    stages.push((0.72, "Applying NSA CNSA 2.0 Post-Quantum TLS/SSH & gaming kernel optimizations…".to_owned()));
    stages.push((0.84, "Installing silent UEFI + Legacy BIOS boot loader & Sand splash…".to_owned()));
    stages
}

fn run_demo_worker(
    plan: &PartitionPlan,
    recovery_key: Option<&RecoveryKey>,
    device_label: &str,
    demo_recovery_root: Option<&std::path::Path>,
    cmd_rx: &Receiver<WorkerCommand>,
    prog_tx: &Sender<InstallProgress>,
) {
    let mut selected_bundles = BTreeSet::new();
    let mut acct = PendingAccount {
        full_name: String::new(),
        username: String::from("user"),
        password: String::new(),
        extra_users: Vec::new(),
        enable_guest: false,
        primary_pin: None,
        guest_pin: None,
        region: RegionConfig::default(),
        committed: false,
    };

    let stages = build_demo_stages(plan);

    let step_delay = Duration::from_millis(180);
    for (fraction, status) in &stages {
        drain_worker_commands(cmd_rx, &mut selected_bundles, &mut acct);
        let _ =
            prog_tx.send(InstallProgress { fraction: *fraction, status: status.clone(), finished: false, error: None });
        thread::sleep(step_delay);
    }

    while !acct.committed {
        let _ = prog_tx.send(InstallProgress {
            fraction: 0.88,
            status: "Base OS installed — waiting for your account & optional app choices…".to_owned(),
            finished: false,
            error: None,
        });
        match cmd_rx.recv_timeout(COMMAND_WAIT) {
            Ok(cmd) => apply_worker_command(cmd, &mut selected_bundles, &mut acct),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }

    if !acct.extra_users.is_empty() || acct.enable_guest {
        let total = 1 + acct.extra_users.len();
        let guest_note = if acct.enable_guest { " + sandboxed Guest account" } else { "" };
        let _ = prog_tx.send(InstallProgress {
            fraction: 0.91,
            status: format!("Creating {total} user accounts{guest_note}…"),
            finished: false,
            error: None,
        });
        thread::sleep(step_delay);
    }

    drain_worker_commands(cmd_rx, &mut selected_bundles, &mut acct);
    let extra_pkgs = collect_selected_packages(&selected_bundles);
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
        let doc = render_recovery_key_document(key, &acct.username, device_label);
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
        assert!(valid_username("alex"));
        assert!(valid_username("alex_99"));
        assert!(!valid_username(""));
        assert!(!valid_username("root"));
        assert!(!valid_username("Alex"));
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
        tx.send(WorkerCommand::CommitAccount(Box::new(CommittedAccount {
            full_name: "Alex Rivera".to_owned(),
            username: "alex".to_owned(),
            password: "test-password".to_owned(),
            extra_users: vec![ExtraUser {
                username: "sam".to_owned(),
                full_name: "Sam".to_owned(),
                password: "sam-password".to_owned(),
                is_admin: false,
            }],
            enable_guest: true,
            primary_pin: Some(PinSetup { kind: PinKind::Pin4, pin: "4242".to_owned() }),
            guest_pin: Some(PinSetup { kind: PinKind::Pin6, pin: "112233".to_owned() }),
            region: RegionConfig {
                timezone: "America/Los_Angeles".to_owned(),
                kb_layout: "de".to_owned(),
                vconsole_keymap: "de-latin1".to_owned(),
            },
        })))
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

    #[test]
    fn validate_account_plan_rejects_duplicates_and_guest_collision() {
        let valid_extra = ExtraUser {
            username: "sam".to_owned(),
            full_name: "Sam".to_owned(),
            password: "secret".to_owned(),
            is_admin: false,
        };
        assert!(validate_account_plan("alex", "pass", std::slice::from_ref(&valid_extra), true).is_ok());

        let dup = ExtraUser {
            username: "alex".to_owned(),
            full_name: "Dup".to_owned(),
            password: "secret".to_owned(),
            is_admin: false,
        };
        assert!(validate_account_plan("alex", "pass", &[dup], false).is_err());

        let guest_clash = ExtraUser {
            username: "guest".to_owned(),
            full_name: "Guest".to_owned(),
            password: "secret".to_owned(),
            is_admin: false,
        };
        assert!(validate_account_plan("alex", "pass", std::slice::from_ref(&guest_clash), true).is_err());
        assert!(validate_account_plan("alex", "pass", &[guest_clash], false).is_ok());
    }

    #[test]
    fn pin_setup_validator_checks_format_and_confirmation_for_primary_and_guest() {
        assert_eq!(validate_pin_setup("Primary", false, PinKind::Pin4, "", "").expect("disabled"), None);
        assert_eq!(
            validate_pin_setup("Primary", true, PinKind::Pin4, "2468", "2468").expect("pin4"),
            Some(PinSetup { kind: PinKind::Pin4, pin: "2468".to_owned() })
        );
        assert_eq!(
            validate_pin_setup("Guest", true, PinKind::Alphanumeric, "guest99", "guest99").expect("alpha"),
            Some(PinSetup { kind: PinKind::Alphanumeric, pin: "guest99".to_owned() })
        );
        assert!(validate_pin_setup("Primary", true, PinKind::Pin4, "123", "123").is_err());
        assert!(validate_pin_setup("Guest", true, PinKind::Pin6, "123456", "654321").is_err());
        assert!(validate_pin_setup("Guest", true, PinKind::Pin4, "", "").is_err());
    }
}
