// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS signed F-Droid & `IzzyOnDroid` CLI package manager (`fdroid`, `#186`).
//!
//! Cryptographically verifies every repository's `entry.jar` PKCS#7 CMS signature against the
//! repository's single pinned X.509 SHA-256 certificate (`-binary -nointern -certfile`), enforces
//! strong CMS digests (`SHA-256`/`SHA-384`/`SHA-512`), certificate validity windows, pure-Rust
//! ZIP structure checks before reading any entry, `MANIFEST.MF` & `*.SF` SHA-256 digests,
//! monotonic `entry.timestamp` anti-rollback state, `index-v2.json` SHA-256 on every load,
//! downloaded `.apk` SHA-256, `AndroidManifest.xml` (`packageName`/`versionCode`), APK signer
//! verification against `manifest.signer.sha256`, and upgrade signer continuity.

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use neodesk_compat_core::android::{extract_package_icon, inspect_package, is_valid_package_name};
use neodesk_compat_core::fdroid::{
    FdroidPackage, FdroidRepo, FdroidRepoConfig, FdroidRepoState, FdroidState, ValidatedZipEntry,
    encode_base64_standard, extract_apk_v2_v3_signer_certs_der, inspect_zip_security, is_safe_https_url,
    is_valid_repo_id, normalize_sha256, parse_entry_json, parse_index_v2, parse_jar_manifest_header,
    sanitize_terminal_text, search_packages, split_pem_certificates,
};
use neodesk_compat_core::pkgmgr::{InstalledPackage, PackageLedger, PkgSource, package_ledger_path};
use neodesk_core::paths::XdgDirs;

use crate::pkgmgr::{TempWorkDir, compute_sha256_hex, pkgmgr_temp_dir, truncate_col};

/// Reported `fdroid --version` string.
pub const FDROID_VERSION: &str = "1.0.0-neodesk";

const INDEX_TTL: Duration = Duration::from_hours(24);
const OPENSSL: &str = "/usr/bin/openssl";
const BSDTAR: &str = "/usr/bin/bsdtar";
const CURL: &str = "/usr/bin/curl";
const APKSIGNER: &str = "/usr/bin/apksigner";
const ATL_BIN: &str = "/usr/bin/android-translation-layer";

const MAX_ENTRY_JAR_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ENTRY_MEMBER_BYTES: usize = 1024 * 1024;
const MAX_SIG_BLOCK_BYTES: usize = 256 * 1024;
const MAX_INDEX_V2_BYTES: u64 = 256 * 1024 * 1024;
const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_APK_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_APK_UNCOMPRESSED_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_FUTURE_SKEW_MS: u64 = 24 * 60 * 60 * 1000;

fn out_line(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn err_line(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn epoch_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn epoch_now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

fn repo_index_cache_path(dirs: &XdgDirs, repo_id: &str) -> PathBuf {
    FdroidRepoConfig::cache_dir(dirs).join(format!("{repo_id}-index-v2.json"))
}

/// Strictly HTTPS-only, non-globbing, size-bounded download helper for F-Droid repositories.
fn fdroid_curl_download(url: &str, dest: &Path, max_bytes: u64, timeout_secs: u64) -> Result<(), String> {
    if !is_safe_https_url(url) {
        return Err(format!("refusing unsafe or non-HTTPS URL: {url:?}"));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let max_str = max_bytes.to_string();
    let timeout_str = timeout_secs.to_string();
    let out = Command::new(CURL)
        .args([
            "-fsSL",
            "-g",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--retry",
            "3",
            "--retry-delay",
            "2",
            "--connect-timeout",
            "15",
            "--max-time",
            &timeout_str,
            "--max-filesize",
            &max_str,
            "-o",
        ])
        .arg(dest)
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("download {url}: {e}"))?;
    if !out.status.success() || !dest.is_file() {
        let _ = fs::remove_file(dest);
        let detail = String::from_utf8_lossy(&out.stderr);
        let detail = detail.trim();
        return Err(if detail.is_empty() {
            format!("HTTPS download failed for {url}")
        } else {
            format!("HTTPS download failed for {url}: {detail}")
        });
    }
    let actual_len = fs::metadata(dest).map_err(|e| format!("stat {}: {e}", dest.display()))?.len();
    if actual_len > max_bytes {
        let _ = fs::remove_file(dest);
        return Err(format!("downloaded file from {url} exceeded size cap ({actual_len} > {max_bytes} bytes)"));
    }
    Ok(())
}

fn openssl_sha256_bytes(path: &Path) -> Result<[u8; 32], String> {
    let dgst = Command::new(OPENSSL)
        .args(["dgst", "-sha256", "-binary", "--"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("run openssl dgst: {e}"))?;
    if !dgst.status.success() {
        return Err(format!("openssl dgst failed for {}", path.display()));
    }
    <[u8; 32]>::try_from(dgst.stdout.as_slice())
        .map_err(|_| format!("unexpected openssl dgst length ({} bytes)", dgst.stdout.len()))
}

fn openssl_sha256_base64(path: &Path) -> Result<String, String> {
    let digest = openssl_sha256_bytes(path)?;
    Ok(encode_base64_standard(&digest))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}"));
    }
    s
}

/// Extract a single already-audited ZIP member cleanly with hard byte-cap enforcement.
fn extract_validated_zip_member(
    archive: &Path,
    entry: &ValidatedZipEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if entry.is_dir {
        return Err(format!("ZIP member {:?} is a directory", entry.name));
    }
    let expected_len = usize::try_from(entry.uncompressed_size)
        .map_err(|_| format!("ZIP member {:?} exceeds platform size", entry.name))?;
    if expected_len > max_bytes {
        return Err(format!("ZIP member {:?} exceeds byte cap ({expected_len} > {max_bytes})", entry.name));
    }
    if entry.name.bytes().any(|b| matches!(b, b'*' | b'?' | b'[' | b']' | b'\\' | 0)) {
        return Err(format!("ZIP member {:?} contains disallowed pattern characters", entry.name));
    }

    // Stored (method 0): read directly in pure Rust without spawning any subprocess.
    if entry.compression_method == 0 {
        let mut file = File::open(archive).map_err(|e| format!("open {}: {e}", archive.display()))?;
        file.seek(SeekFrom::Start(entry.local_header_offset)).map_err(|e| format!("seek LFH: {e}"))?;
        let mut lfh = [0_u8; 30];
        file.read_exact(&mut lfh).map_err(|e| format!("read LFH: {e}"))?;
        if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err("corrupt ZIP local file header".to_owned());
        }
        let name_len = u64::from(u16::from_le_bytes([lfh[26], lfh[27]]));
        let extra_len = u64::from(u16::from_le_bytes([lfh[28], lfh[29]]));
        let data_off = entry.local_header_offset + 30 + name_len + extra_len;
        file.seek(SeekFrom::Start(data_off)).map_err(|e| format!("seek member data: {e}"))?;
        let mut buf = vec![0_u8; expected_len];
        file.read_exact(&mut buf).map_err(|e| format!("read stored member {:?}: {e}", entry.name))?;
        return Ok(buf);
    }

    // Deflate/compressed: stream bounded bytes from `bsdtar -xOf` so a forged CD size cannot OOM.
    let mut child = Command::new(BSDTAR)
        .args(["-xOf"])
        .arg(archive)
        .arg("--")
        .arg(&entry.name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("extract {:?}: {e}", entry.name))?;
    let mut buf = Vec::with_capacity(expected_len.min(64 * 1024));
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(1);
    if let Some(stdout) = child.stdout.take() {
        stdout.take(limit).read_to_end(&mut buf).map_err(|e| format!("read {:?}: {e}", entry.name))?;
    }
    if buf.len() > max_bytes {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("ZIP member {:?} decompressed past cap ({max_bytes} bytes)", entry.name));
    }
    let status = child.wait().map_err(|e| format!("wait bsdtar for {:?}: {e}", entry.name))?;
    if !status.success() {
        return Err(format!("failed to extract ZIP member {:?}", entry.name));
    }
    if buf.len() != expected_len {
        return Err(format!(
            "ZIP member {:?} size mismatch (decompressed {}, central dir {expected_len})",
            entry.name,
            buf.len()
        ));
    }
    Ok(buf)
}

