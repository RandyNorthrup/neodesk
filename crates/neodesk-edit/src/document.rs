// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! What a text file has besides its text: an encoding and line endings. Both are kept when the file is saved, and so
//! are its permissions and the links that lead to it.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Seek, Write};
use std::path::Path;
use std::time::UNIX_EPOCH;

use gtk::glib;
use neodesk_core::config::strerror;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const UTF16_LE_BOM: &[u8] = b"\xff\xfe";
const UTF16_BE_BOM: &[u8] = b"\xfe\xff";
/// Windows' code page for Western European languages, and for every language without one of its own.
const WESTERN: u16 = 1252;

/// How the characters of a text file are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    /// UTF-8, with or without the mark at the start that some Windows programs write.
    Utf8 {
        /// Whether the file starts with a byte order mark.
        bom: bool,
    },
    /// UTF-16, the "Unicode" of Windows: registry exports, for example.
    Utf16 {
        /// Whether the high byte comes first.
        big_endian: bool,
        /// Whether the file starts with a byte order mark.
        bom: bool,
    },
    /// A Windows code page from before Unicode (`1252`, `932`, ...).
    CodePage(u16),
}

impl Encoding {
    /// What new files are saved as.
    pub const NEW: Self = Self::Utf8 { bom: false };

    /// Its name in the status bar.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Utf8 { bom: false } => "UTF-8".to_owned(),
            Self::Utf8 { bom: true } => "UTF-8 with BOM".to_owned(),
            Self::Utf16 { big_endian: false, .. } => "UTF-16 LE".to_owned(),
            Self::Utf16 { big_endian: true, .. } => "UTF-16 BE".to_owned(),
            Self::CodePage(932) => "Shift JIS".to_owned(),
            Self::CodePage(936) => "GB18030".to_owned(),
            Self::CodePage(949) => "EUC-KR".to_owned(),
            Self::CodePage(950) => "Big5".to_owned(),
            Self::CodePage(page) => format!("Windows-{page}"),
        }
    }
}

/// How the lines of a text file end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineEnding {
    /// `\n`, as on Linux and macOS.
    Lf,
    /// `\r\n`, as on Windows. The editor works with `\n`.
    CrLf,
    /// Some lines one way, some the other: the editor leaves every line as it is.
    Mixed,
}

impl LineEnding {
    /// Its name in the status bar.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
            Self::Mixed => "Mixed line endings",
        }
    }
}

/// When a file was last written and how long it is: whether another program has changed it since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    modified_ns: u64,
    len: u64,
}

impl Stamp {
    fn new(meta: &Metadata) -> Self {
        let modified = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
        Self { modified_ns: u64::try_from(modified.as_nanos()).unwrap_or(u64::MAX), len: meta.len() }
    }

    /// The file at `path` now (`None`: there is none).
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|meta| Self::new(&meta))
    }
}

/// A text file that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// Its text, with `\n` at the end of each line unless the line endings are mixed.
    pub text: String,
    /// How its characters are stored.
    pub encoding: Encoding,
    /// How its lines end.
    pub line_ending: LineEnding,
    /// The file as it was read.
    pub stamp: Option<Stamp>,
}

/// Why a file cannot be edited.
#[derive(Debug)]
pub enum LoadError {
    /// It is a program, a picture, or something else that is not text.
    NotText,
    /// It could not be read.
    Io(io::Error),
}

/// Read the text file at `path`. A file that does not exist yet is an empty one.
///
/// # Errors
/// The file cannot be read, or is not text.
pub fn load(path: &Path) -> Result<Loaded, LoadError> {
    let stamp = Stamp::of(path);
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(LoadError::Io(err)),
    };
    let (raw, encoding) = decode(&bytes, local_code_page()).ok_or(LoadError::NotText)?;
    let (text, line_ending) = split_line_ending(raw);
    Ok(Loaded { text, encoding, line_ending, stamp })
}

/// The bytes that `text` has in a file (`None`: `encoding` does not have all of its characters).
#[must_use]
pub fn encode(text: &str, encoding: Encoding, line_ending: LineEnding) -> Option<Vec<u8>> {
    let windows_lines;
    let text = if line_ending == LineEnding::CrLf {
        windows_lines = text.replace('\n', "\r\n");
        windows_lines.as_str()
    } else {
        text
    };
    match encoding {
        Encoding::Utf8 { bom } => {
            let mut out = if bom { UTF8_BOM.to_vec() } else { Vec::new() };
            out.extend_from_slice(text.as_bytes());
            Some(out)
        }
        Encoding::Utf16 { big_endian, bom } => {
            let mark = bom.then_some('\u{feff}');
            let units = mark.into_iter().chain(text.chars()).flat_map(|c| {
                let mut buf = [0_u16; 2];
                c.encode_utf16(&mut buf).to_vec()
            });
            Some(units.flat_map(|unit| if big_endian { unit.to_be_bytes() } else { unit.to_le_bytes() }).collect())
        }
        Encoding::CodePage(page) => {
            glib::convert(text.as_bytes(), converter(page), "UTF-8").ok().map(|(bytes, _)| bytes.to_vec())
        }
    }
}

