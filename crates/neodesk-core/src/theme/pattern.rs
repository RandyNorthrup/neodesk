// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The Python reference's regular expressions, run with Python's semantics.
//!
//! Patterns with look-around run on `fancy_regex`; Python's Unicode classes are spelled out: `\w` as letters,
//! numbers and `_` ([`PY_WORD`]); `\s` as Unicode white space plus the four information separators Python counts
//! as space ([`PY_SPACE`]).

use std::sync::LazyLock;

use fancy_regex::{Captures, Regex, RegexBuilder};

use super::model::ThemeError;

pub(crate) const PY_WORD: &str = r"[\p{L}\p{N}_]";
pub(crate) const PY_SPACE: &str = r"[\s\x1c-\x1f]";

pub(crate) struct Pattern {
    regex: LazyLock<Result<Regex, String>>,
}

impl Pattern {
    pub(crate) const fn new(build: fn() -> Result<Regex, String>) -> Self {
        Self { regex: LazyLock::new(build) }
    }

    pub(crate) fn get(&self) -> Result<&Regex, ThemeError> {
        self.regex.as_ref().map_err(|err| ThemeError(format!("internal pattern error: {err}")))
    }
}

pub(crate) fn compile(pattern: &str) -> Result<Regex, String> {
    // Python's re never gives up on a match; neither do these (every pattern backtracks a bounded amount).
    RegexBuilder::new(pattern).backtrack_limit(usize::MAX).build().map_err(|e| e.to_string())
}

/// `re.sub(pattern, replace, text)`.
pub(crate) fn sub(
    pattern: &Pattern,
    text: &str,
    mut replace: impl FnMut(&Captures<'_, str>) -> Result<String, ThemeError>,
) -> Result<String, ThemeError> {
    let regex = pattern.get()?;
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in regex.captures_iter(text) {
        let caps = caps.map_err(|err| ThemeError(format!("pattern error: {err}")))?;
        let Some(whole) = caps.get(0) else { continue };
        out.push_str(&text[last..whole.start()]);
        out.push_str(&replace(&caps)?);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    Ok(out)
}

pub(crate) fn group<'t>(caps: &Captures<'t, str>, i: usize) -> &'t str {
    caps.get(i).map_or("", |m| m.as_str())
}
