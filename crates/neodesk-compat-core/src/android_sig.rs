// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Cryptographic Android APK signature verifier (APK Signature Scheme v3, v2, and v1 JAR fallback).
//!
//! Zero `unsafe` code (`unsafe_code = "deny"`). Verifies signing certificates, public-key bindings,
//! chunked Merkle/Verity content digests, APK v3 `Proof-of-rotation` signer lineage, and v1
//! PKCS#7/CMS + `.SF` + `MANIFEST.MF` integrity using system `/usr/bin/openssl` (never shell) and
//! `neodesk_core::cluster::sha256_hex`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use neodesk_core::cluster::sha256_hex;
use serde::{Deserialize, Serialize};

const OPENSSL_BIN: &str = "/usr/bin/openssl";
const MAX_V1_META_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const MAX_V1_ENTRY_BYTES: usize = 64 * 1024 * 1024;
const MAX_V1_TOTAL_BYTES: usize = 256 * 1024 * 1024;

const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

const APK_SIG_BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
const APK_SIG_SCHEME_V2_ID: u32 = 0x7109_871a;
const APK_SIG_SCHEME_V3_ID: u32 = 0xf053_68c0;
const PROOF_OF_ROTATION_ATTR_ID: u32 = 0x3ba0_6f8c;
const MAX_SIG_BLOCK_SIZE: u64 = 64 * 1024 * 1024;
const CHUNK_SIZE_1MIB: usize = 1_048_576;
const VERITY_CHUNK_SIZE: usize = 4096;
const VERITY_SALT_LEN: usize = 8;
const TARGET_ANDROID_API: u32 = 34;

// Standard Android APK Signature Scheme v2/v3 algorithm IDs.
const SIG_RSA_PSS_SHA256: u32 = 0x0101;
const SIG_RSA_PSS_SHA512: u32 = 0x0102;
const SIG_RSA_PKCS1_SHA256: u32 = 0x0103;
const SIG_RSA_PKCS1_SHA512: u32 = 0x0104;
const SIG_ECDSA_SHA256: u32 = 0x0201;
const SIG_ECDSA_SHA512: u32 = 0x0202;
const SIG_DSA_SHA256: u32 = 0x0301;
const SIG_VERITY_RSA_PKCS1_SHA256: u32 = 0x0421;
const SIG_VERITY_ECDSA_SHA256: u32 = 0x0423;
const SIG_VERITY_DSA_SHA256: u32 = 0x0425;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Which APK signature scheme verified the package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApkSignatureScheme {
    /// APK Signature Scheme v3 (`0xf05368c0`), with optional verified key-rotation lineage.
    V3,
    /// APK Signature Scheme v2 (`0x7109871a`).
    V2,
    /// Classic JAR / APK Signature Scheme v1 (`META-INF/*.RSA|DSA|EC` + `.SF` + `MANIFEST.MF`).
    V1,
}

/// Cryptographically verified APK signing identity and optional v3 rotation lineage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApkSignatureInfo {
    /// Highest signature scheme that cryptographically verified this APK.
    pub scheme: ApkSignatureScheme,
    /// Sorted lowercase hex SHA-256 fingerprints of all verified current leaf signing certificates.
    pub fingerprints: Vec<String>,
    /// Cryptographically verified prior signing certificate SHA-256 fingerprints from an APK v3
    /// `Proof-of-rotation` (`0x3ba06f8c`) lineage chain, ordered oldest-to-newest.
    #[serde(default)]
    pub lineage_fingerprints: Vec<String>,
}

impl ApkSignatureInfo {
    /// Return `true` if `self` (incoming update) is cryptographically authorized to replace `installed`.
    #[must_use]
    pub fn is_compatible_update_for(&self, installed: &Self) -> bool {
        if self.fingerprints.is_empty() || installed.fingerprints.is_empty() {
            return false;
        }
        if self.fingerprints == installed.fingerprints {
            return true;
        }
        // Single-signer APK v3 key rotation: incoming APK's verified rotation lineage proves
        // continuity from the previously installed signing certificate.
        installed.fingerprints.len() == 1
            && self.fingerprints.len() == 1
            && self.lineage_fingerprints.iter().any(|fp| fp == &installed.fingerprints[0])
    }

    /// Return `true` if a companion split APK (`self`) matches the base APK (`base`) signing identity.
    #[must_use]
    pub fn matches_split_for(&self, base: &Self) -> bool {
        !self.fingerprints.is_empty() && self.fingerprints == base.fingerprints
    }

    /// Stable 64-hex-char cryptographic signer digest bound strictly to the package's current
    /// active signing certificate(s) (`#182`).
    ///
    /// Never anchors on retired `lineage_fingerprints` certificates so a compromised retired key
    /// can never derive the same portal identity as a rotated package; verified in-place key
    /// rotations migrate document-portal grants explicitly at update time.
    #[must_use]
    pub fn portal_signer_digest(&self) -> Option<String> {
        if self.fingerprints.is_empty() {
            return None;
        }
        if self.fingerprints.len() == 1 {
            return Some(self.fingerprints[0].to_ascii_lowercase());
        }
        let joined = self.fingerprints.join(",");
        Some(sha256_hex(joined.as_bytes()))
    }
}

struct ScopedTempDir {
    path: PathBuf,
    file_seq: AtomicU64,
}

