// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust, zero-dependency Login & Lock Screen PIN validation, PBKDF2-HMAC-SHA256 hashing,
//! persistent rate-limited verification, and non-secret metadata lookup.
//!
//! Designed with zero GLib/GTK dependencies so it links cleanly into both the native Linux-PAM
//! module (`pam_neodesk_pin.so`) and unprivileged desktop UIs (`neodesk-lock`, `neodesk-greeter`,
//! Settings, `neodesk-helper`).
//!
//! Storage layout under [`SYSTEM_PINS_DIR`] (`/etc/neodesk/pins`):
//! - `<username>.toml` (`0640 root:<user>`): salted PBKDF2-HMAC-SHA256 hash + lockout counters.
//! - `<username>.meta` (`0644 root:root`): public non-secret metadata (`enabled` + `kind`) so
//!   the unprivileged login greeter knows whether to show PIN hints / fixed-length auto-submit.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

/// Default system directory storing per-user PIN hash records (`*.toml`) and public metadata (`*.meta`).
pub const SYSTEM_PINS_DIR: &str = "/etc/neodesk/pins";
/// OWASP-recommended PBKDF2-HMAC-SHA256 work factor for production PIN hashes.
pub const DEFAULT_ITERATIONS: u32 = 600_000;
/// Maximum consecutive wrong PIN attempts before PIN verification locks out temporarily.
pub const MAX_FAILED_ATTEMPTS: u32 = 5;
/// Temporary PIN lockout duration in seconds (5 minutes; full Linux password still works).
pub const LOCKOUT_SECONDS: u64 = 300;
/// Salt size in bytes (128 bits of CSPRNG entropy).
const SALT_BYTES: usize = 16;
/// Minimum length for alphanumeric PINs.
pub const MIN_ALPHANUMERIC_LEN: usize = 4;
/// Maximum length for alphanumeric PINs.
pub const MAX_ALPHANUMERIC_LEN: usize = 32;

/// Allowed PIN formats a user can configure in Settings > Lock & login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinKind {
    /// Fixed 4-digit numeric PIN (`0000`–`9999`), supports automatic submit on the 4th digit.
    Pin4,
    /// Fixed 6-digit numeric PIN (`000000`–`999999`), supports automatic submit on the 6th digit.
    Pin6,
    /// Alphanumeric PIN (4–32 printable ASCII characters including at least one letter).
    Alphanumeric,
}

impl PinKind {
    /// Stable serialized key (`"pin4"`, `"pin6"`, `"alphanumeric"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pin4 => "pin4",
            Self::Pin6 => "pin6",
            Self::Alphanumeric => "alphanumeric",
        }
    }

    /// Parse a serialized PIN kind key.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pin4" | "4" | "4-digit" => Some(Self::Pin4),
            "pin6" | "6" | "6-digit" => Some(Self::Pin6),
            "alphanumeric" | "alpha" | "letters" => Some(Self::Alphanumeric),
            _ => None,
        }
    }

    /// Human-readable label shown in Settings and status text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pin4 => "4-digit PIN",
            Self::Pin6 => "6-digit PIN",
            Self::Alphanumeric => "Alphanumeric PIN",
        }
    }

    /// Expected digit length when auto-submit applies (`Some(4)` or `Some(6)`), or `None` for alphanumeric.
    #[must_use]
    pub const fn fixed_digit_len(self) -> Option<usize> {
        match self {
            Self::Pin4 => Some(4),
            Self::Pin6 => Some(6),
            Self::Alphanumeric => None,
        }
    }
}

/// Public, non-secret PIN metadata readable by `neodesk-greeter`, `neodesk-lock`, and Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinMeta {
    /// Whether PIN login/unlock is currently enabled for this user.
    pub enabled: bool,
    /// Configured PIN format.
    pub kind: PinKind,
}

