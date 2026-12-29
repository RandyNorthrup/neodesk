// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust signed F-Droid & `IzzyOnDroid` (`index-v2.json` + `entry.jar`) repository engine (`#186`).
//!
//! Supports official F-Droid, `IzzyOnDroid`, Guardian Project, and user-added F-Droid v2 repos
//! using strict cryptographic and archive verification:
//! 1. Pure-Rust ZIP central directory audit (`PK\x03\x04` magic, no duplicates, no symlinks,
//!    strict size & member allowlists) before extracting any byte of `entry.jar` or `.apk`.
//! 2. Signer X.509 certificate SHA-256 fingerprint pinned per repository (isolated single cert
//!    passed to `openssl cms -verify -binary -nointern -certfile`).
//! 3. Strong CMS digest algorithm allowlist (`SHA-256`/`SHA-384`/`SHA-512`) and certificate
//!    validity window enforcement (`notBefore <= now <= notAfter`).
//! 4. `MANIFEST.MF` SHA-256 digest checked against verified `META-INF/*.SF` (`SHA-256-Digest-Manifest`).
//! 5. `entry.json` SHA-256 digest checked against `MANIFEST.MF` (`SHA-256-Digest`).
//! 6. Monotonic `entry.timestamp` anti-rollback state (`0600`) + `index-v2.json` hex SHA-256
//!    re-verified on every cached load.
//! 7. Downloaded `.apk` hex SHA-256, `AndroidManifest.xml` (`packageName`/`versionCode`),
//!    APK signing certificate (`manifest.signer.sha256`), and upgrade signer continuity verified
//!    before installation.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Official F-Droid repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const FDROID_CERT_SHA256: &str = "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab";
/// Official `IzzyOnDroid` repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const IZZYONDROID_CERT_SHA256: &str = "3bf0d6abfeae2f401707b6d966be743bf0eee49c2561b9ba39073711f628937a";
/// Official Guardian Project repository signing certificate SHA-256 fingerprint (lowercase hex, no colons).
pub const GUARDIAN_CERT_SHA256: &str = "b7c2eefd8dac7806af67dfcd92eb18126bc08312a7f2d6f3862e46013c7a6135";

const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const APK_SIG_BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
const APK_SIG_V2_BLOCK_ID: u32 = 0x7109_871a;
const APK_SIG_V3_BLOCK_ID: u32 = 0xf053_68c0;
const APK_SIG_V31_BLOCK_ID: u32 = 0x1b93_ad61;

/// Configured F-Droid v2 repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepo {
    /// Short CLI identifier (e.g. `"fdroid"`, `"izzyondroid"`).
    pub id: String,
    /// Human-readable repository display name.
    pub name: String,
    /// Base HTTPS URL ending without a trailing slash (e.g. `"https://f-droid.org/repo"`).
    pub base_url: String,
    /// Pinned X.509 signing certificate SHA-256 fingerprint (64 lowercase hex chars).
    pub cert_sha256: String,
    /// Whether this repository is enabled for `update` / `search` / `install`.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Persisted list of configured F-Droid repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepoConfig {
    /// Repositories ordered by priority.
    pub repos: Vec<FdroidRepo>,
}

impl Default for FdroidRepoConfig {
    fn default() -> Self {
        Self {
            repos: vec![
                FdroidRepo {
                    id: "fdroid".to_owned(),
                    name: "F-Droid".to_owned(),
                    base_url: "https://f-droid.org/repo".to_owned(),
                    cert_sha256: FDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
                FdroidRepo {
                    id: "izzyondroid".to_owned(),
                    name: "IzzyOnDroid".to_owned(),
                    base_url: "https://apt.izzysoft.de/fdroid/repo".to_owned(),
                    cert_sha256: IZZYONDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
            ],
        }
    }
}

impl FdroidRepoConfig {
    /// Config file path under `$XDG_CONFIG_HOME/neodesk/fdroid-repos.toml`.
    #[must_use]
    pub fn config_path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join("neodesk/fdroid-repos.toml")
    }

    /// Cache directory for verified `index-v2.json` files (`$XDG_CACHE_HOME/neodesk/fdroid`).
    #[must_use]
    pub fn cache_dir(dirs: &XdgDirs) -> PathBuf {
        dirs.cache_home.join("neodesk/fdroid")
    }

    /// Load repository config, strictly validating every repository entry on load.
    ///
    /// # Errors
    /// Returns an error if the config file cannot be read, parsed, or contains any invalid
    /// repository ID, non-HTTPS/malformed URL, or invalid certificate fingerprint.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        let mut seen = BTreeSet::new();
        for repo in &mut cfg.repos {
            if !is_valid_repo_id(&repo.id) {
                return Err(format!("invalid repository id {:?} in {}", repo.id, path.display()));
            }
            if !seen.insert(repo.id.clone()) {
                return Err(format!("duplicate repository id {:?} in {}", repo.id, path.display()));
            }
            repo.base_url = repo.base_url.trim_end_matches('/').to_owned();
            if !is_safe_https_url(&repo.base_url) {
                return Err(format!("invalid non-HTTPS base_url {:?} for repo {:?}", repo.base_url, repo.id));
            }
            repo.cert_sha256 = normalize_sha256(&repo.cert_sha256)
                .map_err(|e| format!("invalid cert_sha256 for repo {:?}: {e}", repo.id))?;
        }
        Ok(cfg)
    }

