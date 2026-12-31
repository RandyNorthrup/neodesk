// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust macOS application bundle (`.app`), disk image (`.dmg`), installer package (`.pkg`),
//! and `.zip` archive inspector, XML + binary `Info.plist` parser, Mach-O / Universal Fat
//! architecture detector, `.icns` PNG icon extractor, clean launch-environment sanitizer, and
//! zero-jargon `.desktop` entry generator (`#185`).
//!
//! Zero external parser crates and zero `unsafe` code (`unsafe_code = "deny"`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const ICNS_MAGIC: [u8; 4] = *b"icns";
const BPLIST_MAGIC: &[u8; 8] = b"bplist00";

const MH_MAGIC: u32 = 0xfeed_face;
const MH_CIGAM: u32 = 0xcefa_edfe;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_CIGAM_64: u32 = 0xcffa_edfe;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_CIGAM: u32 = 0xbeba_feca;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
const FAT_CIGAM_64: u32 = 0xbfba_feca;

const CPU_TYPE_I386: u32 = 0x0000_0007;
const CPU_TYPE_X86_64: u32 = 0x0100_0007;
const CPU_TYPE_ARM: u32 = 0x0000_000c;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_TYPE_POWERPC: u32 = 0x0000_0012;
const CPU_TYPE_POWERPC64: u32 = 0x0100_0012;

const LC_LOAD_DYLIB: u32 = 0x0000_000c;
const LC_RPATH: u32 = 0x8000_001c;
const LC_REEXPORT_DYLIB: u32 = 0x8000_001f;
const LC_LOAD_UPWARD_DYLIB: u32 = 0x8000_0023;
const MAX_MACHO_HEADER_READ: usize = 4 * 1024 * 1024;
const MAX_BUNDLE_BINARY_SCAN: usize = 64;

const MAX_PLIST_BYTES: usize = 8 * 1024 * 1024;
const MAX_PLIST_DEPTH: usize = 64;
const MAX_PLIST_OBJECTS: usize = 65_536;
const MAX_STEAM_RELAUNCHES: u32 = 3;

/// Linux toolkit and dynamic-loader environment variables that must NEVER be forwarded into
/// macOS applications (`#185` point 1: e.g. `QT_QPA_PLATFORM=wayland;xcb` crashes macOS Qt apps
/// such as `KeePassXC` because they try to load Linux QPA plugins).
pub const STRIPPED_LINUX_TOOLKIT_ENV: &[&str] = &[
    "CLUTTER_BACKEND",
    "ECORE_EVAS_ENGINE",
    "ELECTRON_OZONE_PLATFORM_HINT",
    "GDK_BACKEND",
    "GI_TYPELIB_PATH",
    "GSETTINGS_SCHEMA_DIR",
    "GTK3_MODULES",
    "GTK_IM_MODULE",
    "GTK_MODULES",
    "GTK_THEME",
    "GTK_USE_PORTAL",
    "LD_AUDIT",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
    "MOZ_ENABLE_WAYLAND",
    "QT_AUTO_SCREEN_SCALE_FACTOR",
    "QT_IM_MODULE",
    "QT_PLUGIN_PATH",
    "QT_QPA_PLATFORM",
    "QT_QPA_PLATFORMTHEME",
    "QT_SCALE_FACTOR",
    "QT_SCREEN_SCALE_FACTORS",
    "QT_STYLE_OVERRIDE",
    "SDL_VIDEODRIVER",
    "XMODIFIERS",
];

/// Supported macOS application container formats handled natively by NeoDesk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacPackageKind {
    /// Extracted `.app` application bundle directory.
    AppBundle,
    /// Apple Disk Image (`.dmg`).
    Dmg,
    /// Apple XAR installer package (`.pkg`).
    Pkg,
    /// `.zip` archive containing one or more `.app` bundles.
    Zip,
}

impl MacPackageKind {
    /// Detect macOS package kind from file extension (case-insensitive).
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("app") {
            Some(Self::AppBundle)
        } else if ext.eq_ignore_ascii_case("dmg") {
            Some(Self::Dmg)
        } else if ext.eq_ignore_ascii_case("pkg") {
            Some(Self::Pkg)
        } else if ext.eq_ignore_ascii_case("zip") {
            Some(Self::Zip)
        } else {
            None
        }
    }
}

/// CPU architectures found inside a Mach-O or Universal Fat binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacArch {
    /// 64-bit Intel (`x86_64`).
    X86_64,
    /// 64-bit Apple Silicon / ARM (`arm64`).
    Arm64,
    /// 32-bit Intel (`i386`).
    I386,
    /// 32-bit ARM (`arm`).
    Arm,
    /// 32-bit PowerPC (`ppc`).
    PowerPc,
    /// 64-bit PowerPC (`ppc64`).
    PowerPc64,
}

impl MacArch {
    /// Canonical lowercase label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
            Self::I386 => "i386",
            Self::Arm => "arm",
            Self::PowerPc => "ppc",
            Self::PowerPc64 => "ppc64",
        }
    }

    const fn from_cpu_type(cpu_type: u32) -> Option<Self> {
        match cpu_type {
            CPU_TYPE_X86_64 => Some(Self::X86_64),
            CPU_TYPE_ARM64 => Some(Self::Arm64),
            CPU_TYPE_I386 => Some(Self::I386),
            CPU_TYPE_ARM => Some(Self::Arm),
            CPU_TYPE_POWERPC => Some(Self::PowerPc),
            CPU_TYPE_POWERPC64 => Some(Self::PowerPc64),
            _ => None,
        }
    }
}

/// Architecture inspection result for a Mach-O executable.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MachOInfo {
    /// Architectures present in the binary (Universal binaries list multiple slices).
    pub archs: BTreeSet<MacArch>,
    /// Whether this binary is a Universal Fat container.
    pub is_universal: bool,
}

impl MachOInfo {
    /// Whether this executable contains an architecture runnable on the given Linux host (`std::env::consts::ARCH`).
    #[must_use]
    pub fn is_runnable_on(&self, host_arch: &str) -> bool {
        if self.archs.is_empty() {
            return true;
        }
        match host_arch {
            "x86_64" => self.archs.contains(&MacArch::X86_64) || self.archs.contains(&MacArch::I386),
            "aarch64" => self.archs.contains(&MacArch::Arm64) || self.archs.contains(&MacArch::X86_64),
            _ => false,
        }
    }

    /// True when the executable only ships an Apple Silicon (`arm64`) slice and cannot run on `x86_64`.
    #[must_use]
    pub fn is_apple_silicon_only(&self) -> bool {
        !self.archs.is_empty() && self.archs.iter().all(|a| *a == MacArch::Arm64)
    }
}

/// Decoded Apple Property List (`Info.plist`) value.
#[derive(Debug, Clone, PartialEq)]
pub enum PlistValue {
    /// String (`<string>` / ASCII or UTF-16BE bplist string).
    String(String),
    /// Boolean (`<true/>` / `<false/>`).
    Bool(bool),
    /// Signed 64-bit integer (`<integer>`).
    Integer(i64),
    /// Floating-point number (`<real>`).
    Real(f64),
    /// Raw byte blob (`<data>`).
    Data(Vec<u8>),
    /// Ordered array (`<array>`).
    Array(Vec<Self>),
    /// Key-value dictionary (`<dict>`).
    Dict(BTreeMap<String, Self>),
}

impl PlistValue {
    /// Return dictionary reference if this is a `Dict`.
    #[must_use]
    pub fn as_dict(&self) -> Option<&BTreeMap<String, Self>> {
        match self {
            Self::Dict(map) => Some(map),
            _ => None,
        }
    }

    /// Return array slice if this is an `Array`.
    #[must_use]
    pub fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// Return string reference if this is a `String`.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Look up a string key inside a dictionary value.
    #[must_use]
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.as_dict()?.get(key)?.as_str()
    }
}

/// Metadata extracted from a macOS `.app` bundle (`Contents/Info.plist` + Mach-O executable).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacAppInfo {
    /// Path to the `.app` bundle directory.
    pub bundle_path: PathBuf,
    /// Reverse-DNS bundle identifier (`CFBundleIdentifier`), or derived fallback if omitted.
    pub bundle_id: String,
    /// Human-readable display name (`CFBundleDisplayName` / `CFBundleName` / bundle folder stem).
    pub app_name: String,
    /// Relative executable name inside `Contents/MacOS/` (`CFBundleExecutable`).
    pub executable: String,
    /// User-facing version (`CFBundleShortVersionString` or `CFBundleVersion`).
    pub version: Option<String>,
    /// Build version (`CFBundleVersion`).
    pub build_version: Option<String>,
    /// Icon filename or resource name from `CFBundleIconFile` / `CFBundleIconName`.
    pub icon_name: Option<String>,
    /// Apple application category (`LSApplicationCategoryType`).
    pub apple_category: Option<String>,
    /// Supported document file extensions (lowercase, without leading `.`).
    pub document_extensions: BTreeSet<String>,
    /// Derived freedesktop MIME types for `.desktop` `MimeType=` association.
    pub mime_types: BTreeSet<String>,
    /// Supported URL schemes (e.g. `vscode`, `obsidian`, `steam`).
    pub url_schemes: BTreeSet<String>,
    /// Architectures detected inside `Contents/MacOS/<executable>`.
    pub macho: MachOInfo,
}

impl MacAppInfo {
    /// User-friendly incompatibility explanation when this app cannot run on `host_arch`,
    /// written strictly without translation-layer jargon (Rule R8).
    #[must_use]
    pub fn incompatibility_reason(&self, host_arch: &str) -> Option<String> {
        if self.macho.is_runnable_on(host_arch) {
            return None;
        }
        if self.macho.is_apple_silicon_only() && host_arch == "x86_64" {
            Some(format!(
                "{} is only available for Apple Silicon processors and cannot run on this x86_64 computer.",
                self.app_name
            ))
        } else {
            let archs: Vec<&str> = self.macho.archs.iter().map(|a| a.as_str()).collect();
            Some(format!(
                "{} does not include an executable for this processor ({host_arch}; bundle has {}).",
                self.app_name,
                archs.join(", ")
            ))
        }
    }
}

/// Persistent manifest for an installed macOS application (`$XDG_DATA_HOME/neodesk/compat/macos/apps/<slug>.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledMacApp {
    /// Reverse-DNS bundle identifier (`CFBundleIdentifier`).
    pub bundle_id: String,
    /// Human-readable display name.
    pub app_name: String,
    /// Installed `.app` folder name under `<prefix>/Applications/` (e.g. `KeePassXC.app`).
    pub bundle_dir_name: String,
    /// Executable filename under `Contents/MacOS/`.
    pub executable: String,
    /// Installed version string if declared in `Info.plist`.
    #[serde(default)]
    pub version: Option<String>,
    /// Extracted PNG icon path on disk if available.
    #[serde(default)]
    pub icon_path: Option<PathBuf>,
    /// Freedesktop `.desktop` launcher path.
    pub desktop_entry: PathBuf,
    /// Unix epoch timestamp when installed or updated.
    #[serde(default)]
    pub installed_epoch: u64,
}

impl InstalledMacApp {
    /// Serialize this manifest to TOML and write it atomically to `path`.
    ///
    /// # Errors
    /// Returns an error if serialization or file write fails.
    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string_pretty(self).map_err(|e| format!("Failed to serialize app record: {e}"))?;
        fs::write(path, text).map_err(|e| format!("Failed to save app record: {e}"))
    }

    /// Load an installed macOS application manifest from a TOML file.
    ///
    /// # Errors
    /// Returns an error if the file cannot be read or parsed.
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        toml::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))
    }
}

