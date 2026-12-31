// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust F-Droid / `IzzyOnDroid` v2 signed repository parser, ASN.1 DER CMS algorithm validator,
//! ZIP security auditor, and APK Signature Scheme v2/v3 Merkle digest & block parser (`#186`).
//!
//! Security model:
//! - Downloads `entry.jar` over HTTPS, audits ZIP structure (EOCD comment length, LFH-vs-CD
//!   consistency, zero duplicates/case-collisions/traversal/symlinks/ZIP64/Janus prefixes),
//!   validates CMS DER digest & signature algorithm OIDs against a strict allowlist
//!   (SHA-256/384/512 only), verifies its PKCS#7 signature against the single pinned X.509
//!   certificate SHA-256 fingerprint, checks `MANIFEST.MF` + `entry.json`, enforces monotonic
//!   anti-rollback timestamps, and verifies `index-v2.json` + APK SHA-256 + `AndroidManifest.xml`
//!   + full cryptographic APK v2/v3 or v1 signatures.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use neodesk_core::paths::XdgDirs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Official F-Droid repository base URL.
pub const OFFICIAL_FDROID_URL: &str = "https://f-droid.org/repo";

/// Official F-Droid signing certificate SHA-256 fingerprint (published on f-droid.org).
pub const OFFICIAL_FDROID_CERT_SHA256: &str = "43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab";

/// Official `IzzyOnDroid` repository base URL.
pub const IZZYONDROID_URL: &str = "https://apt.izzysoft.de/fdroid/repo";

/// Official `IzzyOnDroid` signing certificate SHA-256 fingerprint (published on apt.izzysoft.de).
pub const IZZYONDROID_CERT_SHA256: &str = "3bf0d6abfeae2f401707b6d966be743bf0eee49c2561b9ba39073711f628937a";

const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const APK_SIG_BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";

/// APK Signature Scheme v2 block ID.
pub const APK_SIG_V2_BLOCK_ID: u32 = 0x7109_871a;
/// APK Signature Scheme v3 block ID.
pub const APK_SIG_V3_BLOCK_ID: u32 = 0xf053_68c0;
/// APK Signature Scheme v3.1 block ID.
pub const APK_SIG_V31_BLOCK_ID: u32 = 0x1b93_ad61;

/// Configured signed F-Droid-compatible repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepo {
    /// Short lowercase identifier (e.g. `"fdroid"`, `"izzyondroid"`).
    pub id: String,
    /// Human-readable repository name.
    pub name: String,
    /// HTTPS base URL (without trailing slash).
    pub base_url: String,
    /// Pinned X.509 signing certificate SHA-256 hex digest (lowercase, 64 hex chars).
    pub cert_sha256: String,
    /// Whether this repository is active during `update` / `search` / `install`.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Persisted list of signed F-Droid repositories (`$XDG_CONFIG_HOME/neodesk/fdroid-repos.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FdroidRepoConfig {
    /// Configured repositories in priority order.
    pub repos: Vec<FdroidRepo>,
}

impl Default for FdroidRepoConfig {
    fn default() -> Self {
        Self {
            repos: vec![
                FdroidRepo {
                    id: "fdroid".to_owned(),
                    name: "F-Droid".to_owned(),
                    base_url: OFFICIAL_FDROID_URL.to_owned(),
                    cert_sha256: OFFICIAL_FDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
                FdroidRepo {
                    id: "izzyondroid".to_owned(),
                    name: "IzzyOnDroid".to_owned(),
                    base_url: IZZYONDROID_URL.to_owned(),
                    cert_sha256: IZZYONDROID_CERT_SHA256.to_owned(),
                    enabled: true,
                },
            ],
        }
    }
}

impl FdroidRepoConfig {
    /// Canonical config path under `$XDG_CONFIG_HOME/neodesk/fdroid-repos.toml`.
    #[must_use]
    pub fn config_path(dirs: &XdgDirs) -> PathBuf {
        dirs.config_home.join("neodesk/fdroid-repos.toml")
    }

    /// Cache directory for verified repository indices (`$XDG_CACHE_HOME/neodesk/fdroid`).
    #[must_use]
    pub fn cache_dir(dirs: &XdgDirs) -> PathBuf {
        dirs.cache_home.join("neodesk/fdroid")
    }

    /// Load repository config, falling back to official F-Droid + `IzzyOnDroid` if absent,
    /// and strictly validating every repo's ID, HTTPS URL, and pinned SHA-256 fingerprint.
    ///
    /// # Errors
    /// Returns an error if an existing config file cannot be read, parsed, or fails validation.
    pub fn load(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut cfg: Self = toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        let mut seen = BTreeSet::new();
        for repo in &mut cfg.repos {
            repo.id = repo.id.trim().to_ascii_lowercase();
            repo.base_url = repo.base_url.trim().trim_end_matches('/').to_owned();
            if !is_valid_repo_id(&repo.id) {
                return Err(format!("invalid repository id {:?} in {}", repo.id, path.display()));
            }
            if !seen.insert(repo.id.clone()) {
                return Err(format!("duplicate repository id {:?} in {}", repo.id, path.display()));
            }
            if !is_safe_https_url(&repo.base_url) {
                return Err(format!("unsafe or non-HTTPS base_url {:?} for repo {:?}", repo.base_url, repo.id));
            }
            repo.cert_sha256 = normalize_sha256(&repo.cert_sha256)?;
        }
        Ok(cfg)
    }

    /// Atomically persist repository configuration with owner-only `0600` permissions.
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
    /// Base URL that produced `last_index_sha256` (invalidates cache on `repo add --force`).
    #[serde(default)]
    pub base_url: String,
    /// Pinned cert SHA-256 that verified `last_index_sha256` (invalidates cache on cert rotation).
    #[serde(default)]
    pub cert_sha256: String,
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
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let tmp = path.with_extension(format!("tmp.{pid}.{nanos}"));
    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(content.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("sync {}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {}: {err}", path.display()));
    }
    Ok(())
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

/// Strictly validate an HTTPS repository URL (no whitespace, control chars, userinfo `@`,
/// query `?`, fragment `#`, or curl glob characters).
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
    !url.bytes().any(|b| {
        b <= 0x20
            || b >= 0x7f
            || matches!(b, b'@' | b'?' | b'#' | b'{' | b'}' | b'[' | b']' | b'\\' | b'\'' | b'"' | b'<' | b'>')
    })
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

/// Strip ASCII control characters and ANSI CSI/OSC escape sequences from untrusted repo metadata.
#[must_use]
pub fn sanitize_terminal_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some(&'[') => {
                    let _ = chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(&']') => {
                    let _ = chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                _ => {}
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

/// Format raw bytes as lowercase hex string.
#[must_use]
pub fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Parse an OpenSSL ISO-8601 UTC date (`"YYYY-MM-DD HH:MM:SSZ"` or `"YYYY-MM-DDTHH:MM:SSZ"`)
/// into Unix epoch seconds without spawning `/usr/bin/date` or depending on host locale.
///
/// # Errors
/// Returns an error if the timestamp does not match ISO-8601 UTC format or has invalid fields.
pub fn parse_iso8601_utc_epoch(raw: &str) -> Result<u64, String> {
    let s =
        raw.trim().strip_suffix('Z').ok_or_else(|| format!("expected UTC ISO-8601 timestamp ending in Z: {raw:?}"))?;
    let (date_part, time_part) = s
        .split_once(' ')
        .or_else(|| s.split_once('T'))
        .ok_or_else(|| format!("invalid ISO-8601 timestamp: {raw:?}"))?;
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad year in {raw:?}"))?;
    let month: u32 = d_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad month in {raw:?}"))?;
    let day: u32 = d_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad day in {raw:?}"))?;
    if d_it.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) || !(1970..=9999).contains(&year)
    {
        return Err(format!("out-of-range ISO-8601 date: {raw:?}"));
    }
    let mut t_it = time_part.split(':');
    let hour: u64 = t_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad hour in {raw:?}"))?;
    let min: u64 = t_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad minute in {raw:?}"))?;
    let sec: u64 = t_it.next().and_then(|v| v.parse().ok()).ok_or_else(|| format!("bad second in {raw:?}"))?;
    if t_it.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return Err(format!("out-of-range ISO-8601 time: {raw:?}"));
    }
    // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let days_u64 = u64::try_from(days).map_err(|_| format!("pre-epoch ISO-8601 date: {raw:?}"))?;
    Ok(days_u64 * 86_400 + hour * 3600 + min * 60 + sec)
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

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 & SHA-512 streaming hashers
// ---------------------------------------------------------------------------

/// Streaming FIPS 180-4 SHA-256 hasher (zero external dependencies).
pub struct Sha256Hasher {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    /// Create a fresh SHA-256 state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut sched = [0_u32; 64];
        for (i, word) in sched.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = sched[i - 15].rotate_right(7) ^ sched[i - 15].rotate_right(18) ^ (sched[i - 15] >> 3);
            let s1 = sched[i - 2].rotate_right(17) ^ sched[i - 2].rotate_right(19) ^ (sched[i - 2] >> 10);
            sched[i] = sched[i - 16].wrapping_add(s0).wrapping_add(sched[i - 7]).wrapping_add(s1);
        }
        let [mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7] = *state;
        for (round_k, &word) in Self::K.iter().zip(&sched) {
            let s1 = r4.rotate_right(6) ^ r4.rotate_right(11) ^ r4.rotate_right(25);
            let ch = (r4 & r5) ^ ((!r4) & r6);
            let t1 = r7.wrapping_add(s1).wrapping_add(ch).wrapping_add(*round_k).wrapping_add(word);
            let s0 = r0.rotate_right(2) ^ r0.rotate_right(13) ^ r0.rotate_right(22);
            let maj = (r0 & r1) ^ (r0 & r2) ^ (r1 & r2);
            let t2 = s0.wrapping_add(maj);
            r7 = r6;
            r6 = r5;
            r5 = r4;
            r4 = r3.wrapping_add(t1);
            r3 = r2;
            r2 = r1;
            r1 = r0;
            r0 = t1.wrapping_add(t2);
        }
        let vals = [r0, r1, r2, r3, r4, r5, r6, r7];
        for (dst, v) in state.iter_mut().zip(vals) {
            *dst = dst.wrapping_add(v);
        }
    }