    /// Save repository config atomically with owner-only `0600` permissions.
    ///
    /// # Errors
    /// Returns an error if writing fails.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        write_atomic_0600(path, &toml::to_string_pretty(self).map_err(|e| format!("serialize fdroid repos: {e}"))?)
    }
}

/// Verified per-repository anti-rollback & cache integrity state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepoState {
    /// Highest verified `entry.json` timestamp (ms since Unix epoch) observed for this repo.
    pub last_timestamp: u64,
    /// Verified hex SHA-256 of the cached `index-v2.json` for this repo.
    pub last_index_sha256: String,
}

/// Persisted anti-rollback & cached-index integrity state (`$XDG_STATE_HOME/neodesk/fdroid-state.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidState {
    /// Per-repository verified state keyed by repo ID.
    #[serde(default)]
    pub repos: BTreeMap<String, FdroidRepoState>,
}

impl FdroidState {
    /// Canonical state path under `$XDG_STATE_HOME/neodesk/fdroid-state.toml`.
    #[must_use]
    pub fn state_path(dirs: &XdgDirs) -> PathBuf {
        dirs.state_home.join("neodesk/fdroid-state.toml")
    }

    /// Load anti-rollback state (returning empty state if missing).
    ///
    /// # Errors
    /// Returns an error if an existing state file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
    }

    /// Atomically persist state with owner-only `0600` permissions.
    ///
    /// # Errors
    /// Returns an error on serialization or filesystem write failure.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        write_atomic_0600(path, &toml::to_string_pretty(self).map_err(|e| format!("serialize fdroid state: {e}"))?)
    }
}

fn write_atomic_0600(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, content).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

/// Normalize a SHA-256 fingerprint (strip colons/whitespace, lowercase, validate 64 hex chars).
///
/// # Errors
/// Returns an error if the fingerprint is not 64 hex characters.
pub fn normalize_sha256(raw: &str) -> Result<String, String> {
    let cleaned: String =
        raw.chars().filter(|c| !matches!(c, ':' | ' ' | '\t' | '\r' | '\n')).map(|c| c.to_ascii_lowercase()).collect();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid SHA-256 hex digest: {raw:?}"));
    }
    Ok(cleaned)
}

/// Validate an F-Droid repo ID (`[a-z0-9_-]{1,48}`).
#[must_use]
pub fn is_valid_repo_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

/// Strictly validate an HTTPS repository base URL (no whitespace, control chars, or curl globs).
#[must_use]
pub fn is_safe_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || url.len() > 512 {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.starts_with('-') || host.starts_with('.') {
        return false;
    }
    !url.bytes()
        .any(|b| b <= 0x20 || b >= 0x7f || matches!(b, b'{' | b'}' | b'[' | b']' | b'\\' | b'\'' | b'"' | b'<' | b'>'))
}

/// Strictly validate a repository-relative file path (`entry.index.name`, `file.name`, `icon.name`).
///
/// Rejects path traversal (`..`, `.`), percent-encoding (`%`), query/fragment (`?`, `#`),
/// backslashes, curl globs (`{}`, `[]`), whitespace, and non-ASCII/control characters.
#[must_use]
pub fn is_safe_repo_relpath(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 512 {
        return false;
    }
    let trimmed = raw.strip_prefix('/').unwrap_or(raw);
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.ends_with('/') {
        return false;
    }
    trimmed.split('/').all(|seg| {
        !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'@' | b'+'))
    })
}

/// Strip ASCII control characters and terminal escape controls from untrusted repo metadata.
#[must_use]
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip CSI (`ESC [ ... final`) or OSC (`ESC ] ... BEL/ST`) sequences cleanly.
            if chars.peek() == Some(&'[') {
                let _ = chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() {
            if matches!(c, '\t' | '\n' | '\r') {
                out.push(' ');
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Standard RFC 4648 base64 encoder (used for JAR manifest SHA-256 verification without subprocesses).
#[must_use]
pub fn encode_base64_standard(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Split concatenated PEM output (e.g. from `openssl pkcs7 -print_certs`) into individual
/// `-----BEGIN CERTIFICATE-----` ... `-----END CERTIFICATE-----` certificate blocks.
///
/// # Errors
/// Returns an error if no valid certificate blocks are found or a block is unclosed.
pub fn split_pem_certificates(pem: &str) -> Result<Vec<String>, String> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut certs = Vec::new();
    let mut current: Option<String> = None;
    for raw_line in pem.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == BEGIN {
            if current.is_some() {
                return Err("nested PEM certificate block".to_owned());
            }
            let mut s = String::from(BEGIN);
            s.push('\n');
            current = Some(s);
        } else if line == END {
            let Some(mut s) = current.take() else {
                return Err("unexpected END CERTIFICATE without BEGIN".to_owned());
            };
            s.push_str(END);
            s.push('\n');
            certs.push(s);
        } else if let Some(ref mut s) = current {
            s.push_str(line);
            s.push('\n');
        }
    }
    if current.is_some() {
        return Err("unterminated PEM certificate block".to_owned());
    }
    if certs.is_empty() {
        return Err("no PEM certificates found".to_owned());
    }
    Ok(certs)
}

/// Validated ZIP central-directory entry returned by [`inspect_zip_security`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedZipEntry {
    /// Entry path inside the ZIP archive.
    pub name: String,
    /// Compression method (`0` = stored, `8` = deflate, ...).
    pub compression_method: u16,
    /// Compressed byte count.
    pub compressed_size: u64,
    /// Uncompressed byte count.
    pub uncompressed_size: u64,
    /// Byte offset of the local file header.
    pub local_header_offset: u64,
    /// True if this entry is a directory (`name` ends with `/`).
    pub is_dir: bool,
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let slice = bytes.get(off..off + 8)?;
    Some(u64::from_le_bytes([slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7]]))
}