/// Inspect a Mach-O or Universal Fat binary from raw bytes.
///
/// Recognizes thin 32/64-bit Mach-O headers (little and big endian) and Universal Fat headers
/// (`0xcafebabe` / `0xcafebabf`), disambiguating Java `.class` files whose magic is also
/// `0xcafebabe` by verifying `nfat_arch` is in `1..=64` and fits inside the buffer.
#[must_use]
pub fn inspect_macho_bytes(bytes: &[u8]) -> MachOInfo {
    let mut info = MachOInfo::default();
    if bytes.len() < 8 {
        return info;
    }
    let magic = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    match magic {
        MH_MAGIC | MH_MAGIC_64 => {
            let cpu = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            if let Some(arch) = MacArch::from_cpu_type(cpu) {
                info.archs.insert(arch);
            }
        }
        MH_CIGAM | MH_CIGAM_64 => {
            let cpu = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            if let Some(arch) = MacArch::from_cpu_type(cpu) {
                info.archs.insert(arch);
            }
        }
        FAT_MAGIC | FAT_MAGIC_64 => {
            let entry_size = if magic == FAT_MAGIC { 20usize } else { 32usize };
            let nfat = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
            if (1..=64).contains(&nfat) && bytes.len() >= 8 + nfat * entry_size {
                info.is_universal = true;
                for i in 0..nfat {
                    let off = 8 + i * entry_size;
                    let cpu = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
                    if let Some(arch) = MacArch::from_cpu_type(cpu) {
                        info.archs.insert(arch);
                    }
                }
            }
        }
        FAT_CIGAM | FAT_CIGAM_64 => {
            let entry_size = if magic == FAT_CIGAM { 20usize } else { 32usize };
            let nfat = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
            if (1..=64).contains(&nfat) && bytes.len() >= 8 + nfat * entry_size {
                info.is_universal = true;
                for i in 0..nfat {
                    let off = 8 + i * entry_size;
                    let cpu = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
                    if let Some(arch) = MacArch::from_cpu_type(cpu) {
                        info.archs.insert(arch);
                    }
                }
            }
        }
        _ => {}
    }
    info
}

/// Inspect a Mach-O or Universal Fat binary on disk (reads at most 4 KiB header).
#[must_use]
pub fn inspect_macho(path: &Path) -> MachOInfo {
    let Ok(mut file) = File::open(path) else {
        return MachOInfo::default();
    };
    let mut buf = [0u8; 4096];
    let n = file.read(&mut buf).unwrap_or(0);
    inspect_macho_bytes(&buf[..n])
}

/// Required dynamic libraries and `@rpath` search directories parsed from a Mach-O binary's load commands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MachOLoadCommands {
    /// Required libraries (`LC_LOAD_DYLIB`, `LC_REEXPORT_DYLIB`, `LC_LOAD_UPWARD_DYLIB`).
    /// Weak (`LC_LOAD_WEAK_DYLIB`) and lazy (`LC_LAZY_LOAD_DYLIB`) libraries are intentionally omitted.
    pub required_dylibs: Vec<String>,
    /// Run-path search entries (`LC_RPATH`).
    pub rpaths: Vec<String>,
}

fn read_u32(bytes: &[u8], off: usize, big_endian: bool) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(if big_endian { u32::from_be_bytes(slice) } else { u32::from_le_bytes(slice) })
}

fn read_u64(bytes: &[u8], off: usize, big_endian: bool) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(if big_endian { u64::from_be_bytes(slice) } else { u64::from_le_bytes(slice) })
}

fn preferred_cpu_types(host_arch: &str) -> &'static [u32] {
    match host_arch {
        "x86_64" => &[CPU_TYPE_X86_64, CPU_TYPE_I386],
        "aarch64" => &[CPU_TYPE_ARM64, CPU_TYPE_X86_64],
        _ => &[],
    }
}

/// Locate the byte `(offset, size)` of the Mach-O slice inside a Universal Fat header that matches `host_arch`.
fn select_fat_slice(header: &[u8], host_arch: &str) -> Option<(u64, u64)> {
    let magic = read_u32(header, 0, true)?;
    let (big_endian, is_64) = match magic {
        FAT_MAGIC => (true, false),
        FAT_MAGIC_64 => (true, true),
        FAT_CIGAM => (false, false),
        FAT_CIGAM_64 => (false, true),
        _ => return None,
    };
    let nfat = read_u32(header, 4, big_endian)? as usize;
    let entry_size = if is_64 { 32usize } else { 20usize };
    if !(1..=64).contains(&nfat) || header.len() < 8 + nfat * entry_size {
        return None;
    }
    let mut slices = Vec::with_capacity(nfat);
    for i in 0..nfat {
        let off = 8 + i * entry_size;
        let cpu = read_u32(header, off, big_endian)?;
        let (slice_off, slice_size) = if is_64 {
            (read_u64(header, off + 8, big_endian)?, read_u64(header, off + 16, big_endian)?)
        } else {
            (u64::from(read_u32(header, off + 8, big_endian)?), u64::from(read_u32(header, off + 12, big_endian)?))
        };
        slices.push((cpu, slice_off, slice_size));
    }
    for &wanted_cpu in preferred_cpu_types(host_arch) {
        if let Some(&(_, slice_off, slice_size)) = slices.iter().find(|(cpu, _, _)| *cpu == wanted_cpu) {
            return Some((slice_off, slice_size));
        }
    }
    slices.first().map(|&(_, slice_off, slice_size)| (slice_off, slice_size))
}

fn parse_thin_macho_load_commands(bytes: &[u8]) -> MachOLoadCommands {
    let mut out = MachOLoadCommands::default();
    let Some(magic) = read_u32(bytes, 0, true) else {
        return out;
    };
    let (big_endian, header_len) = match magic {
        MH_MAGIC => (true, 28usize),
        MH_MAGIC_64 => (true, 32usize),
        MH_CIGAM => (false, 28usize),
        MH_CIGAM_64 => (false, 32usize),
        _ => return out,
    };
    if bytes.len() < header_len {
        return out;
    }
    let ncmds = read_u32(bytes, 16, big_endian).unwrap_or(0) as usize;
    let sizeofcmds = read_u32(bytes, 20, big_endian).unwrap_or(0) as usize;
    let end = header_len.saturating_add(sizeofcmds).min(bytes.len());

    let mut cursor = header_len;
    for _ in 0..ncmds {
        if cursor.saturating_add(8) > end {
            break;
        }
        let Some(cmd) = read_u32(bytes, cursor, big_endian) else { break };
        let Some(cmdsize_u32) = read_u32(bytes, cursor + 4, big_endian) else { break };
        let cmdsize = cmdsize_u32 as usize;
        if cmdsize < 8 || cursor.saturating_add(cmdsize) > end {
            break;
        }
        if matches!(cmd, LC_LOAD_DYLIB | LC_REEXPORT_DYLIB | LC_LOAD_UPWARD_DYLIB | LC_RPATH)
            && cmdsize >= 12
            && let Some(str_off_u32) = read_u32(bytes, cursor + 8, big_endian)
        {
            let str_off = str_off_u32 as usize;
            if str_off >= 12 && str_off < cmdsize {
                let raw = &bytes[cursor + str_off..cursor + cmdsize];
                let nul_len = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                if let Ok(text) = std::str::from_utf8(&raw[..nul_len]) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if cmd == LC_RPATH {
                            out.rpaths.push(trimmed.to_owned());
                        } else {
                            out.required_dylibs.push(trimmed.to_owned());
                        }
                    }
                }
            }
        }
        cursor = cursor.saturating_add(cmdsize);
    }
    out
}

/// Parse required Mach-O dynamic libraries (`LC_LOAD_DYLIB`, `LC_REEXPORT_DYLIB`, `LC_LOAD_UPWARD_DYLIB`)
/// and `@rpath` entries from an in-memory Mach-O or Universal Fat binary for `host_arch`.
#[must_use]
pub fn inspect_macho_required_dylibs_bytes(bytes: &[u8], host_arch: &str) -> MachOLoadCommands {
    if let Some((slice_off, slice_size)) = select_fat_slice(bytes, host_arch) {
        let Ok(start) = usize::try_from(slice_off) else {
            return MachOLoadCommands::default();
        };
        let end = usize::try_from(slice_off.saturating_add(slice_size)).map_or(bytes.len(), |e| e.min(bytes.len()));
        if start < end {
            return parse_thin_macho_load_commands(&bytes[start..end]);
        }
        return MachOLoadCommands::default();
    }
    parse_thin_macho_load_commands(bytes)
}

