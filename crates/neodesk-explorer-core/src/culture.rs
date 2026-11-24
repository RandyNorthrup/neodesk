// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The text rules Files gets from .NET, as File Explorer needs them: comparing in the user's culture ignoring
//! case (`StringComparison.CurrentCultureIgnoreCase` for English), .NET's character classes and its invariant case
//! mapping.
//!
//! On Linux, and on Windows since Windows 10 1903, .NET compares strings with ICU: the culture's collation at
//! secondary strength when case is ignored (accents still count, case does not). ICU4X is ICU's own implementation
//! of the same algorithm and CLDR data; English uses the root collation. Files works on UTF-16 code units, so these
//! functions do too. `tests/conformance/files_*_cases.json`, written by running Files under .NET, hold them to
//! .NET's answers.

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_casemap::CaseMapper;
use icu_collator::CollatorBorrowed;
use icu_collator::options::{CollatorOptions, Strength};
use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;

/// .NET's invariant casing leaves the dotted capital I and the dotless small i alone (so that it round-trips).
const DOTTED_CAPITAL_I: char = '\u{130}';
const DOTLESS_SMALL_I: char = '\u{131}';

/// English sorts with the root collation (CLDR tailors nothing for it), compiled into the binary.
static SECONDARY: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| collator(Strength::Secondary));
static TERTIARY: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| collator(Strength::Tertiary));
static PRIMARY: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| collator(Strength::Primary));
static TAILORING: LazyLock<Tailoring> = LazyLock::new(Tailoring::new);

/// After a tailored character's base weight, a byte above every primary weight byte ICU writes (ICU reserves 0xFF
/// for U+FFFF), then its place in the row of characters tailored after that base.
const AFTER_BASE: u8 = 0xff;
const REPLACEMENT_CHARACTER: u16 = 0xfffd;

fn collator(strength: Strength) -> CollatorBorrowed<'static> {
    let mut options = CollatorOptions::default();
    options.strength = Some(strength);
    CollatorBorrowed::new_root(options)
}

fn primary_key(text: &[u16], into: &mut Vec<u8>) {
    let Ok(()) = PRIMARY.write_sort_key_utf16_to(text, into);
}

fn is_surrogate(unit: u16) -> bool {
    (0xd800..=0xdfff).contains(&unit)
}

/// .NET's tailoring ([`crate::dotnet_collation`]) applied the way ICU applies rules: `&X < Y` gives `Y` a primary
/// weight right after `X`'s current place (before anything already tailored after it), `&X = Y` puts `Y` at `X`'s.
/// Each tailored character ends up at a place after a root character: that character and the place's number.
struct Tailoring {
    places: std::collections::HashMap<u16, (u16, u8)>,
}

impl Tailoring {
    fn new() -> Self {
        // Each row: the root character tailoring started from (any of those sharing its primary weight), then the
        // characters tailored after it, in their order.
        let mut rows: Vec<(u16, Vec<u16>)> = Vec::new();
        let mut row_of_key: std::collections::HashMap<Vec<u8>, usize> = std::collections::HashMap::new();
        let mut same: Vec<(u16, u16)> = Vec::new();
        for rule in crate::dotnet_collation::rules() {
            let (reset, tailored) = match rule {
                crate::dotnet_collation::Rule::After { reset, tailored } => (reset, tailored),
                crate::dotnet_collation::Rule::Same { reset, tailored } => {
                    same.push((reset, tailored));
                    continue;
                }
            };
            for (_, row) in &mut rows {
                row.retain(|&c| c != tailored);
            }
            let found = rows
                .iter()
                .enumerate()
                .find_map(|(r, (_, row))| row.iter().position(|&c| c == reset).map(|p| (r, p + 1)));
            let (r, at) = found.unwrap_or_else(|| {
                let mut key = Vec::new();
                primary_key(&[reset], &mut key);
                let r = *row_of_key.entry(key).or_insert_with(|| {
                    rows.push((reset, Vec::new()));
                    rows.len() - 1
                });
                (r, 0)
            });
            rows[r].1.insert(at, tailored);
        }
        let mut places = std::collections::HashMap::new();
        for (base, row) in &rows {
            for (i, &c) in row.iter().enumerate() {
                places.insert(c, (*base, u8::try_from(i + 1).unwrap_or(u8::MAX)));
            }
        }
        for (reset, tailored) in same {
            let place = places.get(&reset).copied().unwrap_or((reset, 0));
            places.insert(tailored, place);
        }
        Self { places }
    }

