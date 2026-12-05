// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Pure calculation engine for NeoDesk Calculator: Standard, Scientific, Programmer, Date, and Unit Converters.

use std::f64::consts::{E, PI};

/// Angle unit for trigonometric functions in Scientific mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AngleMode {
    /// Degrees (360 per full turn).
    Deg,
    /// Radians (2π per full turn).
    Rad,
}

/// Evaluate a mathematical expression string with standard operator precedence, parentheses, constants, and functions.
///
/// Supported operators: `+`, `-`, `*`, `/`, `%` (modulo), `^` (right-associative exponentiation), unary `+`/`-`, `!`.
/// Supported constants: `pi`, `π`, `e`.
/// Supported functions: `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `ln`, `log`, `sqrt`, `abs`, `exp`.
///
/// # Errors
/// Returns a human-readable error message on syntax error, division by zero, or domain error (NaN/infinite).
pub fn evaluate(input: &str, angle: AngleMode) -> Result<f64, String> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Ok(0.0);
    }
    let mut parser = Parser { tokens, pos: 0, angle };
    let val = parser.parse_expr()?;
    if parser.pos < parser.tokens.len() {
        return Err("Unexpected token".to_owned());
    }
    if val.is_nan() || val.is_infinite() {
        return Err("Invalid input".to_owned());
    }
    Ok(val)
}

/// Format a floating-point result cleanly without IEEE-754 display noise (e.g. `0.30000000000000004` → `"0.3"`).
#[must_use]
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "Error".to_owned();
    }
    let normalized = if value.abs() < 1e-15 { 0.0 } else { value };
    if normalized == 0.0 {
        return "0".to_owned();
    }
    let abs = normalized.abs();
    if abs >= 1e12 || abs < 1e-7 {
        let raw = format!("{normalized:.10e}");
        return trim_scientific(&raw);
    }
    let raw = format!("{normalized:.12}");
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" { "0".to_owned() } else { trimmed.to_owned() }
}

fn trim_scientific(raw: &str) -> String {
    let Some((mantissa, exp)) = raw.split_once('e') else { return raw.to_owned() };
    let m = mantissa.trim_end_matches('0').trim_end_matches('.');
    format!("{m}e{exp}")
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Bang,
    LParen,
    RParen,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let normalized =
        input.replace('×', "*").replace('÷', "/").replace('−', "-").replace('π', "pi").replace('√', "sqrt");
    let bytes = normalized.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                let exp_start = i;
                i += 1;
                if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                let digits_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == digits_start {
                    i = exp_start;
                }
            }
            let num: f64 = normalized[start..i].parse().map_err(|_| "Invalid number".to_owned())?;
            out.push(Token::Num(num));
            continue;
        }
        if ch.is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            out.push(Token::Ident(normalized[start..i].to_ascii_lowercase()));
            continue;
        }
        let tok = match ch {
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '!' => Token::Bang,
            '(' => Token::LParen,
            ')' => Token::RParen,
            _ => return Err(format!("Unknown character '{ch}'")),
        };
        out.push(tok);
        i += 1;
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    angle: AngleMode,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_term()?;
        while let Some(op) = self.peek() {
            match op {
                Token::Plus => {
                    self.next();
                    lhs += self.parse_term()?;
                }
                Token::Minus => {
                    self.next();
                    lhs -= self.parse_term()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut lhs = self.parse_unary()?;
        while let Some(op) = self.peek() {
            match op {
                Token::Star => {
                    self.next();
                    lhs *= self.parse_unary()?;
                }
                Token::Slash => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return Err("Cannot divide by zero".to_owned());
                    }
                    lhs /= rhs;
                }
                Token::Percent => {
                    self.next();
                    let rhs = self.parse_unary()?;
                    if rhs == 0.0 {
                        return Err("Cannot divide by zero".to_owned());
                    }
                    lhs %= rhs;
                }
                Token::LParen | Token::Ident(_) => {
                    // Implicit multiplication: `2(3+4)` or `2pi`
                    lhs *= self.parse_unary()?;
                }
                _ => break,
            }
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                Ok(-self.parse_unary()?)
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_postfix()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.next();
            let exp = self.parse_unary()?;
            Ok(base.powf(exp))
        } else {
            Ok(base)
        }
    }

    fn parse_postfix(&mut self) -> Result<f64, String> {
        let mut val = self.parse_primary()?;
        while matches!(self.peek(), Some(Token::Bang)) {
            self.next();
            val = factorial(val)?;
        }
        Ok(val)
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        match self.next() {
            Some(Token::Num(n)) => Ok(n),
            Some(Token::LParen) => {
                let inner = self.parse_expr()?;
                if !matches!(self.next(), Some(Token::RParen)) {
                    return Err("Missing closing parenthesis".to_owned());
                }
                Ok(inner)
            }
            Some(Token::Ident(name)) => self.eval_ident(&name),
            _ => Err("Expected number or expression".to_owned()),
        }
    }

    fn eval_ident(&mut self, name: &str) -> Result<f64, String> {
        match name {
            "pi" => return Ok(PI),
            "e" => return Ok(E),
            _ => {}
        }
        let arg = if matches!(self.peek(), Some(Token::LParen)) {
            self.next();
            let val = self.parse_expr()?;
            if !matches!(self.next(), Some(Token::RParen)) {
                return Err("Missing closing parenthesis".to_owned());
            }
            val
        } else {
            self.parse_unary()?
        };
        let to_rad = |v: f64| match self.angle {
            AngleMode::Deg => v.to_radians(),
            AngleMode::Rad => v,
        };
        let from_rad = |v: f64| match self.angle {
            AngleMode::Deg => v.to_degrees(),
            AngleMode::Rad => v,
        };
        match name {
            "sin" => Ok(to_rad(arg).sin()),
            "cos" => Ok(to_rad(arg).cos()),
            "tan" => Ok(to_rad(arg).tan()),
            "asin" => Ok(from_rad(arg.asin())),
            "acos" => Ok(from_rad(arg.acos())),
            "atan" => Ok(from_rad(arg.atan())),
            "ln" => {
                if arg <= 0.0 {
                    Err("Logarithm of non-positive number".to_owned())
                } else {
                    Ok(arg.ln())
                }
            }
            "log" | "log10" => {
                if arg <= 0.0 {
                    Err("Logarithm of non-positive number".to_owned())
                } else {
                    Ok(arg.log10())
                }
            }
            "sqrt" => {
                if arg < 0.0 {
                    Err("Square root of negative number".to_owned())
                } else {
                    Ok(arg.sqrt())
                }
            }
            "abs" => Ok(arg.abs()),
            "exp" => Ok(arg.exp()),
            _ => Err(format!("Unknown function '{name}'")),
        }
    }
}

