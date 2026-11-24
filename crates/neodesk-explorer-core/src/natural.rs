// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2018 Mohammad Babayi
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Helpers/NaturalStringComparer.cs (MIT)

//! Files' natural name order ("file2" before "file10"), as `NaturalStringComparer.GetForProcessor()` compares
//! names: case ignored in the user's culture, runs of digits compared by value, `-` and `_` between letters or
//! digits skipped when both names have one there, and the part before the last dot compared before the
//! extension. Like Files, it works on UTF-16 code units; [`compare`] takes Rust strings, [`compare_utf16`] names
//! already encoded (sorting encodes each name once).

use std::cmp::Ordering;

use crate::culture;

const DOT: u16 = b'.' as u16;
const HYPHEN: u16 = b'-' as u16;
const UNDERSCORE: u16 = b'_' as u16;
const ZERO: u16 = b'0' as u16;

/// `x` against `y` in Files' natural order.
#[must_use]
pub fn compare(x: &str, y: &str) -> Ordering {
    compare_utf16(&x.encode_utf16().collect::<Vec<_>>(), &y.encode_utf16().collect::<Vec<_>>())
}

/// `x` against `y` (UTF-16) in Files' natural order.
#[must_use]
pub fn compare_utf16(x: &[u16], y: &[u16]) -> Ordering {
    // Handle file extensions specially: if both have extensions, compare the names first.
    if let (Some(x_ext), Some(y_ext)) = (extension_position(x), extension_position(y)) {
        let name = compare_without_extension(&x[..x_ext], &y[..y_ext]);
        if name != Ordering::Equal {
            return name;
        }
        // If names match, compare extensions.
        return culture::compare_ignore_case(&x[x_ext..], &y[y_ext..]);
    }
    compare_without_extension(x, y)
}

fn compare_without_extension(mut x: &[u16], mut y: &[u16]) -> Ordering {
    let mut length = x.len().min(y.len());
    let mut i = 0;
    while i < length {
        while i < x.len() && i < y.len() && is_ignorable_separator(x, i) && is_ignorable_separator(y, i) {
            i += 1;
        }
        if i >= x.len() || i >= y.len() {
            break;
        }
        if culture::is_digit(x[i]) && culture::is_digit(y[i]) {
            let (x_out, x_number) = number(&x[i..]);
            let (y_out, y_number) = number(&y[i..]);
            let by_value = compare_number_values(x_number, y_number);
            if by_value != Ordering::Equal {
                return by_value;
            }
            // Go on after the numbers, from the start of what follows them.
            x = x_out;
            y = y_out;
            length = x.len().min(y.len());
            i = 0;
            continue;
        }
        // Identical characters always compare equal; skip the culture-aware comparison.
        if x[i] != y[i] {
            let by_character = culture::compare_ignore_case(&x[i..=i], &y[i..=i]);
            if by_character != Ordering::Equal {
                return by_character;
            }
        }
        i += 1;
    }
    x.len().cmp(&y.len())
}

/// The last dot that is not the first character.
fn extension_position(text: &[u16]) -> Option<usize> {
    (1..text.len()).rev().find(|&i| text[i] == DOT)
}

/// A `-` or `_` with a letter or digit on each side it has (one at the ends).
fn is_ignorable_separator(span: &[u16], index: usize) -> bool {
    if span[index] != HYPHEN && span[index] != UNDERSCORE {
        return false;
    }
    if index == 0 {
        return span.len() > 1 && culture::is_letter_or_digit(span[index + 1]);
    }
    if index == span.len() - 1 {
        return span.len() > 1 && culture::is_letter_or_digit(span[index - 1]);
    }
    culture::is_letter_or_digit(span[index - 1]) && culture::is_letter_or_digit(span[index + 1])
}

/// What follows the run of digits `span` starts with, and the run.
fn number(span: &[u16]) -> (&[u16], &[u16]) {
    let end = span.iter().position(|&unit| !culture::is_digit(unit)).unwrap_or(span.len());
    (&span[end..], &span[..end])
}

fn compare_number_values(first: &[u16], second: &[u16]) -> Ordering {
    let trimmed_first = trim_leading_zeros(first);
    let trimmed_second = trim_leading_zeros(second);
    let by_length = trimmed_first.len().cmp(&trimmed_second.len());
    if by_length != Ordering::Equal {
        return by_length;
    }
    let by_digits = trimmed_first.cmp(trimmed_second);
    if by_digits != Ordering::Equal || first.len() == second.len() {
        return by_digits;
    }
    // The same value: the one with more leading zeros first ("033" before "33").
    if second.len() < first.len() { Ordering::Less } else { Ordering::Greater }
}

fn trim_leading_zeros(digits: &[u16]) -> &[u16] {
    let start = digits.iter().position(|&unit| unit != ZERO).unwrap_or(digits.len());
    &digits[start..]
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use super::compare;

    #[test]
    fn numbers_compare_by_value() {
        assert_eq!(compare("file2", "file10"), Ordering::Less);
        assert_eq!(compare("file10", "file2"), Ordering::Greater);
        assert_eq!(compare("file2.txt", "file10.txt"), Ordering::Less);
        assert_eq!(compare("99999999999999999999", "100000000000000000000"), Ordering::Less);
    }

    #[test]
    fn leading_zeros_break_ties_and_case_does_not_count() {
        assert_eq!(compare("033", "33"), Ordering::Less);
        assert_eq!(compare("33", "033"), Ordering::Greater);
        assert_eq!(compare("File.TXT", "file.txt"), Ordering::Equal);
    }

    #[test]
    fn separators_between_letters_are_skipped_together() {
        assert_eq!(compare("a-b", "a_b"), Ordering::Equal);
        assert_eq!(compare("a-1", "a_10"), Ordering::Less);
    }

    #[test]
    fn the_name_is_compared_before_the_extension() {
        assert_eq!(compare("b.a", "a.b"), Ordering::Greater);
        assert_eq!(compare("a.b", "a.c"), Ordering::Less);
    }
}
