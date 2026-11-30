// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The .NET number formats Files uses, for English: `0.##` (at most two decimals, no trailing zeros) and `#,##0` (a
//! whole number with thousands separators) in its size strings, and `0` (a whole number) in a drive's ring.
//!
//! .NET formats a `double` with a custom format from its first 15 significant digits (correctly rounded), then
//! rounds that decimal number half away from zero to the format's decimals: 1.015, stored as 1.01499999…, is
//! "1.015" to 15 digits and so "1.02". Digits past the 15th print as zeros ("1,234,567,890,123,460,000").

/// .NET's precision for custom formats of a double (`DoublePrecisionCustomFormat`).
const SIGNIFICANT_DIGITS: usize = 15;
const GROUP: usize = 3;

/// `value` to 15 significant digits: its sign, digits (no leading zeros, at least one) and the power of ten of
/// the first digit.
fn significant(value: f64) -> (bool, Vec<u8>, i32) {
    let text = format!("{:.*e}", SIGNIFICANT_DIGITS - 1, value.abs());
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let digits = mantissa.bytes().filter(u8::is_ascii_digit).map(|d| d - b'0').collect();
    (value.is_sign_negative() && value != 0.0, digits, exponent.parse().unwrap_or(0))
}

/// The digits of `value` rounded half away from zero to `decimals` places: integer digits and fraction digits.
fn rounded(value: f64, decimals: usize) -> (bool, Vec<u8>, Vec<u8>) {
    let (negative, digits, exponent) = significant(value);
    // The digit at the power of ten `p` (the first significant digit is at `exponent`).
    let digit = |p: i32| usize::try_from(exponent - p).ok().and_then(|i| digits.get(i).copied()).unwrap_or(0);
    let lowest = -i32::try_from(decimals).unwrap_or(0);
    let mut kept: Vec<u8> = (lowest..=exponent.max(0)).rev().map(digit).collect();
    if digit(lowest - 1) >= 5 {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, 1);
                break;
            }
            i -= 1;
            if kept[i] == 9 {
                kept[i] = 0;
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let integer_digits = kept.len() - decimals;
    let fraction = kept.split_off(integer_digits);
    let mut integer = kept;
    while integer.len() > 1 && integer[0] == 0 {
        integer.remove(0);
    }
    if integer.is_empty() {
        integer.push(0);
    }
    (negative, integer, fraction)
}

fn text_of(digits: &[u8]) -> String {
    digits.iter().map(|d| char::from(b'0' + d)).collect()
}

/// `value.ToString("0.##", en-US)`.
#[must_use]
pub fn up_to_two_decimals(value: f64) -> String {
    let (negative, integer, mut fraction) = rounded(value, 2);
    while fraction.last() == Some(&0) {
        fraction.pop();
    }
    let sign = if negative && (integer != [0] || !fraction.is_empty()) { "-" } else { "" };
    let fraction = if fraction.is_empty() { String::new() } else { format!(".{}", text_of(&fraction)) };
    format!("{sign}{}{fraction}", text_of(&integer))
}

/// `value.ToString("0", en-US)`.
#[must_use]
pub fn whole(value: f64) -> String {
    let (negative, integer, _) = rounded(value, 0);
    let sign = if negative && integer != [0] { "-" } else { "" };
    format!("{sign}{}", text_of(&integer))
}

/// `value.ToString("#,##0", en-US)`.
#[must_use]
pub fn grouped_whole(value: f64) -> String {
    let (negative, integer, _) = rounded(value, 0);
    let digits = text_of(&integer);
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(GROUP) {
            out.push(',');
        }
        out.push(digit);
    }
    let sign = if negative && integer != [0] { "-" } else { "" };
    format!("{sign}{out}")
}

#[cfg(test)]
mod tests {
    use super::{grouped_whole, up_to_two_decimals, whole};

    #[test]
    fn two_decimals_round_the_fifteen_digit_value_half_away_from_zero() {
        assert_eq!(up_to_two_decimals(1.015), "1.02");
        assert_eq!(up_to_two_decimals(1.005), "1.01");
        assert_eq!(up_to_two_decimals(1.0), "1");
        assert_eq!(up_to_two_decimals(1.5), "1.5");
        assert_eq!(up_to_two_decimals(999.995), "1000");
        assert_eq!(up_to_two_decimals(-2.048), "-2.05");
        assert_eq!(up_to_two_decimals(0.004), "0");
        assert_eq!(up_to_two_decimals(0.25), "0.25");
    }

    #[test]
    fn whole_numbers_round_half_away_from_zero_without_groups() {
        assert_eq!(whole(62.5), "63", "not the even 62 Rust's own formatting gives");
        assert_eq!(whole(0.49), "0");
        assert_eq!(whole(99.5), "100");
        assert_eq!(whole(1234.0), "1234");
        assert_eq!(whole(-0.4), "0");
    }

    #[test]
    fn whole_numbers_are_grouped_and_keep_fifteen_digits() {
        assert_eq!(grouped_whole(0.0), "0");
        assert_eq!(grouped_whole(999.0), "999");
        assert_eq!(grouped_whole(1000.0), "1,000");
        assert_eq!(grouped_whole(-2048.0), "-2,048");
        assert_eq!(grouped_whole(1_234_567_890_123_456_789.0), "1,234,567,890,123,460,000");
    }
}
