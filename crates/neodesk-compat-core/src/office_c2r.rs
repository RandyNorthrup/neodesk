// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Microsoft Office & Microsoft 365 Click-to-Run (`C2R`) detector, online bootstrapper
//! (`OfficeSetup.exe`) metadata parser, binary `.man.dat` stream manifest parser, App-V `vreg`
//! Windows Registry Binary Hive (`regf`) converter, and suite launcher metadata.
//!
//! Zero VMs, zero RDP, zero `unsafe` code (`unsafe_code = "deny"`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Persisted Click-to-Run update metadata saved at `<prefix>/office_c2r_state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfficeUpdateState {
    /// Product release ID (e.g. `"O365ProPlusRetail"`, `"ProPlus2019Retail"`).
    pub product_id: String,
    /// User-facing suite name (`"Microsoft 365"`, `"Microsoft Office 2019"`).
    pub suite_name: String,
    /// Microsoft Click-to-Run CDN channel GUID (`492350f6-3a01-4f97-b9c0-c7c6ddf67d60` = Current Channel).
    pub channel_guid: String,
    /// Culture tag (`"en-us"`).
    pub culture: String,
    /// Windows LCID (`1033`).
    pub lcid: u32,
    /// Currently installed Office Click-to-Run version (`"16.0.18526.20168"`).
    pub installed_version: String,
    /// Whether automatic background Click-to-Run updates are enabled (mirrors `UpdatesEnabled` in registry).
    #[serde(default = "default_true")]
    pub auto_updates_enabled: bool,
    /// Whether this installation is a modern Win10+ suite (Microsoft 365 / Office 2021+).
    #[serde(default = "default_true")]
    pub is_modern_win10: bool,
    /// Unix timestamp (seconds) of the last successful update check.
    #[serde(default)]
    pub last_checked_unix: u64,
}

const fn default_true() -> bool {
    true
}

/// Compare two dotted Office Click-to-Run version strings (`16.0.18526.20168` vs `16.0.18623.20156`).
/// Returns `true` when `candidate` is strictly newer than `current` (or `current` is empty/invalid).
#[must_use]
pub fn is_newer_office_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> = s.trim().split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<Vec<_>>>()?;
        (!parts.is_empty()).then_some(parts)
    };
    let Some(cand) = parse(candidate) else {
        return false;
    };
    let Some(cur) = parse(current) else {
        return true;
    };
    let len = cur.len().max(cand.len());
    for i in 0..len {
        let a = cur.get(i).copied().unwrap_or(0);
        let b = cand.get(i).copied().unwrap_or(0);
        if b != a {
            return b > a;
        }
    }
    false
}

/// Parse `"UpdatesEnabled"="True"|"False"` under `Software\\Microsoft\\Office\\ClickToRun\\Configuration`
/// from a Wine `system.reg` file so toggling **Disable/Enable Updates** inside Word/Excel immediately
/// controls NeoDesk's automatic Office updater.
#[must_use]
pub fn parse_updates_enabled_from_system_reg(reg_text: &str) -> Option<bool> {
    let mut in_cfg = false;
    let mut result = None;
    for raw in reg_text.lines() {
        let line = raw.trim();
        if line.starts_with('[') && line.contains(']') {
            let lower = line.to_ascii_lowercase();
            in_cfg = lower.contains("software\\\\microsoft\\\\office\\\\clicktorun\\\\configuration]")
                || lower.contains("software\\microsoft\\office\\clicktorun\\configuration]");
            continue;
        }
        if in_cfg && let Some(rest) = line.strip_prefix("\"UpdatesEnabled\"=") {
            let val = rest.trim().trim_matches('"');
            if val.eq_ignore_ascii_case("false") || val == "0" {
                result = Some(false);
            } else if val.eq_ignore_ascii_case("true") || val == "1" {
                result = Some(true);
            }
        }
    }
    result
}

/// Render a minimal `.reg` patch updating Office's Click-to-Run reported version, CDN channel URL,
/// and `UpdatesEnabled` setting without touching any user sign-in, licensing, or `user.reg` keys.
#[must_use]
pub fn render_office_update_version_reg(version: &str, channel_guid: &str, updates_enabled: bool) -> String {
    let channel_url = format!("http://officecdn.microsoft.com/pr/{channel_guid}");
    let enabled = if updates_enabled { "True" } else { "False" };
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Office\\ClickToRun\\Configuration]\r\n");
    let _ = write!(out, "\"UpdatesEnabled\"=\"{enabled}\"\r\n");
    let _ = write!(out, "\"CDNBaseUrl\"=\"{channel_url}\"\r\n");
    let _ = write!(out, "\"UpdateChannel\"=\"{channel_url}\"\r\n");
    if !version.is_empty() {
        let _ = write!(out, "\"VersionToReport\"=\"{version}\"\r\n");
        let _ = write!(out, "\"ClientVersionToReport\"=\"{version}\"\r\n");
    }
    out.push_str("\"InstallationPath\"=\"C:\\\\Program Files\\\\Microsoft Office\"\r\n");
    out.push_str("\"ClientFolder\"=\"C:\\\\Program Files\\\\Common Files\\\\Microsoft Shared\\\\ClickToRun\"\r\n");
    out
}

/// Official Microsoft 365 Current Channel CDN base URL (`492350f6-3a01-4f97-b9c0-c7c6ddf67d60`).
pub const OFFICE_CDN_CURRENT_CHANNEL_GUID: &str = "492350f6-3a01-4f97-b9c0-c7c6ddf67d60";

/// Official Microsoft Office Click-to-Run CDN root.
pub const OFFICE_CDN_BASE_URL: &str = "https://officecdn.microsoft.com/pr";

/// One application shipped inside a Microsoft Office / Microsoft 365 Click-to-Run suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfficeSuiteApp {
    /// Stable short key (`"word"`, `"excel"`, `"powerpoint"`, …).
    pub key: &'static str,
    /// User-facing desktop launcher name (`"Microsoft Word"`).
    pub display_name: &'static str,
    /// Executable filename inside `root\Office16\`.
    pub exe_name: &'static str,
    /// Optional default launch arguments (e.g. `"/q"` skips Word's splash-thread COM race).
    pub default_args: &'static [&'static str],
    /// Desktop MIME types handled natively by this application.
    pub mime_types: &'static [&'static str],
}

/// Complete Microsoft Office / Microsoft 365 Click-to-Run application catalog.
pub const OFFICE_SUITE_APPS: &[OfficeSuiteApp] = &[
    OfficeSuiteApp {
        key: "word",
        display_name: "Microsoft Word",
        exe_name: "WINWORD.EXE",
        default_args: &["/q"],
        mime_types: &[
            "application/msword",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.ms-word.document.macroEnabled.12",
            "application/rtf",
        ],
    },
    OfficeSuiteApp {
        key: "excel",
        display_name: "Microsoft Excel",
        exe_name: "EXCEL.EXE",
        default_args: &[],
        mime_types: &[
            "application/vnd.ms-excel",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.ms-excel.sheet.macroEnabled.12",
            "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
            "text/csv",
        ],
    },
    OfficeSuiteApp {
        key: "powerpoint",
        display_name: "Microsoft PowerPoint",
        exe_name: "POWERPNT.EXE",
        default_args: &[],
        mime_types: &[
            "application/vnd.ms-powerpoint",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "application/vnd.ms-powerpoint.presentation.macroEnabled.12",
        ],
    },
    OfficeSuiteApp {
        key: "outlook",
        display_name: "Microsoft Outlook",
        exe_name: "OUTLOOK.EXE",
        default_args: &[],
        mime_types: &["message/rfc822"],
    },
    OfficeSuiteApp {
        key: "onenote",
        display_name: "Microsoft OneNote",
        exe_name: "ONENOTE.EXE",
        default_args: &[],
        mime_types: &[],
    },
    OfficeSuiteApp {
        key: "access",
        display_name: "Microsoft Access",
        exe_name: "MSACCESS.EXE",
        default_args: &[],
        mime_types: &["application/msaccess"],
    },
    OfficeSuiteApp {
        key: "publisher",
        display_name: "Microsoft Publisher",
        exe_name: "MSPUB.EXE",
        default_args: &[],
        mime_types: &["application/vnd.ms-publisher"],
    },
];

/// Detected Microsoft Office / Microsoft 365 Click-to-Run installation source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfficeC2rSource {
    /// Mounted or extracted directory containing `Office/Data/` (or `Setup.exe` beside it).
    Directory {
        /// Directory holding `Office/Data/` (`data_dir` itself).
        data_dir: PathBuf,
        /// Detected version directory inside `Office/Data/` (e.g. `16.0.14026.20302`), if present.
        version_dir: Option<PathBuf>,
        /// Product release ID hint inferred from filename/directory (e.g. `"ProPlus2019Retail"`).
        product_id: String,
    },
    /// Unmounted `.img` or `.iso` disk image containing an Office Click-to-Run payload.
    DiskImage {
        /// Path to the `.img` or `.iso` file.
        image_path: PathBuf,
        /// Product release ID hint inferred from filename.
        product_id: String,
    },
    /// Official Microsoft 365 / Office online Click-to-Run bootstrapper (`OfficeSetup.exe`).
    OnlineBootstrapper {
        /// Path to `OfficeSetup.exe`.
        exe_path: PathBuf,
        /// Target product release ID (e.g. `"O365ProPlusRetail"` or `"O365HomePremRetail"`).
        product_id: String,
        /// Target culture tag (e.g. `"en-us"`).
        culture: String,
        /// Windows LCID corresponding to `culture` (e.g. `1033` for `en-us`).
        lcid: u32,
        /// Microsoft CDN channel GUID (defaults to Current Channel `492350f6-...`).
        channel_guid: String,
    },
}

impl OfficeC2rSource {
    /// Product release ID inferred from this source.
    #[must_use]
    pub fn product_id(&self) -> &str {
        match self {
            Self::Directory { product_id, .. }
            | Self::DiskImage { product_id, .. }
            | Self::OnlineBootstrapper { product_id, .. } => product_id,
        }
    }