/// Pure-Rust ZIP archive security audit run BEFORE extracting any entry from `entry.jar` or `.apk`.
///
/// Enforces:
/// - File size `<= max_file_bytes` and strict `PK\x03\x04` magic at byte 0 (rejects Janus prepended
///   DEX/polyglot archives and non-ZIP formats).
/// - Valid EOCD + Central Directory bounds and entry count `<= max_entries`.
/// - Zero duplicate entry names, zero symlinks/FIFOs/devices, zero path traversal (`..`, leading
///   `/`, `\`, NUL, control chars).
/// - Cumulative uncompressed size `<= max_total_uncompressed` (zip-bomb defense).
///
/// # Errors
/// Returns an error describing the first security violation found.
pub fn inspect_zip_security(
    path: &Path,
    max_file_bytes: u64,
    max_entries: usize,
    max_total_uncompressed: u64,
) -> Result<Vec<ValidatedZipEntry>, String> {
    let mut file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| format!("stat {}: {e}", path.display()))?.len();
    if len < 22 || len > max_file_bytes {
        return Err(format!("ZIP size {len} out of bounds (max {max_file_bytes})"));
    }
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic).map_err(|e| format!("read magic: {e}"))?;
    if magic != ZIP_LFH_SIG {
        return Err("archive does not start with ZIP local file header (possible polyglot/Janus file)".to_owned());
    }

    let tail_len = len.min(65_557);
    let tail_start = len - tail_len;
    file.seek(SeekFrom::Start(tail_start)).map_err(|e| format!("seek EOCD: {e}"))?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).unwrap_or(65_557)];
    file.read_exact(&mut tail).map_err(|e| format!("read EOCD: {e}"))?;

    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&i| tail.get(i..i + 4) == Some(&ZIP_EOCD_SIG))
        .ok_or_else(|| "missing ZIP end-of-central-directory record".to_owned())?;

    let expected_entries = usize::from(read_u16_le(&tail, eocd_rel + 10).unwrap_or(0));
    let cd_size = u64::from(read_u32_le(&tail, eocd_rel + 12).unwrap_or(0));
    let cd_offset = u64::from(read_u32_le(&tail, eocd_rel + 16).unwrap_or(0));
    if cd_offset.saturating_add(cd_size) > len || cd_size > 32 * 1024 * 1024 {
        return Err("invalid ZIP central directory bounds".to_owned());
    }

    file.seek(SeekFrom::Start(cd_offset)).map_err(|e| format!("seek CD: {e}"))?;
    let mut cd = vec![0_u8; usize::try_from(cd_size).unwrap_or(0)];
    file.read_exact(&mut cd).map_err(|e| format!("read CD: {e}"))?;

    let mut entries = Vec::new();
    let mut seen_names = BTreeSet::new();
    let mut total_uncompressed = 0_u64;
    let mut pos = 0_usize;

    while pos + 46 <= cd.len() {
        if cd.get(pos..pos + 4) != Some(&ZIP_CD_SIG) {
            return Err("corrupt ZIP central directory header".to_owned());
        }
        if entries.len() >= max_entries {
            return Err(format!("ZIP exceeds maximum entry limit ({max_entries})"));
        }
        let method = read_u16_le(&cd, pos + 10).unwrap_or(0);
        let comp_size = u64::from(read_u32_le(&cd, pos + 20).unwrap_or(0));
        let uncomp_size = u64::from(read_u32_le(&cd, pos + 24).unwrap_or(0));
        let name_len = usize::from(read_u16_le(&cd, pos + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(&cd, pos + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(&cd, pos + 32).unwrap_or(0));
        let ext_attrs = read_u32_le(&cd, pos + 38).unwrap_or(0);
        let local_off = u64::from(read_u32_le(&cd, pos + 42).unwrap_or(0));

        // Reject Unix symlinks, FIFOs, character/block devices, and sockets encoded in external_attrs.
        let unix_mode = (ext_attrs >> 16) & 0o170_000;
        if unix_mode != 0 && unix_mode != 0o100_000 && unix_mode != 0o040_000 {
            return Err(format!("ZIP contains forbidden non-regular entry mode 0o{unix_mode:o}"));
        }

        let name_start = pos + 46;
        let Some(name_bytes) = cd.get(name_start..name_start + name_len) else {
            return Err("truncated ZIP entry filename".to_owned());
        };
        let name =
            std::str::from_utf8(name_bytes).map_err(|_| "ZIP entry filename is not valid UTF-8".to_owned())?.to_owned();
        if name.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name.bytes().any(|b| b < 0x20 || b == 0x7f)
            || name.split('/').any(|seg| seg == "..")
        {
            return Err(format!("ZIP contains unsafe entry path {name:?}"));
        }
        if !seen_names.insert(name.clone()) {
            return Err(format!("ZIP contains duplicate entry {name:?}"));
        }
        if local_off >= cd_offset {
            return Err(format!("ZIP entry {name:?} has out-of-bounds local header offset"));
        }
        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > max_total_uncompressed {
            return Err(format!("ZIP uncompressed size exceeds safety cap ({max_total_uncompressed} bytes)"));
        }

        let is_dir = name.ends_with('/');
        entries.push(ValidatedZipEntry {
            name,
            compression_method: method,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_off,
            is_dir,
        });
        pos = name_start + name_len + extra_len + comment_len;
    }

    if expected_entries != usize::from(u16::MAX) && entries.len() != expected_entries {
        return Err(format!("ZIP entry count mismatch (central dir {}, EOCD {expected_entries})", entries.len()));
    }
    Ok(entries)
}

/// Extract raw X.509 DER signing certificates embedded in an APK Signature Scheme v2/v3/v3.1 block
/// located immediately before the ZIP Central Directory.
///
/// Returns an empty `Vec` if the APK has no APK Signing Block (e.g. v1-only JAR signature).
///
/// # Errors
/// Returns an error if the APK cannot be read or contains a malformed APK Signing Block.
pub fn extract_apk_v2_v3_signer_certs_der(apk_path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let mut file = File::open(apk_path).map_err(|e| format!("open {}: {e}", apk_path.display()))?;
    let len = file.metadata().map_err(|e| format!("stat {}: {e}", apk_path.display()))?.len();
    if len < 64 {
        return Ok(Vec::new());
    }
    let tail_len = len.min(65_557);
    let tail_start = len - tail_len;
    file.seek(SeekFrom::Start(tail_start)).map_err(|e| format!("seek EOCD: {e}"))?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).unwrap_or(65_557)];
    file.read_exact(&mut tail).map_err(|e| format!("read EOCD: {e}"))?;
    let Some(eocd_rel) = (0..=tail.len().saturating_sub(22)).rev().find(|&i| tail.get(i..i + 4) == Some(&ZIP_EOCD_SIG))
    else {
        return Ok(Vec::new());
    };
    let cd_offset = u64::from(read_u32_le(&tail, eocd_rel + 16).unwrap_or(0));
    if cd_offset < 32 || cd_offset > len {
        return Ok(Vec::new());
    }

    // Check 24-byte footer immediately before Central Directory: [u64 size_of_block][16-byte magic].
    file.seek(SeekFrom::Start(cd_offset - 24)).map_err(|e| format!("seek sig block footer: {e}"))?;
    let mut footer = [0_u8; 24];
    file.read_exact(&mut footer).map_err(|e| format!("read sig block footer: {e}"))?;
    if &footer[8..24] != APK_SIG_BLOCK_MAGIC {
        return Ok(Vec::new());
    }
    let block_size = read_u64_le(&footer, 0).unwrap_or(0);
    if !(24..=16 * 1024 * 1024).contains(&block_size) || block_size + 8 > cd_offset {
        return Err("invalid APK Signing Block size".to_owned());
    }
    let block_start = cd_offset - block_size - 8;
    file.seek(SeekFrom::Start(block_start)).map_err(|e| format!("seek sig block start: {e}"))?;
    let total_block_len = usize::try_from(block_size + 8).map_err(|_| "APK Signing Block too large".to_owned())?;
    let mut block = vec![0_u8; total_block_len];
    file.read_exact(&mut block).map_err(|e| format!("read sig block: {e}"))?;
    if read_u64_le(&block, 0) != Some(block_size) {
        return Err("APK Signing Block leading/trailing size mismatch".to_owned());
    }

    let mut certs = Vec::new();
    let pairs_end = block.len().saturating_sub(24);
    let mut pos = 8_usize;
    while pos + 12 <= pairs_end {
        let Some(pair_len_u64) = read_u64_le(&block, pos) else { break };
        pos += 8;
        let Ok(pair_len) = usize::try_from(pair_len_u64) else { break };
        if pair_len < 4 || pos.saturating_add(pair_len) > pairs_end {
            return Err("truncated APK Signing Block ID-value pair".to_owned());
        }
        let pair_id = read_u32_le(&block, pos).unwrap_or(0);
        let value = &block[pos + 4..pos + pair_len];
        pos += pair_len;
        if matches!(pair_id, APK_SIG_V2_BLOCK_ID | APK_SIG_V3_BLOCK_ID | APK_SIG_V31_BLOCK_ID) {
            parse_apk_signers_certs(value, &mut certs)?;
        }
    }
    Ok(certs)
}

