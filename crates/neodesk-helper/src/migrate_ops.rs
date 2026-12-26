// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged, strictly validated drive unlock, read-only mount, user creation, and home-handoff
//! actions for the NeoDesk Windows/macOS/Time Machine migration assistant (`neodesk-helper`).
//!
//! Security invariants:
//! - Zero shell invocation: every binary is invoked directly by absolute path with explicit `--`.
//! - Passphrases, BitLocker/FileVault recovery keys, and user passwords are read strictly from
//!   `stdin` and never passed in process arguments or written to disk.
//! - Source drives are ALWAYS unlocked and mounted strictly read-only (`--readonly`, `ro,nosuid,nodev`).

use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use neodesk_pam::pin::is_valid_username;

use crate::{Environment, HelperError};

const MOUNT: &str = "/usr/bin/mount";
const UMOUNT: &str = "/usr/bin/umount";
const CRYPTSETUP: &str = "/usr/bin/cryptsetup";
const APFS_FUSE: &str = "/usr/bin/apfs-fuse";
const FVDEMOUNT: &str = "/usr/bin/fvdemount";
const USERADD: &str = "/usr/bin/useradd";
const CHPASSWD: &str = "/usr/bin/chpasswd";
const CHOWN: &str = "/usr/bin/chown";
const MOUNT_ID_PREFIX: &str = "neodesk-mig-";
const MAX_FULL_NAME_LEN: usize = 64;
const MIN_HUMAN_UID: u32 = 1000;
const NOBODY_UID: u32 = 65534;

const RESERVED_USERNAMES: &[&str] = &["root", "greeter", "nobody", "daemon", "bin", "sys", "sync", "adm", "wheel"];
const UNLOCK_KINDS: &[&str] = &["luks", "bitlocker", "filevault-apfs", "filevault-cs"];

/// Validate a Linux block device path (`/dev/sd*`, `/dev/nvme*`, `/dev/vd*`, `/dev/mmcblk*`,
/// `/dev/hd*`, `/dev/loop*`, `/dev/dm-*`, or `/dev/mapper/<safe>`).
pub(crate) fn valid_block_device(device: &str) -> bool {
    let Some(rest) = device.strip_prefix("/dev/") else {
        return false;
    };
    if rest.is_empty() || rest.len() > 64 || rest.contains("..") {
        return false;
    }
    if let Some(mapped) = rest.strip_prefix("mapper/") {
        return !mapped.is_empty() && mapped.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    }
    let prefix_ok = rest.starts_with("sd")
        || rest.starts_with("nvme")
        || rest.starts_with("vd")
        || rest.starts_with("mmcblk")
        || rest.starts_with("hd")
        || rest.starts_with("loop")
        || rest.starts_with("dm-");
    prefix_ok && rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

/// Validate a deterministic NeoDesk migration mount/mapper ID (`neodesk-mig-[a-z0-9_-]+`).
pub(crate) fn valid_mount_id(id: &str) -> bool {
    let Some(suffix) = id.strip_prefix(MOUNT_ID_PREFIX) else {
        return false;
    };
    !suffix.is_empty()
        && id.len() <= 64
        && suffix.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

fn mount_id_for_device(device: &str) -> String {
    let raw = device.strip_prefix("/dev/").unwrap_or(device);
    let sanitized: String =
        raw.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).take(48).collect();
    format!("{MOUNT_ID_PREFIX}{sanitized}")
}

fn valid_full_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_FULL_NAME_LEN && !name.contains(':') && !name.chars().any(char::is_control)
}

fn read_secret_stdin(env: &mut Environment<'_>) -> Result<String, HelperError> {
    if let Some(preset) = env.pin_stdin.take() {
        return Ok(preset.trim_end_matches(['\r', '\n']).to_owned());
    }
    let mut buf = String::new();
    std::io::stdin().take(512).read_to_string(&mut buf)?;
    Ok(buf.trim_end_matches(['\r', '\n']).to_owned())
}

fn run_with_stdin_bytes(program: &str, args: &[&str], secret: &[u8]) -> Result<i32, HelperError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| HelperError::Failed(format!("failed to start {program}: {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(secret);
    }
    let status = child.wait().map_err(|err| HelperError::Failed(format!("wait {program}: {err}")))?;
    Ok(status.code().unwrap_or(1))
}

