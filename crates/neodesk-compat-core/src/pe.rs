// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Windows PE32 / PE32+ (`.exe` / `.dll`) and OLE2 `.msi` inspector, version metadata
//! reader, import/CLR analyzer, installer fingerprinter, icon extractor, and zero-config runtime
//! planner.
//!
//! Parses DOS `MZ` + `PE\0\0` COFF/Optional headers, sections, `.rsrc` resource trees (`RT_ICON`,
//! `RT_GROUP_ICON`, `RT_VERSION` / `VS_VERSION_INFO`), Import / Delay-Import tables, and CLR
//! headers without any external C/Rust dependencies or `unsafe` code.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Serialize;

use crate::prefix::{GraphicsDriver, WindowsEngine};
use crate::recipes::AppRecipe;

const DOS_MAGIC: [u8; 2] = *b"MZ";
const PE_SIGNATURE: [u8; 4] = *b"PE\0\0";
const OLE2_MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const PE32_MAGIC: u16 = 0x010b;
const PE32_PLUS_MAGIC: u16 = 0x020b;
const MACHINE_X86: u16 = 0x014c;
const MACHINE_AMD64: u16 = 0x8664;
const MACHINE_ARM64: u16 = 0xaa64;
const SUBSYSTEM_WINDOWS_GUI: u16 = 2;
const SUBSYSTEM_WINDOWS_CUI: u16 = 3;
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const RT_VERSION: u32 = 16;
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Files up to 32 MiB are read straight into memory; larger multi-gigabyte installers use bounded
/// section-only reads so inspecting a 4 GiB setup `.exe` stays under a few megabytes of RAM.
const FULL_READ_LIMIT: u64 = 32 * 1024 * 1024;
const BOUNDED_HEADER_BYTES: usize = 64 * 1024;
const BOUNDED_SECTION_LIMIT: usize = 16 * 1024 * 1024;
const BOUNDED_SIG_WINDOW: usize = 512 * 1024;

/// Errors returned when inspecting a Windows PE binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeError {
    /// File is too small to contain the expected structure.
    Truncated(&'static str),
    /// Missing DOS `MZ` header or `PE\0\0` signature.
    NotPe(&'static str),
    /// Optional header magic is neither PE32 nor PE32+.
    UnsupportedFormat(u16),
    /// Underlying filesystem read failure.
    Io(String),
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(ctx) => write!(f, "truncated PE binary ({ctx})"),
            Self::NotPe(ctx) => write!(f, "not a valid Windows PE binary ({ctx})"),
            Self::UnsupportedFormat(magic) => write!(f, "unsupported PE optional header magic 0x{magic:04x}"),
            Self::Io(msg) => write!(f, "I/O error reading PE binary: {msg}"),
        }
    }
}

impl std::error::Error for PeError {}

/// Target CPU architecture of a Windows PE binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Architecture {
    /// 32-bit x86 (`IMAGE_FILE_MACHINE_I386`).
    X86,
    /// 64-bit x86-64 (`IMAGE_FILE_MACHINE_AMD64`).
    X86_64,
    /// 64-bit ARM (`IMAGE_FILE_MACHINE_ARM64`).
    Arm64,
    /// Unknown COFF machine code.
    Unknown(u16),
}

/// Windows PE subsystem kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Subsystem {
    /// Graphical desktop application (`IMAGE_SUBSYSTEM_WINDOWS_GUI`).
    Gui,
    /// Console/CLI application (`IMAGE_SUBSYSTEM_WINDOWS_CUI`).
    Console,
    /// Other subsystem identifier.
    Other(u16),
}

/// Extracted icon payload from a PE `.rsrc` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedIcon {
    /// Logical width in pixels (0 in ICO spec represents 256 px).
    pub width: u16,
    /// Logical height in pixels.
    pub height: u16,
    /// True if `bytes` is a direct PNG stream; false if `bytes` is a standalone `.ico` file.
    pub is_png: bool,
    /// Raw PNG or standalone `.ico` bytes ready to write to disk.
    pub bytes: Vec<u8>,
}

/// Embedded `VS_VERSION_INFO` metadata parsed from a Windows PE `RT_VERSION` resource or `.msi`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VersionInfo {
    /// `ProductName` (e.g. `"Notepad++"`, `"Discord"`, `"Battle.net"`).
    pub product_name: Option<String>,
    /// `CompanyName` / publisher (e.g. `"Blizzard Entertainment"`).
    pub company_name: Option<String>,
    /// `FileDescription` (e.g. `"Discord Installer"`).
    pub file_description: Option<String>,
    /// `OriginalFilename` (e.g. `"Battle.net-Setup.exe"`).
    pub original_filename: Option<String>,
    /// `InternalName`.
    pub internal_name: Option<String>,
    /// `FileVersion` / `ProductVersion`.
    pub file_version: Option<String>,
}

impl VersionInfo {
    /// Best human-readable application name from embedded binary metadata, skipping generic
    /// placeholder names like `"Setup"` or `"Application"`.
    #[must_use]
    pub fn best_display_name(&self) -> Option<&str> {
        for raw in [self.product_name.as_deref(), self.file_description.as_deref()].into_iter().flatten() {
            let clean = raw.trim();
            if !clean.is_empty() && !is_generic_product_name(clean) {
                return Some(clean);
            }
        }
        None
    }

    /// Combined metadata text used to identify recipes even when the file was renamed `setup.exe`.
    #[must_use]
    pub fn searchable_text(&self) -> String {
        let mut parts = Vec::new();
        for s in [
            self.product_name.as_deref(),
            self.company_name.as_deref(),
            self.file_description.as_deref(),
            self.original_filename.as_deref(),
            self.internal_name.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
        parts.join(" ")
    }
}

/// Packaging/installer technology detected inside a Windows setup binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallerFramework {
    /// Inno Setup self-extracting installer.
    InnoSetup,
    /// Nullsoft Scriptable Install System (NSIS).
    Nsis,
    /// `InstallShield` setup wrapper.
    InstallShield,
    /// `WiX` Toolset / Burn bootstrapper bundle.
    WixBurn,
    /// Squirrel.Windows / Velopack Electron installer.
    Squirrel,
    /// 7-Zip self-extracting installer archive.
    SevenZipSfx,
    /// Windows Installer OLE2 `.msi` database.
    Msi,
    /// Windows 11 MSIX / APPX application package (`.msix`, `.appx`, `.msixbundle`, `.appxbundle`).
    Msix,
    /// Microsoft `ClickOnce` deployment manifest (`.application`, `.appref-ms`, or `setup.exe` bootstrapper).
    ClickOnce,
    /// Setup/installer detected from metadata or filename conventions.
    GenericSetup,
}

/// Whether a Windows file is an installer, a directly runnable portable application, or a library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "framework", rename_all = "kebab-case")]
pub enum BinaryKind {
    /// Setup wizard / package installer that creates an installed app inside `Program Files`.
    Installer(InstallerFramework),
    /// Standalone or portable application meant to launch directly in one click.
    PortableApp,
    /// Shared library (`.dll`).
    DynamicLibrary,
}

/// Anti-cheat technology detected in an application or its folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AntiCheatKind {
    /// Riot Vanguard (requires Windows kernel driver).
    RiotVanguard,
    /// FACEIT Anti-Cheat (requires Windows kernel driver).
    Faceit,
    /// EA Javelin / EA `AntiCheat` (requires Windows kernel driver).
    EaJavelin,
    /// Easy Anti-Cheat (supported when the title enables Linux runtime).
    EasyAntiCheat,
    /// `BattlEye` (supported when the title enables Linux runtime).
    BattlEye,
}

/// Honest, jargon-free anti-cheat compatibility advisory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AntiCheatAdvisory {
    /// Detected anti-cheat system.
    pub kind: AntiCheatKind,
    /// True when the anti-cheat supports NeoDesk/Linux runtime when enabled by the publisher.
    pub supported: bool,
    /// Plain-English guidance shown to the user.
    pub summary: String,
}

/// Automatically synthesized zero-config runtime plan derived from binary metadata, imports, and recipes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuntimePlan {
    /// Internal runtime engine (`Wine11` vs `GeProton`).
    pub engine: WindowsEngine,
    /// Internal display pipeline (`Wayland` vs `X11`).
    pub driver: GraphicsDriver,
    /// Target Windows environment string (`"win10"`, `"win11"`, or `"native"`).
    pub windows_version: String,
    /// Background runtime components needed (e.g. `vcrun2022`, `dxvk`, `vkd3d`, `dotnet48`).
    pub runtime_verbs: Vec<String>,
    /// Explicit DLL overrides (`name -> mode`).
    pub dll_overrides: BTreeMap<String, String>,
    /// Extra command-line flags needed for clean execution.
    pub extra_args: Vec<String>,
    /// Whether sub-5 ms low-latency studio audio scheduling should be enabled.
    pub realtime_audio: bool,
    /// Whether this binary looks like a game/launcher that should activate NeoDesk Game Mode.
    pub is_game: bool,
    /// Optional unified game database identifier (`GAMEID`) for automatic community fixes.
    pub umu_id: Option<String>,
}