/// Compute integer factorial `n!` (`0 <= n <= 170`).
///
/// # Errors
/// Non-integer, negative, or overflow (`> 170`).
pub fn factorial(n: f64) -> Result<f64, String> {
    if n < 0.0 || n.fract() != 0.0 {
        return Err("Factorial requires a non-negative integer".to_owned());
    }
    if n > 170.0 {
        return Err("Overflow".to_owned());
    }
    let mut acc = 1.0_f64;
    let mut k = 2.0_f64;
    while k <= n {
        acc *= k;
        k += 1.0;
    }
    Ok(acc)
}

// ---------------------------------------------------------------------------
// Programmer mode (64/32/16/8-bit two's-complement integer arithmetic)
// ---------------------------------------------------------------------------

/// Integer width in Programmer mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordSize {
    /// 64-bit signed/unsigned.
    Qword,
    /// 32-bit.
    Dword,
    /// 16-bit.
    Word,
    /// 8-bit.
    Byte,
}

impl WordSize {
    /// Bit mask for this word size.
    #[must_use]
    pub const fn mask(self) -> u64 {
        match self {
            Self::Qword => u64::MAX,
            Self::Dword => 0xFFFF_FFFF,
            Self::Word => 0xFFFF,
            Self::Byte => 0xFF,
        }
    }

    /// Bit width (`64`, `32`, `16`, `8`).
    #[must_use]
    pub const fn bits(self) -> u32 {
        match self {
            Self::Qword => 64,
            Self::Dword => 32,
            Self::Word => 16,
            Self::Byte => 8,
        }
    }

    /// Display label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Qword => "QWORD",
            Self::Dword => "DWORD",
            Self::Word => "WORD",
            Self::Byte => "BYTE",
        }
    }

    /// Cycle QWORD → DWORD → WORD → BYTE → QWORD.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Qword => Self::Dword,
            Self::Dword => Self::Word,
            Self::Word => Self::Byte,
            Self::Byte => Self::Qword,
        }
    }

    /// Interpret masked `raw` bits as a signed `i64` using two's complement at this word width.
    #[must_use]
    pub const fn signed(self, raw: u64) -> i64 {
        let masked = raw & self.mask();
        let shift = 64 - self.bits();
        ((masked << shift).cast_signed()) >> shift
    }
}

