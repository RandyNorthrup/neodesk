// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a ZIP says it holds, read from its own table of contents, with the names as Windows reads them.
//!
//! A name in a ZIP is only bytes. A mark says when they are UTF-8; without it they are in the old DOS code page of the
//! computer that made the ZIP. Windows 11 still writes "Größe.txt" that way, so a name without the mark is read with
//! the code page that Windows uses for the user's language.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// One file or folder in a ZIP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Its name as the ZIP holds it.
    pub raw: Vec<u8>,
    /// Its name, with `/` between folders.
    pub name: String,
    /// Whether it is a folder.
    pub is_dir: bool,
    /// Its size once extracted.
    pub size: u64,
    /// Whether a password protects it.
    pub encrypted: bool,
}

const END_SIGNATURE: &[u8] = b"PK\x05\x06";
const END_LENGTH: usize = 22;
const LONGEST_COMMENT: u64 = 0xFFFF;
const END64_SIGNATURE: &[u8] = b"PK\x06\x06";
const END64_LENGTH: u64 = 56;
const LOCATOR64_SIGNATURE: &[u8] = b"PK\x06\x07";
const LOCATOR64_LENGTH: u64 = 20;
const ENTRY_SIGNATURE: &[u8] = b"PK\x01\x02";
const ENTRY_LENGTH: usize = 46;
/// The largest table of contents read: about two million files.
const LARGEST_TABLE: u64 = 256 * 1024 * 1024;

const ENCRYPTED: u16 = 1;
const NAME_IS_UTF8: u16 = 1 << 11;
/// "Made by" for the systems that write `\` between folders and names in a DOS code page: DOS, OS/2, Windows.
const DOS_SYSTEMS: [u8; 4] = [0, 6, 10, 14];
const DOS_FOLDER: u32 = 0x10;
/// Zip64: the real sizes when 32 bits are not enough.
const EXTRA_ZIP64: u16 = 0x0001;
/// Info-ZIP's Unicode Path: the name in UTF-8, valid while the checksum of the plain name matches.
const EXTRA_UNICODE_PATH: u16 = 0x7075;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    bytes.get(at..at.checked_add(2)?)?.try_into().ok().map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    bytes.get(at..at.checked_add(8)?)?.try_into().ok().map(u64::from_le_bytes)
}

fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn read_at(file: &mut File, at: u64, length: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = vec![0; usize::try_from(length).map_err(|_| damaged("too large"))?];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Everything the ZIP at `path` holds, names without a UTF-8 mark read with `code_page` (see [`dos_code_page`]).
///
/// # Errors
/// The file cannot be read or has no complete table of contents.
pub fn members(path: &Path, code_page: &str) -> io::Result<Vec<Member>> {
    let mut file = File::open(path)?;
    let table = table_of_contents(&mut file)?;
    let mut found = Vec::new();
    let mut at = 0;
    while table.get(at..at + ENTRY_SIGNATURE.len()) == Some(ENTRY_SIGNATURE) {
        let (member, length) = entry(&table[at..], code_page).ok_or_else(|| damaged("an entry is cut off"))?;
        found.push(member);
        at += length;
    }
    Ok(found)
}

/// The table of contents: it ends where the end record starts, so that a program in front of the ZIP (a
/// self-extracting one) does not matter.
fn table_of_contents(file: &mut File) -> io::Result<Vec<u8>> {
    let length = file.metadata()?.len();
    let tail_length = length.min(LONGEST_COMMENT + END_LENGTH as u64);
    let tail_start = length - tail_length;
    let tail = read_at(file, tail_start, tail_length)?;
    let end = (0..=tail.len().saturating_sub(END_LENGTH))
        .rev()
        .find(|at| tail[*at..].starts_with(END_SIGNATURE) && tail.len() - at >= END_LENGTH)
        .ok_or_else(|| damaged("no end of the table of contents"))?;
    let mut table_length = u64::from(u32_at(&tail, end + 12).unwrap_or_default());
    let mut table_end = tail_start + end as u64;
    if let Some((end64, length64)) = end_record_64(file, table_end)? {
        (table_end, table_length) = (end64, length64);
    }
    if table_length > table_end || table_length > LARGEST_TABLE {
        return Err(damaged("the table of contents is not where it should be"));
    }
    read_at(file, table_end - table_length, table_length)
}

/// Where the Zip64 end record is, and how long the table of contents before it, for a ZIP that has one.
fn end_record_64(file: &mut File, end: u64) -> io::Result<Option<(u64, u64)>> {
    let Some(locator_at) = end.checked_sub(LOCATOR64_LENGTH) else { return Ok(None) };
    let locator = read_at(file, locator_at, LOCATOR64_LENGTH)?;
    if !locator.starts_with(LOCATOR64_SIGNATURE) {
        return Ok(None);
    }
    // where the locator says, or right in front of it when something was put before the ZIP
    for at in [u64_at(&locator, 8), locator_at.checked_sub(END64_LENGTH)].into_iter().flatten() {
        if at.checked_add(END64_LENGTH).is_some_and(|after| after <= locator_at) {
            let record = read_at(file, at, END64_LENGTH)?;
            if record.starts_with(END64_SIGNATURE) {
                return Ok(u64_at(&record, 40).map(|length| (at, length)));
            }
        }
    }
    Err(damaged("the Zip64 end record is missing"))
}

/// The entry at the start of `table`, and how long it is.
fn entry(table: &[u8], code_page: &str) -> Option<(Member, usize)> {
    let system = *table.get(5)?;
    let flags = u16_at(table, 8)?;
    let size = u32_at(table, 24)?;
    let name_length = usize::from(u16_at(table, 28)?);
    let extra_length = usize::from(u16_at(table, 30)?);
    let comment_length = usize::from(u16_at(table, 32)?);
    let attributes = u32_at(table, 38)?;
    let raw = table.get(ENTRY_LENGTH..ENTRY_LENGTH + name_length)?;
    let extra = table.get(ENTRY_LENGTH + name_length..ENTRY_LENGTH + name_length + extra_length)?;
    let from_dos = DOS_SYSTEMS.contains(&system);
    let mut name = name_of(raw, flags & NAME_IS_UTF8 != 0, extra, code_page);
    if from_dos {
        name = name.replace('\\', "/");
    }
    let is_dir = name.ends_with('/') || (from_dos && attributes & DOS_FOLDER != 0);
    let size = if size == u32::MAX {
        extra_field(extra, EXTRA_ZIP64).and_then(|field| u64_at(field, 0)).unwrap_or(u64::from(size))
    } else {
        u64::from(size)
    };
    let member = Member { raw: raw.to_vec(), name, is_dir, size, encrypted: flags & ENCRYPTED != 0 };
    Some((member, ENTRY_LENGTH + name_length + extra_length + comment_length))
}

fn extra_field(mut extra: &[u8], wanted: u16) -> Option<&[u8]> {
    while let (Some(id), Some(length)) = (u16_at(extra, 0), u16_at(extra, 2)) {
        let field = extra.get(4..4 + usize::from(length))?;
        if id == wanted {
            return Some(field);
        }
        extra = &extra[4 + usize::from(length)..];
    }
    None
}

fn name_of(raw: &[u8], marked_utf8: bool, extra: &[u8], code_page: &str) -> String {
    let unicode = extra_field(extra, EXTRA_UNICODE_PATH)
        .filter(|field| field.first() == Some(&1) && u32_at(field, 1) == Some(crc32(raw)))
        .and_then(|field| std::str::from_utf8(&field[5..]).ok());
    if let Some(name) = unicode.filter(|_| !marked_utf8) {
        return name.to_owned();
    }
    // macOS writes UTF-8 without the mark; text in a DOS code page is practically never valid UTF-8 as well
    if let Ok(name) = std::str::from_utf8(raw) {
        return name.to_owned();
    }
    glib::convert(raw, "UTF-8", code_page)
        .ok()
        .and_then(|(name, _)| String::from_utf8(name.to_vec()).ok())
        .unwrap_or_else(|| String::from_utf8_lossy(raw).into_owned())
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 })
    })
}

