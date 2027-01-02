// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Enterprise native Microsoft Store catalog resolver and package installer (`H264`).
//!
//! Supports both official Microsoft Store delivery mechanisms transparently:
//! 1. **Win32 Microsoft Store packages (`XP*`)**: resolved via `storeedgefd.dsx.mp.microsoft.com/v9.0/packageManifests`
//!    with mandatory SHA-256 verification and silent installation into an isolated NeoDesk OS Windows prefix.
//! 2. **MSIX / APPX Microsoft Store packages (`9*`)**: resolved via `displaycatalog.mp.microsoft.com/v7.0/products`
//!    and Microsoft's FE3 Delivery Optimization SOAP service (`fe3.delivery.mp.microsoft.com`) pinned strictly to
//!    the official **Microsoft Root Certificate Authority 2011** (`data/certs/microsoft-root-2011.pem`), with
//!    payload digest verification and direct extraction into an isolated `AppModel`-enabled prefix.
//!
//! Every installed Store app automatically receives a native zero-branding `.desktop` launcher, extracted icon,
//! and clean 1-click uninstall support.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use neodesk_compat_core::pkgmgr::{
    InstalledPackage, PackageLedger, PkgSource, ResolvedWingetInstaller, WingetInstallerType, WingetSwitches,
    package_ledger_path,
};
use neodesk_compat_core::prefix::{load_manifest, prefix_dir, sanitize_app_id};
use neodesk_core::paths::XdgDirs;
use serde_json::{Value, json};

use crate::pkgmgr::{
    TempWorkDir, compute_sha256_hex, curl_download_file, emit_gui_progress, filename_from_url, install_winget_payload,
    pkgmgr_temp_dir, prepare_isolated_pkg_prefix,
};
use crate::uninstall_installed_app;

const STOREEDGE_SEARCH_URL: &str = "https://storeedgefd.dsx.mp.microsoft.com/v9.0/manifestSearch";
const STOREEDGE_MANIFEST_BASE: &str = "https://storeedgefd.dsx.mp.microsoft.com/v9.0/packageManifests";
const STOREEDGE_PRODUCTS_BASE: &str = "https://storeedgefd.dsx.mp.microsoft.com/v9.0/products";
const DISPLAY_CATALOG_BASE: &str = "https://displaycatalog.mp.microsoft.com/v7.0/products";
const FE3_ENDPOINT: &str = "https://fe3.delivery.mp.microsoft.com/ClientWebService/client.asmx";
const FE3_SECURED_ENDPOINT: &str = "https://fe3.delivery.mp.microsoft.com/ClientWebService/client.asmx/secured";
const SYSTEM_MS_ROOT_2011: &str = "/usr/share/neodesk/certs/microsoft-root-2011.pem";
const EMBEDDED_MS_ROOT_2011: &str = include_str!("../../../data/certs/microsoft-root-2011.pem");

/// A Microsoft Store search result item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsStoreHit {
    /// Canonical Microsoft Store Product ID (e.g. `XP9KHM4BK9FZ7Q` or `9N0DX20HK701`).
    pub product_id: String,
    /// Human-readable display title.
    pub name: String,
    /// Publisher name.
    pub publisher: String,
    /// Package delivery kind (`win32` or `msix`).
    pub kind: String,
}

/// Serialize Microsoft Store search hits to JSON for CLI inspection (`--search-msstore`).
#[must_use]
pub fn hits_to_json(hits: &[MsStoreHit]) -> Value {
    Value::Array(
        hits.iter()
            .map(|h| {
                json!({
                    "product_id": h.product_id,
                    "name": h.name,
                    "publisher": h.publisher,
                    "kind": h.kind,
                })
            })
            .collect(),
    )
}

/// Validate a Microsoft Store Product ID (`XP*` or `9*`, alphanumeric, 8..24 chars).
#[must_use]
pub fn is_valid_msstore_id(id: &str) -> bool {
    let t = id.trim();
    (8..=24).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Canonical NeoDesk isolated prefix `app_id` for a Microsoft Store product.
#[must_use]
pub fn msstore_app_id(product_id: &str) -> String {
    sanitize_app_id(&format!("msstore-{}", product_id.trim().to_ascii_lowercase()))
}

/// Extract a validated uppercase Microsoft Store Product ID (`XP*` or `9*`) from a managed package ID
/// such as `msstore-9wzdncrfhvn5` or `msstore-xpdm1zw6815mqm`.
#[must_use]
pub fn extract_msstore_product_id(pkg_id: &str) -> Option<String> {
    let trimmed = pkg_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    let raw = lower.strip_prefix("msstore-")?;
    if !is_valid_msstore_id(raw) {
        return None;
    }
    Some(raw.to_ascii_uppercase())
}

fn is_placeholder_version(raw: &str) -> bool {
    let t = raw.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case("unknown")
        || t.eq_ignore_ascii_case("latest")
        || t.eq_ignore_ascii_case("installed")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionPart {
    number: u64,
    other: String,
}

impl VersionPart {
    fn parse(raw: &str) -> Self {
        let digit_end = raw.bytes().take_while(u8::is_ascii_digit).count();
        let number = if digit_end == 0 { 0 } else { raw[..digit_end].parse::<u64>().unwrap_or(u64::MAX) };
        let other = raw[digit_end..].to_ascii_lowercase();
        Self { number, other }
    }

    fn is_zero(&self) -> bool {
        self.number == 0 && self.other.is_empty()
    }
}

impl Ord for VersionPart {
    fn cmp(&self, other: &Self) -> Ordering {
        self.number
            .cmp(&other.number)
            // Winget `Version::Part`: a part with no trailing text (`1.2.3`) is newer than one with
            // trailing text (`1.2.3-rc1`).
            .then_with(|| self.other.is_empty().cmp(&other.other.is_empty()))
            .then_with(|| self.other.cmp(&other.other))
    }
}

impl PartialOrd for VersionPart {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_winget_version_parts(raw: &str) -> Vec<VersionPart> {
    let trimmed = raw.trim();
    let stripped = match trimmed.as_bytes() {
        [b'v' | b'V', next, ..] if next.is_ascii_digit() => &trimmed[1..],
        _ => trimmed,
    };
    let mut parts: Vec<VersionPart> = stripped.split('.').map(VersionPart::parse).collect();
    while parts.last().is_some_and(VersionPart::is_zero) {
        parts.pop();
    }
    parts
}

/// Return `true` when `available` represents a newer release than `installed`.
///
/// Follows winget's `Versions.cpp` `Version::Part` rule: split on `.`, parse each part as a
/// leading numeric value plus trailing text, compare numbers first, then treat an empty suffix
/// (`1.2.3`) as newer than a non-empty suffix (`1.2.3-rc1`), then compare suffixes
/// case-insensitively (`2024-11-05 < 2024-12-01`, `1.2.3-beta2 < 1.2.3-beta3`), ignoring trailing
/// `.0` parts. An empty or placeholder installed version (`"unknown"`, `"latest"`, `"installed"`)
/// is treated as older than any concrete available version, while an empty or placeholder available
/// version never advertises an update.
#[must_use]
pub fn is_version_newer(installed: &str, available: &str) -> bool {
    if is_placeholder_version(available) {
        return false;
    }
    if is_placeholder_version(installed) {
        return true;
    }
    let inst = parse_winget_version_parts(installed);
    let avail = parse_winget_version_parts(available);
    let zero = VersionPart { number: 0, other: String::new() };
    let len = inst.len().max(avail.len());
    for idx in 0..len {
        let a = inst.get(idx).unwrap_or(&zero);
        let b = avail.get(idx).unwrap_or(&zero);
        match b.cmp(a) {
            Ordering::Greater => return true,
            Ordering::Less => return false,
            Ordering::Equal => {}
        }
    }
    false
}

/// Latest release version reported by Microsoft Store for a single product (`#504`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsStoreLatestVersion {
    /// Canonical uppercase Product ID (`XP*` or `9*`).
    pub product_id: String,
    /// Human-readable display title.
    pub name: String,
    /// Latest available version string (`StoreEdge` `PackageVersion` or FE3 `PackageMoniker` version).
    pub version: String,
    /// Package delivery kind (`win32` or `msix`).
    pub kind: String,
}

/// An installed Microsoft Store app with a newer version available (`#504`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsStoreAvailableUpdate {
    /// Canonical uppercase Product ID (`XP*` or `9*`).
    pub product_id: String,
    /// Isolated prefix / ledger app ID (`msstore-<lower>`).
    pub app_id: String,
    /// Human-readable app title.
    pub name: String,
    /// Currently installed version recorded locally.
    pub installed_version: String,
    /// Newer version available from Microsoft Store.
    pub available_version: String,
    /// Package delivery kind (`win32` or `msix`).
    pub kind: String,
}

/// Full result of checking all installed Microsoft Store apps for updates (`#504`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MsStoreUpdateCheckReport {
    /// UTC timestamp when the check completed (RFC 3339).
    pub checked_at_utc: String,
    /// Total number of installed Microsoft Store apps inspected.
    pub checked_count: usize,
    /// Installed apps with a newer version available.
    pub updates: Vec<MsStoreAvailableUpdate>,
    /// Per-app lookup failures (non-fatal so remaining apps still report updates).
    pub errors: Vec<String>,
}