    /// Feed bytes into the SHA-256 hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Finalize and return the 32-byte SHA-256 digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..].fill(0);
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf = [0; 64];
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);
        let mut out = [0_u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// One-shot pure-Rust SHA-256 digest.
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256Hasher::new();
    h.update(data);
    h.finalize()
}

/// Streaming FIPS 180-4 SHA-512 hasher (used for APK Signature Scheme v2/v3 SHA-512 Merkle digests).
pub struct Sha512Hasher {
    state: [u64; 8],
    buf: [u8; 128],
    buf_len: usize,
    total_len: u128,
}

impl Default for Sha512Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha512Hasher {
    const K: [u64; 80] = [
        0x428a_2f98_d728_ae22,
        0x7137_4491_23ef_65cd,
        0xb5c0_fbcf_ec4d_3b2f,
        0xe9b5_dba5_8189_dbbc,
        0x3956_c25b_f348_b538,
        0x59f1_11f1_b605_d019,
        0x923f_82a4_af19_4f9b,
        0xab1c_5ed5_da6d_8118,
        0xd807_aa98_a303_0242,
        0x1283_5b01_4570_6fbe,
        0x2431_85be_4ee4_b28c,
        0x550c_7dc3_d5ff_b4e2,
        0x72be_5d74_f27b_896f,
        0x80de_b1fe_3b16_96b1,
        0x9bdc_06a7_25c7_1235,
        0xc19b_f174_cf69_2694,
        0xe49b_69c1_9ef1_4ad2,
        0xefbe_4786_384f_25e3,
        0x0fc1_9dc6_8b8c_d5b5,
        0x240c_a1cc_77ac_9c65,
        0x2de9_2c6f_592b_0275,
        0x4a74_84aa_6ea6_e483,
        0x5cb0_a9dc_bd41_fbd4,
        0x76f9_88da_8311_53b5,
        0x983e_5152_ee66_dfab,
        0xa831_c66d_2db4_3210,
        0xb003_27c8_98fb_213f,
        0xbf59_7fc7_beef_0ee4,
        0xc6e0_0bf3_3da8_8fc2,
        0xd5a7_9147_930a_a725,
        0x06ca_6351_e003_826f,
        0x1429_2967_0a0e_6e70,
        0x27b7_0a85_46d2_2ffc,
        0x2e1b_2138_5c26_c926,
        0x4d2c_6dfc_5ac4_2aed,
        0x5338_0d13_9d95_b3df,
        0x650a_7354_8baf_63de,
        0x766a_0abb_3c77_b2a8,
        0x81c2_c92e_47ed_aee6,
        0x9272_2c85_1482_353b,
        0xa2bf_e8a1_4cf1_0364,
        0xa81a_664b_bc42_3001,
        0xc24b_8b70_d0f8_9791,
        0xc76c_51a3_0654_be30,
        0xd192_e819_d6ef_5218,
        0xd699_0624_5565_a910,
        0xf40e_3585_5771_202a,
        0x106a_a070_32bb_d1b8,
        0x19a4_c116_b8d2_d0c8,
        0x1e37_6c08_5141_ab53,
        0x2748_774c_df8e_eb99,
        0x34b0_bcb5_e19b_48a8,
        0x391c_0cb3_c5c9_5a63,
        0x4ed8_aa4a_e341_8acb,
        0x5b9c_ca4f_7763_e373,
        0x682e_6ff3_d6b2_b8a3,
        0x748f_82ee_5def_b2fc,
        0x78a5_636f_4317_2f60,
        0x84c8_7814_a1f0_ab72,
        0x8cc7_0208_1a64_39ec,
        0x90be_fffa_2363_1e28,
        0xa450_6ceb_de82_bde9,
        0xbef9_a3f7_b2c6_7915,
        0xc671_78f2_e372_532b,
        0xca27_3ece_ea26_619c,
        0xd186_b8c7_21c0_c207,
        0xeada_7dd6_cde0_eb1e,
        0xf57d_4f7f_ee6e_d178,
        0x06f0_67aa_7217_6fba,
        0x0a63_7dc5_a2c8_98a6,
        0x113f_9804_bef9_0dae,
        0x1b71_0b35_131c_471b,
        0x28db_77f5_2304_7d84,
        0x32ca_ab7b_40c7_2493,
        0x3c9e_be0a_15c9_bebc,
        0x431d_67c4_9c10_0d4c,
        0x4cc5_d4be_cb3e_42b6,
        0x597f_299c_fc65_7e2a,
        0x5fcb_6fab_3ad6_faec,
        0x6c44_198c_4a47_5817,
    ];