/// High-level inspection summary of a Windows `.exe` or `.dll`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent PE binary header flags
pub struct PeInfo {
    /// Target CPU architecture.
    pub arch: Architecture,
    /// Whether this is a 64-bit PE32+ image.
    pub is_64bit: bool,
    /// Windows subsystem (GUI vs console).
    pub subsystem: Subsystem,
    /// True when the COFF DLL characteristic bit (`0x2000`) is set.
    pub is_dll: bool,
    /// Highest-resolution icon extracted from `.rsrc`, if present.
    pub best_icon: Option<ExtractedIcon>,
    /// Embedded `VS_VERSION_INFO` strings (`ProductName`, `CompanyName`, etc.).
    pub version: VersionInfo,
    /// Lowercase deduplicated DLL names from Import & Delay-Import tables.
    pub imported_dlls: Vec<String>,
    /// True if the CLR / .NET header (Data Directory #14) or a modern .NET apphost is present.
    pub is_dotnet: bool,
    /// Major version (`6..=10`) when a modern `.NET Desktop Runtime` apphost is detected (e.g. `.NET 9` single-file app).
    pub dotnet_desktop_major: Option<u8>,
    /// True if the binary imports Chromium/Electron/CEF runtimes.
    pub is_electron_or_cef: bool,
    /// Classification as installer vs portable app vs DLL.
    pub binary_kind: BinaryKind,
    /// PE section names (e.g. `.text`, `.rsrc`, `.wixburn`).
    pub section_names: Vec<String>,
}

#[derive(Debug, Clone)]
struct Section {
    name: String,
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_ptr: u32,
}

impl Section {
    fn rva_to_offset(&self, rva: u32) -> Option<usize> {
        let span = self.virtual_size.max(self.raw_size);
        let rel = rva.checked_sub(self.virtual_address)?;
        if rel >= span || rel >= self.raw_size {
            return None;
        }
        usize::try_from(self.raw_ptr.checked_add(rel)?).ok()
    }
}