/// Stored salted PBKDF2-HMAC-SHA256 PIN record written by `neodesk-helper` (`0640 root:<user>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRecord {
    /// Configured PIN format.
    pub kind: PinKind,
    /// PBKDF2-HMAC-SHA256 iteration count.
    pub iterations: u32,
    /// Random 16-byte salt encoded as lowercase hex.
    pub salt_hex: String,
    /// Derived 32-byte key encoded as lowercase hex.
    pub hash_hex: String,
    /// Consecutive failed PIN verification attempts.
    pub failed_attempts: u32,
    /// Unix timestamp (seconds) until which PIN verification is locked out (`0` = unlocked).
    pub locked_until_unix: u64,
}

/// Result of checking a candidate PIN against a user's stored record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinVerifyOutcome {
    /// User has no PIN configured (PAM should return `PAM_IGNORE` and fall through to password).
    NoPin,
    /// Candidate matched the stored PBKDF2-HMAC-SHA256 hash.
    Matched,
    /// Candidate did not match (may be a wrong PIN or the user's full Linux password).
    Mismatch {
        /// Remaining PIN attempts before temporary PIN lockout.
        remaining_attempts: u32,
    },
    /// Too many failed PIN attempts; PIN verification is temporarily disabled (full password still works).
    LockedOut {
        /// Seconds remaining until PIN verification unlocks.
        remaining_secs: u64,
    },
}

/// Validate a POSIX UNIX username strictly to prevent path traversal or injection (`[a-z_][a-z0-9_-]{0,31}`).
#[must_use]
pub fn is_valid_username(username: &str) -> bool {
    let bytes = username.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first_ok = bytes[0].is_ascii_lowercase() || bytes[0] == b'_';
    first_ok && bytes[1..].iter().all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Validate a candidate PIN against `kind` before hashing and storing it.
///
/// # Errors
/// Returns a user-facing validation error if the PIN violates the chosen format.
pub fn validate_pin(kind: PinKind, pin: &str) -> Result<(), String> {
    if pin.bytes().any(|b| b == 0 || b < 0x20 || b == 0x7f) {
        return Err("PIN cannot contain control characters".to_owned());
    }
    match kind {
        PinKind::Pin4 => {
            if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
                return Err("4-digit PIN must be exactly 4 digits (0–9)".to_owned());
            }
        }
        PinKind::Pin6 => {
            if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
                return Err("6-digit PIN must be exactly 6 digits (0–9)".to_owned());
            }
        }
        PinKind::Alphanumeric => {
            if pin.len() < MIN_ALPHANUMERIC_LEN || pin.len() > MAX_ALPHANUMERIC_LEN {
                return Err(format!(
                    "Alphanumeric PIN must be {MIN_ALPHANUMERIC_LEN} to {MAX_ALPHANUMERIC_LEN} characters"
                ));
            }
            if !pin.is_ascii() {
                return Err("Alphanumeric PIN must use ASCII characters".to_owned());
            }
            if !pin.bytes().any(|b| b.is_ascii_alphabetic()) {
                return Err("Alphanumeric PIN must include at least one letter (A–Z)".to_owned());
            }
        }
    }
    Ok(())
}

/// Whether `current_input` should trigger automatic submission on fixed-length numeric PINs (`Pin4` / `Pin6`).
///
/// Returns `false` if password-only mode is active, the user has an alphanumeric PIN, or any non-digit
/// character is present (so typing a full Linux password never prematurely submits at character 4 or 6).
#[must_use]
pub fn should_auto_submit(meta: Option<PinMeta>, password_mode: bool, current_input: &str) -> bool {
    if password_mode {
        return false;
    }
    let Some(meta) = meta.filter(|m| m.enabled) else {
        return false;
    };
    let Some(expected_len) = meta.kind.fixed_digit_len() else {
        return false;
    };
    current_input.len() == expected_len && current_input.bytes().all(|b| b.is_ascii_digit())
}

/// Path to `username`'s secret hash record (`<dir>/<username>.toml`), or `None` if `username` is invalid.
#[must_use]
pub fn record_path(dir: &Path, username: &str) -> Option<PathBuf> {
    is_valid_username(username).then(|| dir.join(format!("{username}.toml")))
}

