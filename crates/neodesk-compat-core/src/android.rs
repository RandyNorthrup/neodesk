// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Android package (`.apk`, `.xapk`, `.apkm`, `.apks`) inspector, Binary XML (`AXML`) manifest parser,
//! icon extractor, CPU ARM-translator selector, and zero-Android-branding `.desktop` launcher generator (`H46`).
//!
//! Zero external `aapt` dependency and zero `unsafe` code: reads ZIP central directories directly in pure Rust,
//! decodes Android Binary XML (`RES_XML_TYPE = 0x0003`) string pools (UTF-8 and UTF-16LE) and attributes, extracts
//! highest-resolution icons for File Explorer thumbnails and launchers, and selects `libhoudini` (Intel) or
//! `libndk` (AMD) automatically.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

pub use crate::android_sig::{ApkSignatureInfo, ApkSignatureScheme, verify_apk_signature};

const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP_CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_TABLE_TYPE: u16 = 0x0002;
const RES_XML_TYPE: u16 = 0x0003;
const RES_XML_RESOURCE_MAP_TYPE: u16 = 0x0180;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
const RES_TABLE_PACKAGE_TYPE: u16 = 0x0200;
const RES_TABLE_TYPE_TYPE: u16 = 0x0201;
const RES_TABLE_TYPE_FLAG_SPARSE: u8 = 0x01;
const RES_TABLE_TYPE_FLAG_OFFSET16: u8 = 0x02;
const RES_ENTRY_FLAG_COMPLEX: u16 = 0x0001;
const RES_ENTRY_FLAG_COMPACT: u16 = 0x0008;
const STRING_POOL_UTF8_FLAG: u32 = 1 << 8;
const TYPE_REFERENCE: u8 = 0x01;
const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;

// Standard Android framework attribute resource IDs (`android.R.attr`).
const ATTR_LABEL: u32 = 0x0101_0001;
const ATTR_ICON: u32 = 0x0101_0002;
const ATTR_NAME: u32 = 0x0101_0003;
const ATTR_MIN_SDK: u32 = 0x0101_020c;
const ATTR_VERSION_CODE: u32 = 0x0101_021b;
const ATTR_VERSION_NAME: u32 = 0x0101_021c;
const ATTR_TARGET_SDK: u32 = 0x0101_0270;

/// User-granted read-only access to standard host media libraries for one mobile app.
///
/// Every scope defaults to `false` (denied). Declaring `READ_MEDIA_*` or `READ_EXTERNAL_STORAGE`
/// in an untrusted `AndroidManifest.xml` never mounts host directories automatically; the user
/// must explicitly opt in per app and folder (individual files can always be shared on demand
/// through the desktop file chooser portal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)]
pub struct AndroidMediaGrants {
    /// Explicit user consent to bind-mount `~/Pictures` read-only.
    #[serde(default)]
    pub pictures: bool,
    /// Explicit user consent to bind-mount `~/Music` read-only.
    #[serde(default)]
    pub music: bool,
    /// Explicit user consent to bind-mount `~/Videos` read-only.
    #[serde(default)]
    pub videos: bool,
    /// Explicit user consent to allow microphone capture through the filtered audio proxy.
    #[serde(default)]
    pub microphone: bool,
}

/// One host media library or capture scope that can be explicitly granted or revoked for a mobile app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidMediaFolder {
    /// Host `~/Pictures`.
    Pictures,
    /// Host `~/Music`.
    Music,
    /// Host `~/Videos`.
    Videos,
    /// Host microphone input (`RECORD_AUDIO`), enforced by the `PulseAudio` wire filter proxy.
    Microphone,
}

impl AndroidMediaFolder {
    /// Parse a CLI permission token (`pictures`, `music`, `videos`, or `microphone`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("pictures") || raw.eq_ignore_ascii_case("photos") {
            Some(Self::Pictures)
        } else if raw.eq_ignore_ascii_case("music") || raw.eq_ignore_ascii_case("audio") {
            Some(Self::Music)
        } else if raw.eq_ignore_ascii_case("videos") {
            Some(Self::Videos)
        } else if raw.eq_ignore_ascii_case("microphone") || raw.eq_ignore_ascii_case("mic") {
            Some(Self::Microphone)
        } else {
            None
        }
    }
}

/// Supported Android installer package formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AndroidPackageKind {
    /// Standard single APK archive.
    Apk,
    /// `APKPure` split bundle (`manifest.json` + multiple `.apk` splits + optional `Android/obb/`).
    Xapk,
    /// `APKMirror` split bundle (`info.json` + `base.apk` + config splits).
    Apkm,
    /// `SAI` / `bundletool` split APK archive (`base.apk` + config splits).
    Apks,
}

impl AndroidPackageKind {
    /// Detect package kind from file extension (case-insensitive).
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("apk") {
            Some(Self::Apk)
        } else if ext.eq_ignore_ascii_case("xapk") {
            Some(Self::Xapk)
        } else if ext.eq_ignore_ascii_case("apkm") {
            Some(Self::Apkm)
        } else if ext.eq_ignore_ascii_case("apks") {
            Some(Self::Apks)
        } else {
            None
        }
    }
}

/// Native library ABI architectures found inside an Android package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AndroidAbi {
    /// 64-bit ARM (`arm64-v8a`).
    Arm64V8a,
    /// 32-bit ARM (`armeabi-v7a` / `armeabi`).
    ArmeabiV7a,
    /// 64-bit x86 (`x86_64`).
    X86_64,
    /// 32-bit x86 (`x86`).
    X86,
}

/// Optimal ARM-to-x86 binary translation backend for the host CPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArmTranslator {
    /// Intel CPUs — official Intel Houdini binary translator.
    Libhoudini,
    /// AMD CPUs — Google `libndk_translation` (smooth performance on Ryzen/EPYC).
    Libndk,
    /// Native ARM64 host — zero binary translation required.
    NativeArm,
}

impl ArmTranslator {
    /// Subcommand argument passed to `neodesk-helper android-install-arm`.
    #[must_use]
    pub const fn helper_arg(self) -> Option<&'static str> {
        match self {
            Self::Libhoudini => Some("libhoudini"),
            Self::Libndk => Some("libndk"),
            Self::NativeArm => None,
        }
    }
}

/// Metadata extracted from an `.apk`, `.xapk`, `.apkm`, or `.apks` package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidPackageInfo {
    /// Source archive path.
    pub path: PathBuf,
    /// Package format (`.apk`, `.xapk`, `.apkm`, `.apks`).
    pub kind: AndroidPackageKind,
    /// Android package ID (e.g. `org.videolan.vlc`).
    pub package_name: String,
    /// Human-readable application display name.
    pub app_name: String,
    /// Version string if present (e.g. `3.5.4`).
    pub version_name: Option<String>,
    /// Numeric version code if present.
    pub version_code: Option<u64>,
    /// Minimum Android API level.
    pub min_sdk: Option<u32>,
    /// Target Android API level.
    pub target_sdk: Option<u32>,
    /// Native ABI architectures bundled inside `lib/`.
    pub abis: Vec<AndroidAbi>,
    /// True when the package ships ARM native code with no `x86/x86_64` native code.
    pub needs_arm_translation: bool,
    /// Inner `.apk` entries for split bundles (`.xapk`, `.apkm`, `.apks`).
    pub split_apks: Vec<String>,
    /// Bundled OBB expansion file entries (`Android/obb/...`).
    pub obb_files: Vec<String>,
    /// Best PNG/WebP icon entry inside this archive (if directly available).
    pub icon_entry: Option<String>,
    /// Declared `<uses-permission android:name="..."/>` permissions from `AndroidManifest.xml`.
    #[serde(default)]
    pub uses_permissions: Vec<String>,
}

/// Parsed fields from an Android Binary XML (`AndroidManifest.xml`) file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxmlManifest {
    /// `manifest/@package`.
    pub package_name: Option<String>,
    /// `manifest/@split` when the APK is a configuration/feature split rather than the base APK.
    pub split: Option<String>,
    /// `manifest/@android:versionName`.
    pub version_name: Option<String>,
    /// `manifest/@android:versionCode`.
    pub version_code: Option<u64>,
    /// `uses-sdk/@android:minSdkVersion`.
    pub min_sdk: Option<u32>,
    /// `uses-sdk/@android:targetSdkVersion`.
    pub target_sdk: Option<u32>,
    /// `application/@android:label` when stored inline as a string.
    pub label: Option<String>,
    /// `application/@android:label` resource ID (`@string/...`) when stored as a `resources.arsc` reference.
    pub label_res_id: Option<u32>,
    /// Declared `<uses-permission>` / `<uses-permission-sdk-23>` permission names.
    pub uses_permissions: Vec<String>,
}

