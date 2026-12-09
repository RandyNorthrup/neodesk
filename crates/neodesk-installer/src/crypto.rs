// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! NSA CNSA 2.0 & Post-Quantum-aligned LUKS2 disk encryption and 256-bit Recovery Key generation.
//!
//! - Cipher: `aes-xts-plain64` with `--key-size 512` (two independent 256-bit AES keys -> 256-bit
//!   symmetric strength, quantum-resistant against Grover's algorithm).
//! - Digest: `sha512` (exceeds CNSA 2.0 SHA-384 minimum) + memory-hard `argon2id` PBKDF.
//! - Non-lockout guarantee: every encrypted disk receives a 256-bit CSPRNG Recovery Key enrolled
//!   in LUKS slot 1 alongside the user's passphrase in slot 0, displayed with copy/USB export
//!   controls and saved `0600` to `~/Desktop/NeoDesk-Recovery-Key.txt` with a clear warning to
//!   move it off the machine.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Exact `cryptsetup` cipher for CNSA 2.0 256-bit XTS disk encryption.
pub const LUKS_CIPHER: &str = "aes-xts-plain64";
/// 512-bit XTS key (two 256-bit AES keys).
pub const LUKS_KEY_BITS: &str = "512";
/// SHA-512 hash (exceeds CNSA 2.0 SHA-384 floor).
pub const LUKS_HASH: &str = "sha512";
/// Memory-hard PBKDF2 replacement for passphrase & recovery key derivation.
pub const LUKS_PBKDF: &str = "argon2id";
/// File name placed inside the newly created user's Desktop directory (`0600`).
pub const DESKTOP_RECOVERY_FILENAME: &str = "NeoDesk-Recovery-Key.txt";

/// Cryptographically random 256-bit Recovery Key formatted in 8 uppercase hex groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryKey {
    formatted: String,
}

impl RecoveryKey {
    /// Generate a fresh 256-bit Recovery Key from the kernel CSPRNG (`/dev/urandom`).
    ///
    /// # Errors
    /// Returns an error if `/dev/urandom` cannot be read.
    pub fn generate() -> Result<Self, String> {
        let mut bytes = [0_u8; 32];
        let mut rng = File::open("/dev/urandom").map_err(|err| format!("open /dev/urandom: {err}"))?;
        rng.read_exact(&mut bytes).map_err(|err| format!("read CSPRNG bytes: {err}"))?;
        Ok(Self::from_bytes(bytes))
    }

    /// Format 32 raw key bytes (256 bits) as `XXXXXXXX-XXXXXXXX-...` (8 groups of 8 hex chars).
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        let mut out = String::with_capacity(71);
        for (i, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            if i > 0 {
                out.push('-');
            }
            for byte in chunk {
                let _ = write!(out, "{byte:02X}");
            }
        }
        Self { formatted: out }
    }

    /// Human-readable dash-grouped 256-bit key string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.formatted
    }
}

/// Build the exact `cryptsetup luksFormat` argv enforcing CNSA 2.0 LUKS2 parameters.
#[must_use]
pub fn luks2_format_argv(partition: &Path) -> Vec<String> {
    vec![
        "/usr/bin/cryptsetup".to_owned(),
        "luksFormat".to_owned(),
        "--type".to_owned(),
        "luks2".to_owned(),
        "--cipher".to_owned(),
        LUKS_CIPHER.to_owned(),
        "--key-size".to_owned(),
        LUKS_KEY_BITS.to_owned(),
        "--hash".to_owned(),
        LUKS_HASH.to_owned(),
        "--pbkdf".to_owned(),
        LUKS_PBKDF.to_owned(),
        "--batch-mode".to_owned(),
        partition.display().to_string(),
    ]
}