fn ensure_mount_dir(root: &Path, id: &str) -> Result<PathBuf, HelperError> {
    fs::create_dir_all(root)?;
    let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o755));
    let target = root.join(id);
    fs::create_dir_all(&target)?;
    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o755));
    Ok(target)
}

fn mount_ro_device(
    device: &str,
    fstype: &str,
    mount_point: &Path,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    let mp_str = mount_point.to_string_lossy().into_owned();
    let code = match fstype {
        "apfs" => {
            // Prefer native kernel APFS (`linux-apfs-rw`, present on T2/macOS-ready kernels) first,
            // falling back cleanly to userspace `apfs-fuse` when the kernel has no `apfs` module.
            let kernel_code = (env.run)(&[MOUNT, "-t", "apfs", "-o", "ro,nosuid,nodev", "--", device, &mp_str]);
            if kernel_code == 0 {
                0
            } else if env.apfs_fuse_bin.is_file() {
                let apfs_bin = env.apfs_fuse_bin.to_string_lossy().into_owned();
                (env.run)(&[&apfs_bin, "-o", "ro,allow_other", device, &mp_str])
            } else {
                return Err(HelperError::Failed(
                    "macOS APFS mount failed (neither kernel apfs nor apfs-fuse succeeded)".to_owned(),
                ));
            }
        }
        "ntfs" | "ntfs3" => {
            let c1 = (env.run)(&[MOUNT, "-t", "ntfs3", "-o", "ro,nosuid,nodev", "--", device, &mp_str]);
            if c1 == 0 {
                0
            } else {
                (env.run)(&[MOUNT, "-t", "ntfs-3g", "-o", "ro,nosuid,nodev", "--", device, &mp_str])
            }
        }
        "hfsplus" | "hfs" => (env.run)(&[MOUNT, "-t", "hfsplus", "-o", "ro,nosuid,nodev", "--", device, &mp_str]),
        _ => (env.run)(&[MOUNT, "-o", "ro,nosuid,nodev", "--", device, &mp_str]),
    };
    if code != 0 {
        return Err(HelperError::Failed(format!("could not mount {device} read-only (exit {code})")));
    }
    Ok(())
}

/// Mount an unencrypted Windows, macOS, or Linux partition strictly read-only and print its mount point.
pub(crate) fn migrate_mount(device: &str, fstype: &str, env: &mut Environment<'_>) -> Result<PathBuf, HelperError> {
    if !valid_block_device(device) {
        return Err(HelperError::Refused(format!("invalid block device {device:?}")));
    }
    if fstype.len() > 32 || !fstype.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')) {
        return Err(HelperError::Refused(format!("invalid filesystem type {fstype:?}")));
    }
    let id = mount_id_for_device(device);
    let mount_point = ensure_mount_dir(&env.migrate_root, &id)?;
    mount_ro_device(device, &fstype.to_ascii_lowercase(), &mount_point, env)?;
    let _ = writeln!(std::io::stdout(), "{}", mount_point.display());
    Ok(mount_point)
}

