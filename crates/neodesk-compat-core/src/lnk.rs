// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure-Rust Windows `.lnk` (`MS-SHLLINK`) binary shortcut parser.
//!
//! Replaces `winemenubuilder.exe` by reading Start Menu & Desktop `.lnk` files natively so NeoDesk
//! can extract target paths, working directories, arguments, and icons cleanly.

use std::fmt;

const HEADER_SIZE: u32 = 0x4c;
const SHELL_LINK_CLSID: [u8; 16] =
    [0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46];

const FLAG_HAS_LINK_TARGET_ID_LIST: u32 = 1 << 0;
const FLAG_HAS_LINK_INFO: u32 = 1 << 1;
const FLAG_HAS_NAME: u32 = 1 << 2;
const FLAG_HAS_RELATIVE_PATH: u32 = 1 << 3;
const FLAG_HAS_WORKING_DIR: u32 = 1 << 4;
const FLAG_HAS_ARGUMENTS: u32 = 1 << 5;
const FLAG_HAS_ICON_LOCATION: u32 = 1 << 6;
const FLAG_IS_UNICODE: u32 = 1 << 7;

/// Errors returned while parsing a Windows `.lnk` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LnkError {
    /// File ended before the expected header or section completed.
    Truncated(&'static str),
    /// Missing `0x4c` header size or `ShellLink` CLSID.
    InvalidHeader,
}

impl fmt::Display for LnkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated(ctx) => write!(f, "truncated Windows .lnk file ({ctx})"),
            Self::InvalidHeader => write!(f, "not a valid MS-SHLLINK .lnk file"),
        }
    }
}

impl std::error::Error for LnkError {}

/// Parsed Windows `.lnk` Shell Link metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShortcutLink {
    /// Local target path from `LinkInfo` (e.g. `C:\Program Files\App\app.exe`).
    pub target_path: Option<String>,
    /// Human description (`NAME_STRING`).
    pub description: Option<String>,
    /// Relative path (`RELATIVE_PATH`).
    pub relative_path: Option<String>,
    /// Working directory (`WORKING_DIR`).
    pub working_dir: Option<String>,
    /// Command-line arguments (`COMMAND_LINE_ARGUMENTS`).
    pub arguments: Option<String>,
    /// Icon resource path (`ICON_LOCATION`).
    pub icon_location: Option<String>,
    /// Zero-based icon index in `icon_location`.
    pub icon_index: i32,
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    let s = data.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    let s = data.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_counted_string(data: &[u8], off: &mut usize, unicode: bool) -> Result<String, LnkError> {
    let count = usize::from(read_u16(data, *off).ok_or(LnkError::Truncated("StringData count"))?);
    *off = off.saturating_add(2);
    let raw = if unicode {
        let byte_len = count.saturating_mul(2);
        let slice = data.get(*off..off.saturating_add(byte_len)).ok_or(LnkError::Truncated("UTF-16 StringData"))?;
        *off = off.saturating_add(byte_len);
        let units: Vec<u16> = slice.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        let slice = data.get(*off..off.saturating_add(count)).ok_or(LnkError::Truncated("ANSI StringData"))?;
        *off = off.saturating_add(count);
        String::from_utf8_lossy(slice).into_owned()
    };
    // Strip embedded/trailing NUL characters (NSIS and InstallShield often emit NUL-terminated
    // or single-NUL empty StringData fields, which would otherwise break POSIX execve()).
    Ok(raw.replace('\0', ""))
}

