//! Rounding to multiples, and division that gives the nearest number.

use std::cmp::Ordering;

pub use crate::intl::decimal::RoundingMode;

/// The mode that gives the opposite result for the opposite number.
pub fn negate(mode: RoundingMode) -> RoundingMode {
    match mode {
        RoundingMode::Ceil => RoundingMode::Floor,
        RoundingMode::Floor => RoundingMode::Ceil,
        RoundingMode::HalfCeil => RoundingMode::HalfFloor,
        RoundingMode::HalfFloor => RoundingMode::HalfCeil,
        mode => mode,
    }
}

/// Whether to round away from zero what lies between two multiples.
/// `to_half` compares it with the middle, `is_odd` is about the multiple
/// closer to zero.
pub fn is_away_from_zero(mode: RoundingMode, is_negative: bool, to_half: Ordering, is_odd: bool) -> bool {
    let at_half = match mode {
        RoundingMode::Ceil => return !is_negative,
        RoundingMode::Floor => return is_negative,
        RoundingMode::Expand => return true,
        RoundingMode::Trunc => return false,
        RoundingMode::HalfCeil => !is_negative,
        RoundingMode::HalfFloor => is_negative,
        RoundingMode::HalfExpand => true,
        RoundingMode::HalfTrunc => false,
        RoundingMode::HalfEven => is_odd,
    };
    to_half == Ordering::Greater || (to_half == Ordering::Equal && at_half)
}

/// `RoundNumberToIncrement`
pub fn to_multiple(value: i128, increment: i128, mode: RoundingMode) -> i128 {
    let (size, rest) = (value.abs() / increment, value.abs() % increment);
    let is_negative = value < 0;
    let is_away =
        rest != 0 && is_away_from_zero(mode, is_negative, (rest * 2).cmp(&increment), size % 2 != 0);
    let rounded = (size + i128::from(is_away)) * increment;
    if is_negative { -rounded } else { rounded }
}

/// `RoundNumberToIncrementAsIfPositive`: moments before the epoch round in the
/// same direction as others.
pub fn moment_to_multiple(value: i128, increment: i128, mode: RoundingMode) -> i128 {
    let (size, rest) = (value.div_euclid(increment), value.rem_euclid(increment));
    let is_up = rest != 0 && is_away_from_zero(mode, false, (rest * 2).cmp(&increment), size % 2 != 0);
    (size + i128::from(is_up)) * increment
}

/// The number closest to a quotient.
pub fn divide(dividend: i128, divisor: i128) -> f64 {
    let is_negative = (dividend < 0) != (divisor < 0);
    let (dividend, divisor) = (dividend.unsigned_abs(), divisor.unsigned_abs());
    let (mut quotient, mut rest) = (dividend / divisor, dividend % divisor);
    // Enough binary digits to round correctly, the last of which says whether there are more.
    let mut shift = 0;
    while rest != 0 && quotient < 1 << 64 && shift < 200 {
        rest *= 2;
        quotient = quotient * 2 + u128::from(rest >= divisor);
        rest %= divisor;
        shift += 1;
    }
    quotient |= u128::from(rest != 0);
    let result = quotient as f64 * 0.5_f64.powi(shift);
    if is_negative { -result } else { result }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_differ_in_direction() {
        let round = |value| {
            [
                RoundingMode::Ceil,
                RoundingMode::Floor,
                RoundingMode::Expand,
                RoundingMode::Trunc,
                RoundingMode::HalfCeil,
                RoundingMode::HalfFloor,
                RoundingMode::HalfExpand,
                RoundingMode::HalfTrunc,
                RoundingMode::HalfEven,
            ]
            .map(|mode| to_multiple(value, 10, mode))
        };
        assert_eq!(round(25), [30, 20, 30, 20, 30, 20, 30, 20, 20]);
        assert_eq!(round(-25), [-20, -30, -30, -20, -20, -30, -30, -20, -20]);
        assert_eq!(round(-40), [-40; 9]);
        assert_eq!(moment_to_multiple(-25, 10, RoundingMode::Trunc), -30);
        assert_eq!(moment_to_multiple(-25, 10, RoundingMode::HalfExpand), -20);
    }

    #[test]
    fn division_gives_the_nearest_number() {
        assert_eq!(divide(1, 3), 1.0 / 3.0);
        assert_eq!(divide(-7, 2), -3.5);
        assert_eq!(divide(0, 5), 0.0);
        assert_eq!(divide(9_007_199_254_740_993, 1), 9_007_199_254_740_992.0);
        assert_eq!(divide(8_692_288_669_465_520, 1_000_000_000), 8_692_288.669_465_52);
    }
}