/// Serialize a Microsoft Store update check report to JSON (`--check-msstore-updates --json`).
#[must_use]
pub fn update_report_to_json(report: &MsStoreUpdateCheckReport) -> Value {
    json!({
        "checked_at_utc": report.checked_at_utc,
        "checked_count": report.checked_count,
        "updates": report.updates.iter().map(|u| json!({
            "product_id": u.product_id,
            "app_id": u.app_id,
            "name": u.name,
            "installed_version": u.installed_version,
            "available_version": u.available_version,
            "kind": u.kind,
        })).collect::<Vec<_>>(),
        "errors": report.errors,
    })
}

fn curl_json(url: &str, post_body: Option<&str>) -> Result<Value, String> {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args([
        "-fsSL",
        "--retry",
        "2",
        "--connect-timeout",
        "15",
        "--max-time",
        "30",
        "-A",
        concat!("NeoDesk-Store/", env!("CARGO_PKG_VERSION")),
    ]);
    if let Some(body) = post_body {
        cmd.args(["-X", "POST", "-H", "Content-Type: application/json", "-d", body]);
    }
    let out = cmd.arg(url).stdin(Stdio::null()).output().map_err(|e| format!("spawn curl: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Microsoft Store request failed: {}", stderr.trim()));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("parse Microsoft Store JSON: {e}"))
}

/// Search the live official Microsoft Store catalog (`storeedgefd.dsx.mp.microsoft.com`).
///
/// # Errors
/// Returns an error if the query is empty or the Microsoft Store API cannot be reached.
pub fn search_store(query: &str) -> Result<Vec<MsStoreHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({
        "Query": { "KeyWord": q, "MatchType": "Substring" }
    })
    .to_string();
    let val = curl_json(STOREEDGE_SEARCH_URL, Some(&body))?;
    Ok(parse_search_response(&val))
}

/// Parse a `storeedgefd` `manifestSearch` JSON response into [`MsStoreHit`] records.
#[must_use]
pub fn parse_search_response(val: &Value) -> Vec<MsStoreHit> {
    let Some(data) = val.get("Data").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in data {
        let Some(pid) = item.get("PackageIdentifier").and_then(Value::as_str).filter(|s| is_valid_msstore_id(s)) else {
            continue;
        };
        let name = item.get("PackageName").and_then(Value::as_str).unwrap_or(pid).trim().to_owned();
        let publisher = item.get("Publisher").and_then(Value::as_str).unwrap_or("Microsoft Store").trim().to_owned();
        let kind = if pid.starts_with("XP") || pid.starts_with("xp") { "win32" } else { "msix" }.to_owned();
        out.push(MsStoreHit { product_id: pid.to_owned(), name, publisher, kind });
    }
    out
}

#[derive(Debug, Clone)]
struct StoreEdgeManifest {
    name: String,
    version: String,
    installer: Option<ResolvedWingetInstaller>,
}