/// Path to `username`'s public metadata file (`<dir>/<username>.meta`), or `None` if `username` is invalid.
#[must_use]
pub fn meta_path(dir: &Path, username: &str) -> Option<PathBuf> {
    is_valid_username(username).then(|| dir.join(format!("{username}.meta")))
}

/// Read non-secret [`PinMeta`] for `username` from `dir` (returns `None` when absent, disabled, or invalid).
#[must_use]
pub fn read_pin_meta(dir: &Path, username: &str) -> Option<PinMeta> {
    let path = meta_path(dir, username)?;
    let raw = fs::read_to_string(path).ok()?;
    parse_meta(&raw).filter(|m| m.enabled)
}

/// Read non-secret [`PinMeta`] for `username` from [`SYSTEM_PINS_DIR`].
#[must_use]
pub fn read_system_pin_meta(username: &str) -> Option<PinMeta> {
    read_pin_meta(Path::new(SYSTEM_PINS_DIR), username)
}

/// Create a fresh salted [`PinRecord`] using `/dev/urandom` and `iterations` rounds of PBKDF2-HMAC-SHA256.
///
/// # Errors
/// Returns an error if the PIN violates `kind` or reading system entropy fails.
pub fn create_record(kind: PinKind, pin: &str, iterations: u32) -> Result<PinRecord, String> {
    validate_pin(kind, pin)?;
    let mut salt = [0_u8; SALT_BYTES];
    read_os_random(&mut salt)?;
    let work = iterations.max(1);
    let mut derived = [0_u8; 32];
    pbkdf2_hmac_sha256(pin.as_bytes(), &salt, work, &mut derived);
    let record = PinRecord {
        kind,
        iterations: work,
        salt_hex: hex_encode(&salt),
        hash_hex: hex_encode(&derived),
        failed_attempts: 0,
        locked_until_unix: 0,
    };
    zero_bytes(&mut derived);
    Ok(record)
}

/// Render a [`PinRecord`] as clean TOML text.
#[must_use]
pub fn render_record(record: &PinRecord) -> String {
    format!(
        "# NeoDesk login & lock PIN record (PBKDF2-HMAC-SHA256). Managed by neodesk-helper.\n\
         kind = \"{}\"\n\
         algorithm = \"pbkdf2-sha256\"\n\
         iterations = {}\n\
         salt_hex = \"{}\"\n\
         hash_hex = \"{}\"\n\
         failed_attempts = {}\n\
         locked_until_unix = {}\n",
        record.kind.as_str(),
        record.iterations,
        record.salt_hex,
        record.hash_hex,
        record.failed_attempts,
        record.locked_until_unix,
    )
}

/// Render public non-secret [`PinMeta`] as clean TOML text (contains NO hash and NO salt).
#[must_use]
pub fn render_meta(meta: PinMeta) -> String {
    format!(
        "# NeoDesk login & lock PIN public metadata (no secret material).\n\
         enabled = {}\n\
         kind = \"{}\"\n",
        meta.enabled,
        meta.kind.as_str(),
    )
}

/// Parse a stored [`PinRecord`] TOML file.
#[must_use]
pub fn parse_record(raw: &str) -> Option<PinRecord> {
    let mut kind: Option<PinKind> = None;
    let mut algorithm: Option<String> = None;
    let mut iterations: Option<u32> = None;
    let mut salt_hex: Option<String> = None;
    let mut hash_hex: Option<String> = None;
    let mut failed_attempts: u32 = 0;
    let mut locked_until_unix: u64 = 0;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (k, v) = trimmed.split_once('=')?;
        let key = k.trim();
        let val = unquote(v.trim());
        match key {
            "kind" => kind = PinKind::parse(val),
            "algorithm" => algorithm = Some(val.to_owned()),
            "iterations" => iterations = val.parse().ok(),
            "salt_hex" => salt_hex = Some(val.to_owned()),
            "hash_hex" => hash_hex = Some(val.to_owned()),
            "failed_attempts" => failed_attempts = val.parse().ok()?,
            "locked_until_unix" => locked_until_unix = val.parse().ok()?,
            _ => {}
        }
    }
    if algorithm.as_deref() != Some("pbkdf2-sha256") {
        return None;
    }
    let salt_hex = salt_hex?;
    let hash_hex = hash_hex?;
    if hex_decode(&salt_hex)?.len() < 8 || hex_decode(&hash_hex)?.len() != 32 {
        return None;
    }
    let iterations = iterations.filter(|&i| i >= 1)?;
    Some(PinRecord { kind: kind?, iterations, salt_hex, hash_hex, failed_attempts, locked_until_unix })
}