    /// Human-readable suite display name (`"Microsoft 365"`, `"Microsoft Office 2021"`, etc.).
    #[must_use]
    pub fn suite_display_name(&self) -> &'static str {
        let lower = self.product_id().to_ascii_lowercase();
        if lower.contains("o365") || matches!(self, Self::OnlineBootstrapper { .. }) {
            "Microsoft 365"
        } else if lower.contains("2024") {
            "Microsoft Office 2024"
        } else if lower.contains("2021") {
            "Microsoft Office 2021"
        } else {
            "Microsoft Office 2019"
        }
    }

    /// Stable isolated prefix slug (`"microsoft-365"`, `"microsoft-office-2019"`, etc.).
    #[must_use]
    pub fn prefix_app_id(&self) -> &'static str {
        let lower = self.product_id().to_ascii_lowercase();
        if lower.contains("o365") || matches!(self, Self::OnlineBootstrapper { .. }) {
            "microsoft-365"
        } else if lower.contains("2024") {
            "microsoft-office-2024"
        } else if lower.contains("2021") {
            "microsoft-office-2021"
        } else {
            "microsoft-office-2019"
        }
    }

    /// Whether this suite targets Microsoft 365 / Office 2021+ (`MinOSVersion 10.0`).
    #[must_use]
    pub fn is_modern_win10_suite(&self) -> bool {
        let lower = self.product_id().to_ascii_lowercase();
        matches!(self, Self::OnlineBootstrapper { .. })
            || lower.contains("o365")
            || lower.contains("2021")
            || lower.contains("2024")
    }
}

/// Infer an Office Click-to-Run product release ID from a filename or path.
#[must_use]
pub fn infer_product_id(path: &Path) -> String {
    let joined = path.to_string_lossy().to_ascii_lowercase();
    for (needle, product) in [
        ("proplus2024", "ProPlus2024Retail"),
        ("home2024", "Home2024Retail"),
        ("proplus2021", "ProPlus2021Retail"),
        ("proplus2019volume", "ProPlus2019Volume"),
        ("proplus2019", "ProPlus2019Retail"),
        ("homebusiness2019", "HomeBusiness2019Retail"),
        ("homestudent2019", "HomeStudent2019Retail"),
        ("o365proplus", "O365ProPlusRetail"),
        ("o365business", "O365BusinessRetail"),
        ("o365homeprem", "O365HomePremRetail"),
        ("officesetup", "O365ProPlusRetail"),
    ] {
        if joined.contains(needle) {
            return product.to_owned();
        }
    }
    "ProPlus2019Retail".to_owned()
}

/// Detect whether `path` is a Microsoft Office / Microsoft 365 Click-to-Run installer
/// (`.img`/`.iso` retail image, mounted `Office/Data` directory, `Setup.exe` beside `Office/Data`,
/// or official online `OfficeSetup.exe` Click-to-Run bootstrapper).
#[must_use]
pub fn detect_office_c2r_source(path: &Path) -> Option<OfficeC2rSource> {
    if path.is_file() {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
        if (ext == "img" || ext == "iso")
            && (name.contains("office")
                || name.contains("proplus")
                || name.contains("o365")
                || name.contains("homebusiness")
                || name.contains("homestudent")
                || name.contains("home2024"))
        {
            return Some(OfficeC2rSource::DiskImage {
                image_path: path.to_path_buf(),
                product_id: infer_product_id(path),
            });
        }
        if let Some(parent) = path.parent()
            && let Some(found) = find_office_data_dir(parent)
        {
            return Some(found);
        }
        if ext == "exe"
            && let Some(online) = detect_online_bootstrapper(path, &name)
        {
            return Some(online);
        }
        return None;
    }
    if path.is_dir() {
        return find_office_data_dir(path);
    }
    None
}

/// Inspect a standalone `.exe` (up to 16 MiB) for Microsoft's official Click-to-Run online
/// bootstrapper signature (`OfficeSetupBootstrapper` / `M_scenario_..._culture_..._lcid_...`).
fn detect_online_bootstrapper(path: &Path, lower_name: &str) -> Option<OfficeC2rSource> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > 20 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
        return None;
    }

    let marker_utf16 = encode_utf16le("OfficeSetupBootstrapper");
    let has_c2r_marker = bytes.windows(marker_utf16.len()).any(|w| w == marker_utf16.as_slice());
    let name_looks_office =
        lower_name.starts_with("officesetup") || (lower_name.contains("office") && lower_name.contains("setup"));
    if !has_c2r_marker && !name_looks_office {
        return None;
    }

    let (culture, lcid, embedded_product) =
        parse_bootstrapper_scenario_bytes(&bytes).unwrap_or_else(|| ("en-us".to_owned(), 1033, None));

    let product_id =
        embedded_product.filter(|p| !p.eq_ignore_ascii_case("none") && !p.is_empty()).unwrap_or_else(|| {
            let inferred = infer_product_id(path);
            if inferred == "ProPlus2019Retail" { "O365ProPlusRetail".to_owned() } else { inferred }
        });

    Some(OfficeC2rSource::OnlineBootstrapper {
        exe_path: path.to_path_buf(),
        product_id,
        culture,
        lcid,
        channel_guid: OFFICE_CDN_CURRENT_CHANNEL_GUID.to_owned(),
    })
}

/// Extract `(culture, lcid, product_release_id)` from an embedded UTF-16LE Click-to-Run resource
/// descriptor (`M_scenario_roaming_culture_en-us_lcid_1033_platform_x86_productreleaseid_none_`).
#[must_use]
pub fn parse_bootstrapper_scenario_bytes(bytes: &[u8]) -> Option<(String, u32, Option<String>)> {
    let needle = encode_utf16le("M_scenario_");
    let start = bytes.windows(needle.len()).position(|w| w == needle.as_slice())?;
    let end = (start + 512).min(bytes.len());
    let raw = decode_utf16le(&bytes[start..end]);
    let line = raw.split('\0').next()?;

    let culture = extract_token_between(line, "_culture_", "_lcid_")
        .map(str::to_ascii_lowercase)
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| "en-us".to_owned());
    let lcid = extract_token_between(line, "_lcid_", "_platform_").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1033);
    let product = line
        .split("_productreleaseid_")
        .nth(1)
        .and_then(|rest| rest.split('_').next())
        .filter(|p| !p.is_empty() && !p.eq_ignore_ascii_case("none"))
        .map(str::to_owned);
    Some((culture, lcid, product))
}

fn extract_token_between<'a>(haystack: &'a str, start_marker: &str, end_marker: &str) -> Option<&'a str> {
    let after = haystack.split(start_marker).nth(1)?;
    after.split(end_marker).next()
}

fn encode_utf16le(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for unit in s.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Extract the latest default x64 build version (e.g. `"16.0.20625.20232"`) from Microsoft's
/// `VersionDescriptor.xml` shipped inside `v64.cab`.
#[must_use]
pub fn parse_version_descriptor_build(xml: &str) -> Option<String> {
    let mut rest = xml;
    while let Some(pos) = rest.find("<AvailableBuild ") {
        let after = &rest[pos + 16..];
        let Some(end) = after.find('>') else {
            break;
        };
        let tag = &after[..end];
        rest = &after[end + 1..];
        let is_default = extract_xml_attr(tag, "RestrictionType").is_some_and(|t| t.eq_ignore_ascii_case("Default"));
        if is_default
            && let Some(ver) = extract_xml_attr(tag, "Version")
            && ver.starts_with("16.0.")
        {
            return Some(ver);
        }
    }
    if let Some(pos) = xml.find("<Available ")
        && let Some(end) = xml[pos..].find('>')
    {
        let tag = &xml[pos..pos + end];
        if let Some(ver) = extract_xml_attr(tag, "I640Version").or_else(|| extract_xml_attr(tag, "Build"))
            && ver.starts_with("16.0.")
        {
            return Some(ver);
        }
    }
    None
}

fn find_office_data_dir(base: &Path) -> Option<OfficeC2rSource> {
    let candidates =
        [base.join("Office").join("Data"), base.join("office").join("data"), base.join("Data"), base.to_path_buf()];
    for data_dir in candidates {
        if !data_dir.is_dir() {
            continue;
        }
        let has_v64 = data_dir.join("v64.cab").is_file() || data_dir.join("V64.CAB").is_file();
        let version_dir = std::fs::read_dir(&data_dir).ok().and_then(|entries| {
            entries.flatten().map(|e| e.path()).find(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("16.0.") || n.starts_with("15.0."))
            })
        });
        if has_v64 || version_dir.is_some() {
            return Some(OfficeC2rSource::Directory { data_dir, version_dir, product_id: infer_product_id(base) });
        }
    }
    None
}

/// One compressed (or raw) chunk inside a Click-to-Run `stream.x64.*.dat` blob, decoded from its
/// companion binary `stream.x64.*.man.dat` manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct C2rBinaryChunk {
    /// Destination uncompressed start offset inside the reconstructed file.
    pub uncomp_start: usize,
    /// Destination uncompressed end offset inside the reconstructed file.
    pub uncomp_end: usize,
    /// Source compressed start offset inside `stream.x64.*.dat`.
    pub comp_start: u64,
    /// Source compressed end offset inside `stream.x64.*.dat`.
    pub comp_end: u64,
}

/// One reconstructed file entry parsed from a binary Click-to-Run `stream.x64.*.man.dat` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct C2rBinaryManifestFile {
    /// Sanitized relative destination path (e.g. `root/Office16/WINWORD.EXE`).
    pub rel_path: String,
    /// Expected uncompressed file size in bytes.
    pub size: usize,
    /// Ordered list of chunks inside the companion `.dat` stream file.
    pub chunks: Vec<C2rBinaryChunk>,
}