fn non_empty_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn read_nul_ansi(data: &[u8], start: usize) -> Option<String> {
    let tail = data.get(start..)?;
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

/// Parse a Windows `.lnk` (`MS-SHLLINK`) binary buffer.
///
/// # Errors
/// Returns [`LnkError`] if the buffer is truncated or lacks the standard `MS-SHLLINK` header.
pub fn parse(data: &[u8]) -> Result<ShortcutLink, LnkError> {
    if data.len() < 0x4c {
        return Err(LnkError::Truncated("ShellLinkHeader"));
    }
    if read_u32(data, 0) != Some(HEADER_SIZE) || data[4..20] != SHELL_LINK_CLSID {
        return Err(LnkError::InvalidHeader);
    }
    let flags = read_u32(data, 20).ok_or(LnkError::Truncated("LinkFlags"))?;
    let icon_index = i32::from_le_bytes([data[56], data[57], data[58], data[59]]);
    let unicode = (flags & FLAG_IS_UNICODE) != 0;
    let mut off = 0x4c_usize;

    if (flags & FLAG_HAS_LINK_TARGET_ID_LIST) != 0 {
        let list_size = usize::from(read_u16(data, off).ok_or(LnkError::Truncated("IDList size"))?);
        off = off.saturating_add(2).saturating_add(list_size);
        if off > data.len() {
            return Err(LnkError::Truncated("IDList body"));
        }
    }

    let mut link = ShortcutLink { icon_index, ..ShortcutLink::default() };

    if (flags & FLAG_HAS_LINK_INFO) != 0 {
        let info_size = usize::try_from(read_u32(data, off).ok_or(LnkError::Truncated("LinkInfoSize"))?)
            .map_err(|_| LnkError::Truncated("LinkInfoSize overflow"))?;
        let info = data.get(off..off.saturating_add(info_size)).ok_or(LnkError::Truncated("LinkInfo body"))?;
        if info.len() >= 28 {
            let info_flags = read_u32(info, 8).unwrap_or(0);
            if (info_flags & 1) != 0 {
                let base_off = usize::try_from(read_u32(info, 16).unwrap_or(0)).unwrap_or(0);
                let suffix_off = usize::try_from(read_u32(info, 24).unwrap_or(0)).unwrap_or(0);
                if let Some(mut path) = read_nul_ansi(info, base_off) {
                    if let Some(suffix) = read_nul_ansi(info, suffix_off)
                        && !suffix.is_empty()
                    {
                        path.push_str(&suffix);
                    }
                    if !path.is_empty() {
                        link.target_path = Some(path);
                    }
                }
            }
        }
        off = off.saturating_add(info_size);
    }

    if (flags & FLAG_HAS_NAME) != 0 {
        link.description = non_empty_string(&read_counted_string(data, &mut off, unicode)?);
    }
    if (flags & FLAG_HAS_RELATIVE_PATH) != 0 {
        link.relative_path = non_empty_string(&read_counted_string(data, &mut off, unicode)?);
    }
    if (flags & FLAG_HAS_WORKING_DIR) != 0 {
        link.working_dir = non_empty_string(&read_counted_string(data, &mut off, unicode)?);
    }
    if (flags & FLAG_HAS_ARGUMENTS) != 0 {
        link.arguments = non_empty_string(&read_counted_string(data, &mut off, unicode)?);
    }
    if (flags & FLAG_HAS_ICON_LOCATION) != 0 {
        link.icon_location = non_empty_string(&read_counted_string(data, &mut off, unicode)?);
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_utf16(buf: &mut Vec<u8>, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        buf.extend_from_slice(&u16::try_from(units.len()).unwrap_or(0).to_le_bytes());
        for u in units {
            buf.extend_from_slice(&u.to_le_bytes());
        }
    }

    #[test]
    fn parses_unicode_shell_link_with_local_target_and_args() {
        let mut buf = vec![0_u8; 0x4c];
        buf[0..4].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        buf[4..20].copy_from_slice(&SHELL_LINK_CLSID);
        let flags = FLAG_HAS_LINK_INFO
            | FLAG_HAS_NAME
            | FLAG_HAS_WORKING_DIR
            | FLAG_HAS_ARGUMENTS
            | FLAG_HAS_ICON_LOCATION
            | FLAG_IS_UNICODE;
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[56..60].copy_from_slice(&2_i32.to_le_bytes());

        // LinkInfo with LocalBasePath = "C:\\Apps\\Note.exe\0"
        let target = b"C:\\Apps\\Note.exe\0";
        let mut info = vec![0_u8; 28 + target.len() + 1];
        let info_len = u32::try_from(info.len()).unwrap_or(0);
        info[0..4].copy_from_slice(&info_len.to_le_bytes());
        info[4..8].copy_from_slice(&28_u32.to_le_bytes());
        info[8..12].copy_from_slice(&1_u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        info[16..20].copy_from_slice(&28_u32.to_le_bytes()); // LocalBasePathOffset
        let suffix_off = u32::try_from(28 + target.len()).unwrap_or(0);
        info[24..28].copy_from_slice(&suffix_off.to_le_bytes()); // CommonPathSuffixOffset -> "\0"
        info[28..28 + target.len()].copy_from_slice(target);
        buf.extend_from_slice(&info);

        push_utf16(&mut buf, "Note App");
        push_utf16(&mut buf, "C:\\Apps");
        push_utf16(&mut buf, "--profile work");
        push_utf16(&mut buf, "C:\\Apps\\Note.exe");

        let parsed = parse(&buf).expect("valid .lnk");
        assert_eq!(parsed.target_path.as_deref(), Some("C:\\Apps\\Note.exe"));
        assert_eq!(parsed.description.as_deref(), Some("Note App"));
        assert_eq!(parsed.working_dir.as_deref(), Some("C:\\Apps"));
        assert_eq!(parsed.arguments.as_deref(), Some("--profile work"));
        assert_eq!(parsed.icon_location.as_deref(), Some("C:\\Apps\\Note.exe"));
        assert_eq!(parsed.icon_index, 2);

        // NUL-only StringData (commonly emitted by NSIS installers) must normalize to None, never "\0".
        let mut nul_buf = vec![0_u8; 0x4c];
        nul_buf[0..4].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        nul_buf[4..20].copy_from_slice(&SHELL_LINK_CLSID);
        nul_buf[20..24].copy_from_slice(&(FLAG_HAS_ARGUMENTS | FLAG_IS_UNICODE).to_le_bytes());
        push_utf16(&mut nul_buf, "\0");
        let nul_parsed = parse(&nul_buf).expect("nul-padded .lnk");
        assert_eq!(nul_parsed.arguments, None);
    }

    #[test]
    fn rejects_invalid_lnk_header() {
        assert_eq!(parse(b"not a lnk"), Err(LnkError::Truncated("ShellLinkHeader")));
        assert_eq!(parse(&[0_u8; 0x4c]), Err(LnkError::InvalidHeader));
        assert!(LnkError::InvalidHeader.to_string().contains("MS-SHLLINK"));
        assert!(LnkError::Truncated("IDList body").to_string().contains("IDList body"));

        // ANSI (non-Unicode) .lnk with IDList, LinkInfo common-path suffix, RelativePath, and truncated cases (#93)
        let mut buf = vec![0_u8; 0x4c];
        buf[0..4].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        buf[4..20].copy_from_slice(&SHELL_LINK_CLSID);
        let flags = FLAG_HAS_LINK_TARGET_ID_LIST | FLAG_HAS_LINK_INFO | FLAG_HAS_RELATIVE_PATH;
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        // IDList (size = 2, 2 dummy bytes)
        buf.extend_from_slice(&2_u16.to_le_bytes());
        buf.extend_from_slice(&[0x00, 0x00]);
        // LinkInfo with LocalBasePath + non-empty CommonPathSuffix
        let base = b"C:\\Apps\\\0";
        let suffix = b"demo.exe\0";
        let mut info = vec![0_u8; 28 + base.len() + suffix.len()];
        let info_len = u32::try_from(info.len()).unwrap();
        info[0..4].copy_from_slice(&info_len.to_le_bytes());
        info[4..8].copy_from_slice(&28_u32.to_le_bytes());
        info[8..12].copy_from_slice(&1_u32.to_le_bytes());
        info[16..20].copy_from_slice(&28_u32.to_le_bytes());
        let suffix_off = u32::try_from(28 + base.len()).unwrap();
        info[24..28].copy_from_slice(&suffix_off.to_le_bytes());
        info[28..28 + base.len()].copy_from_slice(base);
        info[28 + base.len()..].copy_from_slice(suffix);
        buf.extend_from_slice(&info);
        // ANSI counted RelativePath
        buf.extend_from_slice(&8_u16.to_le_bytes());
        buf.extend_from_slice(b"demo.exe");

        let parsed = parse(&buf).expect("ansi lnk with idlist & suffix");
        assert_eq!(parsed.target_path.as_deref(), Some("C:\\Apps\\demo.exe"));
        assert_eq!(parsed.relative_path.as_deref(), Some("demo.exe"));

        // Truncated IDList body returns Truncated error cleanly
        let mut trunc = vec![0_u8; 0x4c];
        trunc[0..4].copy_from_slice(&HEADER_SIZE.to_le_bytes());
        trunc[4..20].copy_from_slice(&SHELL_LINK_CLSID);
        trunc[20..24].copy_from_slice(&FLAG_HAS_LINK_TARGET_ID_LIST.to_le_bytes());
        trunc.extend_from_slice(&100_u16.to_le_bytes());
        assert_eq!(parse(&trunc), Err(LnkError::Truncated("IDList body")));
    }
}