    fn touches(&self, text: &[u16]) -> bool {
        text.iter().any(|unit| self.places.contains_key(unit) || is_surrogate(*unit))
    }

    /// The text's primary sort key with the tailored characters at their places. ICU4X reads an unpaired surrogate
    /// as U+FFFD, ICU4C (which .NET uses) as an unassigned code point of its own: they keep their order by value.
    fn primary_key(&self, text: &[u16]) -> Vec<u8> {
        let mut key = Vec::new();
        let mut run = 0;
        let mut i = 0;
        while i < text.len() {
            let unit = text[i];
            let paired = is_surrogate(unit)
                && i + 1 < text.len()
                && (0xd800..0xdc00).contains(&unit)
                && (0xdc00..=0xdfff).contains(&text[i + 1]);
            if paired {
                i += 2;
                continue;
            }
            let place = if is_surrogate(unit) {
                Some((REPLACEMENT_CHARACTER, None))
            } else {
                self.places.get(&unit).map(|&(base, place)| (base, Some(place)))
            };
            if let Some((base, place)) = place {
                primary_key(&text[run..i], &mut key);
                primary_key(&[base], &mut key);
                key.push(AFTER_BASE);
                match place {
                    Some(place) => key.push(place),
                    None => key.extend(unit.to_be_bytes()),
                }
                run = i + 1;
            }
            i += 1;
        }
        primary_key(&text[run..], &mut key);
        key
    }

    /// The text with each tailored character replaced by its root character (their secondary weights are the same:
    /// a tailored character takes the common ones).
    fn folded(&self, text: &[u16]) -> Vec<u16> {
        text.iter().map(|unit| self.places.get(unit).map_or(*unit, |&(base, _)| base)).collect()
    }
}

/// `a` against `b` as .NET's `CompareTo(…, StringComparison.CurrentCultureIgnoreCase)` orders them in English:
/// ICU's root collation at secondary strength, with .NET's kana and width rules.
#[must_use]
pub fn compare_ignore_case(a: &[u16], b: &[u16]) -> Ordering {
    let tailoring = &*TAILORING;
    if !tailoring.touches(a) && !tailoring.touches(b) {
        return SECONDARY.compare_utf16(a, b);
    }
    tailoring
        .primary_key(a)
        .cmp(&tailoring.primary_key(b))
        .then_with(|| SECONDARY.compare_utf16(&tailoring.folded(a), &tailoring.folded(b)))
}

/// `a` against `b` as .NET's `string.CompareTo` (`StringComparison.CurrentCulture`, `CompareOptions.None`) orders
/// them in English, which `Comparer<object>.Default` uses for strings: ICU's root collation at tertiary strength,
/// with no tailoring (.NET adds its kana and width rules only when case or width is ignored). Unpaired surrogates
/// (no Linux file name has one) are read as ICU4X reads them, U+FFFD, where ICU4C gives them weights of their own.
#[must_use]
pub fn compare(a: &[u16], b: &[u16]) -> Ordering {
    TERTIARY.compare_utf16(a, b)
}

/// The text's sort key for [`compare`]: two keys compared byte by byte order their texts as [`compare`] does, so a
/// list can be sorted with each key computed once.
#[must_use]
pub fn sort_key(text: &[u16]) -> Vec<u8> {
    let mut key = Vec::new();
    let Ok(()) = TERTIARY.write_sort_key_utf16_to(text, &mut key);
    key
}

fn category(unit: u16) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get32(u32::from(unit))
}