#[derive(Debug, Clone, Copy)]
struct DataDirs {
    import_rva: u32,
    rsrc_rva: u32,
    rsrc_size: u32,
    delay_import_rva: u32,
    clr_rva: u32,
    clr_size: u32,
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_data_dir(data: &[u8], dd_base: usize, count: u32, idx: u32) -> (u32, u32) {
    if idx >= count {
        return (0, 0);
    }
    let off = dd_base.saturating_add(usize::try_from(idx).unwrap_or(0).saturating_mul(8));
    (read_u32(data, off).unwrap_or(0), read_u32(data, off + 4).unwrap_or(0))
}

struct ParsedHeaders {
    arch: Architecture,
    is_64bit: bool,
    subsystem: Subsystem,
    is_dll: bool,
    dirs: DataDirs,
    sections: Vec<Section>,
}

fn parse_headers(data: &[u8]) -> Result<ParsedHeaders, PeError> {
    if data.len() < 0x40 {
        return Err(PeError::Truncated("DOS header"));
    }
    if data[0..2] != DOS_MAGIC {
        return Err(PeError::NotPe("missing MZ signature"));
    }
    let pe_off = usize::try_from(read_u32(data, 0x3c).ok_or(PeError::Truncated("e_lfanew"))?)
        .map_err(|_| PeError::Truncated("e_lfanew overflow"))?;
    let sig = data.get(pe_off..pe_off.saturating_add(4)).ok_or(PeError::Truncated("PE signature"))?;
    if sig != PE_SIGNATURE {
        return Err(PeError::NotPe("missing PE\\0\\0 signature"));
    }

    let coff = pe_off.saturating_add(4);
    let machine = read_u16(data, coff).ok_or(PeError::Truncated("COFF machine"))?;
    let num_sections = usize::from(read_u16(data, coff + 2).ok_or(PeError::Truncated("COFF sections"))?);
    let opt_size = usize::from(read_u16(data, coff + 16).ok_or(PeError::Truncated("COFF opt_size"))?);
    let characteristics = read_u16(data, coff + 18).ok_or(PeError::Truncated("COFF characteristics"))?;

    let opt = coff.saturating_add(20);
    if data.len() < opt.saturating_add(opt_size) || opt_size < 72 {
        return Err(PeError::Truncated("Optional header"));
    }
    let magic = read_u16(data, opt).ok_or(PeError::Truncated("Optional magic"))?;
    let is_64bit = match magic {
        PE32_MAGIC => false,
        PE32_PLUS_MAGIC => true,
        other => return Err(PeError::UnsupportedFormat(other)),
    };
    let subsystem_raw = read_u16(data, opt + 68).ok_or(PeError::Truncated("Subsystem"))?;
    let subsystem = match subsystem_raw {
        SUBSYSTEM_WINDOWS_GUI => Subsystem::Gui,
        SUBSYSTEM_WINDOWS_CUI => Subsystem::Console,
        other => Subsystem::Other(other),
    };
    let arch = match machine {
        MACHINE_X86 => Architecture::X86,
        MACHINE_AMD64 => Architecture::X86_64,
        MACHINE_ARM64 => Architecture::Arm64,
        other => Architecture::Unknown(other),
    };

    let num_rva_off = opt + if is_64bit { 108 } else { 92 };
    let dd_base = opt + if is_64bit { 112 } else { 96 };
    let num_dirs = if opt_size >= (dd_base - opt) { read_u32(data, num_rva_off).unwrap_or(16).min(16) } else { 0 };
    let (import_rva, _) = read_data_dir(data, dd_base, num_dirs, 1);
    let (rsrc_rva, rsrc_size) = read_data_dir(data, dd_base, num_dirs, 2);
    let (delay_import_rva, _) = read_data_dir(data, dd_base, num_dirs, 13);
    let (clr_rva, clr_size) = read_data_dir(data, dd_base, num_dirs, 14);

    let sec_table = opt.saturating_add(opt_size);
    let mut sections = Vec::with_capacity(num_sections.min(128));
    for idx in 0..num_sections.min(128) {
        let base = sec_table.saturating_add(idx * 40);
        if data.len() < base + 40 {
            break;
        }
        let raw_name = &data[base..base + 8];
        let name_end = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
        let name = String::from_utf8_lossy(&raw_name[..name_end]).into_owned();
        sections.push(Section {
            name,
            virtual_size: read_u32(data, base + 8).unwrap_or(0),
            virtual_address: read_u32(data, base + 12).unwrap_or(0),
            raw_size: read_u32(data, base + 16).unwrap_or(0),
            raw_ptr: read_u32(data, base + 20).unwrap_or(0),
        });
    }

    let dirs = DataDirs { import_rva, rsrc_rva, rsrc_size, delay_import_rva, clr_rva, clr_size };
    Ok(ParsedHeaders { arch, is_64bit, subsystem, is_dll: (characteristics & 0x2000) != 0, dirs, sections })
}

/// Inspect raw bytes of a Windows `.exe` or `.dll` and extract architecture, subsystem, version
/// metadata, DLL imports, CLR presence, installer classification, and best icon.
///
/// # Errors
/// Returns [`PeError`] if `data` is truncated, lacks `MZ`/`PE\0\0`, or uses an unsupported header magic.
pub fn inspect(data: &[u8]) -> Result<PeInfo, PeError> {
    let ParsedHeaders { arch, is_64bit, subsystem, is_dll, dirs, sections } = parse_headers(data)?;
    let (best_icon, version) = if dirs.rsrc_rva != 0 && dirs.rsrc_size != 0 {
        (extract_best_icon(data, &sections, dirs.rsrc_rva), extract_version_info(data, &sections, dirs.rsrc_rva))
    } else {
        (None, VersionInfo::default())
    };
    let imported_dlls = extract_imported_dlls(data, &sections, dirs.import_rva, dirs.delay_import_rva);
    let dotnet_desktop_major = detect_dotnet_desktop_major(data, None);
    let is_dotnet = (dirs.clr_rva != 0 && dirs.clr_size != 0) || dotnet_desktop_major.is_some();
    let is_electron_or_cef = detect_electron_or_cef(&imported_dlls, &version);
    let section_names: Vec<String> = sections.iter().map(|s| s.name.clone()).collect();
    let binary_kind = classify_binary(is_dll, &section_names, &version, data, None);

    Ok(PeInfo {
        arch,
        is_64bit,
        subsystem,
        is_dll,
        best_icon,
        version,
        imported_dlls,
        is_dotnet,
        dotnet_desktop_major,
        is_electron_or_cef,
        binary_kind,
        section_names,
    })
}

/// Memory-bounded inspection of a Windows PE binary on disk.
///
/// Reads files up to 32 MiB directly, and uses bounded header/section/tail windows for huge
/// multi-gigabyte game installers so inspection finishes in milliseconds using minimal RAM.
///
/// # Errors
/// Returns [`PeError`] if the file cannot be read or is not a valid PE binary.
pub fn inspect_path(path: &Path) -> Result<PeInfo, PeError> {
    let mut file = File::open(path).map_err(|err| PeError::Io(err.to_string()))?;
    let file_len = file.metadata().map_err(|err| PeError::Io(err.to_string()))?.len();
    let file_name = path.file_name().and_then(|n| n.to_str());

    let sibling_rc = read_sibling_runtimeconfig(path);

    if file_len <= FULL_READ_LIMIT {
        let mut bytes = Vec::with_capacity(usize::try_from(file_len).unwrap_or(0));
        file.read_to_end(&mut bytes).map_err(|err| PeError::Io(err.to_string()))?;
        let mut info = inspect(&bytes)?;
        if info.dotnet_desktop_major.is_none()
            && let Some(major) = detect_dotnet_desktop_major(&bytes, sibling_rc.as_deref())
        {
            info.dotnet_desktop_major = Some(major);
            info.is_dotnet = true;
        }
        if matches!(info.binary_kind, BinaryKind::PortableApp)
            && let Some(name) = file_name
            && looks_like_setup_filename(name)
        {
            info.binary_kind = BinaryKind::Installer(InstallerFramework::GenericSetup);
        }
        return Ok(info);
    }

    // Bounded path for huge (>32 MiB) installers: parse headers first, then read only `.rsrc`,
    // import sections, and head/tail signature windows.
    let head_len = usize::try_from(file_len.min(BOUNDED_HEADER_BYTES as u64)).unwrap_or(BOUNDED_HEADER_BYTES);
    let mut header_buf = vec![0_u8; head_len];
    file.read_exact(&mut header_buf).map_err(|err| PeError::Io(err.to_string()))?;
    let ParsedHeaders { arch, is_64bit, subsystem, is_dll, dirs, sections } = parse_headers(&header_buf)?;

    let (best_icon, version) = if dirs.rsrc_rva != 0 && dirs.rsrc_size != 0 {
        if let Some((sec_buf, mapped)) = read_section_for_rva(&mut file, &sections, dirs.rsrc_rva) {
            (
                extract_best_icon(&sec_buf, std::slice::from_ref(&mapped), dirs.rsrc_rva),
                extract_version_info(&sec_buf, std::slice::from_ref(&mapped), dirs.rsrc_rva),
            )
        } else {
            (None, VersionInfo::default())
        }
    } else {
        (None, VersionInfo::default())
    };

    let mut imported_set = BTreeSet::new();
    for rva in [dirs.import_rva, dirs.delay_import_rva] {
        if rva != 0
            && let Some((sec_buf, mapped)) = read_section_for_rva(&mut file, &sections, rva)
        {
            let dlls = if rva == dirs.import_rva {
                extract_imported_dlls(&sec_buf, std::slice::from_ref(&mapped), rva, 0)
            } else {
                extract_imported_dlls(&sec_buf, std::slice::from_ref(&mapped), 0, rva)
            };
            imported_set.extend(dlls);
        }
    }
    let imported_dlls: Vec<String> = imported_set.into_iter().collect();

    // Sample head + tail overlay windows for Inno Setup / NSIS / 7-Zip SFX signatures.
    let mut sig_buf = Vec::new();
    let sample_head = usize::try_from(file_len.min(BOUNDED_SIG_WINDOW as u64)).unwrap_or(0);
    if sample_head > 0 {
        let _ = file.seek(SeekFrom::Start(0));
        let mut part = vec![0_u8; sample_head];
        if file.read_exact(&mut part).is_ok() {
            sig_buf.extend_from_slice(&part);
        }
    }
    let tail_start = file_len.saturating_sub(BOUNDED_SIG_WINDOW as u64);
    let sample_tail = usize::try_from(file_len.saturating_sub(tail_start)).unwrap_or(0);
    if sample_tail > 0 {
        let _ = file.seek(SeekFrom::Start(tail_start));
        let mut part = vec![0_u8; sample_tail];
        if file.read_exact(&mut part).is_ok() {
            sig_buf.extend_from_slice(&part);
        }
    }

    let dotnet_desktop_major = detect_dotnet_desktop_major(&sig_buf, sibling_rc.as_deref());
    let is_dotnet = (dirs.clr_rva != 0 && dirs.clr_size != 0) || dotnet_desktop_major.is_some();
    let is_electron_or_cef = detect_electron_or_cef(&imported_dlls, &version);
    let section_names: Vec<String> = sections.iter().map(|s| s.name.clone()).collect();
    let binary_kind = classify_binary(is_dll, &section_names, &version, &sig_buf, file_name);

    Ok(PeInfo {
        arch,
        is_64bit,
        subsystem,
        is_dll,
        best_icon,
        version,
        imported_dlls,
        is_dotnet,
        dotnet_desktop_major,
        is_electron_or_cef,
        binary_kind,
        section_names,
    })
}

fn read_section_for_rva(file: &mut File, sections: &[Section], rva: u32) -> Option<(Vec<u8>, Section)> {
    let sec = sections.iter().find(|s| s.rva_to_offset(rva).is_some())?;
    let size = usize::try_from(sec.raw_size).ok()?.min(BOUNDED_SECTION_LIMIT);
    if size == 0 {
        return None;
    }
    file.seek(SeekFrom::Start(u64::from(sec.raw_ptr))).ok()?;
    let mut buf = vec![0_u8; size];
    file.read_exact(&mut buf).ok()?;
    let mapped = Section {
        name: sec.name.clone(),
        virtual_address: sec.virtual_address,
        virtual_size: sec.virtual_size,
        raw_size: u32::try_from(size).unwrap_or(0),
        raw_ptr: 0,
    };
    Some((buf, mapped))
}

/// Inspect an OLE2 Windows Installer (`.msi`) package for product/publisher metadata.
#[must_use]
pub fn inspect_msi(data: &[u8]) -> Option<VersionInfo> {
    if data.len() < OLE2_MAGIC.len() || data[..OLE2_MAGIC.len()] != OLE2_MAGIC {
        return None;
    }
    let mut info = VersionInfo::default();
    let scan_window = &data[..data.len().min(2 * 1024 * 1024)];
    // Extract clean ASCII/UTF-8 property hints when embedded in the MSI Property / SummaryInformation streams.
    for (needle, slot) in [
        (b"ProductName\0".as_slice(), &mut info.product_name),
        (b"Manufacturer\0".as_slice(), &mut info.company_name),
        (b"ProductVersion\0".as_slice(), &mut info.file_version),
    ] {
        if let Some(pos) = find_bytes(scan_window, needle)
            && let Some(val) = read_printable_cstr(scan_window, pos + needle.len(), 120)
            && !val.is_empty()
        {
            *slot = Some(val);
        }
    }
    Some(info)
}

fn read_printable_cstr(data: &[u8], start: usize, max_len: usize) -> Option<String> {
    let tail = data.get(start..)?;
    // Skip at most a few NUL/padding bytes between key and value in OLE2/MSI string pools.
    let mut off = 0;
    while off < tail.len().min(4) && tail[off] == 0 {
        off += 1;
    }
    let slice = &tail[off..];
    let mut end = 0;
    while end < slice.len().min(max_len) && slice[end] != 0 {
        let b = slice[end];
        if !(0x20..=0x7e).contains(&b) {
            return None;
        }
        end += 1;
    }
    if end < 2 {
        return None;
    }
    Some(String::from_utf8_lossy(&slice[..end]).trim().to_owned())
}

fn rva_to_file_offset(sections: &[Section], rva: u32) -> Option<usize> {
    sections.iter().find_map(|s| s.rva_to_offset(rva))
}

fn read_nul_ascii(data: &[u8], off: usize, max_len: usize) -> Option<String> {
    let tail = data.get(off..)?;
    let end = tail.iter().take(max_len).position(|&b| b == 0)?;
    if end == 0 {
        return None;
    }
    let slice = &tail[..end];
    if !slice.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return None;
    }
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn extract_imported_dlls(data: &[u8], sections: &[Section], import_rva: u32, delay_import_rva: u32) -> Vec<String> {
    let mut dlls = BTreeSet::new();

    if import_rva != 0
        && let Some(mut off) = rva_to_file_offset(sections, import_rva)
    {
        for _ in 0..512 {
            let (Some(ilt), Some(name_rva), Some(iat)) =
                (read_u32(data, off), read_u32(data, off + 12), read_u32(data, off + 16))
            else {
                break;
            };
            if ilt == 0 && name_rva == 0 && iat == 0 {
                break;
            }
            if name_rva != 0
                && let Some(name_off) = rva_to_file_offset(sections, name_rva)
                && let Some(name) = read_nul_ascii(data, name_off, 128)
            {
                dlls.insert(name.to_ascii_lowercase());
            }
            off = off.saturating_add(20);
        }
    }

    if delay_import_rva != 0
        && let Some(mut off) = rva_to_file_offset(sections, delay_import_rva)
    {
        for _ in 0..256 {
            let (Some(attrs), Some(name_rva)) = (read_u32(data, off), read_u32(data, off + 4)) else {
                break;
            };
            if name_rva == 0 {
                break;
            }
            if (attrs & 1) != 0
                && let Some(name_off) = rva_to_file_offset(sections, name_rva)
                && let Some(name) = read_nul_ascii(data, name_off, 128)
            {
                dlls.insert(name.to_ascii_lowercase());
            }
            off = off.saturating_add(32);
        }
    }

    dlls.into_iter().collect()
}

fn iter_resource_entries(data: &[u8], rsrc_base: usize, dir_rel: usize) -> Vec<(u32, bool, usize)> {
    let dir_off = rsrc_base.saturating_add(dir_rel);
    let Some(named) = read_u16(data, dir_off + 12) else { return Vec::new() };
    let Some(id_entries) = read_u16(data, dir_off + 14) else { return Vec::new() };
    let total = usize::from(named).saturating_add(usize::from(id_entries)).min(256);
    let mut out = Vec::with_capacity(total);
    for i in 0..total {
        let entry_off = dir_off + 16 + i * 8;
        let (Some(name_or_id), Some(offset_field)) = (read_u32(data, entry_off), read_u32(data, entry_off + 4)) else {
            break;
        };
        let is_dir = (offset_field & 0x8000_0000) != 0;
        let child_rel = usize::try_from(offset_field & 0x7fff_ffff).unwrap_or(0);
        out.push((name_or_id, is_dir, child_rel));
    }
    out
}

fn read_resource_leaf<'a>(data: &'a [u8], sections: &[Section], rsrc_base: usize, leaf_rel: usize) -> Option<&'a [u8]> {
    let off = rsrc_base.saturating_add(leaf_rel);
    let data_rva = read_u32(data, off)?;
    let size = usize::try_from(read_u32(data, off + 4)?).ok()?;
    let file_off = rva_to_file_offset(sections, data_rva)?;
    data.get(file_off..file_off.checked_add(size)?)
}

