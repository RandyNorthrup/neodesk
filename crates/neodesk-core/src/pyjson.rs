// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! JSON written the way Python's `json.dumps` writes it.
//!
//! NeoDesk's state files (theme adoption, Hyprland settings) are shared by the Python and the native processes
//! while both exist, so the native code writes them byte for byte as `json.dumps` did: ASCII only (`é`),
//! Python's float spelling, `", "`/`": "` separators, or newlines and `indent` spaces.

use std::fmt::Write;

use serde_json::Value;

use crate::pyrepr;

/// How `json.dumps` was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    /// `indent=` (None: everything on one line).
    pub indent: Option<usize>,
    /// `sort_keys=True`.
    pub sort_keys: bool,
}

/// `json.dumps(value, indent=style.indent, sort_keys=style.sort_keys)`.
#[must_use]
pub fn dumps(value: &Value, style: Style) -> String {
    let mut out = String::new();
    write_value(&mut out, value, style, 0);
    out
}

/// A string as `json.dumps` quotes it (`ensure_ascii=True`).
#[must_use]
pub fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}

fn newline(out: &mut String, style: Style, level: usize) {
    if let Some(indent) = style.indent {
        out.push('\n');
        out.push_str(&" ".repeat(indent * level));
    }
}

fn write_value(out: &mut String, value: &Value, style: Style, level: usize) {
    let separator = if style.indent.is_some() { "," } else { ", " };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => out.push_str(&i.to_string()),
            (_, Some(u), _) => out.push_str(&u.to_string()),
            (_, _, Some(f)) => out.push_str(&pyrepr::float(f)),
            _ => out.push_str(&n.to_string()),
        },
        Value::String(s) => out.push_str(&string(s)),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(separator);
                }
                newline(out, style, level + 1);
                write_value(out, item, style, level + 1);
            }
            newline(out, style, level);
            out.push(']');
        }
        Value::Object(map) if map.is_empty() => out.push_str("{}"),
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            if style.sort_keys {
                entries.sort_by(|a, b| a.0.cmp(b.0));
            }
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(separator);
                }
                newline(out, style, level + 1);
                out.push_str(&string(key));
                out.push_str(": ");
                write_value(out, item, style, level + 1);
            }
            newline(out, style, level);
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_ascii_with_python_escapes() {
        assert_eq!(string("a\"b\\c\n\u{1}é😀\u{7f}"), "\"a\\\"b\\\\c\\n\\u0001\\u00e9\\ud83d\\ude00\\u007f\"");
    }

    #[test]
    fn indented_and_sorted_like_json_dumps() {
        let value: Value = serde_json::from_str(r#"{"b": [1, 2.0, {}], "a": {"x": null, "w": []}, "c": true}"#)
            .unwrap_or_else(|e| unreachable!("{e}"));
        let style = Style { indent: Some(2), sort_keys: true };
        assert_eq!(
            dumps(&value, style),
            "{\n  \"a\": {\n    \"w\": [],\n    \"x\": null\n  },\n  \"b\": [\n    1,\n    2.0,\n    {}\n  ],\n  \"c\": true\n}"
        );
        assert_eq!(dumps(&value, Style::default()), r#"{"b": [1, 2.0, {}], "a": {"x": null, "w": []}, "c": true}"#);
    }
}
