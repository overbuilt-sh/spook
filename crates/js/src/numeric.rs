//! Conversions between numbers and text.

use num_bigint::BigInt;
use num_traits::{Num, ToPrimitive};

/// Digits in a radix up to 36, correctly rounded for powers of two.
pub fn parse_radix(digits: &str, radix: u32) -> f64 {
    if digits.len() <= 10 {
        return u64::from_str_radix(digits, radix).map_or(f64::NAN, |v| v as f64);
    }
    BigInt::from_str_radix(digits, radix).map_or(f64::NAN, |v| v.to_f64().unwrap_or(f64::INFINITY))
}

/// The digits of a BigInt literal, possibly with an `0x`, `0o` or `0b` prefix.
pub fn parse_bigint_literal(text: &str) -> BigInt {
    parse_bigint(text).unwrap_or_default()
}

fn parse_bigint(text: &str) -> Option<BigInt> {
    let (digits, radix) = match text.get(..2) {
        Some("0x" | "0X") => (&text[2..], 16),
        Some("0o" | "0O") => (&text[2..], 8),
        Some("0b" | "0B") => (&text[2..], 2),
        _ => (text, 10),
    };
    // The library would accept signs and underscores.
    if !digits.chars().all(|c| c.is_digit(radix)) || digits.is_empty() {
        return None;
    }
    BigInt::parse_bytes(digits.as_bytes(), radix)
}

/// `StringToBigInt`
pub fn string_to_bigint(text: &str) -> Option<BigInt> {
    let text = trim(text);
    if text.is_empty() {
        return Some(BigInt::default());
    }
    match text.strip_prefix(['+', '-']) {
        Some(rest) => {
            let value = rest.chars().all(|c| c.is_ascii_digit()).then(|| parse_bigint(rest))??;
            Some(if text.starts_with('-') { -value } else { value })
        }
        None => parse_bigint(text),
    }
}

/// Strips what JavaScript considers whitespace.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

pub fn is_space(c: char) -> bool {
    crate::syntax::lexer::is_whitespace(c) || crate::syntax::lexer::is_line_terminator(c)
}

/// `StringToNumber`
pub fn string_to_number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    if radix != 10 {
        let digits = &text[2..];
        let valid = !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        return if valid { parse_radix(digits, radix) } else { f64::NAN };
    }
    match decimal_prefix(text) {
        Some((value, length)) if length == text.len() => value,
        _ => f64::NAN,
    }
}

/// The longest prefix that is a decimal number, and its length.
pub fn decimal_prefix(text: &str) -> Option<(f64, usize)> {
    let bytes = text.as_bytes();
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut at = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    if text[at..].starts_with("Infinity") {
        let value = if bytes[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY };
        return Some((value, at + 8));
    }
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if bytes.get(at) == Some(&b'.') {
        fraction = digits(at + 1);
        if whole + fraction > 0 {
            at += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(at + 1), Some(b'+' | b'-')));
        let exponent = digits(at + 1 + sign);
        if exponent > 0 {
            at += 1 + sign + exponent;
        }
    }
    Some((text[..at].parse().ok()?, at))
}

/// The shortest decimal digits that identify `value` (finite, positive), and
/// the position of the decimal point relative to their start.
fn shortest_digits(value: f64) -> (String, i32) {
    let text = format!("{value:e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let digits = mantissa.replace('.', "");
    (digits, exponent.parse::<i32>().unwrap_or(0) + 1)
}

/// `Number::toString` for radix 10.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return (value as i64).to_string();
    }
    if (1e-6..1e21).contains(&value.abs()) {
        return value.to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let (digits, point) = shortest_digits(value.abs());
    let count = digits.len() as i32;
    let body = if count <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - count) as usize))
    } else if 0 < point && point <= 21 {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    } else {
        exponential(&digits, point - 1)
    };
    format!("{sign}{body}")
}

fn exponential(digits: &str, exponent: i32) -> String {
    let (first, rest) = digits.split_at(1);
    let dot = if rest.is_empty() { "" } else { "." };
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{first}{dot}{rest}e{sign}{}", exponent.abs())
}

/// The first `count` significant digits of `value` (finite, positive), rounding
/// halves up, and the position of the decimal point.
fn significant_digits(value: f64, count: usize) -> (String, i32) {
    // Exact: no double has more than 767 significant digits.
    let exact = format!("{value:.766e}");
    let (mantissa, exponent) = exact.split_once('e').unwrap_or((&exact, "0"));
    let mut point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let mut out = digits[..count.min(digits.len())].to_vec();
    if round_up(&mut out, digits.get(count).copied()) {
        out.pop();
        point += 1;
    }
    (String::from_utf8(out).unwrap_or_default(), point)
}

/// Rounds decimal digits by the digit after them. Returns whether they grew by one.
fn round_up(digits: &mut Vec<u8>, next: Option<u8>) -> bool {
    if next.is_none_or(|d| d < b'5') {
        return false;
    }
    for digit in digits.iter_mut().rev() {
        if *digit < b'9' {
            *digit += 1;
            return false;
        }
        *digit = b'0';
    }
    digits.insert(0, b'1');
    true
}

