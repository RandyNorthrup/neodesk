// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Links to web pages that are files: Internet shortcuts (`.url`, Windows) and web locations (`.webloc`, macOS).
//!
//! They come from the desktops of both, in ZIP files and on USB drives. Such a file says nothing but an address, which
//! opens like any other link.

use std::io::{self, Read};
use std::path::Path;

/// More than any address needs; the rest of a larger file is not read.
const READ_LIMIT: u64 = 256 * 1024;
const ENDINGS: [&str; 2] = ["url", "webloc"];
const SECTION: &str = "[InternetShortcut]";
const KEY: &str = "URL";
/// The end of a binary property list, which says where everything is.
const TRAILER: usize = 32;

/// Whether the file at `path` is a link to a web page, by its ending.
#[must_use]
pub fn is_shortcut(path: &Path) -> bool {
    path.extension().is_some_and(|end| ENDINGS.iter().any(|known| end.eq_ignore_ascii_case(known)))
}

/// The address in the shortcut at `path`, which may have any name: what it holds says which kind it is.
///
/// # Errors
/// The file cannot be read ([`io::Error`] of the system), or it holds no address that may be opened
/// ([`io::ErrorKind::InvalidData`]). One of a file on this computer is not: a shortcut from elsewhere must not start
/// something here.
pub fn address(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(READ_LIMIT).read_to_end(&mut bytes)?;
    let found = if bytes.starts_with(b"bplist") {
        binary_plist_url(&bytes)
    } else {
        let text = text(&bytes);
        internet_shortcut(&text).or_else(|| xml_plist_url(&text))
    };
    found.as_deref().and_then(web_address).ok_or_else(|| {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        io::Error::new(io::ErrorKind::InvalidData, format!("“{name}” does not contain a web address."))
    })
}

/// `bytes` as text, in the encoding that its first bytes say (UTF-8 without them).
fn text(bytes: &[u8]) -> String {
    let wide = |from: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks().0.iter().map(|pair| from(*pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// `URL` of the section `[InternetShortcut]`, read as Windows reads its INI files: capitals and the spaces around
/// everything do not matter, one pair of quotes around the value goes, and the first one counts.
fn internet_shortcut(text: &str) -> Option<String> {
    let value = text
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.eq_ignore_ascii_case(SECTION))
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .find_map(|(key, value)| key.trim().eq_ignore_ascii_case(KEY).then(|| value.trim()))?;
    let unquoted = ['"', '\''].into_iter().find_map(|q| value.strip_prefix(q)?.strip_suffix(q));
    Some(unquoted.unwrap_or(value).to_owned())
}

/// The text of the key `URL` in an XML property list.
fn xml_plist_url(text: &str) -> Option<String> {
    let after = text.split_once("<key>URL</key>")?.1.trim_start();
    let value = after.strip_prefix("<string>")?.split_once("</string>")?.0;
    let mut plain = String::with_capacity(value.len());
    let mut rest = value;
    while let Some((before, entity)) = rest.split_once('&') {
        plain.push_str(before);
        let (name, after) = entity.split_once(';')?;
        plain.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)?
            }
        });
        rest = after;
    }
    plain.push_str(rest);
    Some(plain)
}

/// The text of the key `URL` in a binary property list, whose top object is a dictionary (Finder writes these).
fn binary_plist_url(bytes: &[u8]) -> Option<String> {
    let number = |at: usize, size: usize| -> Option<usize> {
        let digits = bytes.get(at..at.checked_add(size)?).filter(|_| (1..=8).contains(&size))?;
        usize::try_from(digits.iter().fold(0_u64, |sum, byte| (sum << 8) | u64::from(*byte))).ok()
    };
    let trailer = bytes.len().checked_sub(TRAILER)?;
    let (offset_size, ref_size) = (number(trailer + 6, 1)?, number(trailer + 7, 1)?);
    let (top, table) = (number(trailer + 16, 8)?, number(trailer + 24, 8)?);
    // where the object `index` is
    let object = |index: usize| number(table.checked_add(index.checked_mul(offset_size)?)?, offset_size);
    // the kind of the object at `at`, how many it holds, and where those begin
    let head = |at: usize| -> Option<(u8, usize, usize)> {
        let marker = *bytes.get(at)?;
        let count = usize::from(marker & 0x0F);
        if count != 0x0F {
            return Some((marker >> 4, count, at + 1));
        }
        let size = 1_usize << (bytes.get(at + 1)? & 0x0F).min(4); // a long one is followed by its length
        Some((marker >> 4, number(at + 2, size)?, at + 2 + size))
    };
    let string = |at: usize| -> Option<String> {
        let (kind, count, start) = head(at)?;
        match kind {
            0x5 => Some(String::from_utf8_lossy(bytes.get(start..start.checked_add(count)?)?).into_owned()),
            0x6 => {
                let units = bytes.get(start..start.checked_add(count.checked_mul(2)?)?)?;
                let units: Vec<u16> = units.as_chunks().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
                Some(String::from_utf16_lossy(&units))
            }
            _ => None,
        }
    };
    let (0xD, count, start) = head(object(top)?)? else { return None };
    // the keys, then the values, each the number of an object
    let entry = |index: usize| object(number(start.checked_add(index.checked_mul(ref_size)?)?, ref_size)?);
    let key = (0..count.min(bytes.len())).find(|index| entry(*index).and_then(string).as_deref() == Some(KEY))?;
    string(entry(count.checked_add(key)?)?)
}