/// Unlock an encrypted `BitLocker`, `FileVault` (APFS/`CoreStorage`), or LUKS drive strictly read-only
/// using a recovery key or password read exclusively from stdin, mount it read-only, and print its path.
pub(crate) fn migrate_unlock(device: &str, kind: &str, env: &mut Environment<'_>) -> Result<PathBuf, HelperError> {
    if !valid_block_device(device) {
        return Err(HelperError::Refused(format!("invalid block device {device:?}")));
    }
    if !UNLOCK_KINDS.contains(&kind) {
        return Err(HelperError::Refused(format!("unsupported encryption kind {kind:?}")));
    }
    let secret = read_secret_stdin(env)?;
    if secret.is_empty() {
        return Err(HelperError::Refused("recovery key or password cannot be empty".to_owned()));
    }
    let id = mount_id_for_device(device);
    let mount_point = ensure_mount_dir(&env.migrate_root, &id)?;
    let mp_str = mount_point.to_string_lossy().into_owned();

    match kind {
        "luks" | "bitlocker" => {
            let crypt_type = if kind == "bitlocker" { "bitlk" } else { "luks" };
            let code = if env.use_mock_stdin_exec {
                (env.run)(&[CRYPTSETUP, "open", "--type", crypt_type, "--readonly", "--key-file=-", "--", device, &id])
            } else {
                run_with_stdin_bytes(
                    CRYPTSETUP,
                    &["open", "--type", crypt_type, "--readonly", "--key-file=-", "--", device, &id],
                    secret.as_bytes(),
                )?
            };
            if code != 0 {
                return Err(HelperError::Failed(
                    "could not unlock encrypted volume — check your recovery key or password".to_owned(),
                ));
            }
            let mapped = format!("/dev/mapper/{id}");
            let fs_hint = if kind == "bitlocker" { "ntfs" } else { "auto" };
            if let Err(err) = mount_ro_device(&mapped, fs_hint, &mount_point, env) {
                let _ = (env.run)(&[CRYPTSETUP, "close", "--", &id]);
                return Err(err);
            }
        }
        "filevault-apfs" => {
            if !env.apfs_fuse_bin.is_file() {
                return Err(HelperError::Failed(
                    "macOS FileVault / APFS driver (apfs-fuse) is not installed; install apfs-fuse to unlock encrypted Mac drives"
                        .to_owned(),
                ));
            }
            let apfs_bin = env.apfs_fuse_bin.to_string_lossy().into_owned();
            let code = if env.use_mock_stdin_exec {
                (env.run)(&[&apfs_bin, "-o", "ro,allow_other", device, &mp_str])
            } else {
                run_with_stdin_bytes(
                    &apfs_bin,
                    &["-o", "ro,allow_other", device, &mp_str],
                    format!("{secret}\n").as_bytes(),
                )?
            };
            if code != 0 {
                return Err(HelperError::Failed(
                    "could not unlock FileVault APFS volume — verify your Mac password or recovery key".to_owned(),
                ));
            }
        }
        "filevault-cs" => {
            if !env.fvdemount_bin.is_file() {
                return Err(HelperError::Failed(
                    "macOS legacy FileVault driver (fvdemount / libfvde) is not installed".to_owned(),
                ));
            }
            let fvde_bin = env.fvdemount_bin.to_string_lossy().into_owned();
            let code = if env.use_mock_stdin_exec {
                (env.run)(&[&fvde_bin, "-p", "-", device, &mp_str])
            } else {
                run_with_stdin_bytes(&fvde_bin, &["-p", "-", device, &mp_str], format!("{secret}\n").as_bytes())?
            };
            if code != 0 {
                return Err(HelperError::Failed("could not unlock legacy FileVault volume".to_owned()));
            }
        }
        _ => return Err(HelperError::Refused(format!("unsupported encryption kind {kind:?}"))),
    }

    let _ = writeln!(std::io::stdout(), "{}", mount_point.display());
    Ok(mount_point)
}

/// Unmount a NeoDesk migration mount point and close any read-only cryptsetup mapping cleanly.
pub(crate) fn migrate_cleanup(mount_id: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !valid_mount_id(mount_id) {
        return Err(HelperError::Refused(format!("invalid migration mount id {mount_id:?}")));
    }
    let mount_point = env.migrate_root.join(mount_id);
    if mount_point.exists() {
        let mp_str = mount_point.to_string_lossy().into_owned();
        let _ = (env.run)(&[UMOUNT, "--", &mp_str]);
        let _ = fs::remove_dir(&mount_point);
    }
    let mapped = Path::new("/dev/mapper").join(mount_id);
    if mapped.exists() || env.use_mock_stdin_exec {
        let _ = (env.run)(&[CRYPTSETUP, "close", "--", mount_id]);
    }
    Ok(())
}

/// Create a new local human user account for a migrated Windows/macOS user (optional password via stdin).
pub(crate) fn migrate_create_user(
    username: &str,
    full_name: &str,
    is_admin_raw: &str,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    if !is_valid_username(username) || RESERVED_USERNAMES.contains(&username) {
        return Err(HelperError::Refused(format!("invalid or reserved username {username:?}")));
    }
    if !valid_full_name(full_name) {
        return Err(HelperError::Refused(format!("invalid display name {full_name:?}")));
    }
    let is_admin = match is_admin_raw {
        "true" => true,
        "false" => false,
        _ => return Err(HelperError::Refused(format!("is_admin must be true or false, got {is_admin_raw:?}"))),
    };
    let groups = if is_admin { "wheel,video,input,audio,seat,storage" } else { "video,input,audio,seat,storage" };
    let code = (env.run)(&[USERADD, "-m", "-s", "/bin/bash", "-c", full_name, "-G", groups, "--", username]);
    if code == 9 {
        return Err(HelperError::Refused(format!("user account {username:?} already exists")));
    }
    if code != 0 {
        return Err(HelperError::Failed(format!("useradd for {username} failed (exit {code})")));
    }
    let password = read_secret_stdin(env)?;
    if !password.is_empty() {
        let line = format!("{username}:{password}\n");
        let ch_code = if env.use_mock_stdin_exec {
            (env.run)(&[CHPASSWD])
        } else {
            run_with_stdin_bytes(CHPASSWD, &[], line.as_bytes())?
        };
        if ch_code != 0 {
            let _ = (env.run)(&["/usr/bin/userdel", "-r", "--", username]);
            return Err(HelperError::Failed(format!("failed to set password for {username}")));
        }
        if !env.use_mock_stdin_exec {
            let _ = neodesk_pam::keyring_seal::seal_password_with_bin(
                &env.systemd_creds_bin,
                &env.keyring_seal_dir,
                username,
                &password,
            );
        }
    }
    Ok(())
}

