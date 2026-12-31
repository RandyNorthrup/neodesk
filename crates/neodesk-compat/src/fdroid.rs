// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Native NeoDesk OS signed F-Droid & `IzzyOnDroid` CLI package manager (`fdroid`, `#186`).
//!
//! Cryptographically verifies every repository's `entry.jar` PKCS#7 CMS signature against the
//! repository's single pinned X.509 SHA-256 certificate (`-binary -nointern -certfile`), validates
//! ASN.1 DER CMS digest & signature algorithm OIDs against a strict SHA-256/384/512 allowlist,
//! checks X.509 certificate validity windows in pure Rust, audits ZIP structure (EOCD comment
//! length, LFH-vs-CD cross-checks, zero duplicates/case-collisions/symlinks/ZIP64/Janus), checks
//! `MANIFEST.MF` & `*.SF` SHA-256 digests, enforces monotonic `entry.timestamp` anti-rollback
//! state bound to `(base_url, cert_sha256)`, verifies `index-v2.json` SHA-256 on every load,
//! verifies downloaded `.apk` SHA-256, `AndroidManifest.xml` (`packageName` & `versionCode`
//! directly via AXML), full cryptographic APK Signature Scheme v2/v3/v3.1 (1 MiB chunked Merkle
//! digest + SPKI cert binding + signature verification) or full v1 JAR entry-by-entry verification
//! against `manifest.signer.sha256`, and upgrade signer continuity.

use std::fs::{self, File};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use neodesk_compat_core::android::{extract_package_icon, is_valid_package_name, parse_axml};
use neodesk_compat_core::fdroid::{
    ApkChunkedDigestAlgo, ApkSchemeSigner, FdroidPackage, FdroidRepo, FdroidRepoConfig, FdroidRepoState, FdroidState,
    ValidatedZipArchive, ValidatedZipEntry, bytes_to_hex, compute_apk_v2_chunked_digest, encode_base64_standard,
    inspect_zip_security, is_safe_https_url, is_valid_repo_id, normalize_sha256, parse_apk_signing_block,
    parse_entry_json, parse_index_v2, parse_iso8601_utc_epoch, parse_jar_manifest_all_sha256,
    parse_jar_manifest_header, sanitize_terminal_text, search_packages, sha256_bytes, split_pem_certificates,
    verify_cms_der_algorithms,
};
use neodesk_compat_core::pkgmgr::{InstalledPackage, PackageLedger, PkgSource, package_ledger_path};
use neodesk_core::paths::XdgDirs;
use neodesk_core::restrictions::AccountRestrictions;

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
const MAX_APK_MEMBER_BYTES: usize = 256 * 1024 * 1024;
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