#[derive(Debug, Clone)]
struct ZipEntry {
    name: String,
    compression_method: u16,
    compressed_size: u64,
    local_header_offset: u64,
}

/// Return `true` if `path` has a supported Android package extension (`.apk`, `.xapk`, `.apkm`, `.apks`).
#[must_use]
pub fn is_android_package(path: &Path) -> bool {
    AndroidPackageKind::from_path(path).is_some()
}

/// Validate an Android package ID (`com.example.app`) strictly for safe filesystem & CLI use.
#[must_use]
pub fn is_valid_package_name(pkg: &str) -> bool {
    if pkg.is_empty() || pkg.len() > 200 || !pkg.contains('.') {
        return false;
    }
    pkg.split('.').all(|seg| {
        !seg.is_empty()
            && seg.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// Reserved reverse-DNS namespace prefix for NeoDesk mobile app portal & Wayland security-context
/// identities so no Android APK can ever collide with a desktop Flatpak app ID (`#182`).
pub const ANDROID_PORTAL_APP_ID_PREFIX: &str = "org.neodesk.Android.";

/// Bind a cryptographic signer or APK digest to an opaque per-install generation token so
/// uninstalled apps (or compromised retired keys reinstalled later) can never reclaim an earlier
/// installation's `xdg-document-portal` grants (`#182`).
///
/// # Errors
/// Returns an error if either digest or generation token is not at least 32 ASCII hex characters.
pub fn derive_install_portal_digest(material_digest: &str, install_generation: &str) -> Result<String, String> {
    if material_digest.len() < 32
        || !material_digest.bytes().all(|b| b.is_ascii_hexdigit())
        || install_generation.len() < 32
        || !install_generation.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid cryptographic identity material for application.".to_owned());
    }
    let mat = material_digest.to_ascii_lowercase();
    let gen_hex = install_generation.to_ascii_lowercase();
    Ok(neodesk_core::cluster::sha256_hex(format!("neodesk-portal-v2:{mat}:{gen_hex}").as_bytes()))
}

/// Construct a deterministic, Flatpak/D-Bus-valid, signer-bound portal & Wayland security-context
/// identity for an Android application (`#182`).
///
/// - Always prefixed with [`ANDROID_PORTAL_APP_ID_PREFIX`] (`org.neodesk.Android.`) so an APK whose
///   package name matches an installed Flatpak (e.g. `org.mozilla.firefox`) can never reuse that
///   Flatpak's `/.flatpak-info` identity, D-Bus name, or `doc/by-app/<id>` grants.
/// - Bound to either the verified signing certificate digest (`.s<32-hex>`) or, for unsigned local
///   builds, the APK file's SHA-256 digest (`.u<32-hex>`), so replacing an app with a different
///   signer or unsigned build can never inherit previous document-portal grants.
///
/// # Errors
/// Returns a clean error if `package_name` or the cryptographic identity digest is invalid.
pub fn format_android_portal_app_id(
    package_name: &str,
    signer_digest: Option<&str>,
    unsigned_apk_digest: Option<&str>,
) -> Result<String, String> {
    if !is_valid_package_name(package_name) {
        return Err("Invalid application identifier.".to_owned());
    }
    let (tag_kind, raw_digest) = match (signer_digest, unsigned_apk_digest) {
        (Some(sig), _) => ('s', sig),
        (None, Some(apk)) => ('u', apk),
        (None, None) => return Err("Missing cryptographic identity digest for application.".to_owned()),
    };
    if raw_digest.len() < 32 || !raw_digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid cryptographic identity digest for application.".to_owned());
    }
    let short_digest = raw_digest[..32].to_ascii_lowercase();
    Ok(format!("{ANDROID_PORTAL_APP_ID_PREFIX}{package_name}.{tag_kind}{short_digest}"))
}

/// Detect the ideal ARM translator from CPU architecture and `/proc/cpuinfo` vendor text.
#[must_use]
pub fn detect_arm_translator_from_cpuinfo(arch: &str, cpuinfo: &str) -> ArmTranslator {
    if arch == "aarch64" || arch == "arm" {
        return ArmTranslator::NativeArm;
    }
    for line in cpuinfo.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("vendor_id")
        {
            let vendor = v.trim();
            if vendor.eq_ignore_ascii_case("AuthenticAMD") {
                return ArmTranslator::Libndk;
            }
            if vendor.eq_ignore_ascii_case("GenuineIntel") {
                return ArmTranslator::Libhoudini;
            }
        }
    }
    ArmTranslator::Libndk
}

/// Detect the ideal ARM translator for the current live machine.
#[must_use]
pub fn detect_host_arm_translator() -> ArmTranslator {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    detect_arm_translator_from_cpuinfo(std::env::consts::ARCH, &cpuinfo)
}

fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    let slice = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// List all ZIP central-directory member names without extracting any payloads.
///
/// # Errors
/// Returns an I/O error if `path` cannot be read or is not a valid ZIP archive.
pub fn list_zip_entry_names(path: &Path) -> io::Result<Vec<String>> {
    Ok(list_zip_entries(path)?.into_iter().map(|e| e.name).collect())
}

fn list_zip_entries(path: &Path) -> io::Result<Vec<ZipEntry>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    if len < 22 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too small to be a ZIP archive"));
    }
    let tail_len = len.min(65_557);
    let tail_start = len - tail_len;
    file.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0_u8; usize::try_from(tail_len).unwrap_or(65_557)];
    file.read_exact(&mut tail)?;

    let eocd_rel = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&i| tail.get(i..i + 4) == Some(&ZIP_EOCD_SIG))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing ZIP end-of-central-directory"))?;

    let cd_size = u64::from(read_u32_le(&tail, eocd_rel + 12).unwrap_or(0));
    let cd_offset = u64::from(read_u32_le(&tail, eocd_rel + 16).unwrap_or(0));
    if cd_offset.saturating_add(cd_size) > len || cd_size > 32 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid ZIP central directory bounds"));
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0_u8; usize::try_from(cd_size).unwrap_or(0)];
    file.read_exact(&mut cd)?;

    let mut entries = Vec::new();
    let mut pos = 0_usize;
    while pos + 46 <= cd.len() {
        if cd.get(pos..pos + 4) != Some(&ZIP_CD_SIG) {
            break;
        }
        let method = read_u16_le(&cd, pos + 10).unwrap_or(0);
        let comp_size = u64::from(read_u32_le(&cd, pos + 20).unwrap_or(0));
        let name_len = usize::from(read_u16_le(&cd, pos + 28).unwrap_or(0));
        let extra_len = usize::from(read_u16_le(&cd, pos + 30).unwrap_or(0));
        let comment_len = usize::from(read_u16_le(&cd, pos + 32).unwrap_or(0));
        let local_off = u64::from(read_u32_le(&cd, pos + 42).unwrap_or(0));
        let name_start = pos + 46;
        let Some(name_bytes) = cd.get(name_start..name_start + name_len) else { break };
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        entries.push(ZipEntry {
            name,
            compression_method: method,
            compressed_size: comp_size,
            local_header_offset: local_off,
        });
        pos = name_start + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

/// Extract a single ZIP entry via `/usr/bin/bsdtar -xOf` while streaming stdout under a hard
/// byte ceiling (`max_bytes`). If the decompressed stream exceeds `max_bytes`, `bsdtar` is killed
/// and reaped immediately so a high-ratio ZIP bomb cannot exhaust memory before the limit check.
///
/// # Errors
/// Returns an error if `bsdtar` cannot be spawned, the entry exceeds `max_bytes`, or extraction fails.
pub(crate) fn extract_zip_entry_bounded(archive: &Path, entry_name: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut child = Command::new("/usr/bin/bsdtar")
        .args(["-xOf"])
        .arg(archive)
        .arg("--")
        .arg(entry_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Cannot extract '{entry_name}': {err}"))?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("Cannot read extracted stream for '{entry_name}'."));
    };

    let mut out = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let n = match stdout.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                drop(stdout);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Error reading '{entry_name}': {err}"));
            }
        };
        if out.len().saturating_add(n) > max_bytes {
            drop(stdout);
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("ZIP entry '{entry_name}' exceeds maximum allowed size ({max_bytes} bytes)."));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    drop(stdout);
    let status = child.wait().map_err(|err| format!("Error waiting for extractor on '{entry_name}': {err}"))?;
    if !status.success() {
        return Err(format!("Failed to extract '{entry_name}'."));
    }
    Ok(out)
}