/// Parse required Mach-O dynamic libraries and `@rpath` entries from a binary on disk for `host_arch`.
#[must_use]
pub fn inspect_macho_required_dylibs(path: &Path, host_arch: &str) -> MachOLoadCommands {
    let Ok(mut file) = File::open(path) else {
        return MachOLoadCommands::default();
    };
    let mut head = [0u8; 4096];
    let n = file.read(&mut head).unwrap_or(0);
    if n < 8 {
        return MachOLoadCommands::default();
    }
    let slice_offset = select_fat_slice(&head[..n], host_arch).map_or(0u64, |(off, _)| off);
    if file.seek(SeekFrom::Start(slice_offset)).is_err() {
        return MachOLoadCommands::default();
    }
    let mut mh = [0u8; 32];
    if file.read_exact(&mut mh).is_err() {
        return MachOLoadCommands::default();
    }
    let Some(magic) = read_u32(&mh, 0, true) else {
        return MachOLoadCommands::default();
    };
    let (big_endian, header_len) = match magic {
        MH_MAGIC => (true, 28usize),
        MH_MAGIC_64 => (true, 32usize),
        MH_CIGAM => (false, 28usize),
        MH_CIGAM_64 => (false, 32usize),
        _ => return MachOLoadCommands::default(),
    };
    let sizeofcmds = read_u32(&mh, 20, big_endian).unwrap_or(0) as usize;
    let total = header_len.saturating_add(sizeofcmds).min(MAX_MACHO_HEADER_READ);
    if file.seek(SeekFrom::Start(slice_offset)).is_err() {
        return MachOLoadCommands::default();
    }
    let mut buf = vec![0u8; total];
    let mut filled = 0usize;
    while filled < total {
        match file.read(&mut buf[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(read_now) => filled += read_now,
        }
    }
    parse_thin_macho_load_commands(&buf[..filled])
}

/// Turn a macOS system framework or library path into a clean user-facing component name
/// (e.g. `/System/Library/Frameworks/_StoreKit_SwiftUI.framework/Versions/A/_StoreKit_SwiftUI`
/// -> `_StoreKit_SwiftUI`).
#[must_use]
pub fn friendly_macos_library_name(path: &str) -> String {
    for prefix in ["/System/Library/Frameworks/", "/System/Library/PrivateFrameworks/", "/Library/Frameworks/"] {
        if let Some(rest) = path.strip_prefix(prefix)
            && let Some(fw) = rest.split(".framework").next()
            && !fw.is_empty()
        {
            return fw.to_owned();
        }
    }
    let leaf = path.rsplit('/').next().unwrap_or(path);
    leaf.strip_suffix(".dylib").unwrap_or(leaf).to_owned()
}

fn expand_macho_token_path(token_path: &str, exec_dir: &Path, loader_dir: &Path) -> Option<PathBuf> {
    if let Some(rel) = token_path.strip_prefix("@executable_path/") {
        Some(exec_dir.join(rel))
    } else if token_path == "@executable_path" {
        Some(exec_dir.to_path_buf())
    } else if let Some(rel) = token_path.strip_prefix("@loader_path/") {
        Some(loader_dir.join(rel))
    } else if token_path == "@loader_path" {
        Some(loader_dir.to_path_buf())
    } else {
        None
    }
}

fn resolve_bundled_dylib(
    dylib: &str,
    bundle_root: &Path,
    exec_dir: &Path,
    loader_dir: &Path,
    rpaths: &[String],
) -> Option<PathBuf> {
    if let Some(p) = expand_macho_token_path(dylib, exec_dir, loader_dir) {
        return p.exists().then_some(p);
    }
    if let Some(rel) = dylib.strip_prefix("@rpath/") {
        for rp in rpaths {
            if let Some(base) = expand_macho_token_path(rp, exec_dir, loader_dir) {
                let candidate = base.join(rel);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        for fallback in [bundle_root.join("Contents/Frameworks"), exec_dir.to_path_buf()] {
            let candidate = fallback.join(rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Inspect a macOS `.app` bundle's main executable and its bundled frameworks/libraries for
/// required macOS system libraries (`/System/...`, `/usr/lib/...`) missing from `runtime_root`.
///
/// Returns deduplicated, sorted missing system library paths (empty when all required system
/// libraries are present).
#[must_use]
pub fn find_missing_macos_libraries(
    bundle_path: &Path,
    executable: &str,
    host_arch: &str,
    runtime_root: &Path,
) -> Vec<String> {
    let exec_dir = bundle_path.join("Contents/MacOS");
    let main_exec = exec_dir.join(executable);
    if !main_exec.is_file() {
        return Vec::new();
    }
    let canon_bundle = fs::canonicalize(bundle_path).unwrap_or_else(|_| bundle_path.to_path_buf());
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let mut missing = BTreeSet::new();
    let mut inherited_rpaths: Vec<String> = Vec::new();
    queue.push_back(main_exec);

    while let Some(bin_path) = queue.pop_front() {
        if visited.len() >= MAX_BUNDLE_BINARY_SCAN {
            break;
        }
        let canon = fs::canonicalize(&bin_path).unwrap_or_else(|_| bin_path.clone());
        if !visited.insert(canon.clone()) {
            continue;
        }
        let lc = inspect_macho_required_dylibs(&bin_path, host_arch);
        if inherited_rpaths.is_empty() && !lc.rpaths.is_empty() {
            inherited_rpaths.clone_from(&lc.rpaths);
        }
        let mut active_rpaths = lc.rpaths;
        for rp in &inherited_rpaths {
            if !active_rpaths.contains(rp) {
                active_rpaths.push(rp.clone());
            }
        }
        let loader_dir = bin_path.parent().unwrap_or(&exec_dir);
        for dylib in lc.required_dylibs {
            if dylib.starts_with("/System/") || dylib.starts_with("/usr/lib/") {
                let rel = dylib.trim_start_matches('/');
                if !runtime_root.join(rel).exists() {
                    missing.insert(dylib);
                }
            } else if dylib.starts_with('@')
                && let Some(resolved) =
                    resolve_bundled_dylib(&dylib, bundle_path, &exec_dir, loader_dir, &active_rpaths)
                && let Ok(resolved_canon) = fs::canonicalize(&resolved)
                && resolved_canon.starts_with(&canon_bundle)
                && !visited.contains(&resolved_canon)
            {
                queue.push_back(resolved);
            }
        }
    }
    missing.into_iter().collect()
}

/// Format a clear, zero-jargon incompatibility explanation when a macOS app requires system
/// components not yet provided by the runtime (`Rule R8`).
#[must_use]
pub fn missing_libraries_incompatibility_reason(app_name: &str, missing_libs: &[String]) -> Option<String> {
    if missing_libs.is_empty() {
        return None;
    }
    let mut friendly: Vec<String> = Vec::new();
    for lib in missing_libs {
        let name = friendly_macos_library_name(lib);
        if !friendly.contains(&name) {
            friendly.push(name);
        }
    }
    let shown = if friendly.len() > 4 {
        format!("{}, and {} more", friendly[..4].join(", "), friendly.len() - 4)
    } else {
        friendly.join(", ")
    };
    Some(format!(
        "{app_name} cannot run on this computer yet because it requires macOS components that are not available ({shown})."
    ))
}

/// Parse an XML or binary (`bplist00`) Apple Property List.
///
/// # Errors
/// Returns a descriptive error string when the plist is empty, oversized, truncated, or malformed.
pub fn parse_plist(bytes: &[u8]) -> Result<PlistValue, String> {
    if bytes.is_empty() {
        return Err("empty Info.plist".to_owned());
    }
    if bytes.len() > MAX_PLIST_BYTES {
        return Err(format!("Info.plist exceeds {MAX_PLIST_BYTES} bytes"));
    }
    if bytes.len() >= 8 && &bytes[..8] == BPLIST_MAGIC {
        parse_bplist(bytes)
    } else {
        let text = std::str::from_utf8(bytes).map_err(|err| format!("invalid UTF-8 XML plist: {err}"))?;
        parse_xml_plist(text)
    }
}

/// Inspect a macOS `.app` bundle directory (`Contents/Info.plist`, executable architectures, document types).
///
/// # Errors
/// Returns an error if `Contents/Info.plist` is missing, unreadable, malformed, or lacks an executable.
pub fn inspect_app_bundle(bundle_path: &Path) -> Result<MacAppInfo, String> {
    let plist_path = bundle_path.join("Contents/Info.plist");
    let raw = fs::read(&plist_path).map_err(|err| format!("failed to read {}: {err}", plist_path.display()))?;
    let plist = parse_plist(&raw)?;

    let fallback_name = bundle_path.file_stem().and_then(|s| s.to_str()).unwrap_or("Application").to_owned();
    let app_name = plist
        .get_str("CFBundleDisplayName")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| plist.get_str("CFBundleName").filter(|s| !s.trim().is_empty()))
        .map_or(fallback_name, |s| s.trim().to_owned());

    let executable = plist
        .get_str("CFBundleExecutable")
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| find_single_macos_executable(bundle_path))
        .ok_or_else(|| format!("{} has no CFBundleExecutable", plist_path.display()))?;

    let bundle_id = plist
        .get_str("CFBundleIdentifier")
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| format!("local.neodesk.{}", app_slug(&app_name)), |s| s.trim().to_owned());

    let version = plist
        .get_str("CFBundleShortVersionString")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| plist.get_str("CFBundleVersion").filter(|s| !s.trim().is_empty()))
        .map(|s| s.trim().to_owned());
    let build_version = plist.get_str("CFBundleVersion").filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_owned());
    let icon_name = plist
        .get_str("CFBundleIconFile")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| plist.get_str("CFBundleIconName").filter(|s| !s.trim().is_empty()))
        .map(|s| s.trim().to_owned());
    let apple_category =
        plist.get_str("LSApplicationCategoryType").filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_owned());

    let mut document_extensions = BTreeSet::new();
    let mut mime_types = BTreeSet::new();
    if let Some(doc_types) = plist.as_dict().and_then(|d| d.get("CFBundleDocumentTypes")).and_then(PlistValue::as_array)
    {
        for entry in doc_types {
            if let Some(exts) =
                entry.as_dict().and_then(|d| d.get("CFBundleTypeExtensions")).and_then(PlistValue::as_array)
            {
                for ext in exts.iter().filter_map(PlistValue::as_str) {
                    let clean = ext.trim().trim_start_matches('.').to_ascii_lowercase();
                    if !clean.is_empty() && clean != "*" {
                        if let Some(mime) = extension_to_mime(&clean) {
                            mime_types.insert(mime.to_owned());
                        }
                        document_extensions.insert(clean);
                    }
                }
            }
            if let Some(mimes) =
                entry.as_dict().and_then(|d| d.get("CFBundleTypeMIMETypes")).and_then(PlistValue::as_array)
            {
                for mime in mimes.iter().filter_map(PlistValue::as_str) {
                    let clean = mime.trim().to_ascii_lowercase();
                    if clean.contains('/') && !clean.contains('*') && !clean.contains('\n') && !clean.contains(';') {
                        mime_types.insert(clean);
                    }
                }
            }
        }
    }

    let mut url_schemes = BTreeSet::new();
    if let Some(url_types) = plist.as_dict().and_then(|d| d.get("CFBundleURLTypes")).and_then(PlistValue::as_array) {
        for entry in url_types {
            if let Some(schemes) =
                entry.as_dict().and_then(|d| d.get("CFBundleURLSchemes")).and_then(PlistValue::as_array)
            {
                for scheme in schemes.iter().filter_map(PlistValue::as_str) {
                    let clean = scheme.trim().to_ascii_lowercase();
                    if !clean.is_empty()
                        && clean.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
                    {
                        mime_types.insert(format!("x-scheme-handler/{clean}"));
                        url_schemes.insert(clean);
                    }
                }
            }
        }
    }

    let exec_path = bundle_path.join("Contents/MacOS").join(&executable);
    let macho = inspect_macho(&exec_path);

    Ok(MacAppInfo {
        bundle_path: bundle_path.to_path_buf(),
        bundle_id,
        app_name,
        executable,
        version,
        build_version,
        icon_name,
        apple_category,
        document_extensions,
        mime_types,
        url_schemes,
        macho,
    })
}

fn find_single_macos_executable(bundle_path: &Path) -> Option<String> {
    let macos_dir = bundle_path.join("Contents/MacOS");
    let entries: Vec<String> = fs::read_dir(macos_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    if entries.len() == 1 { entries.into_iter().next() } else { None }
}

/// Priority order for PNG icon chunks inside `.icns` containers (highest crisp resolution first).
const PREFERRED_ICNS_PNG_CHUNKS: &[[u8; 4]] =
    &[*b"ic10", *b"ic09", *b"ic14", *b"ic08", *b"ic13", *b"ic07", *b"ic12", *b"icp6", *b"ic11", *b"icp5", *b"icp4"];

/// Extract the highest-resolution PNG image embedded inside an Apple `.icns` container.
///
/// Prefers modern lossless PNG icon chunks (`ic10` 1024px down to `icp4` 16px) and ignores
/// non-PNG JPEG 2000 chunks so the returned bytes are guaranteed valid PNG data ready to write
/// directly into `~/.local/share/neodesk/compat/macos/icons/<slug>.png`.
#[must_use]
pub fn extract_icns_png(icns_bytes: &[u8]) -> Option<Vec<u8>> {
    if icns_bytes.len() < 8 || icns_bytes[..4] != ICNS_MAGIC {
        return None;
    }
    let declared_len = u32::from_be_bytes([icns_bytes[4], icns_bytes[5], icns_bytes[6], icns_bytes[7]]) as usize;
    let limit = declared_len.min(icns_bytes.len());

    let mut best: Option<(usize, &[u8])> = None;
    let mut pos = 8usize;
    while pos + 8 <= limit {
        let kind: [u8; 4] = [icns_bytes[pos], icns_bytes[pos + 1], icns_bytes[pos + 2], icns_bytes[pos + 3]];
        let chunk_len =
            u32::from_be_bytes([icns_bytes[pos + 4], icns_bytes[pos + 5], icns_bytes[pos + 6], icns_bytes[pos + 7]])
                as usize;
        if chunk_len < 8 || pos + chunk_len > limit {
            break;
        }
        let payload = &icns_bytes[pos + 8..pos + chunk_len];
        if payload.len() >= PNG_MAGIC.len() && payload[..PNG_MAGIC.len()] == PNG_MAGIC {
            let rank =
                PREFERRED_ICNS_PNG_CHUNKS.iter().position(|k| *k == kind).unwrap_or(PREFERRED_ICNS_PNG_CHUNKS.len());
            if best.is_none_or(|(best_rank, best_data)| {
                rank < best_rank || (rank == best_rank && payload.len() > best_data.len())
            }) {
                best = Some((rank, payload));
            }
        }
        pos += chunk_len;
    }
    best.map(|(_, data)| data.to_vec())
}

/// Extract the best PNG icon bytes from a macOS `.app` bundle's `Contents/Resources/` directory.
#[must_use]
pub fn extract_bundle_icon_png(bundle_path: &Path, icon_name: Option<&str>) -> Option<Vec<u8>> {
    let resources = bundle_path.join("Contents/Resources");
    let mut candidates = Vec::new();
    if let Some(name) = icon_name {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            candidates.push(resources.join(trimmed));
            if !trimmed.to_ascii_lowercase().ends_with(".icns") {
                candidates.push(resources.join(format!("{trimmed}.icns")));
            }
            if !trimmed.to_ascii_lowercase().ends_with(".png") {
                candidates.push(resources.join(format!("{trimmed}.png")));
            }
        }
    }
    // Fallback: scan Contents/Resources for any `.icns` file.
    if let Ok(entries) = fs::read_dir(&resources) {
        let mut extra: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("icns")))
            .collect();
        extra.sort();
        candidates.extend(extra);
    }

    for path in candidates {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == PNG_MAGIC {
            return Some(bytes);
        }
        if let Some(png) = extract_icns_png(&bytes) {
            return Some(png);
        }
    }
    None
}