fn invalidate_repo_cache_and_state(dirs: &XdgDirs, repo_id: &str) {
    let _ = fs::remove_file(repo_index_cache_path(dirs, repo_id));
    let state_path = FdroidState::state_path(dirs);
    if let Ok(mut state) = FdroidState::load(&state_path)
        && state.repos.remove(repo_id).is_some()
    {
        let _ = state.save(&state_path);
    }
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

/// Extract a single already-audited ZIP member cleanly with hard byte-cap enforcement.
fn extract_validated_zip_member(
    archive: &Path,
    zip: &ValidatedZipArchive,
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

    // Stored (method 0): read directly from the LFH-validated `data_offset` without spawning a subprocess.
    if entry.compression_method == 0 {
        if entry.compressed_size != entry.uncompressed_size
            || entry.data_offset.saturating_add(entry.compressed_size) > zip.cd_offset
        {
            return Err(format!("ZIP stored member {:?} bounds failed validation", entry.name));
        }
        let mut file = File::open(archive).map_err(|e| format!("open {}: {e}", archive.display()))?;
        file.seek(SeekFrom::Start(entry.data_offset)).map_err(|e| format!("seek member data: {e}"))?;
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

/// Verify an X.509 certificate PEM file is within its validity window (`notBefore <= now <= notAfter`)
/// using OpenSSL `-checkend 0` and `-dateopt iso_8601` parsed in pure Rust (zero locale/`date` dependency).
fn verify_cert_validity_dates(cert_pem_path: &Path) -> Result<(), String> {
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

    let start_out = Command::new(OPENSSL)
        .args(["x509", "-noout", "-startdate", "-dateopt", "iso_8601", "-in"])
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
    let not_before_secs = parse_iso8601_utc_epoch(raw_date)?;
    if not_before_secs > epoch_now().saturating_add(300) {
        return Err("signing certificate is not yet valid (notBefore is in the future)".to_owned());
    }
    Ok(())
}

/// Extract individual certificates from a PKCS#7 DER block, verify their SHA-256 fingerprints
/// individually, validate CMS ASN.1 DER algorithms against the strict SHA-256/384/512 allowlist,
/// isolate the single certificate matching `allowed_fingerprints`, verify its validity window
/// when `check_dates` is true, and verify the detached CMS signature over `sf_path` with
/// `-binary -nointern -certfile <pinned_cert>`.
///
/// Returns `(verified_fingerprint_hex, verified_sf_bytes)`.
fn verify_detached_pkcs7_signature(
    sig_path: &Path,
    sf_path: &Path,
    allowed_fingerprints: &[String],
    work_dir: &Path,
    check_dates: bool,
) -> Result<(String, Vec<u8>), String> {
    if allowed_fingerprints.is_empty() {
        return Err("PKCS#7 signature verification requires at least one pinned certificate SHA-256".to_owned());
    }
    let sig_bytes = fs::read(sig_path).map_err(|e| format!("read sig: {e}"))?;
    if sig_bytes.is_empty() || sig_bytes.len() > MAX_SIG_BLOCK_BYTES {
        return Err(format!("PKCS#7 signature block size out of bounds ({} bytes)", sig_bytes.len()));
    }

    // Pure-Rust ASN.1 DER strict allowlist check over SignedData.digestAlgorithms & SignerInfos (`P1-D`).
    verify_cms_der_algorithms(&sig_bytes)?;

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
    let pem_blocks = split_pem_certificates(&String::from_utf8_lossy(&pkcs7.stdout))?;
    if pem_blocks.len() > 8 {
        return Err("PKCS#7 block embeds too many certificates (maximum 8 allowed)".to_owned());
    }

    // Hash EVERY embedded certificate individually so an attacker cannot hide a second signing cert (`P0-1`).
    let mut matched_cert: Option<(String, PathBuf)> = None;
    for (idx, pem) in pem_blocks.iter().enumerate() {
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
        if allowed_fingerprints.iter().any(|want| want == &got_fp) {
            if matched_cert.is_some() {
                return Err("ambiguous duplicate pinned certificate inside PKCS#7 block".to_owned());
            }
            matched_cert = Some((got_fp, cert_file));
        }
    }

    let (verified_fp, pinned_cert_path) = matched_cert.ok_or_else(|| {
        "signing certificate mismatch: no embedded certificate matches pinned SHA-256 fingerprint".to_owned()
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

    // 1. Audit ZIP structure (EOCD, LFH-vs-CD, duplicates, symlinks, Janus) BEFORE extracting (`P1-1`/`P1-E`).
    let zip = inspect_zip_security(jar_path, MAX_ENTRY_JAR_BYTES, 32, MAX_ENTRY_JAR_BYTES)?;

    let mut manifest_entry: Option<&ValidatedZipEntry> = None;
    let mut entry_json_entry: Option<&ValidatedZipEntry> = None;
    let mut sf_entry: Option<(String, &ValidatedZipEntry)> = None;
    let mut sig_entry: Option<(String, &ValidatedZipEntry)> = None;

    for entry in &zip.entries {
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
    let sig_bytes = extract_validated_zip_member(jar_path, &zip, sig_zip, MAX_SIG_BLOCK_BYTES)?;
    let sf_bytes = extract_validated_zip_member(jar_path, &zip, sf_zip, MAX_ENTRY_MEMBER_BYTES)?;
    let manifest_bytes = extract_validated_zip_member(jar_path, &zip, manifest_zip, MAX_ENTRY_MEMBER_BYTES)?;
    let entry_json_bytes = extract_validated_zip_member(jar_path, &zip, entry_json_zip, MAX_ENTRY_MEMBER_BYTES)?;

    let sig_path = work_dir.join("entry.sig");
    let sf_path = work_dir.join("entry.sf");
    fs::write(&sig_path, &sig_bytes).map_err(|e| format!("write sig: {e}"))?;
    fs::write(&sf_path, &sf_bytes).map_err(|e| format!("write sf: {e}"))?;

    // 3. Cryptographically verify PKCS#7 CMS signature against ONLY the single pinned cert (`P0-1`, `P1-D`).
    let (_verified_fp, verified_sf_bytes) =
        verify_detached_pkcs7_signature(&sig_path, &sf_path, &[want_fp], work_dir, true)?;

    // 4. Verify MANIFEST.MF SHA-256 matches SHA-256-Digest-Manifest in the verified .SF payload.
    let sf_text = std::str::from_utf8(&verified_sf_bytes).map_err(|_| "META-INF/*.SF is not UTF-8".to_owned())?;
    let expected_manifest_b64 = parse_jar_manifest_header(sf_text, None, "SHA-256-Digest-Manifest")?
        .ok_or_else(|| "META-INF/*.SF missing SHA-256-Digest-Manifest".to_owned())?;
    let actual_manifest_b64 = encode_base64_standard(&sha256_bytes(&manifest_bytes));
    if actual_manifest_b64 != expected_manifest_b64 {
        return Err("MANIFEST.MF SHA-256 digest does not match signed .SF header".to_owned());
    }

    // 5. Verify entry.json SHA-256 matches SHA-256-Digest in MANIFEST.MF.
    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|_| "MANIFEST.MF is not UTF-8".to_owned())?;
    let expected_entry_b64 = parse_jar_manifest_header(manifest_text, Some("entry.json"), "SHA-256-Digest")?
        .ok_or_else(|| "MANIFEST.MF missing SHA-256-Digest for entry.json".to_owned())?;
    let actual_entry_b64 = encode_base64_standard(&sha256_bytes(&entry_json_bytes));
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

    // Anti-rollback & future-timestamp defense (`P1-3`), scoped to matching `(base_url, cert_sha256)`.
    let now_ms = epoch_now_ms();
    if entry.timestamp > now_ms.saturating_add(MAX_FUTURE_SKEW_MS) {
        return Err(format!("rejected future-dated repository index for {}", repo.id));
    }
    if let Some(prev) = state.repos.get(&repo.id)
        && (prev.base_url.is_empty() || (prev.base_url == repo.base_url && prev.cert_sha256 == repo.cert_sha256))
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
            FdroidRepoState {
                last_timestamp: entry.timestamp,
                last_index_sha256: entry.index_sha256,
                base_url: repo.base_url.clone(),
                cert_sha256: repo.cert_sha256.clone(),
            },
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
    fs::rename(&staged, &cache_path).map_err(|e| {
        let _ = fs::remove_file(&staged);
        format!("install index cache: {e}")
    })?;

    state.repos.insert(
        repo.id.clone(),
        FdroidRepoState {
            last_timestamp: entry.timestamp,
            last_index_sha256: entry.index_sha256,
            base_url: repo.base_url.clone(),
            cert_sha256: repo.cert_sha256.clone(),
        },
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
                    && st.base_url == repo.base_url
                    && st.cert_sha256 == repo.cert_sha256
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

// ---------------------------------------------------------------------------
// Complete Cryptographic APK Verification (v2/v3/v3.1 AND v1 full entry check)
// ---------------------------------------------------------------------------

struct ApkSigAlgSpec {
    digest_algo: ApkChunkedDigestAlgo,
    openssl_md: &'static str,
    rsa_pss_saltlen: Option<&'static str>,
    rank: u8,
}

fn apk_v2_sig_alg_spec(alg_id: u32) -> Option<ApkSigAlgSpec> {
    match alg_id {
        // RSASSA-PSS with SHA2-512
        0x0102 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha512,
            openssl_md: "-sha512",
            rsa_pss_saltlen: Some("64"),
            rank: 7,
        }),
        // RSASSA-PSS with SHA2-256
        0x0101 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha256,
            openssl_md: "-sha256",
            rsa_pss_saltlen: Some("32"),
            rank: 6,
        }),
        // ECDSA with SHA2-512
        0x0202 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha512,
            openssl_md: "-sha512",
            rsa_pss_saltlen: None,
            rank: 5,
        }),
        // ECDSA with SHA2-256
        0x0201 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha256,
            openssl_md: "-sha256",
            rsa_pss_saltlen: None,
            rank: 4,
        }),
        // RSASSA-PKCS1-v1_5 with SHA2-512
        0x0104 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha512,
            openssl_md: "-sha512",
            rsa_pss_saltlen: None,
            rank: 3,
        }),
        // RSASSA-PKCS1-v1_5 with SHA2-256
        0x0103 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha256,
            openssl_md: "-sha256",
            rsa_pss_saltlen: None,
            rank: 2,
        }),
        // DSA with SHA2-256
        0x0301 => Some(ApkSigAlgSpec {
            digest_algo: ApkChunkedDigestAlgo::ChunkedSha256,
            openssl_md: "-sha256",
            rsa_pss_saltlen: None,
            rank: 1,
        }),
        _ => None,
    }
}

