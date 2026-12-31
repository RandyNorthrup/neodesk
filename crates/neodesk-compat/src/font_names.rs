// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Gives a font file other names.
//!
//! The fonts of the package `app-fonts-neodesk` have names of their own, and stand in for the fonts of Windows. GDI could be
//! told so in the registry, but many programs read the font files themselves: Electron, Chrome, Firefox, and everything else
//! with `DirectWrite` only find a font by the names in its file (#264). So the copies for Windows apps get those names, and
//! fonts for Chinese, Japanese, and Korean also those in that language (#306).

/// What a font is called on Windows: family and style as GDI knows them (at most `Bold` and `Italic`), the typographic ones, which
/// are empty for a font that has none, and the ones that `DirectWrite` lists it under.
///
/// `DirectWrite` derives the last two from the others, together with the weight, so they are empty for most fonts. If a font has
/// them, it takes them and the weight as they are. That is for the styles it wouldn't recognize, like `Semilight`.
pub(crate) struct FontNames<'a> {
    pub family: &'a str,
    pub style: &'a str,
    pub full_name: &'a str,
    pub post_script_name: &'a str,
    pub typographic_family: &'a str,
    pub typographic_style: &'a str,
    pub listed_family: &'a str,
    pub listed_style: &'a str,
}

/// The records of the `name` table that say what the font is called. All others stay: copyright, license, maker, and version.
const NAMES: [u16; 10] = [1, 2, 3, 4, 6, 16, 17, 18, 21, 22];

/// Those of them that a program can ask for.
const FAMILY_AND_FULL_NAMES: [u16; 4] = [1, 4, 16, 21];

/// Platform, encoding, and language of the new records: Windows, Unicode, US English.
const WINDOWS_ENGLISH: [u16; 3] = [3, 1, 0x409];

/// What fonts are called in the language that they are for: the name in English, the other name, and the numbers of the languages
/// that Windows has it for. Windows finds a font by both, whatever the language of the system is, and programs from these
/// countries ask for the second.
pub(crate) const LOCAL_NAMES: [(&str, &str, &[u16]); 13] = [
    ("Microsoft YaHei", "微软雅黑", &[0x804]),
    ("SimSun", "宋体", &[0x804, 0x1004]),
    ("NSimSun", "新宋体", &[0x804, 0x1004]),
    ("Microsoft JhengHei", "微軟正黑體", &[0x404, 0xC04]),
    ("MingLiU-ExtB", "細明體-ExtB", &[0x404, 0xC04]),
    ("PMingLiU-ExtB", "新細明體-ExtB", &[0x404, 0xC04]),
    ("MingLiU_HKSCS-ExtB", "細明體_HKSCS-ExtB", &[0x404, 0xC04]),
    ("MingLiU_MSCS-ExtB", "細明體_MSCS-ExtB", &[0x404, 0xC04]),
    ("Yu Gothic", "游ゴシック", &[0x411]),
    ("MS Gothic", "ＭＳ ゴシック", &[0x411]),
    ("MS PGothic", "ＭＳ Ｐゴシック", &[0x411]),
    ("MS Mincho", "ＭＳ 明朝", &[0x411]),
    ("Malgun Gothic", "맑은 고딕", &[0x412]),
];

const TABLE_DIRECTORY: usize = 12;
const TABLE_ENTRY: usize = 16;
const NAME_HEADER: usize = 6;
const NAME_RECORD: usize = 12;
/// Where `head` has the sum of the whole file, and what it adds up to together with it.
const SUM_IN_HEAD: usize = 8;
const FILE_SUM: u32 = 0xB1B0_AFBA;

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn usize_at(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32_at(data, at)?).ok()
}

/// The sum of all 32-bit numbers; a table that ends in between continues with zeros.
fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0, |sum, part| {
        let mut number = [0_u8; 4];
        number[..part.len()].copy_from_slice(part);
        sum.wrapping_add(u32::from_be_bytes(number))
    })
}