fn random_temp_nonce() -> String {
    let mut raw = [0_u8; 16];
    if let Ok(mut f) = File::open("/dev/urandom")
        && f.read_exact(&mut raw).is_ok()
    {
        let mut out = String::with_capacity(32);
        for b in raw {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        return out;
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{nanos:032x}")
}

fn preferred_temp_parent_dir() -> PathBuf {
    if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR")
        && !rt.is_empty()
    {
        let p = PathBuf::from(rt);
        if fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            return p;
        }
    }
    std::env::temp_dir()
}

impl ScopedTempDir {
    fn new_in(base: &Path) -> Result<Self, String> {
        for _ in 0..32 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = random_temp_nonce();
            let path = base.join(format!("neodesk-apksig-{}-{seq}-{nonce}", std::process::id()));
            // Atomic `mkdir(path, 0700)` — never accepts a pre-existing or attacker-owned directory/symlink.
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&path)
                        .map_err(|err| format!("Could not verify signature verification temp dir: {err}"))?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err("Signature verification temp dir is not a private directory.".to_owned());
                    }
                    return Ok(Self { path, file_seq: AtomicU64::new(1) });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(format!("Could not create signature verification temp dir: {err}")),
            }
        }
        Err("Could not allocate a unique signature verification temp dir.".to_owned())
    }

    fn new() -> Result<Self, String> {
        let preferred = preferred_temp_parent_dir();
        Self::new_in(&preferred).or_else(|_| {
            let fallback = std::env::temp_dir();
            if fallback == preferred {
                Err("Could not create signature verification temp dir.".to_owned())
            } else {
                Self::new_in(&fallback)
            }
        })
    }

    /// Create a brand-new private `0600` file using `O_CREAT | O_EXCL` (`create_new(true)`),
    /// which is kernel-guaranteed on POSIX never to follow a symlink or overwrite an existing entry.
    fn write_private_file(&self, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let target = self.path.join(name);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&target)
            .map_err(|err| format!("Could not create private verification file: {err}"))?;
        f.write_all(bytes).map_err(|err| format!("Could not write private verification file: {err}"))?;
        Ok(target)
    }

    fn write_unique_private_file(&self, suffix: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let id = self.file_seq.fetch_add(1, Ordering::Relaxed);
        self.write_private_file(&format!("f{id}-{suffix}"), bytes)
    }

    fn allocate_output_path(&self, suffix: &str) -> Result<PathBuf, String> {
        let id = self.file_seq.fetch_add(1, Ordering::Relaxed);
        let target = self.path.join(format!("out{id}-{suffix}"));
        if fs::symlink_metadata(&target).is_ok() {
            return Err("Unexpected path collision in private verification directory.".to_owned());
        }
        Ok(target)
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[derive(Debug, Clone)]
struct ZipLayout {
    cd_offset: u64,
    cd_size: u64,
    eocd_offset: u64,
    eocd_bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
struct SigZipEntry {
    name: String,
    compression_method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ContentDigestAlg {
    ChunkedSha256,
    ChunkedSha512,
    VeritySha256,
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let s = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let s = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    let s = bytes.get(off..off + 8)?;
    Some(u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn take_len_prefixed_u32<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], String> {
    let len = read_u32_le(buf, *pos).ok_or_else(|| "Truncated length-prefixed field in APK signature.".to_owned())?;
    let len = usize::try_from(len).map_err(|_| "APK signature field length overflow.".to_owned())?;
    let start = pos.checked_add(4).ok_or_else(|| "APK signature offset overflow.".to_owned())?;
    let end = start.checked_add(len).ok_or_else(|| "APK signature slice overflow.".to_owned())?;
    let slice = buf.get(start..end).ok_or_else(|| "APK signature field exceeds block bounds.".to_owned())?;
    *pos = end;
    Ok(slice)
}

fn take_u32(buf: &[u8], pos: &mut usize) -> Result<u32, String> {
    let val = read_u32_le(buf, *pos).ok_or_else(|| "Truncated u32 field in APK signature.".to_owned())?;
    *pos = pos.checked_add(4).ok_or_else(|| "APK signature offset overflow.".to_owned())?;
    Ok(val)
}

fn parse_zip_layout(file: &mut File) -> Result<ZipLayout, String> {
    let file_len = file.metadata().map_err(|err| format!("Cannot stat APK: {err}"))?.len();
    if file_len < 22 {
        return Err("File is too small to be a valid APK archive.".to_owned());
    }
    let tail_len = file_len.min(65_557);
    let tail_start = file_len - tail_len;
    file.seek(SeekFrom::Start(tail_start)).map_err(|err| format!("Cannot seek APK: {err}"))?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).map_err(|_| "APK tail length overflow.".to_owned())?];
    file.read_exact(&mut tail).map_err(|err| format!("Cannot read APK EOCD: {err}"))?;

    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&i| {
            tail.get(i..i + 4) == Some(&ZIP_EOCD_SIG)
                && read_u16_le(&tail, i + 20).is_some_and(|clen| i + 22 + usize::from(clen) == tail.len())
        })
        .ok_or_else(|| "Missing or malformed ZIP end-of-central-directory record.".to_owned())?;

    let cd_size_u32 = read_u32_le(&tail, eocd_rel + 12).ok_or_else(|| "Truncated EOCD cd_size.".to_owned())?;
    let cd_off_u32 = read_u32_le(&tail, eocd_rel + 16).ok_or_else(|| "Truncated EOCD cd_offset.".to_owned())?;
    if cd_size_u32 == u32::MAX || cd_off_u32 == u32::MAX {
        return Err("ZIP64 APK archives are not supported for signature verification.".to_owned());
    }
    let cd_size = u64::from(cd_size_u32);
    let cd_offset = u64::from(cd_off_u32);
    let eocd_offset = tail_start + u64::try_from(eocd_rel).map_err(|_| "EOCD offset overflow.".to_owned())?;
    if cd_offset.checked_add(cd_size) != Some(eocd_offset) {
        return Err("Invalid ZIP central directory layout (gap or overlap before EOCD).".to_owned());
    }
    Ok(ZipLayout { cd_offset, cd_size, eocd_offset, eocd_bytes: tail[eocd_rel..].to_vec() })
}

fn parse_sig_zip_entries(file: &mut File, layout: &ZipLayout) -> Result<Vec<SigZipEntry>, String> {
    if layout.cd_size > 32 * 1024 * 1024 {
        return Err("ZIP central directory exceeds safety limit.".to_owned());
    }
    file.seek(SeekFrom::Start(layout.cd_offset)).map_err(|err| format!("Cannot seek central directory: {err}"))?;
    let mut cd = vec![0_u8; usize::try_from(layout.cd_size).map_err(|_| "CD size overflow.".to_owned())?];
    file.read_exact(&mut cd).map_err(|err| format!("Cannot read central directory: {err}"))?;

    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pos = 0_usize;
    while pos + 46 <= cd.len() {
        if cd.get(pos..pos + 4) != Some(&ZIP_CD_SIG) {
            return Err("Corrupted ZIP central directory entry header.".to_owned());
        }
        let method = read_u16_le(&cd, pos + 10).ok_or_else(|| "Truncated CD method.".to_owned())?;
        let comp_size = u64::from(read_u32_le(&cd, pos + 20).ok_or_else(|| "Truncated CD comp_size.".to_owned())?);
        let uncomp_size = u64::from(read_u32_le(&cd, pos + 24).ok_or_else(|| "Truncated CD uncomp_size.".to_owned())?);
        let name_len = usize::from(read_u16_le(&cd, pos + 28).ok_or_else(|| "Truncated CD name_len.".to_owned())?);
        let extra_len = usize::from(read_u16_le(&cd, pos + 30).ok_or_else(|| "Truncated CD extra_len.".to_owned())?);
        let comment_len =
            usize::from(read_u16_le(&cd, pos + 32).ok_or_else(|| "Truncated CD comment_len.".to_owned())?);
        let local_off = u64::from(read_u32_le(&cd, pos + 42).ok_or_else(|| "Truncated CD local_off.".to_owned())?);
        let name_start = pos + 46;
        let name_bytes = cd.get(name_start..name_start + name_len).ok_or_else(|| "Truncated CD name.".to_owned())?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        if !seen.insert(name.clone()) {
            return Err(format!("APK archive contains duplicate ZIP entry '{name}'."));
        }
        entries.push(SigZipEntry {
            name,
            compression_method: method,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_off,
        });
        pos = name_start + name_len + extra_len + comment_len;
    }
    if pos != cd.len() {
        return Err("Trailing unparsed bytes in ZIP central directory.".to_owned());
    }
    Ok(entries)
}

fn sha256_bytes(data: &[u8]) -> Result<[u8; 32], String> {
    let hex = sha256_hex(data);
    let b = hex.as_bytes();
    if b.len() != 64 {
        return Err("Internal SHA-256 hex length mismatch.".to_owned());
    }
    let mut out = [0_u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(b[2 * i])?;
        let lo = hex_nibble(b[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Result<u8, String> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err("Invalid hex digit.".to_owned()),
    }
}

fn openssl_hash_bytes(alg_flag: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new(OPENSSL_BIN)
        .args(["dgst", alg_flag, "-binary"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Cannot launch OpenSSL for digest: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(data).map_err(|err| format!("OpenSSL digest write failed: {err}"))?;
    }
    let out = child.wait_with_output().map_err(|err| format!("OpenSSL digest wait failed: {err}"))?;
    if !out.status.success() || out.stdout.is_empty() {
        return Err(format!("OpenSSL {alg_flag} digest failed."));
    }
    Ok(out.stdout)
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0_usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            vals.push(0_u8);
            continue;
        }
        if pad > 0 {
            return Err("Invalid base64 padding.".to_owned());
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("Invalid base64 character.".to_owned()),
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) || pad > 2 {
        return Err("Malformed base64 length.".to_owned());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        let n = (u32::from(chunk[0]) << 18)
            | (u32::from(chunk[1]) << 12)
            | (u32::from(chunk[2]) << 6)
            | u32::from(chunk[3]);
        let bytes = n.to_be_bytes();
        out.push(bytes[1]);
        out.push(bytes[2]);
        out.push(bytes[3]);
    }
    for _ in 0..pad {
        out.pop();
    }
    Ok(out)
}

fn pem_blocks_to_der(pem: &str, label: &str) -> Result<Vec<Vec<u8>>, String> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut blocks = Vec::new();
    let mut in_block = false;
    let mut body = String::new();
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed == begin {
            in_block = true;
            body.clear();
        } else if trimmed == end && in_block {
            blocks.push(base64_decode(&body)?);
            in_block = false;
        } else if in_block {
            body.push_str(trimmed);
        }
    }
    Ok(blocks)
}

fn extract_cert_spki_pem_and_der(
    tmp: &ScopedTempDir,
    tag: &str,
    cert_der: &[u8],
) -> Result<(PathBuf, Vec<u8>), String> {
    let cert_path = tmp
        .write_unique_private_file(&format!("{tag}.cert.der"), cert_der)
        .map_err(|err| format!("Could not stage cert: {err}"))?;
    let out = Command::new(OPENSSL_BIN)
        .args(["x509", "-inform", "DER", "-in"])
        .arg(&cert_path)
        .args(["-pubkey", "-noout"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("Cannot run OpenSSL x509: {err}"))?;
    if !out.status.success() {
        return Err("APK signing certificate is not a valid X.509 DER certificate.".to_owned());
    }
    let pem = String::from_utf8(out.stdout).map_err(|_| "OpenSSL returned non-UTF-8 public key PEM.".to_owned())?;
    let ders = pem_blocks_to_der(&pem, "PUBLIC KEY")?;
    let spki_der = ders.into_iter().next().ok_or_else(|| "Certificate contained no public key.".to_owned())?;
    let pub_path = tmp
        .write_unique_private_file(&format!("{tag}.pub.pem"), pem.as_bytes())
        .map_err(|err| format!("Could not stage public key: {err}"))?;
    Ok((pub_path, spki_der))
}

fn alg_content_digest(alg_id: u32) -> Option<ContentDigestAlg> {
    match alg_id {
        SIG_RSA_PSS_SHA256 | SIG_RSA_PKCS1_SHA256 | SIG_ECDSA_SHA256 | SIG_DSA_SHA256 => {
            Some(ContentDigestAlg::ChunkedSha256)
        }
        SIG_RSA_PSS_SHA512 | SIG_RSA_PKCS1_SHA512 | SIG_ECDSA_SHA512 => Some(ContentDigestAlg::ChunkedSha512),
        SIG_VERITY_RSA_PKCS1_SHA256 | SIG_VERITY_ECDSA_SHA256 | SIG_VERITY_DSA_SHA256 => {
            Some(ContentDigestAlg::VeritySha256)
        }
        _ => None,
    }
}

fn verify_sig_with_pub_pem(
    tmp: &ScopedTempDir,
    tag: &str,
    pub_pem_path: &Path,
    alg_id: u32,
    signed_data: &[u8],
    signature: &[u8],
) -> Result<(), String> {
    let data_path = tmp
        .write_unique_private_file(&format!("{tag}.data"), signed_data)
        .map_err(|err| format!("Could not stage signed data: {err}"))?;
    let sig_path = tmp
        .write_unique_private_file(&format!("{tag}.sig"), signature)
        .map_err(|err| format!("Could not stage signature: {err}"))?;

    let mut cmd = Command::new(OPENSSL_BIN);
    cmd.arg("dgst");
    match alg_id {
        SIG_RSA_PSS_SHA256 => {
            cmd.args([
                "-sha256",
                "-sigopt",
                "rsa_padding_mode:pss",
                "-sigopt",
                "rsa_pss_saltlen:32",
                "-sigopt",
                "rsa_mgf1_md:sha256",
            ]);
        }
        SIG_RSA_PSS_SHA512 => {
            cmd.args([
                "-sha512",
                "-sigopt",
                "rsa_padding_mode:pss",
                "-sigopt",
                "rsa_pss_saltlen:64",
                "-sigopt",
                "rsa_mgf1_md:sha512",
            ]);
        }
        SIG_RSA_PKCS1_SHA256
        | SIG_ECDSA_SHA256
        | SIG_DSA_SHA256
        | SIG_VERITY_RSA_PKCS1_SHA256
        | SIG_VERITY_ECDSA_SHA256
        | SIG_VERITY_DSA_SHA256 => {
            cmd.arg("-sha256");
        }
        SIG_RSA_PKCS1_SHA512 | SIG_ECDSA_SHA512 => {
            cmd.arg("-sha512");
        }
        other => return Err(format!("Unsupported APK signature algorithm 0x{other:04x}.")),
    }
    let out = cmd
        .arg("-verify")
        .arg(pub_pem_path)
        .arg("-signature")
        .arg(&sig_path)
        .arg(&data_path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("Cannot run OpenSSL dgst -verify: {err}"))?;
    if !out.status.success() {
        return Err(format!("APK cryptographic signature verification failed (alg 0x{alg_id:04x})."));
    }
    Ok(())
}

fn build_patched_eocd(layout: &ZipLayout, sig_block_start: u64) -> Result<Vec<u8>, String> {
    let mut patched = layout.eocd_bytes.clone();
    if patched.len() < 20 {
        return Err("EOCD record truncated.".to_owned());
    }
    let patched_off =
        u32::try_from(sig_block_start).map_err(|_| "APK signing block offset exceeds 4 GiB.".to_owned())?;
    patched[16..20].copy_from_slice(&patched_off.to_le_bytes());
    Ok(patched)
}

fn compute_chunked_digest(
    file: &mut File,
    layout: &ZipLayout,
    sig_block_start: u64,
    is_sha512: bool,
) -> Result<Vec<u8>, String> {
    let patched_eocd = build_patched_eocd(layout, sig_block_start)?;
    let sec1_len = sig_block_start;
    let sec3_len = layout.eocd_offset.saturating_sub(layout.cd_offset);
    let sec4_len = u64::try_from(patched_eocd.len()).map_err(|_| "EOCD length overflow.".to_owned())?;
    let chunk_u64 = u64::try_from(CHUNK_SIZE_1MIB).map_err(|_| "Chunk size overflow.".to_owned())?;
    let total_chunks_u64 = sec1_len.div_ceil(chunk_u64) + sec3_len.div_ceil(chunk_u64) + sec4_len.div_ceil(chunk_u64);
    let total_chunks = u32::try_from(total_chunks_u64).map_err(|_| "APK chunk count overflow.".to_owned())?;

    let digest_len = if is_sha512 { 64 } else { 32 };
    let mut top = Vec::with_capacity(5 + usize::try_from(total_chunks).unwrap_or(0) * digest_len);
    top.push(0x5a);
    top.extend_from_slice(&total_chunks.to_le_bytes());

    let mut chunk_buf = vec![0_u8; 5 + CHUNK_SIZE_1MIB];
    let mut hash_chunk = |len: usize, buf: &mut [u8]| -> Result<(), String> {
        let len_u32 = u32::try_from(len).map_err(|_| "Chunk length overflow.".to_owned())?;
        buf[0] = 0xa5;
        buf[1..5].copy_from_slice(&len_u32.to_le_bytes());
        if is_sha512 {
            let d = openssl_hash_bytes("-sha512", &buf[..5 + len])?;
            top.extend_from_slice(&d);
        } else {
            let d = sha256_bytes(&buf[..5 + len])?;
            top.extend_from_slice(&d);
        }
        Ok(())
    };

    // Stream Section 1 `[0 .. sig_block_start]` and Section 3 `[cd_offset .. eocd_offset]`.
    for &(start, mut rem) in &[(0_u64, sec1_len), (layout.cd_offset, sec3_len)] {
        file.seek(SeekFrom::Start(start)).map_err(|err| format!("Cannot seek APK section: {err}"))?;
        while rem > 0 {
            let take = usize::try_from(rem.min(chunk_u64)).map_err(|_| "Chunk slice overflow.".to_owned())?;
            file.read_exact(&mut chunk_buf[5..5 + take]).map_err(|err| format!("Cannot read APK section: {err}"))?;
            hash_chunk(take, &mut chunk_buf)?;
            rem -= u64::try_from(take).map_err(|_| "Chunk arithmetic overflow.".to_owned())?;
        }
    }

    // Section 4: patched EOCD.
    let mut off = 0_usize;
    while off < patched_eocd.len() {
        let take = (patched_eocd.len() - off).min(CHUNK_SIZE_1MIB);
        chunk_buf[5..5 + take].copy_from_slice(&patched_eocd[off..off + take]);
        hash_chunk(take, &mut chunk_buf)?;
        off += take;
    }

    if is_sha512 { openssl_hash_bytes("-sha512", &top) } else { Ok(sha256_bytes(&top)?.to_vec()) }
}

fn compute_verity_digest(file: &mut File, layout: &ZipLayout, sig_block_start: u64) -> Result<Vec<u8>, String> {
    let patched_eocd = build_patched_eocd(layout, sig_block_start)?;
    let sec1_len = sig_block_start;
    let sec3_len = layout.eocd_offset.saturating_sub(layout.cd_offset);
    let sec4_len = u64::try_from(patched_eocd.len()).map_err(|_| "EOCD length overflow.".to_owned())?;
    let total_len = sec1_len
        .checked_add(sec3_len)
        .and_then(|v| v.checked_add(sec4_len))
        .ok_or_else(|| "APK verity length overflow.".to_owned())?;

    // Android APK Verity Merkle tree hashes every 4,096-byte block on every level prefixed with
    // an 8-byte zero salt (`VerityBuilder.DEFAULT_SALT = new byte[8]`).
    let mut level: Vec<u8> = Vec::new();
    let mut salted_block = [0_u8; VERITY_SALT_LEN + VERITY_CHUNK_SIZE];
    let mut filled = 0_usize;

    let mut feed = |mut bytes: &[u8]| -> Result<(), String> {
        while !bytes.is_empty() {
            let take = (VERITY_CHUNK_SIZE - filled).min(bytes.len());
            salted_block[VERITY_SALT_LEN + filled..VERITY_SALT_LEN + filled + take].copy_from_slice(&bytes[..take]);
            filled += take;
            bytes = &bytes[take..];
            if filled == VERITY_CHUNK_SIZE {
                level.extend_from_slice(&sha256_bytes(&salted_block)?);
                filled = 0;
            }
        }
        Ok(())
    };

    let mut io_buf = vec![0_u8; 64 * 1024];
    for &(start, mut rem) in &[(0_u64, sec1_len), (layout.cd_offset, sec3_len)] {
        file.seek(SeekFrom::Start(start)).map_err(|err| format!("Cannot seek APK section: {err}"))?;
        while rem > 0 {
            let take = usize::try_from(rem.min(io_buf.len() as u64)).map_err(|_| "Read slice overflow.".to_owned())?;
            file.read_exact(&mut io_buf[..take]).map_err(|err| format!("Cannot read APK section: {err}"))?;
            feed(&io_buf[..take])?;
            rem -= u64::try_from(take).map_err(|_| "Verity arithmetic overflow.".to_owned())?;
        }
    }
    feed(&patched_eocd)?;
    if filled > 0 {
        salted_block[VERITY_SALT_LEN + filled..].fill(0);
        level.extend_from_slice(&sha256_bytes(&salted_block)?);
    }
    if level.is_empty() {
        salted_block[VERITY_SALT_LEN..].fill(0);
        level.extend_from_slice(&sha256_bytes(&salted_block)?);
    }

    let mut salted_node = [0_u8; VERITY_SALT_LEN + VERITY_CHUNK_SIZE];
    while level.len() > 32 {
        let mut next = Vec::with_capacity(level.len().div_ceil(VERITY_CHUNK_SIZE) * 32);
        for chunk in level.chunks(VERITY_CHUNK_SIZE) {
            salted_node[VERITY_SALT_LEN..VERITY_SALT_LEN + chunk.len()].copy_from_slice(chunk);
            salted_node[VERITY_SALT_LEN + chunk.len()..].fill(0);
            next.extend_from_slice(&sha256_bytes(&salted_node)?);
        }
        level = next;
    }

    let mut out = Vec::with_capacity(40);
    out.extend_from_slice(&level);
    out.extend_from_slice(&total_len.to_le_bytes());
    Ok(out)
}

fn verify_v3_proof_of_rotation(
    tmp: &ScopedTempDir,
    attr_val: &[u8],
    leaf_cert_der: &[u8],
) -> Result<Vec<String>, String> {
    let mut pos = 0_usize;
    let levels_bytes = take_len_prefixed_u32(attr_val, &mut pos)?;
    let mut lpos = 0_usize;
    let mut prev_pub_pem: Option<PathBuf> = None;
    let mut prev_sig_alg: Option<u32> = None;
    let mut certs: Vec<Vec<u8>> = Vec::new();
    let mut idx = 0_usize;

    while lpos < levels_bytes.len() {
        let level = take_len_prefixed_u32(levels_bytes, &mut lpos)?;
        let mut p = 0_usize;
        let signed_data = take_len_prefixed_u32(level, &mut p)?;
        let _flags = take_u32(level, &mut p)?;
        let next_sig_alg = take_u32(level, &mut p)?;
        let signature = take_len_prefixed_u32(level, &mut p)?;

        let mut sd_pos = 0_usize;
        let encoded_cert = take_len_prefixed_u32(signed_data, &mut sd_pos)?;
        let orig_sig_alg = take_u32(signed_data, &mut sd_pos)?;

        if let (Some(prev_pem), Some(expected_alg)) = (&prev_pub_pem, prev_sig_alg) {
            if orig_sig_alg != expected_alg {
                return Err("APK v3 key rotation lineage algorithm mismatch.".to_owned());
            }
            verify_sig_with_pub_pem(tmp, &format!("por-{idx}"), prev_pem, orig_sig_alg, signed_data, signature)?;
        }

        let (cur_pem, _) = extract_cert_spki_pem_and_der(tmp, &format!("por-cert-{idx}"), encoded_cert)?;
        certs.push(encoded_cert.to_vec());
        prev_pub_pem = Some(cur_pem);
        prev_sig_alg = Some(next_sig_alg);
        idx += 1;
    }

    let last = certs.last().ok_or_else(|| "Empty APK v3 Proof-of-rotation lineage.".to_owned())?;
    if last.as_slice() != leaf_cert_der {
        return Err("APK v3 Proof-of-rotation terminal certificate does not match leaf signer.".to_owned());
    }
    let mut lineage = Vec::with_capacity(certs.len().saturating_sub(1));
    for prior in &certs[..certs.len() - 1] {
        lineage.push(sha256_hex(prior));
    }
    Ok(lineage)
}

#[allow(clippy::too_many_lines)] // full cryptographic v2/v3 signer block verification
fn verify_v2_or_v3_block(
    file: &mut File,
    layout: &ZipLayout,
    sig_block_start: u64,
    block_val: &[u8],
    is_v3: bool,
) -> Result<ApkSignatureInfo, String> {
    let tmp = ScopedTempDir::new()?;
    let mut pos = 0_usize;
    let signers_seq = take_len_prefixed_u32(block_val, &mut pos)?;
    if signers_seq.is_empty() {
        return Err("APK signature block contains no signers.".to_owned());
    }

    let mut raw_signers: Vec<&[u8]> = Vec::new();
    let mut spos = 0_usize;
    while spos < signers_seq.len() {
        raw_signers.push(take_len_prefixed_u32(signers_seq, &mut spos)?);
    }

    // For APK v3, select the single signer targeting TARGET_ANDROID_API (or highest max_sdk).
    let selected_signers: Vec<&[u8]> = if is_v3 {
        let mut parsed: Vec<(u32, u32, &[u8])> = Vec::with_capacity(raw_signers.len());
        for s in raw_signers {
            let mut sp = 0_usize;
            let _sd = take_len_prefixed_u32(s, &mut sp)?;
            let min_sdk = take_u32(s, &mut sp)?;
            let max_sdk = take_u32(s, &mut sp)?;
            parsed.push((min_sdk, max_sdk, s));
        }
        let chosen = parsed
            .iter()
            .find(|(min, max, _)| TARGET_ANDROID_API >= *min && TARGET_ANDROID_API <= *max)
            .or_else(|| parsed.iter().max_by_key(|(_, max, _)| *max))
            .ok_or_else(|| "APK v3 signature block contains no applicable signer.".to_owned())?;
        vec![chosen.2]
    } else {
        raw_signers
    };

    let mut computed_digests: BTreeMap<ContentDigestAlg, Vec<u8>> = BTreeMap::new();
    let mut fingerprints: Vec<String> = Vec::new();
    let mut lineage_fingerprints: Vec<String> = Vec::new();

    for (sidx, signer) in selected_signers.iter().enumerate() {
        let mut sp = 0_usize;
        let signed_data = take_len_prefixed_u32(signer, &mut sp)?;
        let outer_sdk_bounds =
            if is_v3 { Some((take_u32(signer, &mut sp)?, take_u32(signer, &mut sp)?)) } else { None };
        let signatures_seq = take_len_prefixed_u32(signer, &mut sp)?;
        let public_key_der = take_len_prefixed_u32(signer, &mut sp)?;

        // Parse signed_data: digests, certificates, (v3 min/max sdk), additional_attributes.
        let mut sd_pos = 0_usize;
        let digests_seq = take_len_prefixed_u32(signed_data, &mut sd_pos)?;
        let certs_seq = take_len_prefixed_u32(signed_data, &mut sd_pos)?;
        if let Some((outer_min, outer_max)) = outer_sdk_bounds {
            let inner_min = take_u32(signed_data, &mut sd_pos)?;
            let inner_max = take_u32(signed_data, &mut sd_pos)?;
            if outer_min != inner_min || outer_max != inner_max {
                return Err("APK v3 signer SDK bounds do not match signed_data.".to_owned());
            }
        }
        let attrs_seq = take_len_prefixed_u32(signed_data, &mut sd_pos)?;

        let mut cpos = 0_usize;
        let leaf_cert_der = take_len_prefixed_u32(certs_seq, &mut cpos)?;
        let (pub_pem_path, cert_spki_der) = extract_cert_spki_pem_and_der(&tmp, &format!("s{sidx}"), leaf_cert_der)?;
        if cert_spki_der != public_key_der {
            return Err("APK signing certificate public key does not match signer public key.".to_owned());
        }

        // Collect declared digests by algorithm ID.
        let mut declared_digests: BTreeMap<u32, &[u8]> = BTreeMap::new();
        let mut dpos = 0_usize;
        while dpos < digests_seq.len() {
            let entry = take_len_prefixed_u32(digests_seq, &mut dpos)?;
            let mut ep = 0_usize;
            let alg_id = take_u32(entry, &mut ep)?;
            let digest = take_len_prefixed_u32(entry, &mut ep)?;
            declared_digests.insert(alg_id, digest);
        }

        // Verify all supported signatures over signed_data AND their matching APK content digests.
        let mut verified_count = 0_usize;
        let mut sig_pos = 0_usize;
        let mut sig_idx = 0_usize;
        while sig_pos < signatures_seq.len() {
            let entry = take_len_prefixed_u32(signatures_seq, &mut sig_pos)?;
            let mut ep = 0_usize;
            let alg_id = take_u32(entry, &mut ep)?;
            let sig_bytes = take_len_prefixed_u32(entry, &mut ep)?;
            if let Some(digest_alg) = alg_content_digest(alg_id) {
                verify_sig_with_pub_pem(
                    &tmp,
                    &format!("s{sidx}-sig{sig_idx}"),
                    &pub_pem_path,
                    alg_id,
                    signed_data,
                    sig_bytes,
                )?;
                let expected = declared_digests
                    .get(&alg_id)
                    .copied()
                    .ok_or_else(|| format!("APK signed_data missing content digest for alg 0x{alg_id:04x}."))?;
                let actual = if let Some(cached) = computed_digests.get(&digest_alg) {
                    cached.clone()
                } else {
                    let computed = match digest_alg {
                        ContentDigestAlg::ChunkedSha256 => {
                            compute_chunked_digest(file, layout, sig_block_start, false)?
                        }
                        ContentDigestAlg::ChunkedSha512 => compute_chunked_digest(file, layout, sig_block_start, true)?,
                        ContentDigestAlg::VeritySha256 => compute_verity_digest(file, layout, sig_block_start)?,
                    };
                    computed_digests.insert(digest_alg, computed.clone());
                    computed
                };
                let digest_ok = if digest_alg == ContentDigestAlg::VeritySha256 && expected.len() == 32 {
                    actual.get(..32) == Some(expected)
                } else {
                    actual.as_slice() == expected
                };
                if !digest_ok {
                    return Err("APK content digest does not match cryptographic signature.".to_owned());
                }
                verified_count += 1;
            }
            sig_idx += 1;
        }
        if verified_count == 0 {
            return Err("APK signature block contains no supported signature algorithms.".to_owned());
        }

        // For v3, verify optional Proof-of-rotation lineage attribute.
        if is_v3 {
            let mut apos = 0_usize;
            while apos < attrs_seq.len() {
                let attr = take_len_prefixed_u32(attrs_seq, &mut apos)?;
                let mut ap = 0_usize;
                let attr_id = take_u32(attr, &mut ap)?;
                if attr_id == PROOF_OF_ROTATION_ATTR_ID {
                    let attr_val = &attr[ap..];
                    lineage_fingerprints = verify_v3_proof_of_rotation(&tmp, attr_val, leaf_cert_der)?;
                }
            }
        }

        fingerprints.push(sha256_hex(leaf_cert_der));
    }

    fingerprints.sort();
    fingerprints.dedup();
    Ok(ApkSignatureInfo {
        scheme: if is_v3 { ApkSignatureScheme::V3 } else { ApkSignatureScheme::V2 },
        fingerprints,
        lineage_fingerprints,
    })
}

fn read_sig_zip_entry(
    apk_path: &Path,
    file: &mut File,
    entry: &SigZipEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if entry.uncompressed_size > max_bytes as u64 {
        return Err(format!("ZIP entry '{}' exceeds maximum verifiable size.", entry.name));
    }
    if entry.compression_method == 0 {
        if entry.compressed_size > max_bytes as u64 {
            return Err(format!("ZIP entry '{}' exceeds maximum verifiable size.", entry.name));
        }
        file.seek(SeekFrom::Start(entry.local_header_offset))
            .map_err(|err| format!("Cannot seek entry '{}': {err}", entry.name))?;
        let mut lfh = [0_u8; 30];
        file.read_exact(&mut lfh).map_err(|err| format!("Cannot read LFH '{}': {err}", entry.name))?;
        if lfh[0..4] != ZIP_LFH_SIG {
            return Err(format!("Corrupted local file header for '{}'.", entry.name));
        }
        let name_len = usize::from(u16::from_le_bytes([lfh[26], lfh[27]]));
        let extra_len = u64::from(u16::from_le_bytes([lfh[28], lfh[29]]));
        let lfh_method = u16::from_le_bytes([lfh[8], lfh[9]]);
        if lfh_method != 0 {
            return Err(format!("Local header compression mismatch for '{}'.", entry.name));
        }
        let mut lfh_name = vec![0_u8; name_len];
        file.read_exact(&mut lfh_name).map_err(|err| format!("Cannot read LFH name '{}': {err}", entry.name))?;
        if lfh_name != entry.name.as_bytes() {
            return Err(format!("ZIP local header name mismatch for '{}'.", entry.name));
        }
        let data_off = entry.local_header_offset + 30 + u64::try_from(name_len).unwrap_or(0) + extra_len;
        file.seek(SeekFrom::Start(data_off)).map_err(|err| format!("Cannot seek data '{}': {err}", entry.name))?;
        let mut buf =
            vec![0_u8; usize::try_from(entry.compressed_size).map_err(|_| "Entry size overflow.".to_owned())?];
        file.read_exact(&mut buf).map_err(|err| format!("Cannot read entry '{}': {err}", entry.name))?;
        return Ok(buf);
    }
    crate::android::extract_zip_entry_bounded(apk_path, &entry.name, max_bytes)
}

struct ManifestSections<'a> {
    main_headers: BTreeMap<String, String>,
    main_raw: &'a [u8],
    entries: BTreeMap<String, (BTreeMap<String, String>, &'a [u8])>,
}

fn parse_jar_manifest_sections(raw: &[u8]) -> ManifestSections<'_> {
    let mut main_headers = BTreeMap::new();
    let mut main_raw: &[u8] = &[];
    let mut entries = BTreeMap::new();

    // Split raw bytes into blank-line-separated sections while retaining exact byte slices
    // (including the trailing blank-line separator as required by JAR .SF section hashing).
    let mut sections: Vec<&[u8]> = Vec::new();
    let mut start = 0_usize;
    let mut i = 0_usize;
    while i < raw.len() {
        let at_line_start = i == start || raw[i.saturating_sub(1)] == b'\n';
        let is_blank = at_line_start && (raw[i] == b'\n' || (raw[i] == b'\r' && raw.get(i + 1) == Some(&b'\n')));
        if is_blank {
            let nl = if raw[i] == b'\r' { 2 } else { 1 };
            if i > start {
                sections.push(&raw[start..i + nl]);
            }
            i += nl;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < raw.len() {
        sections.push(&raw[start..]);
    }

    for (idx, sec) in sections.into_iter().enumerate() {
        let text = String::from_utf8_lossy(sec);
        let mut unfolded: Vec<String> = Vec::new();
        for raw_line in text.lines() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                continue;
            }
            if let Some(cont) = line.strip_prefix(' ') {
                if let Some(last) = unfolded.last_mut() {
                    last.push_str(cont);
                }
            } else {
                unfolded.push(line.to_owned());
            }
        }
        let mut map = BTreeMap::new();
        for line in unfolded {
            if let Some((k, v)) = line.split_once(':') {
                map.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        if idx == 0 {
            main_headers = map;
            main_raw = sec;
        } else if let Some(name) = map.get("name").cloned() {
            entries.insert(name, (map, sec));
        }
    }

    ManifestSections { main_headers, main_raw, entries }
}

fn verify_jar_digest_header(headers: &BTreeMap<String, String>, suffix: &str, data: &[u8]) -> Result<bool, String> {
    let candidates = [
        (format!("sha-512-digest{suffix}"), "-sha512"),
        (format!("sha-384-digest{suffix}"), "-sha384"),
        (format!("sha-256-digest{suffix}"), "-sha256"),
        (format!("sha1-digest{suffix}"), "-sha1"),
        (format!("sha-1-digest{suffix}"), "-sha1"),
    ];
    let mut matched_any = false;
    for (key, alg_flag) in &candidates {
        if let Some(expected_b64) = headers.get(key) {
            let expected = base64_decode(expected_b64)?;
            let actual =
                if *alg_flag == "-sha256" { sha256_bytes(data)?.to_vec() } else { openssl_hash_bytes(alg_flag, data)? };
            if actual != expected {
                return Err(format!("JAR digest mismatch for '{key}'."));
            }
            matched_any = true;
        }
    }
    Ok(matched_any)
}

fn has_ext_ci(name: &str, exts: &[&str]) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn is_jar_signature_metadata(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if !upper.starts_with("META-INF/") {
        return false;
    }
    let rest = &upper["META-INF/".len()..];
    if rest.contains('/') {
        return false;
    }
    rest == "MANIFEST.MF" || has_ext_ci(rest, &["sf", "rsa", "dsa", "ec"]) || rest.starts_with("SIG-")
}

#[allow(clippy::too_many_lines)] // complete v1 JAR PKCS#7 + .SF + MANIFEST.MF + entry verifier
fn verify_v1_jar_signature(
    apk_path: &Path,
    file: &mut File,
    layout: &ZipLayout,
) -> Result<Option<ApkSignatureInfo>, String> {
    let entries = parse_sig_zip_entries(file, layout)?;
    let sig_blocks: Vec<&SigZipEntry> = entries
        .iter()
        .filter(|e| {
            let u = e.name.to_ascii_uppercase();
            u.starts_with("META-INF/")
                && u["META-INF/".len()..].find('/').is_none()
                && has_ext_ci(&e.name, &["rsa", "dsa", "ec"])
        })
        .collect();
    if sig_blocks.is_empty() {
        return Ok(None);
    }

    let manifest_entry = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case("META-INF/MANIFEST.MF"))
        .ok_or_else(|| "APK v1 signature is missing META-INF/MANIFEST.MF.".to_owned())?;
    let manifest_raw = read_sig_zip_entry(apk_path, file, manifest_entry, MAX_V1_META_ENTRY_BYTES)?;
    let manifest = parse_jar_manifest_sections(&manifest_raw);

    let tmp = ScopedTempDir::new()?;
    let mut fingerprints: Vec<String> = Vec::new();

    for (idx, sig_entry) in sig_blocks.iter().enumerate() {
        let Some((base, _)) = sig_entry.name.rsplit_once('.') else {
            return Err("Malformed APK v1 signature filename.".to_owned());
        };
        let sf_target = format!("{base}.SF");
        let sf_entry = entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(&sf_target))
            .ok_or_else(|| format!("APK v1 signature is missing matching '{sf_target}'."))?;

        let sig_bytes = read_sig_zip_entry(apk_path, file, sig_entry, MAX_V1_META_ENTRY_BYTES)?;
        let sf_bytes = read_sig_zip_entry(apk_path, file, sf_entry, MAX_V1_META_ENTRY_BYTES)?;
        let sf = parse_jar_manifest_sections(&sf_bytes);

        // Enforce Android's anti-downgrade header: reject stripped v2/v3 signatures.
        if let Some(apk_signed) = sf.main_headers.get("x-android-apk-signed") {
            for tok in apk_signed.split(',') {
                let t = tok.trim();
                if t == "2" || t == "3" {
                    return Err("APK signature downgrade detected (v2/v3 signature block was stripped).".to_owned());
                }
            }
        }

        // Verify PKCS#7 CMS detached signature over raw .SF bytes and extract the exact signer cert(s).
        let sig_path = tmp
            .write_unique_private_file(&format!("v1-{idx}.sig"), &sig_bytes)
            .map_err(|err| format!("Could not stage v1 sig: {err}"))?;
        let sf_path = tmp
            .write_unique_private_file(&format!("v1-{idx}.sf"), &sf_bytes)
            .map_err(|err| format!("Could not stage v1 .SF: {err}"))?;
        let signer_pem_path = tmp.allocate_output_path(&format!("v1-{idx}.signer.pem"))?;

        let out = Command::new(OPENSSL_BIN)
            .args(["cms", "-verify", "-binary", "-inform", "DER", "-in"])
            .arg(&sig_path)
            .arg("-content")
            .arg(&sf_path)
            .args(["-noverify", "-signer"])
            .arg(&signer_pem_path)
            .args(["-out", "/dev/null"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|err| format!("Cannot run OpenSSL cms -verify: {err}"))?;
        if !out.status.success() {
            return Err("APK v1 PKCS#7 signature verification failed.".to_owned());
        }

        // Verify .SF binds MANIFEST.MF (whole-manifest digest or main-attributes + every entry section).
        let whole_ok = verify_jar_digest_header(&sf.main_headers, "-manifest", &manifest_raw)?;
        if !whole_ok {
            let main_ok = verify_jar_digest_header(&sf.main_headers, "-manifest-main-attributes", manifest.main_raw)?;
            if !main_ok {
                return Err("APK v1 .SF file does not bind META-INF/MANIFEST.MF.".to_owned());
            }
            for (name, (_, sec_raw)) in &manifest.entries {
                let (sf_headers, _) =
                    sf.entries.get(name).ok_or_else(|| format!("APK v1 .SF missing entry digest for '{name}'."))?;
                if !verify_jar_digest_header(sf_headers, "", sec_raw)? {
                    return Err(format!("APK v1 .SF missing digest header for '{name}'."));
                }
            }
        }

        if !fs::symlink_metadata(&signer_pem_path).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
            return Err("Verified signer certificate output is not a regular file.".to_owned());
        }
        let signer_pem = fs::read_to_string(&signer_pem_path)
            .map_err(|err| format!("Could not read verified signer cert: {err}"))?;
        let cert_ders = pem_blocks_to_der(&signer_pem, "CERTIFICATE")?;
        if cert_ders.is_empty() {
            return Err("APK v1 signature produced no verified signer certificate.".to_owned());
        }
        for der in cert_ders {
            fingerprints.push(sha256_hex(&der));
        }
    }

    // Verify EVERY non-signature file entry in the APK against MANIFEST.MF under a cumulative budget.
    let mut remaining_budget = MAX_V1_TOTAL_BYTES;
    for entry in &entries {
        if entry.name.ends_with('/') || is_jar_signature_metadata(&entry.name) {
            continue;
        }
        let (headers, _) = manifest
            .entries
            .get(&entry.name)
            .ok_or_else(|| format!("APK entry '{}' is not covered by META-INF/MANIFEST.MF.", entry.name))?;
        let limit = MAX_V1_ENTRY_BYTES.min(remaining_budget);
        let content = read_sig_zip_entry(apk_path, file, entry, limit)?;
        remaining_budget = remaining_budget.saturating_sub(content.len());
        if !verify_jar_digest_header(headers, "", &content)? {
            return Err(format!("APK entry '{}' has no recognized digest in META-INF/MANIFEST.MF.", entry.name));
        }
    }

    fingerprints.sort();
    fingerprints.dedup();
    Ok(Some(ApkSignatureInfo { scheme: ApkSignatureScheme::V1, fingerprints, lineage_fingerprints: Vec::new() }))
}

/// Cryptographically verify an Android `.apk` file's signature (APK Signature Scheme v3, v2,
/// or v1 JAR fallback) and return its verified signing certificate SHA-256 fingerprint(s).
///
/// Returns:
/// - `Ok(Some(info))` when the APK carries a cryptographically valid v3, v2, or v1 signature.
/// - `Ok(None)` ONLY when the APK carries no signature block and no `META-INF/*.RSA|DSA|EC` files.
/// - `Err(reason)` when a signature is present but tampered, downgraded, corrupted, or unsupported.
///
/// # Errors
/// Returns an error if the archive cannot be read, is malformed, or fails cryptographic verification.
pub fn verify_apk_signature(apk_path: &Path) -> Result<Option<ApkSignatureInfo>, String> {
    let mut file = File::open(apk_path).map_err(|err| format!("Cannot open APK '{}': {err}", apk_path.display()))?;
    let layout = parse_zip_layout(&mut file)?;

    // Check for APK Signing Block immediately preceding the ZIP Central Directory.
    if layout.cd_offset >= 24 {
        let mut footer = [0_u8; 24];
        file.seek(SeekFrom::Start(layout.cd_offset - 24))
            .map_err(|err| format!("Cannot seek APK signing block footer: {err}"))?;
        file.read_exact(&mut footer).map_err(|err| format!("Cannot read APK signing block footer: {err}"))?;
        if &footer[8..24] == APK_SIG_BLOCK_MAGIC {
            let size_bottom = u64::from_le_bytes([
                footer[0], footer[1], footer[2], footer[3], footer[4], footer[5], footer[6], footer[7],
            ]);
            if !(24..=MAX_SIG_BLOCK_SIZE).contains(&size_bottom) || size_bottom + 8 > layout.cd_offset {
                return Err("Malformed APK Signing Block size.".to_owned());
            }
            let sig_block_start = layout.cd_offset - size_bottom - 8;
            file.seek(SeekFrom::Start(sig_block_start))
                .map_err(|err| format!("Cannot seek APK signing block start: {err}"))?;
            let total_size =
                usize::try_from(size_bottom + 8).map_err(|_| "APK Signing Block length overflow.".to_owned())?;
            let mut block = vec![0_u8; total_size];
            file.read_exact(&mut block).map_err(|err| format!("Cannot read APK Signing Block: {err}"))?;
            let size_top = read_u64_le(&block, 0).ok_or_else(|| "Truncated APK Signing Block header.".to_owned())?;
            if size_top != size_bottom {
                return Err("APK Signing Block top and bottom sizes do not match.".to_owned());
            }

            let mut v2_val: Option<&[u8]> = None;
            let mut v3_val: Option<&[u8]> = None;
            let mut pos = 8_usize;
            let pairs_end = block.len() - 24;
            while pos + 12 <= pairs_end {
                let pair_len = usize::try_from(read_u64_le(&block, pos).unwrap_or(0))
                    .map_err(|_| "Pair len overflow.".to_owned())?;
                if pair_len < 4 || pos + 8 + pair_len > pairs_end {
                    return Err("Malformed ID-value pair inside APK Signing Block.".to_owned());
                }
                let id = read_u32_le(&block, pos + 8).ok_or_else(|| "Truncated pair ID.".to_owned())?;
                let val = &block[pos + 12..pos + 8 + pair_len];
                if id == APK_SIG_SCHEME_V2_ID {
                    if v2_val.is_some() {
                        return Err("Duplicate APK Signature Scheme v2 block.".to_owned());
                    }
                    v2_val = Some(val);
                } else if id == APK_SIG_SCHEME_V3_ID {
                    if v3_val.is_some() {
                        return Err("Duplicate APK Signature Scheme v3 block.".to_owned());
                    }
                    v3_val = Some(val);
                }
                pos += 8 + pair_len;
            }

            // Never fall back to v1 if v3 or v2 is present and fails verification.
            if let Some(v3) = v3_val {
                return verify_v2_or_v3_block(&mut file, &layout, sig_block_start, v3, true).map(Some);
            }
            if let Some(v2) = v2_val {
                return verify_v2_or_v3_block(&mut file, &layout, sig_block_start, v2, false).map(Some);
            }
        }
    }

    // Fallback to APK Signature Scheme v1 (JAR PKCS#7) only when no v2/v3 block is present.
    verify_v1_jar_signature(apk_path, &mut file, &layout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in files {
            let local_off = u32::try_from(out.len()).unwrap();
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).unwrap();
            let data_len = u32::try_from(data.len()).unwrap();
            out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            out.extend_from_slice(&20_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(&0_u32.to_le_bytes());
            out.extend_from_slice(&data_len.to_le_bytes());
            out.extend_from_slice(&data_len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&20_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&data_len.to_le_bytes());
            central.extend_from_slice(&data_len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u16.to_le_bytes());
            central.extend_from_slice(&0_u32.to_le_bytes());
            central.extend_from_slice(&local_off.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_off = u32::try_from(out.len()).unwrap();
        let cd_size = u32::try_from(central.len()).unwrap();
        let count = u16::try_from(files.len()).unwrap();
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    fn lp32(data: &[u8]) -> Vec<u8> {
        let mut v = Vec::with_capacity(4 + data.len());
        v.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    fn generate_test_key_and_cert(dir: &Path, name: &str) -> (PathBuf, Vec<u8>, Vec<u8>) {
        let key_path = dir.join(format!("{name}.key"));
        let cert_path = dir.join(format!("{name}.der"));
        let st1 = Command::new(OPENSSL_BIN)
            .args(["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out"])
            .arg(&key_path)
            .stderr(Stdio::null())
            .status()
            .expect("genpkey");
        assert!(st1.success());
        let st2 = Command::new(OPENSSL_BIN)
            .args(["req", "-new", "-x509", "-key"])
            .arg(&key_path)
            .args(["-subj", &format!("/CN={name}"), "-days", "1", "-outform", "DER", "-out"])
            .arg(&cert_path)
            .stderr(Stdio::null())
            .status()
            .expect("req x509");
        assert!(st2.success());
        let cert_der = fs::read(&cert_path).expect("read cert");
        let pub_out = Command::new(OPENSSL_BIN)
            .args(["x509", "-inform", "DER", "-in"])
            .arg(&cert_path)
            .args(["-pubkey", "-noout"])
            .output()
            .expect("x509 pubkey");
        assert!(pub_out.status.success());
        let spki_der = pem_blocks_to_der(&String::from_utf8(pub_out.stdout).unwrap(), "PUBLIC KEY")
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        (key_path, cert_der, spki_der)
    }

    /// Sign a ZIP byte buffer with a real APK Signature Scheme v2 (`0x7109871a`) block using `key_path`.
    fn sign_apk_v2(dir: &Path, zip_bytes: &[u8], key_path: &Path, cert_der: &[u8], spki_der: &[u8]) -> Vec<u8> {
        let eocd_off = zip_bytes.len() - 22;
        let cd_size = usize::try_from(read_u32_le(zip_bytes, eocd_off + 12).unwrap()).unwrap();
        let cd_off = usize::try_from(read_u32_le(zip_bytes, eocd_off + 16).unwrap()).unwrap();
        let sec1 = &zip_bytes[..cd_off];
        let sec3 = &zip_bytes[cd_off..eocd_off];
        let mut sec4 = zip_bytes[eocd_off..].to_vec();
        // Patch EOCD cd_offset to sig_block_start (= original cd_off).
        sec4[16..20].copy_from_slice(&u32::try_from(cd_off).unwrap().to_le_bytes());

        // Compute real chunked SHA-256 digest over S1, S3, S4.
        let mut top = Vec::new();
        let mut chunk_count = 0_u32;
        let mut chunk_digests = Vec::new();
        for sec in [sec1, sec3, sec4.as_slice()] {
            for ch in sec.chunks(CHUNK_SIZE_1MIB) {
                let mut buf = Vec::with_capacity(5 + ch.len());
                buf.push(0xa5);
                buf.extend_from_slice(&u32::try_from(ch.len()).unwrap().to_le_bytes());
                buf.extend_from_slice(ch);
                chunk_digests.extend_from_slice(&sha256_bytes(&buf).unwrap());
                chunk_count += 1;
            }
        }
        top.push(0x5a);
        top.extend_from_slice(&chunk_count.to_le_bytes());
        top.extend_from_slice(&chunk_digests);
        let root_digest = sha256_bytes(&top).unwrap();

        let mut digest_entry = Vec::new();
        digest_entry.extend_from_slice(&SIG_RSA_PKCS1_SHA256.to_le_bytes());
        digest_entry.extend_from_slice(&lp32(&root_digest));
        let digests_seq = lp32(&lp32(&digest_entry));
        let certs_seq = lp32(&lp32(cert_der));
        let attrs_seq = lp32(&[]);

        let mut signed_data = Vec::new();
        signed_data.extend_from_slice(&digests_seq);
        signed_data.extend_from_slice(&certs_seq);
        signed_data.extend_from_slice(&attrs_seq);

        let sd_path = dir.join("signed_data.bin");
        let sig_path = dir.join("signed_data.sig");
        fs::write(&sd_path, &signed_data).unwrap();
        let st = Command::new(OPENSSL_BIN)
            .args(["dgst", "-sha256", "-sign"])
            .arg(key_path)
            .arg("-out")
            .arg(&sig_path)
            .arg(&sd_path)
            .status()
            .expect("sign");
        assert!(st.success());
        let sig_bytes = fs::read(&sig_path).unwrap();

        let mut sig_entry = Vec::new();
        sig_entry.extend_from_slice(&SIG_RSA_PKCS1_SHA256.to_le_bytes());
        sig_entry.extend_from_slice(&lp32(&sig_bytes));
        let sigs_seq = lp32(&lp32(&sig_entry));

        let mut signer = Vec::new();
        signer.extend_from_slice(&lp32(&signed_data));
        signer.extend_from_slice(&sigs_seq);
        signer.extend_from_slice(&lp32(spki_der));
        let v2_val = lp32(&lp32(&signer));

        let pair_len = u64::try_from(4 + v2_val.len()).unwrap();
        let block_body_len = 8 + 4 + v2_val.len() + 24;
        let mut sig_block = Vec::with_capacity(8 + block_body_len);
        sig_block.extend_from_slice(&u64::try_from(block_body_len).unwrap().to_le_bytes());
        sig_block.extend_from_slice(&pair_len.to_le_bytes());
        sig_block.extend_from_slice(&APK_SIG_SCHEME_V2_ID.to_le_bytes());
        sig_block.extend_from_slice(&v2_val);
        sig_block.extend_from_slice(&u64::try_from(block_body_len).unwrap().to_le_bytes());
        sig_block.extend_from_slice(APK_SIG_BLOCK_MAGIC);

        let new_cd_off = u32::try_from(cd_off + sig_block.len()).unwrap();
        let mut final_eocd = zip_bytes[eocd_off..].to_vec();
        final_eocd[12..16].copy_from_slice(&u32::try_from(cd_size).unwrap().to_le_bytes());
        final_eocd[16..20].copy_from_slice(&new_cd_off.to_le_bytes());

        let mut out = Vec::with_capacity(zip_bytes.len() + sig_block.len());
        out.extend_from_slice(sec1);
        out.extend_from_slice(&sig_block);
        out.extend_from_slice(sec3);
        out.extend_from_slice(&final_eocd);
        out
    }

    #[test]
    fn verifies_v2_signature_rejects_tampering_and_detects_unsigned() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let unsigned_zip = build_stored_zip(&[("AndroidManifest.xml", b"manifest"), ("classes.dex", b"dex")]);
        let unsigned_path = tmp.path().join("unsigned.apk");
        fs::write(&unsigned_path, &unsigned_zip).unwrap();
        assert_eq!(verify_apk_signature(&unsigned_path).expect("unsigned check"), None);

        let (key_a, cert_a, spki_a) = generate_test_key_and_cert(tmp.path(), "signerA");
        let (key_b, cert_b, spki_b) = generate_test_key_and_cert(tmp.path(), "signerB");

        let signed_a = sign_apk_v2(tmp.path(), &unsigned_zip, &key_a, &cert_a, &spki_a);
        let path_a = tmp.path().join("signed-a.apk");
        fs::write(&path_a, &signed_a).unwrap();
        let info_a = verify_apk_signature(&path_a).expect("verify A").expect("some A");
        assert_eq!(info_a.scheme, ApkSignatureScheme::V2);
        assert_eq!(info_a.fingerprints, vec![sha256_hex(&cert_a)]);

        // Same signer on updated APK is compatible; different signer is rejected.
        let zip_v2 = build_stored_zip(&[("AndroidManifest.xml", b"manifest-v2"), ("classes.dex", b"dex-v2")]);
        let signed_a2 = sign_apk_v2(tmp.path(), &zip_v2, &key_a, &cert_a, &spki_a);
        let path_a2 = tmp.path().join("signed-a2.apk");
        fs::write(&path_a2, &signed_a2).unwrap();
        let info_a2 = verify_apk_signature(&path_a2).expect("verify A2").expect("some A2");
        assert!(info_a2.is_compatible_update_for(&info_a));

        let signed_b = sign_apk_v2(tmp.path(), &zip_v2, &key_b, &cert_b, &spki_b);
        let path_b = tmp.path().join("signed-b.apk");
        fs::write(&path_b, &signed_b).unwrap();
        let info_b = verify_apk_signature(&path_b).expect("verify B").expect("some B");
        assert!(!info_b.is_compatible_update_for(&info_a));
        assert!(!info_b.matches_split_for(&info_a));

        // Flip 1 byte in classes.dex inside signed_a -> cryptographic verification MUST fail.
        let mut tampered = signed_a;
        let idx = tampered.windows(3).position(|w| w == b"dex").expect("find dex");
        tampered[idx] ^= 0xff;
        let tampered_path = tmp.path().join("tampered.apk");
        fs::write(&tampered_path, &tampered).unwrap();
        assert!(verify_apk_signature(&tampered_path).is_err(), "tampered APK must fail signature verification");
    }

    #[test]
    fn lineage_allows_v3_key_rotation_only_when_prior_cert_present() {
        let old = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V2,
            fingerprints: vec!["aaa".to_owned()],
            lineage_fingerprints: Vec::new(),
        };
        let rotated = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V3,
            fingerprints: vec!["bbb".to_owned()],
            lineage_fingerprints: vec!["aaa".to_owned()],
        };
        let unrelated = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V3,
            fingerprints: vec!["ccc".to_owned()],
            lineage_fingerprints: vec!["ddd".to_owned()],
        };
        assert!(rotated.is_compatible_update_for(&old));
        assert!(!unrelated.is_compatible_update_for(&old));
    }

    fn base64_encode(data: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
        for chunk in data.chunks(3) {
            let b0 = u32::from(chunk[0]);
            let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
            let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
            out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
        }
        out
    }

    #[test]
    fn verifies_v1_jar_signature_and_rejects_downgrade_or_unsigned_entry() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (key_path, cert_der, _) = generate_test_key_and_cert(tmp.path(), "v1signer");
        let cert_pem_path = tmp.path().join("v1signer.pem");
        let st = Command::new(OPENSSL_BIN)
            .args(["x509", "-inform", "DER", "-in"])
            .arg(tmp.path().join("v1signer.der"))
            .args(["-outform", "PEM", "-out"])
            .arg(&cert_pem_path)
            .status()
            .expect("der to pem");
        assert!(st.success());

        let dex_bytes = b"dex-v1-payload";
        let dex_b64 = base64_encode(&sha256_bytes(dex_bytes).unwrap());
        let manifest = format!("Manifest-Version: 1.0\r\n\r\nName: classes.dex\r\nSHA-256-Digest: {dex_b64}\r\n\r\n");
        let mf_b64 = base64_encode(&sha256_bytes(manifest.as_bytes()).unwrap());
        let sf = format!("Signature-Version: 1.0\r\nSHA-256-Digest-Manifest: {mf_b64}\r\n\r\n");

        let sf_path = tmp.path().join("CERT.SF");
        let rsa_path = tmp.path().join("CERT.RSA");
        fs::write(&sf_path, sf.as_bytes()).unwrap();
        let st_cms = Command::new(OPENSSL_BIN)
            .args(["cms", "-sign", "-binary", "-in"])
            .arg(&sf_path)
            .args(["-signer"])
            .arg(&cert_pem_path)
            .args(["-inkey"])
            .arg(&key_path)
            .args(["-outform", "DER", "-out"])
            .arg(&rsa_path)
            .args(["-noattr"])
            .status()
            .expect("cms sign");
        assert!(st_cms.success());
        let rsa_bytes = fs::read(&rsa_path).unwrap();

        let v1_zip = build_stored_zip(&[
            ("classes.dex", dex_bytes),
            ("META-INF/MANIFEST.MF", manifest.as_bytes()),
            ("META-INF/CERT.SF", sf.as_bytes()),
            ("META-INF/CERT.RSA", &rsa_bytes),
        ]);
        let v1_path = tmp.path().join("v1-valid.apk");
        fs::write(&v1_path, &v1_zip).unwrap();
        let verified = verify_apk_signature(&v1_path).expect("v1 verify").expect("v1 some");
        assert_eq!(verified.scheme, ApkSignatureScheme::V1);
        assert_eq!(verified.fingerprints, vec![sha256_hex(&cert_der)]);

        // Adding an unsigned file outside META-INF MUST fail verification.
        let sneak_zip = build_stored_zip(&[
            ("classes.dex", dex_bytes),
            ("evil.so", b"ELF"),
            ("META-INF/MANIFEST.MF", manifest.as_bytes()),
            ("META-INF/CERT.SF", sf.as_bytes()),
            ("META-INF/CERT.RSA", &rsa_bytes),
        ]);
        let sneak_path = tmp.path().join("v1-sneak.apk");
        fs::write(&sneak_path, &sneak_zip).unwrap();
        assert!(verify_apk_signature(&sneak_path).is_err());

        // Stripped v2 signature indicated by X-Android-APK-Signed: 2 MUST fail verification.
        let sf_downgrade =
            format!("Signature-Version: 1.0\r\nX-Android-APK-Signed: 2\r\nSHA-256-Digest-Manifest: {mf_b64}\r\n\r\n");
        let sf_dg_path = tmp.path().join("DG.SF");
        let rsa_dg_path = tmp.path().join("DG.RSA");
        fs::write(&sf_dg_path, sf_downgrade.as_bytes()).unwrap();
        let st_dg = Command::new(OPENSSL_BIN)
            .args(["cms", "-sign", "-binary", "-in"])
            .arg(&sf_dg_path)
            .args(["-signer"])
            .arg(&cert_pem_path)
            .args(["-inkey"])
            .arg(&key_path)
            .args(["-outform", "DER", "-out"])
            .arg(&rsa_dg_path)
            .args(["-noattr"])
            .status()
            .expect("cms sign dg");
        assert!(st_dg.success());
        let dg_zip = build_stored_zip(&[
            ("classes.dex", dex_bytes),
            ("META-INF/MANIFEST.MF", manifest.as_bytes()),
            ("META-INF/CERT.SF", sf_downgrade.as_bytes()),
            ("META-INF/CERT.RSA", &fs::read(&rsa_dg_path).unwrap()),
        ]);
        let dg_path = tmp.path().join("v1-downgrade.apk");
        fs::write(&dg_path, &dg_zip).unwrap();
        assert!(verify_apk_signature(&dg_path).is_err());
    }

    #[test]
    fn portal_signer_digest_handles_single_lineage_multi_and_empty_signers() {
        let empty = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V3,
            fingerprints: Vec::new(),
            lineage_fingerprints: Vec::new(),
        };
        assert_eq!(empty.portal_signer_digest(), None);
        assert!(!empty.matches_split_for(&empty));
        assert!(!empty.is_compatible_update_for(&empty));

        let cert_a = "AA".repeat(32);
        let cert_b = "bb".repeat(32);
        let single = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V2,
            fingerprints: vec![cert_a.clone()],
            lineage_fingerprints: Vec::new(),
        };
        assert_eq!(single.portal_signer_digest(), Some(cert_a.to_ascii_lowercase()));
        assert!(single.matches_split_for(&single));

        // APK v3 key rotation MUST bind to the current active leaf certificate (`cert_b`), never
        // the retired root (`cert_a`), so a compromised retired key cannot reclaim portal grants.
        let rotated = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V3,
            fingerprints: vec![cert_b.clone()],
            lineage_fingerprints: vec![cert_a.clone()],
        };
        assert_eq!(rotated.portal_signer_digest(), Some(cert_b.to_ascii_lowercase()));
        assert_ne!(rotated.portal_signer_digest(), single.portal_signer_digest());
        assert!(rotated.is_compatible_update_for(&single));
        assert!(!single.is_compatible_update_for(&rotated));

        // Multi-signer packages hash the sorted signer set deterministically.
        let multi = ApkSignatureInfo {
            scheme: ApkSignatureScheme::V2,
            fingerprints: vec![cert_a.to_ascii_lowercase(), cert_b.clone()],
            lineage_fingerprints: Vec::new(),
        };
        let expected_multi = sha256_hex(format!("{},{cert_b}", cert_a.to_ascii_lowercase()).as_bytes());
        assert_eq!(multi.portal_signer_digest(), Some(expected_multi));
        assert!(!multi.matches_split_for(&single));
    }

    #[test]
    fn read_sig_zip_entry_enforces_streaming_cap_even_with_spoofed_cd_size() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let payload_path = tmp.path().join("classes.dex");
        fs::write(&payload_path, vec![0_u8; 256 * 1024]).expect("write compressible payload");
        let zip_path = tmp.path().join("v1-bomb.apk");
        let st = Command::new("/usr/bin/bsdtar")
            .args(["--format", "zip", "-cf"])
            .arg(&zip_path)
            .arg("-C")
            .arg(tmp.path())
            .arg("classes.dex")
            .status()
            .expect("create zip");
        assert!(st.success());

        let mut file = File::open(&zip_path).expect("open zip");
        let layout = parse_zip_layout(&mut file).expect("layout");
        let mut entries = parse_sig_zip_entries(&mut file, &layout).expect("entries");
        let entry = &mut entries[0];
        // Simulate an attacker spoofing central-directory uncompressed_size below the cap.
        entry.uncompressed_size = 64;
        let err = read_sig_zip_entry(&zip_path, &mut file, entry, 4096)
            .expect_err("streaming extractor must abort deflated bomb");
        assert!(err.contains("exceeds maximum allowed size"), "unexpected error: {err}");
    }

    #[test]
    fn scoped_temp_dir_creates_atomic_private_dir_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt as _;

        let parent = tempfile::tempdir().expect("parent tempdir");
        let td = ScopedTempDir::new_in(parent.path()).expect("atomic temp dir");
        let dir_meta = fs::symlink_metadata(&td.path).expect("meta");
        assert!(dir_meta.is_dir() && !dir_meta.file_type().is_symlink());
        assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700, "temp dir must be mode 0700");

        let ok_file = td.write_private_file("v1-0.sf", b"safe-sf").expect("write private file");
        let file_meta = fs::symlink_metadata(&ok_file).expect("file meta");
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600, "staged file must be mode 0600");

        // Pre-planted symlink inside temp dir MUST be rejected atomically without touching the target.
        let victim = parent.path().join("victim-bashrc");
        fs::write(&victim, b"original-bashrc").expect("write victim");
        std::os::unix::fs::symlink(&victim, td.path.join("raced.sf")).expect("plant symlink");
        assert!(
            td.write_private_file("raced.sf", b"evil-payload").is_err(),
            "create_new(true) must never follow a symlink"
        );
        assert_eq!(fs::read(&victim).expect("victim intact"), b"original-bashrc");

        let saved_path = td.path.clone();
        drop(td);
        assert!(!saved_path.exists(), "ScopedTempDir drop must clean up private directory");
    }

    fn sign_apk_v2_verity(
        tmp_dir: &Path,
        unsigned_zip: &[u8],
        key_path: &Path,
        cert_der: &[u8],
        spki_der: &[u8],
    ) -> Vec<u8> {
        let cd_pos = unsigned_zip.windows(4).position(|w| w == ZIP_CD_SIG).expect("cd");
        let eocd_pos = unsigned_zip.windows(4).rposition(|w| w == ZIP_EOCD_SIG).expect("eocd");
        let sec1 = &unsigned_zip[..cd_pos];
        let sec3 = &unsigned_zip[cd_pos..eocd_pos];
        let sec4 = &unsigned_zip[eocd_pos..];

        // Independent reference implementation of Android's 8-byte zero-salted Verity Merkle tree.
        let mut raw = Vec::with_capacity(sec1.len() + sec3.len() + sec4.len());
        raw.extend_from_slice(sec1);
        raw.extend_from_slice(sec3);
        raw.extend_from_slice(sec4);
        let total_len = raw.len() as u64;

        let hash_salted_page = |chunk: &[u8]| -> [u8; 32] {
            let mut page = [0_u8; VERITY_SALT_LEN + VERITY_CHUNK_SIZE];
            page[VERITY_SALT_LEN..VERITY_SALT_LEN + chunk.len()].copy_from_slice(chunk);
            sha256_bytes(&page).expect("sha256")
        };

        let mut level: Vec<u8> = Vec::new();
        for chunk in raw.chunks(VERITY_CHUNK_SIZE) {
            level.extend_from_slice(&hash_salted_page(chunk));
        }
        while level.len() > 32 {
            let mut next = Vec::new();
            for chunk in level.chunks(VERITY_CHUNK_SIZE) {
                next.extend_from_slice(&hash_salted_page(chunk));
            }
            level = next;
        }
        let mut verity_digest = Vec::with_capacity(40);
        verity_digest.extend_from_slice(&level);
        verity_digest.extend_from_slice(&total_len.to_le_bytes());

        let put_len_prefixed = |out: &mut Vec<u8>, data: &[u8]| {
            out.extend_from_slice(&u32::try_from(data.len()).expect("len").to_le_bytes());
            out.extend_from_slice(data);
        };

        let mut digest_entry = Vec::new();
        digest_entry.extend_from_slice(&SIG_VERITY_RSA_PKCS1_SHA256.to_le_bytes());
        put_len_prefixed(&mut digest_entry, &verity_digest);
        let mut digests_seq = Vec::new();
        put_len_prefixed(&mut digests_seq, &digest_entry);

        let mut certs_seq = Vec::new();
        put_len_prefixed(&mut certs_seq, cert_der);

        let mut signed_data = Vec::new();
        put_len_prefixed(&mut signed_data, &digests_seq);
        put_len_prefixed(&mut signed_data, &certs_seq);
        put_len_prefixed(&mut signed_data, &[]);

        let sd_path = tmp_dir.join("verity-sd.bin");
        let sig_path = tmp_dir.join("verity-sd.sig");
        fs::write(&sd_path, &signed_data).expect("write sd");
        let st = Command::new(OPENSSL_BIN)
            .args(["dgst", "-sha256", "-sign"])
            .arg(key_path)
            .args(["-out"])
            .arg(&sig_path)
            .arg(&sd_path)
            .status()
            .expect("sign verity");
        assert!(st.success());
        let sig_bytes = fs::read(&sig_path).expect("read verity sig");

        let mut sig_entry = Vec::new();
        sig_entry.extend_from_slice(&SIG_VERITY_RSA_PKCS1_SHA256.to_le_bytes());
        put_len_prefixed(&mut sig_entry, &sig_bytes);
        let mut sigs_seq = Vec::new();
        put_len_prefixed(&mut sigs_seq, &sig_entry);

        let mut signer = Vec::new();
        put_len_prefixed(&mut signer, &signed_data);
        put_len_prefixed(&mut signer, &sigs_seq);
        put_len_prefixed(&mut signer, spki_der);

        let mut signers_seq = Vec::new();
        put_len_prefixed(&mut signers_seq, &signer);
        let mut scheme_v2 = Vec::new();
        put_len_prefixed(&mut scheme_v2, &signers_seq);

        let pair_len = 4_u64 + scheme_v2.len() as u64;
        let mut pairs = Vec::new();
        pairs.extend_from_slice(&pair_len.to_le_bytes());
        pairs.extend_from_slice(&APK_SIG_SCHEME_V2_ID.to_le_bytes());
        pairs.extend_from_slice(&scheme_v2);

        let block_size = pairs.len() as u64 + 8 + 16;
        let mut sig_block = Vec::new();
        sig_block.extend_from_slice(&block_size.to_le_bytes());
        sig_block.extend_from_slice(&pairs);
        sig_block.extend_from_slice(&block_size.to_le_bytes());
        sig_block.extend_from_slice(APK_SIG_BLOCK_MAGIC);

        let new_cd_off = u32::try_from(sec1.len() + sig_block.len()).expect("cd off");
        let mut new_eocd = sec4.to_vec();
        new_eocd[16..20].copy_from_slice(&new_cd_off.to_le_bytes());

        let mut out = Vec::with_capacity(unsigned_zip.len() + sig_block.len());
        out.extend_from_slice(sec1);
        out.extend_from_slice(&sig_block);
        out.extend_from_slice(sec3);
        out.extend_from_slice(&new_eocd);
        out
    }

    #[test]
    fn apk_v2_verity_salted_merkle_signature_verifies_single_and_multilevel_trees() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (key, cert_der, spki_der) = generate_test_key_and_cert(tmp.path(), "veritySigner");
        let expected_fp = sha256_hex(&cert_der);

        // 1. Small single-level Verity tree (< 4 KiB).
        let small_zip = build_stored_zip(&[("classes.dex", b"verity-small-payload")]);
        let small_signed = sign_apk_v2_verity(tmp.path(), &small_zip, &key, &cert_der, &spki_der);
        let small_path = tmp.path().join("verity-small.apk");
        fs::write(&small_path, &small_signed).expect("write small verity apk");
        let small_info = verify_apk_signature(&small_path).expect("verify small verity").expect("sig present");
        assert_eq!(small_info.scheme, ApkSignatureScheme::V2);
        assert_eq!(small_info.fingerprints, vec![expected_fp.clone()]);

        // 2. Multi-level Verity tree (> 512 KiB so level-0 exceeds 4,096 bytes / 128 leaf hashes).
        let large_payload: Vec<u8> = (0..(600 * 1024)).map(|i| u8::try_from(i % 251).unwrap()).collect();
        let large_zip = build_stored_zip(&[("classes.dex", &large_payload)]);
        let large_signed = sign_apk_v2_verity(tmp.path(), &large_zip, &key, &cert_der, &spki_der);
        let large_path = tmp.path().join("verity-large.apk");
        fs::write(&large_path, &large_signed).expect("write large verity apk");
        let large_info = verify_apk_signature(&large_path).expect("verify large verity").expect("sig present");
        assert_eq!(large_info.scheme, ApkSignatureScheme::V2);
        assert_eq!(large_info.fingerprints, vec![expected_fp]);

        // 3. Flipping 1 byte inside the multi-level payload MUST fail Verity verification.
        let mut tampered = large_signed;
        tampered[200_000] ^= 0x01;
        let tampered_path = tmp.path().join("verity-tampered.apk");
        fs::write(&tampered_path, &tampered).expect("write tampered verity apk");
        assert!(verify_apk_signature(&tampered_path).is_err(), "tampered Verity APK must be rejected");
    }
}