/// Inspect CMS DER structure via OpenSSL and reject weak digest algorithms (`MD2`/`MD5`/`SHA-1`).
fn verify_cms_digest_strength(sig_path: &Path) -> Result<(), String> {
    let out = Command::new(OPENSSL)
        .args(["cms", "-cmsout", "-print", "-inform", "DER", "-in"])
        .arg(sig_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("inspect CMS structure: {e}"))?;
    if !out.status.success() {
        return Err("failed to inspect PKCS#7 CMS structure".to_owned());
    }
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
    let mut saw_strong = false;
    let mut in_digest_ctx = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.contains("digestalgorithm")
            || trimmed.contains("digest_alg")
            || trimmed.contains("signaturealgorithm")
        {
            in_digest_ctx = true;
        } else if trimmed.starts_with("signerinfo")
            || trimmed.starts_with("certificates")
            || trimmed.starts_with("encapcontentinfo")
            || trimmed.starts_with("signature:")
            || trimmed.starts_with("signedattrs")
        {
            in_digest_ctx = false;
        }
        if in_digest_ctx && trimmed.contains("algorithm:") {
            if trimmed.contains("sha1") || trimmed.contains("md5") || trimmed.contains("md2") {
                return Err(format!("rejected weak CMS digest/signature algorithm: {trimmed}"));
            }
            if trimmed.contains("sha256")
                || trimmed.contains("sha384")
                || trimmed.contains("sha512")
                || trimmed.contains("ecdsa-with-sha256")
                || trimmed.contains("ecdsa-with-sha384")
                || trimmed.contains("ecdsa-with-sha512")
            {
                saw_strong = true;
            }
        }
    }
    if !saw_strong {
        return Err("CMS signature does not advertise an approved SHA-256/384/512 digest algorithm".to_owned());
    }
    Ok(())
}