/// The family or full name `english` in the language that the font is for, with the numbers of the languages. The style after the
/// name stays in English. The variants for user interfaces, like `Microsoft YaHei UI`, have no such name.
fn local_name(english: &str) -> Option<(String, &'static [u16])> {
    LOCAL_NAMES.iter().find_map(|(name, local, languages)| {
        let style = english.strip_prefix(name)?;
        let same_font = style.is_empty() || (style.starts_with(' ') && !style.starts_with(" UI"));
        same_font.then(|| (format!("{local}{style}"), *languages))
    })
}

/// The `name` table `old` with new [`NAMES`].
fn name_table(old: &[u8], names: &FontNames) -> Option<Vec<u8>> {
    let strings = usize::from(u16_at(old, 4)?);
    let mut records = Vec::new();
    for index in 0..usize::from(u16_at(old, 2)?) {
        let at = NAME_HEADER + index * NAME_RECORD;
        let key = [u16_at(old, at)?, u16_at(old, at + 2)?, u16_at(old, at + 4)?, u16_at(old, at + 6)?];
        // A number from 0x8000 is a language from a list at the end of the table, which the new one doesn't have.
        if NAMES.contains(&key[3]) || key[2] >= 0x8000 {
            continue;
        }
        let (len, start) = (usize::from(u16_at(old, at + 8)?), strings + usize::from(u16_at(old, at + 10)?));
        records.push((key, old.get(start..start + len)?.to_vec()));
    }
    let unique = format!("NeoDesk;{}", names.post_script_name);
    let [platform, encoding, english] = WINDOWS_ENGLISH;
    let mut add = |language, id, name: &str| {
        records.push(([platform, encoding, language, id], name.encode_utf16().flat_map(u16::to_be_bytes).collect()));
    };
    for (id, name) in [
        (1, names.family),
        (2, names.style),
        (3, &unique),
        (4, names.full_name),
        (6, names.post_script_name),
        (16, names.typographic_family),
        (17, names.typographic_style),
        (21, names.listed_family),
        (22, names.listed_style),
    ] {
        if !name.is_empty() {
            add(english, id, name);
        }
        if FAMILY_AND_FULL_NAMES.contains(&id)
            && let Some((local, languages)) = local_name(name)
        {
            for language in languages {
                add(*language, id, &local);
            }
        }
    }
    records.sort_by_key(|(key, _)| *key);

    let mut table = Vec::new();
    for number in [0, records.len(), NAME_HEADER + records.len() * NAME_RECORD] {
        table.extend(u16::try_from(number).ok()?.to_be_bytes());
    }
    let mut start = 0;
    for (key, name) in &records {
        for number in key.iter().copied().chain([u16::try_from(name.len()).ok()?, u16::try_from(start).ok()?]) {
            table.extend(number.to_be_bytes());
        }
        start += name.len();
    }
    table.extend(records.into_iter().flat_map(|(_, name)| name));
    Some(table)
}