/// Parse Microsoft's binary Click-to-Run stream manifest (`stream.x64.*.man.dat`).
///
/// Layout verified against Office 2019 (`16.0.14026.20302`) and Microsoft 365 (`16.0.20625.20232`):
/// - Header (`<6I`): `version, s1, s2, s3, s4, dat_size`
/// - File table (`s1..s2`): `[size: u32][chars: u16][s2_off: u32][9 reserved bytes][utf16le path]`
/// - Chunk table (`s2..s3`, 59-byte stride): `[back_file_off: u32][u0: u32][u1: u32][c0: u32][c1: u32][39 bytes]`
///
/// # Errors
/// Returns a descriptive error if the manifest header is truncated or out of bounds.
pub fn parse_c2r_binary_manifest(man: &[u8]) -> Result<Vec<C2rBinaryManifestFile>, String> {
    if man.len() < 24 {
        return Err("C2R binary manifest is truncated (fewer than 24 header bytes)".to_owned());
    }
    let _ver = read_u32_le(man, 0);
    let s1 = read_u32_le(man, 4) as usize;
    let s2 = read_u32_le(man, 8) as usize;
    let s3 = read_u32_le(man, 12) as usize;
    if s1 > s2 || s2 > s3 || s3 > man.len() {
        return Err(format!(
            "C2R binary manifest section offsets out of bounds (s1={s1}, s2={s2}, s3={s3}, len={})",
            man.len()
        ));
    }

    let mut files = Vec::new();
    let mut pos = s1;
    while pos + 19 <= s2 {
        let fpos = pos;
        let fsize = read_u32_le(man, pos) as usize;
        let chars = read_u16_le(man, pos + 4) as usize;
        let cpos = read_u32_le(man, pos + 6) as usize;
        let name_byte_len = chars.saturating_mul(2);
        let name_start = pos + 19;
        let Some(name_end) = name_start.checked_add(name_byte_len) else {
            break;
        };
        if name_end > s2 {
            break;
        }
        let raw_name = decode_utf16le(&man[name_start..name_end]);
        let rel_path = sanitize_relative_path(raw_name.trim_end_matches('\0'));
        pos = name_end;

        if rel_path.is_empty() {
            continue;
        }

        let mut chunks = Vec::new();
        let mut cur = cpos;
        while cur >= s2 && cur + 20 <= s3 {
            let back = read_u32_le(man, cur) as usize;
            if back != fpos {
                break;
            }
            let u0 = read_u32_le(man, cur + 4) as usize;
            let u1 = read_u32_le(man, cur + 8) as usize;
            let c0 = u64::from(read_u32_le(man, cur + 12));
            let c1 = u64::from(read_u32_le(man, cur + 16));
            if u1 >= u0 && u1 <= fsize && c1 >= c0 {
                chunks.push(C2rBinaryChunk { uncomp_start: u0, uncomp_end: u1, comp_start: c0, comp_end: c1 });
            }
            cur = cur.saturating_add(59);
        }

        files.push(C2rBinaryManifestFile { rel_path, size: fsize, chunks });
    }

    Ok(files)
}

/// Parse a `C2RxUnityDB` (`stream.x64.*.db`) binary header, returning `(payload_offset, payload_len)`
/// for its zlib-compressed SQLite SQL dump.
///
/// Used by modern Microsoft 365 Click-to-Run builds (where legacy `.man.dat` is 0 bytes).
///
/// # Errors
/// Returns an error if the buffer lacks the `C2RxUnityDB` magic signature or bounds are invalid.
pub fn parse_c2r_unity_db_header(data: &[u8]) -> Result<(usize, usize), String> {
    if data.len() < 0x20 || &data[0..11] != b"C2RxUnityDB" {
        return Err("not a valid C2RxUnityDB stream manifest (missing signature)".to_owned());
    }
    let off = read_u32_le(data, 0x14) as usize;
    let len = read_u32_le(data, 0x18) as usize;
    let end = off.checked_add(len).ok_or_else(|| "C2RxUnityDB payload range overflow".to_owned())?;
    if len == 0 || end > data.len() {
        return Err(format!("C2RxUnityDB payload out of bounds (off={off}, len={len}, total={})", data.len()));
    }
    Ok((off, len))
}

/// Join and sanitize a `Directories.Name` and `Paths.Name` pair from a `C2RxUnityDB` table,
/// rejecting delta paths and path-traversal segments.
#[must_use]
pub fn sanitize_c2r_db_path(dir: &str, name: &str) -> String {
    let combined = if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") };
    sanitize_relative_path(&combined)
}

fn extract_xml_attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(pos) = tag.find(&needle) {
            let val_start = pos + needle.len();
            if let Some(val_end) = tag[val_start..].find(quote) {
                return Some(tag[val_start..val_start + val_end].to_owned());
            }
        }
    }
    None
}

fn sanitize_relative_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            continue;
        }
        parts.push(seg);
    }
    parts.join("/")
}

/// Generate the Office / Microsoft 365 Click-to-Run registry configuration enabling genuine
/// Microsoft account / Entra ID cloud sign-in (`vNext` + `OneAuth` Edge `WebView2`), native
/// Direct2D/DXVK rendering, crisp RGB `ClearType` + `HiDPI` font scaling, and per-suite Windows
/// compatibility (`win81` `AirSpace` for Office 2019; `win10` for Microsoft 365 / Office 2021+).
#[must_use]
pub fn render_office_registry_patch(product_id: &str, dpi: u32, is_modern_win10_suite: bool) -> String {
    let clean_dpi = dpi.clamp(96, 288);
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n");

    // Global Win10 for Edge WebView2 + modern WinRT; per-app win81 for all Office 2019–365 apps so
    // DXGI swapchains avoid Wine's Win10 NtGdiDdDDICreateKeyedMutex2 AirSpace crash.
    let _ = is_modern_win10_suite;
    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine]\r\n\"Version\"=\"win10\"\r\n\r\n");
    for app in OFFICE_SUITE_APPS {
        let _ = write!(
            out,
            "[HKEY_CURRENT_USER\\Software\\Wine\\AppDefaults\\{}]\r\n\"Version\"=\"win81\"\r\n\r\n",
            app.exe_name
        );
    }

    // No Direct2D factory version cap so D2D 1.1+ AirSpace initializes cleanly.
    out.push_str("[-HKEY_CURRENT_USER\\Software\\Wine\\Direct2D]\r\n\r\n");

    // Retina HiDPI grayscale antialiasing (>= 144 DPI) or ClearType (96 DPI) with standard 1400 gamma.
    out.push_str("[HKEY_CURRENT_USER\\Control Panel\\Desktop]\r\n");
    let _ = write!(out, "\"LogPixels\"=dword:{clean_dpi:08x}\r\n");
    out.push_str("\"FontSmoothing\"=\"2\"\r\n");
    let smoothing_type = if clean_dpi >= 144 { 1_u32 } else { 2_u32 };
    let _ = write!(out, "\"FontSmoothingType\"=dword:{smoothing_type:08x}\r\n");
    out.push_str("\"FontSmoothingGamma\"=dword:00000578\r\n");
    out.push_str("\"FontSmoothingOrientation\"=dword:00000001\r\n\r\n");

    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\Fonts]\r\n");
    let _ = write!(out, "\"LogPixels\"=dword:{clean_dpi:08x}\r\n\r\n");

    // Software Protection Platform version metadata.
    out.push_str(
        "[HKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\SoftwareProtectionPlatform]\r\n",
    );
    out.push_str("\"Version\"=\"10.0.19041.1\"\r\n\r\n");

    // Genuine Microsoft Account / Entra ID OneAuth WebView2 sign-in (bypasses missing WAM broker).
    for path in [
        "HKEY_CURRENT_USER\\Software\\Microsoft\\Office\\16.0\\Common\\Identity",
        "HKEY_CURRENT_USER\\Software\\Policies\\Microsoft\\Office\\16.0\\Common\\Identity",
        "HKEY_LOCAL_MACHINE\\Software\\Policies\\Microsoft\\Office\\16.0\\Common\\Identity",
    ] {
        let _ = write!(
            out,
            "[{path}]\r\n\
             \"EnableADAL\"=dword:00000001\r\n\
             \"DisableADALatopWAMOverride\"=dword:00000001\r\n\
             \"DisableAADWAM\"=dword:00000001\r\n\
             \"DisableMSAWAM\"=dword:00000001\r\n\
             \"DisableOneAuth\"=dword:00000000\r\n\r\n"
        );
    }

    for app_key in ["word", "excel", "powerpoint", "outlook", "onenote", "access", "publisher"] {
        let _ = write!(
            out,
            "[HKEY_CURRENT_USER\\Software\\Microsoft\\Office\\16.0\\Common\\ExperimentConfigs\\ExternalFeatureOverrides\\{app_key}]\r\n\
             \"Microsoft.Office.Identity.TestGate.DisableBrokerForOneAuth\"=\"true\"\r\n\
             \"Microsoft.Office.Identity.FG.IsWebView2ForOneAuthEnabled\"=\"true\"\r\n\r\n"
        );
    }

    // Modern token-based vNext cloud licensing so genuine Microsoft/Entra accounts activate cleanly
    // and connect directly to OneDrive & SharePoint shares.
    out.push_str("[HKEY_CURRENT_USER\\Software\\Microsoft\\Office\\16.0\\Common\\Licensing\\LicensingNext]\r\n");
    let _ = write!(out, "\"{product_id}\"=dword:00000002\r\n");
    for sku in [
        "O365ProPlusRetail",
        "O365HomePremRetail",
        "O365BusinessRetail",
        "ProPlus2024Retail",
        "ProPlus2021Retail",
        "ProPlus2019Retail",
        "unknown",
    ] {
        if sku != product_id {
            let _ = write!(out, "\"{sku}\"=dword:00000002\r\n");
        }
    }
    out.push_str("\r\n");

    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Office\\ClickToRun\\Configuration]\r\n");
    let _ = write!(out, "\"ProductReleaseIds\"=\"{product_id}\"\r\n");
    out.push_str("\"Platform\"=\"x64\"\r\n");
    out.push_str("\"ClientCulture\"=\"en-US\"\r\n");
    out.push_str("\"SharedComputerLicensing\"=\"0\"\r\n");
    out.push_str("\"UpdatesEnabled\"=\"True\"\r\n");
    let _ = write!(out, "\"CDNBaseUrl\"=\"http://officecdn.microsoft.com/pr/{OFFICE_CDN_CURRENT_CHANNEL_GUID}\"\r\n");
    let _ =
        write!(out, "\"UpdateChannel\"=\"http://officecdn.microsoft.com/pr/{OFFICE_CDN_CURRENT_CHANNEL_GUID}\"\r\n");
    out.push_str("\"InstallationPath\"=\"C:\\\\Program Files\\\\Microsoft Office\"\r\n");
    out.push_str("\"ClientFolder\"=\"C:\\\\Program Files\\\\Common Files\\\\Microsoft Shared\\\\ClickToRun\"\r\n\r\n");

    out.push_str("[HKEY_LOCAL_MACHINE\\Software\\Microsoft\\Office\\ClickToRun\\Updates]\r\n");
    out.push_str("\"UpdatesSkuToSkuBlocked\"=\"1\"\r\n\r\n");

    out.push_str("[HKEY_CURRENT_USER\\Software\\Microsoft\\Office\\16.0\\Common\\General]\r\n");
    out.push_str("\"ShownFirstRunOptin\"=dword:00000001\r\n");
    out.push_str("\"OptInDisable\"=dword:00000001\r\n\r\n");

    out.push_str("[HKEY_CURRENT_USER\\Software\\Microsoft\\Office\\16.0\\Registration]\r\n");
    out.push_str("\"AcceptAllEulas\"=dword:00000001\r\n\r\n");

    out.push_str("[HKEY_CURRENT_USER\\Software\\Wine\\DllOverrides]\r\n");
    out.push_str("\"*msxml6\"=\"native,builtin\"\r\n");
    out.push_str("\"*gdiplus\"=\"native,builtin\"\r\n");
    out.push_str("\"riched20\"=\"native,builtin\"\r\n");
    out.push_str("\"vcruntime140\"=\"native,builtin\"\r\n");
    out.push_str("\"vcruntime140_1\"=\"native,builtin\"\r\n");
    out.push_str("\"msvcp140\"=\"native,builtin\"\r\n");
    out.push_str("\"concrt140\"=\"native,builtin\"\r\n");
    out
}