/// Build a sanitized environment for launching a macOS program cleanly without Linux toolkit
/// variables (`QT_QPA_PLATFORM`, `GDK_BACKEND`, `GTK_*`, `LD_PRELOAD`, etc.).
#[must_use]
pub fn clean_macos_env<I, K, V>(env_iter: I) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    let mut out = BTreeMap::new();
    for (k, v) in env_iter {
        let key = k.into();
        if STRIPPED_LINUX_TOOLKIT_ENV.iter().any(|blocked| *blocked == key) {
            continue;
        }
        out.insert(key, v.into());
    }
    out
}

/// Return whether an exited macOS app should be automatically restarted (`#185`: Steam exits with
/// code `42` after applying its self-update and expects the OS launcher to re-open it).
#[must_use]
pub fn should_relaunch_on_exit(bundle_id: &str, exit_code: i32, relaunches_done: u32) -> bool {
    if exit_code != 42 || relaunches_done >= MAX_STEAM_RELAUNCHES {
        return false;
    }
    let lower = bundle_id.to_ascii_lowercase();
    lower == "com.valvesoftware.steam" || lower.starts_with("com.valvesoftware.steam.")
}

/// Return `true` when a macOS application exited cleanly or was intentionally ended by a normal
/// termination signal (`SIGHUP=1`, `SIGINT=2`, `SIGKILL=9`, `SIGTERM=15`, or shell-propagated
/// `128 + signal` codes `129`, `130`, `137`, `143`).
///
/// Crash signals (`SIGABRT=6`/`134`, `SIGSEGV=11`/`139`, `SIGBUS=7`/`135`, `SIGILL=4`/`132`,
/// `SIGFPE=8`/`136`) and non-zero error exit codes return `false`.
#[must_use]
pub const fn is_normal_macos_exit(code: Option<i32>, signal: Option<i32>) -> bool {
    if let Some(sig) = signal {
        return matches!(sig, 1 | 2 | 9 | 15);
    }
    matches!(code, Some(0 | 129 | 130 | 137 | 143))
}

/// Format a clean, zero-jargon unexpected-exit message for a macOS application without exposing
/// raw numeric exit codes or signal numbers (Standing Rule R8).
#[must_use]
pub fn format_macos_unexpected_exit(app_name: &str, _code: Option<i32>, _signal: Option<i32>) -> String {
    format!("{app_name} closed unexpectedly.")
}

/// Map a macOS `x-apple.systempreferences:` URI to the closest NeoDesk Settings page identifier
/// (returning `""` for the Settings home page when no specific pane matches).
#[must_use]
pub fn map_macos_system_preferences_uri(uri: &str) -> Option<&'static str> {
    let lower = uri.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("x-apple.systempreferences:")?;
    if rest.contains("accessibility") {
        Some("accessibility")
    } else if rest.contains("display") || rest.contains("monitor") {
        Some("display")
    } else if rest.contains("sound") || rest.contains("audio") {
        Some("sound")
    } else if rest.contains("bluetooth") {
        Some("bluetooth")
    } else if rest.contains("network") || rest.contains("wifi") || rest.contains("wi-fi") {
        Some("network")
    } else if rest.contains("keyboard") || rest.contains("mouse") || rest.contains("trackpad") {
        Some("keyboard")
    } else if rest.contains("notification") {
        Some("notifications")
    } else if rest.contains("battery") || rest.contains("energysaver") || rest.contains("power") {
        Some("power")
    } else if rest.contains("datetime") || rest.contains("dateandtime") {
        Some("datetime")
    } else if rest.contains("print") || rest.contains("scan") {
        Some("printers")
    } else if rest.contains("screensaver") || rest.contains("lock") {
        Some("lock")
    } else if rest.contains("softwareupdate") || rest.contains("update") {
        Some("updates")
    } else if rest.contains("account") || rest.contains("user") || rest.contains("security") || rest.contains("privacy")
    {
        Some("users")
    } else if rest.contains("appearance") || rest.contains("general") || rest.contains("dock") {
        Some("appearance")
    } else {
        Some("")
    }
}

/// Produce a deterministic filesystem-safe lowercase slug for a bundle ID or app name.
#[must_use]
pub fn app_slug(input: &str) -> String {
    let mut slug = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() { "app".to_owned() } else { slug }
}

/// Standard `.desktop` filename for an installed macOS application (zero translation-layer branding).
#[must_use]
pub fn desktop_entry_filename(bundle_id: &str) -> String {
    format!("neodesk-macos-{}.desktop", app_slug(bundle_id))
}

/// Map Apple `LSApplicationCategoryType` to freedesktop `.desktop` `Categories=`.
#[must_use]
pub fn freedesktop_categories(apple_category: Option<&str>) -> &'static str {
    let Some(cat) = apple_category else {
        return "Utility;";
    };
    let lower = cat.to_ascii_lowercase();
    if lower.contains("developer-tools") {
        "Development;"
    } else if lower.contains("games") {
        "Game;"
    } else if lower.contains("graphics-design") || lower.contains("photography") {
        "Graphics;"
    } else if lower.contains("music") || lower.contains("video") || lower.contains("entertainment") {
        "AudioVideo;"
    } else if lower.contains("social-networking") || lower.contains("news") {
        "Network;"
    } else if lower.contains("productivity") || lower.contains("business") || lower.contains("finance") {
        "Office;"
    } else if lower.contains("education") || lower.contains("reference") {
        "Education;"
    } else {
        "Utility;"
    }
}

/// Render a clean, zero-jargon freedesktop `.desktop` entry for an installed macOS application.
#[must_use]
pub fn render_desktop_entry(info: &MacAppInfo, icon_path: Option<&Path>) -> String {
    let name = sanitize_desktop_value(&info.app_name);
    let bundle_id = sanitize_desktop_value(&info.bundle_id);
    let icon = icon_path.map_or_else(|| "application-x-executable".to_owned(), |p| p.display().to_string());
    let categories = freedesktop_categories(info.apple_category.as_deref());
    let exec_arg = shell_single_quote(&info.bundle_id);

    let mut out = String::new();
    let _ = writeln!(out, "[Desktop Entry]");
    let _ = writeln!(out, "Type=Application");
    let _ = writeln!(out, "Name={name}");
    let _ = writeln!(out, "Exec=neodesk-compat --launch-macos {exec_arg} %U");
    let _ = writeln!(out, "Icon={icon}");
    let _ = writeln!(out, "Terminal=false");
    let _ = writeln!(out, "Categories={categories}");
    let mimes: Vec<&str> = info
        .mime_types
        .iter()
        .map(String::as_str)
        .filter(|m| {
            !matches!(
                *m,
                "application/vnd.android.package-archive"
                    | "application/x-apple-diskimage"
                    | "application/x-xar"
                    | "application/x-ms-dos-executable"
                    | "application/x-msi"
            )
        })
        .collect();
    if !mimes.is_empty() {
        let _ = writeln!(out, "MimeType={};", mimes.join(";"));
    }
    let _ = writeln!(out, "StartupNotify=true");
    let _ = writeln!(out, "X-NeoDesk-Platform=macos");
    let _ = writeln!(out, "X-NeoDesk-MacOS-Bundle={bundle_id}");
    out
}

fn sanitize_desktop_value(value: &str) -> String {
    value.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect::<String>().trim().to_owned()
}