/// Parse a public [`PinMeta`] file.
#[must_use]
pub fn parse_meta(raw: &str) -> Option<PinMeta> {
    let mut enabled: Option<bool> = None;
    let mut kind: Option<PinKind> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else { continue };
        let val = unquote(v.trim());
        match k.trim() {
            "enabled" => enabled = val.parse().ok(),
            "kind" => kind = PinKind::parse(val),
            _ => {}
        }
    }
    Some(PinMeta { enabled: enabled?, kind: kind? })
}

/// Verify `candidate` against `username`'s stored PIN record inside `dir` at Unix timestamp `now_unix`.
///
/// Updates lockout counters on disk when writable (e.g. `greetd` running PAM as root), and still
/// verifies cleanly when the record is read-only (e.g. unprivileged `neodesk-lock` with `0640 root:<user>`).
#[must_use]
pub fn verify_user_pin(dir: &Path, username: &str, candidate: &str, now_unix: u64) -> PinVerifyOutcome {
    let Some(path) = record_path(dir, username) else {
        return PinVerifyOutcome::NoPin;
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return PinVerifyOutcome::NoPin;
    };
    let Some(mut record) = parse_record(&raw) else {
        return PinVerifyOutcome::NoPin;
    };

    if record.locked_until_unix > now_unix {
        return PinVerifyOutcome::LockedOut { remaining_secs: record.locked_until_unix - now_unix };
    }
    let mut dirty = false;
    if record.locked_until_unix > 0 && record.locked_until_unix <= now_unix {
        record.failed_attempts = 0;
        record.locked_until_unix = 0;
        dirty = true;
    }

    let (Some(salt), Some(expected)) = (hex_decode(&record.salt_hex), hex_decode(&record.hash_hex)) else {
        return PinVerifyOutcome::NoPin;
    };
    let mut derived = [0_u8; 32];
    pbkdf2_hmac_sha256(candidate.as_bytes(), &salt, record.iterations, &mut derived);
    let matched = constant_time_eq(&derived, &expected);
    zero_bytes(&mut derived);

    if matched {
        if dirty || record.failed_attempts != 0 || record.locked_until_unix != 0 {
            record.failed_attempts = 0;
            record.locked_until_unix = 0;
            let _ = try_update_record(&path, &record);
        }
        return PinVerifyOutcome::Matched;
    }

    record.failed_attempts = record.failed_attempts.saturating_add(1);
    if record.failed_attempts >= MAX_FAILED_ATTEMPTS {
        record.locked_until_unix = now_unix.saturating_add(LOCKOUT_SECONDS);
        let _ = try_update_record(&path, &record);
        return PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS };
    }
    let _ = try_update_record(&path, &record);
    PinVerifyOutcome::Mismatch { remaining_attempts: MAX_FAILED_ATTEMPTS - record.failed_attempts }
}

/// Current Unix epoch seconds (0 if system clock predates 1970).
#[must_use]
pub fn now_unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn try_update_record(path: &Path, record: &PinRecord) -> std::io::Result<()> {
    // Write in-place when writable so existing root:<user> ownership and 0640 mode are preserved.
    fs::write(path, render_record(record))
}

fn unquote(raw: &str) -> &str {
    raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(raw)
}

fn read_os_random(buf: &mut [u8]) -> Result<(), String> {
    let mut f = File::open("/dev/urandom").map_err(|err| format!("open /dev/urandom: {err}"))?;
    f.read_exact(buf).map_err(|err| format!("read /dev/urandom: {err}"))
}