    /// Create a fresh SHA-512 state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667_f3bc_c908,
                0xbb67_ae85_84ca_a73b,
                0x3c6e_f372_fe94_f82b,
                0xa54f_f53a_5f1d_36f1,
                0x510e_527f_ade6_82d1,
                0x9b05_688c_2b3e_6c1f,
                0x1f83_d9ab_fb41_bd6b,
                0x5be0_cd19_137e_2179,
            ],
            buf: [0; 128],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u64; 8], block: &[u8; 128]) {
        let mut sched = [0_u64; 80];
        for (i, word) in sched.iter_mut().take(16).enumerate() {
            *word = u64::from_be_bytes([
                block[i * 8],
                block[i * 8 + 1],
                block[i * 8 + 2],
                block[i * 8 + 3],
                block[i * 8 + 4],
                block[i * 8 + 5],
                block[i * 8 + 6],
                block[i * 8 + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = sched[i - 15].rotate_right(1) ^ sched[i - 15].rotate_right(8) ^ (sched[i - 15] >> 7);
            let s1 = sched[i - 2].rotate_right(19) ^ sched[i - 2].rotate_right(61) ^ (sched[i - 2] >> 6);
            sched[i] = sched[i - 16].wrapping_add(s0).wrapping_add(sched[i - 7]).wrapping_add(s1);
        }
        let [mut r0, mut r1, mut r2, mut r3, mut r4, mut r5, mut r6, mut r7] = *state;
        for (round_k, &word) in Self::K.iter().zip(&sched) {
            let s1 = r4.rotate_right(14) ^ r4.rotate_right(18) ^ r4.rotate_right(41);
            let ch = (r4 & r5) ^ ((!r4) & r6);
            let t1 = r7.wrapping_add(s1).wrapping_add(ch).wrapping_add(*round_k).wrapping_add(word);
            let s0 = r0.rotate_right(28) ^ r0.rotate_right(34) ^ r0.rotate_right(39);
            let maj = (r0 & r1) ^ (r0 & r2) ^ (r1 & r2);
            let t2 = s0.wrapping_add(maj);
            r7 = r6;
            r6 = r5;
            r5 = r4;
            r4 = r3.wrapping_add(t1);
            r3 = r2;
            r2 = r1;
            r1 = r0;
            r0 = t1.wrapping_add(t2);
        }
        let vals = [r0, r1, r2, r3, r4, r5, r6, r7];
        for (dst, v) in state.iter_mut().zip(vals) {
            *dst = dst.wrapping_add(v);
        }
    }

    /// Feed bytes into the SHA-512 hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u128);
        if self.buf_len > 0 {
            let take = (128 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 128 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 128 {
            let mut block = [0_u8; 128];
            block.copy_from_slice(&data[..128]);
            Self::compress(&mut self.state, &block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Finalize and return the 64-byte SHA-512 digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 64] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 112 {
            self.buf[self.buf_len..].fill(0);
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf = [0; 128];
            self.buf_len = 0;
        }
        self.buf[self.buf_len..112].fill(0);
        self.buf[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);
        let mut out = [0_u8; 64];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// One-shot pure-Rust SHA-512 digest.
#[must_use]
pub fn sha512_bytes(data: &[u8]) -> [u8; 64] {
    let mut h = Sha512Hasher::new();
    h.update(data);
    h.finalize()
}

// ---------------------------------------------------------------------------
// Pure-Rust ASN.1 DER CMS SignedData strict algorithm allowlist (`P1-D`)
// ---------------------------------------------------------------------------

fn read_der_tlv<'a>(buf: &'a [u8], pos: &mut usize) -> Result<(u8, &'a [u8]), String> {
    let &tag = buf.get(*pos).ok_or_else(|| "truncated DER tag".to_owned())?;
    *pos += 1;
    let &len_byte = buf.get(*pos).ok_or_else(|| "truncated DER length".to_owned())?;
    *pos += 1;
    let len = if len_byte & 0x80 == 0 {
        usize::from(len_byte)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 {
            return Err("unsupported indefinite or oversized DER length".to_owned());
        }
        let mut v = 0_usize;
        for _ in 0..count {
            let &b = buf.get(*pos).ok_or_else(|| "truncated DER long length".to_owned())?;
            *pos += 1;
            v = (v << 8) | usize::from(b);
        }
        v
    };
    let end = (*pos).checked_add(len).ok_or_else(|| "DER length overflow".to_owned())?;
    let val = buf.get(*pos..end).ok_or_else(|| "truncated DER value".to_owned())?;
    *pos = end;
    Ok((tag, val))
}

fn read_algorithm_identifier_oid(seq_val: &[u8]) -> Result<&[u8], String> {
    let mut p = 0;
    let (tag, oid) = read_der_tlv(seq_val, &mut p)?;
    if tag != 0x06 || oid.is_empty() {
        return Err("AlgorithmIdentifier missing OID".to_owned());
    }
    Ok(oid)
}

fn is_approved_cms_digest_oid(oid: &[u8]) -> bool {
    const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
    const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
    const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
    matches!(oid, OID_SHA256 | OID_SHA384 | OID_SHA512)
}

fn is_approved_cms_sig_oid(oid: &[u8]) -> bool {
    const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
    const OID_RSASSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
    const OID_RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
    const OID_RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
    const OID_RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
    const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
    const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
    const OID_DSA_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x02];
    const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
    const OID_ED448: &[u8] = &[0x2b, 0x65, 0x71];
    matches!(
        oid,
        OID_RSA
            | OID_RSASSA_PSS
            | OID_RSA_SHA256
            | OID_RSA_SHA384
            | OID_RSA_SHA512
            | OID_ECDSA_SHA256
            | OID_ECDSA_SHA384
            | OID_ECDSA_SHA512
            | OID_DSA_SHA256
            | OID_ED25519
            | OID_ED448
    )
}

/// Strictly validate a DER-encoded PKCS#7 / CMS `ContentInfo(SignedData)` against an allowlist
/// of approved digest OIDs (`SHA-256`, `SHA-384`, `SHA-512`) and signature algorithm OIDs across
/// EVERY entry in `SignedData.digestAlgorithms` and EVERY `SignerInfo`.
///
/// Operates directly on binary ASN.1 DER without scraping human-readable `openssl` text output.
///
/// # Errors
/// Returns an error if the DER structure is malformed, contains trailing data, has empty
/// `digestAlgorithms`/`signerInfos`, or uses any unapproved digest or signature algorithm.
pub fn verify_cms_der_algorithms(der: &[u8]) -> Result<(), String> {
    const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];

    let mut top_pos = 0;
    let (outer_tag, outer_body) = read_der_tlv(der, &mut top_pos)?;
    if outer_tag != 0x30 || top_pos != der.len() {
        return Err("CMS ContentInfo is not a clean DER SEQUENCE".to_owned());
    }

    let mut content_pos = 0;
    let (oid_tag, content_type_oid) = read_der_tlv(outer_body, &mut content_pos)?;
    if oid_tag != 0x06 || content_type_oid != OID_SIGNED_DATA {
        return Err("CMS ContentInfo is not SignedData".to_owned());
    }
    let (explicit_tag, explicit_body) = read_der_tlv(outer_body, &mut content_pos)?;
    if explicit_tag != 0xa0 || content_pos != outer_body.len() {
        return Err("CMS SignedData missing [0] explicit content".to_owned());
    }

    let mut wrap_pos = 0;
    let (signed_data_tag, signed_data_body) = read_der_tlv(explicit_body, &mut wrap_pos)?;
    if signed_data_tag != 0x30 || wrap_pos != explicit_body.len() {
        return Err("CMS SignedData is not a DER SEQUENCE".to_owned());
    }

    let mut body_pos = 0;
    let (ver_tag, _) = read_der_tlv(signed_data_body, &mut body_pos)?;
    if ver_tag != 0x02 {
        return Err("CMS SignedData missing version INTEGER".to_owned());
    }

    // digestAlgorithms SET OF AlgorithmIdentifier — EVERY entry must be SHA-256/384/512.
    let (digest_set_tag, digest_set_body) = read_der_tlv(signed_data_body, &mut body_pos)?;
    if digest_set_tag != 0x31 {
        return Err("CMS SignedData missing digestAlgorithms SET".to_owned());
    }
    let mut da_pos = 0;
    let mut da_count = 0_usize;
    while da_pos < digest_set_body.len() {
        let (alg_tag, alg_val) = read_der_tlv(digest_set_body, &mut da_pos)?;
        if alg_tag != 0x30 {
            return Err("CMS digestAlgorithms element is not SEQUENCE".to_owned());
        }
        let oid = read_algorithm_identifier_oid(alg_val)?;
        if !is_approved_cms_digest_oid(oid) {
            return Err(format!("rejected unapproved CMS digest algorithm OID {}", bytes_to_hex(oid)));
        }
        da_count += 1;
    }
    if da_count == 0 {
        return Err("CMS SignedData has empty digestAlgorithms".to_owned());
    }

    // encapContentInfo SEQUENCE
    let (eci_tag, _) = read_der_tlv(signed_data_body, &mut body_pos)?;
    if eci_tag != 0x30 {
        return Err("CMS SignedData missing encapContentInfo".to_owned());
    }

    // Skip optional [0] certificates and optional [1] crls.
    while body_pos < signed_data_body.len() {
        let next_tag = signed_data_body[body_pos];
        if next_tag == 0xa0 || next_tag == 0xa1 {
            let _ = read_der_tlv(signed_data_body, &mut body_pos)?;
        } else {
            break;
        }
    }

    // signerInfos SET OF SignerInfo — EVERY SignerInfo must use approved digest + signature OIDs.
    let (signers_tag, signers_body) = read_der_tlv(signed_data_body, &mut body_pos)?;
    if signers_tag != 0x31 || body_pos != signed_data_body.len() {
        return Err("CMS SignedData missing signerInfos SET".to_owned());
    }
    let mut infos_offset = 0;
    let mut info_count = 0_usize;
    while infos_offset < signers_body.len() {
        let (entry_tag, entry_body) = read_der_tlv(signers_body, &mut infos_offset)?;
        if entry_tag != 0x30 {
            return Err("CMS SignerInfo is not SEQUENCE".to_owned());
        }
        let mut p = 0;
        let (sver_tag, _) = read_der_tlv(entry_body, &mut p)?;
        if sver_tag != 0x02 {
            return Err("CMS SignerInfo missing version".to_owned());
        }
        // sid (IssuerAndSerialNumber SEQUENCE or [0] subjectKeyIdentifier)
        let _ = read_der_tlv(entry_body, &mut p)?;
        // digestAlgorithm AlgorithmIdentifier
        let (hash_alg_tag, hash_alg_body) = read_der_tlv(entry_body, &mut p)?;
        if hash_alg_tag != 0x30 {
            return Err("CMS SignerInfo missing digestAlgorithm".to_owned());
        }
        let dig_oid = read_algorithm_identifier_oid(hash_alg_body)?;
        if !is_approved_cms_digest_oid(dig_oid) {
            return Err(format!("rejected unapproved CMS SignerInfo digest OID {}", bytes_to_hex(dig_oid)));
        }
        // optional [0] signedAttrs
        if p < entry_body.len() && entry_body[p] == 0xa0 {
            let _ = read_der_tlv(entry_body, &mut p)?;
        }
        // signatureAlgorithm AlgorithmIdentifier
        let (sig_alg_tag, sig_alg_body) = read_der_tlv(entry_body, &mut p)?;
        if sig_alg_tag != 0x30 {
            return Err("CMS SignerInfo missing signatureAlgorithm".to_owned());
        }
        let sig_oid = read_algorithm_identifier_oid(sig_alg_body)?;
        if !is_approved_cms_sig_oid(sig_oid) {
            return Err(format!("rejected unapproved CMS SignerInfo signature OID {}", bytes_to_hex(sig_oid)));
        }
        info_count += 1;
    }
    if info_count == 0 {
        return Err("CMS SignedData has empty signerInfos".to_owned());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Strict Pure-Rust ZIP Security Auditor (`P1-E`)
// ---------------------------------------------------------------------------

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
    /// Byte offset of the member's raw data payload (validated against LFH).
    pub data_offset: u64,
    /// True if this entry is a directory (`name` ends with `/`).
    pub is_dir: bool,
}

/// Complete validated ZIP archive metadata returned by [`inspect_zip_security`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedZipArchive {
    /// Byte offset of the Central Directory.
    pub cd_offset: u64,
    /// Byte length of the Central Directory.
    pub cd_size: u64,
    /// Byte offset of the End-of-Central-Directory record.
    pub eocd_offset: u64,
    /// Exact EOCD bytes (`>= 22` bytes, including comment).
    pub eocd_bytes: Vec<u8>,
    /// All validated central-directory entries (cross-checked against their Local File Headers).
    pub entries: Vec<ValidatedZipEntry>,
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
/// - File size `<= max_file_bytes` and strict `PK\x03\x04` magic at byte 0 (rejects Janus/polyglot).
/// - Strict EOCD comment-length validation (`eocd_rel + 22 + comment_len == tail.len()`), single-disk
///   check, and rejection of ZIP64 sentinels (`0xFFFF` / `0xFFFF_FFFF`).
/// - Exact Central Directory consumption (`pos == cd.len()`) and entry-count equality.
/// - Zero duplicates, zero case-insensitive collisions under `META-INF/`, zero symlinks/FIFOs/devices,
///   zero path traversal (`.`, `..`, empty `//`, leading `/`, `\`, control chars).
/// - Full Local File Header (LFH) cross-validation for every entry (magic, compression method, exact
///   filename equality, `compressed_size == uncompressed_size` for Stored, `data_off + comp_size <= cd_offset`).
/// - Cumulative uncompressed size `<= max_total_uncompressed` (zip-bomb defense).
///
/// # Errors
/// Returns an error describing the first security violation found.
#[allow(clippy::too_many_lines)]
pub fn inspect_zip_security(
    path: &Path,
    max_file_bytes: u64,
    max_entries: usize,
    max_total_uncompressed: u64,
) -> Result<ValidatedZipArchive, String> {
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

    // Strict EOCD match: `eocd_rel + 22 + comment_len == tail.len()` prevents fake `PK\x05\x06` in comments.
    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&i| {
            tail.get(i..i + 4) == Some(&ZIP_EOCD_SIG)
                && read_u16_le(&tail, i + 20).is_some_and(|clen| i + 22 + usize::from(clen) == tail.len())
        })
        .ok_or_else(|| "missing valid ZIP end-of-central-directory record".to_owned())?;

    let disk_no = read_u16_le(&tail, eocd_rel + 4).unwrap_or(u16::MAX);
    let cd_disk = read_u16_le(&tail, eocd_rel + 6).unwrap_or(u16::MAX);
    let disk_entries = read_u16_le(&tail, eocd_rel + 8).unwrap_or(u16::MAX);
    let total_entries_u16 = read_u16_le(&tail, eocd_rel + 10).unwrap_or(u16::MAX);
    let cd_size_u32 = read_u32_le(&tail, eocd_rel + 12).unwrap_or(u32::MAX);
    let cd_offset_u32 = read_u32_le(&tail, eocd_rel + 16).unwrap_or(u32::MAX);

    if disk_no != 0 || cd_disk != 0 || disk_entries != total_entries_u16 {
        return Err("multi-disk ZIP archives are not supported".to_owned());
    }
    if total_entries_u16 == u16::MAX || cd_size_u32 == u32::MAX || cd_offset_u32 == u32::MAX {
        return Err("ZIP64 archives are not supported".to_owned());
    }

    let expected_entries = usize::from(total_entries_u16);
    let cd_size = u64::from(cd_size_u32);
    let cd_offset = u64::from(cd_offset_u32);
    let eocd_offset = tail_start + u64::try_from(eocd_rel).unwrap_or(0);
    if cd_offset.saturating_add(cd_size) != eocd_offset || cd_size > 32 * 1024 * 1024 {
        return Err("invalid ZIP central directory bounds".to_owned());
    }

    file.seek(SeekFrom::Start(cd_offset)).map_err(|e| format!("seek CD: {e}"))?;
    let mut cd = vec![0_u8; usize::try_from(cd_size).unwrap_or(0)];
    file.read_exact(&mut cd).map_err(|e| format!("read CD: {e}"))?;

    let mut entries = Vec::with_capacity(expected_entries.min(max_entries));
    let mut seen_names = BTreeSet::new();
    let mut seen_meta_lower = BTreeSet::new();
    let mut total_uncompressed = 0_u64;
    let mut pos = 0_usize;
    let mut lfh_hdr = [0_u8; 30];
    let mut lfh_name_buf = Vec::new();

    while pos < cd.len() {
        if pos + 46 > cd.len() || cd.get(pos..pos + 4) != Some(&ZIP_CD_SIG) {
            return Err("corrupt ZIP central directory header".to_owned());
        }
        if entries.len() >= max_entries {
            return Err(format!("ZIP exceeds maximum entry limit ({max_entries})"));
        }
        let method = read_u16_le(&cd, pos + 10).unwrap_or(0);
        let comp_u32 = read_u32_le(&cd, pos + 20).unwrap_or(u32::MAX);
        let uncomp_u32 = read_u32_le(&cd, pos + 24).unwrap_or(u32::MAX);
        let name_len = usize::from(read_u16_le(&cd, pos + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(&cd, pos + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(&cd, pos + 32).unwrap_or(0));
        let ext_attrs = read_u32_le(&cd, pos + 38).unwrap_or(0);
        let local_off_u32 = read_u32_le(&cd, pos + 42).unwrap_or(u32::MAX);

        if comp_u32 == u32::MAX || uncomp_u32 == u32::MAX || local_off_u32 == u32::MAX {
            return Err("ZIP64 entry sizes/offsets are not supported".to_owned());
        }
        let comp_size = u64::from(comp_u32);
        let uncomp_size = u64::from(uncomp_u32);
        let local_off = u64::from(local_off_u32);

        if method == 0 && comp_size != uncomp_size {
            return Err("ZIP stored entry has mismatched compressed/uncompressed sizes".to_owned());
        }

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
        let is_dir = name.ends_with('/');
        let path_check = if is_dir { name.strip_suffix('/').unwrap_or(&name) } else { name.as_str() };
        if name.is_empty()
            || path_check.is_empty()
            || name.starts_with('/')
            || name.contains('\\')
            || name.bytes().any(|b| b < 0x20 || b == 0x7f)
            || path_check.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Err(format!("ZIP contains unsafe entry path {name:?}"));
        }
        if !seen_names.insert(name.clone()) {
            return Err(format!("ZIP contains duplicate entry {name:?}"));
        }
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("meta-inf/") && !seen_meta_lower.insert(lower) {
            return Err(format!("ZIP contains case-colliding META-INF entry {name:?}"));
        }

        // Cross-validate Local File Header (LFH) against Central Directory entry.
        if local_off.saturating_add(30) > cd_offset {
            return Err(format!("ZIP entry {name:?} has out-of-bounds local header offset"));
        }
        file.seek(SeekFrom::Start(local_off)).map_err(|e| format!("seek LFH for {name:?}: {e}"))?;
        file.read_exact(&mut lfh_hdr).map_err(|e| format!("read LFH for {name:?}: {e}"))?;
        if lfh_hdr[0..4] != ZIP_LFH_SIG {
            return Err(format!("corrupt LFH magic for ZIP entry {name:?}"));
        }
        let lfh_method = u16::from_le_bytes([lfh_hdr[8], lfh_hdr[9]]);
        let lfh_name_len = usize::from(u16::from_le_bytes([lfh_hdr[26], lfh_hdr[27]]));
        let lfh_extra_len = u64::from(u16::from_le_bytes([lfh_hdr[28], lfh_hdr[29]]));
        if lfh_method != method || lfh_name_len != name_len {
            return Err(format!("ZIP LFH/CD header mismatch for entry {name:?}"));
        }
        lfh_name_buf.resize(lfh_name_len, 0);
        file.read_exact(&mut lfh_name_buf).map_err(|e| format!("read LFH name for {name:?}: {e}"))?;
        if lfh_name_buf.as_slice() != name_bytes {
            return Err(format!("ZIP LFH/CD filename mismatch for entry {name:?}"));
        }
        let data_offset =
            local_off.saturating_add(30).saturating_add(lfh_name_len as u64).saturating_add(lfh_extra_len);
        if data_offset.saturating_add(comp_size) > cd_offset {
            return Err(format!("ZIP entry {name:?} payload extends past central directory"));
        }

        total_uncompressed = total_uncompressed.saturating_add(uncomp_size);
        if total_uncompressed > max_total_uncompressed {
            return Err(format!("ZIP uncompressed size exceeds safety cap ({max_total_uncompressed} bytes)"));
        }

        entries.push(ValidatedZipEntry {
            name,
            compression_method: method,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_off,
            data_offset,
            is_dir,
        });
        let next_pos = name_start
            .checked_add(name_len)
            .and_then(|v| v.checked_add(extra_len))
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP central directory offset overflow".to_owned())?;
        if next_pos > cd.len() {
            return Err("truncated ZIP central directory record".to_owned());
        }
        pos = next_pos;
    }

    if entries.len() != expected_entries {
        return Err(format!("ZIP entry count mismatch (central dir {}, EOCD {expected_entries})", entries.len()));
    }
    Ok(ValidatedZipArchive { cd_offset, cd_size, eocd_offset, eocd_bytes: tail[eocd_rel..].to_vec(), entries })
}

// ---------------------------------------------------------------------------
// APK Signature Scheme v2/v3/v3.1 Block Parser & 1 MiB Chunked Merkle Digest
// ---------------------------------------------------------------------------

/// Parsed cryptographic signer block from APK Signature Scheme v2/v3/v3.1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkSchemeSigner {
    /// Raw `signed_data` bytes covered by `signatures`.
    pub signed_data_bytes: Vec<u8>,
    /// Content digests `(sig_algorithm_id, digest_bytes)` declared inside `signed_data`.
    pub digests: Vec<(u32, Vec<u8>)>,
    /// X.509 DER certificates (`certificates[0]` is the leaf signer certificate).
    pub certificates: Vec<Vec<u8>>,
    /// Cryptographic signatures `(sig_algorithm_id, sig_bytes)` over `signed_data_bytes`.
    pub signatures: Vec<(u32, Vec<u8>)>,
    /// `SubjectPublicKeyInfo` (SPKI) DER public key of the signer.
    pub public_key_der: Vec<u8>,
}

/// Parsed APK Signing Block located immediately before the ZIP Central Directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkSigningBlock {
    /// Starting byte offset of the APK Signing Block (end of ZIP entries Section 1).
    pub block_start: u64,
    /// Scheme ID chosen (`APK_SIG_V31_BLOCK_ID`, `APK_SIG_V3_BLOCK_ID`, or `APK_SIG_V2_BLOCK_ID`).
    pub scheme_id: u32,
    /// All signers in the selected scheme block.
    pub signers: Vec<ApkSchemeSigner>,
}

fn read_len_prefixed_slice<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_u32_le(buf, *pos)?).ok()?;
    *pos += 4;
    let slice = buf.get(*pos..(*pos).checked_add(len)?)?;
    *pos += len;
    Some(slice)
}