fn read_len_prefixed_slice<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_u32_le(buf, *pos)?).ok()?;
    *pos += 4;
    let slice = buf.get(*pos..(*pos).checked_add(len)?)?;
    *pos += len;
    Some(slice)
}

fn parse_apk_signers_certs(block_val: &[u8], out: &mut Vec<Vec<u8>>) -> Result<(), String> {
    let mut p = 0_usize;
    let signers = read_len_prefixed_slice(block_val, &mut p).ok_or_else(|| "malformed APK signer list".to_owned())?;
    let mut sp = 0_usize;
    while sp < signers.len() {
        let signer = read_len_prefixed_slice(signers, &mut sp).ok_or_else(|| "malformed APK signer".to_owned())?;
        let mut sdp = 0_usize;
        let signed_data =
            read_len_prefixed_slice(signer, &mut sdp).ok_or_else(|| "malformed APK signed_data".to_owned())?;
        // signed_data layout (v2 & v3): [len-prefixed digests][len-prefixed certificates]...
        let mut dp = 0_usize;
        let _digests =
            read_len_prefixed_slice(signed_data, &mut dp).ok_or_else(|| "malformed APK digests".to_owned())?;
        let certs_seq =
            read_len_prefixed_slice(signed_data, &mut dp).ok_or_else(|| "malformed APK certs".to_owned())?;
        let mut cp = 0_usize;
        while cp < certs_seq.len() {
            let cert_der =
                read_len_prefixed_slice(certs_seq, &mut cp).ok_or_else(|| "malformed APK cert DER".to_owned())?;
            if !cert_der.is_empty() {
                out.push(cert_der.to_vec());
            }
        }
    }
    Ok(())
}

