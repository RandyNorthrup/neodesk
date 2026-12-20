// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Arithmetic typed into the launcher: 2*(3+4), 2^10, sqrt(2), 15% → 0.15.
//!
//! The reference parsed the text as a Python expression and evaluated only numbers, `+ - * / // % **`, unary signs,
//! the constants pi and e and a few one-argument functions; anything else is not arithmetic. This module parses
//! the same expressions (Python's grammar and number literals, including `0b`/`0o` and `_` separators) and
//! computes with Python's numbers: whole numbers of any size, doubles with Python's rules for division, remainder,
//! powers and conversion, and the complex numbers a negative number raised to a fraction becomes (only `abs()` of
//! one is a real answer). Results print as Python printed them. Exponents are capped so `9**9**9` cannot hang the
//! launcher, and so is the size of a power's result (`((9^999)^999)^999` hung the reference: fixed in both).

// CPython's arithmetic compares doubles exactly (a whole number, a half, one); so does this port of it.
#![allow(clippy::float_cmp)]

use std::cmp::Ordering;

use nix::errno::Errno;
use num_bigint::{BigInt, BigUint, Sign};
use num_integer::Integer;
use num_traits::{FromPrimitive, One, Signed, ToPrimitive, Zero};

/// Exponents beyond this are not arithmetic.
pub const MAX_EXPONENT: u32 = 1000;
/// A power whose result would have more bits than this is not arithmetic (nothing that large can be shown).
pub const MAX_POWER_BITS: u64 = 1 << 16;
/// Whole floats below 10 to this power print as whole numbers.
pub const MAX_INTEGER_DIGITS: i32 = 15;
/// Other floats print with this many significant digits.
pub const SIGNIFICANT_DIGITS: u8 = 10;
/// Longer text is not a sum.
pub const MAX_LENGTH: usize = 200;
/// Python refuses to print whole numbers longer than this (`sys.get_int_max_str_digits()`).
pub const MAX_STR_DIGITS: usize = 4300;
/// The functions, by name.
pub const FUNCTIONS: [&str; 10] = ["sqrt", "sin", "cos", "tan", "log", "ln", "abs", "round", "floor", "ceil"];
const CONSTANTS: [&str; 2] = ["pi", "e"];
const OPERATOR_CHARS: &str = "0123456789.+-*/%() _";
const DOUBLE_MANTISSA_BITS: u64 = 53;
const DOUBLE_MAX_EXPONENT: u64 = 1024;

/// Not arithmetic, or arithmetic Python refused (division by zero, overflow, a domain error): no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fail;

type Calc<T> = Result<T, Fail>;

/// A Python number.
#[derive(Debug, Clone, PartialEq)]
enum Num {
    Int(BigInt),
    Float(f64),
    Complex(f64, f64),
}

// ---------------------------------------------------------------------------------------------------------------
// Conversions, as CPython makes them.

/// `PyLong_AsDouble`: correctly rounded, an `OverflowError` when too large.
fn int_to_f64(value: &BigInt) -> Calc<f64> {
    let magnitude = value.magnitude();
    let bits = magnitude.bits();
    let unsigned = if bits <= 64 {
        #[allow(clippy::cast_precision_loss)] // the conversion rounds to nearest, ties to even, as CPython's does
        let exact = magnitude.to_u64().ok_or(Fail)? as f64;
        exact
    } else {
        if bits > DOUBLE_MAX_EXPONENT {
            return Err(Fail);
        }
        let shift = bits - 64;
        let top = (magnitude >> shift).to_u64().ok_or(Fail)?;
        let rest = magnitude.clone() & ((BigUint::one() << shift) - BigUint::one());
        // The lowest of the 64 bits stands for everything below them: a tie is only a tie if nothing follows.
        #[allow(clippy::cast_precision_loss)]
        let rounded = (top | u64::from(!rest.is_zero())) as f64;
        scale(rounded, i64::try_from(shift).map_err(|_| Fail)?)
    };
    if unsigned.is_infinite() {
        return Err(Fail);
    }
    Ok(if value.sign() == Sign::Minus { -unsigned } else { unsigned })
}