struct ApkV2VerifyCtx<'a> {
    apk_path: &'a Path,
    zip: &'a ValidatedZipArchive,
    block_start: u64,
    work_dir: &'a Path,
    sha256_cache: Option<Vec<u8>>,
    sha512_cache: Option<Vec<u8>>,
}

fn verify_apk_v2_signer(
    ctx: &mut ApkV2VerifyCtx<'_>,
    signer: &ApkSchemeSigner,
    signer_idx: usize,
) -> Result<String, String> {
    let leaf_cert =
        signer.certificates.first().ok_or_else(|| "APK v2/v3 signer missing leaf certificate".to_owned())?;
    let cert_fp = bytes_to_hex(&sha256_bytes(leaf_cert));

    // 1. Extract leaf certificate's SPKI DER public key and verify exact match against `signer.public_key_der`.
    let cert_der_path = ctx.work_dir.join(format!("v2-cert-{signer_idx}.der"));
    let pub_pem_path = ctx.work_dir.join(format!("v2-pub-{signer_idx}.pem"));
    fs::write(&cert_der_path, leaf_cert).map_err(|e| format!("write cert der: {e}"))?;

    let pub_pem_out = Command::new(OPENSSL)
        .args(["x509", "-inform", "DER", "-pubkey", "-noout", "-in"])
        .arg(&cert_der_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("extract cert pubkey: {e}"))?;
    if !pub_pem_out.status.success() {
        return Err("failed to extract X.509 public key from APK v2/v3 leaf certificate".to_owned());
    }
    fs::write(&pub_pem_path, &pub_pem_out.stdout).map_err(|e| format!("write pub pem: {e}"))?;

    let cert_spki_out = Command::new(OPENSSL)
        .args(["pkey", "-pubin", "-inform", "PEM", "-outform", "DER", "-in"])
        .arg(&pub_pem_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("encode cert SPKI DER: {e}"))?;
    if !cert_spki_out.status.success() || cert_spki_out.stdout.as_slice() != signer.public_key_der.as_slice() {
        return Err("APK v2/v3 signer public_key does not match leaf X.509 certificate".to_owned());
    }

    // 2. Choose the strongest supported signature algorithm present in `signer.signatures`.
    let (best_alg, best_sig, spec) = signer
        .signatures
        .iter()
        .filter_map(|(alg, sig)| apk_v2_sig_alg_spec(*alg).map(|sp| (*alg, sig, sp)))
        .max_by_key(|(_, _, sp)| sp.rank)
        .ok_or_else(|| "APK v2/v3 signer has no supported SHA-256/512 signature algorithm".to_owned())?;

    // 3. Verify signature over `signed_data_bytes` using the certificate's public key.
    let sd_path = ctx.work_dir.join(format!("v2-sd-{signer_idx}.bin"));
    let sig_path = ctx.work_dir.join(format!("v2-sig-{signer_idx}.bin"));
    fs::write(&sd_path, &signer.signed_data_bytes).map_err(|e| format!("write signed_data: {e}"))?;
    fs::write(&sig_path, best_sig).map_err(|e| format!("write signature: {e}"))?;

    let mut cmd = Command::new(OPENSSL);
    cmd.arg("dgst").arg(spec.openssl_md).arg("-verify").arg(&pub_pem_path);
    if let Some(saltlen) = spec.rsa_pss_saltlen {
        cmd.args(["-sigopt", "rsa_padding_mode:pss", "-sigopt", &format!("rsa_pss_saltlen:{saltlen}")]);
    }
    cmd.arg("-signature").arg(&sig_path).arg("--").arg(&sd_path);
    let verify_out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("run openssl dgst -verify: {e}"))?;
    if !verify_out.status.success() {
        return Err(format!(
            "APK v2/v3 cryptographic signature verification failed (alg 0x{best_alg:04x}): {}",
            String::from_utf8_lossy(&verify_out.stderr).trim()
        ));
    }

    // 4. Verify the signed content digest in `signed_data.digests` matches the APK's 1 MiB chunked Merkle hash.
    let expected_digest =
        signer.digests.iter().find(|(alg, _)| *alg == best_alg).map(|(_, d)| d.as_slice()).ok_or_else(|| {
            format!("APK v2/v3 signed_data missing digest matching verified signature 0x{best_alg:04x}")
        })?;

    let computed_digest = match spec.digest_algo {
        ApkChunkedDigestAlgo::ChunkedSha256 => {
            if ctx.sha256_cache.is_none() {
                ctx.sha256_cache = Some(compute_apk_v2_chunked_digest(
                    ctx.apk_path,
                    ctx.zip,
                    ctx.block_start,
                    ApkChunkedDigestAlgo::ChunkedSha256,
                )?);
            }
            ctx.sha256_cache.as_deref().unwrap_or(&[])
        }
        ApkChunkedDigestAlgo::ChunkedSha512 => {
            if ctx.sha512_cache.is_none() {
                ctx.sha512_cache = Some(compute_apk_v2_chunked_digest(
                    ctx.apk_path,
                    ctx.zip,
                    ctx.block_start,
                    ApkChunkedDigestAlgo::ChunkedSha512,
                )?);
            }
            ctx.sha512_cache.as_deref().unwrap_or(&[])
        }
    };
    if computed_digest != expected_digest {
        return Err("APK v2/v3 Merkle content digest mismatch (APK bytes were modified)".to_owned());
    }

    Ok(cert_fp)
}

