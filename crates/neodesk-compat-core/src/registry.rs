// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The registry of a Windows app, read from the files in which it is kept (`user.reg` and `system.reg`).

use std::collections::{BTreeMap, BTreeSet};

const HEX: u32 = 16;
const HEX_DIGITS: usize = 4;
const OCTAL: u32 = 8;
const OCTAL_DIGITS: usize = 3;

/// The keys of the user and those of the system. What the user's part says comes first, as in `HKEY_CLASSES_ROOT`.
#[derive(Debug)]
pub struct Registry<'a> {
    hives: [BTreeMap<String, &'a str>; 2],
}

impl<'a> Registry<'a> {
    /// Read the texts of `user.reg` and `system.reg`.
    #[must_use]
    pub fn new(user: &'a str, system: &'a str) -> Self {
        Self { hives: [keys(user), keys(system)] }
    }

    /// The names of the values in `key` with their texts, None where the value is no text. `key` is in lower case.
    pub fn values(&self, key: &str) -> impl Iterator<Item = (String, Option<String>)> + use<'a> {
        let parts: Vec<&'a str> = self.hives.iter().filter_map(|hive| hive.get(key).copied()).collect();
        parts.into_iter().flat_map(|lines| lines.lines().filter_map(value))
    }

    /// The text of the value `name` in `key` ("" is the default value), None if there is none or an empty one.
    #[must_use]
    pub fn text(&self, key: &str, name: &str) -> Option<String> {
        self.values(key)
            .filter(|(found, _)| found.eq_ignore_ascii_case(name))
            .find_map(|(_, text)| text.filter(|text| !text.trim().is_empty()))
    }

    /// The names of the keys right below `key`, in lower case.
    #[must_use]
    pub fn children(&self, key: &str) -> BTreeSet<String> {
        let parent = format!("{key}\\");
        let below = |hive: &BTreeMap<String, &'a str>| -> Vec<String> {
            let keys = hive.range(parent.clone()..).map_while(|(key, _)| key.strip_prefix(&parent));
            keys.filter_map(|rest| rest.split('\\').next()).map(str::to_owned).collect()
        };
        self.hives.iter().flat_map(below).collect()
    }
}

/// The keys of a file, in lower case, each with the lines of its values.
fn keys(text: &str) -> BTreeMap<String, &str> {
    let sections = text.split("\n[").skip(1);
    let key = |section: &str| -> Option<usize> { section.lines().next()?.rfind(']') };
    sections.filter_map(|section| Some((unescape(&section[..key(section)?]).to_lowercase(), section))).collect()
}

/// A line's value: its name, and its text if it is one.
fn value(line: &str) -> Option<(String, Option<String>)> {
    let (name, data) = if let Some(data) = line.strip_prefix("@=") {
        (String::new(), data)
    } else {
        let line = line.strip_prefix('"')?;
        let end = closing_quote(line)?;
        (unescape(&line[..end]), line[end..].strip_prefix("\"=")?)
    };
    let text = data.strip_prefix("str(2):").unwrap_or(data).strip_prefix('"');
    Some((name, text.and_then(|text| Some(unescape(&text[..closing_quote(text)?])))))
}

fn closing_quote(text: &str) -> Option<usize> {
    let mut escaped = false;
    text.bytes().position(|byte| {
        let closes = byte == b'"' && !escaped;
        escaped = byte == b'\\' && !escaped;
        closes
    })
}

/// A text without its escapes. A character is written as `\x` and its code in UTF-16, so an emoji takes two of them.
fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let mut units: Vec<u16> = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        units.extend(rest[..at].encode_utf16());
        rest = &rest[at + 1..];
        let Some(kind) = rest.chars().next() else { break };
        let (digits, base, most) = match kind {
            'x' => (&rest[1..], HEX, HEX_DIGITS),
            '0'..='7' => (rest, OCTAL, OCTAL_DIGITS),
            _ => ("", HEX, 0),
        };
        let count = digits.chars().take(most).take_while(|digit| digit.is_digit(base)).count();
        if let Ok(unit) = u16::from_str_radix(&digits[..count], base) {
            units.push(unit);
            rest = &digits[count..];
            continue;
        }
        let plain = match kind {
            'a' => '\u{7}',
            'b' => '\u{8}',
            'e' => '\u{1b}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            other => other,
        };
        units.extend(plain.encode_utf16(&mut [0; 2]).iter());
        rest = &rest[kind.len_utf8()..];
    }
    units.extend(rest.encode_utf16());
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = concat!(
        "WINE REGISTRY Version 2\n;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000\n\n#arch=win64\n\n",
        "[Software\\\\Classes\\\\.pdf\\\\OpenWithProgids] 1798620192\n#time=1dd9839ce21e920\n",
        "\"SumatraPDF.pdf\"=hex(0):\n\"Two\"=hex:01,02,\\\n  03\n\n",
        "[Software\\\\Classes\\\\.skp] 1798620192\n@=\"Mine\"\n\n",
    );
    const SYSTEM: &str = concat!(
        "WINE REGISTRY Version 2\n;; All keys relative to \\\\Machine\n\n",
        "[Software\\\\Classes\\\\.skp] 1798620192\n@=\"Theirs\"\n\"Content Type\"=\"model/skp\"\n\n",
        "[Software\\\\Classes\\\\A \\[\\xe4\\]\\\\shell\\\\open\\\\command] 1798620192\n",
        "@=str(2):\"\\\"%ProgramFiles%\\\\A\\\\a.exe\\\" \\\"%1\\\"\"\n\"n\"=dword:00000001\n\n",
        "[Software\\\\Classes\\\\A \\[\\xe4\\]\\\\shell\\\\print] 1798620192\n",
        "@=\"\\xd83d\\xde00 \\x00e4b\\n\\1012\"\n\n",
    );

    #[test]
    fn the_users_values_come_before_those_of_the_system() {
        let registry = Registry::new(USER, SYSTEM);
        assert_eq!(registry.text(r"software\classes\.skp", "").as_deref(), Some("Mine"));
        assert_eq!(registry.text(r"software\classes\.skp", "content type").as_deref(), Some("model/skp"));
        assert_eq!(registry.text(r"software\classes\.skp", "none"), None);
        let names: Vec<_> = registry.values(r"software\classes\.pdf\openwithprogids").collect();
        assert_eq!(names, [("SumatraPDF.pdf".to_owned(), None), ("Two".to_owned(), None)]);
    }

    #[test]
    fn keys_and_texts_are_read_without_their_escapes() {
        let registry = Registry::new(USER, SYSTEM);
        let class = "software\\classes\\a [ä]\\shell";
        assert_eq!(registry.children("software\\classes").len(), 3);
        assert_eq!(registry.children(class), BTreeSet::from(["open".to_owned(), "print".to_owned()]));
        let command = registry.text(&format!("{class}\\open\\command"), "");
        assert_eq!(command.as_deref(), Some("\"%ProgramFiles%\\A\\a.exe\" \"%1\""));
        assert_eq!(registry.text(&format!("{class}\\open\\command"), "n"), None, "a number is no text");
        assert_eq!(registry.text(&format!("{class}\\print"), "").as_deref(), Some("😀 äb\nA2"));
        assert!(Registry::new("", "").children("software").is_empty());
    }
}