/// Put `bytes` into the file at `path`, and return its new stamp.
///
/// The file itself is written, not a new one in its place: so it keeps its permissions, its owner, its other names
/// and the links to it. Until all of it is written, a copy of what was in it is kept beside it, and put back if the
/// disk is full, for example. (Btrfs needs room for the new text even if it is shorter. The copy needs none there.)
///
/// # Errors
/// The file cannot be written. Then it is as it was, or the error says where its text is.
pub fn save(path: &Path, bytes: &[u8]) -> io::Result<Option<Stamp>> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let before = copy_of(path)?;
    let mut file = OpenOptions::new().write(true).create(true).truncate(false).open(path)?;
    if let Err(err) = overwrite(&mut file, bytes) {
        return Err(put_back(before, path, &mut file, err));
    }
    Ok(file.metadata().ok().map(|meta| Stamp::new(&meta)))
}

fn overwrite(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

/// A copy of the file at `path`, which goes away with what is returned (`None`: there is no such file).
fn copy_of(path: &Path) -> io::Result<Option<NamedTempFile>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let real = std::fs::canonicalize(path)?;
    let beside = NamedTempFile::with_prefix_in(".saving-", real.parent().unwrap_or(&real));
    let mut copy = match beside {
        // Somebody else's folder, with a file in it that may be written
        Err(err) if matches!(err.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem) => {
            NamedTempFile::with_prefix(".saving-")?
        }
        other => other?,
    };
    io::copy(&mut file, copy.as_file_mut())?;
    Ok(Some(copy))
}

/// `file` at `path` could not be written because of `err`: give it what was in it `before`, and say what went wrong.
fn put_back(before: Option<NamedTempFile>, path: &Path, file: &mut File, err: io::Error) -> io::Error {
    let Some(mut copy) = before else {
        // There was no file, and half a text is none
        let _ = std::fs::canonicalize(path).and_then(std::fs::remove_file);
        return err;
    };
    let mut again = || {
        copy.as_file_mut().rewind()?;
        file.rewind()?;
        file.set_len(0)?;
        io::copy(copy.as_file_mut(), file)?;
        file.sync_all()
    };
    if again().is_ok() {
        return err;
    }
    match copy.keep() {
        Ok((_, kept)) => io::Error::new(
            err.kind(),
            format!("{}. What was saved before is in \u{201c}{}\u{201d} now.", strerror(&err), kept.display()),
        ),
        Err(_) => err,
    }
}

/// The text in `bytes`; what is neither Unicode nor binary is in Windows' `code_page`.
fn decode(bytes: &[u8], code_page: u16) -> Option<(String, Encoding)> {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM) {
        return utf8(rest).map(|text| (text, Encoding::Utf8 { bom: true }));
    }
    for (mark, big_endian) in [(UTF16_LE_BOM, false), (UTF16_BE_BOM, true)] {
        if let Some(rest) = bytes.strip_prefix(mark) {
            return utf16(rest, big_endian).map(|text| (text, Encoding::Utf16 { big_endian, bom: true }));
        }
    }
    if let Some(text) = utf8(bytes) {
        return Some((text, Encoding::Utf8 { bom: false }));
    }
    for big_endian in [false, true] {
        if looks_like_utf16(bytes, big_endian)
            && let Some(text) = utf16(bytes, big_endian)
        {
            return Some((text, Encoding::Utf16 { big_endian, bom: false }));
        }
    }
    if bytes.iter().any(|&b| is_binary(b)) {
        return None;
    }
    let (text, _) = glib::convert(bytes, "UTF-8", converter(code_page)).ok()?;
    Some((String::from_utf8(text.to_vec()).ok()?, Encoding::CodePage(code_page)))
}

fn utf8(bytes: &[u8]) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

fn utf16(bytes: &[u8], big_endian: bool) -> Option<String> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let units = pairs.iter().map(|&pair| if big_endian { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) });
    let text: String = char::decode_utf16(units).collect::<Result<_, _>>().ok()?;
    (!text.contains('\0')).then_some(text)
}

