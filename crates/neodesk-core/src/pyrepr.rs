// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Values written the way Python's `repr` writes them.
//!
//! NeoDesk's messages about the config file quote the offending value as Python showed it (`'x'`, `True`, `1.0`,
//! `['a', 'b']`), and the documentation and tests carry those messages; the native code keeps them word for word.

use std::fmt::Write;

/// A float as Python's `repr` prints it: the shortest round-trip digits, `.0` on whole numbers, `e+16`/`e-05`.
#[must_use]
pub fn float(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let text = format!("{value:?}"); // Rust's Debug: shortest round-trip, "1.0", "1e16", "1e-5"
    match text.split_once('e') {
        None => text,
        Some((mantissa, exponent)) => {
            let (sign, digits) = exponent.strip_prefix('-').map_or(("+", exponent), |d| ("-", d));
            let mantissa = mantissa.strip_suffix(".0").unwrap_or(mantissa);
            format!("{mantissa}e{sign}{digits:0>2}")
        }
    }
}

/// A float rounded to `digits` decimals as Python's `round(value, digits)` does: correctly rounded from the exact
/// binary value, an exact tie going to the even digit.
#[must_use]
pub fn round_digits(value: f64, digits: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    // Rust's fixed-precision formatting is exact and breaks ties to even, as CPython's dtoa does.
    format!("{value:.digits$}").parse().unwrap_or(value)
}

/// A float as Python's `format(value, "g")` writes it: six significant digits, trailing zeros dropped, the
/// exponent form below 1e-4 and from 1e6 (`1e-05`, `1.23457e+06`).
#[must_use]
pub fn format_g(value: f64) -> String {
    format_g_precision(value, 6)
}

/// A float as Python's `format(value, f".{precision}g")` writes it: `precision` significant digits, trailing
/// zeros dropped, the exponent form below 1e-4 and from 10 to the power `precision`.
#[must_use]
pub fn format_g_precision(value: f64, precision: u8) -> String {
    const LOWEST_FIXED_EXPONENT: i32 = -4;
    let precision = i32::from(precision.max(1));
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    let scientific = format!("{value:.prec$e}", prec = (precision - 1).unsigned_abs() as usize);
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let trim = |text: &str| -> String {
        if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text.to_owned() }
    };
    if (LOWEST_FIXED_EXPONENT..precision).contains(&exponent) {
        let decimals = (precision - 1 - exponent).unsigned_abs() as usize;
        trim(&format!("{value:.decimals$}"))
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exponent.unsigned_abs())
    }
}