fn parse_storeedge_manifest(val: &Value, fallback_id: &str) -> StoreEdgeManifest {
    let data = val.get("Data").unwrap_or(&Value::Null);
    let v0 = data.get("Versions").and_then(Value::as_array).and_then(|arr| arr.first()).unwrap_or(&Value::Null);
    let version = v0
        .get("PackageVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("Unknown"))
        .unwrap_or("latest")
        .to_owned();
    let locale = v0.get("DefaultLocale").unwrap_or(&Value::Null);
    let name = locale.get("PackageName").and_then(Value::as_str).unwrap_or(fallback_id).trim().to_owned();

    let mut best: Option<(i32, ResolvedWingetInstaller)> = None;
    if let Some(installers) = v0.get("Installers").and_then(Value::as_array) {
        for inst in installers {
            let Some(url) = inst.get("InstallerUrl").and_then(Value::as_str).filter(|u| u.starts_with("https://"))
            else {
                continue;
            };
            let arch = inst.get("Architecture").and_then(Value::as_str).unwrap_or("neutral").to_ascii_lowercase();
            let arch_score = match arch.as_str() {
                "x64" | "amd64" => 100,
                "neutral" => 80,
                "x86" => 60,
                _ => continue, // skip arm/arm64 on x86_64
            };
            let raw_kind = inst.get("InstallerType").and_then(Value::as_str).unwrap_or("exe");
            let installer_type = WingetInstallerType::parse(raw_kind);
            let kind_score = match installer_type {
                WingetInstallerType::Portable => 40,
                WingetInstallerType::Zip => 35,
                WingetInstallerType::Inno | WingetInstallerType::Nullsoft => 30,
                WingetInstallerType::Msi | WingetInstallerType::Wix => 25,
                WingetInstallerType::Exe | WingetInstallerType::Burn => 20,
                WingetInstallerType::Msix => 15,
                WingetInstallerType::Other(_) => continue,
            };
            let sha256 = inst.get("InstallerSha256").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
            let switches_obj = inst.get("InstallerSwitches").unwrap_or(&Value::Null);
            let switches = WingetSwitches {
                silent: switches_obj.get("Silent").and_then(Value::as_str).map(str::to_owned),
                silent_with_progress: switches_obj.get("SilentWithProgress").and_then(Value::as_str).map(str::to_owned),
                custom: switches_obj.get("Custom").and_then(Value::as_str).map(str::to_owned),
                install_location: None,
            };
            let score = arch_score + kind_score + if sha256.len() == 64 { 10 } else { 0 };
            let resolved = ResolvedWingetInstaller {
                architecture: arch,
                installer_type,
                installer_url: url.to_owned(),
                installer_sha256: sha256,
                scope: None,
                switches,
                nested_installer_type: None,
                nested_files: Vec::new(),
                commands: Vec::new(),
            };
            if best.as_ref().is_none_or(|(s, _)| score > *s) {
                best = Some((score, resolved));
            }
        }
    }
    StoreEdgeManifest { name, version, installer: best.map(|(_, r)| r) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DisplayCatalogInfo {
    title: String,
    wu_category_id: String,
    package_identity_name: String,
}

fn parse_display_catalog(val: &Value) -> Option<DisplayCatalogInfo> {
    let prod = val.get("Products").and_then(Value::as_array)?.first()?;
    let title = prod
        .get("LocalizedProperties")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|lp| lp.get("ProductTitle"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let pkg_identity = prod
        .get("Properties")
        .and_then(|p| p.get("PackageIdentityName"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let skus = prod.get("DisplaySkuAvailabilities").and_then(Value::as_array)?;
    for entry in skus {
        let Some(fd) = entry.get("Sku").and_then(|s| s.get("Properties")).and_then(|p| p.get("FulfillmentData")) else {
            continue;
        };
        let fd_val = if let Some(raw_str) = fd.as_str() {
            serde_json::from_str::<Value>(raw_str).unwrap_or(Value::Null)
        } else {
            fd.clone()
        };
        if let Some(cat_id) = fd_val.get("WuCategoryId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let pfn = fd_val.get("PackageFamilyName").and_then(Value::as_str).unwrap_or("");
            let ident =
                if pkg_identity.is_empty() { pfn.split('_').next().unwrap_or("").to_owned() } else { pkg_identity };
            return Some(DisplayCatalogInfo { title, wu_category_id: cat_id.to_owned(), package_identity_name: ident });
        }
    }
    None
}

fn ensure_pinned_ms_ca_path(work_dir: &Path) -> Result<PathBuf, String> {
    let sys = Path::new(SYSTEM_MS_ROOT_2011);
    if sys.is_file() {
        return Ok(sys.to_path_buf());
    }
    let tmp = work_dir.join("microsoft-root-2011.pem");
    fs::write(&tmp, EMBEDDED_MS_ROOT_2011).map_err(|e| format!("write pinned Microsoft Root CA: {e}"))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    Ok(tmp)
}

fn fe3_soap_post(ca_file: &Path, url: &str, action: &str, body_xml: &str) -> Result<String, String> {
    let now = glib::DateTime::now_utc().map_err(|e| format!("clock error: {e}"))?;
    let created = now.format("%Y-%m-%dT%H:%M:%SZ").map_err(|e| e.to_string())?.to_string();
    let expires =
        now.add_minutes(5).and_then(|d| d.format("%Y-%m-%dT%H:%M:%SZ")).map_err(|e| e.to_string())?.to_string();
    let msg_id = glib::uuid_string_random();
    let envelope = format!(
        r#"<s:Envelope xmlns:a="http://www.w3.org/2005/08/addressing" xmlns:s="http://www.w3.org/2003/05/soap-envelope">
<s:Header>
<a:Action s:mustUnderstand="1">{action}</a:Action>
<a:MessageID>urn:uuid:{msg_id}</a:MessageID>
<a:To s:mustUnderstand="1">{url}</a:To>
<o:Security s:mustUnderstand="1" xmlns:o="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd">
<Timestamp xmlns="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd"><Created>{created}</Created><Expires>{expires}</Expires></Timestamp>
<wuws:WindowsUpdateTicketsToken wsu:id="ClientMSA" xmlns:wsu="http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd" xmlns:wuws="http://schemas.microsoft.com/msus/2014/10/WindowsUpdateAuthorization">
<TicketType Name="MSA" Version="1.0" Policy="MBI_SSL"><user/></TicketType>
<TicketType Name="AAD" Version="1.0" Policy="MBI_SSL"/>
</wuws:WindowsUpdateTicketsToken>
</o:Security>
</s:Header>
<s:Body>{body_xml}</s:Body>
</s:Envelope>"#
    );
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--cacert",
            &ca_file.to_string_lossy(),
            "--connect-timeout",
            "15",
            "--max-time",
            "30",
            "-H",
            "Content-Type: application/soap+xml; charset=utf-8",
            "--data-binary",
            "@-",
            url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn curl for FE3: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(envelope.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("wait FE3 curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Microsoft Store delivery service failed: {}", err.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn xml_unescape(raw: &str) -> String {
    raw.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn extract_tag_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(&xml[start..end])
}

fn extract_attr_value<'a>(text: &'a str, attr: &str) -> Option<&'a str> {
    let pat = format!("{attr}=\"");
    let start = text.find(&pat)? + pat.len();
    let end = text[start..].find('"')? + start;
    Some(&text[start..end])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fe3DigestAlg {
    Sha256,
    Sha1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fe3Digest {
    alg: Fe3DigestAlg,
    hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fe3Candidate {
    update_id: String,
    revision: String,
    moniker: String,
    filename: String,
    digest: Fe3Digest,
    version_tuple: [u64; 4],
}

/// Decode standard RFC 4648 Base64 into lowercase hex bytes (used to parse FE3 `<File Digest="...">`).
fn decode_base64_to_hex(input: &str) -> Option<String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut bytes = Vec::with_capacity(clean.len() * 3 / 4);
    for chunk in clean.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        bytes.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            bytes.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                bytes.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Some(hex)
}

fn parse_fe3_file_digest(file_elem: &str) -> Option<Fe3Digest> {
    // 1. Prefer `<AdditionalDigest Algorithm="SHA256">...</AdditionalDigest>` when Microsoft includes SHA-256.
    let mut cur = file_elem;
    while let Some(pos) = cur.find("<AdditionalDigest") {
        let rest = &cur[pos..];
        let Some(gt) = rest.find('>') else { break };
        let open_tag = &rest[..gt];
        let after_gt = &rest[gt + 1..];
        let Some(end) = after_gt.find("</AdditionalDigest>") else { break };
        let val = after_gt[..end].trim();
        cur = &after_gt[end + "</AdditionalDigest>".len()..];
        if extract_attr_value(open_tag, "Algorithm").is_some_and(|a| a.eq_ignore_ascii_case("SHA256"))
            && let Some(hex) = decode_base64_to_hex(val)
            && hex.len() == 64
        {
            return Some(Fe3Digest { alg: Fe3DigestAlg::Sha256, hex });
        }
    }
    // 2. Fallback to the primary `<File Digest="..." DigestAlgorithm="SHA256|SHA1">` attribute delivered over pinned TLS.
    let alg = extract_attr_value(file_elem, "DigestAlgorithm")?;
    let b64 = extract_attr_value(file_elem, "Digest")?;
    let hex = decode_base64_to_hex(b64)?;
    if alg.eq_ignore_ascii_case("SHA256") && hex.len() == 64 {
        Some(Fe3Digest { alg: Fe3DigestAlg::Sha256, hex })
    } else if alg.eq_ignore_ascii_case("SHA1") && hex.len() == 40 {
        Some(Fe3Digest { alg: Fe3DigestAlg::Sha1, hex })
    } else {
        None
    }
}

fn compute_sha1_hex(path: &Path) -> Result<String, String> {
    let out = Command::new("/usr/bin/sha1sum")
        .arg(path)
        .output()
        .map_err(|err| format!("failed to run /usr/bin/sha1sum: {err}"))?;
    if !out.status.success() {
        return Err(format!("sha1sum failed for {}", path.display()));
    }
    let hex = String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if hex.len() == 40 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex)
    } else {
        Err(format!("invalid sha1sum output for {}", path.display()))
    }
}

fn verify_fe3_digest(path: &Path, expected: &Fe3Digest) -> Result<(), String> {
    match expected.alg {
        Fe3DigestAlg::Sha256 => {
            let actual = compute_sha256_hex(path)?;
            if actual != expected.hex {
                return Err(format!("MSIX SHA-256 verification failed: expected {}, got {actual}", expected.hex));
            }
            Ok(())
        }
        Fe3DigestAlg::Sha1 => {
            let actual = compute_sha1_hex(path)?;
            if actual != expected.hex {
                return Err(format!("MSIX SHA-1 verification failed: expected {}, got {actual}", expected.hex));
            }
            Ok(())
        }
    }
}

fn parse_moniker_version(moniker: &str) -> [u64; 4] {
    let mut parts = moniker.split('_');
    let _name = parts.next();
    let ver = parts.next().unwrap_or("");
    let mut out = [0_u64; 4];
    for (idx, seg) in ver.split('.').take(4).enumerate() {
        out[idx] = seg.parse::<u64>().unwrap_or(0);
    }
    out
}

/// Parse FE3 `SyncUpdates` XML to find the latest non-encrypted x64/neutral `.msix`/`.msixbundle`/`.appx`/`.appxbundle`
/// package matching `package_identity_name` AND carrying a verified cryptographic digest (`SHA-256` or `SHA-1`).
fn select_best_fe3_candidate(sync_xml: &str, package_identity_name: &str) -> Option<Fe3Candidate> {
    let mut id_to_meta: HashMap<String, (String, String, String)> = HashMap::new();
    let mut cursor = sync_xml;
    while let Some(pos) = cursor.find("<UpdateInfo>") {
        let rest = &cursor[pos + "<UpdateInfo>".len()..];
        let Some(end) = rest.find("</UpdateInfo>") else { break };
        let block = &rest[..end];
        cursor = &rest[end + "</UpdateInfo>".len()..];
        let Some(num_id) = extract_tag_value(block, "ID") else { continue };
        let Some(raw_xml) = extract_tag_value(block, "Xml") else { continue };
        let ux = xml_unescape(raw_xml);
        if let (Some(uid), Some(rev), Some(moniker)) = (
            extract_attr_value(&ux, "UpdateID"),
            extract_attr_value(&ux, "RevisionNumber"),
            extract_attr_value(&ux, "PackageMoniker"),
        ) {
            id_to_meta.insert(num_id.to_owned(), (uid.to_owned(), rev.to_owned(), moniker.to_owned()));
        }
    }

    let mut id_to_file: HashMap<String, (String, Fe3Digest)> = HashMap::new();
    let mut ecursor = sync_xml;
    while let Some(pos) = ecursor.find("<Update>") {
        let rest = &ecursor[pos + "<Update>".len()..];
        let Some(end) = rest.find("</Update>") else { break };
        let block = &rest[..end];
        ecursor = &rest[end + "</Update>".len()..];
        let Some(num_id) = extract_tag_value(block, "ID") else { continue };
        let Some(raw_xml) = extract_tag_value(block, "Xml") else { continue };
        let ux = xml_unescape(raw_xml);
        // Find non-encrypted .msixbundle / .msix / .appxbundle / .appx `<File ...>` with a valid digest.
        let mut fcur = ux.as_str();
        while let Some(fpos) = fcur.find("<File ") {
            let frest = &fcur[fpos..];
            let Some(gt) = frest.find('>') else { break };
            let (elem, advance) = if frest[..gt].ends_with('/') {
                (&frest[..=gt], gt + 1)
            } else if let Some(close) = frest.find("</File>") {
                (&frest[..close + "</File>".len()], close + "</File>".len())
            } else {
                (&frest[..=gt], gt + 1)
            };
            fcur = &frest[advance..];
            let Some(fname) = extract_attr_value(elem, "FileName") else { continue };
            let ext = Path::new(fname).extension().and_then(|e| e.to_str()).unwrap_or("");
            let is_msix_ext = ext.eq_ignore_ascii_case("msixbundle")
                || ext.eq_ignore_ascii_case("msix")
                || ext.eq_ignore_ascii_case("appxbundle")
                || ext.eq_ignore_ascii_case("appx");
            if is_msix_ext && let Some(digest) = parse_fe3_file_digest(elem) {
                id_to_file.insert(num_id.to_owned(), (fname.to_owned(), digest));
                break;
            }
        }
    }

    let want_lower = package_identity_name.to_ascii_lowercase();
    let mut best: Option<(i32, [u64; 4], Fe3Candidate)> = None;
    for (num_id, (uid, rev, moniker)) in id_to_meta {
        let Some((fname, digest)) = id_to_file.get(&num_id) else { continue };
        let m_lower = moniker.to_ascii_lowercase();
        if !want_lower.is_empty() && !m_lower.starts_with(&format!("{want_lower}_")) {
            continue;
        }
        // Reject arm-only packages on x86_64.
        if m_lower.contains("_arm64_") || m_lower.contains("_arm_") {
            continue;
        }
        let arch_rank = if m_lower.contains("_neutral_") || m_lower.contains("_x64_") {
            20
        } else if m_lower.contains("_x86_") {
            10
        } else {
            5
        };
        let ext_rank = if Path::new(fname)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("msixbundle") || e.eq_ignore_ascii_case("msix"))
        {
            10
        } else {
            5
        };
        let ver = parse_moniker_version(&moniker);
        let score = arch_rank + ext_rank;
        let cand = Fe3Candidate {
            update_id: uid,
            revision: rev,
            moniker,
            filename: fname.clone(),
            digest: digest.clone(),
            version_tuple: ver,
        };
        if best.as_ref().is_none_or(|(bs, bv, _)| (ver, score) > (*bv, *bs)) {
            best = Some((score, ver, cand));
        }
    }
    best.map(|(_, _, c)| c)
}

fn format_fe3_version(v: [u64; 4]) -> String {
    format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3])
}

fn resolve_fe3_best_candidate(
    ca_file: &Path,
    wu_category_id: &str,
    package_identity_name: &str,
) -> Result<Fe3Candidate, String> {
    let now =
        glib::DateTime::now_utc().and_then(|d| d.format("%Y-%m-%dT%H:%M:%SZ")).map_err(|e| e.to_string())?.to_string();

    let cookie_resp = fe3_soap_post(
        ca_file,
        FE3_ENDPOINT,
        "http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService/GetCookie",
        &format!(
            r#"<GetCookie xmlns="http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService"><lastChange>2020-01-01T00:00:00Z</lastChange><currentTime>{now}</currentTime><protocolVersion>1.81</protocolVersion></GetCookie>"#
        ),
    )?;
    let enc = extract_tag_value(&cookie_resp, "EncryptedData")
        .ok_or_else(|| "Microsoft Store cookie response missing EncryptedData".to_owned())?;
    let exp = extract_tag_value(&cookie_resp, "Expiration")
        .ok_or_else(|| "Microsoft Store cookie response missing Expiration".to_owned())?;

    let sync_body = format!(
        r#"<SyncUpdates xmlns="http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService">
<cookie><Expiration>{exp}</Expiration><EncryptedData>{enc}</EncryptedData></cookie>
<parameters><ExpressQuery>false</ExpressQuery><InstalledNonLeafUpdateIDs><int>1</int><int>2</int><int>3</int><int>11</int><int>19</int><int>2359974</int><int>5169044</int><int>8788830</int><int>23110993</int><int>23110994</int><int>59830006</int><int>59830007</int><int>59830008</int><int>60484010</int><int>62450018</int><int>62450019</int><int>62450020</int><int>98959022</int><int>98959023</int><int>98959024</int><int>98959025</int><int>98959026</int><int>129905029</int><int>130040030</int><int>130040031</int><int>130040032</int><int>130040033</int><int>138372035</int><int>138372036</int><int>139536037</int><int>158941041</int><int>158941042</int><int>158941043</int><int>158941044</int></InstalledNonLeafUpdateIDs>
<OtherCachedUpdateIDs/><SkipSoftwareSync>false</SkipSoftwareSync><NeedTwoGroupOutOfScopeUpdates>true</NeedTwoGroupOutOfScopeUpdates>
<FilterAppCategoryIds><CategoryIdentifier><Id>{wu_category_id}</Id></CategoryIdentifier></FilterAppCategoryIds>
<TreatAppCategoryIdsAsInstalled>true</TreatAppCategoryIdsAsInstalled><AlsoPerformRegularSync>false</AlsoPerformRegularSync>
<ComputerSpec/><ExtendedUpdateInfoParameters><XmlUpdateFragmentTypes><XmlUpdateFragmentType>Extended</XmlUpdateFragmentType><XmlUpdateFragmentType>LocalizedProperties</XmlUpdateFragmentType></XmlUpdateFragmentTypes><Locales><string>en-US</string><string>en</string></Locales></ExtendedUpdateInfoParameters>
<ClientPreferredLanguages><string>en-US</string></ClientPreferredLanguages>
<ProductsParameters><SyncCurrentVersionOnly>false</SyncCurrentVersionOnly><DeviceAttributes>E:BranchReadinessLevel=CBB&amp;DchuNvidiaGrfxExists=1&amp;ProcessorIdentifier=Intel64%20Family%206%20Model%2063%20Stepping%202&amp;CurrentBranch=rs4_release&amp;DataVer_RS5=1942&amp;FlightRing=Retail&amp;AttrDataVer=57&amp;InstallLanguage=en-US&amp;DchuAmdGrfxExists=1&amp;OSUILocale=en-US&amp;InstallationType=Client&amp;FlightingBranchName=&amp;Version_RS5=10&amp;UpgEx_RS5=Green&amp;GStatus_RS5=2&amp;OSSkuId=48&amp;App=WU&amp;InstallDate=1529700913&amp;ProcessorManufacturer=GenuineIntel&amp;AppVer=10.0.17134.471&amp;OSArchitecture=AMD64&amp;UpdateManagementGroup=2&amp;IsDeviceRetailDemo=0&amp;IsFlightingEnabled=0&amp;DchuIntelGrfxExists=1&amp;TelemetryLevel=1&amp;DefaultUserRegion=244&amp;DeferFeatureUpdatePeriodInDays=365&amp;Bios=Unknown&amp;WuClientVer=10.0.17134.471&amp;PausedFeatureStatus=1&amp;Free=8to16&amp;OSVersion=10.0.19045.3803&amp;DeviceFamily=Windows.Desktop</DeviceAttributes><CallerAttributes>E:Interactive=1&amp;IsSeeker=1&amp;Acquisition=1&amp;SheddingAware=1&amp;Id=Acquisition%3BAppStore&amp;NonInteractive=0</CallerAttributes><Products/></ProductsParameters></parameters></SyncUpdates>"#
    );
    let sync_resp = fe3_soap_post(
        ca_file,
        FE3_ENDPOINT,
        "http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService/SyncUpdates",
        &sync_body,
    )?;
    select_best_fe3_candidate(&sync_resp, package_identity_name).ok_or_else(|| {
        "This Microsoft Store package is DRM-encrypted or unavailable for standalone download.".to_owned()
    })
}

fn resolve_fe3_msix_download(
    ca_file: &Path,
    wu_category_id: &str,
    package_identity_name: &str,
) -> Result<(String, String, String, Fe3Digest), String> {
    let cand = resolve_fe3_best_candidate(ca_file, wu_category_id, package_identity_name)?;

    let url_body = format!(
        r#"<GetExtendedUpdateInfo2 xmlns="http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService">
<updateIDs><UpdateIdentity><UpdateID>{}</UpdateID><RevisionNumber>{}</RevisionNumber></UpdateIdentity></updateIDs>
<infoTypes><XmlUpdateFragmentType>FileUrl</XmlUpdateFragmentType></infoTypes>
<deviceAttributes>E:BranchReadinessLevel=CBB&amp;FlightRing=Retail&amp;OSArchitecture=AMD64&amp;OSVersion=10.0.19045.3803&amp;DeviceFamily=Windows.Desktop</deviceAttributes></GetExtendedUpdateInfo2>"#,
        cand.update_id, cand.revision
    );
    let url_resp = fe3_soap_post(
        ca_file,
        FE3_SECURED_ENDPOINT,
        "http://www.microsoft.com/SoftwareDistribution/Server/ClientWebService/GetExtendedUpdateInfo2",
        &url_body,
    )?;
    let mut ucur = url_resp.as_str();
    let mut best_url: Option<String> = None;
    while let Some(upos) = ucur.find("<Url>") {
        let urest = &ucur[upos + "<Url>".len()..];
        let Some(uend) = urest.find("</Url>") else { break };
        let candidate_url = xml_unescape(&urest[..uend]);
        ucur = &urest[uend + "</Url>".len()..];
        if candidate_url.contains("tlu.dl.delivery.mp.microsoft.com") {
            best_url = Some(candidate_url);
            break;
        }
        if best_url.is_none() && candidate_url.starts_with("http") {
            best_url = Some(candidate_url);
        }
    }
    let dl_url =
        best_url.ok_or_else(|| "Microsoft Store delivery service returned no download URL for package".to_owned())?;
    let ver_str = format_fe3_version(cand.version_tuple);
    Ok((dl_url, cand.filename, ver_str, cand.digest))
}

/// Look up the latest live version for a Microsoft Store product (`XP*` Win32 manifest `PackageVersion`
/// or `9*` MSIX FE3 `PackageMoniker` version via `parse_moniker_version`) (`#504`).
///
/// # Errors
/// Returns an error if the Product ID is invalid or neither `StoreEdgeFD` nor `DisplayCatalog`/FE3 returns a version.
pub fn check_latest_msstore_version(product_id: &str, temp_root: &Path) -> Result<MsStoreLatestVersion, String> {
    let pid = product_id.trim().to_ascii_uppercase();
    if !is_valid_msstore_id(&pid) {
        return Err(format!("invalid Microsoft Store Product ID '{pid}'"));
    }

    // 1. Win32 Microsoft Store packages (`XP*`): read `PackageVersion` from StoreEdgeFD manifest.
    let manifest_url = format!("{STOREEDGE_MANIFEST_BASE}/{pid}");
    let edge = curl_json(&manifest_url, None).ok().map(|v| parse_storeedge_manifest(&v, &pid));
    if let Some(ref em) = edge
        && em.installer.is_some()
        && !is_placeholder_version(&em.version)
    {
        return Ok(MsStoreLatestVersion {
            product_id: pid,
            name: em.name.clone(),
            version: em.version.clone(),
            kind: "win32".to_owned(),
        });
    }

    // 2. MSIX / APPX Microsoft Store packages (`9*`): compare against FE3 `PackageMoniker` version.
    let catalog_url = format!("{DISPLAY_CATALOG_BASE}?bigIds={pid}&market=US&languages=en-US");
    let dc_json = curl_json(&catalog_url, None)?;
    let dc = parse_display_catalog(&dc_json)
        .ok_or_else(|| format!("Microsoft Store product '{pid}' has no downloadable Windows package"))?;
    let title =
        if dc.title.is_empty() { edge.as_ref().map_or_else(|| pid.clone(), |e| e.name.clone()) } else { dc.title };
    let ca_file = ensure_pinned_ms_ca_path(temp_root)?;
    let cand = resolve_fe3_best_candidate(&ca_file, &dc.wu_category_id, &dc.package_identity_name)?;
    Ok(MsStoreLatestVersion {
        product_id: pid,
        name: title,
        version: format_fe3_version(cand.version_tuple),
        kind: "msix".to_owned(),
    })
}

/// Collect installed Microsoft Store apps from both the package ledger and isolated `msstore-*` prefixes.
#[must_use]
pub fn list_installed_msstore_records(dirs: &XdgDirs) -> Vec<(String, String, String, String)> {
    let mut records: Vec<(String, String, String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Ok(ledger) = PackageLedger::load(&package_ledger_path(dirs)) {
        for pkg in ledger.list(Some(PkgSource::Winget)) {
            if let Some(pid) = extract_msstore_product_id(&pkg.id)
                && seen.insert(pid.clone())
            {
                records.push((pid, pkg.app_id.clone(), pkg.name.clone(), pkg.version.clone()));
            }
        }
    }
    let prefixes_dir = dirs.data_home.join("neodesk/compat/windows");
    if let Ok(entries) = fs::read_dir(prefixes_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(slug) = fname.to_str() else { continue };
            let Some(pid) = extract_msstore_product_id(slug) else { continue };
            if !seen.insert(pid.clone()) {
                continue;
            }
            let Ok(manifest) = load_manifest(&entry.path()) else { continue };
            records.push((pid, slug.to_owned(), manifest.name, String::new()));
        }
    }
    records.sort_by_key(|a| a.2.to_ascii_lowercase());
    records
}

/// Check every installed Microsoft Store app for available updates (`#504`).
///
/// # Errors
/// Returns an error only if creating the temporary working folder fails; individual app lookup errors
/// are collected in `MsStoreUpdateCheckReport::errors` so remaining apps still report updates.
pub fn check_msstore_updates(dirs: &XdgDirs, filter: Option<&str>) -> Result<MsStoreUpdateCheckReport, String> {
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, "msstore-update-check")?);
    let q_low = filter.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let installed: Vec<(String, String, String, String)> = list_installed_msstore_records(dirs)
        .into_iter()
        .filter(|(pid, app_id, name, _)| {
            q_low.as_deref().is_none_or(|q| {
                pid.to_ascii_lowercase() == q
                    || app_id.to_ascii_lowercase() == q
                    || name.to_ascii_lowercase().contains(q)
            })
        })
        .collect();

    // Pre-materialize the pinned CA bundle once before spawning parallel workers so threads never race writing it.
    let _ = ensure_pinned_ms_ca_path(&work.0);
    let updates = Mutex::new(Vec::new());
    let errors = Mutex::new(Vec::new());
    let next_idx = AtomicUsize::new(0);
    let worker_count = installed.len().clamp(1, 4);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let idx = next_idx.fetch_add(1, AtomicOrdering::Relaxed);
                    let Some((pid, app_id, name, installed_version)) = installed.get(idx) else {
                        break;
                    };
                    match check_latest_msstore_version(pid, &work.0) {
                        Ok(latest) => {
                            if is_version_newer(installed_version, &latest.version) {
                                let display_name = if name.trim().is_empty() { latest.name } else { name.clone() };
                                if let Ok(mut guard) = updates.lock() {
                                    guard.push(MsStoreAvailableUpdate {
                                        product_id: pid.clone(),
                                        app_id: app_id.clone(),
                                        name: display_name,
                                        installed_version: installed_version.clone(),
                                        available_version: latest.version,
                                        kind: latest.kind,
                                    });
                                }
                            }
                        }
                        Err(err) => {
                            if let Ok(mut guard) = errors.lock() {
                                guard.push(format!("{name} ({pid}): {err}"));
                            }
                        }
                    }
                }
            });
        }
    });
    let mut updates = updates.into_inner().unwrap_or_default();
    updates.sort_by_key(|u| u.name.to_ascii_lowercase());
    let mut errors = errors.into_inner().unwrap_or_default();
    errors.sort();

    let checked_at_utc = glib::DateTime::now_utc()
        .and_then(|d| d.format("%Y-%m-%dT%H:%M:%SZ"))
        .map_or_else(|_| String::new(), |s| s.to_string());
    Ok(MsStoreUpdateCheckReport { checked_at_utc, checked_count: installed.len(), updates, errors })
}