/// Verify an X.509 certificate PEM file is within its validity window (`notBefore <= now <= notAfter`).
fn verify_cert_validity_dates(cert_pem_path: &Path) -> Result<(), String> {
    // Reject expired certificates (`notAfter <= now`).
    let not_after = Command::new(OPENSSL)
        .args(["x509", "-noout", "-checkend", "0", "-in"])
        .arg(cert_pem_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("check certificate expiry: {e}"))?;
    if !not_after.success() {
        return Err("signing certificate has expired".to_owned());
    }

    // Reject not-yet-valid certificates (`notBefore > now`).
    let start_out = Command::new(OPENSSL)
        .args(["x509", "-noout", "-startdate", "-in"])
        .arg(cert_pem_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("read certificate startdate: {e}"))?;
    if !start_out.status.success() {
        return Err("failed to read certificate start date".to_owned());
    }
    let start_text = String::from_utf8_lossy(&start_out.stdout);
    let raw_date =
        start_text.trim().strip_prefix("notBefore=").ok_or_else(|| "unexpected openssl startdate output".to_owned())?;
    let epoch_out = Command::new("/usr/bin/date")
        .args(["-u", "-d", raw_date, "+%s"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("parse certificate startdate: {e}"))?;
    if !epoch_out.status.success() {
        return Err(format!("could not parse certificate notBefore date {raw_date:?}"));
    }
    let not_before_secs: u64 = String::from_utf8_lossy(&epoch_out.stdout)
        .trim()
        .parse()
        .map_err(|_| "invalid certificate notBefore epoch".to_owned())?;
    if not_before_secs > epoch_now().saturating_add(300) {
        return Err("signing certificate is not yet valid (notBefore is in the future)".to_owned());
    }
    Ok(())
}

/// Extract individual certificates from a PKCS#7 DER block, verify their SHA-256 fingerprints
/// individually, isolate the single certificate matching `allowed_fingerprints` (or if empty,
/// require a single certificate), verify its validity window + CMS digest strength, and verify
/// the detached CMS signature over `sf_path` with `-binary -nointern -certfile <pinned_cert>`.
///
/// Returns `(verified_fingerprint_hex, verified_sf_bytes)`.
fn verify_detached_pkcs7_signature(
    sig_path: &Path,
    sf_path: &Path,
    allowed_fingerprints: &[String],
    work_dir: &Path,
    check_dates: bool,
) -> Result<(String, Vec<u8>), String> {
    let sig_len = fs::metadata(sig_path).map_err(|e| format!("stat sig: {e}"))?.len();
    if sig_len == 0 || sig_len > u64::try_from(MAX_SIG_BLOCK_BYTES).unwrap_or(u64::MAX) {
        return Err(format!("PKCS#7 signature block size out of bounds ({sig_len} bytes)"));
    }

    verify_cms_digest_strength(sig_path)?;

    let pkcs7 = Command::new(OPENSSL)
        .args(["pkcs7", "-inform", "DER", "-print_certs", "-in"])
        .arg(sig_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("run openssl pkcs7: {e}"))?;
    if !pkcs7.status.success() {
        return Err("failed to extract signer certificates from PKCS#7 block".to_owned());
    }
    let certs = split_pem_certificates(&String::from_utf8_lossy(&pkcs7.stdout))?;
    if certs.len() > 8 {
        return Err(format!("PKCS#7 block embeds too many certificates ({})", certs.len()));
    }

    // Hash EVERY embedded certificate individually from its own file so an attacker cannot hide
    // a second signing certificate behind a legitimate first certificate (`P0-1`).
    let mut matched_cert: Option<(String, PathBuf)> = None;
    for (idx, pem) in certs.iter().enumerate() {
        let cert_file = work_dir.join(format!("cert-{idx}.pem"));
        fs::write(&cert_file, pem).map_err(|e| format!("write {}: {e}", cert_file.display()))?;
        let fp_out = Command::new(OPENSSL)
            .args(["x509", "-noout", "-fingerprint", "-sha256", "-in"])
            .arg(&cert_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("run openssl x509: {e}"))?;
        if !fp_out.status.success() {
            return Err("failed to compute signer certificate SHA-256 fingerprint".to_owned());
        }
        let fp_text = String::from_utf8_lossy(&fp_out.stdout);
        let raw_fp = fp_text
            .split_once('=')
            .map(|(_, rhs)| rhs)
            .ok_or_else(|| format!("unexpected openssl fingerprint output: {fp_text}"))?;
        let got_fp = normalize_sha256(raw_fp)?;
        let is_match = if allowed_fingerprints.is_empty() {
            certs.len() == 1
        } else {
            allowed_fingerprints.iter().any(|want| want == &got_fp)
        };
        if is_match {
            if matched_cert.is_some() {
                return Err("ambiguous duplicate pinned certificate inside PKCS#7 block".to_owned());
            }
            matched_cert = Some((got_fp, cert_file));
        }
    }

    let (verified_fp, pinned_cert_path) = matched_cert.ok_or_else(|| {
        if allowed_fingerprints.is_empty() {
            "PKCS#7 block did not contain an unambiguous single signer certificate".to_owned()
        } else {
            "signing certificate mismatch: no embedded certificate matches pinned SHA-256 fingerprint".to_owned()
        }
    })?;

    if check_dates {
        verify_cert_validity_dates(&pinned_cert_path)?;
    }

    // Strictly bind CMS verification to the single pinned certificate (`-nointern -certfile`) in
    // raw binary mode (`-binary`), and compare verified output bytes against `sf_path` (`P0-1`).
    let verified_sf_path = work_dir.join("verified.sf");
    let verify = Command::new(OPENSSL)
        .args(["cms", "-verify", "-binary", "-nointern", "-noverify", "-inform", "DER", "-certfile"])
        .arg(&pinned_cert_path)
        .arg("-in")
        .arg(sig_path)
        .arg("-content")
        .arg(sf_path)
        .arg("-out")
        .arg(&verified_sf_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("run openssl cms -verify: {e}"))?;
    if !verify.status.success() {
        return Err(format!(
            "cryptographic CMS signature verification failed: {}",
            String::from_utf8_lossy(&verify.stderr).trim()
        ));
    }

    let sf_bytes = fs::read(sf_path).map_err(|e| format!("read .SF: {e}"))?;
    let verified_bytes = fs::read(&verified_sf_path).map_err(|e| format!("read verified .SF: {e}"))?;
    if verified_bytes != sf_bytes {
        return Err("verified CMS payload does not match detached META-INF/*.SF bytes".to_owned());
    }
    Ok((verified_fp, verified_bytes))
}

fn is_safe_meta_inf_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn verify_entry_jar(jar_path: &Path, expected_cert_sha256: &str, work_dir: &Path) -> Result<String, String> {
    let want_fp = normalize_sha256(expected_cert_sha256)?;

    // 1. Audit ZIP central directory in pure Rust BEFORE extracting any entry (`P1-1`).
    let entries = inspect_zip_security(jar_path, MAX_ENTRY_JAR_BYTES, 32, MAX_ENTRY_JAR_BYTES)?;

    let mut manifest_entry: Option<&ValidatedZipEntry> = None;
    let mut entry_json_entry: Option<&ValidatedZipEntry> = None;
    let mut sf_entry: Option<(String, &ValidatedZipEntry)> = None;
    let mut sig_entry: Option<(String, &ValidatedZipEntry)> = None;

    for entry in &entries {
        if entry.is_dir {
            if entry.name != "META-INF/" {
                return Err(format!("entry.jar contains unexpected directory {:?}", entry.name));
            }
            continue;
        }
        if entry.name == "META-INF/MANIFEST.MF" {
            manifest_entry = Some(entry);
        } else if entry.name == "entry.json" {
            entry_json_entry = Some(entry);
        } else if let Some(rest) = entry.name.strip_prefix("META-INF/") {
            if !is_safe_meta_inf_filename(rest) {
                return Err(format!("entry.jar contains invalid META-INF member {:?}", entry.name));
            }
            let p = Path::new(rest);
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
            if stem.is_empty() {
                return Err(format!("entry.jar META-INF member missing stem: {:?}", entry.name));
            }
            if ext == "SF" {
                if sf_entry.is_some() {
                    return Err("entry.jar contains multiple .SF signature files".to_owned());
                }
                sf_entry = Some((stem, entry));
            } else if matches!(ext.as_str(), "RSA" | "DSA" | "EC") {
                if sig_entry.is_some() {
                    return Err("entry.jar contains multiple PKCS#7 signature blocks".to_owned());
                }
                sig_entry = Some((stem, entry));
            } else {
                return Err(format!("entry.jar contains unexpected unsigned META-INF entry {:?}", entry.name));
            }
        } else {
            return Err(format!("entry.jar contains unexpected unsigned entry {:?}", entry.name));
        }
    }

    let manifest_zip = manifest_entry.ok_or_else(|| "entry.jar missing META-INF/MANIFEST.MF".to_owned())?;
    let entry_json_zip = entry_json_entry.ok_or_else(|| "entry.jar missing entry.json".to_owned())?;
    let (sf_stem, sf_zip) = sf_entry.ok_or_else(|| "entry.jar missing META-INF/*.SF".to_owned())?;
    let (sig_stem, sig_zip) = sig_entry.ok_or_else(|| "entry.jar missing META-INF/*.{RSA,DSA,EC}".to_owned())?;
    if sf_stem != sig_stem {
        return Err(format!("entry.jar signature pair mismatch ({sf_stem}.SF vs {sig_stem})"));
    }

    // 2. Extract only the 4 audited members with strict byte caps.
    let sig_bytes = extract_validated_zip_member(jar_path, sig_zip, MAX_SIG_BLOCK_BYTES)?;
    let sf_bytes = extract_validated_zip_member(jar_path, sf_zip, MAX_ENTRY_MEMBER_BYTES)?;
    let manifest_bytes = extract_validated_zip_member(jar_path, manifest_zip, MAX_ENTRY_MEMBER_BYTES)?;
    let entry_json_bytes = extract_validated_zip_member(jar_path, entry_json_zip, MAX_ENTRY_MEMBER_BYTES)?;

    let sig_path = work_dir.join("entry.sig");
    let sf_path = work_dir.join("entry.sf");
    let manifest_path = work_dir.join("MANIFEST.MF");
    let entry_json_path = work_dir.join("entry.json");
    fs::write(&sig_path, &sig_bytes).map_err(|e| format!("write sig: {e}"))?;
    fs::write(&sf_path, &sf_bytes).map_err(|e| format!("write sf: {e}"))?;
    fs::write(&manifest_path, &manifest_bytes).map_err(|e| format!("write manifest: {e}"))?;
    fs::write(&entry_json_path, &entry_json_bytes).map_err(|e| format!("write entry.json: {e}"))?;

    // 3. Cryptographically verify PKCS#7 CMS signature against ONLY the single pinned cert (`P0-1`, `P1-5`).
    let (_verified_fp, verified_sf_bytes) =
        verify_detached_pkcs7_signature(&sig_path, &sf_path, &[want_fp], work_dir, true)?;

    // 4. Verify MANIFEST.MF SHA-256 matches SHA-256-Digest-Manifest in the verified .SF payload.
    let sf_text = std::str::from_utf8(&verified_sf_bytes).map_err(|_| "META-INF/*.SF is not UTF-8".to_owned())?;
    let expected_manifest_b64 = parse_jar_manifest_header(sf_text, None, "SHA-256-Digest-Manifest")?
        .ok_or_else(|| "META-INF/*.SF missing SHA-256-Digest-Manifest".to_owned())?;
    let actual_manifest_b64 = openssl_sha256_base64(&manifest_path)?;
    if actual_manifest_b64 != expected_manifest_b64 {
        return Err("MANIFEST.MF SHA-256 digest does not match signed .SF header".to_owned());
    }

    // 5. Verify entry.json SHA-256 matches SHA-256-Digest in MANIFEST.MF.
    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|_| "MANIFEST.MF is not UTF-8".to_owned())?;
    let expected_entry_b64 = parse_jar_manifest_header(manifest_text, Some("entry.json"), "SHA-256-Digest")?
        .ok_or_else(|| "MANIFEST.MF missing SHA-256-Digest for entry.json".to_owned())?;
    let actual_entry_b64 = openssl_sha256_base64(&entry_json_path)?;
    if actual_entry_b64 != expected_entry_b64 {
        return Err("entry.json SHA-256 digest does not match MANIFEST.MF".to_owned());
    }

    String::from_utf8(entry_json_bytes).map_err(|_| "entry.json is not valid UTF-8".to_owned())
}