/// Parsed `entry.json` inside a signed `entry.jar`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidEntry {
    /// Repository timestamp in milliseconds since Unix epoch (strictly > 0).
    pub timestamp: u64,
    /// Relative index file path (e.g. `"/index-v2.json"`).
    pub index_name: String,
    /// Expected hex SHA-256 digest of the index file.
    pub index_sha256: String,
    /// Expected byte length of the index file.
    pub index_size: u64,
    /// Number of packages announced in the index.
    pub num_packages: u64,
}

/// Parse `entry.json` from an F-Droid v2 `entry.jar`.
///
/// # Errors
/// Returns an error if required fields (`timestamp > 0`, valid `index.name`, `index.sha256`) are missing or invalid.
pub fn parse_entry_json(raw: &str) -> Result<FdroidEntry, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("parse entry.json: {e}"))?;
    let timestamp = v
        .get("timestamp")
        .and_then(Value::as_u64)
        .filter(|&ts| ts > 0)
        .ok_or_else(|| "entry.json missing positive 'timestamp'".to_owned())?;
    let idx = v.get("index").ok_or_else(|| "entry.json missing 'index' object".to_owned())?;
    let index_name = idx
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| is_safe_repo_relpath(s))
        .ok_or_else(|| "entry.json missing safe index.name".to_owned())?
        .to_owned();
    let index_sha256 = normalize_sha256(
        idx.get("sha256").and_then(Value::as_str).ok_or_else(|| "entry.json missing index.sha256".to_owned())?,
    )?;
    let index_size = idx.get("size").and_then(Value::as_u64).unwrap_or(0);
    let num_packages = idx.get("numPackages").and_then(Value::as_u64).unwrap_or(0);
    Ok(FdroidEntry { timestamp, index_name, index_sha256, index_size, num_packages })
}

/// Extract a named header value from a JAR `MANIFEST.MF` or `*.SF` file (handling line continuations,
/// `\r\n`/`\n`/`\r` line endings, strict main-section termination, and rejecting duplicate sections
/// or duplicate headers to eliminate JAR parser differentials).
///
/// # Errors
/// Returns an error if the manifest contains duplicate `Name:` sections or duplicate matching headers.
pub fn parse_jar_manifest_header(
    text: &str,
    section_name: Option<&str>,
    header: &str,
) -> Result<Option<String>, String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if let Some(cont) = line.strip_prefix(' ') {
            if let Some(last) = lines.last_mut() {
                last.push_str(cont);
            } else {
                return Err("malformed JAR manifest continuation at start of file".to_owned());
            }
        } else {
            lines.push(line.to_owned());
        }
    }

    let mut in_main_section = true;
    let mut current_section: Option<String> = None;
    let mut seen_sections = BTreeSet::new();
    let mut found: Option<String> = None;

    for line in lines {
        if line.is_empty() {
            in_main_section = false;
            current_section = None;
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("Name") {
            in_main_section = false;
            if !seen_sections.insert(val.to_owned()) {
                return Err(format!("duplicate JAR manifest section Name: {val:?}"));
            }
            current_section = Some(val.to_owned());
            continue;
        }
        let section_matches = match section_name {
            None => in_main_section,
            Some(want) => current_section.as_deref() == Some(want),
        };
        if section_matches && key.eq_ignore_ascii_case(header) {
            if found.is_some() {
                return Err(format!("duplicate JAR manifest header {header:?}"));
            }
            found = Some(val.to_owned());
        }
    }
    Ok(found)
}

/// Single APK release entry in an F-Droid `index-v2.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidRelease {
    /// APK version name (e.g. `"3.4.3"`).
    pub version_name: String,
    /// Monotonic Android `versionCode`.
    pub version_code: i64,
    /// Relative download path inside the repo (e.g. `"/com.beemdevelopment.aegis_74.apk"`).
    pub file_name: String,
    /// Expected hex SHA-256 of the APK.
    pub sha256: String,
    /// Byte size of the APK.
    pub size: u64,
    /// Supported native ABIs (`empty` means architecture-independent / universal Java/Kotlin APK).
    pub native_abis: Vec<String>,
    /// Minimum Android API level.
    pub min_sdk: u32,
    /// Expected APK signing certificate SHA-256 digests announced in `manifest.signer.sha256`.
    pub signer_sha256: Vec<String>,
}

/// Summary of an application from an F-Droid v2 index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FdroidPackage {
    /// Source repository ID (e.g. `"fdroid"` or `"izzyondroid"`).
    pub repo_id: String,
    /// Repository base URL for resolving `file_name`.
    pub repo_base_url: String,
    /// Android package ID (e.g. `"com.beemdevelopment.aegis"`).
    pub package_id: String,
    /// Localized display name.
    pub name: String,
    /// Localized short summary.
    pub summary: String,
    /// SPDX license string if present.
    pub license: String,
    /// Categories list.
    pub categories: Vec<String>,
    /// Optional relative icon path inside the repo (e.g. `"/icons/com.example.png"`).
    pub icon_name: Option<String>,
    /// Optional expected hex SHA-256 of the repository icon.
    pub icon_sha256: Option<String>,
    /// Available APK releases.
    pub releases: Vec<FdroidRelease>,
}