/// Complete v1 JAR cryptographic APK verifier: verifies CMS signature over `META-INF/*.SF`,
/// verifies `META-INF/MANIFEST.MF` digest against `.SF`, AND verifies the SHA-256 digest of
/// EVERY non-`META-INF/` entry in the APK against `MANIFEST.MF`.
fn verify_apk_v1_full(
    apk_path: &Path,
    zip: &ValidatedZipArchive,
    expected_signers: &[String],
    work_dir: &Path,
) -> Result<String, String> {
    let mut manifest_entry: Option<&ValidatedZipEntry> = None;
    let mut sf_entry: Option<(String, &ValidatedZipEntry)> = None;
    let mut sig_entry: Option<(String, &ValidatedZipEntry)> = None;

    for entry in &zip.entries {
        if entry.is_dir {
            continue;
        }
        if entry.name == "META-INF/MANIFEST.MF" {
            manifest_entry = Some(entry);
        } else if let Some(rest) = entry.name.strip_prefix("META-INF/")
            && is_safe_meta_inf_filename(rest)
        {
            let p = Path::new(rest);
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase();
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
            if ext == "SF" && !stem.is_empty() {
                if sf_entry.is_some() {
                    return Err("v1 APK contains multiple META-INF/*.SF signature files".to_owned());
                }
                sf_entry = Some((stem, entry));
            } else if matches!(ext.as_str(), "RSA" | "DSA" | "EC") && !stem.is_empty() {
                if sig_entry.is_some() {
                    return Err("v1 APK contains multiple META-INF/*.{RSA,DSA,EC} blocks".to_owned());
                }
                sig_entry = Some((stem, entry));
            }
        }
    }

    let manifest_zip = manifest_entry.ok_or_else(|| "v1 APK missing META-INF/MANIFEST.MF".to_owned())?;
    let (sf_stem, sf_zip) = sf_entry.ok_or_else(|| "v1 APK missing META-INF/*.SF".to_owned())?;
    let (sig_stem, sig_zip) = sig_entry.ok_or_else(|| "v1 APK missing META-INF/*.{RSA,DSA,EC}".to_owned())?;
    if sf_stem != sig_stem {
        return Err(format!("v1 APK signature pair mismatch ({sf_stem}.SF vs {sig_stem})"));
    }

    let apk_sig_dir = work_dir.join("apk-v1-verify");
    fs::create_dir_all(&apk_sig_dir).map_err(|e| format!("mkdir apk-v1-verify: {e}"))?;
    let sig_bytes = extract_validated_zip_member(apk_path, zip, sig_zip, MAX_SIG_BLOCK_BYTES)?;
    let sf_bytes = extract_validated_zip_member(apk_path, zip, sf_zip, 4 * 1024 * 1024)?;
    let manifest_bytes = extract_validated_zip_member(apk_path, zip, manifest_zip, 8 * 1024 * 1024)?;

    let sig_file = apk_sig_dir.join("apk.sig");
    let sf_file = apk_sig_dir.join("apk.sf");
    fs::write(&sig_file, &sig_bytes).map_err(|e| format!("write apk.sig: {e}"))?;
    fs::write(&sf_file, &sf_bytes).map_err(|e| format!("write apk.sf: {e}"))?;

    // Historical Android v1 APK signing certificates may have passed expiry per Android spec,
    // so pin strictly to `expected_signers` while verifying strong DER algorithms & CMS signature.
    let (verified_fp, verified_sf_bytes) =
        verify_detached_pkcs7_signature(&sig_file, &sf_file, expected_signers, &apk_sig_dir, false)?;

    // Verify MANIFEST.MF against signed `.SF` header.
    let sf_text = std::str::from_utf8(&verified_sf_bytes).map_err(|_| "APK META-INF/*.SF is not UTF-8".to_owned())?;
    let expected_manifest_b64 = parse_jar_manifest_header(sf_text, None, "SHA-256-Digest-Manifest")?
        .ok_or_else(|| "APK META-INF/*.SF missing SHA-256-Digest-Manifest".to_owned())?;
    let actual_manifest_b64 = encode_base64_standard(&sha256_bytes(&manifest_bytes));
    if actual_manifest_b64 != expected_manifest_b64 {
        return Err("APK META-INF/MANIFEST.MF SHA-256 does not match signed .SF".to_owned());
    }

    // Verify EVERY non-signature APK entry against MANIFEST.MF SHA-256-Digest.
    let manifest_text = std::str::from_utf8(&manifest_bytes).map_err(|_| "APK MANIFEST.MF is not UTF-8".to_owned())?;
    let manifest_digests = parse_jar_manifest_all_sha256(manifest_text)?;
    let sf_name = format!("META-INF/{sf_stem}.SF");
    let sig_name = sig_zip.name.as_str();

    for entry in &zip.entries {
        if entry.is_dir || entry.name == "META-INF/MANIFEST.MF" || entry.name == sf_name || entry.name == sig_name {
            continue;
        }
        let expected_b64 = manifest_digests
            .get(&entry.name)
            .ok_or_else(|| format!("v1 APK contains unsigned entry {:?} missing from MANIFEST.MF", entry.name))?;
        let member_bytes = extract_validated_zip_member(apk_path, zip, entry, MAX_APK_MEMBER_BYTES)?;
        let actual_b64 = encode_base64_standard(&sha256_bytes(&member_bytes));
        if &actual_b64 != expected_b64 {
            return Err(format!("v1 APK entry {:?} SHA-256 digest mismatch against MANIFEST.MF", entry.name));
        }
    }

    Ok(verified_fp)
}