fn collect_resource_by_type<'a>(
    data: &'a [u8],
    sections: &[Section],
    rsrc_base: usize,
    wanted_type: u32,
) -> Vec<(u32, &'a [u8])> {
    let mut found = Vec::new();
    for (type_id, is_dir, type_rel) in iter_resource_entries(data, rsrc_base, 0) {
        if !is_dir || type_id != wanted_type {
            continue;
        }
        for (res_id, is_lang_dir, name_rel) in iter_resource_entries(data, rsrc_base, type_rel) {
            if !is_lang_dir {
                continue;
            }
            if let Some((_, false, leaf_rel)) = iter_resource_entries(data, rsrc_base, name_rel).into_iter().next()
                && let Some(bytes) = read_resource_leaf(data, sections, rsrc_base, leaf_rel)
            {
                found.push((res_id, bytes));
            }
        }
    }
    found
}

const fn align4(offset: usize) -> usize {
    (offset + 3) & !3
}

fn read_utf16_nul(data: &[u8], start: usize, limit: usize) -> Option<(String, usize)> {
    let end = limit.min(data.len());
    let mut pos = start;
    let mut units = Vec::new();
    while pos + 2 <= end {
        let unit = u16::from_le_bytes([data[pos], data[pos + 1]]);
        pos += 2;
        if unit == 0 {
            return Some((String::from_utf16_lossy(&units), pos));
        }
        units.push(unit);
        if units.len() > 256 {
            break;
        }
    }
    if units.is_empty() { None } else { Some((String::from_utf16_lossy(&units), pos)) }
}

fn parse_version_block(data: &[u8], start: usize, limit: usize, out: &mut BTreeMap<String, String>, depth: u8) {
    if depth > 6 || start + 6 > limit || limit > data.len() {
        return;
    }
    let Some(w_length) = read_u16(data, start) else { return };
    let Some(w_value_len) = read_u16(data, start + 2) else { return };
    let Some(w_type) = read_u16(data, start + 4) else { return };
    let block_len = usize::from(w_length);
    if block_len < 6 {
        return;
    }
    let block_end = start.saturating_add(block_len).min(limit);
    let Some((key, after_key)) = read_utf16_nul(data, start + 6, block_end) else { return };
    let val_start = align4(after_key);

    // Leaf string inside a StringTable (depth 3: VS_VERSION_INFO -> StringFileInfo -> LangTable -> String)
    if depth >= 3 && w_type == 1 {
        let val_bytes = usize::from(w_value_len).saturating_mul(2);
        let val_limit = if val_bytes > 0 { val_start.saturating_add(val_bytes).min(block_end) } else { block_end };
        if let Some((val, _)) = read_utf16_nul(data, val_start, val_limit) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.entry(key).or_insert_with(|| trimmed.to_owned());
            }
        }
        return;
    }

    let val_size_bytes =
        if w_type == 1 { usize::from(w_value_len).saturating_mul(2) } else { usize::from(w_value_len) };
    let mut cursor = align4(val_start.saturating_add(val_size_bytes));
    while cursor + 6 <= block_end {
        let Some(child_len) = read_u16(data, cursor) else { break };
        let child_size = usize::from(child_len);
        if child_size < 6 {
            break;
        }
        let child_end = cursor.saturating_add(child_size).min(block_end);
        parse_version_block(data, cursor, child_end, out, depth + 1);
        let next = align4(child_end);
        if next <= cursor {
            break;
        }
        cursor = next;
    }
}

fn extract_version_info(data: &[u8], sections: &[Section], rsrc_rva: u32) -> VersionInfo {
    let Some(rsrc_base) = rva_to_file_offset(sections, rsrc_rva) else {
        return VersionInfo::default();
    };
    let resources = collect_resource_by_type(data, sections, rsrc_base, RT_VERSION);
    let Some((_, raw)) = resources.first() else {
        return VersionInfo::default();
    };
    let mut strings = BTreeMap::new();
    parse_version_block(raw, 0, raw.len(), &mut strings, 0);
    VersionInfo {
        product_name: strings.get("ProductName").cloned(),
        company_name: strings.get("CompanyName").cloned(),
        file_description: strings.get("FileDescription").cloned(),
        original_filename: strings.get("OriginalFilename").cloned(),
        internal_name: strings.get("InternalName").cloned(),
        file_version: strings.get("FileVersion").or_else(|| strings.get("ProductVersion")).cloned(),
    }
}

fn extract_best_icon(data: &[u8], sections: &[Section], rsrc_rva: u32) -> Option<ExtractedIcon> {
    let rsrc_base = rva_to_file_offset(sections, rsrc_rva)?;
    let icons = collect_resource_by_type(data, sections, rsrc_base, RT_ICON);
    let groups = collect_resource_by_type(data, sections, rsrc_base, RT_GROUP_ICON);

    let mut best: Option<(u32, ExtractedIcon)> = None;
    for (_, grp) in groups {
        if grp.len() < 6 {
            continue;
        }
        let count = usize::from(read_u16(grp, 4).unwrap_or(0)).min(64);
        for i in 0..count {
            let off = 6 + i * 14;
            if grp.len() < off + 14 {
                break;
            }
            let width = if grp[off] == 0 { 256 } else { u16::from(grp[off]) };
            let height = if grp[off + 1] == 0 { 256 } else { u16::from(grp[off + 1]) };
            let bit_count = u32::from(read_u16(grp, off + 6).unwrap_or(32));
            let icon_id = u32::from(read_u16(grp, off + 12).unwrap_or(0));
            let Some((_, payload)) = icons.iter().find(|&&(id, _)| id == icon_id) else {
                continue;
            };
            let is_png = payload.starts_with(&PNG_MAGIC);
            let score = u32::from(width) * u32::from(height) * 64 + bit_count + u32::from(is_png) * 1024;
            let bytes = if is_png {
                payload.to_vec()
            } else {
                wrap_dib_as_ico(
                    grp[off],
                    grp[off + 1],
                    grp[off + 2],
                    read_u16(grp, off + 4).unwrap_or(1),
                    read_u16(grp, off + 6).unwrap_or(32),
                    payload,
                )
            };
            let candidate = ExtractedIcon { width, height, is_png, bytes };
            if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
                best = Some((score, candidate));
            }
        }
    }
    best.map(|(_, icon)| icon)
}

fn wrap_dib_as_ico(w_byte: u8, h_byte: u8, color_count: u8, planes: u16, bpp: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + payload.len());
    out.extend_from_slice(&0_u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1_u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&1_u16.to_le_bytes()); // count = 1
    out.push(w_byte);
    out.push(h_byte);
    out.push(color_count);
    out.push(0); // reserved
    out.extend_from_slice(&planes.to_le_bytes());
    out.extend_from_slice(&bpp.to_le_bytes());
    let size = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&22_u32.to_le_bytes()); // offset right after 6+16 byte ICO header
    out.extend_from_slice(payload);
    out
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len() + 1;
    let mut i = 0;
    while i < limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn is_generic_product_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "setup" | "installer" | "install" | "bootstrap" | "bootstrapper" | "application" | "windows" | "update"
    )
}