/// Active numeral base in Programmer mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Radix {
    /// Base 16.
    Hex,
    /// Base 10.
    Dec,
    /// Base 8.
    Oct,
    /// Base 2.
    Bin,
}

impl Radix {
    /// Numeric base.
    #[must_use]
    pub const fn base(self) -> u32 {
        match self {
            Self::Hex => 16,
            Self::Dec => 10,
            Self::Oct => 8,
            Self::Bin => 2,
        }
    }
}

/// Programmer bitwise & arithmetic operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgOp {
    /// Addition.
    Add,
    /// Subtraction.
    Sub,
    /// Multiplication.
    Mul,
    /// Integer division.
    Div,
    /// Bitwise AND.
    And,
    /// Bitwise OR.
    Or,
    /// Bitwise XOR.
    Xor,
    /// Logical left shift.
    Shl,
    /// Logical right shift.
    Shr,
}

/// Apply a binary programmer operation, wrapping cleanly to `word` bits.
///
/// # Errors
/// Division by zero.
pub fn prog_apply(lhs: u64, op: ProgOp, rhs: u64, word: WordSize) -> Result<u64, String> {
    let a = lhs & word.mask();
    let b = rhs & word.mask();
    let res = match op {
        ProgOp::Add => a.wrapping_add(b),
        ProgOp::Sub => a.wrapping_sub(b),
        ProgOp::Mul => a.wrapping_mul(b),
        ProgOp::Div => {
            if b == 0 {
                return Err("Cannot divide by zero".to_owned());
            }
            let sa = word.signed(a);
            let sb = word.signed(b);
            sa.wrapping_div(sb).cast_unsigned()
        }
        ProgOp::And => a & b,
        ProgOp::Or => a | b,
        ProgOp::Xor => a ^ b,
        ProgOp::Shl => a.wrapping_shl(u32::try_from(b & 63).unwrap_or(0)),
        ProgOp::Shr => a.wrapping_shr(u32::try_from(b & 63).unwrap_or(0)),
    };
    Ok(res & word.mask())
}

/// Format a programmer value in HEX, DEC (signed), OCT, and BIN simultaneously.
#[must_use]
pub fn format_programmer(raw: u64, word: WordSize) -> (String, String, String, String) {
    let m = word.mask() & raw;
    let hex = group_digits(&format!("{m:X}"), 4);
    let dec = word.signed(m).to_string();
    let oct = group_digits(&format!("{m:o}"), 3);
    let bin = group_digits(&format!("{m:b}"), 4);
    (hex, dec, oct, bin)
}

fn group_digits(s: &str, group: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len() + s.len() / group);
    for (idx, ch) in chars.iter().enumerate() {
        let from_right = chars.len() - idx;
        if idx > 0 && from_right.is_multiple_of(group) {
            out.push(' ');
        }
        out.push(*ch);
    }
    out
}

// ---------------------------------------------------------------------------
// Date calculator (Gregorian civil calendar — Howard Hinnant algorithm)
// ---------------------------------------------------------------------------

/// A simple Gregorian calendar date (`YYYY-MM-DD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SimpleDate {
    /// Year (e.g. 2026).
    pub year: i32,
    /// Month (`1..=12`).
    pub month: u32,
    /// Day (`1..=31`).
    pub day: u32,
}