fn zero_bytes(buf: &mut [u8]) {
    for byte in buf {
        // SAFETY: Volatile write prevents dead-store elimination of secret key material.
        unsafe { ptr::write_volatile(byte, 0) };
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn hex_decode(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust FIPS 180-4 SHA-256 + RFC 2104 HMAC-SHA256 + RFC 2898 PBKDF2-HMAC-SHA256
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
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

const SHA256_IV: [u32; 8] =
    [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19];

#[derive(Clone)]
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bits: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self { state: SHA256_IV, buf: [0; 64], buf_len: 0, total_bits: 0 }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bits = self.total_bits.wrapping_add((data.len() as u64).wrapping_mul(8));
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0_u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bits = self.total_bits;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0_u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    #[allow(clippy::many_single_char_names)] // standard FIPS 180-4 SHA-256 working variables a..h
    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0_u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

struct HmacSha256 {
    inner_base: Sha256,
    outer_base: Sha256,
}

impl HmacSha256 {
    fn new(key: &[u8]) -> Self {
        let mut key_block = [0_u8; 64];
        if key.len() > 64 {
            let hashed = sha256(key);
            key_block[..32].copy_from_slice(&hashed);
        } else {
            key_block[..key.len()].copy_from_slice(key);
        }
        let mut ipad = [0x36_u8; 64];
        let mut opad = [0x5c_u8; 64];
        for i in 0..64 {
            ipad[i] ^= key_block[i];
            opad[i] ^= key_block[i];
        }
        let mut inner_base = Sha256::new();
        inner_base.update(&ipad);
        let mut outer_base = Sha256::new();
        outer_base.update(&opad);
        zero_bytes(&mut key_block);
        zero_bytes(&mut ipad);
        zero_bytes(&mut opad);
        Self { inner_base, outer_base }
    }

    fn mac(&self, parts: &[&[u8]]) -> [u8; 32] {
        let mut inner = self.inner_base.clone();
        for part in parts {
            inner.update(part);
        }
        let inner_digest = inner.finalize();
        let mut outer = self.outer_base.clone();
        outer.update(&inner_digest);
        outer.finalize()
    }
}

/// Compute RFC 2898 PBKDF2-HMAC-SHA256 into `out`.
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let hmac = HmacSha256::new(password);
    let mut block_index: u32 = 1;
    for chunk in out.chunks_mut(32) {
        let idx_bytes = block_index.to_be_bytes();
        let mut u = hmac.mac(&[salt, &idx_bytes]);
        let mut acc = u;
        for _ in 1..iterations {
            u = hmac.mac(&[&u]);
            for (a, &b) in acc.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        chunk.copy_from_slice(&acc[..chunk.len()]);
        block_index = block_index.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_pbkdf2_match_official_test_vectors() {
        // NIST FIPS 180-4 SHA-256("abc")
        assert_eq!(hex_encode(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        // RFC 6070 / RFC 7914 PBKDF2-HMAC-SHA256("password", "salt", 1, 32)
        let mut dk1 = [0_u8; 32];
        pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut dk1);
        assert_eq!(hex_encode(&dk1), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");

        // PBKDF2-HMAC-SHA256("password", "salt", 2, 32)
        let mut dk2 = [0_u8; 32];
        pbkdf2_hmac_sha256(b"password", b"salt", 2, &mut dk2);
        assert_eq!(hex_encode(&dk2), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");

        // PBKDF2-HMAC-SHA256("password", "salt", 4096, 32)
        let mut dk4096 = [0_u8; 32];
        pbkdf2_hmac_sha256(b"password", b"salt", 4096, &mut dk4096);
        assert_eq!(hex_encode(&dk4096), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
    }

    #[test]
    fn validates_pin4_pin6_and_alphanumeric_policies() {
        assert!(validate_pin(PinKind::Pin4, "4829").is_ok());
        assert!(validate_pin(PinKind::Pin4, "482").is_err());
        assert!(validate_pin(PinKind::Pin4, "48290").is_err());
        assert!(validate_pin(PinKind::Pin4, "48a9").is_err());

        assert!(validate_pin(PinKind::Pin6, "482910").is_ok());
        assert!(validate_pin(PinKind::Pin6, "4829").is_err());
        assert!(validate_pin(PinKind::Pin6, "48291a").is_err());

        assert!(validate_pin(PinKind::Alphanumeric, "neo7").is_ok());
        assert!(validate_pin(PinKind::Alphanumeric, "Alpha99!").is_ok());
        assert!(validate_pin(PinKind::Alphanumeric, "123456").is_err(), "alphanumeric requires a letter");
        assert!(validate_pin(PinKind::Alphanumeric, "a1b").is_err(), "too short");
        assert!(validate_pin(PinKind::Alphanumeric, "bad\0pin").is_err(), "rejects NUL");
    }

    #[test]
    fn auto_submit_only_fires_on_fixed_digit_pin_in_pin_mode() {
        let p4 = Some(PinMeta { enabled: true, kind: PinKind::Pin4 });
        let p6 = Some(PinMeta { enabled: true, kind: PinKind::Pin6 });
        let alpha = Some(PinMeta { enabled: true, kind: PinKind::Alphanumeric });

        assert!(should_auto_submit(p4, false, "1234"));
        assert!(!should_auto_submit(p4, false, "123"));
        assert!(!should_auto_submit(p4, false, "pass"), "typing a password must not auto-submit at 4 chars");
        assert!(!should_auto_submit(p4, true, "1234"), "password mode suppresses auto-submit");
        assert!(should_auto_submit(p6, false, "123456"));
        assert!(!should_auto_submit(p6, false, "1234"));
        assert!(!should_auto_submit(alpha, false, "neo7"));
        assert!(!should_auto_submit(None, false, "1234"));
    }

    #[test]
    fn round_trip_verification_lockout_and_path_traversal_rejection() {
        assert!(!is_valid_username("../root"));
        assert!(!is_valid_username("Alice"));
        assert!(is_valid_username("randy"));
        assert!(is_valid_username("dev_user-1"));

        let dir = tempfile::tempdir().unwrap();
        let rec = create_record(PinKind::Pin4, "4829", 1000).unwrap();
        let rec_path = record_path(dir.path(), "randy").unwrap();
        let m_path = meta_path(dir.path(), "randy").unwrap();
        fs::write(&rec_path, render_record(&rec)).unwrap();
        fs::write(&m_path, render_meta(PinMeta { enabled: true, kind: PinKind::Pin4 })).unwrap();

        assert_eq!(read_pin_meta(dir.path(), "randy"), Some(PinMeta { enabled: true, kind: PinKind::Pin4 }));
        assert_eq!(verify_user_pin(dir.path(), "nobody", "4829", 100), PinVerifyOutcome::NoPin);
        assert_eq!(verify_user_pin(dir.path(), "../randy", "4829", 100), PinVerifyOutcome::NoPin);

        // 4 mismatches leave 1 attempt; 5th triggers 300s lockout.
        for attempt in 1..MAX_FAILED_ATTEMPTS {
            assert_eq!(
                verify_user_pin(dir.path(), "randy", "0000", 1000),
                PinVerifyOutcome::Mismatch { remaining_attempts: MAX_FAILED_ATTEMPTS - attempt }
            );
        }
        assert_eq!(
            verify_user_pin(dir.path(), "randy", "0000", 1000),
            PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS }
        );
        // Even the right PIN is blocked during the lockout window.
        assert_eq!(
            verify_user_pin(dir.path(), "randy", "4829", 1100),
            PinVerifyOutcome::LockedOut { remaining_secs: LOCKOUT_SECONDS - 100 }
        );
        // After cooldown expires, the correct PIN matches and resets counters.
        assert_eq!(verify_user_pin(dir.path(), "randy", "4829", 1000 + LOCKOUT_SECONDS + 1), PinVerifyOutcome::Matched);
        let after = parse_record(&fs::read_to_string(&rec_path).unwrap()).unwrap();
        assert_eq!((after.failed_attempts, after.locked_until_unix), (0, 0));
    }
}