fn read_sibling_runtimeconfig(exe_path: &Path) -> Option<Vec<u8>> {
    let stem = exe_path.file_stem()?.to_str()?;
    let rc_path = exe_path.parent()?.join(format!("{stem}.runtimeconfig.json"));
    let mut f = File::open(rc_path).ok()?;
    let mut buf = vec![0_u8; 64 * 1024];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

fn parse_major_after_version_key(slice: &[u8]) -> Option<u8> {
    let ver_pos = find_bytes(slice, b"\"version\"")?;
    let tail = &slice[ver_pos + 9..];
    let colon = tail.iter().position(|&b| b == b':')?;
    let after_colon = &tail[colon + 1..];
    let q = after_colon.iter().position(|&b| b == b'"')?;
    let digits = &after_colon[q + 1..];
    let dot = digits.iter().position(|&b| b == b'.')?;
    let major_str = std::str::from_utf8(&digits[..dot]).ok()?.trim();
    let major: u8 = major_str.parse().ok()?;
    (6..=10).contains(&major).then_some(major)
}

fn detect_dotnet_major_in_slice(data: &[u8]) -> Option<u8> {
    const UTF16_HOSTFXR: &[u8] = b"h\0o\0s\0t\0f\0x\0r\0.\0d\0l\0l\0";
    for marker in [b"Microsoft.WindowsDesktop.App".as_slice(), b"Microsoft.NETCore.App".as_slice()] {
        if let Some(pos) = find_bytes(data, marker) {
            let end = pos.saturating_add(200).min(data.len());
            if let Some(major) = parse_major_after_version_key(&data[pos..end]) {
                return Some(major);
            }
            return Some(8);
        }
    }
    // Native C++ .NET apphost fallback (UTF-16LE hostfxr.dll / .NET Desktop Runtime strings).
    if find_bytes(data, b"hostfxr_main").is_some() || find_bytes(data, UTF16_HOSTFXR).is_some() {
        for major in (6_u8..=10_u8).rev() {
            let pat: Vec<u8> = format!("{major}.0.").encode_utf16().flat_map(u16::to_le_bytes).collect();
            if find_bytes(data, &pat).is_some() {
                return Some(major);
            }
        }
        return Some(8);
    }
    None
}

fn detect_dotnet_desktop_major(scan_bytes: &[u8], sibling_runtimeconfig: Option<&[u8]>) -> Option<u8> {
    if let Some(rc) = sibling_runtimeconfig
        && let Some(major) = detect_dotnet_major_in_slice(rc)
    {
        return Some(major);
    }
    detect_dotnet_major_in_slice(scan_bytes)
}

fn detect_electron_or_cef(imported_dlls: &[String], version: &VersionInfo) -> bool {
    if imported_dlls.iter().any(|d| matches!(d.as_str(), "libcef.dll" | "chrome_elf.dll" | "node.dll")) {
        return true;
    }
    version.original_filename.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("electron.exe"))
}

fn looks_like_setup_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("launcher") && !lower.contains("installer") && !lower.contains("setup") {
        return false;
    }
    lower.contains("setup")
        || lower.contains("install")
        || lower.contains("bootstrap")
        || lower.contains("redist")
        || lower.starts_with("vcredist")
}

fn classify_binary(
    is_dll: bool,
    section_names: &[String],
    version: &VersionInfo,
    scan_bytes: &[u8],
    file_name: Option<&str>,
) -> BinaryKind {
    if is_dll {
        return BinaryKind::DynamicLibrary;
    }
    let meta = version.searchable_text().to_ascii_lowercase();
    if section_names.iter().any(|s| s.eq_ignore_ascii_case(".wixburn"))
        || meta.contains("wix toolset")
        || find_bytes(scan_bytes, b"WixBundle").is_some()
    {
        return BinaryKind::Installer(InstallerFramework::WixBurn);
    }
    if meta.contains("inno setup")
        || find_bytes(scan_bytes, b"Inno Setup Setup Data").is_some()
        || find_bytes(scan_bytes, b"Inno Setup Messages").is_some()
    {
        return BinaryKind::Installer(InstallerFramework::InnoSetup);
    }
    if meta.contains("nullsoft")
        || find_bytes(scan_bytes, b"\xef\xbe\xad\xdeNullsoftInst").is_some()
        || find_bytes(scan_bytes, b"Nullsoft Install System").is_some()
    {
        return BinaryKind::Installer(InstallerFramework::Nsis);
    }
    if meta.contains("installshield") || find_bytes(scan_bytes, b"InstallShield").is_some() {
        return BinaryKind::Installer(InstallerFramework::InstallShield);
    }
    if meta.contains("squirrel")
        || version.original_filename.as_deref().is_some_and(|f| f.eq_ignore_ascii_case("squirrel.exe"))
        || find_bytes(scan_bytes, b"SquirrelAwareVersion").is_some()
    {
        return BinaryKind::Installer(InstallerFramework::Squirrel);
    }
    if find_bytes(scan_bytes, b";!@Install@!UTF-8!").is_some() || find_bytes(scan_bytes, b"7-Zip SFX").is_some() {
        return BinaryKind::Installer(InstallerFramework::SevenZipSfx);
    }
    if version.file_description.as_deref().is_some_and(looks_like_setup_filename)
        || version.original_filename.as_deref().is_some_and(looks_like_setup_filename)
        || file_name.is_some_and(looks_like_setup_filename)
    {
        return BinaryKind::Installer(InstallerFramework::GenericSetup);
    }
    BinaryKind::PortableApp
}

/// Detect known kernel/user-space anti-cheat modules from binary metadata, imports, and sibling files.
#[must_use]
pub fn detect_anti_cheat(
    imported_dlls: &[String],
    version: &VersionInfo,
    source_path: &Path,
) -> Option<AntiCheatAdvisory> {
    let mut signals = version.searchable_text().to_ascii_lowercase();
    if let Some(name) = source_path.file_name().and_then(|n| n.to_str()) {
        signals.push(' ');
        signals.push_str(&name.to_ascii_lowercase());
    }
    for dll in imported_dlls {
        signals.push(' ');
        signals.push_str(dll);
    }
    if let Some(parent) = source_path.parent()
        && let Ok(entries) = std::fs::read_dir(parent)
    {
        for entry in entries.flatten().take(128) {
            if let Some(n) = entry.file_name().to_str() {
                signals.push(' ');
                signals.push_str(&n.to_ascii_lowercase());
            }
        }
    }

    if signals.contains("vanguard") || signals.contains("vgk.sys") || signals.contains("valorant") {
        return Some(AntiCheatAdvisory {
            kind: AntiCheatKind::RiotVanguard,
            supported: false,
            summary: "This title uses Riot Vanguard, which blocks non-Windows operating systems at the driver level."
                .to_owned(),
        });
    }
    if signals.contains("faceit.sys") || signals.contains("faceit anticheat") {
        return Some(AntiCheatAdvisory {
            kind: AntiCheatKind::Faceit,
            supported: false,
            summary: "FACEIT Anti-Cheat requires a Windows kernel driver and cannot run online matches here."
                .to_owned(),
        });
    }
    if signals.contains("eaanticheat") || signals.contains("javelin") {
        return Some(AntiCheatAdvisory {
            kind: AntiCheatKind::EaJavelin,
            supported: false,
            summary: "EA AntiCheat restricts online play on Linux systems; offline modes may still work.".to_owned(),
        });
    }
    if signals.contains("easyanticheat") {
        return Some(AntiCheatAdvisory {
            kind: AntiCheatKind::EasyAntiCheat,
            supported: true,
            summary: "Uses Easy Anti-Cheat — supported automatically when enabled by the game publisher.".to_owned(),
        });
    }
    if signals.contains("battleye") || signals.contains("beclient") {
        return Some(AntiCheatAdvisory {
            kind: AntiCheatKind::BattlEye,
            supported: true,
            summary: "Uses BattlEye — supported automatically when enabled by the game publisher.".to_owned(),
        });
    }
    None
}