/// Canonical Microsoft Store web product page URL (`https://apps.microsoft.com/detail/<ID>`).
#[must_use]
pub fn msstore_web_url(product_id: &str) -> String {
    format!("https://apps.microsoft.com/detail/{}", product_id.trim().to_ascii_uppercase())
}

/// Pricing metadata returned by Microsoft Store catalog endpoints for a product.
#[derive(Debug, Clone, PartialEq)]
pub struct MsStorePricing {
    /// Human-readable product title.
    pub title: String,
    /// Display price text reported by Microsoft Store (e.g. `"Free"`, `"$4.99"`, `"Paid"`, `"Included"`).
    pub display_price: String,
    /// Numeric price reported by Microsoft Store, when present.
    pub price: Option<f64>,
    /// `true` only when the catalog positively confirms the product is free to download.
    pub is_free: bool,
}

/// Return `true` only when Microsoft Store pricing fields positively confirm a free download.
///
/// Paid Win32 (`XP*`) listings report `"DisplayPrice": "Paid"` with `"Price": 0.0`, and Game Pass
/// titles report `"DisplayPrice": "Included"` with `"Price": 0.0`, so `Price == 0.0` alone must
/// never mark an app free.
#[must_use]
pub fn is_store_price_free(display_price: &str, price: Option<f64>) -> bool {
    if price.is_some_and(|p| !p.is_finite() || p > 0.0) {
        return false;
    }
    let trimmed = display_price.trim();
    if trimmed.is_empty() {
        price == Some(0.0)
    } else {
        trimmed.eq_ignore_ascii_case("Free") || trimmed.eq_ignore_ascii_case("Free+")
    }
}