/// .NET's `char.IsDigit`: a decimal digit of any script (general category Nd), one UTF-16 code unit.
#[must_use]
pub fn is_digit(unit: u16) -> bool {
    category(unit) == GeneralCategory::DecimalNumber
}

/// .NET's `char.IsLetterOrDigit`: a letter (Lu, Ll, Lt, Lm, Lo) or a decimal digit (Nd), one UTF-16 code unit.
#[must_use]
pub fn is_letter_or_digit(unit: u16) -> bool {
    matches!(
        category(unit),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
    )
}

/// .NET's `char.ToUpperInvariant` / `string.ToUpperInvariant` for one character: Unicode's simple uppercase mapping
/// (one character to one character, so "ß" stays "ß"), except that U+0131 stays itself.
#[must_use]
pub fn to_upper_invariant(c: char) -> char {
    if c == DOTLESS_SMALL_I { c } else { CaseMapper::new().simple_uppercase(c) }
}

/// .NET's `ToLowerInvariant` for one character: the simple lowercase mapping, except that U+0130 stays itself.
#[must_use]
pub fn to_lower_invariant(c: char) -> char {
    if c == DOTTED_CAPITAL_I { c } else { CaseMapper::new().simple_lowercase(c) }
}

/// .NET's `string.ToLowerInvariant`.
#[must_use]
pub fn lower_invariant(text: &str) -> String {
    text.chars().map(to_lower_invariant).collect()
}

/// .NET's `string.ToUpperInvariant`.
#[must_use]
pub fn upper_invariant(text: &str) -> String {
    text.chars().map(to_upper_invariant).collect()
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::{
        compare, compare_ignore_case, is_digit, is_letter_or_digit, lower_invariant, sort_key, upper_invariant,
    };

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn case_is_ignored_but_accents_count() {
        assert_eq!(compare_ignore_case(&utf16("file"), &utf16("FILE")), Ordering::Equal);
        assert_eq!(compare_ignore_case(&utf16("resume"), &utf16("résumé")), Ordering::Less);
        assert_eq!(compare_ignore_case(&utf16("Zebra"), &utf16("apple")), Ordering::Greater);
        assert_eq!(compare_ignore_case(&utf16("_"), &utf16("a")), Ordering::Less);
    }

    #[test]
    fn case_counts_after_accents_and_keys_agree_with_comparing() {
        assert_eq!(compare(&utf16("file"), &utf16("File")), Ordering::Less);
        assert_eq!(compare(&utf16("File"), &utf16("files")), Ordering::Less);
        assert_eq!(compare(&utf16("resume"), &utf16("Résumé")), Ordering::Less);
        assert_eq!(compare(&utf16("same"), &utf16("same")), Ordering::Equal);
        let texts =
            ["", "a", "A", "ä", "Ä", "ab", "a-b", "a b", "co-op", "coop", "ß", "ss", "あ", "ア", "ｱ", "10", "2"];
        for x in texts {
            for y in texts {
                let (x16, y16) = (utf16(x), utf16(y));
                assert_eq!(sort_key(&x16).cmp(&sort_key(&y16)), compare(&x16, &y16), "{x:?} vs {y:?}");
            }
        }
    }

    #[test]
    fn character_classes_are_dotnets() {
        assert!(is_digit(u16::from(b'7')));
        assert!(is_digit(0x0663)); // ARABIC-INDIC DIGIT THREE
        assert!(!is_digit(0x2167)); // ROMAN NUMERAL EIGHT is a letter number, not a decimal digit
        assert!(is_letter_or_digit(u16::from(b'x')));
        assert!(!is_letter_or_digit(u16::from(b'-')));
        assert!(!is_letter_or_digit(0xD83D)); // half of a surrogate pair
    }

    #[test]
    fn invariant_casing_maps_one_to_one_and_spares_turkish_i() {
        assert_eq!(upper_invariant("straße ǆ ᾳ ı"), "STRAßE Ǆ ᾼ ı");
        assert_eq!(lower_invariant("İNF ÆØÅ"), "İnf æøå");
    }
}