impl SimpleDate {
    /// Parse `YYYY-MM-DD`, validating month and leap-year day bounds.
    ///
    /// # Errors
    /// Invalid format or out-of-range calendar date.
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.trim().split('-').collect();
        if parts.len() != 3 {
            return Err("Use YYYY-MM-DD format".to_owned());
        }
        let year: i32 = parts[0].parse().map_err(|_| "Invalid year".to_owned())?;
        let month: u32 = parts[1].parse().map_err(|_| "Invalid month".to_owned())?;
        let day: u32 = parts[2].parse().map_err(|_| "Invalid day".to_owned())?;
        if !(1..=12).contains(&month) {
            return Err("Month must be 1–12".to_owned());
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(format!("Day must be 1–{max_day}"));
        }
        Ok(Self { year, month, day })
    }

    /// Format as `YYYY-MM-DD`.
    #[must_use]
    pub fn format(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Days since 1970-01-01 (can be negative).
    #[must_use]
    pub fn days_since_epoch(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(self.month);
        let d = i64::from(self.day);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Convert days since 1970-01-01 back to a [`SimpleDate`].
    #[must_use]
    pub fn from_days_since_epoch(z: i64) -> Self {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = i32::try_from(y + i64::from(m <= 2)).unwrap_or(1970);
        Self { year, month: u32::try_from(m).unwrap_or(1), day: u32::try_from(d).unwrap_or(1) }
    }

    /// Add `delta_days` (positive or negative) to this date.
    #[must_use]
    pub fn add_days(self, delta_days: i64) -> Self {
        Self::from_days_since_epoch(self.days_since_epoch() + delta_days)
    }
}

/// Difference between two dates: total days plus `(weeks, remainder_days)`.
#[must_use]
pub fn date_difference(from: SimpleDate, to: SimpleDate) -> (i64, i64, i64) {
    let total = (to.days_since_epoch() - from.days_since_epoch()).abs();
    (total, total / 7, total % 7)
}

const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

// ---------------------------------------------------------------------------
// Unit Converters
// ---------------------------------------------------------------------------

/// Unit converter category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitCategory {
    /// Length / distance.
    Length,
    /// Weight & mass.
    Mass,
    /// Temperature (°C / °F / K).
    Temperature,
    /// Digital storage (SI & IEC).
    Data,
    /// Time duration.
    Time,
    /// Speed.
    Speed,
    /// Liquid volume.
    Volume,
}

/// All supported unit categories in UI order.
pub const CATEGORIES: &[(UnitCategory, &str)] = &[
    (UnitCategory::Length, "Length"),
    (UnitCategory::Mass, "Weight & Mass"),
    (UnitCategory::Temperature, "Temperature"),
    (UnitCategory::Data, "Data"),
    (UnitCategory::Time, "Time"),
    (UnitCategory::Speed, "Speed"),
    (UnitCategory::Volume, "Volume"),
];

/// A named unit inside a category (with its linear factor to the category's base unit).
#[derive(Debug, Clone, Copy)]
pub struct UnitDef {
    /// Display name.
    pub name: &'static str,
    /// Multiplier into base unit (unused for Temperature).
    pub to_base: f64,
}

/// Return the units belonging to `category`.
#[must_use]
pub const fn units_for(category: UnitCategory) -> &'static [UnitDef] {
    match category {
        UnitCategory::Length => &[
            UnitDef { name: "Millimeters (mm)", to_base: 0.001 },
            UnitDef { name: "Centimeters (cm)", to_base: 0.01 },
            UnitDef { name: "Meters (m)", to_base: 1.0 },
            UnitDef { name: "Kilometers (km)", to_base: 1000.0 },
            UnitDef { name: "Inches (in)", to_base: 0.0254 },
            UnitDef { name: "Feet (ft)", to_base: 0.3048 },
            UnitDef { name: "Yards (yd)", to_base: 0.9144 },
            UnitDef { name: "Miles (mi)", to_base: 1609.344 },
        ],
        UnitCategory::Mass => &[
            UnitDef { name: "Milligrams (mg)", to_base: 0.001 },
            UnitDef { name: "Grams (g)", to_base: 1.0 },
            UnitDef { name: "Kilograms (kg)", to_base: 1000.0 },
            UnitDef { name: "Ounces (oz)", to_base: 28.349_523_125 },
            UnitDef { name: "Pounds (lb)", to_base: 453.592_37 },
        ],
        UnitCategory::Temperature => &[
            UnitDef { name: "Celsius (°C)", to_base: 1.0 },
            UnitDef { name: "Fahrenheit (°F)", to_base: 1.0 },
            UnitDef { name: "Kelvin (K)", to_base: 1.0 },
        ],
        UnitCategory::Data => &[
            UnitDef { name: "Bytes (B)", to_base: 1.0 },
            UnitDef { name: "Kilobytes (KB)", to_base: 1_000.0 },
            UnitDef { name: "Megabytes (MB)", to_base: 1_000_000.0 },
            UnitDef { name: "Gigabytes (GB)", to_base: 1_000_000_000.0 },
            UnitDef { name: "Terabytes (TB)", to_base: 1_000_000_000_000.0 },
            UnitDef { name: "Kibibytes (KiB)", to_base: 1024.0 },
            UnitDef { name: "Mebibytes (MiB)", to_base: 1_048_576.0 },
            UnitDef { name: "Gibibytes (GiB)", to_base: 1_073_741_824.0 },
        ],
        UnitCategory::Time => &[
            UnitDef { name: "Milliseconds (ms)", to_base: 0.001 },
            UnitDef { name: "Seconds (s)", to_base: 1.0 },
            UnitDef { name: "Minutes (min)", to_base: 60.0 },
            UnitDef { name: "Hours (hr)", to_base: 3600.0 },
            UnitDef { name: "Days", to_base: 86_400.0 },
            UnitDef { name: "Weeks", to_base: 604_800.0 },
        ],
        UnitCategory::Speed => &[
            UnitDef { name: "Meters/sec (m/s)", to_base: 1.0 },
            UnitDef { name: "Kilometers/hr (km/h)", to_base: 1.0 / 3.6 },
            UnitDef { name: "Miles/hr (mph)", to_base: 0.447_04 },
            UnitDef { name: "Knots (kn)", to_base: 1852.0 / 3600.0 },
        ],
        UnitCategory::Volume => &[
            UnitDef { name: "Milliliters (mL)", to_base: 0.001 },
            UnitDef { name: "Liters (L)", to_base: 1.0 },
            UnitDef { name: "US Fluid Ounces (fl oz)", to_base: 0.029_573_529_562_5 },
            UnitDef { name: "US Cups", to_base: 0.236_588_236_5 },
            UnitDef { name: "US Gallons (gal)", to_base: 3.785_411_784 },
        ],
    }
}