fn parse_apk_alg_bytes_seq(seq: &[u8], label: &str) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut pos = 0_usize;
    while pos < seq.len() {
        let item = read_len_prefixed_slice(seq, &mut pos).ok_or_else(|| format!("malformed APK {label} item"))?;
        let mut ip = 0_usize;
        let alg_id = read_u32_le(item, ip).ok_or_else(|| format!("malformed APK {label} alg_id"))?;
        ip += 4;
        let bytes = read_len_prefixed_slice(item, &mut ip).ok_or_else(|| format!("malformed APK {label} bytes"))?;
        out.push((alg_id, bytes.to_vec()));
    }
    Ok(out)
}

fn parse_apk_scheme_signers(block_val: &[u8], is_v3: bool) -> Result<Vec<ApkSchemeSigner>, String> {
    let mut p = 0_usize;
    let signers_seq =
        read_len_prefixed_slice(block_val, &mut p).ok_or_else(|| "malformed APK signer list".to_owned())?;
    let mut out = Vec::new();
    let mut sp = 0_usize;
    while sp < signers_seq.len() {
        let signer = read_len_prefixed_slice(signers_seq, &mut sp).ok_or_else(|| "malformed APK signer".to_owned())?;
        let mut sdp = 0_usize;
        let signed_data =
            read_len_prefixed_slice(signer, &mut sdp).ok_or_else(|| "malformed APK signed_data".to_owned())?;
        let outer_sdk_range = if is_v3 {
            let min_sdk = read_u32_le(signer, sdp).ok_or_else(|| "malformed APK v3 minSDK".to_owned())?;
            sdp += 4;
            let max_sdk = read_u32_le(signer, sdp).ok_or_else(|| "malformed APK v3 maxSDK".to_owned())?;
            sdp += 4;
            if min_sdk > max_sdk {
                return Err(format!("invalid APK v3 SDK range {min_sdk}..{max_sdk}"));
            }
            Some((min_sdk, max_sdk))
        } else {
            None
        };
        let signatures_seq =
            read_len_prefixed_slice(signer, &mut sdp).ok_or_else(|| "malformed APK signatures".to_owned())?;
        let public_key =
            read_len_prefixed_slice(signer, &mut sdp).ok_or_else(|| "malformed APK public_key".to_owned())?;
        if sdp != signer.len() {
            return Err("trailing bytes in APK signer record".to_owned());
        }
        if public_key.is_empty() {
            return Err("APK signer has empty public_key".to_owned());
        }

        // Parse signed_data:
        // v2:      [digests][certificates][additional_attributes]
        // v3/v3.1: [digests][certificates][minSDK:u32][maxSDK:u32][additional_attributes]
        let mut dp = 0_usize;
        let digests_seq =
            read_len_prefixed_slice(signed_data, &mut dp).ok_or_else(|| "malformed APK digests".to_owned())?;
        let certs_seq =
            read_len_prefixed_slice(signed_data, &mut dp).ok_or_else(|| "malformed APK certs".to_owned())?;
        if let Some((outer_min, outer_max)) = outer_sdk_range {
            let inner_min =
                read_u32_le(signed_data, dp).ok_or_else(|| "malformed APK v3 signed_data minSDK".to_owned())?;
            dp += 4;
            let inner_max =
                read_u32_le(signed_data, dp).ok_or_else(|| "malformed APK v3 signed_data maxSDK".to_owned())?;
            dp += 4;
            if inner_min != outer_min || inner_max != outer_max {
                return Err("APK v3 signer minSDK/maxSDK mismatch between outer signer and signed_data".to_owned());
            }
        }
        let _additional_attrs = read_len_prefixed_slice(signed_data, &mut dp)
            .ok_or_else(|| "malformed APK additional_attributes".to_owned())?;

        let digests = parse_apk_alg_bytes_seq(digests_seq, "digest")?;
        let mut certificates = Vec::new();
        let mut cpos = 0_usize;
        while cpos < certs_seq.len() {
            let cert_der =
                read_len_prefixed_slice(certs_seq, &mut cpos).ok_or_else(|| "malformed APK cert DER".to_owned())?;
            if !cert_der.is_empty() {
                certificates.push(cert_der.to_vec());
            }
        }
        if certificates.is_empty() {
            return Err("APK signer has no X.509 certificates".to_owned());
        }

        let signatures = parse_apk_alg_bytes_seq(signatures_seq, "signature")?;
        if signatures.is_empty() {
            return Err("APK signer has no signatures".to_owned());
        }

        out.push(ApkSchemeSigner {
            signed_data_bytes: signed_data.to_vec(),
            digests,
            certificates,
            signatures,
            public_key_der: public_key.to_vec(),
        });
    }
    if out.is_empty() {
        return Err("APK signature block contains zero signers".to_owned());
    }
    Ok(out)
}