/// The font file `font` with other names. `None` if it isn't a file with one font and names.
pub(crate) fn with_names(font: &[u8], names: &FontNames) -> Option<Vec<u8>> {
    if font.starts_with(b"ttcf") {
        return None;
    }
    let count = usize::from(u16_at(font, 4)?);
    let mut tables = Vec::with_capacity(count);
    for index in 0..count {
        let entry = TABLE_DIRECTORY + index * TABLE_ENTRY;
        let (start, len) = (usize_at(font, entry + 8)?, usize_at(font, entry + 12)?);
        tables.push((start, index, font.get(start..start.checked_add(len)?)?, u32_at(font, entry)?.to_be_bytes()));
    }
    tables.sort_unstable();

    let old = tables.iter().find(|(.., tag)| tag == b"name")?.2;
    let new = name_table(old, names)?;
    let mut file = font.get(..TABLE_DIRECTORY + count * TABLE_ENTRY)?.to_vec();
    let mut head = None;
    for (_, index, table, tag) in tables {
        let table = if tag == *b"name" { new.as_slice() } else { table };
        let (entry, start) = (TABLE_DIRECTORY + index * TABLE_ENTRY, file.len());
        file[entry + 8..entry + 12].copy_from_slice(&u32::try_from(start).ok()?.to_be_bytes());
        file[entry + 12..entry + 16].copy_from_slice(&u32::try_from(table.len()).ok()?.to_be_bytes());
        if tag == *b"name" {
            file[entry + 4..entry + 8].copy_from_slice(&checksum(table).to_be_bytes());
        } else if tag == *b"head" {
            head = Some(start + SUM_IN_HEAD);
        }
        file.extend(table);
        file.resize(file.len().next_multiple_of(4), 0);
    }
    let sum = head?;
    file.get_mut(sum..sum + 4)?.fill(0);
    let all = FILE_SUM.wrapping_sub(checksum(&file));
    file[sum..sum + 4].copy_from_slice(&all.to_be_bytes());
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../../../data/os/fonts/selawik/selawksb.ttf");

    fn table<'a>(font: &'a [u8], tag: &[u8]) -> &'a [u8] {
        let entry = (0..usize::from(u16_at(font, 4).unwrap()))
            .map(|index| TABLE_DIRECTORY + index * TABLE_ENTRY)
            .find(|entry| &font[*entry..entry + 4] == tag)
            .unwrap();
        let start = usize_at(font, entry + 8).unwrap();
        let table = &font[start..start + usize_at(font, entry + 12).unwrap()];
        if tag != b"head" {
            assert_eq!(u32_at(font, entry + 4), Some(checksum(table)), "sum of {}", String::from_utf8_lossy(tag));
        }
        table
    }

    fn name(font: &[u8], id: u16) -> Vec<String> {
        let names = table(font, b"name");
        let strings = usize::from(u16_at(names, 4).unwrap());
        (0..usize::from(u16_at(names, 2).unwrap()))
            .map(|index| NAME_HEADER + index * NAME_RECORD)
            .filter(|at| u16_at(names, *at) == Some(3) && u16_at(names, at + 6) == Some(id))
            .map(|at| {
                let start = strings + usize::from(u16_at(names, at + 10).unwrap());
                let text = &names[start..start + usize::from(u16_at(names, at + 8).unwrap())];
                String::from_utf16(&text.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())
                    .unwrap()
            })
            .collect()
    }

    const LIGHT: FontNames = FontNames {
        family: "Segoe UI Light",
        style: "Italic",
        full_name: "Segoe UI Light Italic",
        post_script_name: "SegoeUI-LightItalic",
        typographic_family: "Segoe UI",
        typographic_style: "Light Italic",
        listed_family: "",
        listed_style: "",
    };

    #[test]
    fn a_font_gets_new_names_and_nothing_else() {
        let font = with_names(FONT, &LIGHT).expect("renamed");
        for (id, new) in [
            (1, "Segoe UI Light"),
            (2, "Italic"),
            (3, "NeoDesk;SegoeUI-LightItalic"),
            (4, "Segoe UI Light Italic"),
            (6, "SegoeUI-LightItalic"),
            (16, "Segoe UI"),
            (17, "Light Italic"),
        ] {
            assert_eq!(name(&font, id), [new], "{id}");
        }
        for id in [0, 5, 8, 9, 13, 14] {
            assert_eq!(name(&font, id), name(FONT, id), "{id}");
        }
        assert!(!name(&font, 0).is_empty(), "the copyright stays");
        for index in 0..usize::from(u16_at(FONT, 4).unwrap()) {
            let tag = &FONT[TABLE_DIRECTORY + index * TABLE_ENTRY..][..4];
            if ![b"name".as_slice(), b"head"].contains(&tag) {
                assert!(table(&font, tag) == table(FONT, tag), "{}", String::from_utf8_lossy(tag));
            }
        }
        let head = |font| table(font, b"head").to_vec();
        assert_eq!(head(&font)[..SUM_IN_HEAD], head(FONT)[..SUM_IN_HEAD]);
        assert_eq!(head(&font)[SUM_IN_HEAD + 4..], head(FONT)[SUM_IN_HEAD + 4..]);
        assert_eq!(checksum(&font), FILE_SUM);
        assert_eq!(font.len() % 4, 0);
    }

    #[test]
    fn direct_write_gets_names_of_its_own() {
        let semilight = FontNames {
            typographic_family: "Segoe UI Variable",
            typographic_style: "Text Semilight",
            listed_family: "Segoe UI Variable Text",
            listed_style: "Semilight",
            ..LIGHT
        };
        let font = with_names(FONT, &semilight).expect("renamed");
        for (id, new) in
            [(16, "Segoe UI Variable"), (17, "Text Semilight"), (21, "Segoe UI Variable Text"), (22, "Semilight")]
        {
            assert_eq!(name(&font, id), [new], "{id}");
        }
    }

    #[test]
    fn a_font_without_typographic_names_loses_the_old_ones() {
        let plain = FontNames { typographic_family: "", typographic_style: "", ..LIGHT };
        let named = FontNames { listed_family: "Segoe UI", listed_style: "Light Italic", ..LIGHT };
        let font = with_names(&with_names(FONT, &named).unwrap(), &plain).expect("renamed");
        for id in [16, 17, 21, 22] {
            assert!(name(&font, id).is_empty(), "{id}");
        }
        assert_eq!(name(&font, 1), ["Segoe UI Light"]);
    }

    #[test]
    fn fonts_for_one_country_get_the_names_that_they_have_there() {
        let light = FontNames {
            family: "Microsoft JhengHei Light",
            style: "Regular",
            full_name: "Microsoft JhengHei Light",
            post_script_name: "MicrosoftJhengHeiLight",
            typographic_family: "Microsoft JhengHei",
            typographic_style: "Light",
            ..LIGHT
        };
        // Taiwan has a lower number than the USA, Hong Kong a higher one.
        let font = with_names(FONT, &light).expect("renamed");
        for id in [1, 4] {
            assert_eq!(name(&font, id), ["微軟正黑體 Light", "Microsoft JhengHei Light", "微軟正黑體 Light"], "{id}");
        }
        assert_eq!(name(&font, 16), ["微軟正黑體", "Microsoft JhengHei", "微軟正黑體"]);
        for id in [2, 3, 6, 17] {
            assert_eq!(name(&font, id).len(), 1, "{id}");
        }

        let gothic = FontNames { family: "Yu Gothic", full_name: "Yu Gothic Bold", ..LIGHT };
        let font = with_names(FONT, &gothic).expect("renamed");
        assert_eq!(name(&font, 1), ["Yu Gothic", "游ゴシック"]);
        assert_eq!(name(&font, 4), ["Yu Gothic Bold", "游ゴシック Bold"]);

        for other in ["Microsoft YaHei UI Light", "Yu Gothic UI", "MS UI Gothic", "SimSun-ExtB", "Arial"] {
            assert_eq!(local_name(other), None, "{other}");
        }
    }

    #[test]
    fn a_broken_file_is_refused() {
        for data in [&b""[..], b"ttcf", &FONT[..11], &FONT[..200], &FONT[..FONT.len() / 2]] {
            assert!(with_names(data, &LIGHT).is_none(), "{} bytes", data.len());
        }
        let mut endless = FONT.to_vec();
        endless[TABLE_DIRECTORY + 8..TABLE_DIRECTORY + 16].fill(0xFF);
        assert!(with_names(&endless, &LIGHT).is_none());
    }
}