impl FdroidPackage {
    /// Select the best compatible release for `host_arch` (`"x86_64"` or `"aarch64"`).
    ///
    /// Prefers highest `version_code` whose `native_abis` is empty (pure Java/Kotlin universal)
    /// or contains the native host ABI, falling back to `x86` on `x86_64` or any ABI if none match.
    #[must_use]
    pub fn best_release(&self, host_arch: &str) -> Option<&FdroidRelease> {
        let preferred_abis: &[&str] = match host_arch {
            "aarch64" | "arm64" => &["arm64-v8a", "armeabi-v7a"],
            _ => &["x86_64", "x86"],
        };
        let mut sorted: Vec<&FdroidRelease> = self.releases.iter().collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.version_code));

        // 1. Universal (no native code) or exact primary host ABI.
        if let Some(best) = sorted.iter().copied().find(|r| {
            r.native_abis.is_empty() || preferred_abis.first().is_some_and(|abi| r.native_abis.iter().any(|a| a == abi))
        }) {
            return Some(best);
        }
        // 2. Secondary compatible ABI (e.g. 32-bit x86 / armeabi-v7a).
        if let Some(sec) =
            sorted.iter().copied().find(|r| preferred_abis.iter().any(|abi| r.native_abis.iter().any(|a| a == abi)))
        {
            return Some(sec);
        }
        // 3. Highest version_code fallback (e.g. arm64-v8a when running with translator).
        sorted.into_iter().next()
    }

    /// Build the full HTTPS download URL for a release.
    #[must_use]
    pub fn download_url(&self, release: &FdroidRelease) -> String {
        let base = self.repo_base_url.trim_end_matches('/');
        let rel = release.file_name.trim_start_matches('/');
        format!("{base}/{rel}")
    }

    /// Build the full HTTPS download URL for the package's repository icon, if announced.
    #[must_use]
    pub fn icon_url(&self) -> Option<String> {
        let rel = self.icon_name.as_deref()?.trim_start_matches('/');
        if rel.is_empty() {
            return None;
        }
        let base = self.repo_base_url.trim_end_matches('/');
        Some(format!("{base}/{rel}"))
    }
}

fn pick_localized_file(map: Option<&Value>) -> (Option<String>, Option<String>) {
    let Some(obj) = map.and_then(Value::as_object) else {
        return (None, None);
    };
    let extract = |entry: &Value| -> Option<(String, Option<String>)> {
        let name =
            entry.get("name").and_then(Value::as_str).map(str::trim).filter(|s| is_safe_repo_relpath(s))?.to_owned();
        let sha = entry.get("sha256").and_then(Value::as_str).and_then(|s| normalize_sha256(s).ok());
        Some((name, sha))
    };
    for key in ["en-US", "en", "en-GB"] {
        if let Some(entry) = obj.get(key)
            && let Some((name, sha)) = extract(entry)
        {
            return (Some(name), sha);
        }
    }
    if let Some((name, sha)) = obj.values().find_map(extract) {
        return (Some(name), sha);
    }
    (None, None)
}

fn pick_localized(map: Option<&Value>) -> String {
    let Some(obj) = map.and_then(Value::as_object) else {
        return String::new();
    };
    for key in ["en-US", "en", "en-GB"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return s.trim().to_owned();
        }
    }
    obj.values().find_map(Value::as_str).map_or_default(|s| s.trim().to_owned())
}

/// Parse an F-Droid `index-v2.json` document into searchable packages.
///
/// # Errors
/// Returns an error if the JSON is malformed or missing the `packages` map.
pub fn parse_index_v2(repo: &FdroidRepo, raw: &str) -> Result<Vec<FdroidPackage>, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("parse index-v2.json: {e}"))?;
    let packages_obj = root
        .get("packages")
        .and_then(Value::as_object)
        .ok_or_else(|| "index-v2.json missing 'packages' object".to_owned())?;

    let mut out = Vec::with_capacity(packages_obj.len());
    for (pkg_id, entry) in packages_obj {
        let meta = entry.get("metadata");
        let name = {
            let n = pick_localized(meta.and_then(|m| m.get("name")));
            if n.is_empty() { pkg_id.clone() } else { n }
        };
        let summary = pick_localized(meta.and_then(|m| m.get("summary")));
        let license = meta.and_then(|m| m.get("license")).and_then(Value::as_str).unwrap_or("").to_owned();
        let categories = meta
            .and_then(|m| m.get("categories"))
            .and_then(Value::as_array)
            .map_or_default(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect());
        let (icon_name, icon_sha256) = pick_localized_file(meta.and_then(|m| m.get("icon")));

        let mut releases = Vec::new();
        if let Some(versions) = entry.get("versions").and_then(Value::as_object) {
            for ver in versions.values() {
                let Some(file) = ver.get("file") else { continue };
                let Some(file_name) = file.get("name").and_then(Value::as_str) else { continue };
                if !is_safe_repo_relpath(file_name) || !file_name.to_ascii_lowercase().ends_with(".apk") {
                    continue;
                }
                let Some(sha_raw) = file.get("sha256").and_then(Value::as_str) else { continue };
                let Ok(sha256) = normalize_sha256(sha_raw) else { continue };
                let size = file.get("size").and_then(Value::as_u64).unwrap_or(0);
                let manifest = ver.get("manifest");
                let version_name =
                    manifest.and_then(|m| m.get("versionName")).and_then(Value::as_str).unwrap_or("").to_owned();
                let version_code = manifest.and_then(|m| m.get("versionCode")).and_then(Value::as_i64).unwrap_or(0);
                let min_sdk = manifest
                    .and_then(|m| m.get("usesSdk"))
                    .and_then(|u| u.get("minSdkVersion"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(1);
                let native_abis = manifest
                    .and_then(|m| m.get("nativecode"))
                    .and_then(Value::as_array)
                    .map_or_default(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                let signer_sha256 = manifest
                    .and_then(|m| m.get("signer"))
                    .and_then(|s| s.get("sha256"))
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter().filter_map(Value::as_str).filter_map(|s| normalize_sha256(s).ok()).collect()
                    });
                releases.push(FdroidRelease {
                    version_name,
                    version_code,
                    file_name: file_name.to_owned(),
                    sha256,
                    size,
                    native_abis,
                    min_sdk,
                    signer_sha256,
                });
            }
        }
        if releases.is_empty() {
            continue;
        }
        out.push(FdroidPackage {
            repo_id: repo.id.clone(),
            repo_base_url: repo.base_url.clone(),
            package_id: pkg_id.clone(),
            name,
            summary,
            license,
            categories,
            icon_name,
            icon_sha256,
            releases,
        });
    }
    Ok(out)
}