/// Parse the APK Signing Block (v2/v3/v3.1) located immediately before `zip.cd_offset`.
///
/// Returns `Ok(None)` if the APK does not have an APK Signing Block (e.g. v1-only JAR).
///
/// # Errors
/// Returns an error if an APK Signing Block magic is present but the block is malformed.
pub fn parse_apk_signing_block(apk_path: &Path, zip: &ValidatedZipArchive) -> Result<Option<ApkSigningBlock>, String> {
    if zip.cd_offset < 32 {
        return Ok(None);
    }
    let mut file = File::open(apk_path).map_err(|e| format!("open {}: {e}", apk_path.display()))?;
    file.seek(SeekFrom::Start(zip.cd_offset - 24)).map_err(|e| format!("seek sig block footer: {e}"))?;
    let mut footer = [0_u8; 24];
    file.read_exact(&mut footer).map_err(|e| format!("read sig block footer: {e}"))?;
    if &footer[8..24] != APK_SIG_BLOCK_MAGIC {
        return Ok(None);
    }
    let block_size = read_u64_le(&footer, 0).unwrap_or(0);
    if !(24..=16 * 1024 * 1024).contains(&block_size) || block_size + 8 > zip.cd_offset {
        return Err("invalid APK Signing Block size".to_owned());
    }
    let block_start = zip.cd_offset - block_size - 8;
    file.seek(SeekFrom::Start(block_start)).map_err(|e| format!("seek sig block start: {e}"))?;
    let total_block_len = usize::try_from(block_size + 8).map_err(|_| "APK Signing Block too large".to_owned())?;
    let mut block = vec![0_u8; total_block_len];
    file.read_exact(&mut block).map_err(|e| format!("read sig block: {e}"))?;
    if read_u64_le(&block, 0) != Some(block_size) {
        return Err("APK Signing Block leading/trailing size mismatch".to_owned());
    }

    let mut v2: Option<Vec<ApkSchemeSigner>> = None;
    let mut v3: Option<Vec<ApkSchemeSigner>> = None;
    let mut v31: Option<Vec<ApkSchemeSigner>> = None;

    let pairs_end = block.len().saturating_sub(24);
    let mut pos = 8_usize;
    while pos < pairs_end {
        if pos + 12 > pairs_end {
            return Err("trailing bytes in APK Signing Block".to_owned());
        }
        let pair_len_u64 =
            read_u64_le(&block, pos).ok_or_else(|| "truncated APK Signing Block pair length".to_owned())?;
        pos += 8;
        let pair_len =
            usize::try_from(pair_len_u64).map_err(|_| "APK Signing Block pair length overflow".to_owned())?;
        if pair_len < 4 || pos.saturating_add(pair_len) > pairs_end {
            return Err("truncated APK Signing Block ID-value pair".to_owned());
        }
        let pair_id = read_u32_le(&block, pos).unwrap_or(0);
        let value = &block[pos + 4..pos + pair_len];
        pos += pair_len;
        match pair_id {
            APK_SIG_V2_BLOCK_ID => {
                if v2.is_some() {
                    return Err("duplicate APK Signature Scheme v2 block".to_owned());
                }
                v2 = Some(parse_apk_scheme_signers(value, false)?);
            }
            APK_SIG_V3_BLOCK_ID => {
                if v3.is_some() {
                    return Err("duplicate APK Signature Scheme v3 block".to_owned());
                }
                v3 = Some(parse_apk_scheme_signers(value, true)?);
            }
            APK_SIG_V31_BLOCK_ID => {
                if v31.is_some() {
                    return Err("duplicate APK Signature Scheme v3.1 block".to_owned());
                }
                v31 = Some(parse_apk_scheme_signers(value, true)?);
            }
            _ => {}
        }
    }

    // Prefer highest Android signature scheme present (v3.1 > v3 > v2).
    if let Some(signers) = v31 {
        Ok(Some(ApkSigningBlock { block_start, scheme_id: APK_SIG_V31_BLOCK_ID, signers }))
    } else if let Some(signers) = v3 {
        Ok(Some(ApkSigningBlock { block_start, scheme_id: APK_SIG_V3_BLOCK_ID, signers }))
    } else if let Some(signers) = v2 {
        Ok(Some(ApkSigningBlock { block_start, scheme_id: APK_SIG_V2_BLOCK_ID, signers }))
    } else {
        Ok(None)
    }
}

/// APK Signature Scheme v2/v3 chunked Merkle digest algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApkChunkedDigestAlgo {
    /// 1 MiB chunked SHA-256 (used by `0x0101`, `0x0103`, `0x0201`, `0x0301`).
    ChunkedSha256,
    /// 1 MiB chunked SHA-512 (used by `0x0102`, `0x0104`, `0x0202`).
    ChunkedSha512,
}