/// Build the `cryptsetup luksAddKey` argv to enroll the 256-bit Recovery Key into LUKS slot 1.
#[must_use]
pub fn luks2_add_recovery_key_argv(partition: &Path, existing_keyfile: &Path, recovery_keyfile: &Path) -> Vec<String> {
    vec![
        "/usr/bin/cryptsetup".to_owned(),
        "luksAddKey".to_owned(),
        "--batch-mode".to_owned(),
        "--key-file".to_owned(),
        existing_keyfile.display().to_string(),
        partition.display().to_string(),
        recovery_keyfile.display().to_string(),
    ]
}

/// Render the Recovery Key document saved to `~/Desktop/NeoDesk-Recovery-Key.txt` (`0600`) or USB.
#[must_use]
pub fn render_recovery_key_document(key: &RecoveryKey, username: &str, device_label: &str) -> String {
    format!(
        "NeoDesk OS — Disk Encryption Recovery Key\n\
         =========================================\n\
         \n\
         IMPORTANT SECURITY DISCLAIMER:\n\
         This file was saved here so you can never be accidentally locked out of your\n\
         encrypted NeoDesk OS drive. Please move or copy this Recovery Key to a safe\n\
         location OFF this computer (a password manager, printed paper, or a separate\n\
         USB drive), then delete this file from your Desktop.\n\
         \n\
         Account:       {username}\n\
         Encrypted Disk:{device_label}\n\
         Encryption:    LUKS2 AES-256-XTS (512-bit key) · SHA-512 · Argon2id (CNSA 2.0)\n\
         \n\
         256-BIT RECOVERY KEY:\n\
         {code}\n\
         \n\
         To unlock your system if you forget your password, type this exact Recovery Key\n\
         (including hyphens) at the NeoDesk boot unlock prompt.\n",
        code = key.as_str(),
    )
}

/// Write a Recovery Key file atomically with strict owner-only `0600` permissions.
///
/// # Errors
/// Returns an error if parent directories or the file cannot be created or chmodded.
pub fn write_recovery_key_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create recovery key dir: {err}"))?;
    }
    let tmp = path.with_extension("txt.tmp");
    fs::write(&tmp, content.as_bytes()).map_err(|err| format!("write recovery key: {err}"))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).map_err(|err| format!("chmod 0600: {err}"))?;
    fs::rename(&tmp, path).map_err(|err| format!("finalize recovery key: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_key_has_256_bit_entropy_format_and_is_unique() {
        let k1 = RecoveryKey::generate().expect("generate key 1");
        let k2 = RecoveryKey::generate().expect("generate key 2");
        assert_ne!(k1, k2);
        let groups: Vec<&str> = k1.as_str().split('-').collect();
        assert_eq!(groups.len(), 8);
        for g in groups {
            assert_eq!(g.len(), 8);
            assert!(g.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        }
    }

    #[test]
    fn luks2_command_enforces_cnsa2_aes256_xts_sha512_argon2id() {
        let argv = luks2_format_argv(Path::new("/dev/nvme0n1p2"));
        assert!(argv.windows(2).any(|w| w == ["--type", "luks2"]));
        assert!(argv.windows(2).any(|w| w == ["--cipher", "aes-xts-plain64"]));
        assert!(argv.windows(2).any(|w| w == ["--key-size", "512"]));
        assert!(argv.windows(2).any(|w| w == ["--hash", "sha512"]));
        assert!(argv.windows(2).any(|w| w == ["--pbkdf", "argon2id"]));
    }

    #[test]
    fn recovery_document_writes_with_0600_and_contains_move_disclaimer() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let key = RecoveryKey::from_bytes([0xAB; 32]);
        let doc = render_recovery_key_document(&key, "randy", "Samsung 990 PRO 2 TB");
        assert!(doc.contains("OFF this computer"));
        assert!(doc.contains("delete this file from your Desktop"));
        assert!(doc.contains(key.as_str()));

        let dest = tmp.path().join("Desktop").join(DESKTOP_RECOVERY_FILENAME);
        write_recovery_key_file(&dest, &doc).expect("write recovery key");
        let mode = fs::metadata(&dest).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(fs::read_to_string(&dest).expect("read"), doc);
    }
}