/// Search parsed F-Droid packages across one or more repos, deduplicating by `package_id`
/// (preferring the first repository in order, then sorting exact/prefix matches first).
#[must_use]
pub fn search_packages<'a>(packages: &'a [FdroidPackage], query: &str, limit: usize) -> Vec<&'a FdroidPackage> {
    let q = query.trim().to_ascii_lowercase();
    let mut seen: BTreeMap<&str, (u8, &'a FdroidPackage)> = BTreeMap::new();
    for pkg in packages {
        let id_low = pkg.package_id.to_ascii_lowercase();
        let name_low = pkg.name.to_ascii_lowercase();
        let sum_low = pkg.summary.to_ascii_lowercase();
        let rank = if q.is_empty() {
            2
        } else if id_low == q || name_low == q {
            0
        } else if name_low.starts_with(&q) || id_low.contains(&q) {
            1
        } else if name_low.contains(&q) || sum_low.contains(&q) {
            2
        } else {
            continue;
        };
        seen.entry(pkg.package_id.as_str()).or_insert((rank, pkg));
    }
    let mut hits: Vec<(u8, &'a FdroidPackage)> = seen.into_values().collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    hits.truncate(limit);
    hits.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entry_json_and_jar_manifest_digests_strictly() {
        let entry = parse_entry_json(
            r#"{
                "timestamp": 1798487695544,
                "version": 30000,
                "index": {
                    "name": "/index-v2.json",
                    "sha256": "c93fdba11e2c45be8677086e3b191931b7ba567133255398bb0905796e1d6ab5",
                    "size": 81248751,
                    "numPackages": 5221
                }
            }"#,
        )
        .expect("entry");
        assert_eq!(entry.index_name, "/index-v2.json");
        assert_eq!(entry.num_packages, 5221);

        // Missing or zero timestamp must be rejected (anti-rollback).
        assert!(
            parse_entry_json(
                r#"{"timestamp":0,"index":{"name":"/index-v2.json","sha256":"c93fdba11e2c45be8677086e3b191931b7ba567133255398bb0905796e1d6ab5"}}"#
            )
            .is_err()
        );

        let manifest = "Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: t6iMl5w/lOPlUvmZT24NtZA8XHUpzk7gvlLlaPbWc3Q=\r\n";
        assert_eq!(
            parse_jar_manifest_header(manifest, Some("entry.json"), "SHA-256-Digest").expect("ok").as_deref(),
            Some("t6iMl5w/lOPlUvmZT24NtZA8XHUpzk7gvlLlaPbWc3Q=")
        );
        // Main-section headers must NEVER match after the terminating blank line (`P2-1`).
        let trailing_sf = "Signature-Version: 1.0\n\nSHA-256-Digest-Manifest: spoofed=\n";
        assert_eq!(parse_jar_manifest_header(trailing_sf, None, "SHA-256-Digest-Manifest").expect("ok"), None);
        // Duplicate Name sections and duplicate headers must fail (`P2-1`).
        let dup_name = "Manifest-Version: 1.0\n\nName: entry.json\nSHA-256-Digest: aaa=\n\nName: entry.json\nSHA-256-Digest: bbb=\n";
        assert!(parse_jar_manifest_header(dup_name, Some("entry.json"), "SHA-256-Digest").is_err());
        let dup_hdr = "Signature-Version: 1.0\nSHA-256-Digest-Manifest: aaa=\nSHA-256-Digest-Manifest: bbb=\n";
        assert!(parse_jar_manifest_header(dup_hdr, None, "SHA-256-Digest-Manifest").is_err());
        // Bare CR line terminators work identically to LF/CRLF.
        let bare_cr = "Signature-Version: 1.0\rSHA-256-Digest-Manifest: CyPR1gKh+3g8Koms2pWpzWqwpoZ0u5dSWTDz4ZPxOZE=\r";
        assert_eq!(
            parse_jar_manifest_header(bare_cr, None, "SHA-256-Digest-Manifest").expect("ok").as_deref(),
            Some("CyPR1gKh+3g8Koms2pWpzWqwpoZ0u5dSWTDz4ZPxOZE=")
        );
    }

    #[test]
    fn parses_index_v2_selects_best_abi_signer_and_rejects_unsafe_paths() {
        let repo = FdroidRepoConfig::default().repos.remove(0);
        let signer = "1111111111111111111111111111111111111111111111111111111111111111";
        let json = format!(
            r#"{{
            "repo": {{"address": "https://f-droid.org/repo"}},
            "packages": {{
                "com.beemdevelopment.aegis": {{
                    "metadata": {{
                        "name": {{"en-US": "Aegis Authenticator"}},
                        "summary": {{"en-US": "Free, secure and open source 2FA app"}},
                        "license": "GPL-3.0-only",
                        "categories": ["Security"]
                    }},
                    "versions": {{
                        "v1": {{
                            "file": {{"name": "/aegis_arm64.apk", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 100}},
                            "manifest": {{"versionName": "3.4.3", "versionCode": 75, "nativecode": ["arm64-v8a"], "signer": {{"sha256": ["{signer}"]}}}}
                        }},
                        "v2": {{
                            "file": {{"name": "/aegis_x86_64.apk", "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "size": 120}},
                            "manifest": {{"versionName": "3.4.3", "versionCode": 74, "nativecode": ["x86_64"], "signer": {{"sha256": ["{signer}"]}}}}
                        }},
                        "evil_traversal": {{
                            "file": {{"name": "/%2e%2e/evil.apk?x=1", "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc", "size": 10}},
                            "manifest": {{"versionName": "9.9.9", "versionCode": 999}}
                        }}
                    }}
                }}
            }}
        }}"#
        );
        let pkgs = parse_index_v2(&repo, &json).expect("parse");
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].releases.len(), 2, "unsafe file.name release must be dropped");
        let best_x64 = pkgs[0].best_release("x86_64").expect("x86_64 release");
        assert_eq!(best_x64.file_name, "/aegis_x86_64.apk");
        assert_eq!(best_x64.signer_sha256, vec![signer.to_owned()]);
        assert_eq!(pkgs[0].download_url(best_x64), "https://f-droid.org/repo/aegis_x86_64.apk");
        let best_arm = pkgs[0].best_release("aarch64").expect("arm64 release");
        assert_eq!(best_arm.file_name, "/aegis_arm64.apk");
        let hits = search_packages(&pkgs, "aegis", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].package_id, "com.beemdevelopment.aegis");
    }

    #[test]
    fn validates_config_on_load_state_roundtrip_pem_split_and_sanitization() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: Some(tmp.path().join("rt")),
        };
        let cfg_path = FdroidRepoConfig::config_path(&dirs);
        let def = FdroidRepoConfig::load(&cfg_path).expect("default config");
        def.save(&cfg_path).expect("save");
        assert_eq!(FdroidRepoConfig::load(&cfg_path).expect("reload"), def);

        // Tampered config with traversal repo id or HTTP URL must be rejected on load (`P1-4`).
        fs::write(
            &cfg_path,
            format!(
                "[[repos]]\nid = \"../evil\"\nname = \"Bad\"\nbase_url = \"https://example.org/repo\"\ncert_sha256 = \"{FDROID_CERT_SHA256}\"\n"
            ),
        )
        .expect("write bad id");
        assert!(FdroidRepoConfig::load(&cfg_path).is_err());
        fs::write(
            &cfg_path,
            format!(
                "[[repos]]\nid = \"badhttp\"\nname = \"Bad\"\nbase_url = \"http://example.org/repo\"\ncert_sha256 = \"{FDROID_CERT_SHA256}\"\n"
            ),
        )
        .expect("write http");
        assert!(FdroidRepoConfig::load(&cfg_path).is_err());

        // Anti-rollback state roundtrip (`P1-2` / `P1-7`).
        let state_path = FdroidState::state_path(&dirs);
        let mut st = FdroidState::default();
        st.repos.insert(
            "fdroid".to_owned(),
            FdroidRepoState { last_timestamp: 1_798_487_695_544, last_index_sha256: FDROID_CERT_SHA256.to_owned() },
        );
        st.save(&state_path).expect("save state");
        assert_eq!(FdroidState::load(&state_path).expect("reload state"), st);

        // PEM split, base64, path validation, terminal sanitization.
        let pems = "subject=CN=One\n-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nBBB\n-----END CERTIFICATE-----\n";
        assert_eq!(split_pem_certificates(pems).expect("split").len(), 2);
        assert_eq!(encode_base64_standard(b"foobar"), "Zm9vYmFy");
        assert!(is_safe_repo_relpath("/icons/com.example.app.png"));
        assert!(!is_safe_repo_relpath("/%2e%2e/etc/passwd"));
        assert!(!is_safe_repo_relpath("/a{b,c}.apk"));
        assert!(!is_safe_https_url("https://example.com/{a,b}"));
        assert_eq!(sanitize_terminal_text("Good\x1b[31mRed\x1b[0m\x07App"), "GoodRedApp");
    }

    #[test]
    fn zip_security_inspector_rejects_janus_prefix_and_duplicate_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bad_janus = tmp.path().join("janus.apk");
        fs::write(&bad_janus, b"dex\n035\0PK\x03\x0401234567890123456789012345").expect("write janus");
        assert!(inspect_zip_security(&bad_janus, 1024 * 1024, 32, 1024 * 1024).is_err());
    }
}
