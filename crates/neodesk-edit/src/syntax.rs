// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Fast single-pass syntax tokenizer for `neodesk-edit` (zero regex overhead, bounded memory).

use std::path::Path;

/// Highlighted language mode inferred from filename/extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// Rust source (`.rs`).
    Rust,
    /// Python source (`.py`).
    Python,
    /// TOML config (`.toml`).
    Toml,
    /// JSON data (`.json`, `.jsonc`).
    Json,
    /// Shell scripts (`.sh`, `.bash`, `.zsh`, `PKGBUILD`).
    Shell,
    /// PowerShell scripts & modules (`.ps1`, `.psm1`, `.psd1`).
    PowerShell,
    /// Markdown documents (`.md`).
    Markdown,
    /// Lua config/scripts (`.lua`).
    Lua,
    /// Plain text.
    Plain,
}

impl Language {
    /// Detect language from file path.
    #[must_use]
    pub fn from_path(path: Option<&Path>) -> Self {
        let Some(p) = path else { return Self::Plain };
        if p.file_name().and_then(|n| n.to_str()) == Some("PKGBUILD") {
            return Self::Shell;
        }
        match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("rs") => Self::Rust,
            Some("py") => Self::Python,
            Some("toml") => Self::Toml,
            Some("json" | "jsonc") => Self::Json,
            Some("sh" | "bash" | "zsh") => Self::Shell,
            Some("ps1" | "psm1" | "psd1") => Self::PowerShell,
            Some("md" | "markdown") => Self::Markdown,
            Some("lua") => Self::Lua,
            _ => Self::Plain,
        }
    }

    /// Human-readable status-bar label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::Toml => "TOML",
            Self::Json => "JSON",
            Self::Shell => "Shell",
            Self::PowerShell => "PowerShell",
            Self::Markdown => "Markdown",
            Self::Lua => "Lua",
            Self::Plain => "Plain Text",
        }
    }
}

/// Visual token class mapped to a `gtk::TextTag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// Language keyword (`fn`, `let`, `def`, `local`, `true`, etc.).
    Keyword,
    /// Quoted string literal.
    StringLit,
    /// Line comment (`//`, `#`, `--`).
    Comment,
    /// Numeric literal.
    Number,
    /// Heading or section header (`# Heading`, `[section]`).
    Heading,
}

impl TokenKind {
    /// `gtk::TextTag` name registered in the buffer tag table.
    #[must_use]
    pub const fn tag_name(self) -> &'static str {
        match self {
            Self::Keyword => "syn-keyword",
            Self::StringLit => "syn-string",
            Self::Comment => "syn-comment",
            Self::Number => "syn-number",
            Self::Heading => "syn-heading",
        }
    }
}

/// One highlighted character range (`start..end` in UTF-8 char offsets within the line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Start byte offset in the input string.
    pub start: usize,
    /// End byte offset in the input string.
    pub end: usize,
    /// Token highlight category.
    pub kind: TokenKind,
}

const RUST_KW: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static",
    "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
];
const PYTHON_KW: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except",
    "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "None", "nonlocal", "not", "or",
    "pass", "raise", "return", "True", "try", "while", "with", "yield",
];
const SHELL_KW: &[&str] = &[
    "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local", "readonly",
    "return", "set", "then", "until", "while",
];
const POWERSHELL_KW: &[&str] = &[
    "begin",
    "break",
    "catch",
    "class",
    "continue",
    "data",
    "do",
    "dynamicparam",
    "else",
    "elseif",
    "end",
    "enum",
    "exit",
    "filter",
    "finally",
    "for",
    "foreach",
    "from",
    "function",
    "hidden",
    "if",
    "in",
    "inlinescript",
    "parallel",
    "param",
    "process",
    "return",
    "sequence",
    "static",
    "switch",
    "throw",
    "trap",
    "try",
    "until",
    "using",
    "var",
    "while",
    "workflow",
];
const LUA_KW: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or",
    "repeat", "return", "then", "true", "until", "while",
];

fn is_keyword(lang: Language, word: &str) -> bool {
    match lang {
        Language::Rust => RUST_KW.contains(&word),
        Language::Python => PYTHON_KW.contains(&word),
        Language::Shell => SHELL_KW.contains(&word),
        Language::PowerShell => {
            let lower = word.to_ascii_lowercase();
            POWERSHELL_KW.contains(&lower.as_str())
        }
        Language::Lua => LUA_KW.contains(&word),
        Language::Json | Language::Toml => matches!(word, "true" | "false" | "null"),
        Language::Markdown | Language::Plain => false,
    }
}

