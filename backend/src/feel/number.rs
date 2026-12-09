//! The numbers of FEEL: decimals of 34 significant digits, as the DMN standard asks (the
//! decimal128 of IEEE 754-2008), so that `0.1 + 0.2` is `0.3` and a sum of money is exact.
//!
//! Every result is rounded to 34 digits, half to even. A result too large to be written with
//! an exponent of 6144 is no number (`None`, which FEEL turns into `null`); one too small is 0.
//!
//! JSON has no decimals. A number that comes from JSON is taken as it is written there in its
//! shortest form (the float `0.1` is the decimal 0.1), and a number that goes to JSON is a whole
//! number when it is one that fits 64 bits, and otherwise the nearest 64-bit float, which holds
//! 15 to 17 digits. `string(n)` gives all the digits as text.

use std::cmp::Ordering;
use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use bigdecimal::num_bigint::BigInt;
use bigdecimal::{BigDecimal, One, RoundingMode, Signed, ToPrimitive, Zero};
use serde_json::{Value as Json, json};

const DIGITS: u64 = 34;
/// The digits kept while a root, a power or a logarithm is worked out.
const WORKING: u64 = 50;
const MAX_EXPONENT: i64 = 6144;
const MIN_EXPONENT: i64 = -6176;

#[derive(Clone, PartialEq, PartialOrd)]
pub struct Number(BigDecimal);

/// How a number is brought to fewer digits.
#[derive(Clone, Copy)]
pub enum Rounding {
    Floor,
    Ceiling,
    Up,
    Down,
    HalfUp,
    HalfDown,
    HalfEven,
}

impl fmt::Debug for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_text())
    }
}

fn to_digits(x: BigDecimal, digits: u64) -> BigDecimal {
    if x.digits() > digits {
        x.with_precision_round(NonZeroU64::new(digits).unwrap_or(NonZeroU64::MIN), RoundingMode::HalfEven)
    } else {
        x
    }
}

/// A result as a number: rounded to 34 digits, written without zeros at its end.
fn fit(x: BigDecimal) -> Option<Number> {
    if x.is_zero() {
        return Some(Number(BigDecimal::zero()));
    }
    let x = to_digits(x, DIGITS).normalized();
    match x.order_of_magnitude() {
        m if m > MAX_EXPONENT => None,
        m if m < MIN_EXPONENT => Some(Number(BigDecimal::zero())),
        _ => Some(Number(x)),
    }
}

impl From<i64> for Number {
    fn from(n: i64) -> Number {
        Number(BigDecimal::from(n).normalized())
    }
}

impl From<i32> for Number {
    fn from(n: i32) -> Number {
        Number::from(n as i64)
    }
}

impl From<u32> for Number {
    fn from(n: u32) -> Number {
        Number::from(n as i64)
    }
}

impl From<usize> for Number {
    fn from(n: usize) -> Number {
        Number(BigDecimal::from(n as u64).normalized())
    }
}

impl Number {
    pub fn zero() -> Number {
        Number(BigDecimal::zero())
    }

    pub fn from_i128(n: i128) -> Number {
        Number(to_digits(BigDecimal::new(BigInt::from(n), 0), DIGITS).normalized())
    }

    /// A float as the decimal it is written as in its shortest form: 0.1 is 0.1.
    pub fn from_f64(f: f64) -> Option<Number> {
        if !f.is_finite() {
            return None;
        }
        fit(BigDecimal::from_str(&format!("{f:e}")).ok()?)
    }

    pub fn from_json(n: &serde_json::Number) -> Option<Number> {
        if let Some(i) = n.as_i64() {
            Some(Number::from(i))
        } else if let Some(u) = n.as_u64() {
            Some(Number(BigDecimal::from(u).normalized()))
        } else {
            Number::from_f64(n.as_f64()?)
        }
    }

