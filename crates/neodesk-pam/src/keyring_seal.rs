// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Machine-sealed keyring credential storage for passwordless logins (Touch ID & NeoDesk PIN).
//!
//! When a user authenticates with their Linux password at login (or changes their password),
//! `pam_neodesk_pin.so keyring_save` encrypts the verified password with `systemd-creds`
//! (`--with-key=auto` using TPM2 when available, falling back to `--with-key=host` on hardware
//! without a TPM2 chip such as Apple T2 Macs) and writes it `0600 root:root` under
//! `/var/lib/neodesk/keyring-seal/<username>.cred`.
//!
//! When the user subsequently logs in via Touch ID (`pam_fprintd.so`) or PIN (`pam_neodesk_pin.so`),
//! `pam_neodesk_pin.so keyring_load` unseals the credential inside the root PAM transaction and
//! places it into `PAM_AUTHTOK` so `pam_gnome_keyring.so` unlocks `login.keyring` silently — matching
//! macOS Keychain / Windows Hello behaviour with zero plaintext secrets on disk.
//!
//! If no sealed credential exists yet (e.g., first Touch ID login before a password login),
//! `keyring_load` clears `PAM_AUTHTOK` to `NULL` so `pam_gnome_keyring.so` never tries `""` or the
//! PIN against `login.keyring` and never shows the false *"password no longer matches"* dialog.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;

use crate::pin;

/// Root-only directory (`0700 root:root`) holding per-user `systemd-creds` sealed keyring blobs.
pub const SYSTEM_SEAL_DIR: &str = "/var/lib/neodesk/keyring-seal";
/// Default path to `systemd-creds`.
const SYSTEMD_CREDS_BIN: &str = "/usr/bin/systemd-creds";
/// Maximum accepted sealed credential file size (64 KiB; real blobs are ~256 bytes).
const MAX_CRED_FILE_BYTES: u64 = 64 * 1024;
/// Maximum accepted unsealed password length (4 KiB).
const MAX_SECRET_BYTES: usize = 4096;

/// Sensitive byte buffer whose contents are volatile-zeroed when dropped.
#[derive(Debug, PartialEq, Eq)]
pub struct SealedSecret {
    bytes: Vec<u8>,
}

impl SealedSecret {
    /// Wrap sensitive UTF-8 bytes in a self-zeroing container.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    /// Borrow the unsealed bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Borrow the unsealed bytes as a UTF-8 string slice.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.bytes).ok()
    }
}

impl Drop for SealedSecret {
    fn drop(&mut self) {
        for byte in &mut self.bytes {
            // SAFETY: Volatile write prevents dead-store elimination of secret bytes.
            unsafe { ptr::write_volatile(byte, 0) };
        }
        self.bytes.clear();
    }
}

/// Path to `username`'s sealed credential file (`<dir>/<username>.cred`), or `None` if invalid.
#[must_use]
pub fn cred_path(dir: &Path, username: &str) -> Option<PathBuf> {
    pin::is_valid_username(username).then(|| dir.join(format!("{username}.cred")))
}

/// Stable `systemd-creds` credential name bound into the authenticated encryption header.
#[must_use]
pub fn cred_name(username: &str) -> Option<String> {
    pin::is_valid_username(username).then(|| format!("neodesk-keyring-{username}"))
}

/// Seal `password` for `username` inside `dir` using `/usr/bin/systemd-creds`.
///
/// # Errors
/// Returns an error if `username` or `password` is invalid, `dir` cannot be created,
/// or `systemd-creds encrypt` fails for both `auto` and `host` keys.
pub fn seal_password(dir: &Path, username: &str, password: &str) -> Result<(), String> {
    seal_password_with_bin(Path::new(SYSTEMD_CREDS_BIN), dir, username, password)
}

/// Unseal `username`'s saved password from `dir` using `/usr/bin/systemd-creds`.
///
/// Returns `Ok(None)` when no sealed credential exists for `username`.
///
/// # Errors
/// Returns an error if `username` is invalid, the credential path is a symlink or oversized,
/// or `systemd-creds decrypt` fails.
pub fn unseal_password(dir: &Path, username: &str) -> Result<Option<SealedSecret>, String> {
    unseal_password_with_bin(Path::new(SYSTEMD_CREDS_BIN), dir, username)
}

/// Seal `password` for `username` inside `dir` using a caller-specified `systemd-creds` binary.
///
/// # Errors
/// Returns an error if validation fails or encryption/writing fails.
pub fn seal_password_with_bin(bin: &Path, dir: &Path, username: &str, password: &str) -> Result<(), String> {
    let Some(target) = cred_path(dir, username) else {
        return Err("invalid username".to_owned());
    };
    let Some(name) = cred_name(username) else {
        return Err("invalid username".to_owned());
    };
    if password.is_empty() || password.len() > MAX_SECRET_BYTES || password.as_bytes().contains(&0) {
        return Err("invalid password for sealing".to_owned());
    }

    fs::create_dir_all(dir).map_err(|err| format!("create seal dir {}: {err}", dir.display()))?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
        .map_err(|err| format!("chmod 0700 {}: {err}", dir.display()))?;

    let tmp = dir.join(format!(".{username}.cred.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);

    // Pre-create temp file with strict 0600 permissions before writing sealed output.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|err| format!("create temp seal file {}: {err}", tmp.display()))?;

    let result = run_encrypt(bin, "auto", &name, password.as_bytes(), &tmp)
        .or_else(|_| run_encrypt(bin, "host", &name, password.as_bytes(), &tmp));

    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("chmod 0600 {}: {err}", tmp.display()));
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {} -> {}: {err}", tmp.display(), target.display()));
    }
    Ok(())
}