fn read_zip_entry_bytes(archive: &Path, entry: &ZipEntry, max_bytes: usize) -> Option<Vec<u8>> {
    // Fast pure-Rust direct read for Stored (method 0) entries.
    if entry.compression_method == 0
        && entry.compressed_size <= max_bytes as u64
        && let Ok(mut file) = File::open(archive)
        && file.seek(SeekFrom::Start(entry.local_header_offset)).is_ok()
    {
        let mut lfh = [0_u8; 30];
        if file.read_exact(&mut lfh).is_ok() && lfh[0..4] == ZIP_LFH_SIG {
            let name_len = u64::from(u16::from_le_bytes([lfh[26], lfh[27]]));
            let extra_len = u64::from(u16::from_le_bytes([lfh[28], lfh[29]]));
            let data_off = entry.local_header_offset + 30 + name_len + extra_len;
            if file.seek(SeekFrom::Start(data_off)).is_ok() {
                let mut buf = vec![0_u8; usize::try_from(entry.compressed_size).ok()?];
                if file.read_exact(&mut buf).is_ok() {
                    return Some(buf);
                }
            }
        }
    }
    // Deflate/other compression: stream-bounded extraction via system libarchive `bsdtar` (zero shell).
    extract_zip_entry_bounded(archive, &entry.name, max_bytes).ok().filter(|b| !b.is_empty())
}