    /// A number as it is written: digits, a point, an exponent (`12`, `.5`, `1.5e3`, `-2`).
    pub fn parse(text: &str) -> Option<Number> {
        let body = text.strip_prefix(['-', '+']).unwrap_or(text);
        let (mantissa, exponent) = match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e)),
            None => (body, None),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
        if !digits(whole) || !digits(fraction) || (whole.is_empty() && fraction.is_empty()) {
            return None;
        }
        if let Some(e) = exponent {
            let e = e.strip_prefix(['-', '+']).unwrap_or(e);
            if e.is_empty() || !digits(e) || e.trim_start_matches('0').len() > 6 {
                return None;
            }
        }
        fit(BigDecimal::from_str(text.strip_prefix('+').unwrap_or(text)).ok()?)
    }

    pub fn to_f64(&self) -> f64 {
        self.0.to_scientific_notation().parse().unwrap_or(f64::NAN)
    }

    pub fn to_json(&self) -> Json {
        if self.0.is_integer() {
            if let Some(i) = self.0.to_i64() {
                return json!(i);
            }
            if let Some(u) = self.0.to_u64() {
                return json!(u);
            }
        }
        match self.to_f64() {
            f if f.is_finite() => json!(f),
            _ => Json::Null,
        }
    }

    /// As `string()` writes it: every digit, no exponent, no zeros after the last digit.
    pub fn to_text(&self) -> String {
        self.0.to_plain_string()
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_zero()
    }

    pub fn is_negative(&self) -> bool {
        self.0.is_negative()
    }

    pub fn is_integer(&self) -> bool {
        self.0.is_integer()
    }

    /// The number when it is whole and fits 64 bits.
    pub fn to_i64(&self) -> Option<i64> {
        if self.0.is_integer() { self.0.to_i64() } else { None }
    }

    /// The whole part, when it fits 64 bits.
    pub fn trunc_i64(&self) -> Option<i64> {
        self.0.with_scale_round(0, RoundingMode::Down).to_i64()
    }

    /// The nearest whole number (a half goes away from zero), when it fits 128 bits.
    pub fn round_i128(&self) -> Option<i128> {
        self.0.with_scale_round(0, RoundingMode::HalfUp).into_bigint_and_exponent().0.to_i128()
    }

    pub fn order(&self, other: &Number) -> Ordering {
        self.0.cmp(&other.0)
    }

    pub fn neg(&self) -> Number {
        Number(-&self.0)
    }

    pub fn abs(&self) -> Number {
        Number(self.0.abs())
    }

    pub fn add(&self, other: &Number) -> Option<Number> {
        fit(&self.0 + &other.0)
    }

    pub fn sub(&self, other: &Number) -> Option<Number> {
        fit(&self.0 - &other.0)
    }

    pub fn mul(&self, other: &Number) -> Option<Number> {
        fit(&self.0 * &other.0)
    }

    pub fn div(&self, other: &Number) -> Option<Number> {
        if other.0.is_zero() {
            return None;
        }
        fit(&self.0 / &other.0)
    }

    /// `self - other * floor(self / other)`: the remainder with the sign of the divisor.
    pub fn modulo(&self, other: &Number) -> Option<Number> {
        if other.0.is_zero() {
            return None;
        }
        // The division is exact to a hundred digits: enough for the whole part of any quotient
        // of two numbers of 34.
        let quotient = (&self.0 / &other.0).with_scale_round(0, RoundingMode::Floor);
        fit(&self.0 - &other.0 * quotient)
    }

    /// Rounded to `scale` digits after the point (before it, when negative).
    pub fn round(&self, scale: i64, how: Rounding) -> Option<Number> {
        let mode = match how {
            Rounding::Floor => RoundingMode::Floor,
            Rounding::Ceiling => RoundingMode::Ceiling,
            Rounding::Up => RoundingMode::Up,
            Rounding::Down => RoundingMode::Down,
            Rounding::HalfUp => RoundingMode::HalfUp,
            Rounding::HalfDown => RoundingMode::HalfDown,
            Rounding::HalfEven => RoundingMode::HalfEven,
        };
        fit(self.0.with_scale_round(scale, mode))
    }

    pub fn sqrt(&self) -> Option<Number> {
        if self.0.is_negative() {
            return None;
        }
        let context = bigdecimal::Context::new(NonZeroU64::new(WORKING)?, RoundingMode::HalfEven);
        fit(self.0.sqrt_with_context(&context)?)
    }

    pub fn exp(&self) -> Option<Number> {
        fit(exp(&self.0)?)
    }

    /// The natural logarithm.
    pub fn ln(&self) -> Option<Number> {
        fit(ln(&self.0)?)
    }

    pub fn pow(&self, exponent: &Number) -> Option<Number> {
        if let Some(n) = exponent.to_i64().filter(|n| n.unsigned_abs() <= 999_999_999) {
            let power = pow_whole(&self.0, n.unsigned_abs())?;
            return if n >= 0 {
                fit(power)
            } else if power.is_zero() {
                None
            } else {
                fit(BigDecimal::one() / power)
            };
        }
        match self.0.sign() {
            bigdecimal::num_bigint::Sign::Plus => fit(exp(&(to_digits(ln(&self.0)?, WORKING) * &exponent.0))?),
            bigdecimal::num_bigint::Sign::NoSign if !exponent.is_negative() => Some(Number::zero()),
            _ => None,
        }
    }
}