/// Whether `bytes` are UTF-16 without a mark: more than half of the characters are ones that ASCII has too.
fn looks_like_utf16(bytes: &[u8], big_endian: bool) -> bool {
    let (pairs, rest) = bytes.as_chunks::<2>();
    let (high, low) = if big_endian { (0, 1) } else { (1, 0) };
    let ascii = pairs.iter().filter(|pair| pair[high] == 0 && pair[low].is_ascii() && !is_binary(pair[low])).count();
    rest.is_empty() && ascii * 2 > pairs.len()
}

/// Whether no text of a code page has this byte: control characters other than tab, line and page breaks, the end mark
/// of DOS and the escape sequences of terminals.
const fn is_binary(byte: u8) -> bool {
    matches!(byte, 0x00..=0x08 | 0x0b | 0x0e..=0x19 | 0x1c..=0x1f | 0x7f)
}

fn split_line_ending(raw: String) -> (String, LineEnding) {
    let windows = raw.matches("\r\n").count();
    if windows == 0 && !raw.contains('\r') {
        return (raw, LineEnding::Lf);
    }
    let all_windows = windows == raw.matches('\n').count() && windows == raw.matches('\r').count();
    if all_windows { (raw.replace("\r\n", "\n"), LineEnding::CrLf) } else { (raw, LineEnding::Mixed) }
}

/// The name that `iconv` has for a Windows code page.
fn converter(page: u16) -> String {
    if page == 936 { "GB18030".to_owned() } else { format!("CP{page}") }
}

fn local_code_page() -> u16 {
    let locale =
        ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()));
    code_page_for(locale.as_deref().unwrap_or_default())
}