fn update_single_repo(dirs: &XdgDirs, repo: &FdroidRepo, state: &mut FdroidState) -> Result<usize, String> {
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &format!("fdroid-{}", repo.id))?);
    let base = repo.base_url.trim_end_matches('/');
    let entry_url = format!("{base}/entry.jar");
    let jar_path = work.0.join("entry.jar");
    fdroid_curl_download(&entry_url, &jar_path, MAX_ENTRY_JAR_BYTES, 60)?;

    let entry_raw = verify_entry_jar(&jar_path, &repo.cert_sha256, &work.0)?;
    let entry = parse_entry_json(&entry_raw)?;

    // Anti-rollback & future-timestamp defense (`P1-2`).
    let now_ms = epoch_now_ms();
    if entry.timestamp > now_ms.saturating_add(MAX_FUTURE_SKEW_MS) {
        return Err(format!("rejected future-dated repository index for {}", repo.id));
    }
    if let Some(prev) = state.repos.get(&repo.id)
        && entry.timestamp < prev.last_timestamp
    {
        return Err(format!(
            "rejected index rollback for {} (timestamp {} < previously verified {})",
            repo.id, entry.timestamp, prev.last_timestamp
        ));
    }

    let cache_path = repo_index_cache_path(dirs, &repo.id);
    if cache_path.is_file()
        && let Ok(existing_sha) = compute_sha256_hex(&cache_path)
        && existing_sha == entry.index_sha256
    {
        state.repos.insert(
            repo.id.clone(),
            FdroidRepoState { last_timestamp: entry.timestamp, last_index_sha256: entry.index_sha256 },
        );
        state.save(&FdroidState::state_path(dirs))?;
        return Ok(usize::try_from(entry.num_packages).unwrap_or(0));
    }

    let index_url = format!("{base}/{}", entry.index_name.trim_start_matches('/'));
    let tmp_index = work.0.join("index-v2.json");
    let max_index = if entry.index_size > 0 { entry.index_size.min(MAX_INDEX_V2_BYTES) } else { MAX_INDEX_V2_BYTES };
    fdroid_curl_download(&index_url, &tmp_index, max_index, 180)?;

    if entry.index_size > 0 {
        let actual_len = fs::metadata(&tmp_index).map_err(|e| format!("stat index: {e}"))?.len();
        if actual_len != entry.index_size {
            return Err(format!(
                "index byte size mismatch for {} (got {actual_len}, expected {})",
                repo.id, entry.index_size
            ));
        }
    }
    let actual_sha = compute_sha256_hex(&tmp_index)?;
    if actual_sha != entry.index_sha256 {
        return Err(format!(
            "index SHA-256 mismatch for {} (got {actual_sha}, expected {})",
            repo.id, entry.index_sha256
        ));
    }

    if let Some(parent) = cache_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let staged = cache_path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::copy(&tmp_index, &staged).map_err(|e| format!("stage index: {e}"))?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod {}: {e}", staged.display()))?;
    fs::rename(&staged, &cache_path).map_err(|e| format!("install index cache: {e}"))?;

    state.repos.insert(
        repo.id.clone(),
        FdroidRepoState { last_timestamp: entry.timestamp, last_index_sha256: entry.index_sha256 },
    );
    state.save(&FdroidState::state_path(dirs))?;
    Ok(usize::try_from(entry.num_packages).unwrap_or(0))
}

fn load_all_packages(
    dirs: &XdgDirs,
    cfg: &FdroidRepoConfig,
    force_refresh: bool,
) -> Result<Vec<FdroidPackage>, String> {
    let state_path = FdroidState::state_path(dirs);
    let mut state = FdroidState::load(&state_path)?;
    let mut all = Vec::new();
    for repo in &cfg.repos {
        if !repo.enabled {
            continue;
        }
        let cache = repo_index_cache_path(dirs, &repo.id);
        let cache_integrity_ok = cache.is_file()
            && state.repos.get(&repo.id).is_some_and(|st| {
                !st.last_index_sha256.is_empty()
                    && compute_sha256_hex(&cache).is_ok_and(|got| got == st.last_index_sha256)
            });
        let needs_refresh = force_refresh
            || !cache_integrity_ok
            || fs::metadata(&cache)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_none_or(|age| age > INDEX_TTL);
        if needs_refresh {
            out_line(&format!(
                "Updating signed repository {} ({})...",
                sanitize_terminal_text(&repo.name),
                repo.base_url
            ));
            update_single_repo(dirs, repo, &mut state)?;
        }
        let raw = fs::read_to_string(&cache).map_err(|e| format!("read {}: {e}", cache.display()))?;
        let mut pkgs = parse_index_v2(repo, &raw)?;
        all.append(&mut pkgs);
    }
    Ok(all)
}