/// Text without the white space Python's `str.strip()` removes at either end (Unicode white space and the four
/// information separators).
#[must_use]
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Python's `str.isspace()` for one character: Unicode white space and the four information separators.
#[must_use]
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `str.lstrip()`.
#[must_use]
pub fn lstrip(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

/// Python's `str.split()` without arguments: the words between runs of white space.
#[must_use]
pub fn split_whitespace(text: &str) -> Vec<&str> {
    text.split(is_space).filter(|word| !word.is_empty()).collect()
}

fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Python's `str.splitlines(keepends=True)`: every line with its line break (`\r\n` counting as one).
#[must_use]
pub fn splitlines_keepends(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if is_line_break(c) {
            let mut end = i + c.len_utf8();
            if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                chars.next();
                end += 1;
            }
            lines.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Python's `str.splitlines()`: the lines without their line breaks (a kept line ends in exactly one break).
#[must_use]
pub fn splitlines(text: &str) -> Vec<&str> {
    splitlines_keepends(text).into_iter().map(|line| line.trim_end_matches(is_line_break)).collect()
}

/// A string as Python's `repr` quotes it: single quotes unless the text has one and no double quote.
#[must_use]
pub fn string(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if c.is_control() => {
                let code = c as u32;
                let _ = if code <= 0xff {
                    write!(out, "\\x{code:02x}")
                } else if code <= 0xffff {
                    write!(out, "\\u{code:04x}")
                } else {
                    write!(out, "\\U{code:08x}")
                };
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// A TOML value as Python's `repr` would show what `tomllib` made of it.
#[must_use]
pub fn toml_value(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => string(s),
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => float(*f),
        toml::Value::Boolean(b) => if *b { "True" } else { "False" }.to_owned(),
        toml::Value::Datetime(d) => d.to_string(),
        toml::Value::Array(items) => format!("[{}]", items.iter().map(toml_value).collect::<Vec<_>>().join(", ")),
        toml::Value::Table(table) => format!(
            "{{{}}}",
            table.iter().map(|(k, v)| format!("{}: {}", string(k), toml_value(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// A JSON value as Python's `repr` shows what `json.loads` made of it (`{'files': 3, 'ok': True}`).
#[must_use]
pub fn json(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::Number(n) => n.as_f64().filter(|_| n.is_f64()).map_or_else(|| n.to_string(), float),
        Value::String(s) => string(s),
        Value::Array(items) => format!("[{}]", items.iter().map(json).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter().map(|(k, v)| format!("{}: {}", string(k), json(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// What Python's `print(value)` writes for a value `json.loads` made: a string as it is, anything else as `repr`.
#[must_use]
pub fn printed(value: &serde_json::Value) -> String {
    value.as_str().map_or_else(|| json(value), str::to_owned)
}

/// A list of strings as Python's `repr` shows it.
#[must_use]
pub fn string_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|s| string(s)).collect::<Vec<_>>().join(", "))
}

/// A tuple of strings as Python's `repr` shows it: `('a', 'b')`, `('a',)`, `()`.
#[must_use]
pub fn string_tuple(items: &[String]) -> String {
    match items {
        [] => "()".to_owned(),
        [one] => format!("({},)", string(one)),
        many => format!("({})", many.iter().map(|s| string(s)).collect::<Vec<_>>().join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_as_python_splits_them() {
        let text = "a\r\nb\rc\x0cd\u{2028}e\n\nf";
        assert_eq!(splitlines(text), ["a", "b", "c", "d", "e", "", "f"]);
        assert_eq!(splitlines_keepends(text), ["a\r\n", "b\r", "c\x0c", "d\u{2028}", "e\n", "\n", "f"]);
        assert_eq!(splitlines_keepends(""), Vec::<&str>::new());
        assert_eq!(splitlines_keepends("x\n"), ["x\n"]);
    }

    #[test]
    fn floats_print_as_python_prints_them() {
        for (value, python) in [
            (1.0, "1.0"),
            (0.88, "0.88"),
            (1e16, "1e+16"),
            (1e-5, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (123_456_789_012_345.0, "123456789012345.0"),
            (-2.5, "-2.5"),
            (f64::INFINITY, "inf"),
        ] {
            assert_eq!(float(value), python);
        }
    }

    #[test]
    fn g_format_and_rounding_follow_python() {
        for (value, python) in [
            (0.32, "0.32"),
            (1.0, "1"),
            (0.0, "0"),
            (-0.0, "-0"),
            (0.000_01, "1e-05"),
            (0.0001, "0.0001"),
            (123_456.0, "123456"),
            (1_234_567.0, "1.23457e+06"),
            (0.123_456_789, "0.123457"),
            (1e100, "1e+100"),
        ] {
            assert_eq!(format_g(value), python, "{value}");
        }
        assert!((round_digits(0.0625, 3) - 0.062).abs() < f64::EPSILON, "an exact tie goes to the even digit");
        assert!((round_digits(0.1 + 0.2, 3) - 0.3).abs() < f64::EPSILON);
    }

    #[test]
    fn tuples_print_as_python_prints_them() {
        assert_eq!(string_tuple(&[]), "()");
        assert_eq!(string_tuple(&["~".to_owned()]), "('~',)");
        assert_eq!(string_tuple(&["a".to_owned(), "b".to_owned()]), "('a', 'b')");
    }

    #[test]
    fn strings_are_quoted_as_python_quotes_them() {
        assert_eq!(string("pink"), "'pink'");
        assert_eq!(string("it's"), "\"it's\"");
        assert_eq!(string("say \"it's\""), "'say \"it\\'s\"'");
        assert_eq!(string("a\\b\n\t\u{1}é"), "'a\\\\b\\n\\t\\x01é'");
    }

    #[test]
    fn toml_values_print_as_python_repr_of_tomllib_values() {
        let parsed: toml::Table =
            toml::from_str("a = [\"x\", 2, true, 1.5]\nb = { c = false }").unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(toml_value(&parsed["a"]), "['x', 2, True, 1.5]");
        assert_eq!(toml_value(&parsed["b"]), "{'c': False}");
    }

    #[test]
    fn lines_and_words_split_as_python_splits_them() {
        let text = "a\r\nb\rc\x0bd\x1ce\u{2028}f\n\ng";
        assert_eq!(splitlines(text), ["a", "b", "c", "d", "e", "f", "", "g"]);
        assert_eq!(splitlines_keepends(text), ["a\r\n", "b\r", "c\x0b", "d\x1c", "e\u{2028}", "f\n", "\n", "g"]);
        assert_eq!(splitlines("x\n"), ["x"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
        assert_eq!(split_whitespace(" a\x1fb \u{3000}c\n"), ["a", "b", "c"]);
        assert_eq!(lstrip("\x1d [x] "), "[x] ");
    }
}