/// Verify downloaded APK ZIP safety, `AndroidManifest.xml` identity (`packageName` & `versionCode`
/// parsed directly via AXML with zero fallback), and complete cryptographic APK signature against
/// non-empty `expected_signers`.
///
/// Verification order:
/// 1. `/usr/bin/apksigner` if installed.
/// 2. APK Signature Scheme v2/v3/v3.1 full cryptographic verification (1 MiB chunked Merkle digest,
///    X.509 SPKI binding, and signature verification) — checked BEFORE v1 so dual-signed APKs with
///    a legacy SHA-1 v1 block and SHA-256 v2/v3 block verify cleanly without regressing.
/// 3. Full v1 JAR cryptographic verification (CMS over `.SF` + `MANIFEST.MF` + every APK entry).
///
/// Returns the verified signing certificate SHA-256 fingerprint.
fn verify_downloaded_apk(
    apk_path: &Path,
    expected_pkg_id: &str,
    expected_version_code: i64,
    expected_signers: &[String],
    work_dir: &Path,
) -> Result<String, String> {
    if expected_signers.is_empty() {
        return Err("APK verification failed closed: signed index did not provide manifest.signer.sha256".to_owned());
    }

    // 1. Audit ZIP structure (EOCD, LFH-vs-CD, duplicates, case collisions, symlinks, Janus, zip bombs).
    let zip = inspect_zip_security(apk_path, MAX_APK_BYTES, 65_536, MAX_APK_UNCOMPRESSED_BYTES)?;

    // 2. Parse `AndroidManifest.xml` directly via AXML (never falling back to `manifest.json` or filename).
    let manifest_zip = zip
        .entries
        .iter()
        .find(|e| !e.is_dir && e.name == "AndroidManifest.xml")
        .ok_or_else(|| "APK is missing AndroidManifest.xml".to_owned())?;
    let axml_bytes = extract_validated_zip_member(apk_path, &zip, manifest_zip, 4 * 1024 * 1024)?;
    let axml = parse_axml(&axml_bytes);
    let actual_pkg =
        axml.package_name.as_deref().ok_or_else(|| "APK AndroidManifest.xml missing package attribute".to_owned())?;
    if actual_pkg != expected_pkg_id {
        return Err(format!(
            "APK AndroidManifest.xml package mismatch (APK declares {actual_pkg:?}, index declared {expected_pkg_id:?})"
        ));
    }
    if expected_version_code > 0 {
        let want_vc = u64::try_from(expected_version_code).unwrap_or(0);
        let actual_vc = axml
            .version_code
            .ok_or_else(|| "APK AndroidManifest.xml missing android:versionCode attribute".to_owned())?;
        if actual_vc != want_vc {
            return Err(format!(
                "APK AndroidManifest.xml versionCode mismatch (APK declares {actual_vc}, index declared {want_vc})"
            ));
        }
    }

    // 3a. Use `apksigner` when installed on the host.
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
        let matched = found_fps.iter().find(|fp| expected_signers.contains(fp)).cloned();
        return matched.ok_or_else(|| {
            format!("APK signer SHA-256 mismatch (got {}, expected index signer)", found_fps.join(", "))
        });
    }

    // 3b. Full cryptographic APK Signature Scheme v2/v3/v3.1 verification (preferred over v1).
    if let Some(sig_block) = parse_apk_signing_block(apk_path, &zip)? {
        for entry in &zip.entries {
            if entry.data_offset.saturating_add(entry.compressed_size) > sig_block.block_start {
                return Err(format!(
                    "APK ZIP entry '{}' overlaps unhashed APK Signing Block Section 2",
                    sanitize_terminal_text(&entry.name)
                ));
            }
        }
        let v2_dir = work_dir.join("apk-v2-verify");
        fs::create_dir_all(&v2_dir).map_err(|e| format!("mkdir apk-v2-verify: {e}"))?;
        let mut ctx = ApkV2VerifyCtx {
            apk_path,
            zip: &zip,
            block_start: sig_block.block_start,
            work_dir: &v2_dir,
            sha256_cache: None,
            sha512_cache: None,
        };
        let mut verified_fps = Vec::new();
        for (idx, signer) in sig_block.signers.iter().enumerate() {
            verified_fps.push(verify_apk_v2_signer(&mut ctx, signer, idx)?);
        }
        if sig_block.scheme_id == neodesk_compat_core::fdroid::APK_SIG_V2_BLOCK_ID
            && !verified_fps.iter().all(|fp| expected_signers.contains(fp))
        {
            return Err(format!("APK v2 contains unpinned extra signer(s) ({})", verified_fps.join(", ")));
        }
        let matched = verified_fps.iter().find(|fp| expected_signers.contains(fp)).cloned();
        return matched.ok_or_else(|| {
            format!("APK v2/v3 signer SHA-256 mismatch (got {}, expected index signer)", verified_fps.join(", "))
        });
    }

    // 3c. Fallback for v1-only APKs: full CMS + MANIFEST.MF + every non-META-INF entry verification.
    verify_apk_v1_full(apk_path, &zip, expected_signers, work_dir)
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
        fs::rename(&staged_apk, &dest_apk).map_err(|e| {
            let _ = fs::remove_file(&staged_apk);
            format!("install APK to {}: {e}", dest_apk.display())
        })?;

        let icons_dir = dirs.data_home.join("icons/neodesk-android");
        let _ = fs::create_dir_all(&icons_dir);
        let mut icon_value = "application-x-executable".to_owned();
        let icon_path = icons_dir.join(format!("{}.png", pkg.package_id));
        if extract_package_icon(&dest_apk, &icon_path).is_ok() {
            icon_value = icon_path.to_string_lossy().into_owned();
        } else if let (Some(icon_url), Some(want_sha)) = (pkg.icon_url(), pkg.icon_sha256.as_deref()) {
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

    let _ = crate::android::install_android_package_only(dirs, apk_path, &|_| {})?;
    Ok(apk_path.to_path_buf())
}