/// `x` to a whole power by squaring, kept to a few digits more than the answer needs.
fn pow_whole(x: &BigDecimal, mut n: u64) -> Option<BigDecimal> {
    let keep = DIGITS + 16;
    let mut result = BigDecimal::one();
    let mut square = to_digits(x.clone(), keep);
    while n > 0 {
        if n & 1 == 1 {
            result = to_digits(&result * &square, keep);
        }
        n >>= 1;
        if n > 0 {
            square = to_digits(square.square(), keep);
        }
        // Far outside what a number can be: no need to go on.
        if result.order_of_magnitude().abs() > 4 * MAX_EXPONENT || (n > 0 && square.order_of_magnitude().abs() > 1 << 40) {
            return if result.order_of_magnitude() > 0 || square.order_of_magnitude() > 0 {
                None
            } else {
                Some(BigDecimal::zero())
            };
        }
    }
    Some(result)
}

/// e to the power x: the series for a small argument, squared back up.
fn exp(x: &BigDecimal) -> Option<BigDecimal> {
    if x.is_zero() {
        return Some(BigDecimal::one());
    }
    // e^14150 is the first power of e that is too large, e^-14250 the first that is nothing.
    match x.order_of_magnitude() {
        m if m >= 5 => return if x.is_negative() { Some(BigDecimal::zero()) } else { None },
        _ => {}
    }
    let size = x.abs().to_f64().unwrap_or(f64::MAX);
    if size > 14_300.0 {
        return if x.is_negative() { Some(BigDecimal::zero()) } else { None };
    }
    let halvings = if size > 0.5 { (size / 0.5).log2().ceil() as u32 } else { 0 };
    let keep = WORKING + halvings as u64;
    let small = to_digits(x / BigDecimal::from(1u64 << halvings), keep);
    let (mut sum, mut term) = (BigDecimal::one(), BigDecimal::one());
    for n in 1u32..400 {
        term = to_digits(&term * &small / BigDecimal::from(n), keep);
        if term.is_zero() || term.order_of_magnitude() < -(keep as i64) - 2 {
            break;
        }
        sum = to_digits(sum + &term, keep);
    }
    for _ in 0..halvings {
        sum = to_digits(sum.square(), keep);
    }
    Some(sum)
}

/// The natural logarithm, from a first guess in floats brought to full length with e^y.
fn ln(x: &BigDecimal) -> Option<BigDecimal> {
    if !x.is_positive() {
        return None;
    }
    if x.is_one() {
        return Some(BigDecimal::zero());
    }
    let magnitude = x.order_of_magnitude();
    let mantissa = (x * BigDecimal::new(BigInt::one(), magnitude)).to_f64()?;
    let guess = mantissa.ln() + magnitude as f64 * std::f64::consts::LN_10;
    let mut y = BigDecimal::from_str(&format!("{guess:e}")).ok()?;
    let two = BigDecimal::from(2);
    for _ in 0..3 {
        let e = exp(&y)?;
        let step = to_digits(&two * (x - &e) / (x + &e), WORKING);
        y = to_digits(y + step, WORKING);
    }
    Some(y)
}