/// `value` times 2 to the power `exponent`, scaled in steps a double can hold (exact while it stays normal).
fn scale(value: f64, exponent: i64) -> f64 {
    const STEP: i32 = 1000;
    let mut result = value;
    let mut left = exponent;
    while left != 0 {
        let step = left.clamp(-i64::from(STEP), i64::from(STEP));
        result *= 2f64.powi(i32::try_from(step).unwrap_or(STEP));
        left -= step;
    }
    result
}

/// `PyLong_FromDouble`: an exact whole number; infinity and NaN cannot be one.
fn f64_to_int(value: f64) -> Calc<BigInt> {
    if !value.is_finite() {
        return Err(Fail);
    }
    BigInt::from_f64(value).ok_or(Fail)
}

/// `_PyLong_Frexp`: (x, e) with value ≈ x·2^e and 0.5 ≤ x < 1, x correctly rounded.
fn frexp_int(value: &BigUint) -> (f64, i64) {
    let bits = value.bits();
    let exponent = i64::try_from(bits).unwrap_or(i64::MAX);
    if bits <= 64 {
        #[allow(clippy::cast_precision_loss)]
        let whole = value.to_u64().unwrap_or(0) as f64;
        return (scale(whole, -exponent), exponent);
    }
    let shift = bits - 64;
    let top = (value >> shift).to_u64().unwrap_or(0);
    let rest = value.clone() & ((BigUint::one() << shift) - BigUint::one());
    #[allow(clippy::cast_precision_loss)]
    let mut x = scale((top | u64::from(!rest.is_zero())) as f64, -64);
    let mut e = exponent;
    if x >= 1.0 {
        x /= 2.0;
        e += 1;
    }
    (x, e)
}

fn to_f64(value: &Num) -> Calc<f64> {
    match value {
        Num::Int(n) => int_to_f64(n),
        Num::Float(f) => Ok(*f),
        Num::Complex(..) => Err(Fail),
    }
}