/// The code page that Windows uses for programs without Unicode in the language of `locale` (`de_DE.UTF-8`).
fn code_page_for(locale: &str) -> u16 {
    let language = locale.split(['_', '.', '@']).next().unwrap_or_default();
    match language {
        "ja" => 932,
        "zh" if ["_TW", "_HK", "_MO"].iter().any(|place| locale.contains(place)) => 950,
        "zh" => 936,
        "ko" => 949,
        "th" => 874,
        "bs" | "cs" | "hr" | "hu" | "pl" | "ro" | "sk" | "sl" | "sq" => 1250,
        "be" | "bg" | "kk" | "ky" | "mk" | "mn" | "ru" | "sr" | "tg" | "uk" => 1251,
        "el" => 1253,
        "az" | "tr" | "uz" => 1254,
        "he" | "iw" | "yi" => 1255,
        "ar" | "fa" | "ps" | "ur" => 1256,
        "et" | "lt" | "lv" => 1257,
        "vi" => 1258,
        _ => WESTERN,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;

    const REG: &str = "Windows Registry Editor Version 5.00\n\n[HKEY_CURRENT_USER\\Test]\n\"a\"=\"\u{e4}\u{1f600}\"\n";

    fn there_and_back(bytes: &[u8]) -> Loaded {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("file");
        std::fs::write(&path, bytes).expect("written");
        let loaded = load(&path).expect("text");
        assert_eq!(
            encode(&loaded.text, loaded.encoding, loaded.line_ending).as_deref(),
            Some(bytes),
            "nothing changes"
        );
        loaded
    }

    #[test]
    fn files_from_windows_open_and_are_saved_as_they_were() {
        for (big_endian, bom) in [(false, true), (true, true), (false, false), (true, false)] {
            let encoding = Encoding::Utf16 { big_endian, bom };
            let loaded = there_and_back(&encode(REG, encoding, LineEnding::CrLf).expect("UTF-16 has everything"));
            assert_eq!((loaded.text.as_str(), loaded.encoding, loaded.line_ending), (REG, encoding, LineEnding::CrLf));
        }
        let bom = there_and_back(b"\xef\xbb\xbfone\r\ntwo");
        assert_eq!((bom.text.as_str(), bom.encoding), ("one\ntwo", Encoding::Utf8 { bom: true }));
    }

    #[test]
    fn a_text_from_before_unicode_is_in_the_code_page_of_the_language() {
        assert_eq!(
            decode(b"Gr\xfc\xdfe aus K\xf6ln", 1252),
            Some(("Gr\u{fc}\u{df}e aus K\u{f6}ln".to_owned(), Encoding::CodePage(1252)))
        );
        assert_eq!(
            decode(b"\xcf\xf0\xe8\xe2\xe5\xf2", 1251),
            Some(("\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}".to_owned(), Encoding::CodePage(1251)))
        );
        for page in [874, 932, 936, 949, 950, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258] {
            assert_eq!(
                encode("abc\n", Encoding::CodePage(page), LineEnding::Lf).as_deref(),
                Some(&b"abc\n"[..]),
                "{page}"
            );
        }
        assert_eq!(encode("\u{1f600}", Encoding::CodePage(1252), LineEnding::Lf), None, "it has no such character");
        for (locale, page) in
            [("de_DE.UTF-8", 1252), ("ru_RU.UTF-8", 1251), ("zh_TW.UTF-8", 950), ("zh_CN", 936), ("C", 1252)]
        {
            assert_eq!(code_page_for(locale), page, "{locale}");
        }
    }

    #[test]
    fn what_is_not_text_is_not_shown_as_an_empty_file() {
        for bytes in [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], b"MZ\x90\0\x03\0\0\0", b"plain\0text", b"\xff\xfea"] {
            assert_eq!(decode(bytes, 1252), None, "{bytes:?}");
        }
        assert!(matches!(load(Path::new("/proc/self")), Err(LoadError::Io(_))), "a folder has no text");
        let new = load(Path::new("/tmp/neodesk-edit-no-such-file.txt")).expect("a new file");
        assert_eq!((new.text.as_str(), new.encoding, new.stamp), ("", Encoding::NEW, None));
    }

    #[test]
    fn every_line_keeps_its_ending() {
        assert_eq!(there_and_back(b"a\nb\n").line_ending, LineEnding::Lf);
        assert_eq!(there_and_back(b"a\r\nb\r\n").line_ending, LineEnding::CrLf);
        assert_eq!(there_and_back(b"a\r\nb\nc\rd").line_ending, LineEnding::Mixed);
        assert_eq!(there_and_back(b"").line_ending, LineEnding::Lf);
    }

    #[test]
    fn saving_keeps_permissions_links_and_other_names() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("script"), "a longer text than the new one\n").expect("written");
        std::fs::set_permissions(at("script"), std::fs::Permissions::from_mode(0o750)).expect("mode");
        std::fs::hard_link(at("script"), at("second")).expect("second name");
        symlink("script", at("link")).expect("link");
        let stamp = save(&at("link"), b"new\n").expect("saved");
        assert!(at("link").is_symlink(), "the link still is one");
        assert_eq!(std::fs::read(at("second")).expect("read"), b"new\n");
        let meta = std::fs::metadata(at("script")).expect("there");
        assert_eq!((meta.permissions().mode() & 0o777, meta.nlink()), (0o750, 2));
        assert_eq!(stamp, Stamp::of(&at("script")), "not changed by another program");
        assert_eq!(std::fs::read_dir(dir.path()).expect("listed").count(), 3, "nothing is left behind");
    }

    #[test]
    fn a_text_that_cannot_be_written_does_not_cost_the_one_before() {
        const BEFORE: &[u8] = b"what was saved before\n";
        const FOLDER: &str = "NEODESK_EDIT_TEST_FOLDER";
        let Some(folder) = std::env::var_os(FOLDER) else {
            let dir = tempfile::tempdir().expect("a temporary folder");
            std::fs::write(dir.path().join("old"), BEFORE).expect("written");
            std::fs::hard_link(dir.path().join("old"), dir.path().join("second")).expect("second name");
            // This test again, where no file can have more than 512 bytes (1024 in some shells)
            let run = std::process::Command::new("/bin/sh")
                .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" --exact \"$1\""])
                .arg(std::env::current_exe().expect("this program"))
                .arg("document::tests::a_text_that_cannot_be_written_does_not_cost_the_one_before")
                .env(FOLDER, dir.path())
                .output()
                .expect("run");
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
            return;
        };
        let at = |name: &str| Path::new(&folder).join(name);
        for name in ["old", "new"] {
            let err = save(&at(name), &[b'x'; 4096]).expect_err("no room");
            assert_eq!(err.raw_os_error(), Some(nix::libc::EFBIG), "{name}: {err}");
        }
        assert_eq!(std::fs::read(at("old")).expect("read"), BEFORE);
        assert_eq!(std::fs::read(at("second")).expect("read"), BEFORE, "its other name too");
        assert!(!at("new").exists(), "half a text is no file");
        assert_eq!(std::fs::read_dir(&folder).expect("listed").count(), 2, "nothing is left behind");
    }

    #[test]
    fn a_text_that_cannot_be_put_back_is_kept_beside_the_file() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let path = dir.path().join("old");
        std::fs::write(&path, b"before").expect("written");
        let copy = copy_of(&path).expect("copied");
        let mut file = File::open(&path).expect("open, but not for writing");
        let said = put_back(copy, &path, &mut file, io::Error::from_raw_os_error(nix::libc::ENOSPC)).to_string();
        let kept = said.split(['\u{201c}', '\u{201d}']).nth(1).expect("it says where");
        assert!(said.starts_with("No space left on device. "), "{said}");
        assert_eq!(std::fs::read(kept).expect("read"), b"before");
        assert_eq!(Path::new(kept).parent(), Some(std::fs::canonicalize(dir.path()).expect("there").as_path()));
    }
}