/// Parse an Android Binary XML (`AXML`, `AndroidManifest.xml`) byte buffer in pure Rust.
#[must_use]
#[allow(clippy::too_many_lines)] // binary chunk walker for string pool, resource map, and start elements
pub fn parse_axml(bytes: &[u8]) -> AxmlManifest {
    let mut manifest = AxmlManifest::default();
    if bytes.len() < 8 || read_u16_le(bytes, 0) != Some(RES_XML_TYPE) {
        return manifest;
    }
    let header_size = usize::from(read_u16_le(bytes, 2).unwrap_or(8));
    let mut pos = header_size;
    let mut strings: Vec<String> = Vec::new();
    let mut res_ids: Vec<u32> = Vec::new();

    while pos + 8 <= bytes.len() {
        let chunk_type = read_u16_le(bytes, pos).unwrap_or(0);
        let chunk_header_size = usize::from(read_u16_le(bytes, pos + 2).unwrap_or(0));
        let chunk_size = usize::try_from(read_u32_le(bytes, pos + 4).unwrap_or(0)).unwrap_or(0);
        if chunk_size < 8 || pos.saturating_add(chunk_size) > bytes.len() {
            break;
        }
        let chunk = &bytes[pos..pos + chunk_size];

        match chunk_type {
            RES_STRING_POOL_TYPE => {
                strings = parse_string_pool(chunk);
            }
            RES_XML_RESOURCE_MAP_TYPE => {
                let mut off = chunk_header_size;
                while off + 4 <= chunk.len() {
                    if let Some(id) = read_u32_le(chunk, off) {
                        res_ids.push(id);
                    }
                    off += 4;
                }
            }
            RES_XML_START_ELEMENT_TYPE if chunk.len() >= 36 => {
                // Header (16 bytes) + ext: ns(4), name(4), attrStart(2), attrSize(2), attrCount(2), ...
                let elem_name_idx = usize::try_from(read_u32_le(chunk, 20).unwrap_or(u32::MAX)).unwrap_or(usize::MAX);
                let attr_start = usize::from(read_u16_le(chunk, 24).unwrap_or(20));
                let attr_size = usize::from(read_u16_le(chunk, 26).unwrap_or(20));
                let attr_count = usize::from(read_u16_le(chunk, 28).unwrap_or(0));
                let elem_name = strings.get(elem_name_idx).map_or_default(String::as_str);
                let base = 16 + attr_start;

                for i in 0..attr_count {
                    let aoff = base + i * attr_size;
                    if aoff + 20 > chunk.len() {
                        break;
                    }
                    let name_idx =
                        usize::try_from(read_u32_le(chunk, aoff + 4).unwrap_or(u32::MAX)).unwrap_or(usize::MAX);
                    let raw_val_idx = read_u32_le(chunk, aoff + 8).unwrap_or(u32::MAX);
                    let val_type = chunk[aoff + 15];
                    let val_data = read_u32_le(chunk, aoff + 16).unwrap_or(0);

                    let attr_name = strings.get(name_idx).map_or_default(String::as_str);
                    let attr_res_id = res_ids.get(name_idx).copied().unwrap_or(0);
                    let str_val = || -> Option<String> {
                        if raw_val_idx != u32::MAX
                            && let Some(s) = strings.get(usize::try_from(raw_val_idx).ok()?)
                        {
                            return Some(s.clone());
                        }
                        if val_type == TYPE_STRING {
                            return strings.get(usize::try_from(val_data).ok()?).cloned();
                        }
                        None
                    };
                    let int_val =
                        || -> Option<u32> { matches!(val_type, TYPE_INT_DEC | TYPE_INT_HEX).then_some(val_data) };

                    match elem_name {
                        "manifest" => {
                            if attr_name == "package" {
                                manifest.package_name = str_val();
                            } else if attr_name == "split" {
                                manifest.split = str_val().filter(|s| !s.trim().is_empty());
                            } else if attr_res_id == ATTR_VERSION_NAME || attr_name == "versionName" {
                                manifest.version_name = str_val();
                            } else if attr_res_id == ATTR_VERSION_CODE || attr_name == "versionCode" {
                                manifest.version_code = int_val().map(u64::from);
                            }
                        }
                        "uses-sdk" => {
                            if attr_res_id == ATTR_MIN_SDK || attr_name == "minSdkVersion" {
                                manifest.min_sdk = int_val();
                            } else if attr_res_id == ATTR_TARGET_SDK || attr_name == "targetSdkVersion" {
                                manifest.target_sdk = int_val();
                            }
                        }
                        "application" => {
                            if attr_res_id == ATTR_LABEL || attr_name == "label" {
                                if let Some(lbl) = str_val()
                                    && !lbl.trim().is_empty()
                                {
                                    manifest.label = Some(lbl);
                                } else if val_type == TYPE_REFERENCE && val_data != 0 {
                                    manifest.label_res_id = Some(val_data);
                                }
                            }
                            let _ = ATTR_ICON; // icon resolved directly from highest-res mipmap/drawable PNGs
                        }
                        "activity" | "activity-alias" => {
                            if (attr_res_id == ATTR_LABEL || attr_name == "label")
                                && manifest.label.is_none()
                                && manifest.label_res_id.is_none()
                            {
                                if let Some(lbl) = str_val()
                                    && !lbl.trim().is_empty()
                                {
                                    manifest.label = Some(lbl);
                                } else if val_type == TYPE_REFERENCE && val_data != 0 {
                                    manifest.label_res_id = Some(val_data);
                                }
                            }
                        }
                        "uses-permission" | "uses-permission-sdk-23" => {
                            if (attr_res_id == ATTR_NAME || attr_name == "name")
                                && let Some(perm) = str_val()
                                && !perm.trim().is_empty()
                                && !manifest.uses_permissions.iter().any(|p| p == &perm)
                            {
                                manifest.uses_permissions.push(perm);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }

        pos = pos.saturating_add(chunk_size);
    }

    manifest
}

fn parse_string_pool(chunk: &[u8]) -> Vec<String> {
    if chunk.len() < 28 {
        return Vec::new();
    }
    let string_count = usize::try_from(read_u32_le(chunk, 8).unwrap_or(0)).unwrap_or(0);
    let flags = read_u32_le(chunk, 16).unwrap_or(0);
    let strings_start = usize::try_from(read_u32_le(chunk, 20).unwrap_or(0)).unwrap_or(0);
    let is_utf8 = (flags & STRING_POOL_UTF8_FLAG) != 0;

    let mut out = Vec::with_capacity(string_count.min(4096));
    for i in 0..string_count {
        let off_pos = 28 + i * 4;
        let Some(rel) = read_u32_le(chunk, off_pos) else { break };
        let start = strings_start.saturating_add(usize::try_from(rel).unwrap_or(usize::MAX));
        if start >= chunk.len() {
            out.push(String::new());
            continue;
        }
        let s = if is_utf8 { decode_axml_utf8(chunk, start) } else { decode_axml_utf16(chunk, start) };
        out.push(s.unwrap_or_default());
    }
    out
}

fn decode_axml_utf8(chunk: &[u8], mut pos: usize) -> Option<String> {
    // UTF-16 length (1 or 2 bytes) followed by UTF-8 byte length (1 or 2 bytes).
    let b0 = *chunk.get(pos)?;
    pos += if (b0 & 0x80) != 0 { 2 } else { 1 };
    let l0 = *chunk.get(pos)?;
    let byte_len = if (l0 & 0x80) != 0 {
        let l1 = *chunk.get(pos + 1)?;
        pos += 2;
        ((usize::from(l0 & 0x7f)) << 8) | usize::from(l1)
    } else {
        pos += 1;
        usize::from(l0)
    };
    let slice = chunk.get(pos..pos + byte_len)?;
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn decode_axml_utf16(chunk: &[u8], mut pos: usize) -> Option<String> {
    let first = read_u16_le(chunk, pos)?;
    let char_len = if (first & 0x8000) != 0 {
        let second = read_u16_le(chunk, pos + 2)?;
        pos += 4;
        ((usize::from(first & 0x7fff)) << 16) | usize::from(second)
    } else {
        pos += 2;
        usize::from(first)
    };
    let mut units = Vec::with_capacity(char_len.min(1024));
    for _ in 0..char_len {
        units.push(read_u16_le(chunk, pos)?);
        pos += 2;
    }
    Some(String::from_utf16_lossy(&units))
}

fn scan_abis_from_names<'a>(names: impl IntoIterator<Item = &'a str>, set: &mut BTreeSet<AndroidAbi>) {
    for name in names {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("lib/arm64-v8a/") || lower.contains("arm64_v8a") || lower.contains("arm64-v8a") {
            set.insert(AndroidAbi::Arm64V8a);
        } else if lower.starts_with("lib/armeabi-v7a/")
            || lower.starts_with("lib/armeabi/")
            || lower.contains("armeabi_v7a")
            || lower.contains("armeabi-v7a")
        {
            set.insert(AndroidAbi::ArmeabiV7a);
        } else if lower.starts_with("lib/x86_64/") || lower.contains("x86_64") {
            set.insert(AndroidAbi::X86_64);
        } else if lower.starts_with("lib/x86/") || lower.contains("config.x86.apk") {
            set.insert(AndroidAbi::X86);
        }
    }
}

fn score_icon_entry(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    if lower == "icon.png" {
        return Some(1000);
    }
    let ext_is_png = Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let ext_is_webp = Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("webp"));
    if !(ext_is_png || ext_is_webp) {
        return None;
    }
    if lower.contains("_background")
        || lower.contains("_foreground")
        || lower.contains("_monochrome")
        || lower.contains(".9.png")
    {
        return None;
    }
    let is_launcher = lower.contains("ic_launcher") || lower.contains("app_icon") || lower.contains("launcher_icon");
    if !is_launcher {
        return None;
    }
    let mut score = if lower.contains("ic_launcher_round") { 520 } else { 500 };
    if lower.contains("xxxhdpi") {
        score += 400;
    } else if lower.contains("xxhdpi") {
        score += 320;
    } else if lower.contains("xhdpi") {
        score += 240;
    } else if lower.contains("hdpi") {
        score += 160;
    } else if lower.contains("mdpi") {
        score += 80;
    }
    if ext_is_png {
        score += 20;
    }
    Some(score)
}

fn pick_best_icon_entry(entries: &[ZipEntry]) -> Option<String> {
    entries
        .iter()
        .filter_map(|e| score_icon_entry(&e.name).map(|s| (s, &e.name)))
        .max_by_key(|(s, _)| *s)
        .map(|(_, n)| n.clone())
}

fn looks_like_reverse_dns_stem(stem: &str, package_name: &str) -> bool {
    if !package_name.is_empty() && stem.starts_with(package_name) {
        return true;
    }
    let mut parts = stem.split('.');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    !second.is_empty()
        && matches!(
            first.to_ascii_lowercase().as_str(),
            "com"
                | "org"
                | "net"
                | "io"
                | "app"
                | "de"
                | "fr"
                | "eu"
                | "me"
                | "dev"
                | "uk"
                | "ch"
                | "nl"
                | "au"
                | "ca"
                | "co"
                | "info"
                | "xyz"
                | "tv"
                | "gg"
                | "jp"
                | "cn"
                | "ru"
                | "local"
        )
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn humanize_app_name(package_name: &str, path: &Path) -> String {
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        && !looks_like_reverse_dns_stem(stem, package_name)
    {
        let cleaned = stem
            .replace(['_', '.', '-'], " ")
            .split_whitespace()
            .take_while(|w| {
                !w.starts_with(|c: char| c.is_ascii_digit())
                    && !matches!(
                        w.to_ascii_lowercase().as_str(),
                        "arm64" | "v8a" | "armeabi" | "v7a" | "universal" | "x86" | "x86_64" | "release"
                    )
            })
            .collect::<Vec<_>>()
            .join(" ");
        if cleaned.len() >= 2 {
            return cleaned;
        }
    }
    let segs: Vec<&str> = package_name.split('.').filter(|s| !s.is_empty()).collect();
    let chosen = if segs.len() >= 3 {
        let last = segs[segs.len() - 1];
        let last_lower = last.to_ascii_lowercase();
        if last.len() <= 3
            || matches!(
                last_lower.as_str(),
                "android"
                    | "app"
                    | "mobile"
                    | "client"
                    | "foss"
                    | "free"
                    | "pro"
                    | "lite"
                    | "fdroid"
                    | "play"
                    | "release"
                    | "beta"
                    | "nightly"
                    | "debug"
            )
        {
            segs[segs.len() - 2]
        } else {
            last
        }
    } else {
        segs.last().copied().unwrap_or("")
    };
    let mut words: Vec<&str> = chosen.split(['_', '-']).filter(|w| !w.is_empty()).collect();
    while words.len() > 1
        && matches!(
            words.last().copied().unwrap_or("").to_ascii_lowercase().as_str(),
            "fdroid" | "foss" | "android" | "release" | "beta" | "debug" | "nightly"
        )
    {
        words.pop();
    }
    let titled: Vec<String> = words.into_iter().map(title_case_word).collect();
    if titled.is_empty() { "Application".to_owned() } else { titled.join(" ") }
}

/// Resolve a string resource ID (e.g. `0x7f11001b` for `@string/app_name`) from an APK's
/// binary `resources.arsc` (`RES_TABLE_TYPE = 0x0002`) in pure Rust with zero external tools.
///
/// Prefers the default configuration (empty language/region), then English (`"en"`), then any
/// non-empty fallback value, following up to 4 `TYPE_REFERENCE` hops.
#[must_use]
pub fn resolve_arsc_string(arsc: &[u8], res_id: u32) -> Option<String> {
    if arsc.len() < 12 || read_u16_le(arsc, 0) != Some(RES_TABLE_TYPE) {
        return None;
    }
    let header_size = usize::from(read_u16_le(arsc, 2).unwrap_or(12));
    let mut pos = header_size;
    let mut global_strings: Vec<String> = Vec::new();
    let mut packages: Vec<&[u8]> = Vec::new();

    while pos + 8 <= arsc.len() {
        let chunk_type = read_u16_le(arsc, pos).unwrap_or(0);
        let chunk_size = usize::try_from(read_u32_le(arsc, pos + 4).unwrap_or(0)).unwrap_or(0);
        if chunk_size < 8 || pos.saturating_add(chunk_size) > arsc.len() {
            break;
        }
        let chunk = &arsc[pos..pos + chunk_size];
        match chunk_type {
            RES_STRING_POOL_TYPE if global_strings.is_empty() => {
                global_strings = parse_string_pool(chunk);
            }
            RES_TABLE_PACKAGE_TYPE => {
                packages.push(chunk);
            }
            _ => {}
        }
        pos = pos.saturating_add(chunk_size);
    }
    if global_strings.is_empty() {
        return None;
    }

    let mut target_id = res_id;
    for _ in 0..4 {
        let want_pkg = (target_id >> 24) & 0xff;
        let want_type = u8::try_from((target_id >> 16) & 0xff).ok()?;
        let want_entry = usize::try_from(target_id & 0xffff).ok()?;
        if want_type == 0 {
            return None;
        }
        let mut best: Option<(u8, u8, u32)> = None; // (priority, val_type, val_data)
        for pkg in &packages {
            if pkg.len() < 12 {
                continue;
            }
            let pkg_id = read_u32_le(pkg, 8).unwrap_or(0);
            if pkg_id != want_pkg {
                continue;
            }
            let pkg_hdr = usize::from(read_u16_le(pkg, 2).unwrap_or(288));
            let mut sub = pkg_hdr;
            while sub + 8 <= pkg.len() {
                let stype = read_u16_le(pkg, sub).unwrap_or(0);
                let ssize = usize::try_from(read_u32_le(pkg, sub + 4).unwrap_or(0)).unwrap_or(0);
                if ssize < 8 || sub.saturating_add(ssize) > pkg.len() {
                    break;
                }
                if stype == RES_TABLE_TYPE_TYPE {
                    let tchunk = &pkg[sub..sub + ssize];
                    if let Some((prio, vtype, vdata)) = lookup_arsc_type_entry(tchunk, want_type, want_entry)
                        && best.is_none_or(|(bp, _, _)| prio > bp)
                    {
                        best = Some((prio, vtype, vdata));
                        if prio == 3 {
                            break;
                        }
                    }
                }
                sub = sub.saturating_add(ssize);
            }
        }
        let (_, vtype, vdata) = best?;
        if vtype == TYPE_STRING {
            let s = global_strings.get(usize::try_from(vdata).ok()?)?.trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
            return None;
        }
        if vtype == TYPE_REFERENCE && vdata != 0 && vdata != target_id {
            target_id = vdata;
            continue;
        }
        return None;
    }
    None
}

fn lookup_arsc_type_entry(chunk: &[u8], want_type: u8, want_entry: usize) -> Option<(u8, u8, u32)> {
    // ResTable_type: header(8) + id(1) + flags(1) + reserved(2) + entryCount(4) + entriesStart(4) + config(...)
    if chunk.len() < 28 {
        return None;
    }
    let header_size = usize::from(read_u16_le(chunk, 2)?);
    if header_size > chunk.len() || header_size < 20 {
        return None;
    }
    let type_id = *chunk.get(8)?;
    if type_id != want_type {
        return None;
    }
    let flags = *chunk.get(9)?;
    let entry_count = usize::try_from(read_u32_le(chunk, 12)?).ok()?;
    let entries_start = usize::try_from(read_u32_le(chunk, 16)?).ok()?;
    if entries_start > chunk.len() {
        return None;
    }

    // Config language sits at ResTable_config offset +8 (chunk offset 20 + 8 = 28) when config size >= 12.
    let cfg_size = usize::try_from(read_u32_le(chunk, 20).unwrap_or(0)).unwrap_or(0);
    let prio = if cfg_size >= 12 && chunk.len() >= 32 {
        let lang = [chunk[28], chunk[29]];
        let country = [chunk[30], chunk[31]];
        if lang == [0, 0] && country == [0, 0] {
            3 // default (unqualified) config
        } else if lang == *b"en" {
            2 // English locale
        } else {
            1 // other locale fallback
        }
    } else {
        2
    };

    let entry_rel: usize = if (flags & RES_TABLE_TYPE_FLAG_SPARSE) != 0 {
        // Sorted (u16 idx, u16 offset_div4) entries starting at header_size.
        let mut found = None;
        for i in 0..entry_count {
            let p = header_size.checked_add(i.checked_mul(4)?)?;
            if p + 4 > entries_start {
                break;
            }
            let idx = usize::from(read_u16_le(chunk, p)?);
            if idx == want_entry {
                let off16 = usize::from(read_u16_le(chunk, p + 2)?);
                if off16 == 0xffff {
                    return None;
                }
                found = Some(off16 * 4);
                break;
            }
        }
        found?
    } else if (flags & RES_TABLE_TYPE_FLAG_OFFSET16) != 0 {
        if want_entry >= entry_count {
            return None;
        }
        let p = header_size.checked_add(want_entry.checked_mul(2)?)?;
        let off16 = usize::from(read_u16_le(chunk, p)?);
        if off16 == 0xffff {
            return None;
        }
        off16 * 4
    } else {
        if want_entry >= entry_count {
            return None;
        }
        let p = header_size.checked_add(want_entry.checked_mul(4)?)?;
        let off = read_u32_le(chunk, p)?;
        if off == u32::MAX {
            return None;
        }
        usize::try_from(off).ok()?
    };

    let epos = entries_start.checked_add(entry_rel)?;
    let entry_hdr_size = usize::from(read_u16_le(chunk, epos)?);
    let entry_flags = read_u16_le(chunk, epos + 2)?;
    if (entry_flags & RES_ENTRY_FLAG_COMPLEX) != 0 {
        return None;
    }
    if (entry_flags & RES_ENTRY_FLAG_COMPACT) != 0 {
        // Compact 8-byte entry: key_idx(2), flags(2) with dataType in high byte, data(4).
        let vtype = u8::try_from((entry_flags >> 8) & 0xff).ok()?;
        let vdata = read_u32_le(chunk, epos + 4)?;
        return matches!(vtype, TYPE_STRING | TYPE_REFERENCE).then_some((prio, vtype, vdata));
    }
    let val_off = epos.checked_add(entry_hdr_size)?;
    if val_off + 8 > chunk.len() {
        return None;
    }
    let vtype = *chunk.get(val_off + 3)?;
    let vdata = read_u32_le(chunk, val_off + 4)?;
    matches!(vtype, TYPE_STRING | TYPE_REFERENCE).then_some((prio, vtype, vdata))
}

/// Inspect an `.apk`, `.xapk`, `.apkm`, or `.apks` file in pure Rust without requiring external `aapt`.
///
/// # Errors
/// Returns an error if the file is not a valid Android package archive.
#[allow(clippy::too_many_lines)] // parses APK AXML manifest, XAPK/APKM bundle JSON, ABIs, splits, OBBs, and icons
pub fn inspect_package(path: &Path) -> Result<AndroidPackageInfo, String> {
    let kind = AndroidPackageKind::from_path(path)
        .ok_or_else(|| format!("{} is not a supported .apk/.xapk/.apkm/.apks package", path.display()))?;
    let entries = list_zip_entries(path).map_err(|err| format!("Cannot read {}: {err}", path.display()))?;

    let mut abis = BTreeSet::new();
    scan_abis_from_names(entries.iter().map(|e| e.name.as_str()), &mut abis);

    let mut split_apks: Vec<String> =
        entries.iter().map(|e| e.name.clone()).filter(|n| n.to_ascii_lowercase().ends_with(".apk")).collect();
    split_apks.sort();

    let mut obb_files: Vec<String> =
        entries.iter().map(|e| e.name.clone()).filter(|n| n.to_ascii_lowercase().ends_with(".obb")).collect();
    obb_files.sort();

    let mut package_name = None;
    let mut app_name = None;
    let mut version_name = None;
    let mut version_code = None;
    let mut min_sdk = None;
    let mut target_sdk = None;
    let mut uses_permissions = Vec::new();
    let icon_entry = pick_best_icon_entry(&entries);

    // 1. Standard APK: parse AndroidManifest.xml directly via pure-Rust AXML parser, and
    // resolve `@string/...` `application/@android:label` references from `resources.arsc`.
    if let Some(manifest_entry) = entries.iter().find(|e| e.name == "AndroidManifest.xml")
        && let Some(raw) = read_zip_entry_bytes(path, manifest_entry, 4 * 1024 * 1024)
    {
        let axml = parse_axml(&raw);
        package_name = axml.package_name;
        app_name = axml.label;
        if app_name.is_none()
            && let Some(label_id) = axml.label_res_id
            && let Some(arsc_entry) = entries.iter().find(|e| e.name == "resources.arsc")
            && let Some(arsc_raw) = read_zip_entry_bytes(path, arsc_entry, 64 * 1024 * 1024)
        {
            app_name = resolve_arsc_string(&arsc_raw, label_id);
        }
        version_name = axml.version_name;
        version_code = axml.version_code;
        min_sdk = axml.min_sdk;
        target_sdk = axml.target_sdk;
        uses_permissions = axml.uses_permissions;
    }

    // 2. XAPK (`manifest.json`) or APKM (`info.json`): parse bundle JSON metadata cleanly.
    for json_name in ["manifest.json", "info.json"] {
        if let Some(entry) = entries.iter().find(|e| e.name.eq_ignore_ascii_case(json_name))
            && let Some(raw) = read_zip_entry_bytes(path, entry, 2 * 1024 * 1024)
            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw)
        {
            if package_name.is_none() {
                package_name = val
                    .get("package_name")
                    .or_else(|| val.get("pname"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            if app_name.is_none() {
                app_name = val
                    .get("name")
                    .or_else(|| val.get("app_name"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            if version_name.is_none() {
                version_name = val
                    .get("version_name")
                    .or_else(|| val.get("release_version"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            if version_code.is_none() {
                version_code = val
                    .get("version_code")
                    .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())));
            }
            if min_sdk.is_none() {
                min_sdk = val.get("min_sdk_version").and_then(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
                });
            }
            if target_sdk.is_none() {
                target_sdk = val.get("target_sdk_version").and_then(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
                });
            }
        }
    }

    let pkg = package_name.unwrap_or_else(|| {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("app");
        let clean: String = stem.chars().filter(char::is_ascii_alphanumeric).collect();
        format!("local.neodesk.{}", clean.to_ascii_lowercase())
    });
    let final_name = app_name.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| humanize_app_name(&pkg, path));
    let abi_vec: Vec<AndroidAbi> = abis.into_iter().collect();
    let has_arm = abi_vec.iter().any(|a| matches!(a, AndroidAbi::Arm64V8a | AndroidAbi::ArmeabiV7a));
    let has_x86 = abi_vec.iter().any(|a| matches!(a, AndroidAbi::X86_64 | AndroidAbi::X86));

    Ok(AndroidPackageInfo {
        path: path.to_path_buf(),
        kind,
        package_name: pkg,
        app_name: final_name,
        version_name,
        version_code,
        min_sdk,
        target_sdk,
        abis: abi_vec,
        needs_arm_translation: has_arm && !has_x86,
        split_apks,
        obb_files,
        icon_entry,
        uses_permissions,
    })
}

/// Read declared `<uses-permission>` entries directly from an installed `.apk` manifest.
#[must_use]
pub fn inspect_apk_permissions(apk_path: &Path) -> Vec<String> {
    let Ok(entries) = list_zip_entries(apk_path) else {
        return Vec::new();
    };
    let Some(manifest_entry) = entries.iter().find(|e| e.name == "AndroidManifest.xml") else {
        return Vec::new();
    };
    let Some(raw) = read_zip_entry_bytes(apk_path, manifest_entry, 4 * 1024 * 1024) else {
        return Vec::new();
    };
    parse_axml(&raw).uses_permissions
}

/// Inspect `AndroidManifest.xml` inside an `.apk` archive (returning `None` if absent or unreadable).
#[must_use]
pub fn inspect_apk_manifest(apk_path: &Path) -> Option<AxmlManifest> {
    let entries = list_zip_entries(apk_path).ok()?;
    let manifest_entry = entries.iter().find(|e| e.name == "AndroidManifest.xml")?;
    let raw = read_zip_entry_bytes(apk_path, manifest_entry, 4 * 1024 * 1024)?;
    Some(parse_axml(&raw))
}

/// Extract the highest-resolution app icon from an `.apk`/`.xapk`/`.apkm`/`.apks` into `out_path`.
///
/// # Errors
/// Returns an error if no raster icon is present inside the archive.
pub fn extract_package_icon(package_path: &Path, out_path: &Path) -> Result<(), String> {
    let entries =
        list_zip_entries(package_path).map_err(|err| format!("Cannot read {}: {err}", package_path.display()))?;
    if let Some(icon_name) = pick_best_icon_entry(&entries)
        && let Some(entry) = entries.iter().find(|e| e.name == icon_name)
        && let Some(bytes) = read_zip_entry_bytes(package_path, entry, 8 * 1024 * 1024)
    {
        if let Some(parent) = out_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(out_path, bytes).map_err(|err| format!("Cannot write icon {}: {err}", out_path.display()))?;
        return Ok(());
    }
    Err(format!("No raster app icon found in {}", package_path.display()))
}

/// Render a 100% native NeoDesk `.desktop` launcher for an installed Android app with zero internal runtime branding.
#[must_use]
pub fn render_native_desktop_entry(app_name: &str, package_name: &str, icon_path: Option<&Path>) -> String {
    render_native_desktop_entry_with_wm_class(app_name, package_name, package_name, icon_path)
}

/// Render a 100% native NeoDesk `.desktop` launcher bound to an explicit compositor `StartupWMClass`
/// (such as the signer- and install-generation-bound `wp_security_context_v1` app ID).
#[must_use]
pub fn render_native_desktop_entry_with_wm_class(
    app_name: &str,
    package_name: &str,
    startup_wm_class: &str,
    icon_path: Option<&Path>,
) -> String {
    let safe_name = app_name.replace(['\r', '\n'], " ").trim().to_owned();
    let safe_wm_class = startup_wm_class.replace(['\r', '\n'], "").trim().to_owned();
    let wm_class = if safe_wm_class.is_empty() { package_name } else { safe_wm_class.as_str() };
    let icon = icon_path.map_or_else(|| "application-x-executable".to_owned(), |p| p.to_string_lossy().into_owned());
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={safe_name}\n\
         Comment={safe_name}\n\
         Exec=neodesk-compat --launch-android {package_name}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=Application;\n\
         StartupWMClass={wm_class}\n\
         X-NeoDesk-Compat-Platform=android\n\
         X-NeoDesk-Compat-Package={package_name}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid UTF-8 AXML binary blob containing `<manifest package=... versionName=... versionCode=...>`
    /// and `<uses-sdk minSdkVersion=... targetSdkVersion=...>`, `<application label=...>`.
    fn synthetic_axml() -> Vec<u8> {
        let strings = [
            "package",
            "versionName",
            "versionCode",
            "minSdkVersion",
            "targetSdkVersion",
            "label",
            "manifest",
            "uses-sdk",
            "application",
            "com.neodesk.demo",
            "2.4.1",
            "Demo App",
        ];
        // Build UTF-8 string pool chunk.
        let mut pool_data = Vec::new();
        let mut offsets = Vec::new();
        for s in strings {
            offsets.push(u32::try_from(pool_data.len()).unwrap());
            let b = s.as_bytes();
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.extend_from_slice(b);
            pool_data.push(0);
        }
        while !pool_data.len().is_multiple_of(4) {
            pool_data.push(0);
        }
        let strings_start = 28 + offsets.len() * 4;
        let pool_size = strings_start + pool_data.len();
        let mut pool = Vec::new();
        pool.extend_from_slice(&RES_STRING_POOL_TYPE.to_le_bytes());
        pool.extend_from_slice(&28_u16.to_le_bytes());
        pool.extend_from_slice(&u32::try_from(pool_size).unwrap().to_le_bytes());
        pool.extend_from_slice(&u32::try_from(strings.len()).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes()); // styleCount
        pool.extend_from_slice(&STRING_POOL_UTF8_FLAG.to_le_bytes());
        pool.extend_from_slice(&u32::try_from(strings_start).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes()); // stylesStart
        for o in offsets {
            pool.extend_from_slice(&o.to_le_bytes());
        }
        pool.extend_from_slice(&pool_data);

        // Resource map chunk matching indices 0..6.
        let res_ids = [0_u32, ATTR_VERSION_NAME, ATTR_VERSION_CODE, ATTR_MIN_SDK, ATTR_TARGET_SDK, ATTR_LABEL];
        let mut rmap = Vec::new();
        rmap.extend_from_slice(&RES_XML_RESOURCE_MAP_TYPE.to_le_bytes());
        rmap.extend_from_slice(&8_u16.to_le_bytes());
        rmap.extend_from_slice(&u32::try_from(8 + res_ids.len() * 4).unwrap().to_le_bytes());
        for id in res_ids {
            rmap.extend_from_slice(&id.to_le_bytes());
        }

        let make_start_elem = |name_idx: u32, attrs: &[(u32, u32, u8, u32)]| -> Vec<u8> {
            let chunk_size = 36 + attrs.len() * 20;
            let mut c = Vec::new();
            c.extend_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
            c.extend_from_slice(&16_u16.to_le_bytes());
            c.extend_from_slice(&u32::try_from(chunk_size).unwrap().to_le_bytes());
            c.extend_from_slice(&1_u32.to_le_bytes()); // line
            c.extend_from_slice(&u32::MAX.to_le_bytes()); // comment
            c.extend_from_slice(&u32::MAX.to_le_bytes()); // ns
            c.extend_from_slice(&name_idx.to_le_bytes());
            c.extend_from_slice(&20_u16.to_le_bytes()); // attrStart
            c.extend_from_slice(&20_u16.to_le_bytes()); // attrSize
            c.extend_from_slice(&u16::try_from(attrs.len()).unwrap().to_le_bytes());
            c.extend_from_slice(&0_u16.to_le_bytes());
            c.extend_from_slice(&0_u16.to_le_bytes());
            c.extend_from_slice(&0_u16.to_le_bytes());
            for &(aname, raw, vtype, vdata) in attrs {
                c.extend_from_slice(&u32::MAX.to_le_bytes());
                c.extend_from_slice(&aname.to_le_bytes());
                c.extend_from_slice(&raw.to_le_bytes());
                c.extend_from_slice(&8_u16.to_le_bytes());
                c.push(0);
                c.push(vtype);
                c.extend_from_slice(&vdata.to_le_bytes());
            }
            c
        };

        let e1 =
            make_start_elem(6, &[(0, 9, TYPE_STRING, 9), (1, 10, TYPE_STRING, 10), (2, u32::MAX, TYPE_INT_DEC, 42)]);
        let e2 = make_start_elem(7, &[(3, u32::MAX, TYPE_INT_DEC, 26), (4, u32::MAX, TYPE_INT_DEC, 34)]);
        let e3 = make_start_elem(8, &[(5, 11, TYPE_STRING, 11)]);

        let total_size = 8 + pool.len() + rmap.len() + e1.len() + e2.len() + e3.len();
        let mut out = Vec::with_capacity(total_size);
        out.extend_from_slice(&RES_XML_TYPE.to_le_bytes());
        out.extend_from_slice(&8_u16.to_le_bytes());
        out.extend_from_slice(&u32::try_from(total_size).unwrap().to_le_bytes());
        out.extend_from_slice(&pool);
        out.extend_from_slice(&rmap);
        out.extend_from_slice(&e1);
        out.extend_from_slice(&e2);
        out.extend_from_slice(&e3);
        out
    }

    #[test]
    fn parses_axml_manifest_fields_cleanly() {
        let parsed = parse_axml(&synthetic_axml());
        assert_eq!(parsed.package_name.as_deref(), Some("com.neodesk.demo"));
        assert_eq!(parsed.version_name.as_deref(), Some("2.4.1"));
        assert_eq!(parsed.version_code, Some(42));
        assert_eq!(parsed.min_sdk, Some(26));
        assert_eq!(parsed.target_sdk, Some(34));
        assert_eq!(parsed.label.as_deref(), Some("Demo App"));
    }

    #[test]
    fn selects_correct_arm_translator_per_cpu_vendor() {
        assert_eq!(
            detect_arm_translator_from_cpuinfo("x86_64", "vendor_id\t: GenuineIntel\n"),
            ArmTranslator::Libhoudini
        );
        assert_eq!(detect_arm_translator_from_cpuinfo("x86_64", "vendor_id\t: AuthenticAMD\n"), ArmTranslator::Libndk);
        assert_eq!(detect_arm_translator_from_cpuinfo("aarch64", ""), ArmTranslator::NativeArm);
    }

    #[test]
    fn validates_package_names_and_renders_native_desktop_entry() {
        assert!(is_valid_package_name("org.videolan.vlc"));
        assert!(is_valid_package_name("com.supercell.clashroyale"));
        assert!(!is_valid_package_name("../evil"));
        assert!(!is_valid_package_name("singleword"));
        assert!(!is_valid_package_name("com.bad;rm"));

        let desktop = render_native_desktop_entry("Spotify", "com.spotify.music", Some(Path::new("/tmp/spotify.png")));
        assert!(desktop.contains("Name=Spotify"));
        assert!(desktop.contains("Exec=neodesk-compat --launch-android com.spotify.music"));
        assert!(desktop.contains("StartupWMClass=com.spotify.music"));
        assert!(!desktop.to_ascii_lowercase().contains("waydroid"));
        assert!(!desktop.contains("Android"));
    }

    fn build_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in files {
            let local_off = u32::try_from(out.len()).unwrap();
            let name_bytes = name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).unwrap();
            let data_len = u32::try_from(data.len()).unwrap();
            // Local file header (method 0 = stored)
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

            // Central directory header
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
        // End of central directory record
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

    #[test]
    fn inspects_synthetic_apk_and_xapk_and_extracts_best_icon() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let axml = synthetic_axml();
        let png_bytes = b"\x89PNG\r\n\x1a\nDEMOICON";

        let apk_path = tmp.path().join("DemoApp_2.4.1_arm64-v8a.apk");
        let apk_zip = build_stored_zip(&[
            ("AndroidManifest.xml", &axml),
            ("lib/arm64-v8a/libdemo.so", b"ELF"),
            ("res/mipmap-mdpi/ic_launcher.png", b"low"),
            ("res/mipmap-xxxhdpi/ic_launcher_round.png", png_bytes),
            ("res/mipmap-xxxhdpi/ic_launcher_background.png", b"bg"),
        ]);
        fs::write(&apk_path, apk_zip).unwrap();

        let info = inspect_package(&apk_path).expect("inspect apk");
        assert_eq!(info.kind, AndroidPackageKind::Apk);
        assert_eq!(info.package_name, "com.neodesk.demo");
        assert_eq!(info.app_name, "Demo App");
        assert_eq!(info.version_name.as_deref(), Some("2.4.1"));
        assert_eq!(info.version_code, Some(42));
        assert!(info.needs_arm_translation);
        assert_eq!(info.icon_entry.as_deref(), Some("res/mipmap-xxxhdpi/ic_launcher_round.png"));

        let out_icon = tmp.path().join("icons/demo.png");
        extract_package_icon(&apk_path, &out_icon).expect("extract icon");
        assert_eq!(fs::read(&out_icon).unwrap(), png_bytes);

        let xapk_path = tmp.path().join("BundleApp.xapk");
        let xapk_zip = build_stored_zip(&[
            (
                "manifest.json",
                br#"{"package_name":"com.demo.game","name":"Bundle Game","version_name":"3.0","version_code":"30","min_sdk_version":"24","target_sdk_version":"34"}"#,
            ),
            ("config.arm64_v8a.apk", b"split"),
            ("Android/obb/com.demo.game/main.30.com.demo.game.obb", b"obb"),
            ("icon.png", png_bytes),
        ]);
        fs::write(&xapk_path, xapk_zip).unwrap();
        let xinfo = inspect_package(&xapk_path).expect("inspect xapk");
        assert_eq!(xinfo.kind, AndroidPackageKind::Xapk);
        assert_eq!(xinfo.package_name, "com.demo.game");
        assert_eq!(xinfo.app_name, "Bundle Game");
        assert_eq!(xinfo.split_apks, vec!["config.arm64_v8a.apk"]);
        assert_eq!(xinfo.obb_files.len(), 1);
        assert_eq!(xinfo.icon_entry.as_deref(), Some("icon.png"));

        assert!(inspect_package(&tmp.path().join("readme.txt")).is_err());
        assert_eq!(humanize_app_name("com.example.cool", Path::new("123.apk")), "Cool");
    }

    #[test]
    fn resolves_arsc_string_resource_for_application_label() {
        // Build a minimal RES_TABLE_TYPE (`resources.arsc`) with string pool ["ignored", "Tasks"]
        // and package 0x7f, type 0x0b, entry 1 pointing to global string 1 ("Tasks").
        let strings = ["ignored", "Tasks"];
        let mut pool_data = Vec::new();
        let mut offsets = Vec::new();
        for s in strings {
            offsets.push(u32::try_from(pool_data.len()).unwrap());
            let b = s.as_bytes();
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.push(u8::try_from(b.len()).unwrap());
            pool_data.extend_from_slice(b);
            pool_data.push(0);
        }
        while !pool_data.len().is_multiple_of(4) {
            pool_data.push(0);
        }
        let strings_start = 28 + offsets.len() * 4;
        let pool_size = strings_start + pool_data.len();
        let mut pool = Vec::new();
        pool.extend_from_slice(&RES_STRING_POOL_TYPE.to_le_bytes());
        pool.extend_from_slice(&28_u16.to_le_bytes());
        pool.extend_from_slice(&u32::try_from(pool_size).unwrap().to_le_bytes());
        pool.extend_from_slice(&u32::try_from(strings.len()).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes());
        pool.extend_from_slice(&STRING_POOL_UTF8_FLAG.to_le_bytes());
        pool.extend_from_slice(&u32::try_from(strings_start).unwrap().to_le_bytes());
        pool.extend_from_slice(&0_u32.to_le_bytes());
        for o in offsets {
            pool.extend_from_slice(&o.to_le_bytes());
        }
        pool.extend_from_slice(&pool_data);

        // ResTable_type chunk: header(20) + config(16) = 36, 2 entry offsets (8), 1 entry (16).
        let mut tchunk = Vec::new();
        let thdr: u16 = 36;
        let entries_start: u32 = u32::from(thdr) + 8;
        let tsize: u32 = entries_start + 16;
        tchunk.extend_from_slice(&RES_TABLE_TYPE_TYPE.to_le_bytes());
        tchunk.extend_from_slice(&thdr.to_le_bytes());
        tchunk.extend_from_slice(&tsize.to_le_bytes());
        tchunk.push(0x0b); // type id
        tchunk.push(0); // standard flags
        tchunk.extend_from_slice(&0_u16.to_le_bytes());
        tchunk.extend_from_slice(&2_u32.to_le_bytes()); // entryCount
        tchunk.extend_from_slice(&entries_start.to_le_bytes());
        // ResTable_config (16 bytes, all zero = default config)
        tchunk.extend_from_slice(&16_u32.to_le_bytes());
        tchunk.extend_from_slice(&[0_u8; 12]);
        // Offsets: entry 0 = NO_ENTRY, entry 1 = 0
        tchunk.extend_from_slice(&u32::MAX.to_le_bytes());
        tchunk.extend_from_slice(&0_u32.to_le_bytes());
        // Entry 1: ResTable_entry (size=8, flags=0, key=0) + Res_value (size=8, 0, TYPE_STRING, data=1)
        tchunk.extend_from_slice(&8_u16.to_le_bytes());
        tchunk.extend_from_slice(&0_u16.to_le_bytes());
        tchunk.extend_from_slice(&0_u32.to_le_bytes());
        tchunk.extend_from_slice(&8_u16.to_le_bytes());
        tchunk.push(0);
        tchunk.push(TYPE_STRING);
        tchunk.extend_from_slice(&1_u32.to_le_bytes());

        // ResTable_package header (288 bytes) + tchunk
        let pkg_hdr: u16 = 288;
        let pkg_size: u32 = u32::from(pkg_hdr) + u32::try_from(tchunk.len()).unwrap();
        let mut pkg = Vec::new();
        pkg.extend_from_slice(&RES_TABLE_PACKAGE_TYPE.to_le_bytes());
        pkg.extend_from_slice(&pkg_hdr.to_le_bytes());
        pkg.extend_from_slice(&pkg_size.to_le_bytes());
        pkg.extend_from_slice(&0x7f_u32.to_le_bytes());
        pkg.resize(usize::from(pkg_hdr), 0);
        pkg.extend_from_slice(&tchunk);

        // ResTable_header (12 bytes) + pool + pkg
        let total = 12 + pool.len() + pkg.len();
        let mut arsc = Vec::with_capacity(total);
        arsc.extend_from_slice(&RES_TABLE_TYPE.to_le_bytes());
        arsc.extend_from_slice(&12_u16.to_le_bytes());
        arsc.extend_from_slice(&u32::try_from(total).unwrap().to_le_bytes());
        arsc.extend_from_slice(&1_u32.to_le_bytes());
        arsc.extend_from_slice(&pool);
        arsc.extend_from_slice(&pkg);

        assert_eq!(resolve_arsc_string(&arsc, 0x7f0b_0001).as_deref(), Some("Tasks"));
        assert_eq!(resolve_arsc_string(&arsc, 0x7f0b_0000), None);
    }

    #[test]
    fn portal_app_id_namespaces_and_signer_binds_android_apps() {
        let sig_a = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sig_b = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let id_a = format_android_portal_app_id("org.mozilla.firefox", Some(sig_a), None).expect("signed id");
        let id_b = format_android_portal_app_id("org.mozilla.firefox", Some(sig_b), None).expect("other signer id");
        let id_u = format_android_portal_app_id("org.mozilla.firefox", None, Some(sig_a)).expect("unsigned id");

        assert!(id_a.starts_with(ANDROID_PORTAL_APP_ID_PREFIX));
        assert_ne!(id_a, "org.mozilla.firefox", "must never reuse a raw Flatpak app ID");
        assert_ne!(id_a, id_b, "different signers must get distinct portal identities");
        assert_ne!(id_a, id_u, "unsigned APK must never share a signed app's portal identity");
        assert!(id_a.len() <= 255);
        assert!(id_a.split('.').all(|seg| {
            !seg.is_empty()
                && seg.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }));

        // Worst-case 200-char valid package name still fits strictly inside D-Bus's 255-byte limit.
        let long_pkg = format!("com.{}", "a".repeat(196));
        assert!(is_valid_package_name(&long_pkg));
        let long_id = format_android_portal_app_id(&long_pkg, Some(sig_a), None).expect("max-length id");
        assert!(long_id.len() <= 255);

        assert!(format_android_portal_app_id("../evil", Some(sig_a), None).is_err());
        assert!(format_android_portal_app_id("com.example.app", None, None).is_err());
        assert!(format_android_portal_app_id("com.example.app", Some("short"), None).is_err());

        let gen_1 = "11111111111111111111111111111111";
        let gen_2 = "22222222222222222222222222222222";
        let first_digest = derive_install_portal_digest(sig_a, gen_1).expect("digest a1");
        let reinstalled_digest = derive_install_portal_digest(sig_a, gen_2).expect("digest a2");
        let rotated_digest = derive_install_portal_digest(sig_b, gen_1).expect("digest b1");
        assert_ne!(first_digest, reinstalled_digest, "reinstall with new generation must get distinct portal digest");
        assert_ne!(first_digest, rotated_digest, "rotated or distinct current signer must get distinct portal digest");
        assert!(derive_install_portal_digest("short", gen_1).is_err());
        assert!(derive_install_portal_digest(sig_a, "short").is_err());

        assert_eq!(AndroidMediaFolder::parse("pictures"), Some(AndroidMediaFolder::Pictures));
        assert_eq!(AndroidMediaFolder::parse("PHOTOS"), Some(AndroidMediaFolder::Pictures));
        assert_eq!(AndroidMediaFolder::parse("music"), Some(AndroidMediaFolder::Music));
        assert_eq!(AndroidMediaFolder::parse("Audio"), Some(AndroidMediaFolder::Music));
        assert_eq!(AndroidMediaFolder::parse("videos"), Some(AndroidMediaFolder::Videos));
        assert_eq!(AndroidMediaFolder::parse("microphone"), Some(AndroidMediaFolder::Microphone));
        assert_eq!(AndroidMediaFolder::parse("MIC"), Some(AndroidMediaFolder::Microphone));
        assert_eq!(AndroidMediaFolder::parse("documents"), None);
    }

    #[test]
    fn extract_zip_entry_bounded_enforces_streaming_size_limit() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let payload_path = tmp.path().join("AndroidManifest.xml");
        fs::write(&payload_path, vec![0_u8; 512 * 1024]).expect("write compressible payload");
        let zip_path = tmp.path().join("bomb.apk");
        let st = Command::new("/usr/bin/bsdtar")
            .args(["--format", "zip", "-cf"])
            .arg(&zip_path)
            .arg("-C")
            .arg(tmp.path())
            .arg("AndroidManifest.xml")
            .status()
            .expect("create zip");
        assert!(st.success());

        // Compressed archive is tiny (~1 KiB), yet expands to 512 KiB; streaming cap must kill bsdtar.
        let err = extract_zip_entry_bounded(&zip_path, "AndroidManifest.xml", 4096)
            .expect_err("oversized compressed entry must fail");
        assert!(err.contains("exceeds maximum allowed size"), "unexpected error: {err}");

        let entries = list_zip_entries(&zip_path).expect("list entries");
        let names = list_zip_entry_names(&zip_path).expect("list entry names");
        assert_eq!(names, vec!["AndroidManifest.xml".to_owned()]);
        let manifest_entry = entries.iter().find(|e| e.name == "AndroidManifest.xml").expect("manifest entry");
        assert_eq!(read_zip_entry_bytes(&zip_path, manifest_entry, 4096), None);

        // Within limit extracts the full 512 KiB cleanly; missing entry returns Err.
        let ok = extract_zip_entry_bounded(&zip_path, "AndroidManifest.xml", 512 * 1024).expect("within cap");
        assert_eq!(ok.len(), 512 * 1024);
        assert!(extract_zip_entry_bounded(&zip_path, "missing.xml", 4096).is_err());
    }

    #[test]
    fn humanize_app_name_never_leaks_reverse_dns_package_ids() {
        assert_eq!(
            humanize_app_name("org.mozilla.fennec_fdroid", Path::new("/tmp/org.mozilla.fennec_fdroid_1350020.apk")),
            "Fennec"
        );
        assert_eq!(
            humanize_app_name("org.supertuxkart.stk", Path::new("/tmp/org.supertuxkart.stk_1500.apk")),
            "Supertuxkart"
        );
        assert_eq!(
            humanize_app_name("com.example.cool_notes", Path::new("/tmp/Cool Notes-1.2-arm64.apk")),
            "Cool Notes"
        );
    }
}