fn shell_single_quote(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+')) {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn extension_to_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "txt" | "log" => Some("text/plain"),
        "md" | "markdown" => Some("text/markdown"),
        "html" | "htm" => Some("text/html"),
        "json" => Some("application/json"),
        "xml" => Some("application/xml"),
        "pdf" => Some("application/pdf"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "flac" => Some("audio/flac"),
        "ogg" => Some("audio/ogg"),
        "m4a" => Some("audio/mp4"),
        "mp4" | "m4v" => Some("video/mp4"),
        "mkv" => Some("video/x-matroska"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "avi" => Some("video/x-msvideo"),
        "zip" => Some("application/zip"),
        "tar" => Some("application/x-tar"),
        "gz" => Some("application/gzip"),
        "7z" => Some("application/x-7z-compressed"),
        "rar" => Some("application/vnd.rar"),
        "torrent" => Some("application/x-bittorrent"),
        "kdbx" => Some("application/x-keepass2"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust Apple Binary Property List (`bplist00`) decoder
// ---------------------------------------------------------------------------

struct BplistDecoder<'a> {
    bytes: &'a [u8],
    offset_int_size: usize,
    object_ref_size: usize,
    num_objects: usize,
    offset_table_offset: usize,
}

fn parse_bplist(bytes: &[u8]) -> Result<PlistValue, String> {
    if bytes.len() < 40 {
        return Err("bplist00 truncated (< 40 bytes)".to_owned());
    }
    let trailer = &bytes[bytes.len() - 32..];
    let offset_int_size = trailer[6] as usize;
    let object_ref_size = trailer[7] as usize;
    let num_objects = usize::try_from(u64::from_be_bytes([
        trailer[8],
        trailer[9],
        trailer[10],
        trailer[11],
        trailer[12],
        trailer[13],
        trailer[14],
        trailer[15],
    ]))
    .map_err(|_| "bplist00 num_objects overflow".to_owned())?;
    let top_object = usize::try_from(u64::from_be_bytes([
        trailer[16],
        trailer[17],
        trailer[18],
        trailer[19],
        trailer[20],
        trailer[21],
        trailer[22],
        trailer[23],
    ]))
    .map_err(|_| "bplist00 top_object overflow".to_owned())?;
    let offset_table_offset = usize::try_from(u64::from_be_bytes([
        trailer[24],
        trailer[25],
        trailer[26],
        trailer[27],
        trailer[28],
        trailer[29],
        trailer[30],
        trailer[31],
    ]))
    .map_err(|_| "bplist00 offset_table_offset overflow".to_owned())?;

    if !matches!(offset_int_size, 1 | 2 | 4 | 8) || !matches!(object_ref_size, 1 | 2 | 4 | 8) {
        return Err("bplist00 invalid integer sizes in trailer".to_owned());
    }
    if num_objects == 0 || num_objects > MAX_PLIST_OBJECTS || top_object >= num_objects {
        return Err("bplist00 invalid object count or top_object".to_owned());
    }
    let table_len = num_objects.checked_mul(offset_int_size).ok_or_else(|| "bplist00 table overflow".to_owned())?;
    if offset_table_offset.checked_add(table_len).is_none_or(|end| end > bytes.len() - 32) {
        return Err("bplist00 offset table out of bounds".to_owned());
    }

    let decoder = BplistDecoder { bytes, offset_int_size, object_ref_size, num_objects, offset_table_offset };
    decoder.decode_object(top_object, 0)
}

impl BplistDecoder<'_> {
    fn read_sized_uint(&self, offset: usize, size: usize) -> Result<usize, String> {
        let slice = self.bytes.get(offset..offset + size).ok_or_else(|| "bplist00 integer out of bounds".to_owned())?;
        let mut val = 0u64;
        for &b in slice {
            val = (val << 8) | u64::from(b);
        }
        usize::try_from(val).map_err(|_| "bplist00 integer overflow".to_owned())
    }

    fn object_offset(&self, index: usize) -> Result<usize, String> {
        if index >= self.num_objects {
            return Err("bplist00 object index out of range".to_owned());
        }
        self.read_sized_uint(self.offset_table_offset + index * self.offset_int_size, self.offset_int_size)
    }

    fn read_count(&self, pos: usize, low_nibble: u8) -> Result<(usize, usize), String> {
        if low_nibble != 0x0f {
            return Ok((low_nibble as usize, pos));
        }
        let marker = *self.bytes.get(pos).ok_or_else(|| "bplist00 truncated length".to_owned())?;
        if (marker & 0xf0) != 0x10 {
            return Err("bplist00 expected int marker for extended length".to_owned());
        }
        let byte_count = 1usize << (marker & 0x0f);
        if byte_count > 8 {
            return Err("bplist00 oversized length int".to_owned());
        }
        let count = self.read_sized_uint(pos + 1, byte_count)?;
        Ok((count, pos + 1 + byte_count))
    }

    fn decode_object(&self, index: usize, depth: usize) -> Result<PlistValue, String> {
        if depth > MAX_PLIST_DEPTH {
            return Err("bplist00 nesting depth exceeded".to_owned());
        }
        let off = self.object_offset(index)?;
        let marker = *self.bytes.get(off).ok_or_else(|| "bplist00 object offset out of bounds".to_owned())?;
        let hi = marker & 0xf0;
        let lo = marker & 0x0f;

        match hi {
            0x00 => match lo {
                0x08 => Ok(PlistValue::Bool(false)),
                0x09 => Ok(PlistValue::Bool(true)),
                _ => Ok(PlistValue::String(String::new())),
            },
            0x10 => self.decode_int(off + 1, lo),
            0x20 => self.decode_real(off + 1, lo),
            0x30 => {
                // Date: 8-byte float seconds since 2001-01-01.
                let slice = self.bytes.get(off + 1..off + 9).ok_or_else(|| "bplist00 truncated date".to_owned())?;
                let secs = f64::from_be_bytes([
                    slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
                ]);
                Ok(PlistValue::Real(secs))
            }
            0x40 => {
                let (len, start) = self.read_count(off + 1, lo)?;
                let data = self.bytes.get(start..start + len).ok_or_else(|| "bplist00 truncated data".to_owned())?;
                Ok(PlistValue::Data(data.to_vec()))
            }
            0x50 => {
                let (len, start) = self.read_count(off + 1, lo)?;
                let raw =
                    self.bytes.get(start..start + len).ok_or_else(|| "bplist00 truncated ASCII string".to_owned())?;
                Ok(PlistValue::String(String::from_utf8_lossy(raw).into_owned()))
            }
            0x60 => {
                let (units, start) = self.read_count(off + 1, lo)?;
                let byte_len = units.checked_mul(2).ok_or_else(|| "bplist00 UTF-16 length overflow".to_owned())?;
                let raw = self
                    .bytes
                    .get(start..start + byte_len)
                    .ok_or_else(|| "bplist00 truncated UTF-16 string".to_owned())?;
                let code_units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|&c| u16::from_be_bytes(c)).collect();
                Ok(PlistValue::String(String::from_utf16_lossy(&code_units)))
            }
            0xa0 | 0xc0 => {
                let (count, start) = self.read_count(off + 1, lo)?;
                let mut items = Vec::with_capacity(count.min(1024));
                for i in 0..count {
                    let ref_off = start + i * self.object_ref_size;
                    let obj_idx = self.read_sized_uint(ref_off, self.object_ref_size)?;
                    items.push(self.decode_object(obj_idx, depth + 1)?);
                }
                Ok(PlistValue::Array(items))
            }
            0xd0 => {
                let (count, start) = self.read_count(off + 1, lo)?;
                let keys_bytes =
                    count.checked_mul(self.object_ref_size).ok_or_else(|| "bplist00 dict overflow".to_owned())?;
                let vals_start = start.checked_add(keys_bytes).ok_or_else(|| "bplist00 dict overflow".to_owned())?;
                let mut map = BTreeMap::new();
                for i in 0..count {
                    let key_idx = self.read_sized_uint(start + i * self.object_ref_size, self.object_ref_size)?;
                    let val_idx = self.read_sized_uint(vals_start + i * self.object_ref_size, self.object_ref_size)?;
                    let key_val = self.decode_object(key_idx, depth + 1)?;
                    let val = self.decode_object(val_idx, depth + 1)?;
                    if let PlistValue::String(key) = key_val {
                        map.insert(key, val);
                    }
                }
                Ok(PlistValue::Dict(map))
            }
            _ => Err(format!("bplist00 unsupported object marker 0x{marker:02x}")),
        }
    }

    fn decode_int(&self, pos: usize, lo: u8) -> Result<PlistValue, String> {
        let byte_count = 1usize << lo;
        if byte_count > 16 {
            return Err("bplist00 oversized integer".to_owned());
        }
        let slice = self.bytes.get(pos..pos + byte_count).ok_or_else(|| "bplist00 truncated int".to_owned())?;
        let val = if byte_count == 8 {
            i64::from_be_bytes([slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7]])
        } else {
            let mut v = 0u128;
            for &b in slice {
                v = (v << 8) | u128::from(b);
            }
            i64::try_from(v).unwrap_or(i64::MAX)
        };
        Ok(PlistValue::Integer(val))
    }

    fn decode_real(&self, pos: usize, lo: u8) -> Result<PlistValue, String> {
        let byte_count = 1usize << lo;
        let slice = self.bytes.get(pos..pos + byte_count).ok_or_else(|| "bplist00 truncated real".to_owned())?;
        let real = match byte_count {
            4 => f64::from(f32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]])),
            8 => f64::from_be_bytes([slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7]]),
            _ => return Err("bplist00 unsupported real size".to_owned()),
        };
        Ok(PlistValue::Real(real))
    }
}

// ---------------------------------------------------------------------------
// Pure-Rust Apple XML Property List parser
// ---------------------------------------------------------------------------

struct XmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

fn parse_xml_plist(text: &str) -> Result<PlistValue, String> {
    let mut cur = XmlCursor { src: text.strip_prefix('\u{feff}').unwrap_or(text), pos: 0 };
    // Advance to the root value inside `<plist ...>` (skipping `<?xml?>`, `<!DOCTYPE>`, comments).
    cur.skip_ws_and_misc();
    if cur.pos >= cur.src.len() {
        return Err("XML plist contains no root element".to_owned());
    }
    if cur.peek_starts_with("<plist") {
        let _ = cur.read_tag()?;
        cur.skip_ws_and_misc();
    }
    cur.parse_value(0)
}

impl<'a> XmlCursor<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek_starts_with(&self, needle: &str) -> bool {
        self.rest().starts_with(needle)
    }

    fn skip_ws_and_misc(&mut self) {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start();
            self.pos += rest.len() - trimmed.len();
            if self.peek_starts_with("<!--") {
                if let Some(end) = self.rest().find("-->") {
                    self.pos += end + 3;
                    continue;
                }
                self.pos = self.src.len();
                break;
            }
            if self.peek_starts_with("<?") {
                if let Some(end) = self.rest().find("?>") {
                    self.pos += end + 2;
                    continue;
                }
                self.pos = self.src.len();
                break;
            }
            if self.peek_starts_with("<!DOCTYPE") || self.peek_starts_with("<!doctype") {
                if let Some(end) = self.rest().find('>') {
                    self.pos += end + 1;
                    continue;
                }
                self.pos = self.src.len();
                break;
            }
            break;
        }
    }

    fn read_tag(&mut self) -> Result<(String, bool, bool), String> {
        self.skip_ws_and_misc();
        let rest = self.rest();
        if !rest.starts_with('<') {
            return Err(format!("expected XML tag at byte {}", self.pos));
        }
        let end = rest.find('>').ok_or_else(|| "unterminated XML tag".to_owned())?;
        let inner = rest[1..end].trim();
        self.pos += end + 1;
        let is_close = inner.starts_with('/');
        let is_self_close = inner.ends_with('/');
        let trimmed = inner.trim_start_matches('/').trim_end_matches('/').trim();
        let name = trimmed.split_whitespace().next().unwrap_or("").to_owned();
        Ok((name, is_close, is_self_close))
    }

    fn read_text_until_close(&mut self, expected_tag: &str) -> Result<String, String> {
        let mut out = String::new();
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                return Err(format!("unclosed <{expected_tag}> tag in XML plist"));
            }
            if let Some(after) = rest.strip_prefix("<![CDATA[") {
                let end = after.find("]]>").ok_or_else(|| "unterminated CDATA section".to_owned())?;
                out.push_str(&after[..end]);
                self.pos += 9 + end + 3;
                continue;
            }
            if let Some(lt) = rest.find('<') {
                out.push_str(&unescape_xml(&rest[..lt]));
                self.pos += lt;
                if self.peek_starts_with("<!--") {
                    if let Some(end) = self.rest().find("-->") {
                        self.pos += end + 3;
                        continue;
                    }
                    return Err("unterminated XML comment".to_owned());
                }
                let (name, is_close, _) = self.read_tag()?;
                if is_close && name == expected_tag {
                    return Ok(out);
                }
                return Err(format!("expected </{expected_tag}>, found <{}{name}>", if is_close { "/" } else { "" }));
            }
            return Err(format!("unclosed <{expected_tag}> tag in XML plist"));
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<PlistValue, String> {
        if depth > MAX_PLIST_DEPTH {
            return Err("XML plist nesting depth exceeded".to_owned());
        }
        let (tag, is_close, is_self_close) = self.read_tag()?;
        if is_close {
            return Err(format!("unexpected closing tag </{tag}> in XML plist"));
        }
        match tag.as_str() {
            "true" => Ok(PlistValue::Bool(true)),
            "false" => Ok(PlistValue::Bool(false)),
            "string" | "date" => {
                if is_self_close {
                    Ok(PlistValue::String(String::new()))
                } else {
                    Ok(PlistValue::String(self.read_text_until_close(&tag)?))
                }
            }
            "integer" => {
                let text = if is_self_close { String::new() } else { self.read_text_until_close("integer")? };
                let parsed = text.trim().parse::<i64>().unwrap_or(0);
                Ok(PlistValue::Integer(parsed))
            }
            "real" => {
                let text = if is_self_close { String::new() } else { self.read_text_until_close("real")? };
                let parsed = text.trim().parse::<f64>().unwrap_or(0.0);
                Ok(PlistValue::Real(parsed))
            }
            "data" => {
                let text = if is_self_close { String::new() } else { self.read_text_until_close("data")? };
                Ok(PlistValue::Data(text.into_bytes()))
            }
            "array" => {
                let mut items = Vec::new();
                if is_self_close {
                    return Ok(PlistValue::Array(items));
                }
                loop {
                    self.skip_ws_and_misc();
                    if self.peek_starts_with("</array>") {
                        let _ = self.read_tag()?;
                        return Ok(PlistValue::Array(items));
                    }
                    if self.pos >= self.src.len() {
                        return Err("unclosed <array> in XML plist".to_owned());
                    }
                    items.push(self.parse_value(depth + 1)?);
                }
            }
            "dict" => {
                let mut map = BTreeMap::new();
                if is_self_close {
                    return Ok(PlistValue::Dict(map));
                }
                loop {
                    self.skip_ws_and_misc();
                    if self.peek_starts_with("</dict>") {
                        let _ = self.read_tag()?;
                        return Ok(PlistValue::Dict(map));
                    }
                    if self.pos >= self.src.len() {
                        return Err("unclosed <dict> in XML plist".to_owned());
                    }
                    let (key_tag, key_close, key_self_close) = self.read_tag()?;
                    if key_close || key_tag != "key" {
                        return Err(format!("expected <key> inside <dict>, found <{key_tag}>"));
                    }
                    let key = if key_self_close { String::new() } else { self.read_text_until_close("key")? };
                    let val = self.parse_value(depth + 1)?;
                    map.insert(key, val);
                }
            }
            other => Err(format!("unsupported XML plist element <{other}>")),
        }
    }
}