/// Schemes that hold a program or a whole page instead of saying where one is. A file of the computer isn't a page either.
const NO_PLACE: [&str; 4] = ["file", "javascript", "vbscript", "data"];

/// `found` as an address to open. One without a scheme is one of the web, as Windows takes it.
fn web_address(found: &str) -> Option<String> {
    let found = found.trim();
    if found.is_empty() || found.chars().any(char::is_control) {
        return None;
    }
    if found.starts_with("//") {
        return Some(format!("http:{}", found.replace(' ', "%20")));
    }
    let scheme = found.split_once(':').filter(|(scheme, after)| {
        let is_host = scheme.contains('.') || scheme.eq_ignore_ascii_case("localhost");
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && !(is_host && after.starts_with(|c: char| c.is_ascii_digit())) // `localhost:8080`
    });
    match scheme {
        // `C:\…` too: a drive of the computer that the shortcut comes from
        Some((scheme, _)) if scheme.len() == 1 || NO_PLACE.iter().any(|no| scheme.eq_ignore_ascii_case(no)) => None,
        Some(_) => Some(found.replace(' ', "%20")),
        None if found.starts_with(['/', '\\', '.']) || found.contains(' ') => None,
        None => Some(format!("http://{found}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // made with Python's plistlib: a long and a short address, other keys beside it
    const BINARY: &[u8] =
        b"bplist00\xd1\x01\x02SURL_\x10\x1dhttps://example.com/a?b=c&d=e\x08\x0b\x0f\x00\x00\x00\x00\x00\x00\
        \x01\x01\x00\x00\x00\x00\x00\x00\x00\x03\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        /";
    const BINARY_WIDE: &[u8] =
        b"bplist00\xd4\x01\x02\x03\x04\x05\x06\x08\x09TNameVNestedSURLQnQx\xd1\x03\x07_\x10\x15https://wrong.e\
        xampleo\x10\x16\x00h\x00t\x00t\x00p\x00s\x00:\x00/\x00/\x00e\x00x\x00a\x00m\x00p\x00l\x00e\x00.\x00c\
        \x00o\x00m\x00/e\xe5g,\x10\x05\x08\x11\x16\x1d!#%(@o\x00\x00\x00\x00\x00\x00\x01\x01\x00\x00\x00\x00\
        \x00\x00\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00q";

    fn windows(content: &str) -> Option<String> {
        internet_shortcut(content).as_deref().and_then(web_address)
    }

    #[test]
    fn internet_shortcuts_are_read_as_windows_reads_them() {
        // each measured on Windows 11 (`WScript.Shell`, `CreateShortcut(…).TargetPath`)
        for (content, expected) in [
            ("[InternetShortcut]\r\nURL=https://example.com/a?b=c&d=e\r\n", "https://example.com/a?b=c&d=e"),
            ("[InternetShortcut]\nURL=https://example.com/lf", "https://example.com/lf"),
            ("[internetshortcut]\r\nurl=https://example.com/lower\r\n", "https://example.com/lower"),
            (" [InternetShortcut] \r\n  URL  =   https://example.com/sp  \r\n", "https://example.com/sp"),
            ("[InternetShortcut]\r\nURL=\"https://example.com/q\"\r\n", "https://example.com/q"),
            ("[InternetShortcut]\r\nURL='https://example.com/q'\r\n", "https://example.com/q"),
            (
                "[InternetShortcut]\r\nURL=https://example.com/1\r\nURL=https://example.com/2\r\n",
                "https://example.com/1",
            ),
            (
                "[DEFAULT]\r\nBASEURL=https://example.com/b\r\n[InternetShortcut]\r\nIDList=\r\n;URL=x\r\nURL=https://example.com/a",
                "https://example.com/a",
            ),
            ("[InternetShortcut]\r\nURL=steam://rungameid/440\r\n", "steam://rungameid/440"),
            ("[InternetShortcut]\r\nURL=mailto:a@example.com\r\n", "mailto:a@example.com"),
            ("[InternetShortcut]\r\nURL=www.example.com\r\n", "http://www.example.com"),
            ("[InternetShortcut]\r\nURL=example.com/a?b=http://c\r\n", "http://example.com/a?b=http://c"),
            ("[InternetShortcut]\r\nURL=//example.com/x\r\n", "http://example.com/x"),
        ] {
            assert_eq!(windows(content).as_deref(), Some(expected), "{content}");
        }
        for content in [
            "",
            "URL=https://example.com/no-section",
            "[Other]\r\nURL=https://example.com/other",
            "[InternetShortcut]\r\nURL=\r\n",
            "[InternetShortcut]\r\nIconIndex=0\r\n[Other]\r\nURL=https://example.com/other",
        ] {
            assert_eq!(windows(content), None, "{content}");
        }
    }

    #[test]
    fn web_locations_are_read_in_both_formats() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\t<key>URL</key>\n\t\
                   <string>https://example.com/a?b=c&amp;d=&#x65;&#233;</string>\n</dict>\n</plist>\n";
        assert_eq!(xml_plist_url(xml).as_deref(), Some("https://example.com/a?b=c&d=eé"));
        assert_eq!(xml_plist_url("<plist><dict><key>Name</key><string>x</string></dict></plist>"), None);
        assert_eq!(binary_plist_url(BINARY).as_deref(), Some("https://example.com/a?b=c&d=e"));
        assert_eq!(binary_plist_url(BINARY_WIDE).as_deref(), Some("https://example.com/日本"));
    }

    #[test]
    fn a_damaged_property_list_is_only_not_an_address() {
        for whole in [BINARY, BINARY_WIDE] {
            for length in 0..whole.len() {
                let _ = binary_plist_url(&whole[..length]);
            }
            for at in 0..whole.len() {
                for value in [0, 1, 0x0F, 0x5F, 0x6F, 0xDF, 0xFF] {
                    let mut bytes = whole.to_vec();
                    bytes[at] = value;
                    let _ = binary_plist_url(&bytes);
                }
            }
        }
    }

    #[test]
    fn only_addresses_are_opened() {
        for (found, expected) in [
            ("https://example.com/a b", Some("https://example.com/a%20b")),
            ("localhost:8080/x", Some("http://localhost:8080/x")),
            ("example.com:8080/a", Some("http://example.com:8080/a")),
            ("192.168.1.1:81/a", Some("http://192.168.1.1:81/a")),
            ("tel:5551234", Some("tel:5551234")),
            ("file:///usr/bin/true", None),
            ("FILE:///usr/bin/true", None),
            ("javascript:alert(1)", None),
            ("JavaScript:alert(1)", None),
            ("vbscript:MsgBox(1)", None),
            ("data:text/html,<script>alert(1)</script>", None),
            ("java\tscript:alert(1)", None),
            ("C:\\Windows\\win.ini", None),
            ("\\\\server\\share\\a.txt", None),
            ("/etc/passwd", None),
            ("..\\a.txt", None),
            ("hello world", None),
            ("https://example.com/\nx", None),
        ] {
            assert_eq!(web_address(found).as_deref(), expected, "{found}");
        }
    }

    #[test]
    fn a_file_is_read_by_what_it_holds() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let wide: Vec<u8> = "\u{FEFF}[InternetShortcut]\r\nURL=https://example.com/日本\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(address(&write("Wide.URL", &wide)).unwrap(), "https://example.com/日本");
        let marked = "\u{FEFF}[InternetShortcut]\r\nURL=https://example.com/bom\r\n";
        assert_eq!(address(&write("marked.url", marked.as_bytes())).unwrap(), "https://example.com/bom");
        assert_eq!(address(&write("Safari.webloc", BINARY)).unwrap(), "https://example.com/a?b=c&d=e");

        // the file types go by the contents too, so another name can come here (`neodesk open-link`)
        assert_eq!(address(&write("page.txt", marked.as_bytes())).unwrap(), "https://example.com/bom");
        assert_eq!(address(&write("Safari", BINARY)).unwrap(), "https://example.com/a?b=c&d=e");

        let empty = address(&write("empty.url", b"")).unwrap_err();
        assert_eq!(empty.kind(), io::ErrorKind::InvalidData);
        assert!(empty.to_string().contains("“empty.url”"), "{empty}");
        assert_eq!(address(&folder.path().join("missing.url")).unwrap_err().kind(), io::ErrorKind::NotFound);

        assert!(is_shortcut(Path::new("a.url")) && is_shortcut(Path::new("b.Webloc")));
        assert!(!is_shortcut(Path::new("url")) && !is_shortcut(Path::new("a.html")));
    }
}