/// Unseal `username`'s saved password from `dir` using a caller-specified `systemd-creds` binary.
///
/// # Errors
/// Returns an error if validation fails, the file is unsafe (symlink/oversized), or decryption fails.
pub fn unseal_password_with_bin(bin: &Path, dir: &Path, username: &str) -> Result<Option<SealedSecret>, String> {
    let Some(path) = cred_path(dir, username) else {
        return Err("invalid username".to_owned());
    };
    let Some(name) = cred_name(username) else {
        return Err("invalid username".to_owned());
    };
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("stat {}: {err}", path.display())),
    };
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_CRED_FILE_BYTES {
        return Err(format!("sealed credential {} is not a valid regular file", path.display()));
    }

    let output = Command::new(bin)
        .args(["decrypt", &format!("--name={name}")])
        .arg(&path)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("spawn {} decrypt: {err}", bin.display()))?;

    let secret = SealedSecret::new(output.stdout);
    if !output.status.success() {
        return Err(format!("{} decrypt exited with {:?}", bin.display(), output.status.code()));
    }
    if secret.as_bytes().is_empty()
        || secret.as_bytes().len() > MAX_SECRET_BYTES
        || secret.as_bytes().contains(&0)
        || secret.as_str().is_none()
    {
        return Err("decrypted keyring credential was empty or invalid".to_owned());
    }
    Ok(Some(secret))
}

fn run_encrypt(bin: &Path, key_mode: &str, name: &str, secret: &[u8], out_path: &Path) -> Result<(), String> {
    let mut child = Command::new(bin)
        .args(["encrypt", &format!("--with-key={key_mode}"), &format!("--name={name}"), "-"])
        .arg(out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("spawn {} encrypt: {err}", bin.display()))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(secret).map_err(|err| format!("write secret to {}: {err}", bin.display()))?;
    }
    let status = child.wait().map_err(|err| format!("wait {}: {err}", bin.display()))?;
    if !status.success() {
        return Err(format!("{} encrypt --with-key={key_mode} exited with {:?}", bin.display(), status.code()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_mock_systemd_creds(dir: &Path, fail_auto: bool) -> PathBuf {
        let script = dir.join("mock-systemd-creds");
        let fail_clause = if fail_auto { "if [ \"$key\" = \"--with-key=auto\" ]; then exit 1; fi\n" } else { "" };
        let body = format!(
            "#!/bin/sh\n\
             mode=\"$1\"\n\
             if [ \"$mode\" = \"encrypt\" ]; then\n\
               key=\"$2\"\n\
               name=\"$3\"\n\
               out=\"$5\"\n\
               {fail_clause}\
               printf '%s\\n' \"$name\" > \"$out\"\n\
               cat >> \"$out\"\n\
               exit 0\n\
             elif [ \"$mode\" = \"decrypt\" ]; then\n\
               name=\"$2\"\n\
               inp=\"$3\"\n\
               hdr=$(head -n1 \"$inp\")\n\
               if [ \"$hdr\" != \"$name\" ]; then exit 1; fi\n\
               tail -n +2 \"$inp\"\n\
               exit 0\n\
             fi\n\
             exit 2\n"
        );
        fs::write(&script, body).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[test]
    fn rejects_invalid_usernames_and_empty_or_nul_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock_systemd_creds(dir.path(), false);
        let seal_dir = dir.path().join("seal");

        assert!(cred_path(&seal_dir, "../root").is_none());
        assert!(cred_path(&seal_dir, "BadUser").is_none());
        assert!(seal_password_with_bin(&mock, &seal_dir, "../root", "secret").is_err());
        assert!(seal_password_with_bin(&mock, &seal_dir, "randy", "").is_err());
        assert!(seal_password_with_bin(&mock, &seal_dir, "randy", "bad\0pass").is_err());
    }

    #[test]
    fn seals_with_strict_permissions_falls_back_to_host_key_and_unseals_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock_systemd_creds(dir.path(), true);
        let seal_dir = dir.path().join("seal");

        assert_eq!(unseal_password_with_bin(&mock, &seal_dir, "randy").unwrap(), None);

        seal_password_with_bin(&mock, &seal_dir, "randy", "s3cr3t-pass!").unwrap();

        let dir_mode = fs::metadata(&seal_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        let cred = cred_path(&seal_dir, "randy").unwrap();
        let file_mode = fs::metadata(&cred).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);

        let restored = unseal_password_with_bin(&mock, &seal_dir, "randy").unwrap().unwrap();
        assert_eq!(restored.as_str(), Some("s3cr3t-pass!"));
    }

    #[test]
    fn refuses_symlink_credential_file() {
        let dir = tempfile::tempdir().unwrap();
        let mock = write_mock_systemd_creds(dir.path(), false);
        let seal_dir = dir.path().join("seal");
        fs::create_dir_all(&seal_dir).unwrap();
        let decoy = dir.path().join("decoy");
        fs::write(&decoy, b"--name=neodesk-keyring-randy\nsecret").unwrap();
        std::os::unix::fs::symlink(&decoy, cred_path(&seal_dir, "randy").unwrap()).unwrap();

        assert!(unseal_password_with_bin(&mock, &seal_dir, "randy").is_err());
    }
}