fn unescape_xml(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            match entity {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    if let Ok(code) = u32::from_str_radix(&entity[2..], 16)
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
                _ if entity.starts_with('#') => {
                    if let Ok(code) = entity[1..].parse::<u32>()
                        && let Some(ch) = char::from_u32(code)
                    {
                        out.push(ch);
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xml_info_plist_and_generates_zero_jargon_desktop_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = dir.path().join("KeePassXC.app");
        fs::create_dir_all(app.join("Contents/MacOS")).expect("mkdir macos");
        fs::create_dir_all(app.join("Contents/Resources")).expect("mkdir res");

        // Write thin x86_64 Mach-O header (`MH_CIGAM_64` + `CPU_TYPE_X86_64`).
        let mut macho = Vec::new();
        macho.extend_from_slice(&MH_CIGAM_64.to_be_bytes());
        macho.extend_from_slice(&CPU_TYPE_X86_64.to_le_bytes());
        macho.extend_from_slice(&[0u8; 24]);
        fs::write(app.join("Contents/MacOS/KeePassXC"), &macho).expect("write macho");

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>org.keepassxc.keepassxc</string>
    <key>CFBundleDisplayName</key>
    <string>KeePassXC &amp; Vault</string>
    <key>CFBundleExecutable</key>
    <string>KeePassXC</string>
    <key>CFBundleShortVersionString</key>
    <string>2.8.0</string>
    <key>CFBundleIconFile</key>
    <string>keepassxc.icns</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.productivity</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeExtensions</key>
            <array>
                <string>kdbx</string>
            </array>
        </dict>
    </array>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLSchemes</key>
            <array>
                <string>keepassxc</string>
            </array>
        </dict>
    </array>
</dict>
</plist>"#;
        fs::write(app.join("Contents/Info.plist"), xml).expect("write plist");

        let info = inspect_app_bundle(&app).expect("inspect app bundle");
        assert_eq!(info.bundle_id, "org.keepassxc.keepassxc");
        assert_eq!(info.app_name, "KeePassXC & Vault");
        assert_eq!(info.executable, "KeePassXC");
        assert_eq!(info.version.as_deref(), Some("2.8.0"));
        assert!(info.macho.is_runnable_on("x86_64"));
        assert!(!info.macho.is_apple_silicon_only());
        assert!(info.document_extensions.contains("kdbx"));
        assert!(info.mime_types.contains("application/x-keepass2"));
        assert!(info.mime_types.contains("x-scheme-handler/keepassxc"));

        let desktop = render_desktop_entry(&info, Some(Path::new("/tmp/keepassxc.png")));
        assert!(desktop.contains("Name=KeePassXC & Vault\n"));
        assert!(desktop.contains("Exec=neodesk-compat --launch-macos org.keepassxc.keepassxc %U\n"));
        assert!(desktop.contains("Categories=Office;\n"));
        assert!(desktop.contains("application/x-keepass2"));
        assert!(desktop.contains("x-scheme-handler/keepassxc"));
        // Standing Rule R8: zero translation-layer jargon in user-facing launcher entries.
        let lower = desktop.to_ascii_lowercase();
        for forbidden in ["darling", "mach-o", "translation layer", "prefix", "mldr"] {
            assert!(!lower.contains(forbidden), "desktop entry leaked forbidden term {forbidden:?}:\n{desktop}");
        }
    }

    #[test]
    fn decodes_binary_plist_and_detects_universal_and_apple_silicon_only_macho() {
        // Minimal valid bplist00: dict { "CFBundleName": "Demo", "LSUIElement": true }
        let mut bp = Vec::new();
        bp.extend_from_slice(BPLIST_MAGIC);
        let off0 = u8::try_from(bp.len()).expect("u8");
        bp.extend_from_slice(&[0xd2, 0x01, 0x02, 0x03, 0x04]); // dict with 2 entries: keys 1,2 vals 3,4
        let off1 = u8::try_from(bp.len()).expect("u8");
        bp.push(0x5c); // ASCII len 12: "CFBundleName"
        bp.extend_from_slice(b"CFBundleName");
        let off2 = u8::try_from(bp.len()).expect("u8");
        bp.push(0x5b); // ASCII len 11: "LSUIElement"
        bp.extend_from_slice(b"LSUIElement");
        let off3 = u8::try_from(bp.len()).expect("u8");
        bp.push(0x54); // ASCII len 4: "Demo"
        bp.extend_from_slice(b"Demo");
        let off4 = u8::try_from(bp.len()).expect("u8");
        bp.push(0x09); // bool true

        let offset_table_offset = bp.len() as u64;
        bp.extend_from_slice(&[off0, off1, off2, off3, off4]);

        // 32-byte trailer: 6 unused, offset_int_size=1, object_ref_size=1, num=5, top=0, table_off
        bp.extend_from_slice(&[0u8; 6]);
        bp.push(1);
        bp.push(1);
        bp.extend_from_slice(&5u64.to_be_bytes());
        bp.extend_from_slice(&0u64.to_be_bytes());
        bp.extend_from_slice(&offset_table_offset.to_be_bytes());

        let parsed = parse_plist(&bp).expect("parse bplist00");
        assert_eq!(parsed.get_str("CFBundleName"), Some("Demo"));
        assert_eq!(parsed.as_dict().and_then(|d| d.get("LSUIElement")), Some(&PlistValue::Bool(true)));

        // Universal Fat binary with x86_64 + arm64 slices.
        let mut fat = Vec::new();
        fat.extend_from_slice(&FAT_MAGIC.to_be_bytes());
        fat.extend_from_slice(&2u32.to_be_bytes());
        fat.extend_from_slice(&CPU_TYPE_X86_64.to_be_bytes());
        fat.extend_from_slice(&[0u8; 16]);
        fat.extend_from_slice(&CPU_TYPE_ARM64.to_be_bytes());
        fat.extend_from_slice(&[0u8; 16]);
        let fat_info = inspect_macho_bytes(&fat);
        assert!(fat_info.is_universal);
        assert!(fat_info.is_runnable_on("x86_64"));
        assert!(fat_info.is_runnable_on("aarch64"));
        assert!(!fat_info.is_apple_silicon_only());

        // Apple Silicon-only binary cannot run on x86_64 and gives a clean non-jargon message.
        let mut arm_only = Vec::new();
        arm_only.extend_from_slice(&MH_CIGAM_64.to_be_bytes());
        arm_only.extend_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
        let arm_info = inspect_macho_bytes(&arm_only);
        assert!(arm_info.is_apple_silicon_only());
        assert!(!arm_info.is_runnable_on("x86_64"));
        assert!(arm_info.is_runnable_on("aarch64"));
    }

    #[test]
    fn extracts_highest_resolution_png_from_icns() {
        let mut small_png = PNG_MAGIC.to_vec();
        small_png.extend_from_slice(b"small");
        let mut large_png = PNG_MAGIC.to_vec();
        large_png.extend_from_slice(b"large-1024-payload");

        let mut body = Vec::new();
        // Low-res ic07 (128px) first, high-res ic10 (1024px) second, plus a non-PNG jp2 chunk.
        body.extend_from_slice(b"ic07");
        body.extend_from_slice(&u32::try_from(8 + small_png.len()).expect("u32").to_be_bytes());
        body.extend_from_slice(&small_png);

        body.extend_from_slice(b"ic09");
        body.extend_from_slice(&16u32.to_be_bytes());
        body.extend_from_slice(b"\x00\x00\x00\x0cjP  "); // JPEG2000, not PNG

        body.extend_from_slice(b"ic10");
        body.extend_from_slice(&u32::try_from(8 + large_png.len()).expect("u32").to_be_bytes());
        body.extend_from_slice(&large_png);

        let mut icns = Vec::new();
        icns.extend_from_slice(&ICNS_MAGIC);
        icns.extend_from_slice(&u32::try_from(8 + body.len()).expect("u32").to_be_bytes());
        icns.extend_from_slice(&body);

        assert_eq!(extract_icns_png(&icns), Some(large_png));
    }

    #[test]
    fn clean_macos_env_strips_linux_toolkit_variables_and_keeps_session_vars() {
        let env = clean_macos_env([
            ("HOME", "/home/alice"),
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("DISPLAY", ":0"),
            ("QT_QPA_PLATFORM", "wayland;xcb"),
            ("QT_QPA_PLATFORMTHEME", "gtk3"),
            ("GDK_BACKEND", "wayland"),
            ("GTK_THEME", "NeoDesk-Dark"),
            ("LD_PRELOAD", "/usr/lib/libfoo.so"),
            ("PULSE_SERVER", "unix:/run/user/1000/pulse/native"),
        ]);
        assert_eq!(env.get("HOME").map(String::as_str), Some("/home/alice"));
        assert_eq!(env.get("WAYLAND_DISPLAY").map(String::as_str), Some("wayland-1"));
        assert_eq!(env.get("DISPLAY").map(String::as_str), Some(":0"));
        assert_eq!(env.get("PULSE_SERVER").map(String::as_str), Some("unix:/run/user/1000/pulse/native"));
        assert!(!env.contains_key("QT_QPA_PLATFORM"));
        assert!(!env.contains_key("QT_QPA_PLATFORMTHEME"));
        assert!(!env.contains_key("GDK_BACKEND"));
        assert!(!env.contains_key("GTK_THEME"));
        assert!(!env.contains_key("LD_PRELOAD"));
    }

    #[test]
    fn steam_exit_42_triggers_bounded_relaunch() {
        assert!(should_relaunch_on_exit("com.valvesoftware.steam", 42, 0));
        assert!(should_relaunch_on_exit("com.valvesoftware.steam", 42, 2));
        assert!(!should_relaunch_on_exit("com.valvesoftware.steam", 42, 3));
        assert!(!should_relaunch_on_exit("com.valvesoftware.steam", 0, 0));
        assert!(!should_relaunch_on_exit("org.videolan.vlc", 42, 0));
    }

    #[test]
    fn render_desktop_entry_strips_platform_installer_mime_types() {
        let info = MacAppInfo {
            bundle_path: PathBuf::from("/home/alice/.local/share/neodesk/macos/Applications/Keka.app"),
            bundle_id: "com.aone.keka".to_owned(),
            app_name: "Keka".to_owned(),
            executable: "Keka".to_owned(),
            version: Some("1.4.4".to_owned()),
            build_version: None,
            icon_name: None,
            apple_category: Some("public.app-category.utilities".to_owned()),
            document_extensions: BTreeSet::new(),
            mime_types: [
                "application/zip",
                "application/x-7z-compressed",
                "application/vnd.android.package-archive",
                "application/x-apple-diskimage",
                "application/x-xar",
                "application/x-ms-dos-executable",
                "application/x-msi",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            url_schemes: BTreeSet::new(),
            macho: MachOInfo::default(),
        };
        let desktop = render_desktop_entry(&info, None);
        assert!(desktop.contains("MimeType=application/x-7z-compressed;application/zip;"));
        for forbidden in [
            "application/vnd.android.package-archive",
            "application/x-apple-diskimage",
            "application/x-xar",
            "application/x-ms-dos-executable",
            "application/x-msi",
        ] {
            assert!(!desktop.contains(forbidden), "unexpected installer mime {forbidden} in {desktop}");
        }
    }

    #[test]
    fn covers_package_kind_arch_incompatibility_and_manifest_io() {
        assert_eq!(MacPackageKind::from_path(Path::new("Demo.APP")), Some(MacPackageKind::AppBundle));
        assert_eq!(MacPackageKind::from_path(Path::new("Demo.dmg")), Some(MacPackageKind::Dmg));
        assert_eq!(MacPackageKind::from_path(Path::new("Demo.PKG")), Some(MacPackageKind::Pkg));
        assert_eq!(MacPackageKind::from_path(Path::new("Demo.zip")), Some(MacPackageKind::Zip));
        assert_eq!(MacPackageKind::from_path(Path::new("Demo.exe")), None);
        assert_eq!(MacPackageKind::from_path(Path::new("noext")), None);

        assert_eq!(MacArch::X86_64.as_str(), "x86_64");
        assert_eq!(MacArch::Arm64.as_str(), "arm64");
        assert_eq!(MacArch::I386.as_str(), "i386");
        assert_eq!(MacArch::Arm.as_str(), "arm");
        assert_eq!(MacArch::PowerPc.as_str(), "ppc");
        assert_eq!(MacArch::PowerPc64.as_str(), "ppc64");

        // Thin big-endian, thin little-endian, FAT32 little-endian, and short buffer edge cases.
        assert!(inspect_macho_bytes(&[0, 1, 2]).archs.is_empty());
        let mut big_endian_hdr = Vec::new();
        big_endian_hdr.extend_from_slice(&MH_MAGIC_64.to_be_bytes());
        big_endian_hdr.extend_from_slice(&CPU_TYPE_POWERPC64.to_be_bytes());
        assert_eq!(inspect_macho_bytes(&big_endian_hdr).archs, BTreeSet::from([MacArch::PowerPc64]));

        let mut little_endian_hdr = Vec::new();
        little_endian_hdr.extend_from_slice(&MH_CIGAM.to_be_bytes());
        little_endian_hdr.extend_from_slice(&CPU_TYPE_I386.to_le_bytes());
        assert_eq!(inspect_macho_bytes(&little_endian_hdr).archs, BTreeSet::from([MacArch::I386]));

        let mut fat_le = Vec::new();
        fat_le.extend_from_slice(&FAT_CIGAM.to_be_bytes());
        fat_le.extend_from_slice(&2u32.to_le_bytes());
        fat_le.extend_from_slice(&CPU_TYPE_ARM.to_le_bytes());
        fat_le.extend_from_slice(&[0u8; 16]);
        fat_le.extend_from_slice(&CPU_TYPE_POWERPC.to_le_bytes());
        fat_le.extend_from_slice(&[0u8; 16]);
        let fat_le_info = inspect_macho_bytes(&fat_le);
        assert!(fat_le_info.is_universal);
        assert!(fat_le_info.archs.contains(&MacArch::Arm));
        assert!(fat_le_info.archs.contains(&MacArch::PowerPc));
        assert!(!fat_le_info.is_runnable_on("x86_64"));
        assert!(!fat_le_info.is_runnable_on("riscv64"));
        assert!(MachOInfo::default().is_runnable_on("x86_64"));

        let mut arm_only = MacAppInfo {
            bundle_path: PathBuf::from("/tmp/ArmOnly.app"),
            bundle_id: "com.example.armonly".to_owned(),
            app_name: "ArmOnly".to_owned(),
            executable: "ArmOnly".to_owned(),
            version: None,
            build_version: None,
            icon_name: None,
            apple_category: None,
            document_extensions: BTreeSet::new(),
            mime_types: BTreeSet::new(),
            url_schemes: BTreeSet::new(),
            macho: MachOInfo { archs: BTreeSet::from([MacArch::Arm64]), is_universal: false },
        };
        let reason_arm = arm_only.incompatibility_reason("x86_64").expect("arm64 incompatible on x86_64");
        assert!(reason_arm.contains("Apple Silicon"));
        assert!(arm_only.incompatibility_reason("aarch64").is_none());
        arm_only.macho.archs = BTreeSet::from([MacArch::PowerPc]);
        let reason_ppc = arm_only.incompatibility_reason("x86_64").expect("ppc incompatible");
        assert!(reason_ppc.contains("ppc"));

        // Manifest TOML round-trip + error paths.
        let tmp = tempfile::tempdir().expect("tempdir");
        let rec = InstalledMacApp {
            bundle_id: "org.example.demo".to_owned(),
            app_name: "Demo".to_owned(),
            bundle_dir_name: "Demo.app".to_owned(),
            executable: "Demo".to_owned(),
            version: Some("2.0".to_owned()),
            icon_path: Some(tmp.path().join("demo.png")),
            desktop_entry: tmp.path().join("neodesk-macos-demo.desktop"),
            installed_epoch: 1_700_000_000,
        };
        let rec_path = tmp.path().join("demo.toml");
        rec.save_to_file(&rec_path).expect("save manifest");
        assert_eq!(InstalledMacApp::load_from_file(&rec_path).expect("load manifest"), rec);
        assert!(InstalledMacApp::load_from_file(&tmp.path().join("missing.toml")).is_err());
    }

    #[test]
    fn covers_categories_mime_map_and_bundle_icon_fallbacks() {
        assert_eq!(freedesktop_categories(None), "Utility;");
        assert_eq!(freedesktop_categories(Some("public.app-category.developer-tools")), "Development;");
        assert_eq!(freedesktop_categories(Some("public.app-category.games")), "Game;");
        assert_eq!(freedesktop_categories(Some("public.app-category.photography")), "Graphics;");
        assert_eq!(freedesktop_categories(Some("public.app-category.music")), "AudioVideo;");
        assert_eq!(freedesktop_categories(Some("public.app-category.news")), "Network;");
        assert_eq!(freedesktop_categories(Some("public.app-category.finance")), "Office;");
        assert_eq!(freedesktop_categories(Some("public.app-category.education")), "Education;");
        assert_eq!(freedesktop_categories(Some("public.app-category.weather")), "Utility;");
        assert_eq!(app_slug("!!!"), "app");
        assert_eq!(app_slug("My Cool App!"), "my-cool-app");
        assert_eq!(shell_single_quote("a'b c"), "'a'\\''b c'");

        for (ext, want) in [
            ("txt", "text/plain"),
            ("md", "text/markdown"),
            ("html", "text/html"),
            ("json", "application/json"),
            ("xml", "application/xml"),
            ("pdf", "application/pdf"),
            ("png", "image/png"),
            ("jpg", "image/jpeg"),
            ("gif", "image/gif"),
            ("webp", "image/webp"),
            ("svg", "image/svg+xml"),
            ("mp3", "audio/mpeg"),
            ("wav", "audio/wav"),
            ("flac", "audio/flac"),
            ("ogg", "audio/ogg"),
            ("m4a", "audio/mp4"),
            ("mp4", "video/mp4"),
            ("mkv", "video/x-matroska"),
            ("mov", "video/quicktime"),
            ("webm", "video/webm"),
            ("avi", "video/x-msvideo"),
            ("zip", "application/zip"),
            ("tar", "application/x-tar"),
            ("gz", "application/gzip"),
            ("7z", "application/x-7z-compressed"),
            ("rar", "application/vnd.rar"),
            ("torrent", "application/x-bittorrent"),
            ("kdbx", "application/x-keepass2"),
        ] {
            assert_eq!(extension_to_mime(ext), Some(want));
        }
        assert_eq!(extension_to_mime("unknownext"), None);

        // Fallback single-executable discovery + direct PNG icon & `.icns` directory scan.
        let tmp = tempfile::tempdir().expect("tempdir");
        let bundle = tmp.path().join("Fallback.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).expect("mkdir macos");
        fs::create_dir_all(bundle.join("Contents/Resources")).expect("mkdir res");
        let mut solo_bin = Vec::new();
        solo_bin.extend_from_slice(&MH_CIGAM.to_be_bytes());
        solo_bin.extend_from_slice(&CPU_TYPE_I386.to_le_bytes());
        fs::write(bundle.join("Contents/MacOS/SoloBin"), &solo_bin).expect("write bin");
        fs::write(
            bundle.join("Contents/Info.plist"),
            r#"<?xml version="1.0"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><!-- comment --><dict><key>CFBundleName</key><string>Solo &amp; &lt;Demo&gt; &quot;&#x41;&#66;&apos;&unk;&</string><key>CFBundleIconName</key><string>AppIcon</string></dict></plist>"#,
        )
        .expect("write plist");
        let mut raw_png = PNG_MAGIC.to_vec();
        raw_png.extend_from_slice(b"direct-png");
        fs::write(bundle.join("Contents/Resources/AppIcon.png"), &raw_png).expect("write png");
        let info = inspect_app_bundle(&bundle).expect("inspect fallback bundle");
        assert_eq!(info.executable, "SoloBin");
        assert!(info.app_name.contains("Solo & <Demo> \"AB'&unk;&"));
        assert_eq!(extract_bundle_icon_png(&bundle, info.icon_name.as_deref()), Some(raw_png));

        // Remove named PNG and verify fallback scan picks up `.icns`.
        fs::remove_file(bundle.join("Contents/Resources/AppIcon.png")).expect("rm png");
        let mut icns_png = PNG_MAGIC.to_vec();
        icns_png.extend_from_slice(b"icns-fallback");
        let mut icns = ICNS_MAGIC.to_vec();
        let total_len = u32::try_from(16 + icns_png.len()).expect("u32");
        icns.extend_from_slice(&total_len.to_be_bytes());
        icns.extend_from_slice(b"ic08");
        icns.extend_from_slice(&u32::try_from(8 + icns_png.len()).expect("u32").to_be_bytes());
        icns.extend_from_slice(&icns_png);
        fs::write(bundle.join("Contents/Resources/Fallback.icns"), &icns).expect("write icns");
        assert_eq!(extract_bundle_icon_png(&bundle, None), Some(icns_png));
        assert!(extract_icns_png(b"not-icns").is_none());
    }

    #[test]
    fn covers_xml_and_bplist_value_variants_and_error_paths() {
        let xml = "\u{feff}<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
            <key>b_t</key><true/>\
            <key>b_f</key><false/>\
            <key>empty_s</key><string/>\
            <key>cdata</key><string><![CDATA[a<b&c]]><!-- mid -->!</string>\
            <key>date</key><date>2026-12-29T00:00:00Z</date>\
            <key>int</key><integer>42</integer>\
            <key>int0</key><integer/>\
            <key>real</key><real>3.25</real>\
            <key>real0</key><real/>\
            <key>data</key><data>YWJj</data>\
            <key>data0</key><data/>\
            <key>arr</key><array><string>x</string></array>\
            <key>arr0</key><array/>\
            <key>dict0</key><dict/>\
            </dict></plist>";
        let v = parse_plist(xml.as_bytes()).expect("parse full xml");
        let d = v.as_dict().expect("dict");
        assert_eq!(d.get("b_t"), Some(&PlistValue::Bool(true)));
        assert_eq!(d.get("b_f"), Some(&PlistValue::Bool(false)));
        assert_eq!(d.get("empty_s"), Some(&PlistValue::String(String::new())));
        assert_eq!(d.get("cdata"), Some(&PlistValue::String("a<b&c!".to_owned())));
        assert_eq!(d.get("int"), Some(&PlistValue::Integer(42)));
        assert_eq!(d.get("real"), Some(&PlistValue::Real(3.25)));
        assert_eq!(d.get("data"), Some(&PlistValue::Data(b"YWJj".to_vec())));
        assert_eq!(d.get("arr").and_then(PlistValue::as_array).map(<[_]>::len), Some(1));
        assert_eq!(d.get("arr0").and_then(PlistValue::as_array).map(<[_]>::len), Some(0));
        assert_eq!(d.get("dict0").and_then(PlistValue::as_dict).map(BTreeMap::len), Some(0));

        assert!(parse_plist(b"").is_err());
        assert!(parse_plist(&[0xff, 0xfe]).is_err());
        assert!(parse_plist(b"   ").is_err());
        assert!(parse_plist(b"<plist><unknown/></plist>").is_err());
        assert!(parse_plist(b"<plist><dict><string>no-key</string></dict></plist>").is_err());
        assert!(parse_plist(b"<plist><string>unclosed").is_err());
        assert!(parse_plist(b"<plist><string>x</wrong></plist>").is_err());
        assert!(parse_plist(b"<plist><array><string>x</string>").is_err());
        assert!(parse_plist(b"<plist><dict><key>k</key><true/>").is_err());
        assert!(parse_plist(b"<plist></dict></plist>").is_err());
        assert!(parse_plist(b"<plist><string><![CDATA[unterm").is_err());
        assert!(parse_plist(b"<plist><string>a<!-- unterm").is_err());
        assert!(parse_plist(b"<plist><unterminated").is_err());

        let push_off = |offs: &mut Vec<u8>, buf: &[u8]| offs.push(u8::try_from(buf.len()).expect("offset fits u8"));
        let mut bp = BPLIST_MAGIC.to_vec();
        let mut offs = Vec::new();
        push_off(&mut offs, &bp);
        bp.push(0xaa);
        bp.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        push_off(&mut offs, &bp);
        bp.push(0x08);
        push_off(&mut offs, &bp);
        bp.push(0x00);
        push_off(&mut offs, &bp);
        bp.extend_from_slice(&[0x10, 7]);
        push_off(&mut offs, &bp);
        bp.push(0x13);
        bp.extend_from_slice(&(-5i64).to_be_bytes());
        push_off(&mut offs, &bp);
        bp.push(0x22);
        bp.extend_from_slice(&1.5f32.to_be_bytes());
        push_off(&mut offs, &bp);
        bp.push(0x23);
        bp.extend_from_slice(&2.25f64.to_be_bytes());
        push_off(&mut offs, &bp);
        bp.push(0x33);
        bp.extend_from_slice(&100.0f64.to_be_bytes());
        push_off(&mut offs, &bp);
        bp.extend_from_slice(&[0x43, 1, 2, 3]);
        push_off(&mut offs, &bp);
        bp.extend_from_slice(&[0x5f, 0x10, 16]);
        bp.extend_from_slice(b"0123456789abcdef");
        push_off(&mut offs, &bp);
        bp.extend_from_slice(&[0x62, 0x00, b'H', 0x00, b'i']);

        let table_off = bp.len() as u64;
        bp.extend_from_slice(&offs);
        bp.extend_from_slice(&[0u8; 6]);
        bp.push(1);
        bp.push(1);
        bp.extend_from_slice(&(offs.len() as u64).to_be_bytes());
        bp.extend_from_slice(&0u64.to_be_bytes());
        bp.extend_from_slice(&table_off.to_be_bytes());

        let parsed = parse_plist(&bp).expect("parse extended bplist00");
        let items = parsed.as_array().expect("bplist array");
        assert_eq!(items.len(), 10);
        assert_eq!(items[0], PlistValue::Bool(false));
        assert_eq!(items[1], PlistValue::String(String::new()));
        assert_eq!(items[2], PlistValue::Integer(7));
        assert_eq!(items[3], PlistValue::Integer(-5));
        assert_eq!(items[4], PlistValue::Real(1.5));
        assert_eq!(items[5], PlistValue::Real(2.25));
        assert_eq!(items[6], PlistValue::Real(100.0));
        assert_eq!(items[7], PlistValue::Data(vec![1, 2, 3]));
        assert_eq!(items[8], PlistValue::String("0123456789abcdef".to_owned()));
        assert_eq!(items[9], PlistValue::String("Hi".to_owned()));

        assert!(parse_plist(b"bplist00short").is_err());
        let mut bad_trailer = vec![0u8; 40];
        bad_trailer[..8].copy_from_slice(BPLIST_MAGIC);
        assert!(parse_plist(&bad_trailer).is_err());
    }

    fn make_macho_64_with_cmds(cpu_type: u32, cmds: &[(u32, &str)]) -> Vec<u8> {
        let mut lc_bytes = Vec::new();
        for &(cmd, text) in cmds {
            let str_off: u32 = if cmd == LC_RPATH { 12 } else { 24 };
            let raw_len = (str_off as usize) + text.len() + 1;
            let padded = (raw_len + 7) & !7;
            lc_bytes.extend_from_slice(&cmd.to_le_bytes());
            lc_bytes.extend_from_slice(&u32::try_from(padded).expect("u32").to_le_bytes());
            lc_bytes.extend_from_slice(&str_off.to_le_bytes());
            if cmd != LC_RPATH {
                // timestamp, current_version, compatibility_version
                lc_bytes.extend_from_slice(&[0u8; 12]);
            }
            lc_bytes.extend_from_slice(text.as_bytes());
            lc_bytes.push(0);
            while lc_bytes.len() % 8 != 0 {
                lc_bytes.push(0);
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(&MH_CIGAM_64.to_be_bytes());
        out.extend_from_slice(&cpu_type.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes()); // cpusubtype
        out.extend_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
        out.extend_from_slice(&u32::try_from(cmds.len()).expect("ncmds").to_le_bytes());
        out.extend_from_slice(&u32::try_from(lc_bytes.len()).expect("sizeofcmds").to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // flags
        out.extend_from_slice(&0u32.to_le_bytes()); // reserved
        out.extend_from_slice(&lc_bytes);
        out
    }

    #[test]
    fn macho_required_dylib_inspector_detects_missing_frameworks_ignores_weak_and_handles_universal_and_rpath() {
        let weak_cmd = 0x8000_0018_u32; // LC_LOAD_WEAK_DYLIB
        let lazy_cmd = 0x0000_0020_u32; // LC_LAZY_LOAD_DYLIB

        // Build Universal Fat binary: arm64 slice wants ArmOnly.framework, x86_64 slice wants
        // Foundation + _StoreKit_SwiftUI + weak OptionalFW + @rpath/Helper.dylib.
        let arm_slice = make_macho_64_with_cmds(
            CPU_TYPE_ARM64,
            &[(LC_LOAD_DYLIB, "/System/Library/Frameworks/ArmOnly.framework/ArmOnly")],
        );
        let x86_slice = make_macho_64_with_cmds(
            CPU_TYPE_X86_64,
            &[
                (LC_LOAD_DYLIB, "/System/Library/Frameworks/Foundation.framework/Versions/C/Foundation"),
                (LC_LOAD_DYLIB, "/System/Library/Frameworks/_StoreKit_SwiftUI.framework/Versions/A/_StoreKit_SwiftUI"),
                (weak_cmd, "/System/Library/Frameworks/OptionalWeak.framework/OptionalWeak"),
                (lazy_cmd, "/System/Library/Frameworks/OptionalLazy.framework/OptionalLazy"),
                (LC_RPATH, "@executable_path/../Frameworks"),
                (LC_LOAD_DYLIB, "@rpath/Helper.dylib"),
            ],
        );

        let arm_off = 64u32;
        let x86_off = arm_off + u32::try_from(arm_slice.len()).expect("u32");
        let mut fat = Vec::new();
        fat.extend_from_slice(&FAT_MAGIC.to_be_bytes());
        fat.extend_from_slice(&2u32.to_be_bytes());
        // slice 0: arm64
        fat.extend_from_slice(&CPU_TYPE_ARM64.to_be_bytes());
        fat.extend_from_slice(&0u32.to_be_bytes());
        fat.extend_from_slice(&arm_off.to_be_bytes());
        fat.extend_from_slice(&u32::try_from(arm_slice.len()).expect("u32").to_be_bytes());
        fat.extend_from_slice(&12u32.to_be_bytes());
        // slice 1: x86_64
        fat.extend_from_slice(&CPU_TYPE_X86_64.to_be_bytes());
        fat.extend_from_slice(&3u32.to_be_bytes());
        fat.extend_from_slice(&x86_off.to_be_bytes());
        fat.extend_from_slice(&u32::try_from(x86_slice.len()).expect("u32").to_be_bytes());
        fat.extend_from_slice(&12u32.to_be_bytes());
        fat.resize(arm_off as usize, 0);
        fat.extend_from_slice(&arm_slice);
        fat.extend_from_slice(&x86_slice);

        let lc = inspect_macho_required_dylibs_bytes(&fat, "x86_64");
        assert_eq!(lc.rpaths, vec!["@executable_path/../Frameworks"]);
        assert!(lc.required_dylibs.iter().any(|d| d.contains("_StoreKit_SwiftUI")));
        assert!(lc.required_dylibs.iter().any(|d| d.contains("Foundation.framework")));
        assert!(!lc.required_dylibs.iter().any(|d| d.contains("OptionalWeak")), "weak dylib must be ignored");
        assert!(!lc.required_dylibs.iter().any(|d| d.contains("OptionalLazy")), "lazy dylib must be ignored");
        assert!(!lc.required_dylibs.iter().any(|d| d.contains("ArmOnly")), "must inspect x86_64 slice on x86_64");

        // End-to-end bundle scan with a transitive missing system framework inside @rpath/Helper.dylib.
        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = tmp.path().join("runtime");
        fs::create_dir_all(runtime.join("System/Library/Frameworks/Foundation.framework/Versions/C")).expect("mkdir");
        fs::write(runtime.join("System/Library/Frameworks/Foundation.framework/Versions/C/Foundation"), b"ok")
            .expect("write foundation");

        let bundle = tmp.path().join("CotEditor.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).expect("mkdir macos");
        fs::create_dir_all(bundle.join("Contents/Frameworks")).expect("mkdir fw");
        fs::write(bundle.join("Contents/MacOS/CotEditor"), &fat).expect("write exe");
        let helper = make_macho_64_with_cmds(
            CPU_TYPE_X86_64,
            &[(LC_REEXPORT_DYLIB, "/System/Library/PrivateFrameworks/MissingPriv.framework/MissingPriv")],
        );
        fs::write(bundle.join("Contents/Frameworks/Helper.dylib"), &helper).expect("write helper");

        let missing = find_missing_macos_libraries(&bundle, "CotEditor", "x86_64", &runtime);
        assert_eq!(missing.len(), 2, "must catch both direct and transitive missing frameworks: {missing:?}");
        assert!(missing.iter().any(|m| m.contains("_StoreKit_SwiftUI")));
        assert!(missing.iter().any(|m| m.contains("MissingPriv")));

        let reason = missing_libraries_incompatibility_reason("CotEditor", &missing).expect("reason");
        assert!(reason.contains("CotEditor"));
        assert!(reason.contains("_StoreKit_SwiftUI"));
        assert!(reason.contains("MissingPriv"));
        assert!(!reason.to_ascii_lowercase().contains("darling"), "Rule R8: zero internal jargon");
        assert!(!reason.to_ascii_lowercase().contains("mach-o"), "Rule R8: zero internal jargon");

        // When both frameworks exist in runtime, zero missing libraries!
        fs::create_dir_all(runtime.join("System/Library/Frameworks/_StoreKit_SwiftUI.framework/Versions/A"))
            .expect("mkdir sk");
        fs::write(
            runtime.join("System/Library/Frameworks/_StoreKit_SwiftUI.framework/Versions/A/_StoreKit_SwiftUI"),
            b"ok",
        )
        .expect("write sk");
        fs::create_dir_all(runtime.join("System/Library/PrivateFrameworks/MissingPriv.framework")).expect("mkdir mp");
        fs::write(runtime.join("System/Library/PrivateFrameworks/MissingPriv.framework/MissingPriv"), b"ok")
            .expect("write mp");
        assert_eq!(find_missing_macos_libraries(&bundle, "CotEditor", "x86_64", &runtime), Vec::<String>::new());
        assert!(missing_libraries_incompatibility_reason("CotEditor", &[]).is_none());
    }

    #[test]
    fn normal_macos_exit_treats_termination_signals_as_normal_and_crashes_as_errors() {
        assert!(is_normal_macos_exit(Some(0), None));
        assert!(is_normal_macos_exit(Some(143), None), "SIGTERM (128+15) is normal termination");
        assert!(is_normal_macos_exit(Some(130), None), "SIGINT (128+2) is normal termination");
        assert!(is_normal_macos_exit(Some(129), None), "SIGHUP (128+1) is normal termination");
        assert!(is_normal_macos_exit(Some(137), None), "SIGKILL (128+9) is normal termination");
        assert!(is_normal_macos_exit(None, Some(15)));
        assert!(is_normal_macos_exit(None, Some(2)));
        assert!(is_normal_macos_exit(None, Some(9)));

        assert!(!is_normal_macos_exit(Some(134), None), "SIGABRT (134) is a real crash");
        assert!(!is_normal_macos_exit(Some(139), None), "SIGSEGV (139) is a real crash");
        assert!(!is_normal_macos_exit(Some(1), None), "exit 1 is an error");
        assert!(!is_normal_macos_exit(None, Some(6)), "raw SIGABRT is a crash");
        assert!(!is_normal_macos_exit(None, Some(11)), "raw SIGSEGV is a crash");

        assert_eq!(format_macos_unexpected_exit("CotEditor", Some(134), None), "CotEditor closed unexpectedly.");
        assert_eq!(format_macos_unexpected_exit("CotEditor", None, Some(6)), "CotEditor closed unexpectedly.");
        assert_eq!(
            map_macos_system_preferences_uri(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            ),
            Some("accessibility")
        );
        assert_eq!(
            map_macos_system_preferences_uri("x-apple.systempreferences:com.apple.preference.displays"),
            Some("display")
        );
        assert_eq!(
            map_macos_system_preferences_uri(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            ),
            Some("users")
        );
        assert_eq!(map_macos_system_preferences_uri("x-apple.systempreferences:"), Some(""));
        assert_eq!(map_macos_system_preferences_uri("display"), None);
    }
}
