// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Windows PE32 / PE32+ (`.exe` / `.dll`) header, version metadata, and icon extractor.
//!
//! Parses DOS `MZ` + `PE\0\0` COFF/Optional headers, sections, and `.rsrc` resource trees without
//! any external C/Rust dependencies or `unsafe` code.

use std::fmt;

const DOS_MAGIC: [u8; 2] = *b"MZ";
const PE_SIGNATURE: [u8; 4] = *b"PE\0\0";
const PE32_MAGIC: u16 = 0x010b;
const PE32_PLUS_MAGIC: u16 = 0x020b;
const MACHINE_X86: u16 = 0x014c;
const MACHINE_AMD64: u16 = 0x8664;
const MACHINE_ARM64: u16 = 0xaa64;
const SUBSYSTEM_WINDOWS_GUI: u16 = 2;
const SUBSYSTEM_WINDOWS_CUI: u16 = 3;
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Errors returned when inspecting a Windows PE binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeError {
    /// File is too small to contain the expected structure.
    Truncated(&'static str),
    /// Missing DOS `MZ` header or `PE\0\0` signature.
    NotPe(&'static str),
    /// Optional header magic is neither PE32 nor PE32+.
    UnsupportedFormat(u16),
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(ctx) => write!(f, "truncated PE binary ({ctx})"),
            Self::NotPe(ctx) => write!(f, "not a valid Windows PE binary ({ctx})"),
            Self::UnsupportedFormat(magic) => write!(f, "unsupported PE optional header magic 0x{magic:04x}"),
        }
    }
}

impl std::error::Error for PeError {}

/// Target CPU architecture of a Windows PE binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// High-level inspection summary of a Windows `.exe` or `.dll`.
#[derive(Debug, Clone, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, Copy)]
struct Section {
    virtual_address: u32,
    virtual_size: u32,
    raw_size: u32,
    raw_ptr: u32,
}

impl Section {
    fn rva_to_offset(self, rva: u32) -> Option<usize> {
        let span = self.virtual_size.max(self.raw_size);
        let rel = rva.checked_sub(self.virtual_address)?;
        if rel >= span || rel >= self.raw_size {
            return None;
        }
        usize::try_from(self.raw_ptr.checked_add(rel)?).ok()
    }
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    let slice = data.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let slice = data.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Inspect raw bytes of a Windows `.exe` or `.dll` and extract architecture, subsystem, and best icon.
///
/// # Errors
/// Returns [`PeError`] if `data` is truncated, lacks `MZ`/`PE\0\0`, or uses an unsupported header magic.
pub fn inspect(data: &[u8]) -> Result<PeInfo, PeError> {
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

    // Data directory entry #2 is the Resource Table (RVA, Size).
    let dd_base = opt + if is_64bit { 112 } else { 96 };
    let rsrc_rva = read_u32(data, dd_base + 16).unwrap_or(0);
    let rsrc_size = read_u32(data, dd_base + 20).unwrap_or(0);

    let sec_table = opt.saturating_add(opt_size);
    let mut sections = Vec::with_capacity(num_sections.min(128));
    for idx in 0..num_sections.min(128) {
        let base = sec_table.saturating_add(idx * 40);
        if data.len() < base + 40 {
            break;
        }
        sections.push(Section {
            virtual_size: read_u32(data, base + 8).unwrap_or(0),
            virtual_address: read_u32(data, base + 12).unwrap_or(0),
            raw_size: read_u32(data, base + 16).unwrap_or(0),
            raw_ptr: read_u32(data, base + 20).unwrap_or(0),
        });
    }

    let best_icon = if rsrc_rva != 0 && rsrc_size != 0 { extract_best_icon(data, &sections, rsrc_rva) } else { None };

    Ok(PeInfo { arch, is_64bit, subsystem, is_dll: (characteristics & 0x2000) != 0, best_icon })
}

fn rva_to_file_offset(sections: &[Section], rva: u32) -> Option<usize> {
    sections.iter().find_map(|s| s.rva_to_offset(rva))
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rejects_non_pe_and_truncated_inputs() {
        assert_eq!(inspect(b"short"), Err(PeError::Truncated("DOS header")));
        assert_eq!(inspect(&[0_u8; 128]), Err(PeError::NotPe("missing MZ signature")));
    }
}
