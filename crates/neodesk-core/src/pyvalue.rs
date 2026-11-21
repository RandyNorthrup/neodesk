//! Python's conversions of decoded JSON values: `int()`, `float()`, `str()`, `bool()` and `repr()`.
//!
//! The Python implementation read external JSON (hyprctl, state files) through these builtins, which accept more
//! than the obvious type (`int("5")`, `int(5.7)`, `bool([])`); the native code accepts exactly the same.

use serde_json::Value;

use crate::pyrepr;

/// The Python type name of a decoded JSON value (`int`, `str`, `NoneType`, …).
#[must_use]
pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `bool(value)`.
#[must_use]
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `repr(value)`.
#[must_use]
pub fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (_, Some(u)) => u.to_string(),
            _ => pyrepr::float(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => pyrepr::string(s),
        Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter().map(|(k, v)| format!("{}: {}", pyrepr::string(k), repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// `str(value)`.
#[must_use]
pub fn to_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// Python's `str.isspace()` for one character.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Digits with single underscores between them, as Python's `int()` and `float()` allow (`1_000`).
fn without_underscores(digits: &str) -> Option<String> {
    if digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    Some(digits.replace('_', ""))
}

/// `int(value)`; the error is Python's message.
///
/// # Errors
/// A value Python's `int()` rejects (`None`, a list, `"wide"`, a float that is not finite).
#[allow(clippy::cast_possible_truncation)] // int(5.7) truncates, as here; the range is checked first
pub fn to_int(value: &Value) -> Result<i64, String> {
    match value {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => Ok(i),
            (None, Some(f)) if f.is_nan() => Err("cannot convert float NaN to integer".to_owned()),
            (None, Some(f)) if f.trunc().abs() < 9.2e18 => Ok(f.trunc() as i64),
            _ => Err(format!("int too large: {n}")),
        },
        Value::String(s) => {
            let text = s.trim_matches(is_space);
            let (sign, digits) = match text.strip_prefix('-') {
                Some(rest) => (-1, rest),
                None => (1, text.strip_prefix('+').unwrap_or(text)),
            };
            without_underscores(digits)
                .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|d| d.parse::<i64>().ok())
                .map(|n| sign * n)
                .ok_or_else(|| format!("invalid literal for int() with base 10: {}", pyrepr::string(s)))
        }
        other => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        )),
    }
}

/// `float(value)`; the error is Python's message.
///
/// # Errors
/// A value Python's `float()` rejects.
#[allow(clippy::cast_precision_loss)] // float(int) rounds the same way
pub fn to_float(value: &Value) -> Result<f64, String> {
    match value {
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::Number(n) => Ok(n.as_f64().unwrap_or_default()),
        Value::String(s) => {
            let text = s.trim_matches(is_space);
            let lowered = text.to_ascii_lowercase();
            let unsigned = lowered.trim_start_matches(['+', '-']);
            let special = ["inf", "infinity", "nan"].contains(&unsigned) && lowered.len() - unsigned.len() <= 1;
            let number = special
                || unsigned.bytes().next().is_some_and(|b| b.is_ascii_digit() || b == b'.')
                    && !unsigned.contains("_.")
                    && !unsigned.contains("._");
            let cleaned = if special { Some(lowered.clone()) } else { without_underscores(&lowered) };
            cleaned
                .filter(|_| number)
                .and_then(|c| c.parse::<f64>().ok())
                .ok_or_else(|| format!("could not convert string to float: {}", pyrepr::string(s)))
        }
        other => Err(format!("float() argument must be a string or a real number, not '{}'", type_name(other))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversions_accept_what_python_accepts() {
        assert_eq!(to_int(&json!(5.7)), Ok(5));
        assert_eq!(to_int(&json!(" -1_000 ")), Ok(-1000));
        assert_eq!(to_int(&json!(true)), Ok(1));
        assert_eq!(to_int(&json!("wide")), Err("invalid literal for int() with base 10: 'wide'".to_owned()));
        assert!(to_int(&json!(null)).is_err());
        assert_eq!(to_float(&json!("60.001")), Ok(60.001));
        assert_eq!(to_float(&json!("1_0.5")), Ok(10.5));
        assert!(to_float(&json!("Infinity")).is_ok_and(f64::is_infinite));
        assert!(to_float(&json!("1__0")).is_err());
        assert!(to_float(&json!("--1")).is_err());
        assert_eq!(repr(&json!({"a": [1, "b", null, 1.0]})), "{'a': [1, 'b', None, 1.0]}");
        assert!(!truthy(&json!([])) && truthy(&json!("x")));
    }
}