/// Look up `(uid, gid, home_dir)` for a human user (`UID >= 1000`, excluding `nobody`) in `passwd_file`.
fn lookup_human_user(passwd_file: &Path, username: &str) -> Result<(u32, u32, PathBuf), HelperError> {
    let text = fs::read_to_string(passwd_file)?;
    for line in text.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 6 && parts[0] == username {
            let uid: u32 =
                parts[2].parse().map_err(|_| HelperError::Failed(format!("invalid UID in passwd for {username}")))?;
            let gid: u32 =
                parts[3].parse().map_err(|_| HelperError::Failed(format!("invalid GID in passwd for {username}")))?;
            if uid < MIN_HUMAN_UID || uid == NOBODY_UID {
                return Err(HelperError::Refused(format!("refusing to write into system account {username:?}")));
            }
            return Ok((uid, gid, PathBuf::from(parts[5])));
        }
    }
    Err(HelperError::Refused(format!("user account {username:?} does not exist")))
}

fn copy_tree_no_symlinks(src: &Path, dst: &Path) -> Result<(), HelperError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_tree_no_symlinks(&entry.path(), &target)?;
        } else if meta.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)?;
            let _ = fs::set_permissions(&target, meta.permissions());
        }
    }
    Ok(())
}

/// Move staged restored user files into another human user's home directory and apply exact ownership.
pub(crate) fn migrate_finalize_home(
    username: &str,
    staging_str: &str,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    if !is_valid_username(username) || RESERVED_USERNAMES.contains(&username) {
        return Err(HelperError::Refused(format!("invalid or reserved username {username:?}")));
    }
    let staging = Path::new(staging_str);
    if !staging.is_absolute()
        || staging.components().any(|c| matches!(c, Component::ParentDir))
        || !staging.starts_with(&env.migrate_stage_root)
    {
        return Err(HelperError::Refused(format!(
            "staging directory must live directly under {}",
            env.migrate_stage_root.display()
        )));
    }
    let fname = staging.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !fname.starts_with("neodesk-migrate-stage-") {
        return Err(HelperError::Refused(format!("unexpected staging directory name {fname:?}")));
    }
    let meta = fs::symlink_metadata(staging)
        .map_err(|err| HelperError::Refused(format!("staging directory unreadable: {err}")))?;
    if !meta.file_type().is_dir() {
        return Err(HelperError::Refused("staging path must be a real directory (not a symlink)".to_owned()));
    }
    let (uid, gid, home) = lookup_human_user(&env.passwd_file, username)?;
    neodesk_core::paths::ensure_standard_user_dirs(&home);
    copy_tree_no_symlinks(staging, &home)?;
    let owner = format!("{uid}:{gid}");
    let home_str = home.to_string_lossy().into_owned();
    let code = (env.run)(&[CHOWN, "-R", &owner, "--", &home_str]);
    if code != 0 {
        return Err(HelperError::Failed(format!("chown {owner} on {home_str} failed (exit {code})")));
    }
    let _ = fs::remove_dir_all(staging);
    Ok(())
}

/// Default path for the APFS FUSE driver on Arch/NeoDesk.
pub(crate) const DEFAULT_APFS_FUSE: &str = APFS_FUSE;
/// Default path for the legacy `FileVault` `CoreStorage` mount helper.
pub(crate) const DEFAULT_FVDEMOUNT: &str = FVDEMOUNT;