/// Compute the exact Android APK Signature Scheme v2/v3 1 MiB chunked content digest over:
/// - Section 1: ZIP entries (`[0 .. block_start]`)
/// - Section 3: ZIP Central Directory (`[zip.cd_offset .. zip.eocd_offset]`)
/// - Section 4: EOCD with `cd_offset` patched to `block_start as u32`.
///
/// # Errors
/// Returns an error if reading the APK fails or `block_start` does not fit in `u32`.
pub fn compute_apk_v2_chunked_digest(
    apk_path: &Path,
    zip: &ValidatedZipArchive,
    block_start: u64,
    algo: ApkChunkedDigestAlgo,
) -> Result<Vec<u8>, String> {
    const CHUNK_SIZE: usize = 1024 * 1024;
    let block_start_u32 = u32::try_from(block_start).map_err(|_| "APK Signing Block offset exceeds u32".to_owned())?;
    let mut patched_eocd = zip.eocd_bytes.clone();
    if patched_eocd.len() < 22 {
        return Err("EOCD too short for APK v2 digest".to_owned());
    }
    patched_eocd[16..20].copy_from_slice(&block_start_u32.to_le_bytes());

    let mut file = File::open(apk_path).map_err(|e| format!("open {}: {e}", apk_path.display()))?;
    let mut chunk_digests: Vec<u8> = Vec::new();
    let mut total_chunks = 0_u32;
    let mut buf = vec![0_u8; CHUNK_SIZE];

    let hash_chunk = |chunk: &[u8], out: &mut Vec<u8>| {
        let len_le = u32::try_from(chunk.len()).unwrap_or(0).to_le_bytes();
        match algo {
            ApkChunkedDigestAlgo::ChunkedSha256 => {
                let mut h = Sha256Hasher::new();
                h.update(&[0xa5]);
                h.update(&len_le);
                h.update(chunk);
                out.extend_from_slice(&h.finalize());
            }
            ApkChunkedDigestAlgo::ChunkedSha512 => {
                let mut h = Sha512Hasher::new();
                h.update(&[0xa5]);
                h.update(&len_le);
                h.update(chunk);
                out.extend_from_slice(&h.finalize());
            }
        }
    };

    // Hash file ranges: Section 1 [0..block_start] and Section 3 [cd_offset..eocd_offset].
    for (start, end) in [(0_u64, block_start), (zip.cd_offset, zip.eocd_offset)] {
        file.seek(SeekFrom::Start(start)).map_err(|e| format!("seek APK section: {e}"))?;
        let mut remaining = end.saturating_sub(start);
        while remaining > 0 {
            let want = usize::try_from(remaining.min(CHUNK_SIZE as u64)).unwrap_or(CHUNK_SIZE);
            file.read_exact(&mut buf[..want]).map_err(|e| format!("read APK section: {e}"))?;
            hash_chunk(&buf[..want], &mut chunk_digests);
            total_chunks = total_chunks.checked_add(1).ok_or_else(|| "APK chunk count overflow".to_owned())?;
            remaining -= want as u64;
        }
    }

    // Section 4: patched EOCD (always <= 65,557 bytes, 1 chunk).
    for part in patched_eocd.chunks(CHUNK_SIZE) {
        hash_chunk(part, &mut chunk_digests);
        total_chunks = total_chunks.checked_add(1).ok_or_else(|| "APK chunk count overflow".to_owned())?;
    }

    // Top-level digest: H(0x5a || u32_le(total_chunks) || concat(chunk_digests)).
    let count_le = total_chunks.to_le_bytes();
    Ok(match algo {
        ApkChunkedDigestAlgo::ChunkedSha256 => {
            let mut top = Sha256Hasher::new();
            top.update(&[0x5a]);
            top.update(&count_le);
            top.update(&chunk_digests);
            top.finalize().to_vec()
        }
        ApkChunkedDigestAlgo::ChunkedSha512 => {
            let mut top = Sha512Hasher::new();
            top.update(&[0x5a]);
            top.update(&count_le);
            top.update(&chunk_digests);
            top.finalize().to_vec()
        }
    })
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

fn unfold_jar_manifest_lines(text: &str) -> Result<Vec<String>, String> {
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
    Ok(lines)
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
    let lines = unfold_jar_manifest_lines(text)?;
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

/// Parse every per-file `Name:` -> `SHA-256-Digest:` section from a JAR `META-INF/MANIFEST.MF`
/// for complete v1 APK entry verification (rejecting duplicate sections or duplicate headers).
///
/// # Errors
/// Returns an error if `MANIFEST.MF` contains duplicate `Name:` sections or duplicate `SHA-256-Digest` headers.
pub fn parse_jar_manifest_all_sha256(text: &str) -> Result<BTreeMap<String, String>, String> {
    let lines = unfold_jar_manifest_lines(text)?;
    let mut current_section: Option<String> = None;
    let mut seen_sections = BTreeSet::new();
    let mut digests = BTreeMap::new();

    for line in lines {
        if line.is_empty() {
            current_section = None;
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("Name") {
            if !seen_sections.insert(val.to_owned()) {
                return Err(format!("duplicate JAR manifest section Name: {val:?}"));
            }
            current_section = Some(val.to_owned());
        } else if let Some(ref sec) = current_section
            && key.eq_ignore_ascii_case("SHA-256-Digest")
            && digests.insert(sec.clone(), val.to_owned()).is_some()
        {
            return Err(format!("duplicate SHA-256-Digest for {sec:?} in MANIFEST.MF"));
        }
    }
    Ok(digests)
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
    /// Expected APK signing certificate SHA-256 digests announced in `manifest.signer.sha256` (non-empty).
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
    #[must_use]
    pub fn best_release(&self, host_arch: &str) -> Option<&FdroidRelease> {
        let preferred_abis: &[&str] = match host_arch {
            "aarch64" | "arm64" => &["arm64-v8a", "armeabi-v7a"],
            _ => &["x86_64", "x86"],
        };
        let mut sorted: Vec<&FdroidRelease> = self.releases.iter().collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.version_code));

        if let Some(best) = sorted.iter().copied().find(|r| {
            r.native_abis.is_empty() || preferred_abis.first().is_some_and(|abi| r.native_abis.iter().any(|a| a == abi))
        }) {
            return Some(best);
        }
        if let Some(sec) =
            sorted.iter().copied().find(|r| preferred_abis.iter().any(|abi| r.native_abis.iter().any(|a| a == abi)))
        {
            return Some(sec);
        }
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
/// Releases missing a valid `manifest.signer.sha256` entry are excluded (fail-closed `P1-B`).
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
        if !crate::android::is_valid_package_name(pkg_id) {
            continue;
        }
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
                let signer_sha256: Vec<String> = manifest
                    .and_then(|m| m.get("signer"))
                    .and_then(|s| s.get("sha256"))
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter().filter_map(Value::as_str).filter_map(|s| normalize_sha256(s).ok()).collect()
                    });
                // Fail closed (`P1-B`): refuse releases that do not declare a valid APK signer SHA-256.
                if signer_sha256.is_empty() {
                    continue;
                }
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
    let mut results: Vec<(u8, &'a FdroidPackage)> = seen.into_values().collect();
    results
        .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.to_ascii_lowercase().cmp(&b.1.name.to_ascii_lowercase())));
    results.into_iter().take(limit).map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_zip(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, ext_attrs) in entries {
            let local_off = u32::try_from(out.len()).expect("u32");
            let nbytes = name.as_bytes();
            let dlen = u32::try_from(data.len()).expect("u32");
            out.extend_from_slice(&ZIP_LFH_SIG);
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u32.to_le_bytes());
            out.extend_from_slice(&dlen.to_le_bytes());
            out.extend_from_slice(&dlen.to_le_bytes());
            out.extend_from_slice(&u16::try_from(nbytes.len()).expect("u16").to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(nbytes);
            out.extend_from_slice(data);

            cd.extend_from_slice(&ZIP_CD_SIG);
            cd.extend_from_slice(&0x031e_u16.to_le_bytes());
            cd.extend_from_slice(&20_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u32.to_le_bytes());
            cd.extend_from_slice(&dlen.to_le_bytes());
            cd.extend_from_slice(&dlen.to_le_bytes());
            cd.extend_from_slice(&u16::try_from(nbytes.len()).expect("u16").to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&0_u16.to_le_bytes());
            cd.extend_from_slice(&ext_attrs.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nbytes);
        }
        let cd_off = u32::try_from(out.len()).expect("u32");
        let cd_len = u32::try_from(cd.len()).expect("u32");
        let count = u16::try_from(entries.len()).expect("u16");
        out.extend_from_slice(&cd);
        out.extend_from_slice(&ZIP_EOCD_SIG);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    #[test]
    fn pure_rust_sha256_and_sha512_match_nist_fips_180_4_vectors() {
        assert_eq!(
            bytes_to_hex(&sha256_bytes(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            bytes_to_hex(&sha256_bytes(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            bytes_to_hex(&sha512_bytes(b"abc")),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        assert_eq!(
            bytes_to_hex(&sha512_bytes(b"")),
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
    }

    #[test]
    fn parses_iso8601_utc_epoch_accurately() {
        assert_eq!(parse_iso8601_utc_epoch("1970-01-01 00:00:00Z").expect("epoch"), 0);
        assert_eq!(parse_iso8601_utc_epoch("2026-12-28 22:00:00Z").expect("2026"), 1_798_495_200);
        assert!(parse_iso8601_utc_epoch("2026-12-28 22:00:00").is_err());
        assert!(parse_iso8601_utc_epoch("2026-13-01 00:00:00Z").is_err());
    }

    #[test]
    fn parses_entry_json_and_jar_manifest_digests_strictly() {
        let entry_raw = r#"{
            "timestamp": 1798487695544,
            "version": 20002,
            "index": {
                "name": "/index-v2.json",
                "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "size": 123456,
                "numPackages": 4200
            }
        }"#;
        let entry = parse_entry_json(entry_raw).expect("entry.json");
        assert_eq!(entry.timestamp, 1_798_487_695_544);
        assert_eq!(entry.index_name, "/index-v2.json");

        assert!(parse_entry_json(r#"{"timestamp":0,"index":{"name":"/index-v2.json","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}}"#).is_err());
        assert!(parse_entry_json(r#"{"timestamp":10,"index":{"name":"/../etc/passwd","sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}}"#).is_err());

        let mf = "Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: abcdef\r\n 123456==\r\n\r\nName: classes.dex\r\nSHA-256-Digest: xyz==\r\n";
        assert_eq!(
            parse_jar_manifest_header(mf, Some("entry.json"), "SHA-256-Digest").expect("ok").as_deref(),
            Some("abcdef123456==")
        );
        let all = parse_jar_manifest_all_sha256(mf).expect("all");
        assert_eq!(all.get("entry.json").map(String::as_str), Some("abcdef123456=="));
        assert_eq!(all.get("classes.dex").map(String::as_str), Some("xyz=="));

        let dup_sec =
            "Manifest-Version: 1.0\n\nName: entry.json\nSHA-256-Digest: aaa\n\nName: entry.json\nSHA-256-Digest: bbb\n";
        assert!(parse_jar_manifest_header(dup_sec, Some("entry.json"), "SHA-256-Digest").is_err());
        assert!(parse_jar_manifest_all_sha256(dup_sec).is_err());
    }

    #[test]
    fn zip_security_inspector_enforces_eocd_lfh_dot_and_metainf_case_rules() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // Valid ZIP passes.
        let good = tmp.path().join("good.jar");
        fs::write(&good, build_minimal_zip(&[("entry.json", b"{}", 0o100_644 << 16)])).expect("write");
        let parsed = inspect_zip_security(&good, 1024 * 1024, 16, 1024 * 1024).expect("good zip");
        assert_eq!(parsed.entries.len(), 1);

        // Janus prepended garbage rejected.
        let janus = tmp.path().join("janus.apk");
        let mut jbytes = b"dex\n035\0".to_vec();
        jbytes.extend_from_slice(&build_minimal_zip(&[("a", b"1", 0o100_644 << 16)]));
        fs::write(&janus, jbytes).expect("write janus");
        assert!(inspect_zip_security(&janus, 1024 * 1024, 16, 1024 * 1024).is_err());

        // Fake EOCD appended in comment rejected.
        let fake_eocd = tmp.path().join("fake-eocd.apk");
        let mut fe = build_minimal_zip(&[("a", b"1", 0o100_644 << 16)]);
        // Append trailing bytes without updating comment_len -> strict check rejects!
        fe.extend_from_slice(&ZIP_EOCD_SIG);
        fe.extend_from_slice(&[0_u8; 18]);
        fs::write(&fake_eocd, fe).expect("write fake eocd");
        assert!(inspect_zip_security(&fake_eocd, 1024 * 1024, 16, 1024 * 1024).is_err());

        // Dot segment `./classes.dex` rejected.
        let dot_zip = tmp.path().join("dot.apk");
        fs::write(&dot_zip, build_minimal_zip(&[("./classes.dex", b"1", 0o100_644 << 16)])).expect("write dot");
        assert!(inspect_zip_security(&dot_zip, 1024 * 1024, 16, 1024 * 1024).is_err());

        // Case-colliding META-INF entries rejected.
        let meta_case = tmp.path().join("metacase.apk");
        fs::write(
            &meta_case,
            build_minimal_zip(&[
                ("META-INF/CERT.SF", b"1", 0o100_644 << 16),
                ("META-INF/cert.sf", b"2", 0o100_644 << 16),
            ]),
        )
        .expect("write metacase");
        assert!(inspect_zip_security(&meta_case, 1024 * 1024, 16, 1024 * 1024).is_err());

        // Symlink mode rejected.
        let sym = tmp.path().join("sym.jar");
        fs::write(&sym, build_minimal_zip(&[("link", b"/etc/passwd", 0o120_777 << 16)])).expect("write sym");
        assert!(inspect_zip_security(&sym, 1024 * 1024, 16, 1024 * 1024).is_err());
    }

    #[test]
    fn parses_index_v2_requires_signer_sha256_and_rejects_unsafe_paths() {
        let repo = FdroidRepoConfig::default().repos.remove(0);
        let json = r#"{
            "packages": {
                "com.example.aegis": {
                    "metadata": {
                        "name": { "en-US": "Aegis Authenticator" },
                        "summary": { "en-US": "2FA app" },
                        "license": "GPL-3.0-only",
                        "icon": { "en-US": { "name": "/icons/aegis.png", "sha256": "1111111111111111111111111111111111111111111111111111111111111111" } }
                    },
                    "versions": {
                        "v1": {
                            "file": { "name": "/aegis_82.apk", "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "size": 1000 },
                            "manifest": { "versionName": "3.4.3", "versionCode": 82, "signer": { "sha256": ["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"] } }
                        },
                        "v_nosigner": {
                            "file": { "name": "/aegis_99.apk", "sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc", "size": 1000 },
                            "manifest": { "versionName": "9.9.9", "versionCode": 99 }
                        }
                    }
                }
            }
        }"#;
        let pkgs = parse_index_v2(&repo, json).expect("index");
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].releases.len(), 1, "release missing signer.sha256 must be dropped");
        assert_eq!(pkgs[0].best_release("x86_64").expect("best").version_code, 82);
    }

    #[test]
    fn validates_url_and_sanitizes_csi_and_osc_escapes() {
        assert!(is_safe_https_url("https://f-droid.org/repo"));
        assert!(!is_safe_https_url("https://user:pass@f-droid.org/repo"));
        assert!(!is_safe_https_url("https://f-droid.org/repo?x=1"));
        assert!(!is_safe_https_url("https://f-droid.org/repo#frag"));
        assert_eq!(sanitize_terminal_text("Hello\x1b[31mWorld\x1b]0;evil\x07!\x1b]52;c;abc\x1b\\OK"), "HelloWorld!OK");
    }

    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = body.len();
        if len < 0x80 {
            out.push(u8::try_from(len).expect("u8"));
        } else if len <= 0xff {
            out.push(0x81);
            out.push(u8::try_from(len).expect("u8"));
        } else {
            out.push(0x82);
            out.push(u8::try_from((len >> 8) & 0xff).expect("hi"));
            out.push(u8::try_from(len & 0xff).expect("lo"));
        }
        out.extend_from_slice(body);
        out
    }

    fn build_cms_signed_data(digest_oid: &[u8], signer_digest_oid: &[u8], sig_oid: &[u8]) -> Vec<u8> {
        let oid_signed_data = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
        let alg_id = |oid: &[u8]| der_tlv(0x30, &der_tlv(0x06, oid));
        let digest_algs = der_tlv(0x31, &alg_id(digest_oid));
        let encap = der_tlv(0x30, &der_tlv(0x06, &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01]));
        let certs_opt = der_tlv(0xa0, &[0x30, 0x00]);
        let mut si = Vec::new();
        si.extend_from_slice(&der_tlv(0x02, &[1])); // version
        si.extend_from_slice(&der_tlv(0x30, &[])); // sid
        si.extend_from_slice(&alg_id(signer_digest_oid));
        si.extend_from_slice(&der_tlv(0xa0, &[])); // signedAttrs
        si.extend_from_slice(&alg_id(sig_oid));
        si.extend_from_slice(&der_tlv(0x04, &[1, 2, 3])); // signature
        let signer_infos = der_tlv(0x31, &der_tlv(0x30, &si));
        let mut sd = Vec::new();
        sd.extend_from_slice(&der_tlv(0x02, &[1]));
        sd.extend_from_slice(&digest_algs);
        sd.extend_from_slice(&encap);
        sd.extend_from_slice(&certs_opt);
        sd.extend_from_slice(&signer_infos);
        let mut ci = Vec::new();
        ci.extend_from_slice(&der_tlv(0x06, oid_signed_data));
        ci.extend_from_slice(&der_tlv(0xa0, &der_tlv(0x30, &sd)));
        der_tlv(0x30, &ci)
    }

    fn push_lp(dst: &mut Vec<u8>, bytes: &[u8]) {
        dst.extend_from_slice(&u32::try_from(bytes.len()).expect("u32").to_le_bytes());
        dst.extend_from_slice(bytes);
    }

    fn build_scheme_block_val(is_v3: bool, outer_sdk: (u32, u32), inner_sdk: (u32, u32)) -> Vec<u8> {
        let mut digest_item = Vec::new();
        digest_item.extend_from_slice(&0x0103_u32.to_le_bytes());
        push_lp(&mut digest_item, &[0xaa; 32]);
        let mut digests = Vec::new();
        push_lp(&mut digests, &digest_item);

        let mut certs = Vec::new();
        push_lp(&mut certs, &[0x30, 0x82, 0x01, 0x00]);

        let mut signed_data = Vec::new();
        push_lp(&mut signed_data, &digests);
        push_lp(&mut signed_data, &certs);
        if is_v3 {
            signed_data.extend_from_slice(&inner_sdk.0.to_le_bytes());
            signed_data.extend_from_slice(&inner_sdk.1.to_le_bytes());
        }
        push_lp(&mut signed_data, &[]);

        let mut sig_item = Vec::new();
        sig_item.extend_from_slice(&0x0103_u32.to_le_bytes());
        push_lp(&mut sig_item, &[0x55; 16]);
        let mut sigs = Vec::new();
        push_lp(&mut sigs, &sig_item);

        let mut signer = Vec::new();
        push_lp(&mut signer, &signed_data);
        if is_v3 {
            signer.extend_from_slice(&outer_sdk.0.to_le_bytes());
            signer.extend_from_slice(&outer_sdk.1.to_le_bytes());
        }
        push_lp(&mut signer, &sigs);
        push_lp(&mut signer, &[0x30, 0x2a, 0x01, 0x02]);

        let mut signers = Vec::new();
        push_lp(&mut signers, &signer);
        let mut block_val = Vec::new();
        push_lp(&mut block_val, &signers);
        block_val
    }

    fn inject_apk_signing_block(zip_bytes: &[u8], pairs: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let eocd_pos = zip_bytes.windows(4).rposition(|w| w == ZIP_EOCD_SIG).expect("eocd");
        let cd_off = read_u32_le(zip_bytes, eocd_pos + 16).expect("cd_off") as usize;
        let mut body = Vec::new();
        for (id, val) in pairs {
            let pair_len = (4 + val.len()) as u64;
            body.extend_from_slice(&pair_len.to_le_bytes());
            body.extend_from_slice(&id.to_le_bytes());
            body.extend_from_slice(val);
        }
        let block_size = (body.len() + 24) as u64;
        let mut block = Vec::new();
        block.extend_from_slice(&block_size.to_le_bytes());
        block.extend_from_slice(&body);
        block.extend_from_slice(&block_size.to_le_bytes());
        block.extend_from_slice(APK_SIG_BLOCK_MAGIC);

        let mut out = Vec::new();
        out.extend_from_slice(&zip_bytes[..cd_off]);
        out.extend_from_slice(&block);
        let new_cd_off = u32::try_from(out.len()).expect("new_cd_off");
        out.extend_from_slice(&zip_bytes[cd_off..]);
        let new_eocd_pos = eocd_pos + block.len();
        out[new_eocd_pos + 16..new_eocd_pos + 20].copy_from_slice(&new_cd_off.to_le_bytes());
        out
    }

    #[test]
    fn covers_config_state_pem_base64_streaming_hash_and_search() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = XdgDirs {
            home: tmp.path().to_path_buf(),
            config_home: tmp.path().join("cfg"),
            data_home: tmp.path().join("data"),
            cache_home: tmp.path().join("cache"),
            state_home: tmp.path().join("state"),
            runtime_dir: None,
        };
        assert!(FdroidRepoConfig::config_path(&dirs).ends_with("neodesk/fdroid-repos.toml"));
        assert!(FdroidRepoConfig::cache_dir(&dirs).ends_with("neodesk/fdroid"));
        assert!(FdroidState::state_path(&dirs).ends_with("neodesk/fdroid-state.toml"));

        let cfg_path = FdroidRepoConfig::config_path(&dirs);
        let def_cfg = FdroidRepoConfig::load(&cfg_path).expect("default load");
        def_cfg.save(&cfg_path).expect("save cfg");
        let reloaded = FdroidRepoConfig::load(&cfg_path).expect("reload cfg");
        assert_eq!(reloaded.repos.len(), def_cfg.repos.len());

        // Validation errors on FdroidRepoConfig::load.
        let bad_id = tmp.path().join("bad-id.toml");
        fs::write(&bad_id, "[[repos]]\nid = \"BAD!\"\nname = \"X\"\nbase_url = \"https://example.org/repo\"\ncert_sha256 = \"43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab\"\n").expect("w");
        assert!(FdroidRepoConfig::load(&bad_id).is_err());
        let dup_id = tmp.path().join("dup-id.toml");
        fs::write(&dup_id, "[[repos]]\nid = \"r1\"\nname = \"A\"\nbase_url = \"https://a.example/repo\"\ncert_sha256 = \"43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab\"\n[[repos]]\nid = \"r1\"\nname = \"B\"\nbase_url = \"https://b.example/repo\"\ncert_sha256 = \"43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab\"\n").expect("w");
        assert!(FdroidRepoConfig::load(&dup_id).is_err());
        let http_cfg = tmp.path().join("http.toml");
        fs::write(&http_cfg, "[[repos]]\nid = \"r1\"\nname = \"A\"\nbase_url = \"http://a.example/repo\"\ncert_sha256 = \"43238d512c1e5eb2d6569f4a3afbf5523418b82e0a3ed1552770abb9a9c9ccab\"\n").expect("w");
        assert!(FdroidRepoConfig::load(&http_cfg).is_err());

        // FdroidState save/load round-trip.
        let st_path = FdroidState::state_path(&dirs);
        let mut state = FdroidState::load(&st_path).expect("empty state");
        state.repos.insert(
            "fdroid".to_owned(),
            FdroidRepoState {
                last_timestamp: 12345,
                last_index_sha256: "aa".repeat(32),
                base_url: "https://f-droid.org/repo".to_owned(),
                cert_sha256: "bb".repeat(32),
            },
        );
        state.save(&st_path).expect("save state");
        assert_eq!(FdroidState::load(&st_path).expect("reload state"), state);

        // PEM splitting & base64 encoding.
        let pems = "-----BEGIN CERTIFICATE-----\nAAA\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nBBB\n-----END CERTIFICATE-----\n";
        assert_eq!(split_pem_certificates(pems).expect("2 pems").len(), 2);
        assert!(split_pem_certificates("-----BEGIN CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\n").is_err());
        assert!(split_pem_certificates("-----END CERTIFICATE-----\n").is_err());
        assert!(split_pem_certificates("-----BEGIN CERTIFICATE-----\nAAA\n").is_err());
        assert!(split_pem_certificates("nothing").is_err());
        assert_eq!(encode_base64_standard(b"f"), "Zg==");
        assert_eq!(encode_base64_standard(b"fo"), "Zm8=");
        assert_eq!(encode_base64_standard(b"foo"), "Zm9v");

        // Multi-block streaming SHA-256 and SHA-512 (> 128 bytes across incremental updates).
        let big = vec![b'A'; 300];
        let mut h256 = Sha256Hasher::default();
        h256.update(&big[..50]);
        h256.update(&big[50..180]);
        h256.update(&big[180..]);
        assert_eq!(h256.finalize(), sha256_bytes(&big));
        let mut h512 = Sha512Hasher::default();
        h512.update(&big[..100]);
        h512.update(&big[100..260]);
        h512.update(&big[260..]);
        assert_eq!(h512.finalize(), sha512_bytes(&big));
    }

    #[test]
    fn covers_package_abi_selection_urls_and_ranked_search() {
        let pkg = FdroidPackage {
            repo_id: "fdroid".to_owned(),
            repo_base_url: "https://f-droid.org/repo/".to_owned(),
            package_id: "com.example.alpha".to_owned(),
            name: "Alpha Tool".to_owned(),
            summary: "Handy utility".to_owned(),
            license: "MIT".to_owned(),
            categories: vec!["System".to_owned()],
            icon_name: Some("/icons/alpha.png".to_owned()),
            icon_sha256: None,
            releases: vec![
                FdroidRelease {
                    version_name: "1.0".to_owned(),
                    version_code: 10,
                    file_name: "/alpha_arm64.apk".to_owned(),
                    sha256: "11".repeat(32),
                    size: 10,
                    native_abis: vec!["arm64-v8a".to_owned()],
                    min_sdk: 21,
                    signer_sha256: vec!["22".repeat(32)],
                },
                FdroidRelease {
                    version_name: "1.1".to_owned(),
                    version_code: 11,
                    file_name: "/alpha_x86.apk".to_owned(),
                    sha256: "33".repeat(32),
                    size: 10,
                    native_abis: vec!["x86_64".to_owned()],
                    min_sdk: 21,
                    signer_sha256: vec!["22".repeat(32)],
                },
            ],
        };
        let best_x86 = pkg.best_release("x86_64").expect("x86_64");
        assert_eq!(best_x86.version_code, 11);
        assert_eq!(pkg.download_url(best_x86), "https://f-droid.org/repo/alpha_x86.apk");
        assert_eq!(pkg.icon_url().as_deref(), Some("https://f-droid.org/repo/icons/alpha.png"));
        assert_eq!(pkg.best_release("aarch64").expect("arm64").version_code, 10);
        assert_eq!(search_packages(std::slice::from_ref(&pkg), "alpha tool", 10).len(), 1);
        assert_eq!(search_packages(std::slice::from_ref(&pkg), "alpha", 10).len(), 1);
        assert_eq!(search_packages(std::slice::from_ref(&pkg), "handy", 10).len(), 1);
        assert_eq!(search_packages(std::slice::from_ref(&pkg), "", 10).len(), 1);
        assert_eq!(search_packages(std::slice::from_ref(&pkg), "nomatch", 10).len(), 0);
    }

    #[test]
    fn covers_cms_der_allowlist_and_apk_signing_block_v2_v3_v31_and_digests() {
        let sha256_oid = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
        let sha384_oid = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
        let sha1_oid = &[0x2b, 0x0e, 0x03, 0x02, 0x1a];
        let rsa_sha256_oid = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
        let ecdsa_sha384_oid = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
        let bad_sig_oid = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05]; // sha1WithRSA

        assert!(verify_cms_der_algorithms(&build_cms_signed_data(sha256_oid, sha256_oid, rsa_sha256_oid)).is_ok());
        assert!(verify_cms_der_algorithms(&build_cms_signed_data(sha384_oid, sha384_oid, ecdsa_sha384_oid)).is_ok());
        assert!(verify_cms_der_algorithms(&build_cms_signed_data(sha1_oid, sha256_oid, rsa_sha256_oid)).is_err());
        assert!(verify_cms_der_algorithms(&build_cms_signed_data(sha256_oid, sha1_oid, rsa_sha256_oid)).is_err());
        assert!(verify_cms_der_algorithms(&build_cms_signed_data(sha256_oid, sha256_oid, bad_sig_oid)).is_err());
        assert!(verify_cms_der_algorithms(&[0x30, 0x80, 0x00, 0x00]).is_err());
        assert!(verify_cms_der_algorithms(&der_tlv(0x30, &der_tlv(0x06, &[1, 2]))).is_err());

        // APK Signing Block v2, v3, v3.1, preference order, error checks, and chunked digests.
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_zip = build_minimal_zip(&[("classes.dex", b"DEX_PAYLOAD_DATA", 0o100_644 << 16)]);

        let plain_apk = tmp.path().join("plain.apk");
        fs::write(&plain_apk, &base_zip).expect("w");
        let plain_zip = inspect_zip_security(&plain_apk, 1024 * 1024, 16, 1024 * 1024).expect("plain");
        assert!(parse_apk_signing_block(&plain_apk, &plain_zip).expect("no block").is_none());

        let v2_val = build_scheme_block_val(false, (0, 0), (0, 0));
        let v3_val = build_scheme_block_val(true, (28, 99), (28, 99));
        let scheme31_val = build_scheme_block_val(true, (33, 99), (33, 99));

        // Prefer v3.1 > v3 > v2 when all present.
        let multi_apk = tmp.path().join("multi.apk");
        fs::write(
            &multi_apk,
            inject_apk_signing_block(
                &base_zip,
                &[
                    (APK_SIG_V2_BLOCK_ID, v2_val.clone()),
                    (APK_SIG_V3_BLOCK_ID, v3_val),
                    (APK_SIG_V31_BLOCK_ID, scheme31_val),
                ],
            ),
        )
        .expect("w");
        let multi_zip = inspect_zip_security(&multi_apk, 1024 * 1024, 16, 1024 * 1024).expect("multi");
        let parsed_blk = parse_apk_signing_block(&multi_apk, &multi_zip).expect("blk").expect("some");
        assert_eq!(parsed_blk.scheme_id, APK_SIG_V31_BLOCK_ID);
        assert_eq!(parsed_blk.signers.len(), 1);
        assert_eq!(
            compute_apk_v2_chunked_digest(
                &multi_apk,
                &multi_zip,
                parsed_blk.block_start,
                ApkChunkedDigestAlgo::ChunkedSha256
            )
            .expect("sha256")
            .len(),
            32
        );
        assert_eq!(
            compute_apk_v2_chunked_digest(
                &multi_apk,
                &multi_zip,
                parsed_blk.block_start,
                ApkChunkedDigestAlgo::ChunkedSha512
            )
            .expect("sha512")
            .len(),
            64
        );

        // Duplicate scheme block ID rejected.
        let dup_apk = tmp.path().join("dup.apk");
        fs::write(
            &dup_apk,
            inject_apk_signing_block(
                &base_zip,
                &[(APK_SIG_V2_BLOCK_ID, v2_val.clone()), (APK_SIG_V2_BLOCK_ID, v2_val)],
            ),
        )
        .expect("w");
        let dup_zip = inspect_zip_security(&dup_apk, 1024 * 1024, 16, 1024 * 1024).expect("dup");
        assert!(parse_apk_signing_block(&dup_apk, &dup_zip).is_err());

        // Mismatched v3 outer/inner SDK range rejected.
        let mismatch_apk = tmp.path().join("mismatch.apk");
        fs::write(
            &mismatch_apk,
            inject_apk_signing_block(
                &base_zip,
                &[(APK_SIG_V3_BLOCK_ID, build_scheme_block_val(true, (28, 34), (29, 34)))],
            ),
        )
        .expect("w");
        let mm_zip = inspect_zip_security(&mismatch_apk, 1024 * 1024, 16, 1024 * 1024).expect("mm");
        assert!(parse_apk_signing_block(&mismatch_apk, &mm_zip).is_err());

        // Inverted v3 minSDK > maxSDK rejected.
        let inv_apk = tmp.path().join("inv.apk");
        fs::write(
            &inv_apk,
            inject_apk_signing_block(
                &base_zip,
                &[(APK_SIG_V3_BLOCK_ID, build_scheme_block_val(true, (35, 28), (35, 28)))],
            ),
        )
        .expect("w");
        let inv_zip = inspect_zip_security(&inv_apk, 1024 * 1024, 16, 1024 * 1024).expect("inv");
        assert!(parse_apk_signing_block(&inv_apk, &inv_zip).is_err());
    }
}