/// The DOS code page Windows uses for `language` (`de_DE.UTF-8`), under the name `iconv` knows it by.
#[must_use]
pub fn dos_code_page(language: &str) -> &'static str {
    let name = language.split(['.', '@']).next().unwrap_or_default().replace('-', "_");
    let (tongue, country) = name.split_once('_').unwrap_or((&name, ""));
    match (tongue, country) {
        ("en", "US" | "") => "CP437",
        ("zh", "TW" | "HK" | "MO") => "CP950",
        ("sr", _) if language.ends_with("latin") => "CP852",
        ("sr", _) => "CP855",
        (tongue, _) => match tongue {
            "af" | "ca" | "da" | "de" | "en" | "es" | "eu" | "fi" | "fo" | "fr" | "ga" | "gl" | "id" | "is" | "it"
            | "lb" | "ms" | "nb" | "nl" | "nn" | "no" | "pt" | "sv" => "CP850",
            "bs" | "cs" | "hr" | "hu" | "pl" | "ro" | "sk" | "sl" | "sq" => "CP852",
            "be" | "bg" | "kk" | "ky" | "mk" | "mn" | "ru" | "tt" | "uk" => "CP866",
            "az" | "tr" | "uz" => "CP857",
            "et" | "lt" | "lv" => "CP775",
            "el" => "CP737",
            "he" | "iw" => "CP862",
            "th" => "CP874",
            "vi" => "CP1258",
            "ja" => "CP932",
            "ko" => "CP949",
            "zh" => "CP936",
            _ => "CP437",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stored file: made by, flags, name, extra field, contents.
    type Stored<'a> = (u8, u16, &'a [u8], &'a [u8], &'a [u8]);

    fn zip(entries: &[Stored<'_>]) -> Vec<u8> {
        let (mut files, mut table) = (Vec::new(), Vec::new());
        for (system, flags, name, extra, contents) in entries {
            let at = u32::try_from(files.len()).expect("small");
            let mut common = Vec::new();
            for field in [20, *flags, 0, 0x1862, 0x5C22] {
                common.extend_from_slice(&u16::to_le_bytes(field));
            }
            let length = u32::try_from(contents.len()).expect("small");
            for field in [crc32(contents), length, length] {
                common.extend_from_slice(&field.to_le_bytes());
            }
            common.extend_from_slice(&u16::try_from(name.len()).expect("small").to_le_bytes());
            files.extend_from_slice(b"PK\x03\x04");
            files.extend_from_slice(&common);
            files.extend_from_slice(&[0, 0]);
            files.extend_from_slice(name);
            files.extend_from_slice(contents);
            table.extend_from_slice(ENTRY_SIGNATURE);
            table.extend_from_slice(&[20, *system]);
            table.extend_from_slice(&common);
            table.extend_from_slice(&u16::try_from(extra.len()).expect("small").to_le_bytes());
            table.extend_from_slice(&[0; 10]);
            table.extend_from_slice(&at.to_le_bytes());
            table.extend_from_slice(name);
            table.extend_from_slice(extra);
        }
        let (count, length) =
            (u16::try_from(entries.len()).expect("small"), u32::try_from(table.len()).expect("small"));
        let start = u32::try_from(files.len()).expect("small");
        files.extend_from_slice(&table);
        files.extend_from_slice(END_SIGNATURE);
        files.extend_from_slice(&[0; 4]);
        files.extend_from_slice(&count.to_le_bytes());
        files.extend_from_slice(&count.to_le_bytes());
        files.extend_from_slice(&length.to_le_bytes());
        files.extend_from_slice(&start.to_le_bytes());
        files.extend_from_slice(&[0, 0]);
        files
    }

    fn read(bytes: &[u8], code_page: &str) -> io::Result<Vec<Member>> {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("a.zip");
        std::fs::write(&path, bytes).expect("write");
        members(&path, code_page)
    }

    fn names(bytes: &[u8], code_page: &str) -> Vec<String> {
        read(bytes, code_page).expect("read").into_iter().map(|m| m.name).collect()
    }

    #[test]
    fn names_from_windows_are_read_with_its_code_page() {
        // what File Explorer of Windows 11 writes for "Größe.txt"
        assert_eq!(names(&zip(&[(0, 0, b"Gr\x94\xE1e.txt", b"", b"1")]), "CP437"), ["Größe.txt"]);
        assert_eq!(names(&zip(&[(0, 0, b"Gr\x94\xE1e.txt", b"", b"1")]), "CP850"), ["Größe.txt"]);
        // the second byte of 表 is the one of a backslash: it must not become a folder
        let japanese = zip(&[(0, 0, b"\x97\x5C\x92\xE8\x95\x5C.txt", b"", b"1")]);
        assert_eq!(names(&japanese, "CP932"), ["予定表.txt"]);
        let russian = zip(&[(0, 0, b"\x8F\xE0\xA8\xA2\xA5\xE2.txt", b"", b"1")]);
        assert_eq!(names(&russian, "CP866"), ["Привет.txt"]);
    }

    #[test]
    fn utf8_names_are_kept_with_and_without_the_mark() {
        let name = "Größe 日本.txt".as_bytes();
        assert_eq!(
            names(&zip(&[(0, NAME_IS_UTF8, name, b"", b"1"), (3, 0, name, b"", b"1")]), "CP437"),
            ["Größe 日本.txt", "Größe 日本.txt"]
        );
    }

    #[test]
    fn the_unicode_path_field_wins_while_it_belongs_to_the_name() {
        let field = |plain: &[u8]| {
            let mut data = vec![1];
            data.extend_from_slice(&crc32(plain).to_le_bytes());
            data.extend_from_slice("Łódź.txt".as_bytes());
            let mut extra = EXTRA_UNICODE_PATH.to_le_bytes().to_vec();
            extra.extend_from_slice(&u16::try_from(data.len()).expect("small").to_le_bytes());
            extra.extend_from_slice(&data);
            extra
        };
        assert_eq!(names(&zip(&[(0, 0, b"_\xA2d_.txt", &field(b"_\xA2d_.txt"), b"1")]), "CP437"), ["Łódź.txt"]);
        assert_eq!(names(&zip(&[(0, 0, b"_\xA2d_.txt", &field(b"renamed"), b"1")]), "CP437"), ["_ód_.txt"]);
    }

    #[test]
    fn folders_sizes_and_passwords_are_seen() {
        let found = read(&zip(&[(0, 0, b"a\\", b"", b""), (0, ENCRYPTED, b"a\\b.txt", b"", b"12345")]), "CP437");
        let member = |raw: &[u8], name: &str, is_dir, size, encrypted| Member {
            raw: raw.to_vec(),
            name: name.to_owned(),
            is_dir,
            size,
            encrypted,
        };
        assert_eq!(
            found.expect("read"),
            [member(b"a\\", "a/", true, 0, false), member(b"a\\b.txt", "a/b.txt", false, 5, true)]
        );
        // on Linux a backslash is a character like any other
        assert_eq!(names(&zip(&[(3, 0, b"a\\b", b"", b"")]), "CP437"), ["a\\b"]);
    }

    #[test]
    fn something_in_front_or_a_comment_behind_does_not_matter() {
        let plain = zip(&[(0, 0, b"a.txt", b"", b"1")]);
        let mut self_extracting = b"MZ a program".to_vec();
        self_extracting.extend_from_slice(&plain);
        assert_eq!(names(&self_extracting, "CP437"), ["a.txt"]);
        let mut commented = plain[..plain.len() - 2].to_vec();
        commented.extend_from_slice(b"\x05\x00hello");
        assert_eq!(names(&commented, "CP437"), ["a.txt"]);
        assert_eq!(names(&zip(&[]), "CP437"), Vec::<String>::new());
    }

    #[test]
    fn zip64_sizes_and_end_record_are_read() {
        let mut field = EXTRA_ZIP64.to_le_bytes().to_vec();
        field.extend_from_slice(&8_u16.to_le_bytes());
        field.extend_from_slice(&5_000_000_000_u64.to_le_bytes());
        let mut bytes = zip(&[(0, 0, b"big.bin", &field, b"1")]);
        let end = bytes.len() - END_LENGTH;
        let table_length = u64::from(u32_at(&bytes, end + 12).expect("length"));
        let table_at = bytes.windows(4).position(|w| w == ENTRY_SIGNATURE).expect("table");
        bytes[table_at + 24..table_at + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut record = END64_SIGNATURE.to_vec();
        record.resize(40, 0);
        record.extend_from_slice(&table_length.to_le_bytes());
        record.extend_from_slice(&(table_at as u64).to_le_bytes());
        let mut locator = LOCATOR64_SIGNATURE.to_vec();
        locator.extend_from_slice(&[0; 4]);
        locator.extend_from_slice(&(end as u64).to_le_bytes());
        locator.extend_from_slice(&[1, 0, 0, 0]);
        let mut whole = bytes[..end].to_vec();
        whole.extend_from_slice(&record);
        whole.extend_from_slice(&locator);
        let mut last = bytes[end..].to_vec();
        last[12..20].fill(0xFF);
        whole.extend_from_slice(&last);
        let found = read(&whole, "CP437").expect("read");
        assert_eq!((found[0].name.as_str(), found[0].size), ("big.bin", 5_000_000_000));
    }

    #[test]
    fn a_damaged_zip_is_an_error_not_a_crash() {
        let whole = zip(&[(0, 0, b"a.txt", b"", b"12345"), (0, 0, b"folder\\b.txt", b"", b"67890")]);
        for length in 0..whole.len() {
            assert!(read(&whole[..length], "CP437").is_err(), "{length} bytes of {}", whole.len());
        }
        let end = whole.len() - END_LENGTH;
        for at in 0..END_LENGTH {
            let mut broken = whole.clone();
            broken[end + at] ^= 0xFF;
            let _ = read(&broken, "CP437"); // any answer, no panic
        }
    }

    #[test]
    fn code_pages_follow_the_language_as_on_windows() {
        for (language, code_page) in [
            ("en_US.UTF-8", "CP437"),
            ("en_GB.UTF-8", "CP850"),
            ("de_DE.UTF-8", "CP850"),
            ("de", "CP850"),
            ("pl_PL", "CP852"),
            ("sr_RS@latin", "CP852"),
            ("sr_RS.UTF-8", "CP855"),
            ("uk_UA.UTF-8", "CP866"),
            ("el_GR", "CP737"),
            ("tr-TR", "CP857"),
            ("ja_JP.UTF-8", "CP932"),
            ("zh_CN.UTF-8", "CP936"),
            ("zh_TW.UTF-8", "CP950"),
            ("C", "CP437"),
            ("", "CP437"),
        ] {
            assert_eq!(dos_code_page(language), code_page, "{language}");
            assert!(glib::convert(b"a", "UTF-8", code_page).is_ok(), "{code_page} is not known here");
        }
    }
}