/// Convert `value` from unit index `from_idx` to `to_idx` within `category`.
#[must_use]
pub fn convert_unit(category: UnitCategory, from_idx: usize, to_idx: usize, value: f64) -> f64 {
    if category == UnitCategory::Temperature {
        let celsius = match from_idx {
            1 => (value - 32.0) * 5.0 / 9.0,
            2 => value - 273.15,
            _ => value,
        };
        return match to_idx {
            1 => celsius * 9.0 / 5.0 + 32.0,
            2 => celsius + 273.15,
            _ => celsius,
        };
    }
    let list = units_for(category);
    let Some(src) = list.get(from_idx) else { return value };
    let Some(dst) = list.get(to_idx) else { return value };
    value * src.to_base / dst.to_base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scientific_expression_respects_precedence_trig_and_errors() {
        assert_eq!(format_number(evaluate("2 + 3 * 4", AngleMode::Deg).expect("eval")), "14");
        assert_eq!(format_number(evaluate("(2 + 3) * 4", AngleMode::Deg).expect("eval")), "20");
        assert_eq!(format_number(evaluate("2^3^2", AngleMode::Deg).expect("eval")), "512");
        assert_eq!(format_number(evaluate("0.1 + 0.2", AngleMode::Deg).expect("eval")), "0.3");
        assert_eq!(format_number(evaluate("sin(30)", AngleMode::Deg).expect("eval")), "0.5");
        assert_eq!(format_number(evaluate("5!", AngleMode::Deg).expect("eval")), "120");
        assert!(evaluate("10 / 0", AngleMode::Deg).is_err());
        assert!(evaluate("sqrt(-4)", AngleMode::Deg).is_err());
    }

    #[test]
    fn programmer_mode_masks_word_sizes_and_bitwise_ops() {
        assert_eq!(prog_apply(0xFF, ProgOp::Add, 1, WordSize::Byte).expect("wrap"), 0);
        assert_eq!(WordSize::Byte.signed(0xFF), -1);
        assert_eq!(prog_apply(0b1100, ProgOp::Xor, 0b1010, WordSize::Qword).expect("xor"), 0b0110);
        let (hex, dec, oct, bin) = format_programmer(255, WordSize::Byte);
        assert_eq!(hex, "FF");
        assert_eq!(dec, "-1");
        assert_eq!(oct, "377");
        assert_eq!(bin, "1111 1111");
    }

    #[test]
    fn date_calculator_handles_leap_years_and_round_trips() {
        let a = SimpleDate::parse("2024-02-28").expect("a");
        let b = SimpleDate::parse("2024-03-01").expect("b");
        assert_eq!(date_difference(a, b), (2, 0, 2));
        assert_eq!(a.add_days(2), b);
        assert!(SimpleDate::parse("2025-02-29").is_err(), "2025 is not a leap year");
    }

    #[test]
    fn unit_converter_handles_temperature_and_length() {
        assert_eq!(format_number(convert_unit(UnitCategory::Temperature, 0, 1, 100.0)), "212");
        assert_eq!(format_number(convert_unit(UnitCategory::Temperature, 1, 0, 32.0)), "0");
        assert_eq!(format_number(convert_unit(UnitCategory::Length, 3, 2, 1.5)), "1500");
        assert_eq!(format_number(convert_unit(UnitCategory::Data, 7, 6, 1.0)), "1024");
    }
}