/// Verify downloaded APK ZIP safety, `AndroidManifest.xml` identity (`packageName`/`versionCode`),
/// and cryptographic APK signer certificate against `expected_signers` (`P1-3`).
///
/// Returns the verified signing certificate SHA-256 fingerprint.
fn verify_downloaded_apk(
    apk_path: &Path,
    expected_pkg_id: &str,
    expected_version_code: i64,
    expected_signers: &[String],
    work_dir: &Path,
) -> Result<String, String> {
    // 1. Audit ZIP central directory (rejects Janus prepended DEX, duplicates, symlinks, zip bombs).
    let entries = inspect_zip_security(apk_path, MAX_APK_BYTES, 65_536, MAX_APK_UNCOMPRESSED_BYTES)?;

    // 2. Verify internal `AndroidManifest.xml` matches expected `package_id` and `version_code`.
    let info = inspect_package(apk_path)?;
    if info.package_name != expected_pkg_id {
        return Err(format!(
            "APK AndroidManifest.xml package mismatch (APK declares {:?}, index declared {expected_pkg_id:?})",
            info.package_name
        ));
    }
    if expected_version_code > 0
        && let Some(actual_vc) = info.version_code
        && actual_vc != u64::try_from(expected_version_code).unwrap_or(0)
    {
        return Err(format!(
            "APK AndroidManifest.xml versionCode mismatch (APK declares {actual_vc}, index declared {expected_version_code})"
        ));
    }

    // 3. Verify APK cryptographic signature & extract signer certificate SHA-256 fingerprint.
    if Path::new(APKSIGNER).is_file() {
        let out = Command::new(APKSIGNER)
            .args(["verify", "--print-certs", "--"])
            .arg(apk_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("run apksigner: {e}"))?;
        if !out.status.success() {
            return Err(format!("APK signature verification failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut found_fps = Vec::new();
        for line in stdout.lines() {
            if let Some((_, rhs)) = line.split_once("certificate SHA-256 digest:")
                && let Ok(fp) = normalize_sha256(rhs)
            {
                found_fps.push(fp);
            }
        }
        if found_fps.is_empty() {
            return Err("apksigner verified APK but reported no SHA-256 signer digest".to_owned());
        }
        if !expected_signers.is_empty() {
            let matched = found_fps.iter().find(|fp| expected_signers.contains(fp)).cloned();
            return matched.ok_or_else(|| {
                format!("APK signer SHA-256 mismatch (got {}, expected index signer)", found_fps.join(", "))
            });
        }
        return Ok(found_fps[0].clone());
    }

    // Fallback when `apksigner` is not installed:
    // (a) Check v1 JAR PKCS#7 CMS signature over META-INF/*.SF against expected_signers.
    let mut sf_entry: Option<(String, &ValidatedZipEntry)> = None;
    let mut sig_entry: Option<(String, &ValidatedZipEntry)> = None;
    for entry in &entries {
        if entry.is_dir {
            continue;
        }
        if let Some(rest) = entry.name.strip_prefix("META-INF/")
            && is_safe_meta_inf_filename(rest)
        {
            let p = Path::new(rest);
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
            if ext == "SF" && !stem.is_empty() {
                sf_entry = Some((stem, entry));
            } else if matches!(ext.as_str(), "RSA" | "DSA" | "EC") && !stem.is_empty() {
                sig_entry = Some((stem, entry));
            }
        }
    }
    if let (Some((sf_stem, sf_zip)), Some((sig_stem, sig_zip))) = (sf_entry, sig_entry)
        && sf_stem == sig_stem
    {
        let apk_sig_dir = work_dir.join("apk-v1-verify");
        fs::create_dir_all(&apk_sig_dir).map_err(|e| format!("mkdir apk-v1-verify: {e}"))?;
        let sig_bytes = extract_validated_zip_member(apk_path, sig_zip, MAX_SIG_BLOCK_BYTES)?;
        let sf_bytes = extract_validated_zip_member(apk_path, sf_zip, 4 * 1024 * 1024)?;
        let sig_file = apk_sig_dir.join("apk.sig");
        let sf_file = apk_sig_dir.join("apk.sf");
        fs::write(&sig_file, &sig_bytes).map_err(|e| format!("write apk.sig: {e}"))?;
        fs::write(&sf_file, &sf_bytes).map_err(|e| format!("write apk.sf: {e}"))?;
        // Android APK v1 signing certificates are long-lived/expired-tolerant per Android spec,
        // so pin strictly to `expected_signers` without rejecting historical APK release certs.
        let (verified_fp, _verified_sf) =
            verify_detached_pkcs7_signature(&sig_file, &sf_file, expected_signers, &apk_sig_dir, false)?;
        return Ok(verified_fp);
    }

    // (b) APK Signature Scheme v2/v3/v3.1 block: hash extracted X.509 DER certs and match against
    // `manifest.signer.sha256` (signed by the repository's verified index + exact APK SHA-256).
    let v2_certs = extract_apk_v2_v3_signer_certs_der(apk_path)?;
    if !v2_certs.is_empty() {
        let mut found_fps = Vec::new();
        for (idx, der) in v2_certs.iter().enumerate() {
            let der_path = work_dir.join(format!("apk-v2-cert-{idx}.der"));
            fs::write(&der_path, der).map_err(|e| format!("write cert der: {e}"))?;
            let digest = openssl_sha256_bytes(&der_path)?;
            found_fps.push(bytes_to_hex(&digest));
        }
        if !expected_signers.is_empty() {
            let matched = found_fps.iter().find(|fp| expected_signers.contains(fp)).cloned();
            return matched.ok_or_else(|| {
                format!("APK v2/v3 signer SHA-256 mismatch (got {}, expected index signer)", found_fps.join(", "))
            });
        }
        return Ok(found_fps[0].clone());
    }

    Err("APK contains neither a verifiable v1 JAR signature nor a v2/v3 APK Signing Block".to_owned())
}

fn atl_installed_apks_dir(dirs: &XdgDirs) -> PathBuf {
    dirs.data_home.join("android_translation_layer/_installed_apks_")
}

fn install_apk_natively(dirs: &XdgDirs, pkg: &FdroidPackage, apk_path: &Path) -> Result<PathBuf, String> {
    if Path::new(ATL_BIN).is_file() {
        let store_dir = atl_installed_apks_dir(dirs);
        fs::create_dir_all(&store_dir).map_err(|e| format!("mkdir {}: {e}", store_dir.display()))?;
        let dest_apk = store_dir.join(format!("{}.apk", pkg.package_id));
        let staged_apk = store_dir.join(format!(".{}.apk.tmp.{}", pkg.package_id, std::process::id()));
        fs::copy(apk_path, &staged_apk).map_err(|e| format!("stage APK {}: {e}", staged_apk.display()))?;
        fs::rename(&staged_apk, &dest_apk).map_err(|e| format!("install APK to {}: {e}", dest_apk.display()))?;

        let icons_dir = dirs.data_home.join("icons/neodesk-android");
        let _ = fs::create_dir_all(&icons_dir);
        let mut icon_value = "application-x-executable".to_owned();
        let icon_path = icons_dir.join(format!("{}.png", pkg.package_id));
        if extract_package_icon(&dest_apk, &icon_path).is_ok() {
            icon_value = icon_path.to_string_lossy().into_owned();
        } else if let (Some(icon_url), Some(want_sha)) = (pkg.icon_url(), pkg.icon_sha256.as_deref()) {
            // Fail closed (`P1-6`): only fetch a remote icon when the signed index pins its SHA-256.
            let tmp_icon = icon_path.with_extension(format!("png.tmp.{}", std::process::id()));
            if fdroid_curl_download(&icon_url, &tmp_icon, MAX_ICON_BYTES, 30).is_ok() {
                let hash_ok = compute_sha256_hex(&tmp_icon).is_ok_and(|got| got == want_sha);
                if hash_ok && fs::rename(&tmp_icon, &icon_path).is_ok() {
                    icon_value = icon_path.to_string_lossy().into_owned();
                } else {
                    let _ = fs::remove_file(&tmp_icon);
                }
            }
        }

        let apps_dir = dirs.data_home.join("applications");
        fs::create_dir_all(&apps_dir).map_err(|e| format!("mkdir {}: {e}", apps_dir.display()))?;
        let desktop_path = apps_dir.join(format!("neodesk-android-{}.desktop", pkg.package_id));
        let clean_name = sanitize_terminal_text(&pkg.name);
        // Package-aware delegation through `neodesk-compat --launch-android <pkg_id>` so per-app
        // administrator allowlists (`neodesk-core::launching::compat_delegated_target`) remain
        // strictly enforceable for individual Android apps.
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName={clean_name}\nExec=/usr/bin/neodesk-compat --launch-android {}\nIcon={icon_value}\nCategories=Utility;\nTerminal=false\nStartupNotify=true\nStartupWMClass={}\n",
            pkg.package_id, pkg.package_id
        );
        fs::write(&desktop_path, desktop).map_err(|e| format!("write {}: {e}", desktop_path.display()))?;
        let _ = Command::new("/usr/bin/update-desktop-database")
            .args(["-q", "--"])
            .arg(&apps_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        return Ok(dest_apk);
    }

    // Fallback to NeoDesk's existing Android package installer when ATL is not yet installed on the host.
    let _ = crate::android::install_android_package_only(dirs, apk_path, &|_| {})?;
    Ok(apk_path.to_path_buf())
}

fn uninstall_apk_natively(dirs: &XdgDirs, pkg_id: &str) -> Result<(), String> {
    let atl_apk = atl_installed_apks_dir(dirs).join(format!("{pkg_id}.apk"));
    let desktop_path = dirs.data_home.join(format!("applications/neodesk-android-{pkg_id}.desktop"));
    let icon_path = dirs.data_home.join(format!("icons/neodesk-android/{pkg_id}.png"));
    // Determine ATL vs legacy Waydroid strictly from ATL's own stored APK (not the shared `.desktop` path).
    let had_atl = atl_apk.is_file();
    if had_atl {
        fs::remove_file(&atl_apk).map_err(|e| format!("remove {}: {e}", atl_apk.display()))?;
        if desktop_path.is_file() {
            fs::remove_file(&desktop_path).map_err(|e| format!("remove {}: {e}", desktop_path.display()))?;
        }
        if icon_path.is_file() {
            let _ = fs::remove_file(&icon_path);
        }
        let _ = Command::new("/usr/bin/update-desktop-database")
            .args(["-q", "--"])
            .arg(dirs.data_home.join("applications"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    } else if Path::new("/usr/bin/waydroid").is_file() {
        crate::android::uninstall_android_app(dirs, pkg_id)?;
    } else {
        if desktop_path.is_file() {
            fs::remove_file(&desktop_path).map_err(|e| format!("remove {}: {e}", desktop_path.display()))?;
        }
        if icon_path.is_file() {
            let _ = fs::remove_file(&icon_path);
        }
    }
    Ok(())
}

fn install_fdroid_package(dirs: &XdgDirs, pkg: &FdroidPackage) -> Result<InstalledPackage, String> {
    if !is_valid_package_name(&pkg.package_id) {
        return Err(format!("invalid Android package ID {:?}", pkg.package_id));
    }
    let release = pkg
        .best_release(host_arch())
        .ok_or_else(|| format!("no downloadable APK release found for {}", pkg.package_id))?;

    let ledger_path = package_ledger_path(dirs);
    let mut ledger = PackageLedger::load(&ledger_path)?;
    let existing_signer = ledger.find(PkgSource::Fdroid, &pkg.package_id).and_then(|rec| rec.signer_sha256.clone());

    let url = pkg.download_url(release);
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &pkg.package_id)?);
    let apk_path = work.0.join(format!("{}.apk", pkg.package_id));

    out_line(&format!(
        "Downloading {} {} ({})...",
        sanitize_terminal_text(&pkg.name),
        sanitize_terminal_text(&release.version_name),
        pkg.repo_id
    ));
    let max_apk = if release.size > 0 { release.size.min(MAX_APK_BYTES) } else { MAX_APK_BYTES };
    fdroid_curl_download(&url, &apk_path, max_apk, 900)?;

    if release.size > 0 {
        let actual_len = fs::metadata(&apk_path).map_err(|e| format!("stat APK: {e}"))?.len();
        if actual_len != release.size {
            return Err(format!(
                "APK byte size mismatch for {} (got {actual_len}, expected {})",
                pkg.package_id, release.size
            ));
        }
    }
    let actual_sha = compute_sha256_hex(&apk_path)?;
    if actual_sha != release.sha256 {
        return Err(format!(
            "SHA-256 verification failed for {} (got {actual_sha}, expected {})",
            pkg.package_id, release.sha256
        ));
    }

    let verified_signer =
        verify_downloaded_apk(&apk_path, &pkg.package_id, release.version_code, &release.signer_sha256, &work.0)?;
    if let Some(prev_signer) = existing_signer
        && prev_signer != verified_signer
    {
        return Err(format!(
            "refusing upgrade of {}: APK signer changed ({verified_signer} != previously installed {prev_signer})",
            pkg.package_id
        ));
    }
    out_line("Verified APK SHA-256, manifest identity, and signing certificate.");

    let installed_path = install_apk_natively(dirs, pkg, &apk_path)?;
    let record = InstalledPackage {
        source: PkgSource::Fdroid,
        id: pkg.package_id.clone(),
        name: sanitize_terminal_text(&pkg.name),
        version: sanitize_terminal_text(&release.version_name),
        app_id: pkg.package_id.clone(),
        executable: installed_path.to_string_lossy().into_owned(),
        subsystem: "android".to_owned(),
        installer_type: "apk".to_owned(),
        commands: Vec::new(),
        installed_epoch: epoch_now(),
        checksum_verified: true,
        source_url: Some(url),
        bucket: Some(pkg.repo_id.clone()),
        version_code: release.version_code,
        signer_sha256: Some(verified_signer),
    };
    ledger.upsert(record.clone());
    ledger.save(&ledger_path)?;
    Ok(record)
}

fn print_usage() {
    out_line("Usage: fdroid <command> [args]");
    out_line("Commands:");
    out_line("  update                                 Refresh signed F-Droid & IzzyOnDroid indexes");
    out_line("  search <query>                         Search apps across enabled signed repositories");
    out_line("  show|info <package-id>                 Show package metadata and available versions");
    out_line("  install [--repo ID] <package-id>       Verify signature/SHA-256 and install app");
    out_line("  list                                   List installed F-Droid / IzzyOnDroid apps");
    out_line("  upgrade [package-id]                   Upgrade installed apps from their pinned repo");
    out_line("  uninstall|remove <package-id>          Uninstall app and remove its launcher");
    out_line("  repo list|add [--force]|remove ...     Manage signed F-Droid repositories");
}

/// Top-level CLI entrypoint for `/usr/bin/fdroid` (`neodesk-compat --fdroid`).
#[allow(clippy::too_many_lines)]
pub fn run_fdroid_cli(dirs: &XdgDirs, args: &[String]) -> ExitCode {
    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return ExitCode::SUCCESS;
    };
    let cfg_path = FdroidRepoConfig::config_path(dirs);
    let mut cfg = match FdroidRepoConfig::load(&cfg_path) {
        Ok(c) => c,
        Err(err) => {
            err_line(&format!("fdroid: {err}"));
            return ExitCode::FAILURE;
        }
    };

    match cmd.as_str() {
        "-v" | "--version" | "version" => {
            out_line(FDROID_VERSION);
            ExitCode::SUCCESS
        }
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "update" => match load_all_packages(dirs, &cfg, true) {
            Ok(pkgs) => {
                out_line(&format!(
                    "Verified {} package records across {} repository(ies).",
                    pkgs.len(),
                    cfg.repos.iter().filter(|r| r.enabled).count()
                ));
                ExitCode::SUCCESS
            }
            Err(err) => {
                err_line(&format!("fdroid update failed: {err}"));
                ExitCode::FAILURE
            }
        },
        "search" => {
            let query = rest.join(" ");
            if query.trim().is_empty() {
                err_line("Usage: fdroid search <query>");
                return ExitCode::FAILURE;
            }
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hits = search_packages(&pkgs, &query, 40);
                    if hits.is_empty() {
                        out_line(&format!("No packages found matching '{}'.", sanitize_terminal_text(&query)));
                        return ExitCode::SUCCESS;
                    }
                    out_line(&format!(
                        "{:<26} {:<36} {:<12} {:<12} {}",
                        "Name", "Package ID", "Version", "Repo", "Summary"
                    ));
                    out_line(&"-".repeat(110));
                    for pkg in hits {
                        let ver = pkg.best_release(host_arch()).map_or("-", |r| r.version_name.as_str());
                        out_line(&format!(
                            "{:<26} {:<36} {:<12} {:<12} {}",
                            truncate_col(&sanitize_terminal_text(&pkg.name), 25),
                            truncate_col(&sanitize_terminal_text(&pkg.package_id), 35),
                            truncate_col(&sanitize_terminal_text(ver), 11),
                            truncate_col(&pkg.repo_id, 11),
                            truncate_col(&sanitize_terminal_text(&pkg.summary), 40),
                        ));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("fdroid search failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "show" | "info" => {
            let Some(query) = rest.first() else {
                err_line("Usage: fdroid show <package-id>");
                return ExitCode::FAILURE;
            };
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hit = pkgs
                        .iter()
                        .find(|p| p.package_id.eq_ignore_ascii_case(query))
                        .or_else(|| search_packages(&pkgs, query, 1).into_iter().next());
                    let Some(pkg) = hit else {
                        err_line(&format!("fdroid: package '{}' not found.", sanitize_terminal_text(query)));
                        return ExitCode::FAILURE;
                    };
                    out_line(&format!("Name:        {}", sanitize_terminal_text(&pkg.name)));
                    out_line(&format!("Package ID:  {}", sanitize_terminal_text(&pkg.package_id)));
                    out_line(&format!("Repository:  {} ({})", pkg.repo_id, pkg.repo_base_url));
                    if !pkg.license.is_empty() {
                        out_line(&format!("License:     {}", sanitize_terminal_text(&pkg.license)));
                    }
                    if !pkg.summary.is_empty() {
                        out_line(&format!("Summary:     {}", sanitize_terminal_text(&pkg.summary)));
                    }
                    if let Some(rel) = pkg.best_release(host_arch()) {
                        out_line(&format!(
                            "Version:     {} (code {})",
                            sanitize_terminal_text(&rel.version_name),
                            rel.version_code
                        ));
                        out_line(&format!("SHA-256:     {}", rel.sha256));
                        out_line(&format!("Download:    {}", pkg.download_url(rel)));
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    err_line(&format!("fdroid show failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "install" => {
            let mut repo_filter: Option<&str> = None;
            let mut query: Option<&str> = None;
            let mut idx = 0_usize;
            while idx < rest.len() {
                if rest[idx] == "--repo" && idx + 1 < rest.len() {
                    repo_filter = Some(rest[idx + 1].as_str());
                    idx += 2;
                } else if query.is_none() {
                    query = Some(rest[idx].as_str());
                    idx += 1;
                } else {
                    idx += 1;
                }
            }
            let Some(query) = query else {
                err_line("Usage: fdroid install [--repo ID] <package-id>");
                return ExitCode::FAILURE;
            };
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let pool: Vec<&FdroidPackage> = pkgs
                        .iter()
                        .filter(|p| repo_filter.is_none_or(|rf| p.repo_id.eq_ignore_ascii_case(rf)))
                        .collect();
                    let id_matches: Vec<&FdroidPackage> =
                        pool.iter().copied().filter(|p| p.package_id.eq_ignore_ascii_case(query)).collect();
                    let pkg = if let Some(exact) = id_matches.first().copied() {
                        exact
                    } else {
                        let name_matches: Vec<&FdroidPackage> =
                            pool.iter().copied().filter(|p| p.name.eq_ignore_ascii_case(query)).collect();
                        match name_matches.len().cmp(&1) {
                            std::cmp::Ordering::Equal => name_matches[0],
                            std::cmp::Ordering::Greater => {
                                err_line(&format!(
                                    "fdroid: ambiguous name '{}'; specify exact package ID or --repo:",
                                    sanitize_terminal_text(query)
                                ));
                                for m in name_matches {
                                    err_line(&format!("  {} ({})", m.package_id, m.repo_id));
                                }
                                return ExitCode::FAILURE;
                            }
                            std::cmp::Ordering::Less => {
                                err_line(&format!(
                                    "fdroid: exact package '{}' not found (run `fdroid search`).",
                                    sanitize_terminal_text(query)
                                ));
                                return ExitCode::FAILURE;
                            }
                        }
                    };
                    match install_fdroid_package(dirs, pkg) {
                        Ok(rec) => {
                            out_line(&format!("Installed {} ({}) {}.", rec.name, rec.id, rec.version));
                            ExitCode::SUCCESS
                        }
                        Err(err) => {
                            err_line(&format!("fdroid install failed: {err}"));
                            ExitCode::FAILURE
                        }
                    }
                }
                Err(err) => {
                    err_line(&format!("fdroid install failed: {err}"));
                    ExitCode::FAILURE
                }
            }
        }
        "list" => {
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid list failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let items = ledger.list(Some(PkgSource::Fdroid));
            if items.is_empty() {
                out_line("No F-Droid / IzzyOnDroid packages installed.");
                return ExitCode::SUCCESS;
            }
            out_line(&format!("{:<28} {:<38} {}", "Name", "Package ID", "Version"));
            out_line(&"-".repeat(82));
            for item in items {
                out_line(&format!(
                    "{:<28} {:<38} {}",
                    truncate_col(&sanitize_terminal_text(&item.name), 27),
                    truncate_col(&sanitize_terminal_text(&item.id), 37),
                    sanitize_terminal_text(&item.version)
                ));
            }
            ExitCode::SUCCESS
        }
        "upgrade" => {
            let ledger = match PackageLedger::load(&package_ledger_path(dirs)) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid upgrade failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let installed: Vec<InstalledPackage> = ledger
                .list(Some(PkgSource::Fdroid))
                .into_iter()
                .filter(|p| rest.is_empty() || rest.iter().any(|q| q.eq_ignore_ascii_case(&p.id)))
                .cloned()
                .collect();
            if installed.is_empty() {
                out_line("Nothing to upgrade.");
                return ExitCode::SUCCESS;
            }
            let pkgs = match load_all_packages(dirs, &cfg, true) {
                Ok(p) => p,
                Err(err) => {
                    err_line(&format!("fdroid upgrade failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let mut upgraded = 0_usize;
            for item in installed {
                // Pin upgrades strictly to the originating repository (`item.bucket`) and require
                // monotonic `version_code > item.version_code` so replays never downgrade (`P1-2`).
                if let Some(pkg) = pkgs
                    .iter()
                    .find(|p| p.package_id == item.id && item.bucket.as_deref().is_none_or(|b| p.repo_id == b))
                    && let Some(rel) = pkg.best_release(host_arch())
                    && rel.version_code > item.version_code
                {
                    match install_fdroid_package(dirs, pkg) {
                        Ok(rec) => {
                            out_line(&format!("Upgraded {} {} -> {}.", rec.name, item.version, rec.version));
                            upgraded += 1;
                        }
                        Err(err) => {
                            err_line(&format!("fdroid upgrade {} failed: {err}", item.id));
                            return ExitCode::FAILURE;
                        }
                    }
                }
            }
            if upgraded == 0 {
                out_line("All installed packages are up to date.");
            }
            ExitCode::SUCCESS
        }
        "uninstall" | "remove" | "rm" => {
            let Some(query) = rest.first() else {
                err_line("Usage: fdroid uninstall <package-id>");
                return ExitCode::FAILURE;
            };
            let ledger_path = package_ledger_path(dirs);
            let mut ledger = match PackageLedger::load(&ledger_path) {
                Ok(l) => l,
                Err(err) => {
                    err_line(&format!("fdroid uninstall failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let pkg_id = ledger.find(PkgSource::Fdroid, query).map_or_else(|| (*query).clone(), |p| p.id.clone());
            if !is_valid_package_name(&pkg_id) {
                err_line(&format!("fdroid: invalid package ID '{}'.", sanitize_terminal_text(&pkg_id)));
                return ExitCode::FAILURE;
            }
            if let Err(err) = uninstall_apk_natively(dirs, &pkg_id) {
                err_line(&format!("fdroid uninstall failed: {err}"));
                return ExitCode::FAILURE;
            }
            let _ = ledger.remove(PkgSource::Fdroid, &pkg_id);
            if let Err(err) = ledger.save(&ledger_path) {
                err_line(&format!("fdroid uninstall warning: removed app but failed to update ledger: {err}"));
                return ExitCode::FAILURE;
            }
            out_line(&format!("Uninstalled {pkg_id}."));
            ExitCode::SUCCESS
        }
        "repo" => match rest.first().map(String::as_str) {
            Some("list") | None => {
                for r in &cfg.repos {
                    out_line(&format!(
                        "{:<14} {:<16} {} (sha256:{}...)",
                        r.id,
                        sanitize_terminal_text(&r.name),
                        r.base_url,
                        &r.cert_sha256[..12.min(r.cert_sha256.len())]
                    ));
                }
                ExitCode::SUCCESS
            }
            Some("add") => {
                let mut force = false;
                let mut positional = Vec::new();
                for arg in &rest[1..] {
                    if arg == "--force" {
                        force = true;
                    } else {
                        positional.push(arg.as_str());
                    }
                }
                if positional.len() < 3 {
                    err_line("Usage: fdroid repo add [--force] <id> <https-base-url> <cert-sha256>");
                    return ExitCode::FAILURE;
                }
                let id = positional[0].to_ascii_lowercase();
                let url = positional[1].trim_end_matches('/').to_owned();
                if !is_valid_repo_id(&id) || !is_safe_https_url(&url) {
                    err_line("fdroid repo add: invalid repo id or unsafe/non-HTTPS URL.");
                    return ExitCode::FAILURE;
                }
                let fp = match normalize_sha256(positional[2]) {
                    Ok(f) => f,
                    Err(err) => {
                        err_line(&format!("fdroid repo add: {err}"));
                        return ExitCode::FAILURE;
                    }
                };
                if cfg.repos.iter().any(|r| r.id == id) && !force {
                    err_line(&format!("fdroid repo add: repository '{id}' already exists (pass --force to replace)."));
                    return ExitCode::FAILURE;
                }
                cfg.repos.retain(|r| r.id != id);
                cfg.repos.push(FdroidRepo {
                    id: id.clone(),
                    name: id.clone(),
                    base_url: url,
                    cert_sha256: fp,
                    enabled: true,
                });
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        out_line(&format!("Added signed repository '{id}'."));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("fdroid repo add failed: {err}"));
                        ExitCode::FAILURE
                    }
                }
            }
            Some("remove" | "rm") => {
                let Some(id) = rest.get(1) else {
                    err_line("Usage: fdroid repo remove <id>");
                    return ExitCode::FAILURE;
                };
                let before = cfg.repos.len();
                cfg.repos.retain(|r| !r.id.eq_ignore_ascii_case(id));
                if cfg.repos.len() == before {
                    err_line(&format!("fdroid repo remove: repository '{id}' not found."));
                    return ExitCode::FAILURE;
                }
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        out_line(&format!("Removed repository '{id}'."));
                        ExitCode::SUCCESS
                    }
                    Err(err) => {
                        err_line(&format!("fdroid repo remove failed: {err}"));
                        ExitCode::FAILURE
                    }
                }
            }
            Some(other) => {
                err_line(&format!("fdroid repo: unknown subcommand '{}'", sanitize_terminal_text(other)));
                ExitCode::FAILURE
            }
        },
        other => {
            err_line(&format!("fdroid: unknown command '{}' (run `fdroid --help`)", sanitize_terminal_text(other)));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gen_self_signed_cert(dir: &Path, name: &str, days: &str) -> (PathBuf, PathBuf, String) {
        let key = dir.join(format!("{name}.key"));
        let cert = dir.join(format!("{name}.crt"));
        let ok = Command::new(OPENSSL)
            .args([
                "req",
                "-x509",
                "-newkey",
                "rsa:2048",
                "-nodes",
                "-sha256",
                "-days",
                days,
                "-subj",
                &format!("/CN={name}"),
                "-keyout",
            ])
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("openssl req")
            .success();
        assert!(ok, "openssl req failed");
        let fp_out = Command::new(OPENSSL)
            .args(["x509", "-noout", "-fingerprint", "-sha256", "-in"])
            .arg(&cert)
            .output()
            .expect("fp");
        let fp_text = String::from_utf8_lossy(&fp_out.stdout);
        let fp = normalize_sha256(fp_text.split_once('=').expect("=").1).expect("norm fp");
        (key, cert, fp)
    }

    struct SignedEntryJarSpec<'a> {
        jar_name: &'a str,
        entry_json: &'a str,
        signer_key: &'a Path,
        signer_cert: &'a Path,
        extra_cert: Option<&'a Path>,
        digest_alg: &'a str,
        extra_file: Option<(&'a str, &'a [u8])>,
        sig_stem_override: Option<&'a str>,
    }

    fn build_signed_entry_jar(dir: &Path, spec: &SignedEntryJarSpec<'_>) -> PathBuf {
        let stage = dir.join(format!("stage-{}", spec.jar_name));
        let meta = stage.join("META-INF");
        fs::create_dir_all(&meta).expect("mkdir");
        let entry_path = stage.join("entry.json");
        fs::write(&entry_path, spec.entry_json).expect("write entry");
        let entry_b64 = openssl_sha256_base64(&entry_path).expect("b64 entry");
        let manifest_text =
            format!("Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: {entry_b64}\r\n\r\n");
        let manifest_path = meta.join("MANIFEST.MF");
        fs::write(&manifest_path, &manifest_text).expect("write manifest");
        let manifest_b64 = openssl_sha256_base64(&manifest_path).expect("b64 manifest");
        let sf_text = format!("Signature-Version: 1.0\r\nSHA-256-Digest-Manifest: {manifest_b64}\r\n\r\n");
        let sf_path = meta.join("TESTKEY.SF");
        fs::write(&sf_path, &sf_text).expect("write sf");
        let sig_stem = spec.sig_stem_override.unwrap_or("TESTKEY");
        let sig_path = meta.join(format!("{sig_stem}.RSA"));

        let mut cmd = Command::new(OPENSSL);
        cmd.args(["cms", "-sign", "-binary", "-outform", "DER", "-md", spec.digest_alg, "-in"])
            .arg(&sf_path)
            .arg("-out")
            .arg(&sig_path)
            .arg("-signer")
            .arg(spec.signer_cert)
            .arg("-inkey")
            .arg(spec.signer_key);
        if let Some(extra) = spec.extra_cert {
            cmd.arg("-certfile").arg(extra);
        }
        assert!(cmd.stdin(Stdio::null()).status().expect("cms sign").success(), "cms sign failed");

        if let Some((rel, data)) = spec.extra_file {
            let p = stage.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("mkdir extra");
            }
            fs::write(&p, data).expect("write extra");
        }

        let jar_path = dir.join(spec.jar_name);
        let mut pack = Command::new(BSDTAR);
        pack.args(["--format", "zip", "-cf"]).arg(&jar_path).arg("-C").arg(&stage);
        let mut names = vec!["entry.json", "META-INF/MANIFEST.MF", "META-INF/TESTKEY.SF"];
        let sig_rel = format!("META-INF/{sig_stem}.RSA");
        names.push(&sig_rel);
        if let Some((rel, _)) = spec.extra_file {
            names.push(rel);
        }
        for n in names {
            pack.arg(n);
        }
        assert!(pack.stdin(Stdio::null()).status().expect("pack jar").success(), "pack jar failed");
        jar_path
    }

    #[test]
    fn verify_entry_jar_accepts_legit_and_blocks_multicert_bypass_sha1_and_tampering() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (legit_key, legit_cert, legit_fp) = gen_self_signed_cert(tmp.path(), "legit", "30");
        let (evil_key, evil_cert, _evil_fp) = gen_self_signed_cert(tmp.path(), "evil", "30");
        let entry_json = r#"{"timestamp":1798487695544,"index":{"name":"/index-v2.json","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":10,"numPackages":1}}"#;

        // 1. Genuine single-cert SHA-256 signed entry.jar MUST PASS.
        let good_jar = build_signed_entry_jar(
            tmp.path(),
            &SignedEntryJarSpec {
                jar_name: "good.jar",
                entry_json,
                signer_key: &legit_key,
                signer_cert: &legit_cert,
                extra_cert: None,
                digest_alg: "sha256",
                extra_file: None,
                sig_stem_override: None,
            },
        );
        let work1 = tmp.path().join("w1");
        fs::create_dir_all(&work1).expect("w1");
        let verified = verify_entry_jar(&good_jar, &legit_fp, &work1).expect("legit jar should verify");
        assert_eq!(verified, entry_json);

        // 2. P0-1 multi-certificate CMS bypass: attacker signs forged entry.jar with `evil_key`/`evil_cert`
        //    and embeds `legit_cert` as an extra certificate inside SignedData. MUST FAIL!
        let multicert_jar = build_signed_entry_jar(
            tmp.path(),
            &SignedEntryJarSpec {
                jar_name: "multicert-attack.jar",
                entry_json,
                signer_key: &evil_key,
                signer_cert: &evil_cert,
                extra_cert: Some(&legit_cert),
                digest_alg: "sha256",
                extra_file: None,
                sig_stem_override: None,
            },
        );
        let work2 = tmp.path().join("w2");
        fs::create_dir_all(&work2).expect("w2");
        assert!(verify_entry_jar(&multicert_jar, &legit_fp, &work2).is_err(), "multi-cert CMS bypass must be rejected");

        // 3. P1-5 weak SHA-1 CMS digest MUST FAIL.
        let sha1_jar = build_signed_entry_jar(
            tmp.path(),
            &SignedEntryJarSpec {
                jar_name: "sha1.jar",
                entry_json,
                signer_key: &legit_key,
                signer_cert: &legit_cert,
                extra_cert: None,
                digest_alg: "sha1",
                extra_file: None,
                sig_stem_override: None,
            },
        );
        let work3 = tmp.path().join("w3");
        fs::create_dir_all(&work3).expect("w3");
        assert!(verify_entry_jar(&sha1_jar, &legit_fp, &work3).is_err(), "SHA-1 CMS signature must be rejected");

        // 4. P1-1 unexpected unsigned extra entry inside entry.jar MUST FAIL.
        let extra_jar = build_signed_entry_jar(
            tmp.path(),
            &SignedEntryJarSpec {
                jar_name: "extra.jar",
                entry_json,
                signer_key: &legit_key,
                signer_cert: &legit_cert,
                extra_cert: None,
                digest_alg: "sha256",
                extra_file: Some(("evil.bin", b"payload")),
                sig_stem_override: None,
            },
        );
        let work4 = tmp.path().join("w4");
        fs::create_dir_all(&work4).expect("w4");
        assert!(verify_entry_jar(&extra_jar, &legit_fp, &work4).is_err(), "unexpected unsigned entry must be rejected");

        // 5. P1-1 mismatched META-INF/*.SF vs *.RSA stem MUST FAIL.
        let mismatch_jar = build_signed_entry_jar(
            tmp.path(),
            &SignedEntryJarSpec {
                jar_name: "mismatch.jar",
                entry_json,
                signer_key: &legit_key,
                signer_cert: &legit_cert,
                extra_cert: None,
                digest_alg: "sha256",
                extra_file: None,
                sig_stem_override: Some("OTHERKEY"),
            },
        );
        let work5 = tmp.path().join("w5");
        fs::create_dir_all(&work5).expect("w5");
        assert!(verify_entry_jar(&mismatch_jar, &legit_fp, &work5).is_err(), "mismatched SF/RSA stem must be rejected");
    }
}