/// `Number.prototype.toFixed` for finite values below 1e21.
pub fn to_fixed(value: f64, places: usize) -> String {
    // Exact: no double has more than 1074 decimal places.
    let exact = format!("{:.1074}", value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut digits: Vec<u8> = whole.bytes().chain(fraction.bytes().take(places)).collect();
    round_up(&mut digits, fraction.as_bytes().get(places).copied());
    let text = String::from_utf8(digits).unwrap_or_default();
    let (whole, fraction) = text.split_at(text.len() - places);
    let sign = if value < 0.0 { "-" } else { "" };
    if places == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

/// `Number.prototype.toExponential` for finite values.
pub fn to_exponential(value: f64, places: Option<usize>) -> String {
    let sign = if value < 0.0 { "-" } else { "" };
    let (digits, point) = match (value == 0.0, places) {
        (true, places) => ("0".repeat(places.unwrap_or(0) + 1), 1),
        (false, None) => shortest_digits(value.abs()),
        (false, Some(places)) => significant_digits(value.abs(), places + 1),
    };
    format!("{sign}{}", exponential(&digits, point - 1))
}

/// `Number.prototype.toPrecision` for finite values.
pub fn to_precision(value: f64, precision: usize) -> String {
    let sign = if value < 0.0 { "-" } else { "" };
    let (digits, point) =
        if value == 0.0 { ("0".repeat(precision), 1) } else { significant_digits(value.abs(), precision) };
    let exponent = point - 1;
    let body = if exponent < -6 || exponent >= precision as i32 {
        exponential(&digits, exponent)
    } else if point == precision as i32 {
        digits
    } else if point > 0 {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    } else {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    };
    format!("{sign}{body}")
}

/// `Number::toString` for other radixes than 10.
pub fn to_radix(value: f64, radix: u32) -> String {
    if !value.is_finite() || value == 0.0 {
        return number_to_string(value);
    }
    let digit = |d: u32| char::from_digit(d, radix).unwrap_or('0');
    let magnitude = value.abs();
    let mut whole = magnitude.trunc();
    let mut fraction = magnitude - whole;
    let mut out: Vec<char> = Vec::new();
    let base = f64::from(radix);
    if whole < 9_007_199_254_740_992.0 {
        while whole >= 1.0 {
            out.push(digit((whole % base) as u32));
            whole = (whole / base).trunc();
        }
        out.reverse();
    } else if let Some(big) = num_traits::FromPrimitive::from_f64(whole) {
        let big: BigInt = big;
        out.extend(big.to_str_radix(radix).chars());
    }
    if out.is_empty() {
        out.push('0');
    }
    if fraction > 0.0 {
        out.push('.');
        // Enough digits to tell the value from its neighbours.
        let mut precision = (0.5 * (magnitude.next_up() - magnitude)).max(f64::MIN_POSITIVE);
        let point = out.len();
        loop {
            fraction *= base;
            precision *= base;
            let d = fraction.trunc();
            fraction -= d;
            out.push(digit(d as u32));
            let rounds_up = fraction > 0.5 || (fraction == 0.5 && d as u32 % 2 == 1);
            if rounds_up && fraction + precision > 1.0 {
                // Round up, carrying into earlier digits.
                while let Some(last) = out.pop() {
                    if last == '.' {
                        break;
                    }
                    let next = last.to_digit(radix).unwrap_or(0) + 1;
                    if next < radix {
                        out.push(digit(next));
                        break;
                    }
                }
                if out.len() < point {
                    // Every fraction digit carried over.
                    return to_radix(value.signum() * (magnitude.trunc() + 1.0), radix);
                }
                break;
            }
            if fraction < precision {
                break;
            }
        }
    }
    let body: String = out.into_iter().collect();
    if value < 0.0 { format!("-{body}") } else { body }
}

/// `ToInt32`
#[inline]
pub fn to_int32(value: f64) -> i32 {
    let int = value as i32;
    if f64::from(int) == value { int } else { to_int32_slow(value) }
}

fn to_int32_slow(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let modulo = value.trunc().rem_euclid(4_294_967_296.0);
    modulo as u32 as i32
}

/// Converts to IEEE half precision, rounding to even.
pub fn f64_to_f16(value: f64) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    let magnitude = value.abs();
    if value.is_nan() {
        return 0x7E00;
    }
    if magnitude >= 65520.0 {
        return sign | 0x7C00;
    }
    if magnitude < 6.103_515_625e-5 {
        // Subnormal: units of 2^-24.
        return sign | (magnitude * 16_777_216.0).round_ties_even() as u16;
    }
    let exponent = ((bits >> 52) & 0x7FF) as i32 - 1023;
    let scaled = (magnitude / 2f64.powi(exponent - 10)).round_ties_even() as u32;
    // 1024..=2048; a carry moves into the exponent by itself.
    sign | (((exponent + 15) as u32) << 10).wrapping_add(scaled - 1024) as u16
}

pub fn f16_to_f64(bits: u16) -> f64 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((bits >> 10) & 0x1F);
    let fraction = f64::from(bits & 0x3FF);
    sign * match exponent {
        0 => fraction * 2f64.powi(-24),
        31 if fraction == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + fraction / 1024.0) * 2f64.powi(exponent - 15),
    }
}