const APPV_TOKENS: &[(&str, &str)] = &[
    ("[{AppVPackageRoot}]", "C:\\Program Files\\Microsoft Office\\root"),
    ("[{Common AppData}]", "C:\\ProgramData"),
    ("[{Fonts}]", "C:\\Windows\\Fonts"),
    ("[{ProgramFilesCommonX64}]", "C:\\Program Files\\Common Files"),
    ("[{ProgramFilesCommonX86}]", "C:\\Program Files (x86)\\Common Files"),
    ("[{ProgramFilesX64}]", "C:\\Program Files"),
    ("[{ProgramFilesX86}]", "C:\\Program Files (x86)"),
    ("[{System}]", "C:\\Windows\\System32"),
    ("[{SystemX86}]", "C:\\Windows\\SysWOW64"),
    ("[{Windows}]", "C:\\Windows"),
];

fn expand_appv_tokens(input: &str) -> String {
    if !input.contains("[{") {
        return input.to_owned();
    }
    let mut s = input.to_owned();
    for (needle, repl) in APPV_TOKENS {
        if s.contains(needle) {
            s = s.replace(needle, repl);
        }
    }
    s
}

/// Output from converting an App-V Office `*.vreg.dat` binary hive directly into Wine native
/// `system.reg` and `user.reg` text blocks (appending directly in milliseconds instead of slow
/// `wine regedit` calls).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WineVregAppend {
    /// Text block ready to append to `pfx/system.reg`.
    pub system_reg: String,
    /// Text block ready to append to `pfx/user.reg`.
    pub user_reg: String,
    /// Number of registry keys converted.
    pub keys_written: usize,
}

/// Parse an Office App-V `*.vreg.dat` binary `regf` hive directly into Wine `system.reg` and
/// `user.reg` append blocks with full `[{AppVPackageRoot}]` token expansion.
///
/// # Errors
/// Returns a descriptive error if the buffer does not start with a valid `regf` header.
pub fn parse_vreg_hive_to_wine_parts(data: &[u8]) -> Result<WineVregAppend, String> {
    const HBIN_BASE: usize = 0x1000;
    if data.len() < HBIN_BASE + 32 || &data[0..4] != b"regf" {
        return Err("not a valid Windows registry hive (missing regf signature)".to_owned());
    }
    let root_off = read_u32_le(data, 0x24) as usize;
    let mut out = WineVregAppend::default();
    let mut parts = Vec::new();
    emit_vreg_nk_recursive(data, HBIN_BASE, root_off, &mut parts, &mut out);
    Ok(out)
}

fn emit_vreg_nk_recursive(
    data: &[u8],
    hbin_base: usize,
    rel_off: usize,
    parts: &mut Vec<String>,
    out: &mut WineVregAppend,
) {
    if parts.len() > 48 {
        return;
    }
    let Some(cell) = cell_slice(data, hbin_base, rel_off) else {
        return;
    };
    if cell.len() < 76 || &cell[0..2] != b"nk" {
        return;
    }
    let flags = read_u16_le(cell, 2);
    let subkey_count = read_u32_le(cell, 20) as usize;
    let subkey_list_off = read_u32_le(cell, 28) as usize;
    let val_count = read_u32_le(cell, 36) as usize;
    let val_list_off = read_u32_le(cell, 40) as usize;
    let name_len = read_u16_le(cell, 72) as usize;

    let key_name = cell.get(76..76 + name_len).map_or_else(String::new, |bytes| {
        if flags & 0x0020 != 0 { bytes.iter().map(|&b| char::from(b)).collect() } else { decode_utf16le(bytes) }
    });
    parts.push(key_name);

    let is_empty_leaf = val_count == 0 && subkey_count == 0;
    let has_values = val_count > 0 && val_list_off != 0xffff_ffff;
    if (has_values || is_empty_leaf) && parts.len() >= 4 && parts[1].eq_ignore_ascii_case("REGISTRY") {
        let (is_user, rest): (Option<bool>, &[String]) = if parts[2].eq_ignore_ascii_case("MACHINE") {
            (Some(false), &parts[3..])
        } else if parts[2].eq_ignore_ascii_case("USER") {
            let trimmed = if parts.get(3).is_some_and(|p| p.starts_with("[{")) { &parts[4..] } else { &parts[3..] };
            (Some(true), trimmed)
        } else {
            (None, &[])
        };

        if let Some(to_user) = is_user
            && !rest.is_empty()
        {
            let subpath = rest.iter().map(|p| escape_reg_str(&expand_appv_tokens(p))).collect::<Vec<_>>().join("\\\\");
            let mut entries = String::new();
            if has_values && let Some(vlist) = cell_slice(data, hbin_base, val_list_off) {
                let count = val_count.min(vlist.len() / 4);
                for i in 0..count {
                    let vk_off = read_u32_le(vlist, i * 4) as usize;
                    emit_vk_wine_native(data, hbin_base, vk_off, &mut entries);
                }
            }
            if !entries.is_empty() || is_empty_leaf {
                let dst = if to_user { &mut out.user_reg } else { &mut out.system_reg };
                let _ = write!(dst, "\n[{subpath}] 1700000000\n#time=1da000000000000\n{entries}");
                out.keys_written += 1;
            }
        }
    }

    if subkey_count > 0 && subkey_list_off != 0xffff_ffff {
        visit_vreg_subkey_list(data, hbin_base, subkey_list_off, parts, out);
    }
    parts.pop();
}

fn visit_vreg_subkey_list(
    data: &[u8],
    hbin_base: usize,
    list_off: usize,
    parts: &mut Vec<String>,
    out: &mut WineVregAppend,
) {
    let Some(cell) = cell_slice(data, hbin_base, list_off) else {
        return;
    };
    if cell.len() < 4 {
        return;
    }
    let sig = &cell[0..2];
    let count = read_u16_le(cell, 2) as usize;
    match sig {
        b"lf" | b"lh" => {
            let n = count.min((cell.len() - 4) / 8);
            for i in 0..n {
                let nk_off = read_u32_le(cell, 4 + i * 8) as usize;
                emit_vreg_nk_recursive(data, hbin_base, nk_off, parts, out);
            }
        }
        b"li" => {
            let n = count.min((cell.len() - 4) / 4);
            for i in 0..n {
                let nk_off = read_u32_le(cell, 4 + i * 4) as usize;
                emit_vreg_nk_recursive(data, hbin_base, nk_off, parts, out);
            }
        }
        b"ri" => {
            let n = count.min((cell.len() - 4) / 4);
            for i in 0..n {
                let child_list = read_u32_le(cell, 4 + i * 4) as usize;
                visit_vreg_subkey_list(data, hbin_base, child_list, parts, out);
            }
        }
        _ => {}
    }
}

fn emit_vk_wine_native(data: &[u8], hbin_base: usize, vk_off: usize, out: &mut String) {
    let Some(cell) = cell_slice(data, hbin_base, vk_off) else {
        return;
    };
    if cell.len() < 20 || &cell[0..2] != b"vk" {
        return;
    }
    let name_len = read_u16_le(cell, 2) as usize;
    let raw_data_len = read_u32_le(cell, 4);
    let data_off = read_u32_le(cell, 8);
    let val_type = read_u32_le(cell, 12);
    let flags = read_u16_le(cell, 16);

    let val_name = if name_len == 0 {
        String::new()
    } else {
        cell.get(20..20 + name_len).map_or_else(String::new, |bytes| {
            if flags & 0x0001 != 0 { bytes.iter().map(|&b| char::from(b)).collect() } else { decode_utf16le(bytes) }
        })
    };

    let inline = raw_data_len & 0x8000_0000 != 0;
    let payload_len = (raw_data_len & 0x7fff_ffff) as usize;
    let inline_bytes = data_off.to_le_bytes();
    let payload: &[u8] = if inline {
        &inline_bytes[..payload_len.min(4)]
    } else if payload_len == 0 {
        &[]
    } else {
        let Some(c) = cell_slice(data, hbin_base, data_off as usize) else {
            return;
        };
        if c.len() >= 2 && &c[0..2] == b"db" {
            return; // skip big-data indirect cells
        }
        if c.len() < payload_len {
            return;
        }
        &c[..payload_len]
    };

    let lhs = if val_name.is_empty() {
        "@".to_owned()
    } else {
        format!("\"{}\"", escape_reg_str(&expand_appv_tokens(&val_name)))
    };

    match val_type {
        1 => {
            let s = expand_appv_tokens(decode_utf16le(payload).trim_end_matches('\0'));
            let _ = writeln!(out, "{lhs}=\"{}\"", escape_reg_str(&s));
        }
        2 => {
            let s = expand_appv_tokens(decode_utf16le(payload).trim_end_matches('\0'));
            let _ = writeln!(out, "{lhs}=str(2):\"{}\"", escape_reg_str(&s));
        }
        4 => {
            let v = payload.get(0..4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
            let _ = writeln!(out, "{lhs}=dword:{v:08x}");
        }
        3 => {
            let _ = write!(out, "{lhs}=hex:");
            for (i, b) in payload.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{b:02x}");
            }
            out.push('\n');
        }
        7 => {
            let items = decode_appv_multi_sz(payload);
            let _ = write!(out, "{lhs}=str(7):\"");
            for item in items {
                let _ = write!(out, "{}\\0", escape_reg_str(&item));
            }
            out.push_str("\"\n");
        }
        11 => {
            let _ = write!(out, "{lhs}=hex(b):");
            for (i, b) in payload.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{b:02x}");
            }
            out.push('\n');
        }
        _ => {}
    }
}