/// Parse product pricing from Microsoft's `storeedgefd.dsx.mp.microsoft.com/v9.0/products/<ID>` payload
/// (covers both Win32 `XP*` and MSIX `9*` products).
#[must_use]
pub fn parse_store_product_pricing(val: &Value, product_id: &str) -> Option<MsStorePricing> {
    let payload = val.get("Payload")?;
    let title = payload
        .get("Title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(product_id)
        .to_owned();
    let full_sku = payload.get("Skus").and_then(Value::as_array).and_then(|skus| {
        skus.iter().find(|s| s.get("SkuType").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("full")))
    });
    let display_price = payload
        .get("DisplayPrice")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            full_sku
                .and_then(|s| s.get("DisplayPrice"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("")
        .to_owned();
    let price = payload
        .get("Price")
        .and_then(Value::as_f64)
        .or_else(|| full_sku.and_then(|s| s.get("Price")).and_then(Value::as_f64));
    if display_price.is_empty() && price.is_none() {
        return None;
    }
    let is_free = is_store_price_free(&display_price, price);
    Some(MsStorePricing { title, display_price, price, is_free })
}

/// Parse product pricing from Microsoft's `displaycatalog.mp.microsoft.com/v7.0/products` payload,
/// inspecting only `Purchase` availabilities so `$0` trial/license availabilities never mask a paid app.
#[must_use]
pub fn parse_display_catalog_pricing(val: &Value, product_id: &str) -> Option<MsStorePricing> {
    let prod = val.get("Products")?.as_array()?.first()?;
    let title = prod
        .get("LocalizedProperties")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|p| p.get("ProductTitle"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(product_id)
        .to_owned();

    let mut purchase_price: Option<(f64, String)> = None;
    for sku_avail in prod.get("DisplaySkuAvailabilities")?.as_array()? {
        for avail in sku_avail.get("Availabilities").and_then(Value::as_array).into_iter().flatten() {
            let has_purchase = avail.get("Actions").and_then(Value::as_array).is_some_and(|acts| {
                acts.iter().any(|a| a.as_str().is_some_and(|s| s.eq_ignore_ascii_case("Purchase")))
            });
            if !has_purchase {
                continue;
            }
            let Some(price_obj) = avail.get("OrderManagementData").and_then(|o| o.get("Price")) else {
                continue;
            };
            let Some(list_price) = price_obj.get("ListPrice").and_then(Value::as_f64) else {
                continue;
            };
            let currency = price_obj.get("CurrencyCode").and_then(Value::as_str).unwrap_or("USD").trim().to_owned();
            if list_price > 0.0 {
                purchase_price = Some((list_price, currency));
                break;
            }
            if purchase_price.is_none() {
                purchase_price = Some((list_price, currency));
            }
        }
        if purchase_price.as_ref().is_some_and(|(p, _)| *p > 0.0) {
            break;
        }
    }

    let (list_price, currency) = purchase_price?;
    let display_price = if list_price == 0.0 {
        "Free".to_owned()
    } else if currency.eq_ignore_ascii_case("USD") {
        format!("${list_price:.2}")
    } else {
        format!("{list_price:.2} {currency}")
    };
    let is_free = is_store_price_free(&display_price, Some(list_price));
    Some(MsStorePricing { title, display_price, price: Some(list_price), is_free })
}

/// Return `true` for desktop (`XP*`) listings provided and billed directly by their publisher.
///
/// The Microsoft Store never processes purchases for `XP*` desktop apps; labels like `"Paid"`,
/// `"Subscription"`, or `"Freemium"` describe the publisher's own billing inside the app, and
/// Windows' Microsoft Store always offers an **Install** button for them (`#503`).
#[must_use]
pub fn is_publisher_managed_desktop_product(product_id: &str) -> bool {
    product_id.trim().to_ascii_uppercase().starts_with("XP")
}

/// Refuse installing any non-free Store-billed (`9*`) Microsoft Store product with a plain
/// user-facing explanation; publisher-managed desktop (`XP*`) apps remain installable.
///
/// # Errors
/// Returns a plain-language sentence directing the user to Microsoft's website whenever a
/// Store-billed (`9*`) product is paid, requires a subscription, or cannot be confirmed free.
pub fn ensure_product_is_free_for_install(product_id: &str, pricing: &MsStorePricing) -> Result<(), String> {
    if is_publisher_managed_desktop_product(product_id) || pricing.is_free {
        return Ok(());
    }
    let pid = product_id.trim().to_ascii_uppercase();
    let web_url = msstore_web_url(&pid);
    let name = if pricing.title.trim().is_empty() { pid.as_str() } else { pricing.title.trim() };
    let dp = pricing.display_price.trim();
    if dp.eq_ignore_ascii_case("Included") {
        return Err(format!(
            "{name} requires a Microsoft Store purchase or subscription, and NeoDesk cannot check which apps your Microsoft account owns. Buy or check ownership on Microsoft's website: {web_url}"
        ));
    }
    if dp.is_empty() || dp.eq_ignore_ascii_case("Paid") {
        return Err(format!(
            "{name} is a paid Microsoft Store app, and NeoDesk cannot check which apps your Microsoft account owns. Buy it on Microsoft's website: {web_url}"
        ));
    }
    Err(format!(
        "{name} is a paid Microsoft Store app ({dp}), and NeoDesk cannot check which apps your Microsoft account owns. Buy it on Microsoft's website: {web_url}"
    ))
}

fn verify_msstore_product_is_free(pid: &str) -> Result<(), String> {
    if is_publisher_managed_desktop_product(pid) {
        return Ok(());
    }
    let v9_url = format!("{STOREEDGE_PRODUCTS_BASE}/{pid}?market=US&locale=en-us&deviceFamily=Windows.Desktop");
    if let Ok(v9_json) = curl_json(&v9_url, None)
        && let Some(pricing) = parse_store_product_pricing(&v9_json, pid)
    {
        return ensure_product_is_free_for_install(pid, &pricing);
    }
    let dc_url = format!("{DISPLAY_CATALOG_BASE}?bigIds={pid}&market=US&languages=en-US");
    if let Ok(dc_json) = curl_json(&dc_url, None)
        && let Some(pricing) = parse_display_catalog_pricing(&dc_json, pid)
    {
        return ensure_product_is_free_for_install(pid, &pricing);
    }
    Err(format!(
        "Could not confirm whether Microsoft Store app '{pid}' is free. Refusing to install without checking its price. View it on Microsoft's website: {}",
        msstore_web_url(pid)
    ))
}

/// Download, verify, silently install, and natively integrate any installable official Microsoft
/// Store application (publisher-managed Win32 `XP*` installers and free MSIX/APPX `9*` Store
/// packages) (`H264`).
///
/// # Errors
/// Returns a user-facing error if the product ID is invalid, a paid/subscription Store-billed
/// (`9*`) app, unavailable, fails checksum validation, or fails installation.
pub fn install_msstore_product(dirs: &XdgDirs, product_id: &str) -> Result<InstalledPackage, String> {
    let pid = product_id.trim();
    if !is_valid_msstore_id(pid) {
        return Err(format!("invalid Microsoft Store Product ID '{pid}'"));
    }
    // Always verify live pricing for Store-billed (9*) apps before downloading any payload (#503).
    verify_msstore_product_is_free(pid)?;

    let app_id = msstore_app_id(pid);
    let existing_pfx = prefix_dir(dirs, &app_id);
    let existing_manifest = load_manifest(&existing_pfx).ok();
    let existed_before = existing_manifest.is_some();
    if let Some(ref manifest) = existing_manifest {
        crate::pkgmgr::ensure_prefix_not_running(&existing_pfx, &manifest.name)?;
    }
    let work = TempWorkDir(pkgmgr_temp_dir(dirs, &app_id)?);
    emit_gui_progress(0, "", "", "Starting download");

    // 1. Inspect official StoreEdgeFD package manifest (handles Win32 XP* apps directly with mandatory SHA-256).
    let manifest_url = format!("{STOREEDGE_MANIFEST_BASE}/{pid}");
    let edge = curl_json(&manifest_url, None).ok().map(|v| parse_storeedge_manifest(&v, pid));

    let (display_name, version, resolved, dl_path, checksum_verified) = if let Some(ref em) = edge
        && let Some(inst) = em.installer.clone()
    {
        let expected_sha = inst.installer_sha256.trim().to_ascii_lowercase();
        if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "Microsoft Store manifest for {pid} is missing a valid SHA-256 checksum; refusing unverified download"
            ));
        }
        let default_fname = match inst.installer_type {
            WingetInstallerType::Msi | WingetInstallerType::Wix => format!("{app_id}.msi"),
            WingetInstallerType::Zip => format!("{app_id}.zip"),
            WingetInstallerType::Msix => format!("{app_id}.msix"),
            _ => format!("{app_id}.exe"),
        };
        let dl_name = filename_from_url(&inst.installer_url, &default_fname);
        let dl_path = work.0.join(&dl_name);
        let _ = writeln!(std::io::stdout(), "Downloading {} ({pid}) from Microsoft Store…", em.name);
        curl_download_file(&inst.installer_url, &dl_path)?;
        emit_gui_progress(86, "", "", "Verifying");
        let actual = compute_sha256_hex(&dl_path)?;
        if actual != expected_sha {
            return Err(format!("SHA-256 verification failed for {pid}: expected {expected_sha}, got {actual}"));
        }
        (em.name.clone(), em.version.clone(), inst, dl_path, true)
    } else {
        // 2. MSIX / APPX Microsoft Store package (9*): resolve WuCategoryId via DisplayCatalog + FE3 (pinned CA)
        //    and strictly verify the FE3 TLS-delivered cryptographic digest before extracting the payload.
        let catalog_url = format!("{DISPLAY_CATALOG_BASE}?bigIds={pid}&market=US&languages=en-US");
        let dc_json = curl_json(&catalog_url, None)?;
        let dc = parse_display_catalog(&dc_json)
            .ok_or_else(|| format!("Microsoft Store product '{pid}' has no downloadable Windows package"))?;
        let title = if dc.title.is_empty() {
            edge.as_ref().map_or_else(|| pid.to_owned(), |e| e.name.clone())
        } else {
            dc.title
        };
        let ca_file = ensure_pinned_ms_ca_path(&work.0)?;
        let (package_url, fname, ver, digest) =
            resolve_fe3_msix_download(&ca_file, &dc.wu_category_id, &dc.package_identity_name)?;
        let dl_path = work.0.join(&fname);
        let _ = writeln!(std::io::stdout(), "Downloading {title} ({pid}) from Microsoft Store…");
        curl_download_file(&package_url, &dl_path)?;
        emit_gui_progress(86, "", "", "Verifying");
        verify_fe3_digest(&dl_path, &digest)?;
        let inst = ResolvedWingetInstaller {
            architecture: "x64".to_owned(),
            installer_type: WingetInstallerType::Msix,
            installer_url: package_url,
            installer_sha256: if digest.alg == Fe3DigestAlg::Sha256 { digest.hex } else { String::new() },
            scope: None,
            switches: WingetSwitches::default(),
            nested_installer_type: None,
            nested_files: Vec::new(),
            commands: Vec::new(),
        };
        (title, ver, inst, dl_path, true)
    };

    emit_gui_progress(90, "", "", "Installing");
    let (pfx, app_manifest, env) = prepare_isolated_pkg_prefix(dirs, &app_id, &display_name, &[])?;
    let res = install_winget_payload(
        dirs,
        &app_id,
        &display_name,
        &version,
        &resolved,
        &dl_path,
        &work.0,
        &pfx,
        app_manifest,
        &env,
        None,
        checksum_verified,
    );
    if res.is_ok() {
        emit_gui_progress(100, "", "", "Installed");
    }
    if res.is_err() && !existed_before {
        let _ = uninstall_installed_app(dirs, &app_id);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_msstore_ids_and_parses_search_and_manifest_json() {
        assert!(is_valid_msstore_id("XP9KHM4BK9FZ7Q"));
        assert!(is_valid_msstore_id("9WZDNCRFHVN5"));
        assert!(!is_valid_msstore_id("bad;id"));
        assert!(!is_valid_msstore_id("../etc"));
        assert!(!is_valid_msstore_id("short"));
        assert_eq!(msstore_app_id("XP9KHM4BK9FZ7Q"), "msstore-xp9khm4bk9fz7q");

        let search_json = json!({
            "Data": [
                {"PackageIdentifier": "XP89DCGQ3K6VLD", "PackageName": "Microsoft PowerToys", "Publisher": "Microsoft Corporation"},
                {"PackageIdentifier": "9N0DX20HK701", "PackageName": "Windows Terminal", "Publisher": "Microsoft Corporation"}
            ]
        });
        let hits = parse_search_response(&search_json);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].kind, "win32");
        assert_eq!(hits[1].kind, "msix");

        let manifest_json = json!({
            "Data": {
                "Versions": [{
                    "PackageVersion": "0.103.0",
                    "DefaultLocale": { "PackageName": "Microsoft PowerToys" },
                    "Installers": [
                        { "Architecture": "arm64", "InstallerType": "exe", "InstallerUrl": "https://example.test/arm.exe" },
                        { "Architecture": "x64", "InstallerType": "exe", "InstallerUrl": "https://example.test/x64.exe",
                          "InstallerSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                          "InstallerSwitches": { "Silent": "/quiet" } }
                    ]
                }]
            }
        });
        let parsed = parse_storeedge_manifest(&manifest_json, "XP89DCGQ3K6VLD");
        assert_eq!(parsed.name, "Microsoft PowerToys");
        let inst = parsed.installer.expect("x64 installer selected");
        assert_eq!(inst.architecture, "x64");
        assert_eq!(inst.installer_url, "https://example.test/x64.exe");
        assert_eq!(inst.switches.silent.as_deref(), Some("/quiet"));
    }

    #[test]
    fn parses_display_catalog_and_selects_latest_non_encrypted_fe3_msix() {
        let dc_json = json!({
            "Products": [{
                "LocalizedProperties": [{ "ProductTitle": "Windows Calculator" }],
                "Properties": { "PackageIdentityName": "Microsoft.WindowsCalculator" },
                "DisplaySkuAvailabilities": [{
                    "Sku": { "Properties": { "FulfillmentData": {
                        "WuCategoryId": "e632fe90-a5ba-43aa-bf81-9de8413e83d8",
                        "PackageFamilyName": "Microsoft.WindowsCalculator_8wekyb3d8bbwe"
                    }}}
                }]
            }]
        });
        let dc = parse_display_catalog(&dc_json).expect("dc");
        assert_eq!(dc.title, "Windows Calculator");
        assert_eq!(dc.wu_category_id, "e632fe90-a5ba-43aa-bf81-9de8413e83d8");
        assert_eq!(dc.package_identity_name, "Microsoft.WindowsCalculator");

        let sample_sync = r#"
<UpdateInfo><ID>10</ID><Xml>&lt;UpdateIdentity UpdateID="aaa-111" RevisionNumber="1" /&gt;&lt;ApplicabilityRules&gt;&lt;Metadata&gt;&lt;AppxPackageMetadata&gt;&lt;AppxMetadata PackageMoniker="Microsoft.WindowsCalculator_2018.1.0.0_neutral_~_8wekyb3d8bbwe" /&gt;&lt;/AppxPackageMetadata&gt;&lt;/Metadata&gt;&lt;/ApplicabilityRules&gt;</Xml></UpdateInfo>
<UpdateInfo><ID>20</ID><Xml>&lt;UpdateIdentity UpdateID="bbb-222" RevisionNumber="2" /&gt;&lt;ApplicabilityRules&gt;&lt;Metadata&gt;&lt;AppxPackageMetadata&gt;&lt;AppxMetadata PackageMoniker="Microsoft.WindowsCalculator_2021.2607.0.0_neutral_~_8wekyb3d8bbwe" /&gt;&lt;/AppxPackageMetadata&gt;&lt;/Metadata&gt;&lt;/ApplicabilityRules&gt;</Xml></UpdateInfo>
<Update><ID>10</ID><Xml>&lt;Files&gt;&lt;File FileName="old.eappxbundle" Digest="OIQEpTlnRhd8OWgcaZCT+Bc0xmI=" DigestAlgorithm="SHA1" /&gt;&lt;/Files&gt;</Xml></Update>
<Update><ID>20</ID><Xml>&lt;Files&gt;&lt;File FileName="calc.msixbundle" Digest="OIQEpTlnRhd8OWgcaZCT+Bc0xmI=" DigestAlgorithm="SHA1"&gt;&lt;AdditionalDigest Algorithm="SHA256"&gt;uU0nuZNNPgilLlLX2n2r+sSE7+N6U4DukIj3rOLvzek=&lt;/AdditionalDigest&gt;&lt;/File&gt;&lt;/Files&gt;</Xml></Update>
"#;
        let cand = select_best_fe3_candidate(sample_sync, "Microsoft.WindowsCalculator").expect("cand");
        assert_eq!(cand.update_id, "bbb-222");
        assert_eq!(cand.filename, "calc.msixbundle");
        assert_eq!(cand.version_tuple, [2021, 2607, 0, 0]);
        assert_eq!(cand.digest.alg, Fe3DigestAlg::Sha256);
        assert_eq!(cand.digest.hex, "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9");
        assert!(EMBEDDED_MS_ROOT_2011.contains("BEGIN CERTIFICATE"));

        // Reject any FE3 file entry missing a cryptographic digest (fail closed).
        let unsigned_sync = r#"
<UpdateInfo><ID>20</ID><Xml>&lt;UpdateIdentity UpdateID="bbb-222" RevisionNumber="2" /&gt;&lt;ApplicabilityRules&gt;&lt;Metadata&gt;&lt;AppxPackageMetadata&gt;&lt;AppxMetadata PackageMoniker="Microsoft.WindowsCalculator_2021.2607.0.0_neutral_~_8wekyb3d8bbwe" /&gt;&lt;/AppxPackageMetadata&gt;&lt;/Metadata&gt;&lt;/ApplicabilityRules&gt;</Xml></UpdateInfo>
<Update><ID>20</ID><Xml>&lt;Files&gt;&lt;File FileName="calc.msixbundle" /&gt;&lt;/Files&gt;</Xml></Update>
"#;
        assert!(select_best_fe3_candidate(unsigned_sync, "Microsoft.WindowsCalculator").is_none());
    }

    #[test]
    fn verifies_fe3_sha256_and_sha1_digests_and_rejects_tampered_payload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = dir.path().join("pkg.msixbundle");
        fs::write(&payload, b"hello world").expect("write");

        let sha256_ok = Fe3Digest {
            alg: Fe3DigestAlg::Sha256,
            hex: decode_base64_to_hex("uU0nuZNNPgilLlLX2n2r+sSE7+N6U4DukIj3rOLvzek=").expect("b64 sha256"),
        };
        verify_fe3_digest(&payload, &sha256_ok).expect("valid sha256");

        let sha1_ok = Fe3Digest {
            alg: Fe3DigestAlg::Sha1,
            hex: decode_base64_to_hex("Kq5sNclPz7QV2+lfQIuc6R7oRu0=").expect("b64 sha1"),
        };
        verify_fe3_digest(&payload, &sha1_ok).expect("valid sha1");

        // Tamper 1 byte -> both SHA-256 and SHA-1 MUST fail closed.
        fs::write(&payload, b"hello worlD").expect("tamper");
        assert!(verify_fe3_digest(&payload, &sha256_ok).is_err());
        assert!(verify_fe3_digest(&payload, &sha1_ok).is_err());
        assert_eq!(decode_base64_to_hex("not!valid!b64"), None);
    }

    #[test]
    fn refuses_recorded_paid_store_products_and_accepts_free_win32_and_msix() {
        // Recorded live Microsoft Store v9 response for paid MSIX app Crosshair X ($4.99).
        let paid_msix_v9 = json!({
            "Payload": {
                "ProductId": "9P8PRDD1ZM6L",
                "Title": "Crosshair X",
                "PublisherName": "CenterPoint Gaming",
                "DisplayPrice": "$4.99",
                "Price": 4.99,
                "Skus": [{
                    "SkuId": "0010",
                    "SkuType": "full",
                    "DisplayPrice": "$4.99",
                    "Price": 4.99,
                    "CurrencyCode": "USD"
                }]
            }
        });
        let p_crosshair = parse_store_product_pricing(&paid_msix_v9, "9P8PRDD1ZM6L").expect("crosshair pricing");
        assert!(!p_crosshair.is_free);
        let err = ensure_product_is_free_for_install("9P8PRDD1ZM6L", &p_crosshair).expect_err("must refuse paid app");
        assert!(err.contains("Crosshair X"), "{err}");
        assert!(err.contains("$4.99"), "{err}");
        assert!(err.contains("https://apps.microsoft.com/detail/9P8PRDD1ZM6L"), "{err}");

        // Recorded live DisplayCatalog response for HEVC Video Extensions ($0.99 Purchase + $0.00 License/trial).
        let paid_dc = json!({
            "Products": [{
                "LocalizedProperties": [{ "ProductTitle": "HEVC Video Extensions" }],
                "DisplaySkuAvailabilities": [{
                    "Availabilities": [
                        { "Actions": ["Details", "Fulfill", "Purchase", "Browse"], "OrderManagementData": { "Price": { "ListPrice": 0.99, "CurrencyCode": "USD" } } },
                        { "Actions": ["License", "Browse", "Details"], "OrderManagementData": { "Price": { "ListPrice": 0.0, "CurrencyCode": "USD" } } }
                    ]
                }]
            }]
        });
        let p_hevc = parse_display_catalog_pricing(&paid_dc, "9NMZLZ57R3T7").expect("hevc pricing");
        assert!(!p_hevc.is_free, "$0 license availability must never mask $0.99 Purchase price");
        let err_hevc = ensure_product_is_free_for_install("9NMZLZ57R3T7", &p_hevc).expect_err("must refuse HEVC");
        assert!(err_hevc.contains("$0.99"), "{err_hevc}");

        // Recorded live v9 response for publisher-managed Win32 XP* app Adobe Photoshop
        // (DisplayPrice "Paid", Price 0.0): the publisher bills inside the app, never through the
        // Store, so is_free stays false (tag shows "Paid") while install is allowed.
        let paid_xp_v9 = json!({
            "Payload": {
                "ProductId": "XPFD4T9N395QN6",
                "Title": "Adobe Photoshop",
                "DisplayPrice": "Paid",
                "Price": 0.0,
                "Skus": [{ "SkuId": "XPFD4T9N395QN6", "SkuType": "Full", "DisplayPrice": "Paid", "Price": 0.0 }]
            }
        });
        let p_ps = parse_store_product_pricing(&paid_xp_v9, "XPFD4T9N395QN6").expect("photoshop pricing");
        assert!(!p_ps.is_free, "DisplayPrice=Paid with Price=0.0 keeps its Paid tag");
        assert!(
            ensure_product_is_free_for_install("XPFD4T9N395QN6", &p_ps).is_ok(),
            "publisher-managed XP* desktop apps must remain installable like in the real Store"
        );

        // Subscription-included title ("Included", Price 0.0) must also be refused.
        let sub_v9 = json!({
            "Payload": { "ProductId": "9NXP44L49SHJ", "Title": "Minecraft", "DisplayPrice": "Included", "Price": 0.0 }
        });
        let p_sub = parse_store_product_pricing(&sub_v9, "9NXP44L49SHJ").expect("sub pricing");
        assert!(!p_sub.is_free);
        assert!(ensure_product_is_free_for_install("9NXP44L49SHJ", &p_sub).is_err());

        // Free Win32 XP* (VS Code) and free MSIX 9* (Windows Terminal) pass cleanly.
        let free_xp = json!({
            "Payload": { "ProductId": "XP9KHM4BK9FZ7Q", "Title": "Visual Studio Code", "DisplayPrice": "Free", "Price": 0.0 }
        });
        let free_msix = json!({
            "Payload": { "ProductId": "9N0DX20HK701", "Title": "Windows Terminal", "DisplayPrice": "Free", "Price": 0.0 }
        });
        assert!(
            ensure_product_is_free_for_install(
                "XP9KHM4BK9FZ7Q",
                &parse_store_product_pricing(&free_xp, "XP9KHM4BK9FZ7Q").expect("vscode")
            )
            .is_ok()
        );
        assert!(
            ensure_product_is_free_for_install(
                "9N0DX20HK701",
                &parse_store_product_pricing(&free_msix, "9N0DX20HK701").expect("terminal")
            )
            .is_ok()
        );
    }

    #[test]
    fn compares_win32_and_msix_versions_and_extracts_msstore_product_ids() {
        assert_eq!(extract_msstore_product_id("msstore-9wzdncrfhvn5").as_deref(), Some("9WZDNCRFHVN5"));
        assert_eq!(extract_msstore_product_id("MSSTORE-xp9khm4bk9fz7q").as_deref(), Some("XP9KHM4BK9FZ7Q"));
        assert_eq!(extract_msstore_product_id("Microsoft.PowerToys"), None);
        assert_eq!(extract_msstore_product_id("msstore-../bad"), None);

        // Win32 PackageVersion & winget Version::Part comparisons (hyphenated dates & prereleases).
        assert!(is_version_newer("3.0.20", "3.0.21"));
        assert!(is_version_newer("1.9.5", "1.10.0"));
        assert!(!is_version_newer("3.0.21", "3.0.21"));
        assert!(!is_version_newer("3.0.21", "3.0.21.0"));
        assert!(!is_version_newer("3.0.22", "3.0.21"));
        assert!(is_version_newer("2024-11-05", "2024-12-01"));
        assert!(!is_version_newer("2024-12-01", "2024-11-05"));
        assert!(is_version_newer("1.2.3-beta2", "1.2.3-beta3"));
        assert!(!is_version_newer("1.2.3-beta3", "1.2.3-beta2"));
        assert!(is_version_newer("1.2.3-rc1", "1.2.3"));
        assert!(!is_version_newer("1.2.3", "1.2.3-rc1"));

        // MSIX PackageMoniker 4-part tuple comparisons.
        assert!(is_version_newer("2021.2400.0.0", "2021.2607.0.0"));
        assert!(!is_version_newer("2021.2607.0.0", "2021.2607.0.0"));
        assert!(!is_version_newer("2021.2607.1.0", "2021.2607.0.0"));

        // Placeholder / empty installed version vs concrete available version.
        assert!(is_version_newer("", "3.0.21"));
        assert!(is_version_newer("unknown", "2021.2607.0.0"));
        assert!(!is_version_newer("3.0.21", ""));
        assert!(!is_version_newer("3.0.21", "unknown"));

        let report = MsStoreUpdateCheckReport {
            checked_at_utc: "2027-01-02T11:30:00Z".to_owned(),
            checked_count: 2,
            updates: vec![MsStoreAvailableUpdate {
                product_id: "9WZDNCRFHVN5".to_owned(),
                app_id: "msstore-9wzdncrfhvn5".to_owned(),
                name: "Windows Calculator".to_owned(),
                installed_version: "2021.2400.0.0".to_owned(),
                available_version: "2021.2607.0.0".to_owned(),
                kind: "msix".to_owned(),
            }],
            errors: Vec::new(),
        };
        let encoded = update_report_to_json(&report);
        assert_eq!(encoded["checked_count"], 2);
        assert_eq!(encoded["updates"][0]["product_id"], "9WZDNCRFHVN5");
        assert_eq!(encoded["updates"][0]["available_version"], "2021.2607.0.0");
    }
}