fn uninstall_apk_natively(dirs: &XdgDirs, pkg_id: &str) -> Result<(), String> {
    let atl_apk = atl_installed_apks_dir(dirs).join(format!("{pkg_id}.apk"));
    let desktop_path = dirs.data_home.join(format!("applications/neodesk-android-{pkg_id}.desktop"));
    let icon_path = dirs.data_home.join(format!("icons/neodesk-android/{pkg_id}.png"));
    let had_atl = atl_apk.is_file();
    if had_atl {
        fs::remove_file(&atl_apk).map_err(|e| format!("remove {}: {e}", atl_apk.display()))?;
        let splits_dir = atl_installed_apks_dir(dirs).join(format!("{pkg_id}.splits"));
        if splits_dir.is_dir() {
            let _ = fs::remove_dir_all(&splits_dir);
        }
        // ATL stores runtime app data under `<data_home>/android_translation_layer/<pkg_id>.apk_`.
        for data_name in [format!("{pkg_id}.apk_"), pkg_id.to_owned()] {
            let app_data = dirs.data_home.join("android_translation_layer").join(data_name);
            if app_data.is_dir() {
                let _ = fs::remove_dir_all(&app_data);
            }
        }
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
    // Defense-in-depth policy enforcement (`P2-B`) even if invoked outside `main.rs`.
    if AccountRestrictions::load_current_user().web_filter_active() {
        return Err("mobile apps are disabled while website filtering is active on this account".to_owned());
    }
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
    out_line("Verified APK SHA-256, AndroidManifest.xml identity, and cryptographic signature.");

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
    out_line("  update                                        Verify signed entry.jar & refresh repo indices");
    out_line("  search <query>                                Search F-Droid & IzzyOnDroid packages");
    out_line("  show|info <package-id>                        Show package details, SHA-256 & version");
    out_line("  install [--repo ID] <package-id>              Verify SHA-256 + signature & install APK");
    out_line("  list                                          List installed F-Droid / IzzyOnDroid apps");
    out_line("  upgrade [package-id]                          Upgrade installed F-Droid / IzzyOnDroid apps");
    out_line("  uninstall <package-id>                        Uninstall app and remove desktop launcher");
    out_line("  repo list|add|remove ...                      Manage pinned signed repositories");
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
        "update" | "refresh" => match load_all_packages(dirs, &cfg, true) {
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
            match load_all_packages(dirs, &cfg, false) {
                Ok(pkgs) => {
                    let hits = search_packages(&pkgs, &query, 40);
                    if hits.is_empty() {
                        out_line(&format!("No packages matching '{}'.", sanitize_terminal_text(&query)));
                        return ExitCode::SUCCESS;
                    }
                    out_line(&format!(
                        "{:<26} {:<36} {:<12} {:<12} {}",
                        "Name", "Package ID", "Version", "Repo", "Summary"
                    ));
                    out_line(&"-".repeat(110));
                    for p in hits {
                        let ver = p.best_release(host_arch()).map_or("-", |r| r.version_name.as_str());
                        out_line(&format!(
                            "{:<26} {:<36} {:<12} {:<12} {}",
                            truncate_col(&sanitize_terminal_text(&p.name), 25),
                            truncate_col(&sanitize_terminal_text(&p.package_id), 35),
                            truncate_col(&sanitize_terminal_text(ver), 11),
                            truncate_col(&p.repo_id, 11),
                            truncate_col(&sanitize_terminal_text(&p.summary), 38),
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
                    let found = pkgs
                        .iter()
                        .find(|p| p.package_id.eq_ignore_ascii_case(query))
                        .or_else(|| pkgs.iter().find(|p| p.name.eq_ignore_ascii_case(query)));
                    let Some(pkg) = found else {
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
                                    err_line(&format!(
                                        "  {} ({})",
                                        sanitize_terminal_text(&m.package_id),
                                        sanitize_terminal_text(&m.repo_id)
                                    ));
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
            let installed: Vec<InstalledPackage> = ledger.list(Some(PkgSource::Fdroid)).into_iter().cloned().collect();
            if installed.is_empty() {
                out_line("No F-Droid / IzzyOnDroid packages installed.");
                return ExitCode::SUCCESS;
            }
            let pkgs = match load_all_packages(dirs, &cfg, true) {
                Ok(p) => p,
                Err(err) => {
                    err_line(&format!("fdroid upgrade failed: {err}"));
                    return ExitCode::FAILURE;
                }
            };
            let filter = rest.first().map(String::as_str);
            let mut upgraded = 0_usize;
            for item in installed {
                if let Some(f) = filter
                    && !item.id.eq_ignore_ascii_case(f)
                {
                    continue;
                }
                let Some(pkg) = pkgs.iter().find(|p| {
                    p.package_id == item.id
                        && item.bucket.as_deref().is_none_or(|origin| p.repo_id.eq_ignore_ascii_case(origin))
                }) else {
                    continue;
                };
                if let Some(rel) = pkg.best_release(host_arch())
                    && ((item.version_code > 0 && rel.version_code > item.version_code)
                        || (item.version_code == 0 && rel.version_name != item.version))
                {
                    match install_fdroid_package(dirs, pkg) {
                        Ok(rec) => {
                            out_line(&format!("Upgraded {} {} -> {}.", rec.id, item.version, rec.version));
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
                        invalidate_repo_cache_and_state(dirs, &id);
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
                let clean_id = id.to_ascii_lowercase();
                let before = cfg.repos.len();
                cfg.repos.retain(|r| !r.id.eq_ignore_ascii_case(&clean_id));
                if cfg.repos.len() == before {
                    err_line(&format!("fdroid repo remove: repository '{id}' not found."));
                    return ExitCode::FAILURE;
                }
                match cfg.save(&cfg_path) {
                    Ok(()) => {
                        invalidate_repo_cache_and_state(dirs, &clean_id);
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
            .expect("openssl req");
        assert!(ok.success(), "openssl req failed");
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
        let entry_b64 = encode_base64_standard(&sha256_bytes(spec.entry_json.as_bytes()));
        let manifest_text =
            format!("Manifest-Version: 1.0\r\n\r\nName: entry.json\r\nSHA-256-Digest: {entry_b64}\r\n\r\n");
        let manifest_path = meta.join("MANIFEST.MF");
        fs::write(&manifest_path, &manifest_text).expect("write manifest");
        let manifest_b64 = encode_base64_standard(&sha256_bytes(manifest_text.as_bytes()));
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

    fn build_axml_manifest(pkg: &str, version_code: Option<u32>) -> Vec<u8> {
        let mut strings: Vec<&str> = vec!["manifest", "package", pkg];
        if version_code.is_some() {
            strings.push("versionCode");
        }
        let mut str_data = Vec::new();
        let mut offsets = Vec::new();
        for s in &strings {
            offsets.push(u32::try_from(str_data.len()).expect("u32"));
            let utf16: Vec<u16> = s.encode_utf16().collect();
            str_data.extend_from_slice(&u16::try_from(utf16.len()).expect("u16").to_le_bytes());
            for ch in utf16 {
                str_data.extend_from_slice(&ch.to_le_bytes());
            }
            str_data.extend_from_slice(&0_u16.to_le_bytes());
        }
        while str_data.len() % 4 != 0 {
            str_data.push(0);
        }
        let strings_start = 28 + offsets.len() * 4;
        let sp_size = strings_start + str_data.len();
        let mut sp = Vec::with_capacity(sp_size);
        sp.extend_from_slice(&0x0001_u16.to_le_bytes());
        sp.extend_from_slice(&28_u16.to_le_bytes());
        sp.extend_from_slice(&u32::try_from(sp_size).expect("u32").to_le_bytes());
        sp.extend_from_slice(&u32::try_from(strings.len()).expect("u32").to_le_bytes());
        sp.extend_from_slice(&0_u32.to_le_bytes());
        sp.extend_from_slice(&0_u32.to_le_bytes()); // UTF-16
        sp.extend_from_slice(&u32::try_from(strings_start).expect("u32").to_le_bytes());
        sp.extend_from_slice(&0_u32.to_le_bytes());
        for off in offsets {
            sp.extend_from_slice(&off.to_le_bytes());
        }
        sp.extend_from_slice(&str_data);

        let attr_count: u16 = if version_code.is_some() { 2 } else { 1 };
        let elem_size: u32 = 36 + u32::from(attr_count) * 20;
        let mut elem = Vec::with_capacity(elem_size as usize);
        elem.extend_from_slice(&0x0102_u16.to_le_bytes());
        elem.extend_from_slice(&16_u16.to_le_bytes());
        elem.extend_from_slice(&elem_size.to_le_bytes());
        elem.extend_from_slice(&1_u32.to_le_bytes());
        elem.extend_from_slice(&0xffff_ffff_u32.to_le_bytes());
        elem.extend_from_slice(&0xffff_ffff_u32.to_le_bytes());
        elem.extend_from_slice(&0_u32.to_le_bytes()); // "manifest"
        elem.extend_from_slice(&20_u16.to_le_bytes());
        elem.extend_from_slice(&20_u16.to_le_bytes());
        elem.extend_from_slice(&attr_count.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        elem.extend_from_slice(&0_u16.to_le_bytes());
        // attr 0: package = pkg (string idx 2)
        elem.extend_from_slice(&0xffff_ffff_u32.to_le_bytes());
        elem.extend_from_slice(&1_u32.to_le_bytes());
        elem.extend_from_slice(&2_u32.to_le_bytes());
        elem.extend_from_slice(&8_u16.to_le_bytes());
        elem.push(0);
        elem.push(0x03); // TYPE_STRING
        elem.extend_from_slice(&2_u32.to_le_bytes());
        if let Some(vc) = version_code {
            elem.extend_from_slice(&0xffff_ffff_u32.to_le_bytes());
            elem.extend_from_slice(&3_u32.to_le_bytes());
            elem.extend_from_slice(&0xffff_ffff_u32.to_le_bytes());
            elem.extend_from_slice(&8_u16.to_le_bytes());
            elem.push(0);
            elem.push(0x10); // TYPE_INT_DEC
            elem.extend_from_slice(&vc.to_le_bytes());
        }

        let total = 8 + sp.len() + elem.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&0x0003_u16.to_le_bytes());
        out.extend_from_slice(&8_u16.to_le_bytes());
        out.extend_from_slice(&u32::try_from(total).expect("u32").to_le_bytes());
        out.extend_from_slice(&sp);
        out.extend_from_slice(&elem);
        out
    }

    fn append_len_prefixed(out: &mut Vec<u8>, data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).expect("u32").to_le_bytes());
        out.extend_from_slice(data);
    }

    fn sign_apk_scheme(
        base_zip: &[u8],
        signer_key: &Path,
        signer_cert: &Path,
        work: &Path,
        scheme_id: u32,
        corrupt_sig: bool,
    ) -> Vec<u8> {
        let is_v3 = scheme_id != neodesk_compat_core::fdroid::APK_SIG_V2_BLOCK_ID;
        let base_path = work.join("v2-base.apk");
        fs::write(&base_path, base_zip).expect("write base");
        let zip = inspect_zip_security(&base_path, MAX_APK_BYTES, 64, MAX_APK_BYTES).expect("audit base");

        let cert_der = Command::new(OPENSSL)
            .args(["x509", "-in"])
            .arg(signer_cert)
            .args(["-outform", "DER"])
            .output()
            .expect("cert der")
            .stdout;
        let pub_der = Command::new(OPENSSL)
            .args(["pkey", "-in"])
            .arg(signer_key)
            .args(["-pubout", "-outform", "DER"])
            .output()
            .expect("pub der")
            .stdout;

        // Compute exact 1 MiB chunked SHA-256 Merkle digest over [Section1, CD, EOCD(cd_offset=block_start)].
        let digest =
            compute_apk_v2_chunked_digest(&base_path, &zip, zip.cd_offset, ApkChunkedDigestAlgo::ChunkedSha256)
                .expect("merkle digest");

        // Build signed_data:
        // v2:      [digests][certificates][additional_attributes]
        // v3/v3.1: [digests][certificates][minSDK][maxSDK][additional_attributes]
        let mut dig_item = Vec::new();
        dig_item.extend_from_slice(&0x0103_u32.to_le_bytes()); // RSA-PKCS1v15-SHA256
        append_len_prefixed(&mut dig_item, &digest);
        let mut digests_seq = Vec::new();
        append_len_prefixed(&mut digests_seq, &dig_item);

        let mut certs_seq = Vec::new();
        append_len_prefixed(&mut certs_seq, &cert_der);

        let mut signed_data = Vec::new();
        append_len_prefixed(&mut signed_data, &digests_seq);
        append_len_prefixed(&mut signed_data, &certs_seq);
        if is_v3 {
            signed_data.extend_from_slice(&28_u32.to_le_bytes());
            signed_data.extend_from_slice(&u32::try_from(i32::MAX).expect("u32").to_le_bytes());
        }
        append_len_prefixed(&mut signed_data, &[]);

        let sd_path = work.join("sign-sd.bin");
        let sig_out = work.join("sign-sd.sig");
        fs::write(&sd_path, &signed_data).expect("write sd");
        let st = Command::new(OPENSSL)
            .args(["dgst", "-sha256", "-sign"])
            .arg(signer_key)
            .arg("-out")
            .arg(&sig_out)
            .arg("--")
            .arg(&sd_path)
            .status()
            .expect("dgst sign");
        assert!(st.success());
        let mut sig_bytes = fs::read(&sig_out).expect("read sig");
        if corrupt_sig {
            sig_bytes[0] ^= 0xff;
        }

        let mut sig_item = Vec::new();
        sig_item.extend_from_slice(&0x0103_u32.to_le_bytes());
        append_len_prefixed(&mut sig_item, &sig_bytes);
        let mut sigs_seq = Vec::new();
        append_len_prefixed(&mut sigs_seq, &sig_item);

        let mut signer = Vec::new();
        append_len_prefixed(&mut signer, &signed_data);
        if is_v3 {
            signer.extend_from_slice(&28_u32.to_le_bytes());
            signer.extend_from_slice(&u32::try_from(i32::MAX).expect("u32").to_le_bytes());
        }
        append_len_prefixed(&mut signer, &sigs_seq);
        append_len_prefixed(&mut signer, &pub_der);

        let mut signers_seq = Vec::new();
        append_len_prefixed(&mut signers_seq, &signer);
        let mut scheme_val = Vec::new();
        append_len_prefixed(&mut scheme_val, &signers_seq);

        let pair_len = u64::try_from(4 + scheme_val.len()).expect("u64");
        let block_size = 8 + pair_len + 8 + 16;
        let mut sig_block = Vec::new();
        sig_block.extend_from_slice(&block_size.to_le_bytes());
        sig_block.extend_from_slice(&pair_len.to_le_bytes());
        sig_block.extend_from_slice(&scheme_id.to_le_bytes());
        sig_block.extend_from_slice(&scheme_val);
        sig_block.extend_from_slice(&block_size.to_le_bytes());
        sig_block.extend_from_slice(b"APK Sig Block 42");

        let cd_off = usize::try_from(zip.cd_offset).expect("usize");
        let eocd_off = usize::try_from(zip.eocd_offset).expect("usize");
        let new_cd_off = u32::try_from(cd_off + sig_block.len()).expect("u32");
        let mut new_eocd = zip.eocd_bytes.clone();
        new_eocd[16..20].copy_from_slice(&new_cd_off.to_le_bytes());

        let mut signed_apk = Vec::new();
        signed_apk.extend_from_slice(&base_zip[..cd_off]);
        signed_apk.extend_from_slice(&sig_block);
        signed_apk.extend_from_slice(&base_zip[cd_off..eocd_off]);
        signed_apk.extend_from_slice(&new_eocd);
        signed_apk
    }

    #[test]
    fn verify_entry_jar_accepts_legit_and_blocks_multicert_bypass_sha1_and_tampering() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (legit_key, legit_cert, legit_fp) = gen_self_signed_cert(tmp.path(), "legit", "30");
        let (evil_key, evil_cert, _evil_fp) = gen_self_signed_cert(tmp.path(), "evil", "30");
        let entry_json = r#"{"timestamp":1798487695544,"index":{"name":"/index-v2.json","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":10,"numPackages":1}}"#;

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

    #[test]
    #[allow(clippy::too_many_lines)]
    fn verify_downloaded_apk_enforces_real_v2_merkle_signature_and_axml_strictness() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (legit_key, legit_cert, legit_fp) = gen_self_signed_cert(tmp.path(), "appdev", "30");
        let (_other_key, _other_cert, other_fp) = gen_self_signed_cert(tmp.path(), "other", "30");

        let stage = tmp.path().join("apk-stage");
        fs::create_dir_all(&stage).expect("mkdir");
        fs::write(stage.join("AndroidManifest.xml"), build_axml_manifest("com.example.demo", Some(42))).expect("axml");
        fs::write(stage.join("classes.dex"), b"dex\n035\0LEGIT_DEX_PAYLOAD").expect("dex");

        let raw_apk = tmp.path().join("raw.apk");
        let st = Command::new(BSDTAR)
            .args(["--format", "zip", "--options", "zip:compression=store", "-cf"])
            .arg(&raw_apk)
            .arg("-C")
            .arg(&stage)
            .args(["AndroidManifest.xml", "classes.dex"])
            .status()
            .expect("pack apk");
        assert!(st.success());
        let raw_bytes = fs::read(&raw_apk).expect("read raw");

        // 1. Valid v2-signed AND v3-signed APKs both verify cleanly.
        let v2_bytes = sign_apk_scheme(
            &raw_bytes,
            &legit_key,
            &legit_cert,
            tmp.path(),
            neodesk_compat_core::fdroid::APK_SIG_V2_BLOCK_ID,
            false,
        );
        let good_apk = tmp.path().join("good-v2.apk");
        fs::write(&good_apk, &v2_bytes).expect("write good v2");
        let w1 = tmp.path().join("apk-w1");
        fs::create_dir_all(&w1).expect("mkdir");
        let got_fp = verify_downloaded_apk(&good_apk, "com.example.demo", 42, std::slice::from_ref(&legit_fp), &w1)
            .expect("valid v2 APK must verify");
        assert_eq!(got_fp, legit_fp);

        let v3_bytes = sign_apk_scheme(
            &raw_bytes,
            &legit_key,
            &legit_cert,
            tmp.path(),
            neodesk_compat_core::fdroid::APK_SIG_V3_BLOCK_ID,
            false,
        );
        let good_v3_apk = tmp.path().join("good-v3.apk");
        fs::write(&good_v3_apk, &v3_bytes).expect("write good v3");
        let w1v3 = tmp.path().join("apk-w1v3");
        fs::create_dir_all(&w1v3).expect("mkdir");
        let got_v3_fp =
            verify_downloaded_apk(&good_v3_apk, "com.example.demo", 42, std::slice::from_ref(&legit_fp), &w1v3)
                .expect("valid v3 APK with minSDK/maxSDK must verify");
        assert_eq!(got_v3_fp, legit_fp);

        // 2. Empty expected_signers must fail closed (P1-B).
        assert!(verify_downloaded_apk(&good_apk, "com.example.demo", 42, &[], &w1).is_err());

        // 3. Wrong pinned signer must fail.
        assert!(verify_downloaded_apk(&good_apk, "com.example.demo", 42, &[other_fp], &w1).is_err());

        // 4. Forged/corrupted v2 signature must fail cryptographically (P1-A).
        let bad_sig_bytes = sign_apk_scheme(
            &raw_bytes,
            &legit_key,
            &legit_cert,
            tmp.path(),
            neodesk_compat_core::fdroid::APK_SIG_V2_BLOCK_ID,
            true,
        );
        let bad_sig_apk = tmp.path().join("badsig-v2.apk");
        fs::write(&bad_sig_apk, &bad_sig_bytes).expect("write bad sig");
        let w2 = tmp.path().join("apk-w2");
        fs::create_dir_all(&w2).expect("mkdir");
        assert!(
            verify_downloaded_apk(&bad_sig_apk, "com.example.demo", 42, std::slice::from_ref(&legit_fp), &w2).is_err()
        );

        // 5. Tampering with a single payload byte inside Section 1 must fail Merkle digest check (P1-A).
        let mut tampered = v2_bytes;
        let idx =
            tampered.windows(b"LEGIT_DEX_PAYLOAD".len()).position(|w| w == b"LEGIT_DEX_PAYLOAD").expect("find payload");
        tampered[idx] = b'X';
        let tampered_apk = tmp.path().join("tampered-v2.apk");
        fs::write(&tampered_apk, &tampered).expect("write tampered");
        let w3 = tmp.path().join("apk-w3");
        fs::create_dir_all(&w3).expect("mkdir");
        let err = verify_downloaded_apk(&tampered_apk, "com.example.demo", 42, std::slice::from_ref(&legit_fp), &w3)
            .expect_err("tampered payload must fail v2 Merkle digest");
        assert!(err.contains("digest mismatch"), "expected v2 Merkle digest mismatch, got: {err}");

        // 6. Missing versionCode in AndroidManifest.xml must fail closed when expected_version_code > 0 (P1-C).
        let stage_novc = tmp.path().join("apk-stage-novc");
        fs::create_dir_all(&stage_novc).expect("mkdir");
        fs::write(stage_novc.join("AndroidManifest.xml"), build_axml_manifest("com.example.demo", None)).expect("axml");
        let novc_raw = tmp.path().join("novc-raw.apk");
        assert!(
            Command::new(BSDTAR)
                .args(["--format", "zip", "-cf"])
                .arg(&novc_raw)
                .arg("-C")
                .arg(&stage_novc)
                .arg("AndroidManifest.xml")
                .status()
                .expect("pack")
                .success()
        );
        let novc_v2 = sign_apk_scheme(
            &fs::read(&novc_raw).expect("read"),
            &legit_key,
            &legit_cert,
            tmp.path(),
            neodesk_compat_core::fdroid::APK_SIG_V2_BLOCK_ID,
            false,
        );
        let novc_apk = tmp.path().join("novc-v2.apk");
        fs::write(&novc_apk, &novc_v2).expect("write");
        let w4 = tmp.path().join("apk-w4");
        fs::create_dir_all(&w4).expect("mkdir");
        assert!(verify_downloaded_apk(&novc_apk, "com.example.demo", 42, &[legit_fp], &w4).is_err());
    }
}