fn decode_appv_multi_sz(payload: &[u8]) -> Vec<String> {
    let raw = decode_utf16le(payload);
    let normalized = raw.replace("#~#\0", "\0").replace("#~#", "\0");
    let trimmed = normalized.trim_end_matches('\0');
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed.split('\0').map(expand_appv_tokens).collect()
}

/// Parse a generic Windows Registry Binary Hive (`regf`) into a Wine `regedit`-compatible `.reg`
/// document rooted at `root_key` (e.g. `"HKEY_LOCAL_MACHINE\\SOFTWARE"`).
///
/// # Errors
/// Returns a descriptive error if the buffer does not start with a valid `regf` header.
pub fn parse_regf_hive_to_wine_reg(data: &[u8], root_key: &str) -> Result<String, String> {
    const HBIN_BASE: usize = 0x1000;
    if data.len() < HBIN_BASE + 32 || &data[0..4] != b"regf" {
        return Err("not a valid Windows registry hive (missing regf signature)".to_owned());
    }
    let root_off = read_u32_le(data, 0x24) as usize;
    let mut out = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    let mut depth = 0usize;
    emit_nk_recursive(data, HBIN_BASE, root_off, root_key, true, &mut depth, &mut out);
    Ok(out)
}

fn read_u16_le(data: &[u8], off: usize) -> u16 {
    data.get(off..off + 2).and_then(|b| b.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn read_u32_le(data: &[u8], off: usize) -> u32 {
    data.get(off..off + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn read_i32_le(data: &[u8], off: usize) -> i32 {
    data.get(off..off + 4).and_then(|b| b.try_into().ok()).map_or(0, i32::from_le_bytes)
}

fn cell_slice(data: &[u8], hbin_base: usize, rel_off: usize) -> Option<&[u8]> {
    if rel_off == 0xffff_ffff {
        return None;
    }
    let abs = hbin_base.checked_add(rel_off)?;
    let raw_size = read_i32_le(data, abs);
    if raw_size >= 0 {
        return None;
    }
    let total = usize::try_from(raw_size.unsigned_abs()).ok()?;
    if total < 8 {
        return None;
    }
    let end = abs.checked_add(total)?;
    data.get(abs + 4..end)
}

fn emit_nk_recursive(
    data: &[u8],
    hbin_base: usize,
    rel_off: usize,
    parent_path: &str,
    is_root: bool,
    depth: &mut usize,
    out: &mut String,
) {
    if *depth > 48 {
        return;
    }
    let Some(cell) = cell_slice(data, hbin_base, rel_off) else {
        return;
    };
    if cell.len() < 76 || &cell[0..2] != b"nk" {
        return;
    }
    let flags = read_u16_le(cell, 2);
    let subkey_count = read_u32_le(cell, 20) as usize;
    let subkey_list_off = read_u32_le(cell, 28) as usize;
    let val_count = read_u32_le(cell, 36) as usize;
    let val_list_off = read_u32_le(cell, 40) as usize;
    let name_len = read_u16_le(cell, 72) as usize;

    let key_name = cell.get(76..76 + name_len).map_or_else(String::new, |bytes| {
        if flags & 0x0020 != 0 { bytes.iter().map(|&b| char::from(b)).collect() } else { decode_utf16le(bytes) }
    });

    let full_path = if is_root {
        parent_path.to_owned()
    } else if parent_path.is_empty() {
        key_name
    } else {
        format!("{parent_path}\\{key_name}")
    };

    if val_count > 0
        && val_list_off != 0xffff_ffff
        && let Some(vlist) = cell_slice(data, hbin_base, val_list_off)
    {
        let mut entries = String::new();
        let count = val_count.min(vlist.len() / 4);
        for i in 0..count {
            let vk_off = read_u32_le(vlist, i * 4) as usize;
            emit_vk(data, hbin_base, vk_off, &mut entries);
        }
        if !entries.is_empty() {
            let _ = write!(out, "[{full_path}]\r\n{entries}\r\n");
        }
    }

    if subkey_count > 0 && subkey_list_off != 0xffff_ffff {
        *depth += 1;
        visit_subkey_list(data, hbin_base, subkey_list_off, &full_path, depth, out);
        *depth -= 1;
    }
}

fn visit_subkey_list(
    data: &[u8],
    hbin_base: usize,
    list_off: usize,
    parent_path: &str,
    depth: &mut usize,
    out: &mut String,
) {
    let Some(cell) = cell_slice(data, hbin_base, list_off) else {
        return;
    };
    if cell.len() < 4 {
        return;
    }
    let sig = &cell[0..2];
    let count = read_u16_le(cell, 2) as usize;
    match sig {
        b"lf" | b"lh" => {
            let n = count.min((cell.len() - 4) / 8);
            for i in 0..n {
                let nk_off = read_u32_le(cell, 4 + i * 8) as usize;
                emit_nk_recursive(data, hbin_base, nk_off, parent_path, false, depth, out);
            }
        }
        b"li" => {
            let n = count.min((cell.len() - 4) / 4);
            for i in 0..n {
                let nk_off = read_u32_le(cell, 4 + i * 4) as usize;
                emit_nk_recursive(data, hbin_base, nk_off, parent_path, false, depth, out);
            }
        }
        b"ri" => {
            let n = count.min((cell.len() - 4) / 4);
            for i in 0..n {
                let child_list = read_u32_le(cell, 4 + i * 4) as usize;
                visit_subkey_list(data, hbin_base, child_list, parent_path, depth, out);
            }
        }
        _ => {}
    }
}

fn emit_vk(data: &[u8], hbin_base: usize, vk_off: usize, out: &mut String) {
    let Some(cell) = cell_slice(data, hbin_base, vk_off) else {
        return;
    };
    if cell.len() < 20 || &cell[0..2] != b"vk" {
        return;
    }
    let name_len = read_u16_le(cell, 2) as usize;
    let raw_data_len = read_u32_le(cell, 4);
    let data_off = read_u32_le(cell, 8);
    let val_type = read_u32_le(cell, 12);
    let flags = read_u16_le(cell, 16);

    let val_name = if name_len == 0 {
        String::new()
    } else {
        cell.get(20..20 + name_len).map_or_else(String::new, |bytes| {
            if flags & 0x0001 != 0 { bytes.iter().map(|&b| char::from(b)).collect() } else { decode_utf16le(bytes) }
        })
    };

    let inline = raw_data_len & 0x8000_0000 != 0;
    let payload_len = (raw_data_len & 0x7fff_ffff) as usize;
    let inline_bytes = data_off.to_le_bytes();
    let payload: &[u8] = if inline {
        &inline_bytes[..payload_len.min(4)]
    } else if payload_len == 0 {
        &[]
    } else {
        let Some(c) = cell_slice(data, hbin_base, data_off as usize) else {
            return;
        };
        if c.len() < payload_len {
            return;
        }
        &c[..payload_len]
    };

    let lhs = if val_name.is_empty() { "@".to_owned() } else { format!("\"{}\"", escape_reg_str(&val_name)) };

    match val_type {
        1 => {
            let s = decode_utf16le(payload).trim_end_matches('\0').to_owned();
            let _ = write!(out, "{lhs}=\"{}\"\r\n", escape_reg_str(&s));
        }
        4 => {
            let v = payload.get(0..4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
            let _ = write!(out, "{lhs}=dword:{v:08x}\r\n");
        }
        2 | 3 | 7 | 11 => {
            if val_type == 3 {
                let _ = write!(out, "{lhs}=hex:");
            } else {
                let _ = write!(out, "{lhs}=hex({val_type:x}):");
            }
            for (i, b) in payload.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{b:02x}");
            }
            out.push_str("\r\n");
        }
        _ => {}
    }
}

fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
    String::from_utf16_lossy(&units)
}

fn escape_reg_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_office_retail_img_and_infers_product_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let img = tmp.path().join("ProPlus2019Retail.img");
        std::fs::write(&img, b"fake").expect("write");
        let detected = detect_office_c2r_source(&img);
        assert_eq!(
            detected,
            Some(OfficeC2rSource::DiskImage { image_path: img, product_id: "ProPlus2019Retail".to_owned() })
        );
    }

    #[test]
    fn detects_office_directory_from_setup_exe() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data = tmp.path().join("Office").join("Data");
        let ver = data.join("16.0.14026.20302");
        std::fs::create_dir_all(&ver).expect("mkdir");
        std::fs::write(data.join("v64.cab"), b"MSCF").expect("write");
        let setup = tmp.path().join("Setup.exe");
        std::fs::write(&setup, b"MZ").expect("write");

        let detected = detect_office_c2r_source(&setup);
        assert!(matches!(detected, Some(OfficeC2rSource::Directory { version_dir: Some(_), .. })));
    }

    #[test]
    fn detects_online_bootstrapper_and_parses_scenario() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = tmp.path().join("OfficeSetup.exe");
        let mut payload = b"MZ\x90\x00".to_vec();
        payload.resize(64, 0);
        payload.extend_from_slice(&encode_utf16le("OfficeSetupBootstrapper"));
        payload.extend_from_slice(&encode_utf16le(
            "M_scenario_roaming_culture_en-us_lcid_1033_platform_x86_productreleaseid_none_\0",
        ));
        std::fs::write(&exe, &payload).expect("write");

        let detected = detect_office_c2r_source(&exe);
        assert_eq!(
            detected,
            Some(OfficeC2rSource::OnlineBootstrapper {
                exe_path: exe,
                product_id: "O365ProPlusRetail".to_owned(),
                culture: "en-us".to_owned(),
                lcid: 1033,
                channel_guid: OFFICE_CDN_CURRENT_CHANNEL_GUID.to_owned(),
            })
        );
    }

    #[test]
    fn parses_version_descriptor_default_build() {
        let xml = r#"<Version>
            <Available Build="16.0.12527.22286" I640Version="16.0.20625.20232" />
            <AvailableBuilds>
                <AvailableBuild RestrictionType="Default" Version="16.0.20625.20232" />
                <AvailableBuild RestrictionType="OS" Value="7" Version="16.0.12527.22286" />
            </AvailableBuilds>
        </Version>"#;
        assert_eq!(parse_version_descriptor_build(xml).as_deref(), Some("16.0.20625.20232"));
    }

    #[test]
    fn parses_binary_c2r_manifest_and_blocks_traversal() {
        // Build a synthetic binary .man.dat with 1 file ("root\\Office16\\WINWORD.EXE") + 1 chunk.
        let name = encode_utf16le("..\\..\\root\\Office16\\WINWORD.EXE\0");
        let chars = u16::try_from(name.len() / 2).expect("u16");
        let s1 = 24u32;
        let rec_len = 19 + name.len();
        let s2 = s1 + u32::try_from(rec_len).expect("u32");
        let s3 = s2 + 59;

        let mut man = Vec::new();
        for w in [1u32, s1, s2, s3, s3, 1024] {
            man.extend_from_slice(&w.to_le_bytes());
        }
        man.extend_from_slice(&512u32.to_le_bytes()); // file size
        man.extend_from_slice(&chars.to_le_bytes());
        man.extend_from_slice(&s2.to_le_bytes()); // chunk table offset
        man.extend_from_slice(&[0u8; 9]);
        man.extend_from_slice(&name);
        // 59-byte chunk entry
        man.extend_from_slice(&s1.to_le_bytes()); // back pointer
        man.extend_from_slice(&0u32.to_le_bytes()); // u0
        man.extend_from_slice(&512u32.to_le_bytes()); // u1
        man.extend_from_slice(&64u32.to_le_bytes()); // c0
        man.extend_from_slice(&300u32.to_le_bytes()); // c1
        man.extend_from_slice(&[0u8; 39]);

        let files = parse_c2r_binary_manifest(&man).expect("parse");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].rel_path, "root/Office16/WINWORD.EXE");
        assert_eq!(files[0].size, 512);
        assert_eq!(
            files[0].chunks,
            vec![C2rBinaryChunk { uncomp_start: 0, uncomp_end: 512, comp_start: 64, comp_end: 300 }]
        );
    }

    #[test]
    fn renders_office_registry_patch_for_2019_and_m365() {
        let reg19 = render_office_registry_patch("ProPlus2019Retail", 144, false);
        assert!(reg19.contains("\"Version\"=\"win10\""));
        assert!(reg19.contains("AppDefaults\\WINWORD.EXE]\r\n\"Version\"=\"win81\""));
        assert!(reg19.contains("\"Microsoft.Office.Identity.FG.IsWebView2ForOneAuthEnabled\"=\"true\""));
        assert!(reg19.contains("\"LogPixels\"=dword:00000090"));

        let reg365 = render_office_registry_patch("O365ProPlusRetail", 144, true);
        assert!(reg365.contains("\"Version\"=\"win10\""));
        assert!(reg365.contains("AppDefaults\\WINWORD.EXE]\r\n\"Version\"=\"win81\""));
        assert!(reg365.contains("\"vcruntime140\"=\"native,builtin\""));
        assert!(reg365.contains("\"O365ProPlusRetail\"=dword:00000002"));
    }

    #[test]
    fn parses_c2r_unity_db_header_and_sanitizes_db_paths() {
        let mut hdr = vec![0u8; 0x80];
        hdr[0..11].copy_from_slice(b"C2RxUnityDB");
        hdr[0x14..0x18].copy_from_slice(&0x5fu32.to_le_bytes());
        hdr[0x18..0x1c].copy_from_slice(&0x20u32.to_le_bytes());
        assert_eq!(parse_c2r_unity_db_header(&hdr), Ok((0x5f, 0x20)));
        assert_eq!(sanitize_c2r_db_path("root\\Office16", "WINWORD.EXE"), "root/Office16/WINWORD.EXE");
        assert_eq!(sanitize_c2r_db_path("..\\evil", "a.dll"), "evil/a.dll");
    }

    #[test]
    fn parses_minimal_synthetic_regf_hive() {
        let mut hive = vec![0u8; 0x2000];
        hive[0..4].copy_from_slice(b"regf");
        hive[0x24..0x28].copy_from_slice(&0x20u32.to_le_bytes());
        hive[0x1000..0x1004].copy_from_slice(b"hbin");
        hive[0x1008..0x100c].copy_from_slice(&0x1000u32.to_le_bytes());

        let nk = 0x1020;
        hive[nk..nk + 4].copy_from_slice(&(-96i32).to_le_bytes());
        hive[nk + 4..nk + 6].copy_from_slice(b"nk");
        hive[nk + 6..nk + 8].copy_from_slice(&0x0020u16.to_le_bytes());
        hive[nk + 4 + 36..nk + 4 + 40].copy_from_slice(&1u32.to_le_bytes());
        hive[nk + 4 + 40..nk + 4 + 44].copy_from_slice(&0x100u32.to_le_bytes());
        hive[nk + 4 + 72..nk + 4 + 74].copy_from_slice(&4u16.to_le_bytes());
        hive[nk + 4 + 76..nk + 4 + 80].copy_from_slice(b"Root");

        let vl = 0x1100;
        hive[vl..vl + 4].copy_from_slice(&(-16i32).to_le_bytes());
        hive[vl + 4..vl + 8].copy_from_slice(&0x120u32.to_le_bytes());

        let vk = 0x1120;
        hive[vk..vk + 4].copy_from_slice(&(-40i32).to_le_bytes());
        hive[vk + 4..vk + 6].copy_from_slice(b"vk");
        hive[vk + 4 + 2..vk + 4 + 4].copy_from_slice(&7u16.to_le_bytes());
        hive[vk + 4 + 4..vk + 4 + 8].copy_from_slice(&(0x8000_0004u32).to_le_bytes());
        hive[vk + 4 + 8..vk + 4 + 12].copy_from_slice(&1u32.to_le_bytes());
        hive[vk + 4 + 12..vk + 4 + 16].copy_from_slice(&4u32.to_le_bytes());
        hive[vk + 4 + 16..vk + 4 + 18].copy_from_slice(&1u16.to_le_bytes());
        hive[vk + 4 + 20..vk + 4 + 27].copy_from_slice(b"Enabled");

        let reg = parse_regf_hive_to_wine_reg(&hive, "HKEY_LOCAL_MACHINE\\SOFTWARE\\Test").expect("parse");
        assert!(reg.contains("[HKEY_LOCAL_MACHINE\\SOFTWARE\\Test]"));
        assert!(reg.contains("\"Enabled\"=dword:00000001"));
    }

    #[test]
    fn compares_office_versions_and_parses_updates_enabled_registry() {
        assert!(is_newer_office_version("16.0.18526.20168", "16.0.18623.20156"));
        assert!(!is_newer_office_version("16.0.18623.20156", "16.0.18623.20156"));
        assert!(!is_newer_office_version("16.0.18623.20156", "16.0.18526.20168"));
        assert!(is_newer_office_version("", "16.0.18623.20156"));
        assert!(!is_newer_office_version("16.0.18623.20156", "invalid"));

        let sys_reg = "[Software\\\\Microsoft\\\\Office\\\\ClickToRun\\\\Configuration] 1734000000\n\
                       \"UpdatesEnabled\"=\"False\"\n";
        assert_eq!(parse_updates_enabled_from_system_reg(sys_reg), Some(false));

        let ver_reg = render_office_update_version_reg("16.0.18623.20156", OFFICE_CDN_CURRENT_CHANNEL_GUID, true);
        assert!(ver_reg.contains("\"VersionToReport\"=\"16.0.18623.20156\""));
        assert!(ver_reg.contains("\"UpdatesEnabled\"=\"True\""));
        assert!(ver_reg.contains(OFFICE_CDN_CURRENT_CHANNEL_GUID));
    }

    #[test]
    fn decodes_appv_multi_sz_and_emits_wine_native_type_7_and_11() {
        let single: Vec<u8> =
            "zn=BV3!!!!4!!!!MKKSkAceFiles>.-%OJK5#~#\0\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_appv_multi_sz(&single), vec!["zn=BV3!!!!4!!!!MKKSkAceFiles>.-%OJK5"]);

        let multi_hash: Vec<u8> = "Microsoft\\Office\\16.0\\Outlook#~#LastUILanguage#~#\0\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_appv_multi_sz(&multi_hash), vec!["Microsoft\\Office\\16.0\\Outlook", "LastUILanguage"]);

        let multi_nul: Vec<u8> = "[{AppVPackageRoot}]\\Office16#~#\0HKEY_LOCAL_MACHINE\\SOFTWARE\\Policies#~#\0\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(
            decode_appv_multi_sz(&multi_nul),
            vec!["C:\\Program Files\\Microsoft Office\\root\\Office16", "HKEY_LOCAL_MACHINE\\SOFTWARE\\Policies"]
        );

        // Build a synthetic App-V vreg hive under ROOT\REGISTRY\MACHINE\Software\Test with a REG_MULTI_SZ (type 7)
        // and REG_QWORD (type 11) value and confirm parse_vreg_hive_to_wine_parts emits both cleanly.
        let mut hive = vec![0u8; 0x3000];
        hive[0..4].copy_from_slice(b"regf");
        hive[0x24..0x28].copy_from_slice(&0x20u32.to_le_bytes());
        hive[0x1000..0x1004].copy_from_slice(b"hbin");
        hive[0x1008..0x100c].copy_from_slice(&0x2000u32.to_le_bytes());

        let write_nk = |buf: &mut [u8], rel: usize, name: &str, sub_list: Option<u32>, val_list: Option<(u32, u32)>| {
            let abs = 0x1000 + rel;
            let nb = name.as_bytes();
            let cell_sz = i32::try_from((4 + 76 + nb.len() + 7) & !7).expect("cell_sz");
            buf[abs..abs + 4].copy_from_slice(&(-cell_sz).to_le_bytes());
            buf[abs + 4..abs + 6].copy_from_slice(b"nk");
            buf[abs + 6..abs + 8].copy_from_slice(&0x0020u16.to_le_bytes());
            if let Some(sl) = sub_list {
                buf[abs + 4 + 20..abs + 4 + 24].copy_from_slice(&1u32.to_le_bytes());
                buf[abs + 4 + 28..abs + 4 + 32].copy_from_slice(&sl.to_le_bytes());
            } else {
                buf[abs + 4 + 28..abs + 4 + 32].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
            }
            if let Some((vc, vl)) = val_list {
                buf[abs + 4 + 36..abs + 4 + 40].copy_from_slice(&vc.to_le_bytes());
                buf[abs + 4 + 40..abs + 4 + 44].copy_from_slice(&vl.to_le_bytes());
            } else {
                buf[abs + 4 + 40..abs + 4 + 44].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
            }
            let nb_len = u16::try_from(nb.len()).expect("nb_len");
            buf[abs + 4 + 72..abs + 4 + 74].copy_from_slice(&nb_len.to_le_bytes());
            buf[abs + 4 + 76..abs + 4 + 76 + nb.len()].copy_from_slice(nb);
        };
        let write_lf = |buf: &mut [u8], rel: usize, child_nk: u32| {
            let abs = 0x1000 + rel;
            buf[abs..abs + 4].copy_from_slice(&(-16i32).to_le_bytes());
            buf[abs + 4..abs + 6].copy_from_slice(b"lf");
            buf[abs + 6..abs + 8].copy_from_slice(&1u16.to_le_bytes());
            buf[abs + 8..abs + 12].copy_from_slice(&child_nk.to_le_bytes());
        };

        write_nk(&mut hive, 0x20, "ROOT", Some(0x90), None);
        write_lf(&mut hive, 0x90, 0x100);
        write_nk(&mut hive, 0x100, "REGISTRY", Some(0x180), None);
        write_lf(&mut hive, 0x180, 0x200);
        write_nk(&mut hive, 0x200, "MACHINE", Some(0x280), None);
        write_lf(&mut hive, 0x280, 0x300);
        write_nk(&mut hive, 0x300, "Software", Some(0x380), Some((2, 0x400)));
        write_lf(&mut hive, 0x380, 0x700);
        write_nk(&mut hive, 0x700, "NoRepairNeeded", None, None);

        // Value list at 0x400: [0x420, 0x460]
        hive[0x1400..0x1404].copy_from_slice(&(-16i32).to_le_bytes());
        hive[0x1404..0x1408].copy_from_slice(&0x420u32.to_le_bytes());
        hive[0x1408..0x140c].copy_from_slice(&0x460u32.to_le_bytes());

        // Multi-SZ payload at 0x500
        let multi_cell_sz = -i32::try_from((4 + multi_hash.len() + 7) & !7).expect("multi_cell_sz");
        hive[0x1500..0x1504].copy_from_slice(&multi_cell_sz.to_le_bytes());
        hive[0x1504..0x1504 + multi_hash.len()].copy_from_slice(&multi_hash);

        // VK 1 at 0x420: "Ace" (REG_MULTI_SZ)
        hive[0x1420..0x1424].copy_from_slice(&(-32i32).to_le_bytes());
        hive[0x1424..0x1426].copy_from_slice(b"vk");
        hive[0x1426..0x1428].copy_from_slice(&3u16.to_le_bytes());
        let multi_len = u32::try_from(multi_hash.len()).expect("multi_len");
        hive[0x1428..0x142c].copy_from_slice(&multi_len.to_le_bytes());
        hive[0x142c..0x1430].copy_from_slice(&0x500u32.to_le_bytes());
        hive[0x1430..0x1434].copy_from_slice(&7u32.to_le_bytes());
        hive[0x1434..0x1436].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1438..0x143b].copy_from_slice(b"Ace");

        // QWORD payload at 0x600
        hive[0x1600..0x1604].copy_from_slice(&(-16i32).to_le_bytes());
        hive[0x1604..0x160c].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());

        // VK 2 at 0x460: "Stamp" (REG_QWORD)
        hive[0x1460..0x1464].copy_from_slice(&(-32i32).to_le_bytes());
        hive[0x1464..0x1466].copy_from_slice(b"vk");
        hive[0x1466..0x1468].copy_from_slice(&5u16.to_le_bytes());
        hive[0x1468..0x146c].copy_from_slice(&8u32.to_le_bytes());
        hive[0x146c..0x1470].copy_from_slice(&0x600u32.to_le_bytes());
        hive[0x1470..0x1474].copy_from_slice(&11u32.to_le_bytes());
        hive[0x1474..0x1476].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1478..0x147d].copy_from_slice(b"Stamp");

        let parsed = parse_vreg_hive_to_wine_parts(&hive).expect("parse vreg");
        assert!(
            parsed.system_reg.contains("\"Ace\"=str(7):\"Microsoft\\\\Office\\\\16.0\\\\Outlook\\0LastUILanguage\\0\"")
        );
        assert!(parsed.system_reg.contains("\"Stamp\"=hex(b):08,07,06,05,04,03,02,01"));
        assert!(parsed.system_reg.contains("[Software\\\\NoRepairNeeded] 1700000000"));
    }

    #[test]
    fn escapes_registry_strings_and_parses_subkey_lists_and_value_types() {
        assert_eq!(escape_reg_str("a\\b\"c\r\nd\0"), "a\\\\b\\\"c\\r\\nd");
        assert_eq!(decode_utf16le(&encode_utf16le("Office 365")), "Office 365");

        // Build a REGF hive with a root NK -> `li` subkey list -> child NK with REG_SZ, inline DWORD,
        // REG_BINARY, and REG_EXPAND_SZ values to exercise visit_subkey_list & emit_vk branches.
        let mut hive = vec![0u8; 0x3000];
        hive[0..4].copy_from_slice(b"regf");
        hive[0x24..0x28].copy_from_slice(&0x20u32.to_le_bytes());
        hive[0x1000..0x1004].copy_from_slice(b"hbin");
        hive[0x1008..0x100c].copy_from_slice(&0x2000u32.to_le_bytes());

        // Root NK @ 0x20 pointing to `ri` list @ 0x100 -> `li` list @ 0x140 -> child NK @ 0x200
        let root = 0x1020;
        hive[root..root + 4].copy_from_slice(&(-96i32).to_le_bytes());
        hive[root + 4..root + 6].copy_from_slice(b"nk");
        hive[root + 6..root + 8].copy_from_slice(&0x0020u16.to_le_bytes());
        hive[root + 4 + 20..root + 4 + 24].copy_from_slice(&1u32.to_le_bytes()); // subkey_count
        hive[root + 4 + 28..root + 4 + 32].copy_from_slice(&0x100u32.to_le_bytes()); // ri list
        hive[root + 4 + 72..root + 4 + 74].copy_from_slice(&4u16.to_le_bytes());
        hive[root + 4 + 76..root + 4 + 80].copy_from_slice(b"Root");

        // `ri` @ 0x100 -> `li` @ 0x140
        hive[0x1100..0x1104].copy_from_slice(&(-16i32).to_le_bytes());
        hive[0x1104..0x1106].copy_from_slice(b"ri");
        hive[0x1106..0x1108].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1108..0x110c].copy_from_slice(&0x140u32.to_le_bytes());

        // `li` @ 0x140 -> child NK @ 0x200
        hive[0x1140..0x1144].copy_from_slice(&(-16i32).to_le_bytes());
        hive[0x1144..0x1146].copy_from_slice(b"li");
        hive[0x1146..0x1148].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1148..0x114c].copy_from_slice(&0x200u32.to_le_bytes());

        // Child NK @ 0x200 named "Child" with 3 values in value list @ 0x300
        let child = 0x1200;
        hive[child..child + 4].copy_from_slice(&(-96i32).to_le_bytes());
        hive[child + 4..child + 6].copy_from_slice(b"nk");
        hive[child + 6..child + 8].copy_from_slice(&0x0020u16.to_le_bytes());
        hive[child + 4 + 36..child + 4 + 40].copy_from_slice(&3u32.to_le_bytes()); // val_count
        hive[child + 4 + 40..child + 4 + 44].copy_from_slice(&0x300u32.to_le_bytes());
        hive[child + 4 + 72..child + 4 + 74].copy_from_slice(&5u16.to_le_bytes());
        hive[child + 4 + 76..child + 4 + 81].copy_from_slice(b"Child");

        // Value list @ 0x300: VK @ 0x340 (DWORD inline), VK @ 0x380 (REG_BINARY), VK @ 0x3c0 (REG_SZ default `@`)
        hive[0x1300..0x1304].copy_from_slice(&(-24i32).to_le_bytes());
        hive[0x1304..0x1308].copy_from_slice(&0x340u32.to_le_bytes());
        hive[0x1308..0x130c].copy_from_slice(&0x380u32.to_le_bytes());
        hive[0x130c..0x1310].copy_from_slice(&0x3c0u32.to_le_bytes());

        // VK 0 @ 0x340: "Ver" = inline DWORD 0x00000010
        hive[0x1340..0x1344].copy_from_slice(&(-32i32).to_le_bytes());
        hive[0x1344..0x1346].copy_from_slice(b"vk");
        hive[0x1346..0x1348].copy_from_slice(&3u16.to_le_bytes());
        hive[0x1348..0x134c].copy_from_slice(&0x8000_0004u32.to_le_bytes());
        hive[0x134c..0x1350].copy_from_slice(&16u32.to_le_bytes());
        hive[0x1350..0x1354].copy_from_slice(&4u32.to_le_bytes());
        hive[0x1354..0x1356].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1358..0x135b].copy_from_slice(b"Ver");

        // VK 1 @ 0x380: "Bin" = REG_BINARY inline [0xde, 0xad]
        hive[0x1380..0x1384].copy_from_slice(&(-32i32).to_le_bytes());
        hive[0x1384..0x1386].copy_from_slice(b"vk");
        hive[0x1386..0x1388].copy_from_slice(&3u16.to_le_bytes());
        hive[0x1388..0x138c].copy_from_slice(&0x8000_0002u32.to_le_bytes());
        hive[0x138c..0x1390].copy_from_slice(&0x0000_addeu32.to_le_bytes());
        hive[0x1390..0x1394].copy_from_slice(&3u32.to_le_bytes());
        hive[0x1394..0x1396].copy_from_slice(&1u16.to_le_bytes());
        hive[0x1398..0x139b].copy_from_slice(b"Bin");

        // VK 2 @ 0x3c0: default `@` = REG_SZ "Hi" stored at 0x420
        let hi = encode_utf16le("Hi\0");
        hive[0x1420..0x1424].copy_from_slice(&(-16i32).to_le_bytes());
        hive[0x1424..0x1424 + hi.len()].copy_from_slice(&hi);
        hive[0x13c0..0x13c4].copy_from_slice(&(-32i32).to_le_bytes());
        hive[0x13c4..0x13c6].copy_from_slice(b"vk");
        hive[0x13c6..0x13c8].copy_from_slice(&0u16.to_le_bytes());
        hive[0x13c8..0x13cc].copy_from_slice(&u32::try_from(hi.len()).unwrap().to_le_bytes());
        hive[0x13cc..0x13d0].copy_from_slice(&0x420u32.to_le_bytes());
        hive[0x13d0..0x13d4].copy_from_slice(&1u32.to_le_bytes());

        let mut out = String::new();
        let mut depth = 0;
        emit_nk_recursive(&hive, 0x1000, 0x20, "HKEY_LOCAL_MACHINE\\Software", true, &mut depth, &mut out);
        assert!(out.contains("[HKEY_LOCAL_MACHINE\\Software\\Child]"));
        assert!(out.contains("\"Ver\"=dword:00000010"));
        assert!(out.contains("\"Bin\"=hex:de,ad"));
        assert!(out.contains("@=\"Hi\""));

        // OfficeUpdateState serde defaults, version comparison, system.reg parser & suite display names.
        let state: OfficeUpdateState = serde_json::from_str(
            r#"{"product_id":"ProPlus2024Retail","suite_name":"Microsoft Office 2024","channel_guid":"492350f6-3a01-4f97-b9c0-c7c6ddf67d60","culture":"en-us","lcid":1033,"installed_version":"16.0.18526.20168"}"#,
        )
        .expect("parse update state");
        assert!(state.auto_updates_enabled);
        assert!(state.is_modern_win10);
        assert!(is_newer_office_version("16.0.18526.20168", "16.0.18623.20156"));
        assert!(!is_newer_office_version("16.0.18623.20156", "16.0.18526.20168"));
        assert!(!is_newer_office_version("16.0.1", "invalid"));
        assert!(is_newer_office_version("", "16.0.1"));

        let reg = "[Software\\\\Microsoft\\\\Office\\\\ClickToRun\\\\Configuration]\n\"UpdatesEnabled\"=\"False\"\n";
        assert_eq!(parse_updates_enabled_from_system_reg(reg), Some(false));
        let reg_on = "[Software\\Microsoft\\Office\\ClickToRun\\Configuration]\n\"UpdatesEnabled\"=\"1\"\n";
        assert_eq!(parse_updates_enabled_from_system_reg(reg_on), Some(true));

        let patch = render_office_update_version_reg("16.0.19000.1", OFFICE_CDN_CURRENT_CHANNEL_GUID, false);
        assert!(patch.contains("\"UpdatesEnabled\"=\"False\""));
        assert!(patch.contains("\"VersionToReport\"=\"16.0.19000.1\""));

        for (pid, expected) in [
            ("O365ProPlusRetail", "Microsoft 365"),
            ("ProPlus2024Retail", "Microsoft Office 2024"),
            ("ProPlus2021Retail", "Microsoft Office 2021"),
            ("ProPlus2019Retail", "Microsoft Office 2019"),
        ] {
            let src = OfficeC2rSource::DiskImage { image_path: PathBuf::from("o.img"), product_id: pid.to_owned() };
            assert_eq!(src.product_id(), pid);
            assert_eq!(src.suite_display_name(), expected);
        }
    }

    #[test]
    fn office_c2r_source_detection_inference_and_prefix_metadata() {
        use std::fs;

        let dir = tempfile::tempdir().expect("tempdir");
        for (name, expected_pid, expected_slug, expected_modern) in [
            ("ProPlus2024Retail.img", "ProPlus2024Retail", "microsoft-office-2024", true),
            ("Home2024Retail.iso", "Home2024Retail", "microsoft-office-2024", true),
            ("ProPlus2021Retail.img", "ProPlus2021Retail", "microsoft-office-2021", true),
            ("ProPlus2019Volume.img", "ProPlus2019Volume", "microsoft-office-2019", false),
            ("HomeBusiness2019.iso", "HomeBusiness2019Retail", "microsoft-office-2019", false),
            ("HomeStudent2019.img", "HomeStudent2019Retail", "microsoft-office-2019", false),
            ("O365ProPlus.iso", "O365ProPlusRetail", "microsoft-365", true),
            ("O365Business.iso", "O365BusinessRetail", "microsoft-365", true),
            ("O365HomePrem.img", "O365HomePremRetail", "microsoft-365", true),
        ] {
            let img = dir.path().join(name);
            fs::write(&img, b"img").expect("write img");
            let detected = detect_office_c2r_source(&img).expect("detect office image");
            assert_eq!(detected.product_id(), expected_pid);
            assert_eq!(detected.prefix_app_id(), expected_slug);
            assert_eq!(detected.is_modern_win10_suite(), expected_modern);
        }

        let unrelated = dir.path().join("ubuntu.iso");
        fs::write(&unrelated, b"iso").expect("write iso");
        assert!(detect_office_c2r_source(&unrelated).is_none());
        assert!(detect_office_c2r_source(&dir.path().join("missing.img")).is_none());

        // Mounted Office/Data directory & adjacent Setup.exe
        let mounted = dir.path().join("ProPlus2021Mounted");
        fs::create_dir_all(mounted.join("Office/Data/16.0.14332.20001")).expect("mkdir");
        assert!(matches!(detect_office_c2r_source(&mounted), Some(OfficeC2rSource::Directory { .. })));
        let setup_exe = mounted.join("Setup.exe");
        fs::write(&setup_exe, b"MZ").expect("setup");
        assert!(matches!(detect_office_c2r_source(&setup_exe), Some(OfficeC2rSource::Directory { .. })));

        // Online OfficeSetup.exe bootstrapper with UTF-16 marker + invalid exe rejection
        let online_exe = dir.path().join("OfficeSetup.exe");
        let mut pe = vec![0u8; 128];
        pe[0..2].copy_from_slice(b"MZ");
        pe.extend_from_slice(&encode_utf16le("OfficeSetupBootstrapper"));
        fs::write(&online_exe, &pe).expect("write bootstrapper");
        let online = detect_office_c2r_source(&online_exe).expect("detect online");
        assert_eq!(online.prefix_app_id(), "microsoft-365");
        assert!(online.is_modern_win10_suite());
        assert_eq!(online.suite_display_name(), "Microsoft 365");

        let empty_exe = dir.path().join("empty.exe");
        fs::write(&empty_exe, b"").expect("empty");
        assert!(detect_office_c2r_source(&empty_exe).is_none());
        let plain_exe = dir.path().join("plain.exe");
        fs::write(
            &plain_exe,
            vec![
                b'M', b'Z', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        )
        .expect("plain");
        assert!(detect_office_c2r_source(&plain_exe).is_none());
    }

    #[test]
    fn emit_vk_wine_native_emits_all_registry_value_types() {
        let mut hive = vec![0u8; 0x2000];
        let base = 0x1000usize;
        let write_cell = |buf: &mut [u8], rel: usize, payload: &[u8]| {
            let total = ((payload.len() + 4) + 7) & !7;
            let size = -i32::try_from(total).expect("cell size");
            buf[base + rel..base + rel + 4].copy_from_slice(&size.to_le_bytes());
            buf[base + rel + 4..base + rel + 4 + payload.len()].copy_from_slice(payload);
        };
        let make_vk = |name: &str, raw_len: u32, data_off: u32, val_type: u32| -> Vec<u8> {
            let mut v = Vec::new();
            v.extend_from_slice(b"vk");
            v.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
            v.extend_from_slice(&raw_len.to_le_bytes());
            v.extend_from_slice(&data_off.to_le_bytes());
            v.extend_from_slice(&val_type.to_le_bytes());
            v.extend_from_slice(&1u16.to_le_bytes()); // ASCII name flag
            v.extend_from_slice(&0u16.to_le_bytes());
            v.extend_from_slice(name.as_bytes());
            v
        };

        let sz = encode_utf16le("Hello\0");
        write_cell(&mut hive, 0x100, &sz);
        let exp = encode_utf16le("%ProgramFiles%\\App\0");
        write_cell(&mut hive, 0x140, &exp);
        let msz = encode_utf16le("One\0Two\0\0");
        write_cell(&mut hive, 0x1c0, &msz);
        write_cell(&mut hive, 0x220, &[1, 2, 3, 4, 5, 6, 7, 8]);
        write_cell(&mut hive, 0x260, b"db\x00\x00\x00\x00");

        write_cell(&mut hive, 0x300, &make_vk("", u32::try_from(sz.len()).unwrap(), 0x100, 1));
        write_cell(&mut hive, 0x340, &make_vk("Exp", u32::try_from(exp.len()).unwrap(), 0x140, 2));
        write_cell(&mut hive, 0x380, &make_vk("Bin", 0x8000_0002, 0x0000_beef, 3));
        write_cell(&mut hive, 0x3c0, &make_vk("Dw", 0x8000_0004, 0x1234_5678, 4));
        write_cell(&mut hive, 0x400, &make_vk("Multi", u32::try_from(msz.len()).unwrap(), 0x1c0, 7));
        write_cell(&mut hive, 0x440, &make_vk("Qw", 8, 0x220, 11));
        write_cell(&mut hive, 0x480, &make_vk("Big", 6, 0x260, 3));

        let mut out = String::new();
        for off in [0x300, 0x340, 0x380, 0x3c0, 0x400, 0x440, 0x480] {
            emit_vk_wine_native(&hive, base, off, &mut out);
        }
        assert!(out.contains("@=\"Hello\"\n"));
        assert!(out.contains("\"Exp\"=str(2):\"%ProgramFiles%\\\\App\"\n"));
        assert!(out.contains("\"Bin\"=hex:ef,be\n"));
        assert!(out.contains("\"Dw\"=dword:12345678\n"));
        assert!(out.contains("\"Multi\"=str(7):\"One\\0Two\\0\"\n"));
        assert!(out.contains("\"Qw\"=hex(b):01,02,03,04,05,06,07,08\n"));
        assert!(!out.contains("\"Big\""));
    }
}