/// Tokenize `text` for `lang` into non-overlapping byte spans.
#[must_use]
pub fn tokenize(text: &str, lang: Language) -> Vec<Span> {
    if lang == Language::Plain || text.is_empty() {
        return Vec::new();
    }
    let mut spans = Vec::new();
    let mut line_start = 0;
    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        tokenize_line(line, line_start, lang, &mut spans);
        line_start += raw_line.len();
    }
    spans
}

fn tokenize_line(line: &str, base: usize, lang: Language, out: &mut Vec<Span>) {
    let trimmed = line.trim_start();
    if lang == Language::Markdown && trimmed.starts_with('#') {
        out.push(Span { start: base, end: base + line.len(), kind: TokenKind::Heading });
        return;
    }
    if lang == Language::Toml && trimmed.starts_with('[') && trimmed.ends_with(']') {
        out.push(Span { start: base, end: base + line.len(), kind: TokenKind::Heading });
        return;
    }

    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        // Line comments.
        let is_comment = match lang {
            Language::Rust | Language::Json => b == b'/' && bytes.get(i + 1) == Some(&b'/'),
            Language::Python | Language::Toml | Language::Shell | Language::PowerShell => b == b'#',
            Language::Lua => b == b'-' && bytes.get(i + 1) == Some(&b'-'),
            Language::Markdown | Language::Plain => false,
        };
        if is_comment {
            out.push(Span { start: base + i, end: base + line.len(), kind: TokenKind::Comment });
            return;
        }
        // PowerShell inline `<# ... #>` block comment and `$variable` / `-operator` tokens.
        if lang == Language::PowerShell && b == b'<' && bytes.get(i + 1) == Some(&b'#') {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'#' && bytes[i + 1] == b'>') {
                i += 1;
            }
            i = if i + 1 < bytes.len() { i + 2 } else { bytes.len() };
            out.push(Span { start: base + start, end: base + i, kind: TokenKind::Comment });
            continue;
        }
        if lang == Language::PowerShell && b == b'$' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b':')) {
                i += 1;
            }
            if i > start + 1 {
                out.push(Span { start: base + start, end: base + i, kind: TokenKind::Heading });
                continue;
            }
        }
        // Quoted strings.
        if b == b'"' || (b == b'\'' && lang != Language::Rust && lang != Language::Markdown) {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Span { start: base + start, end: base + i, kind: TokenKind::StringLit });
            continue;
        }
        // Inline code in Markdown.
        if lang == Language::Markdown && b == b'`' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'`' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            out.push(Span { start: base + start, end: base + i, kind: TokenKind::StringLit });
            continue;
        }
        // Identifiers & keywords.
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if is_keyword(lang, &line[start..i]) {
                out.push(Span { start: base + start, end: base + i, kind: TokenKind::Keyword });
            }
            continue;
        }
        // Numbers.
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Span { start: base + start, end: base + i, kind: TokenKind::Number });
            continue;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_languages_and_tokenizes_rust_and_toml() {
        assert_eq!(Language::from_path(Some(Path::new("main.rs"))), Language::Rust);
        assert_eq!(Language::from_path(Some(Path::new("PKGBUILD"))), Language::Shell);
        assert_eq!(Language::from_path(Some(Path::new("config.toml"))), Language::Toml);

        let rust_spans = tokenize("fn main() { let x = 42; // hi\n}\n", Language::Rust);
        assert!(rust_spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(rust_spans.iter().any(|s| s.kind == TokenKind::Number));
        assert!(rust_spans.iter().any(|s| s.kind == TokenKind::Comment));

        let toml_spans = tokenize("[appearance]\ntheme = \"rose-gold\"\n", Language::Toml);
        assert!(toml_spans.iter().any(|s| s.kind == TokenKind::Heading));
        assert!(toml_spans.iter().any(|s| s.kind == TokenKind::StringLit));

        assert_eq!(Language::from_path(Some(Path::new("deploy.ps1"))), Language::PowerShell);
        assert_eq!(Language::from_path(Some(Path::new("NeoDesk.psm1"))), Language::PowerShell);
        let ps_spans = tokenize("function Invoke-Demo { $name = \"NeoDesk\"; return 7 # ok\n}\n", Language::PowerShell);
        assert!(ps_spans.iter().any(|s| s.kind == TokenKind::Keyword));
        assert!(ps_spans.iter().any(|s| s.kind == TokenKind::Heading));
        assert!(ps_spans.iter().any(|s| s.kind == TokenKind::StringLit));
        assert!(ps_spans.iter().any(|s| s.kind == TokenKind::Number));
        assert!(ps_spans.iter().any(|s| s.kind == TokenKind::Comment));
    }
}