fn to_complex(value: &Num) -> Calc<(f64, f64)> {
    match value {
        Num::Complex(re, im) => Ok((*re, *im)),
        other => Ok((to_f64(other)?, 0.0)),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Complex arithmetic (CPython's complexobject.c).

fn c_prod(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// `_Py_c_quot`; a zero divisor is EDOM.
fn c_quot(a: (f64, f64), b: (f64, f64)) -> Result<(f64, f64), Errno> {
    let (abs_breal, abs_bimag) = (b.0.abs(), b.1.abs());
    if abs_breal >= abs_bimag {
        if abs_breal == 0.0 {
            return Err(Errno::EDOM);
        }
        let ratio = b.1 / b.0;
        let denom = b.0 + b.1 * ratio;
        Ok(((a.0 + a.1 * ratio) / denom, (a.1 - a.0 * ratio) / denom))
    } else if abs_bimag >= abs_breal {
        let ratio = b.0 / b.1;
        let denom = b.0 * ratio + b.1;
        Ok(((a.0 * ratio + a.1) / denom, (a.1 * ratio - a.0) / denom))
    } else {
        Ok((f64::NAN, f64::NAN))
    }
}

fn c_powu(x: (f64, f64), n: i64) -> (f64, f64) {
    let mut r = (1.0, 0.0);
    let mut p = x;
    let mut mask: i64 = 1;
    while mask > 0 && n >= mask {
        if n & mask != 0 {
            r = c_prod(r, p);
        }
        mask = mask.wrapping_shl(1);
        p = c_prod(p, p);
    }
    r
}

/// `_Py_ADJUST_ERANGE2`: an infinite result is a range error; a range error that came out as zero is not.
fn adjust_erange2(errno: Errno, re: f64, im: f64) -> Errno {
    if errno == Errno::UnknownErrno {
        if re.is_infinite() || im.is_infinite() { Errno::ERANGE } else { errno }
    } else if errno == Errno::ERANGE && re == 0.0 && im == 0.0 {
        Errno::UnknownErrno
    } else {
        errno
    }
}

fn complex_pow(a: (f64, f64), b: (f64, f64)) -> Calc<Num> {
    Errno::clear();
    let (result, errno) = if b.1 == 0.0 && b.0 == b.0.floor() && b.0.abs() <= 100.0 {
        #[allow(clippy::cast_possible_truncation)] // a whole number of at most 100
        let n = b.0 as i64;
        let p = if n > 0 { Ok(c_powu(a, n)) } else { c_quot((1.0, 0.0), c_powu(a, -n)) };
        match p {
            Ok(p) => (p, adjust_erange2(Errno::last(), p.0, p.1)),
            Err(errno) => ((0.0, 0.0), errno),
        }
    } else if b.0 == 0.0 && b.1 == 0.0 {
        ((1.0, 0.0), Errno::last())
    } else if a.0 == 0.0 && a.1 == 0.0 {
        let errno = if b.1 != 0.0 || b.0 < 0.0 { Errno::EDOM } else { Errno::last() };
        ((0.0, 0.0), errno)
    } else {
        let vabs = a.0.hypot(a.1);
        let mut len = vabs.powf(b.0);
        let at = a.1.atan2(a.0);
        let mut phase = at * b.0;
        if b.1 != 0.0 {
            len *= (-at * b.1).exp();
            phase += b.1 * vabs.ln();
        }
        let p = (len * phase.cos(), len * phase.sin());
        (p, adjust_erange2(Errno::last(), p.0, p.1))
    };
    if errno == Errno::EDOM || errno == Errno::ERANGE {
        return Err(Fail);
    }
    Ok(Num::Complex(result.0, result.1))
}

// ---------------------------------------------------------------------------------------------------------------
// Float arithmetic (CPython's floatobject.c).

fn is_odd_integer(x: f64) -> bool {
    x.abs() % 2.0 == 1.0
}

/// `float_pow`, which hands a negative number raised to a fraction to complex.
fn float_pow(iv: f64, iw: f64) -> Calc<Num> {
    if iw == 0.0 {
        return Ok(Num::Float(1.0));
    }
    if iv.is_nan() {
        return Ok(Num::Float(iv));
    }
    if iw.is_nan() {
        return Ok(Num::Float(if iv == 1.0 { 1.0 } else { iw }));
    }
    if iw.is_infinite() {
        let magnitude = iv.abs();
        return Ok(Num::Float(if magnitude == 1.0 {
            1.0
        } else if (iw > 0.0) == (magnitude > 1.0) {
            iw.abs()
        } else {
            0.0
        }));
    }
    if iv.is_infinite() {
        let odd = is_odd_integer(iw);
        return Ok(Num::Float(if iw > 0.0 {
            if odd { iv } else { iv.abs() }
        } else if odd {
            0f64.copysign(iv)
        } else {
            0.0
        }));
    }
    if iv == 0.0 {
        if iw < 0.0 {
            return Err(Fail); // ZeroDivisionError: zero to a negative power
        }
        return Ok(Num::Float(if is_odd_integer(iw) { iv } else { 0.0 }));
    }
    let mut base = iv;
    let mut negate = false;
    if iv < 0.0 {
        if iw != iw.floor() {
            return complex_pow((iv, 0.0), (iw, 0.0)); // negative numbers raised to fractional powers become complex
        }
        base = -iv;
        negate = is_odd_integer(iw);
    }
    if base == 1.0 {
        return Ok(Num::Float(if negate { -1.0 } else { 1.0 }));
    }
    Errno::clear();
    let mut ix = base.powf(iw);
    let mut errno = Errno::last();
    if errno == Errno::UnknownErrno {
        if ix.is_infinite() {
            errno = Errno::ERANGE;
        }
    } else if errno == Errno::ERANGE && ix == 0.0 {
        errno = Errno::UnknownErrno;
    }
    if negate {
        ix = -ix;
    }
    if errno == Errno::UnknownErrno { Ok(Num::Float(ix)) } else { Err(Fail) }
}

/// `_float_div_mod`: the floored quotient and the remainder with the divisor's sign.
fn float_div_mod(vx: f64, wx: f64) -> Calc<(f64, f64)> {
    if wx == 0.0 {
        return Err(Fail);
    }
    let mut modulo = vx % wx;
    let mut div = (vx - modulo) / wx;
    if modulo == 0.0 {
        modulo = 0f64.copysign(wx);
    } else if (wx < 0.0) != (modulo < 0.0) {
        modulo += wx;
        div -= 1.0;
    }
    let floordiv = if div == 0.0 {
        0f64.copysign(vx / wx)
    } else {
        let floored = div.floor();
        if div - floored > 0.5 { floored + 1.0 } else { floored }
    };
    Ok((floordiv, modulo))
}

fn float_rem(vx: f64, wx: f64) -> Calc<f64> {
    if wx == 0.0 {
        return Err(Fail);
    }
    let modulo = vx % wx;
    Ok(if modulo == 0.0 {
        0f64.copysign(wx)
    } else if (wx < 0.0) != (modulo < 0.0) {
        modulo + wx
    } else {
        modulo
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Whole numbers.

/// `long_true_divide`: the correctly rounded quotient.
fn int_true_divide(a: &BigInt, b: &BigInt) -> Calc<f64> {
    if b.is_zero() {
        return Err(Fail);
    }
    let negative = (a.sign() == Sign::Minus) != (b.sign() == Sign::Minus);
    let signed = |value: f64| if negative { -value } else { value };
    let (na, nb) = (a.magnitude(), b.magnitude());
    if na.is_zero() {
        return Ok(signed(0.0));
    }
    let limit = BigUint::one() << DOUBLE_MANTISSA_BITS;
    if na <= &limit && nb <= &limit {
        let (x, y) = (int_to_f64(&BigInt::from(na.clone()))?, int_to_f64(&BigInt::from(nb.clone()))?);
        return Ok(signed(x / y));
    }
    let diff = i64::try_from(na.bits()).map_err(|_| Fail)? - i64::try_from(nb.bits()).map_err(|_| Fail)?;
    if diff > 1025 {
        return Err(Fail); // OverflowError: integer division result too large for a float
    }
    if diff < -1080 {
        return Ok(signed(0.0));
    }
    let shift = 55 - diff;
    let (numerator, denominator) = match shift.cmp(&0) {
        Ordering::Greater => (na << shift.unsigned_abs(), nb.clone()),
        Ordering::Less => (na.clone(), nb << shift.unsigned_abs()),
        Ordering::Equal => (na.clone(), nb.clone()),
    };
    let (quotient, remainder) = numerator.div_rem(&denominator);
    let top = quotient.to_u64().ok_or(Fail)?;
    #[allow(clippy::cast_precision_loss)] // rounds to nearest, ties to even; the low bit carries the remainder
    let rounded = (top | u64::from(!remainder.is_zero())) as f64;
    let value = scale(rounded, -shift);
    if value.is_infinite() {
        return Err(Fail);
    }
    Ok(signed(value))
}

fn int_pow(base: &BigInt, exponent: &BigInt) -> Calc<Num> {
    if exponent.sign() == Sign::Minus {
        return float_pow(int_to_f64(base)?, int_to_f64(exponent)?);
    }
    let power = exponent.to_u32().ok_or(Fail)?;
    if base.magnitude() > &BigUint::one() && base.magnitude().bits() * u64::from(power) > MAX_POWER_BITS {
        return Err(Fail);
    }
    Ok(Num::Int(base.pow(power)))
}

// ---------------------------------------------------------------------------------------------------------------
// The operators.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
}

fn binary(op: Op, a: &Num, b: &Num) -> Calc<Num> {
    if let (Num::Int(x), Num::Int(y)) = (a, b) {
        return match op {
            Op::Add => Ok(Num::Int(x + y)),
            Op::Sub => Ok(Num::Int(x - y)),
            Op::Mul => Ok(Num::Int(x * y)),
            Op::Div => int_true_divide(x, y).map(Num::Float),
            Op::FloorDiv | Op::Mod if y.is_zero() => Err(Fail),
            Op::FloorDiv => Ok(Num::Int(x.div_floor(y))),
            Op::Mod => Ok(Num::Int(x.mod_floor(y))),
            Op::Pow => int_pow(x, y),
        };
    }
    if matches!(a, Num::Complex(..)) || matches!(b, Num::Complex(..)) {
        return complex_binary(op, a, b);
    }
    let (x, y) = (to_f64(a)?, to_f64(b)?);
    match op {
        Op::Add => Ok(Num::Float(x + y)),
        Op::Sub => Ok(Num::Float(x - y)),
        Op::Mul => Ok(Num::Float(x * y)),
        Op::Div if y == 0.0 => Err(Fail),
        Op::Div => Ok(Num::Float(x / y)),
        Op::FloorDiv => float_div_mod(x, y).map(|(quotient, _)| Num::Float(quotient)),
        Op::Mod => float_rem(x, y).map(Num::Float),
        Op::Pow => float_pow(x, y),
    }
}

/// Mixed and complex operands, with Python 3.14's rules (a real operand acts on the real part only).
fn complex_binary(op: Op, a: &Num, b: &Num) -> Calc<Num> {
    let complex = |(re, im): (f64, f64)| Ok(Num::Complex(re, im));
    match (op, a, b) {
        (Op::FloorDiv | Op::Mod, ..) => Err(Fail), // TypeError: no floor division of complex numbers
        (Op::Pow, ..) => complex_pow(to_complex(a)?, to_complex(b)?),
        (Op::Add, Num::Complex(re, im), real) | (Op::Add, real, Num::Complex(re, im))
            if !matches!(real, Num::Complex(..)) =>
        {
            complex((re + to_f64(real)?, *im))
        }
        (Op::Sub, Num::Complex(re, im), real) if !matches!(real, Num::Complex(..)) => {
            complex((re - to_f64(real)?, *im))
        }
        (Op::Sub, real, Num::Complex(re, im)) if !matches!(real, Num::Complex(..)) => {
            complex((to_f64(real)? - re, -im))
        }
        (Op::Mul, Num::Complex(re, im), real) | (Op::Mul, real, Num::Complex(re, im))
            if !matches!(real, Num::Complex(..)) =>
        {
            let x = to_f64(real)?;
            complex((re * x, im * x))
        }
        (Op::Div, Num::Complex(re, im), real) if !matches!(real, Num::Complex(..)) => {
            let x = to_f64(real)?;
            if x == 0.0 { Err(Fail) } else { complex((re / x, im / x)) }
        }
        (Op::Add, ..) => {
            let (x, y) = (to_complex(a)?, to_complex(b)?);
            complex((x.0 + y.0, x.1 + y.1))
        }
        (Op::Sub, ..) => {
            let (x, y) = (to_complex(a)?, to_complex(b)?);
            complex((x.0 - y.0, x.1 - y.1))
        }
        (Op::Mul, ..) => complex(c_prod(to_complex(a)?, to_complex(b)?)),
        (Op::Div, ..) => c_quot(to_complex(a)?, to_complex(b)?).map_or(Err(Fail), complex),
    }
}

/// `abs(value)`.
fn absolute(value: &Num) -> Calc<Num> {
    match value {
        Num::Int(n) => Ok(Num::Int(n.abs())),
        Num::Float(f) => Ok(Num::Float(f.abs())),
        Num::Complex(re, im) => {
            if re.is_infinite() || im.is_infinite() {
                return Ok(Num::Float(f64::INFINITY));
            }
            if re.is_nan() || im.is_nan() {
                return Ok(Num::Float(f64::NAN));
            }
            let magnitude = re.hypot(*im);
            if magnitude.is_infinite() { Err(Fail) } else { Ok(Num::Float(magnitude)) }
        }
    }
}

/// Whether `abs(exponent)` exceeds [`MAX_EXPONENT`] (NaN does not).
fn exponent_too_large(exponent: &Num) -> Calc<bool> {
    Ok(match absolute(exponent)? {
        Num::Int(n) => n > BigInt::from(MAX_EXPONENT),
        Num::Float(f) => f > f64::from(MAX_EXPONENT),
        Num::Complex(..) => false,
    })
}

/// `math_1`: a real function of a real; a NaN from a number or an infinity from a finite number is an error.
fn math_1(value: &Num, function: fn(f64) -> f64) -> Calc<Num> {
    let x = to_f64(value)?;
    let r = function(x);
    if (r.is_nan() && !x.is_nan()) || (r.is_infinite() && x.is_finite()) {
        return Err(Fail);
    }
    Ok(Num::Float(r))
}

/// `loghelper`: logarithms of whole numbers of any size.
fn logarithm(value: &Num, function: fn(f64) -> f64) -> Calc<Num> {
    let real_log = |x: f64| -> Calc<f64> {
        if x.is_finite() {
            if x > 0.0 { Ok(function(x)) } else { Err(Fail) }
        } else if x.is_nan() || x > 0.0 {
            Ok(x)
        } else {
            Err(Fail)
        }
    };
    match value {
        Num::Int(n) => {
            if n.sign() != Sign::Plus {
                return Err(Fail);
            }
            if let Ok(x) = int_to_f64(n) {
                real_log(x).map(Num::Float)
            } else {
                let (x, e) = frexp_int(n.magnitude());
                #[allow(clippy::cast_precision_loss)] // a bit count
                let bits = e as f64;
                Ok(Num::Float(function(x) + function(2.0) * bits))
            }
        }
        Num::Float(x) => real_log(*x).map(Num::Float),
        Num::Complex(..) => Err(Fail),
    }
}

/// `round(value)`: halves to even, a whole number.
fn round_half_even(value: &Num) -> Calc<Num> {
    match value {
        Num::Int(n) => Ok(Num::Int(n.clone())),
        Num::Float(x) => {
            let mut rounded = x.round();
            if (x - rounded).abs() == 0.5 {
                rounded = 2.0 * (x / 2.0).round();
            }
            f64_to_int(rounded).map(Num::Int)
        }
        Num::Complex(..) => Err(Fail),
    }
}

fn whole(value: &Num, function: fn(f64) -> f64) -> Calc<Num> {
    match value {
        Num::Int(n) => Ok(Num::Int(n.clone())),
        Num::Float(x) => f64_to_int(function(*x)).map(Num::Int),
        Num::Complex(..) => Err(Fail),
    }
}

fn call(name: &str, argument: &Num) -> Calc<Num> {
    match name {
        "sqrt" => math_1(argument, f64::sqrt),
        "sin" => math_1(argument, f64::sin),
        "cos" => math_1(argument, f64::cos),
        "tan" => math_1(argument, f64::tan),
        "log" => logarithm(argument, f64::log10),
        "ln" => logarithm(argument, f64::ln),
        "abs" => absolute(argument),
        "round" => round_half_even(argument),
        "floor" => whole(argument, f64::floor),
        "ceil" => whole(argument, f64::ceil),
        _ => Err(Fail),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Parsing: Python's tokens and grammar for these expressions.

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Number(Num),
    Name(String),
    Op(&'static str),
}

/// A run of digits with single underscores between them (`digitpart`); returns where it ends.
fn digit_part(chars: &[char], start: usize, is_digit: fn(char) -> bool) -> Option<usize> {
    let mut i = start;
    if !chars.get(i).copied().is_some_and(is_digit) {
        return None;
    }
    while i < chars.len() {
        if is_digit(chars[i]) {
            i += 1;
        } else if chars[i] == '_' && chars.get(i + 1).copied().is_some_and(is_digit) {
            i += 2;
        } else {
            break;
        }
    }
    Some(i)
}

fn number(chars: &[char], start: usize) -> Calc<(Num, usize)> {
    let text = |from: usize, to: usize| chars[from..to].iter().filter(|c| **c != '_').collect::<String>();
    let follows_name = |at: usize| chars.get(at).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
    if chars[start] == '0' && matches!(chars.get(start + 1), Some('b' | 'o')) {
        let (radix, is_digit): (u32, fn(char) -> bool) =
            if chars[start + 1] == 'b' { (2, |c| matches!(c, '0' | '1')) } else { (8, |c| matches!(c, '0'..='7')) };
        let mut i = start + 2;
        let mut any = false;
        loop {
            if chars.get(i) == Some(&'_') && chars.get(i + 1).copied().is_some_and(is_digit) {
                i += 1;
            }
            if chars.get(i).copied().is_some_and(is_digit) {
                i += 1;
                any = true;
            } else {
                break;
            }
        }
        if !any || follows_name(i) {
            return Err(Fail);
        }
        let digits = text(start + 2, i);
        return BigInt::parse_bytes(digits.as_bytes(), radix).map(|n| (Num::Int(n), i)).ok_or(Fail);
    }
    let decimal = |c: char| c.is_ascii_digit();
    let mut i = start;
    let integer_end = digit_part(chars, i, decimal);
    let mut is_float = false;
    if let Some(end) = integer_end {
        i = end;
    }
    if chars.get(i) == Some(&'.') {
        match digit_part(chars, i + 1, decimal) {
            Some(end) => i = end,
            None if integer_end.is_some() => i += 1, // "1." is a float
            None => return Err(Fail),
        }
        is_float = true;
    } else if integer_end.is_none() {
        return Err(Fail);
    }
    if chars.get(i) == Some(&'e') {
        let mut j = i + 1;
        if matches!(chars.get(j), Some('+' | '-')) {
            j += 1;
        }
        i = digit_part(chars, j, decimal).ok_or(Fail)?;
        is_float = true;
    }
    if follows_name(i) {
        return Err(Fail);
    }
    let literal = text(start, i);
    if is_float {
        return literal.parse::<f64>().map(|f| (Num::Float(f), i)).map_err(|_| Fail);
    }
    if literal.len() > 1 && literal.starts_with('0') && literal.chars().any(|c| c != '0') {
        return Err(Fail); // leading zeros in decimal integer literals are not permitted
    }
    BigInt::parse_bytes(literal.as_bytes(), 10).map(|n| (Num::Int(n), i)).ok_or(Fail)
}

fn tokens(expr: &str) -> Calc<Vec<Token>> {
    let chars: Vec<char> = expr.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == ' ' {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let (value, end) = number(&chars, i)?;
            found.push(Token::Number(value));
            i = end;
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            found.push(Token::Name(chars[start..i].iter().collect()));
        } else {
            let pair: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let op = match pair.as_str() {
                "**" => "**",
                "//" => "//",
                _ => match c {
                    '+' => "+",
                    '-' => "-",
                    '*' => "*",
                    '/' => "/",
                    '%' => "%",
                    '(' => "(",
                    ')' => ")",
                    _ => return Err(Fail),
                },
            };
            i += op.len();
            found.push(Token::Op(op));
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Number(Num),
    Name(String),
    Binary(Op, Box<Expr>, Box<Expr>),
    Negative(Box<Expr>),
    Positive(Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at)
    }

    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Token::Op(o)) if *o == op) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn sum(&mut self) -> Calc<Expr> {
        let mut left = self.term()?;
        loop {
            let op = if self.eat("+") {
                Op::Add
            } else if self.eat("-") {
                Op::Sub
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.term()?));
        }
    }

    fn term(&mut self) -> Calc<Expr> {
        let mut left = self.factor()?;
        loop {
            let op = if self.eat("*") {
                Op::Mul
            } else if self.eat("/") {
                Op::Div
            } else if self.eat("//") {
                Op::FloorDiv
            } else if self.eat("%") {
                Op::Mod
            } else {
                return Ok(left);
            };
            left = Expr::Binary(op, Box::new(left), Box::new(self.factor()?));
        }
    }

    fn factor(&mut self) -> Calc<Expr> {
        if self.eat("-") {
            return Ok(Expr::Negative(Box::new(self.factor()?)));
        }
        if self.eat("+") {
            return Ok(Expr::Positive(Box::new(self.factor()?)));
        }
        self.power()
    }

    fn power(&mut self) -> Calc<Expr> {
        let base = self.primary()?;
        if self.eat("**") {
            return Ok(Expr::Binary(Op::Pow, Box::new(base), Box::new(self.factor()?)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Calc<Expr> {
        let mut found = self.atom()?;
        while self.eat("(") {
            let mut arguments = Vec::new();
            if !self.eat(")") {
                arguments.push(self.sum()?);
                if !self.eat(")") {
                    return Err(Fail);
                }
            }
            found = Expr::Call(Box::new(found), arguments);
        }
        Ok(found)
    }

    fn atom(&mut self) -> Calc<Expr> {
        let token = self.peek().cloned().ok_or(Fail)?;
        self.at += 1;
        match token {
            Token::Number(value) => Ok(Expr::Number(value)),
            Token::Name(name) => Ok(Expr::Name(name)),
            Token::Op("(") => {
                let inner = self.sum()?;
                if self.eat(")") { Ok(inner) } else { Err(Fail) }
            }
            Token::Op(_) => Err(Fail),
        }
    }
}

fn parse(expr: &str) -> Calc<Expr> {
    let mut parser = Parser { tokens: tokens(expr)?, at: 0 };
    let tree = parser.sum()?;
    if parser.at == parser.tokens.len() { Ok(tree) } else { Err(Fail) }
}

fn evaluate(node: &Expr) -> Calc<Num> {
    match node {
        Expr::Number(value) => Ok(value.clone()),
        Expr::Binary(op, left, right) => {
            let (a, b) = (evaluate(left)?, evaluate(right)?);
            if *op == Op::Pow && exponent_too_large(&b)? {
                return Err(Fail);
            }
            binary(*op, &a, &b)
        }
        Expr::Negative(operand) => Ok(match evaluate(operand)? {
            Num::Int(n) => Num::Int(-n),
            Num::Float(f) => Num::Float(-f),
            Num::Complex(re, im) => Num::Complex(-re, -im),
        }),
        Expr::Positive(operand) => evaluate(operand),
        Expr::Name(name) => match name.as_str() {
            "pi" => Ok(Num::Float(std::f64::consts::PI)),
            "e" => Ok(Num::Float(std::f64::consts::E)),
            _ => Err(Fail),
        },
        Expr::Call(function, arguments) => match (function.as_ref(), arguments.as_slice()) {
            (Expr::Name(name), [argument]) if FUNCTIONS.contains(&name.as_str()) => call(name, &evaluate(argument)?),
            _ => Err(Fail),
        },
    }
}

/// Integers as integers, other values with [`SIGNIFICANT_DIGITS`]; NaN and infinity are not answers.
fn format(value: &Num) -> Option<String> {
    match value {
        Num::Int(n) => {
            let text = n.to_string();
            let digits = text.trim_start_matches('-').len();
            (digits <= MAX_STR_DIGITS).then_some(text)
        }
        Num::Float(f) if f.is_nan() || f.is_infinite() => None,
        Num::Float(f) if f.fract() == 0.0 && f.abs() < 10f64.powi(MAX_INTEGER_DIGITS) => {
            f64_to_int(*f).ok().map(|n| n.to_string())
        }
        Num::Float(f) => Some(neodesk_core::pyrepr::format_g_precision(*f, SIGNIFICANT_DIGITS)),
        Num::Complex(..) => None,
    }
}

/// The value of an arithmetic expression as text, or None if `text` is not one.
#[must_use]
pub fn calculate(text: &str) -> Option<String> {
    // The multiplication and division signs people type or paste become Python operators.
    let mut expr =
        neodesk_core::pyrepr::strip(text).replace('^', "**").replace('×', "*").replace('÷', "/").replace(',', "");
    let allowed = |c: char| OPERATOR_CHARS.contains(c) || FUNCTIONS.iter().chain(&CONSTANTS).any(|w| w.contains(c));
    if expr.is_empty()
        || expr.chars().count() > MAX_LENGTH
        || !expr.chars().any(|c| c.is_ascii_digit())
        || !expr.chars().all(allowed)
    {
        return None;
    }
    if !"+-*/%(".chars().any(|op| expr.contains(op)) && !FUNCTIONS.iter().any(|f| expr.contains(f)) {
        return None; // a bare number is a search, not a sum
    }
    if let Some(stem) = expr.strip_suffix('%') {
        expr = format!("({stem})/100");
    }
    format(&evaluate(&parse(&expr).ok()?).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_are_worked_out_as_python_works_them_out() {
        for (text, expected) in [
            ("2*(3+4)", Some("14")),
            ("2^10", Some("1024")),
            ("2^100", Some("1267650600228229401496703205376")),
            ("sqrt(2)", Some("1.414213562")),
            ("15%", Some("0.15")),
            ("7 // 2", Some("3")),
            ("-7 // 2", Some("-4")),
            ("-7 % 3", Some("2")),
            ("7.5 % -2", Some("-0.5")),
            ("1/3", Some("0.3333333333")),
            ("10/4", Some("2.5")),
            ("2**-1", Some("0.5")),
            ("-2**2", Some("-4")),
            ("2**3**2", Some("512")),
            ("0b101+0o17", Some("20")),
            ("1_000*2", Some("2000")),
            ("1e3+1", Some("1001")),
            ("round(2.5)", Some("2")),
            ("round(3.5)", Some("4")),
            ("abs((-8)**0.5)", Some("2.828427125")),
            ("(sqrt)(16)", Some("4")),
            ("12345678901.5*1", Some("1.23456789e+10")),
            ("log(1000)", Some("3")),
            ("1,000+1", Some("1001")),
            ("3×4", Some("12")),
            ("8÷2", Some("4")),
        ] {
            assert_eq!(calculate(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn anything_else_is_not_arithmetic() {
        for text in [
            "",
            "42",
            "hello",
            "1/0",
            "1//0",
            "0**-1",
            "9**9**9",
            "sqrt(-1)",
            "pi",
            "sqrt()",
            "sqrt(1)(2)",
            "01+1",
            "1__0+1",
            "1e+",
            "2 3",
            "(1",
            "1)",
            "cos(1e400)",
            "(-8)**0.5",
            "2.0**10000",
            "((9^999)^999)^999",
            "import os",
            "1+x",
        ] {
            assert_eq!(calculate(text), None, "{text}");
        }
    }
}