/// Synthesize a complete, zero-configuration [`RuntimePlan`] from static PE inspection and any
/// matched curated [`AppRecipe`].
#[must_use]
pub fn synthesize_runtime_plan(pe: Option<&PeInfo>, recipe: Option<&AppRecipe>, file_name: &str) -> RuntimePlan {
    let mut engine = recipe.map_or(WindowsEngine::Wine11, |r| r.engine);
    let driver = recipe.map_or(GraphicsDriver::Wayland, |r| r.driver);
    let windows_version = recipe.map_or_else(|| "win10".to_owned(), |r| r.windows_version.to_owned());
    let realtime_audio = recipe.is_some_and(|r| r.realtime_audio);
    let umu_id = recipe.and_then(|r| r.umu_id).map(str::to_owned);

    let mut verbs: BTreeSet<String> =
        recipe.map_or_default(|r| r.runtime_verbs.iter().map(|v| (*v).to_owned()).collect());
    let mut dll_overrides: BTreeMap<String, String> =
        recipe.map_or_default(|r| r.dll_overrides.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect());
    let extra_args = Vec::new();
    let mut is_game = matches!(engine, WindowsEngine::GeProton);

    if let Some(info) = pe {
        let has_dll = |needle: &str| info.imported_dlls.iter().any(|d| d == needle);
        let has_prefix = |prefix: &str| info.imported_dlls.iter().any(|d| d.starts_with(prefix));

        if has_dll("d3d12.dll") {
            verbs.insert("vkd3d".to_owned());
            dll_overrides.entry("d3d12".to_owned()).or_insert_with(|| "native,builtin".to_owned());
            dll_overrides.entry("dxgi".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        }
        if has_dll("d3d11.dll")
            || has_dll("d3d10.dll")
            || has_dll("d3d10_1.dll")
            || has_dll("d3d9.dll")
            || has_dll("dxgi.dll")
        {
            verbs.insert("dxvk".to_owned());
            dll_overrides.entry("d3d11".to_owned()).or_insert_with(|| "native,builtin".to_owned());
            dll_overrides.entry("dxgi".to_owned()).or_insert_with(|| "native,builtin".to_owned());
        }
        if has_dll("vcruntime140.dll") || has_dll("vcruntime140_1.dll") || has_dll("msvcp140.dll") {
            verbs.insert("vcrun2022".to_owned());
        }
        if has_dll("msvcr120.dll") || has_dll("msvcp120.dll") {
            verbs.insert("vcrun2013".to_owned());
        }
        if has_dll("msvcr100.dll") || has_dll("msvcp100.dll") {
            verbs.insert("vcrun2010".to_owned());
        }
        if let Some(major) = info.dotnet_desktop_major {
            verbs.insert(format!("dotnetdesktop{major}"));
        } else if info.is_dotnet || has_dll("mscoree.dll") {
            if has_dll("hostfxr.dll") || has_dll("coreclr.dll") {
                verbs.insert("dotnetdesktop8".to_owned());
            } else {
                verbs.insert("dotnet48".to_owned());
            }
        }
        if has_dll("webview2loader.dll") {
            verbs.insert("webview2".to_owned());
        }
        if has_prefix("xaudio2_") || has_dll("x3daudio1_7.dll") {
            verbs.insert("faudio".to_owned());
        }

        let game_import_signal = has_prefix("steam_api")
            || has_prefix("xinput")
            || has_dll("dinput8.dll")
            || has_prefix("xaudio2_")
            || has_dll("eos-sdk-win64-shipping.dll")
            || has_dll("bink2w64.dll")
            || has_dll("physx3_x64.dll");
        let media_foundation = has_dll("mfplat.dll") || has_dll("mfreadwrite.dll");

        if game_import_signal {
            is_game = true;
            if recipe.is_none() {
                engine = WindowsEngine::GeProton;
            }
        } else if media_foundation && recipe.is_none() {
            // GE-Proton ships clean Media Foundation codec support out of the box.
            engine = WindowsEngine::GeProton;
        }
    }

    if file_name.to_ascii_lowercase().contains("game") && recipe.is_none() {
        is_game = true;
    }

    RuntimePlan {
        engine,
        driver,
        windows_version,
        runtime_verbs: verbs.into_iter().collect(),
        dll_overrides,
        extra_args,
        realtime_audio,
        is_game,
        umu_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_version_node(key: &str, w_type: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0_u16.to_le_bytes()); // length placeholder
        let w_val_len = if w_type == 1 {
            u16::try_from(value.len() / 2).unwrap_or(0)
        } else {
            u16::try_from(value.len()).unwrap_or(0)
        };
        buf.extend_from_slice(&w_val_len.to_le_bytes());
        buf.extend_from_slice(&w_type.to_le_bytes());
        for u in key.encode_utf16() {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf.extend_from_slice(&0_u16.to_le_bytes());
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        buf.extend_from_slice(value);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        for child in children {
            buf.extend_from_slice(child);
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
        }
        let len = u16::try_from(buf.len()).unwrap_or(u16::MAX);
        buf[0..2].copy_from_slice(&len.to_le_bytes());
        buf
    }

    fn utf16_bytes(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for u in s.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    fn build_minimal_pe(machine: u16, pe64: bool, subsystem: u16, png_icon: Option<&[u8]>) -> Vec<u8> {
        let mut buf = vec![0_u8; 0x600];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        let num_sections: u16 = u16::from(png_icon.is_some());
        buf[0x86..0x88].copy_from_slice(&num_sections.to_le_bytes());
        let opt_size: u16 = if pe64 { 240 } else { 224 };
        buf[0x94..0x96].copy_from_slice(&opt_size.to_le_bytes());
        let opt = 0x98;
        let magic = if pe64 { PE32_PLUS_MAGIC } else { PE32_MAGIC };
        buf[opt..opt + 2].copy_from_slice(&magic.to_le_bytes());
        buf[opt + 68..opt + 70].copy_from_slice(&subsystem.to_le_bytes());
        let num_rva_off = opt + if pe64 { 108 } else { 92 };
        buf[num_rva_off..num_rva_off + 4].copy_from_slice(&16_u32.to_le_bytes());

        if let Some(icon_bytes) = png_icon {
            let dd = opt + if pe64 { 112 } else { 96 };
            buf[dd + 16..dd + 20].copy_from_slice(&0x1000_u32.to_le_bytes()); // rsrc RVA
            buf[dd + 20..dd + 24].copy_from_slice(&0x300_u32.to_le_bytes()); // rsrc size

            let sec = opt + usize::from(opt_size);
            buf[sec..sec + 5].copy_from_slice(b".rsrc");
            buf[sec + 8..sec + 12].copy_from_slice(&0x300_u32.to_le_bytes()); // virtual size
            buf[sec + 12..sec + 16].copy_from_slice(&0x1000_u32.to_le_bytes()); // virtual addr
            buf[sec + 16..sec + 20].copy_from_slice(&0x300_u32.to_le_bytes()); // raw size
            buf[sec + 20..sec + 24].copy_from_slice(&0x200_u32.to_le_bytes()); // raw ptr

            let r = 0x200;
            // Root dir: 2 ID entries (RT_ICON=3 @ 0x40, RT_GROUP_ICON=14 @ 0x80)
            buf[r + 14..r + 16].copy_from_slice(&2_u16.to_le_bytes());
            buf[r + 16..r + 20].copy_from_slice(&RT_ICON.to_le_bytes());
            buf[r + 20..r + 24].copy_from_slice(&(0x8000_0040_u32).to_le_bytes());
            buf[r + 24..r + 28].copy_from_slice(&RT_GROUP_ICON.to_le_bytes());
            buf[r + 28..r + 32].copy_from_slice(&(0x8000_0080_u32).to_le_bytes());

            // RT_ICON name dir @ 0x40 -> id 1 -> lang dir @ 0x60 -> leaf @ 0xc0
            buf[r + 0x40 + 14..r + 0x40 + 16].copy_from_slice(&1_u16.to_le_bytes());
            buf[r + 0x40 + 16..r + 0x40 + 20].copy_from_slice(&1_u32.to_le_bytes());
            buf[r + 0x40 + 20..r + 0x40 + 24].copy_from_slice(&(0x8000_0060_u32).to_le_bytes());
            buf[r + 0x60 + 14..r + 0x60 + 16].copy_from_slice(&1_u16.to_le_bytes());
            buf[r + 0x60 + 16..r + 0x60 + 20].copy_from_slice(&1033_u32.to_le_bytes());
            buf[r + 0x60 + 20..r + 0x60 + 24].copy_from_slice(&0xc0_u32.to_le_bytes());

            // RT_GROUP_ICON name dir @ 0x80 -> id 1 -> lang dir @ 0xa0 -> leaf @ 0xd0
            buf[r + 0x80 + 14..r + 0x80 + 16].copy_from_slice(&1_u16.to_le_bytes());
            buf[r + 0x80 + 16..r + 0x80 + 20].copy_from_slice(&1_u32.to_le_bytes());
            buf[r + 0x80 + 20..r + 0x80 + 24].copy_from_slice(&(0x8000_00a0_u32).to_le_bytes());
            buf[r + 0xa0 + 14..r + 0xa0 + 16].copy_from_slice(&1_u16.to_le_bytes());
            buf[r + 0xa0 + 16..r + 0xa0 + 20].copy_from_slice(&1033_u32.to_le_bytes());
            buf[r + 0xa0 + 20..r + 0xa0 + 24].copy_from_slice(&0xd0_u32.to_le_bytes());

            // Icon payload @ r+0x120 (RVA 0x1120)
            let icon_len = u32::try_from(icon_bytes.len()).unwrap_or(0);
            buf[r + 0xc0..r + 0xc4].copy_from_slice(&0x1120_u32.to_le_bytes());
            buf[r + 0xc4..r + 0xc8].copy_from_slice(&icon_len.to_le_bytes());
            buf[r + 0x120..r + 0x120 + icon_bytes.len()].copy_from_slice(icon_bytes);

            // Group icon @ r+0x100 (RVA 0x1100): 1 entry, 256x256 (0, 0), 32bpp, icon_id=1
            buf[r + 0xd0..r + 0xd4].copy_from_slice(&0x1100_u32.to_le_bytes());
            buf[r + 0xd4..r + 0xd8].copy_from_slice(&20_u32.to_le_bytes());
            let g = r + 0x100;
            buf[g + 2..g + 4].copy_from_slice(&1_u16.to_le_bytes()); // type ICO
            buf[g + 4..g + 6].copy_from_slice(&1_u16.to_le_bytes()); // count 1
            buf[g + 6] = 0; // 256 px
            buf[g + 7] = 0; // 256 px
            buf[g + 12..g + 14].copy_from_slice(&32_u16.to_le_bytes());
            buf[g + 18..g + 20].copy_from_slice(&1_u16.to_le_bytes()); // icon id 1
        }
        buf
    }

    #[test]
    fn inspects_pe32_and_pe64_and_extracts_embedded_png_icon() {
        let mut fake_png = PNG_MAGIC.to_vec();
        fake_png.extend_from_slice(b"IHDR-neodesk-test");
        let pe64 = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, Some(&fake_png));
        let info = inspect(&pe64).expect("valid PE32+");
        assert_eq!(info.arch, Architecture::X86_64);
        assert!(info.is_64bit);
        assert_eq!(info.subsystem, Subsystem::Gui);
        assert!(!info.is_dll);
        assert_eq!(info.binary_kind, BinaryKind::PortableApp);
        let icon = info.best_icon.expect("extracted 256x256 PNG icon");
        assert_eq!((icon.width, icon.height, icon.is_png), (256, 256, true));
        assert_eq!(icon.bytes, fake_png);

        let pe32 = build_minimal_pe(MACHINE_X86, false, SUBSYSTEM_WINDOWS_CUI, None);
        let info32 = inspect(&pe32).expect("valid PE32");
        assert_eq!(info32.arch, Architecture::X86);
        assert!(!info32.is_64bit);
        assert_eq!(info32.subsystem, Subsystem::Console);
        assert!(info32.best_icon.is_none());
    }

    #[test]
    fn parses_vs_version_info_imports_clr_and_installer_fingerprints() {
        let fixed_info = vec![0_u8; 52];
        let s_prod = encode_version_node("ProductName", 1, &utf16_bytes("Super Synth Pro"), &[]);
        let s_comp = encode_version_node("CompanyName", 1, &utf16_bytes("Acme Audio"), &[]);
        let s_desc = encode_version_node("FileDescription", 1, &utf16_bytes("Super Synth Setup"), &[]);
        let s_ver = encode_version_node("FileVersion", 1, &utf16_bytes("4.2.1"), &[]);
        let lang_tbl = encode_version_node("040904b0", 1, &[], &[s_prod, s_comp, s_desc, s_ver]);
        let sfi = encode_version_node("StringFileInfo", 1, &[], &[lang_tbl]);
        let ver_blob = encode_version_node("VS_VERSION_INFO", 0, &fixed_info, &[sfi]);

        let mut buf = vec![0_u8; 0x1200];
        buf[0..2].copy_from_slice(b"MZ");
        buf[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        buf[0x80..0x84].copy_from_slice(b"PE\0\0");
        buf[0x84..0x86].copy_from_slice(&MACHINE_AMD64.to_le_bytes());
        buf[0x86..0x88].copy_from_slice(&2_u16.to_le_bytes()); // 2 sections: .rdata + .rsrc
        buf[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
        let opt = 0x98;
        buf[opt..opt + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
        buf[opt + 68..opt + 70].copy_from_slice(&SUBSYSTEM_WINDOWS_GUI.to_le_bytes());
        buf[opt + 108..opt + 112].copy_from_slice(&16_u32.to_le_bytes());
        let dd = opt + 112;
        buf[dd + 8..dd + 12].copy_from_slice(&0x2000_u32.to_le_bytes()); // Import Table RVA
        buf[dd + 12..dd + 16].copy_from_slice(&0x100_u32.to_le_bytes());
        buf[dd + 16..dd + 20].copy_from_slice(&0x3000_u32.to_le_bytes()); // Resource Table RVA
        buf[dd + 20..dd + 24].copy_from_slice(&0x600_u32.to_le_bytes());
        buf[dd + 14 * 8..dd + 14 * 8 + 4].copy_from_slice(&0x2080_u32.to_le_bytes()); // CLR header RVA
        buf[dd + 14 * 8 + 4..dd + 14 * 8 + 8].copy_from_slice(&72_u32.to_le_bytes());

        // Section 0: .rdata @ file 0x300, RVA 0x2000
        let sec0 = opt + 240;
        buf[sec0..sec0 + 6].copy_from_slice(b".rdata");
        buf[sec0 + 8..sec0 + 12].copy_from_slice(&0x200_u32.to_le_bytes());
        buf[sec0 + 12..sec0 + 16].copy_from_slice(&0x2000_u32.to_le_bytes());
        buf[sec0 + 16..sec0 + 20].copy_from_slice(&0x200_u32.to_le_bytes());
        buf[sec0 + 20..sec0 + 24].copy_from_slice(&0x300_u32.to_le_bytes());

        // Import descriptors at 0x300: d3d12.dll and vcruntime140.dll
        let imp = 0x300;
        buf[imp + 12..imp + 16].copy_from_slice(&0x2060_u32.to_le_bytes());
        buf[imp + 20 + 12..imp + 20 + 16].copy_from_slice(&0x2070_u32.to_le_bytes());
        buf[imp + 0x60..imp + 0x60 + 10].copy_from_slice(b"D3D12.DLL\0");
        buf[imp + 0x70..imp + 0x70 + 17].copy_from_slice(b"VCRUNTIME140.dll\0");

        // Section 1: .rsrc @ file 0x500, RVA 0x3000
        let sec1 = sec0 + 40;
        buf[sec1..sec1 + 5].copy_from_slice(b".rsrc");
        buf[sec1 + 8..sec1 + 12].copy_from_slice(&0x600_u32.to_le_bytes());
        buf[sec1 + 12..sec1 + 16].copy_from_slice(&0x3000_u32.to_le_bytes());
        buf[sec1 + 16..sec1 + 20].copy_from_slice(&0x600_u32.to_le_bytes());
        buf[sec1 + 20..sec1 + 24].copy_from_slice(&0x500_u32.to_le_bytes());

        let r = 0x500;
        buf[r + 14..r + 16].copy_from_slice(&1_u16.to_le_bytes());
        buf[r + 16..r + 20].copy_from_slice(&RT_VERSION.to_le_bytes());
        buf[r + 20..r + 24].copy_from_slice(&(0x8000_0040_u32).to_le_bytes());
        buf[r + 0x40 + 14..r + 0x40 + 16].copy_from_slice(&1_u16.to_le_bytes());
        buf[r + 0x40 + 16..r + 0x40 + 20].copy_from_slice(&1_u32.to_le_bytes());
        buf[r + 0x40 + 20..r + 0x40 + 24].copy_from_slice(&(0x8000_0060_u32).to_le_bytes());
        buf[r + 0x60 + 14..r + 0x60 + 16].copy_from_slice(&1_u16.to_le_bytes());
        buf[r + 0x60 + 16..r + 0x60 + 20].copy_from_slice(&1033_u32.to_le_bytes());
        buf[r + 0x60 + 20..r + 0x60 + 24].copy_from_slice(&0x80_u32.to_le_bytes());
        buf[r + 0x80..r + 0x84].copy_from_slice(&0x3100_u32.to_le_bytes());
        buf[r + 0x84..r + 0x88].copy_from_slice(&u32::try_from(ver_blob.len()).unwrap_or(0).to_le_bytes());
        buf[r + 0x100..r + 0x100 + ver_blob.len()].copy_from_slice(&ver_blob);
        // Append Inno Setup signature in overlay
        buf[0x1000..0x1015].copy_from_slice(b"Inno Setup Setup Data");

        let info = inspect(&buf).expect("rich PE");
        assert_eq!(info.version.product_name.as_deref(), Some("Super Synth Pro"));
        assert_eq!(info.version.company_name.as_deref(), Some("Acme Audio"));
        assert_eq!(info.version.file_version.as_deref(), Some("4.2.1"));
        assert_eq!(info.version.best_display_name(), Some("Super Synth Pro"));
        assert_eq!(info.imported_dlls, vec!["d3d12.dll", "vcruntime140.dll"]);
        assert!(info.is_dotnet);
        assert_eq!(info.binary_kind, BinaryKind::Installer(InstallerFramework::InnoSetup));

        let plan = synthesize_runtime_plan(Some(&info), None, "setup.exe");
        assert!(plan.runtime_verbs.contains(&"vkd3d".to_owned()));
        assert!(plan.runtime_verbs.contains(&"vcrun2022".to_owned()));
        assert!(plan.runtime_verbs.contains(&"dotnet48".to_owned()));
        assert_eq!(plan.dll_overrides.get("d3d12").map(String::as_str), Some("native,builtin"));
    }

    #[test]
    fn detects_ole2_msi_metadata_and_anti_cheat_advisories() {
        let mut msi = OLE2_MAGIC.to_vec();
        msi.extend_from_slice(b"paddingProductName\0Acme Studio\0Manufacturer\0Acme Corp\0");
        let meta = inspect_msi(&msi).expect("valid OLE2");
        assert_eq!(meta.product_name.as_deref(), Some("Acme Studio"));
        assert_eq!(meta.company_name.as_deref(), Some("Acme Corp"));

        let v = VersionInfo { product_name: Some("VALORANT".to_owned()), ..VersionInfo::default() };
        let adv = detect_anti_cheat(&[], &v, Path::new("/tmp/valorant.exe")).expect("vanguard");
        assert_eq!(adv.kind, AntiCheatKind::RiotVanguard);
        assert!(!adv.supported);

        let eac =
            detect_anti_cheat(&["easyanticheat_eos.dll".to_owned()], &VersionInfo::default(), Path::new("/tmp/g.exe"))
                .expect("eac");
        assert_eq!(eac.kind, AntiCheatKind::EasyAntiCheat);
        assert!(eac.supported);
    }

    #[test]
    fn detects_modern_dotnet_single_file_apphost_version() {
        let mut pe = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, None);
        pe.extend_from_slice(
            br#"{"runtimeOptions":{"frameworks":[{"name":"Microsoft.WindowsDesktop.App","version":"9.0.0"}]}}"#,
        );
        let info = inspect(&pe).expect("dotnet 9 apphost PE");
        assert!(info.is_dotnet);
        assert_eq!(info.dotnet_desktop_major, Some(9));
        let plan = synthesize_runtime_plan(Some(&info), None, "PKHeX.exe");
        assert!(plan.runtime_verbs.contains(&"dotnetdesktop9".to_owned()));
        assert!(!plan.runtime_verbs.contains(&"dotnet48".to_owned()));
    }

    #[test]
    fn rejects_non_pe_and_truncated_inputs() {
        assert_eq!(inspect(b"short"), Err(PeError::Truncated("DOS header")));
        assert_eq!(inspect(&[0_u8; 128]), Err(PeError::NotPe("missing MZ signature")));

        // Malformed / adversarial PE headers (issue #93)
        let mut bad_lfanew = vec![0_u8; 0x100];
        bad_lfanew[0..2].copy_from_slice(b"MZ");
        bad_lfanew[0x3c..0x40].copy_from_slice(&0xFFFF_u32.to_le_bytes());
        assert!(inspect(&bad_lfanew).is_err());

        let mut bad_pe_sig = vec![0_u8; 0x200];
        bad_pe_sig[0..2].copy_from_slice(b"MZ");
        bad_pe_sig[0x3c..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        bad_pe_sig[0x80..0x84].copy_from_slice(b"NOPE");
        assert!(inspect(&bad_pe_sig).is_err());

        let mut bad_opt_magic = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, None);
        bad_opt_magic[0x98..0x9a].copy_from_slice(&0xDEAD_u16.to_le_bytes());
        assert!(inspect(&bad_opt_magic).is_err());

        // Malformed MSI returns None
        assert!(inspect_msi(b"not-ole2").is_none());
        assert!(inspect_msi(&OLE2_MAGIC).is_some());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn classifies_all_installer_frameworks_dib_icons_anticheat_and_runtime_plans() {
        // DIB (non-PNG) icon gets wrapped into valid .ico container
        let dib_payload = vec![40_u8, 0, 0, 0, 32, 0, 0, 0, 64, 0, 0, 0, 1, 0, 32, 0];
        let pe_dib = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, Some(&dib_payload));
        let info_dib = inspect(&pe_dib).expect("pe with dib icon");
        let icon = info_dib.best_icon.as_ref().expect("dib icon");
        assert!(!icon.is_png);
        assert_eq!(&icon.bytes[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(icon.bytes.len(), 22 + dib_payload.len());

        // Every installer framework classifier + DLL + Electron/CEF detection
        let empty_v = VersionInfo::default();
        assert_eq!(classify_binary(true, &[], &empty_v, b"", None), BinaryKind::DynamicLibrary);
        assert_eq!(
            classify_binary(false, &[".wixburn".into()], &empty_v, b"", None),
            BinaryKind::Installer(InstallerFramework::WixBurn)
        );
        assert_eq!(
            classify_binary(false, &[], &empty_v, b"\xef\xbe\xad\xdeNullsoftInst", None),
            BinaryKind::Installer(InstallerFramework::Nsis)
        );
        assert_eq!(
            classify_binary(false, &[], &empty_v, b"InstallShield", None),
            BinaryKind::Installer(InstallerFramework::InstallShield)
        );
        assert_eq!(
            classify_binary(false, &[], &empty_v, b"SquirrelAwareVersion", None),
            BinaryKind::Installer(InstallerFramework::Squirrel)
        );
        assert_eq!(
            classify_binary(false, &[], &empty_v, b";!@Install@!UTF-8!", None),
            BinaryKind::Installer(InstallerFramework::SevenZipSfx)
        );
        assert_eq!(
            classify_binary(false, &[], &empty_v, b"", Some("MyApp_Setup.exe")),
            BinaryKind::Installer(InstallerFramework::GenericSetup)
        );
        assert_eq!(classify_binary(false, &[], &empty_v, b"", Some("MyLauncher.exe")), BinaryKind::PortableApp);
        assert!(is_generic_product_name("Setup"));
        assert!(!is_generic_product_name("Blender"));
        assert!(detect_electron_or_cef(&["libcef.dll".into()], &empty_v));
        assert!(detect_electron_or_cef(
            &[],
            &VersionInfo { original_filename: Some("Electron.exe".into()), ..VersionInfo::default() }
        ));

        // All anti-cheat advisories
        assert_eq!(
            detect_anti_cheat(&["faceit.sys".into()], &empty_v, Path::new("/tmp/f.exe")).unwrap().kind,
            AntiCheatKind::Faceit
        );
        assert_eq!(
            detect_anti_cheat(&["eaanticheat.dll".into()], &empty_v, Path::new("/tmp/e.exe")).unwrap().kind,
            AntiCheatKind::EaJavelin
        );
        assert_eq!(
            detect_anti_cheat(&["beclient_x64.dll".into()], &empty_v, Path::new("/tmp/b.exe")).unwrap().kind,
            AntiCheatKind::BattlEye
        );
        assert!(detect_anti_cheat(&[], &empty_v, Path::new("/tmp/clean.exe")).is_none());

        // Synthesize runtime plan for DX11 + VC2013/2010 + WebView2 + FAudio + hostfxr + Steam game + MediaFoundation
        let mut game_pe = info_dib.clone();
        game_pe.imported_dlls = vec![
            "d3d11.dll".into(),
            "msvcr120.dll".into(),
            "msvcr100.dll".into(),
            "webview2loader.dll".into(),
            "xaudio2_9.dll".into(),
            "steam_api64.dll".into(),
            "hostfxr.dll".into(),
        ];
        game_pe.is_dotnet = true;
        let plan = synthesize_runtime_plan(Some(&game_pe), None, "CoolGame.exe");
        assert_eq!(plan.engine, WindowsEngine::GeProton);
        assert!(plan.is_game);
        for verb in ["dxvk", "vcrun2013", "vcrun2010", "webview2", "faudio", "dotnetdesktop8"] {
            assert!(plan.runtime_verbs.contains(&verb.to_owned()), "missing {verb}");
        }

        let mut mf_pe = info_dib;
        mf_pe.imported_dlls = vec!["mfplat.dll".into()];
        let mf_plan = synthesize_runtime_plan(Some(&mf_pe), None, "VideoTool.exe");
        assert_eq!(mf_plan.engine, WindowsEngine::GeProton);

        // inspect_path small file + sibling .runtimeconfig.json + setup filename heuristic
        let tmp = tempfile::tempdir().expect("tempdir");
        let exe = tmp.path().join("WidgetSetup.exe");
        let pe = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, None);
        std::fs::write(&exe, &pe).unwrap();
        std::fs::write(
            tmp.path().join("WidgetSetup.runtimeconfig.json"),
            r#"{"runtimeOptions":{"framework":{"name":"Microsoft.WindowsDesktop.App","version":"8.0.11"}}}"#,
        )
        .unwrap();
        let disk_info = inspect_path(&exe).expect("inspect_path small");
        assert_eq!(disk_info.dotnet_desktop_major, Some(8));
        assert_eq!(disk_info.binary_kind, BinaryKind::Installer(InstallerFramework::GenericSetup));

        // inspect_path bounded (>32 MiB sparse file) exercising bounded header, .rsrc, and head/tail windows
        let big_exe = tmp.path().join("HugeInno.exe");
        {
            use std::io::Write as _;
            let mut f = File::create(&big_exe).unwrap();
            let mut fake_png = PNG_MAGIC.to_vec();
            fake_png.extend_from_slice(b"IHDR-big");
            let big_pe = build_minimal_pe(MACHINE_AMD64, true, SUBSYSTEM_WINDOWS_GUI, Some(&fake_png));
            f.write_all(&big_pe).unwrap();
            f.seek(SeekFrom::Start(34 * 1024 * 1024)).unwrap();
            f.write_all(b"Inno Setup Setup Data").unwrap();
        }
        let big_info = inspect_path(&big_exe).expect("inspect_path bounded");
        assert_eq!(big_info.binary_kind, BinaryKind::Installer(InstallerFramework::InnoSetup));
        assert!(big_info.best_icon.is_some());
    }
}
