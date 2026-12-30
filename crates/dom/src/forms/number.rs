//! Number controls can display an unfinished value while the page sees an
//! empty string. Script assignments and HTML attributes use the strict syntax.

use crate::{Element, Extra};

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number>
pub fn parse(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match digits.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (digits, None),
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let is_valid = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.is_empty() || all_digits(whole)) && all_digits(fraction),
        None => all_digits(mantissa),
    } && exponent.is_none_or(|e| all_digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if is_valid { text.parse().ok().filter(|n: &f64| n.is_finite()) } else { None }
}

/// The step in the units of the attribute, or no grid for `step=any`.
pub fn step(element: &Element, default: f64) -> Option<f64> {
    let given = element.attr("step");
    if given.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    Some(given.and_then(parse).filter(|n| *n > 0.0).unwrap_or(default))
}

/// Return the point on the decimal step grid, without accumulating binary
/// rounding error on repeated key presses. Precision comes from the shortest
/// representations of finite numbers, so page text cannot set a huge width.
pub fn step_point(base: f64, step: f64, index: f64) -> f64 {
    let result = step.mul_add(index, base);
    if !result.is_finite() || (base.fract() == 0.0 && step.fract() == 0.0) {
        return result;
    }
    let places = |n: f64| n.to_string().split_once('.').map_or(0, |(_, fraction)| fraction.len());
    let precision = places(base).max(places(step));
    format!("{result:.precision$}").parse().unwrap_or(result)
}

/// Check the whole proposed edit, including any digits after the caret.
/// A leading sign, decimal point or exponent may still need more digits.
pub fn accepts(text: &str) -> bool {
    let mut dot = false;
    let mut exponent = false;
    let mut digit = false;
    let mut sign_allowed = true;
    for b in text.bytes() {
        match b {
            b'0'..=b'9' => digit = true,
            b'+' | b'-' if sign_allowed => {}
            b'.' if !dot && !exponent => dot = true,
            b'e' | b'E' if digit && !exponent => exponent = true,
            _ => return false,
        }
        sign_allowed = matches!(b, b'e' | b'E');
    }
    true
}

/// Preserve the written precision, including trailing zeroes in amounts.
/// A final decimal point can be omitted until the user enters a fraction.
pub fn submitted(text: &str) -> String {
    // A deletion across the mantissa can bring the two signs together.
    if text.starts_with("+-") {
        return String::new();
    }
    let text = text.strip_prefix('+').unwrap_or(text);
    let text = text.strip_suffix('.').filter(|rest| !rest.contains(['e', 'E'])).unwrap_or(text);
    if parse(text).is_some() {
        return text.to_owned();
    }
    if let Some((whole, exponent)) = text.split_once(['e', 'E'])
        && let Some(integer) = whole.strip_suffix('.')
    {
        let normalized = format!("{integer}e{exponent}");
        if parse(&normalized).is_some() {
            return normalized;
        }
    }
    String::new()
}

/// Cloning or leaving the number state carries over only the form value.
pub fn finish(extra: &mut Extra) {
    if extra.user_edited
        && let Some(text) = &mut extra.value
    {
        *text = submitted(text);
        extra.selection = (text.len() as u32, text.len() as u32);
        extra.composing = None;
        extra.user_edited = false;
    }
}
