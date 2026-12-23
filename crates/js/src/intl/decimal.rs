//! Exact decimal numbers, and how `Intl` rounds them.

use std::cmp::Ordering;

use num_bigint::BigInt;
use num_traits::Zero;

use super::choices;
use crate::numeric;

/// An "Intl mathematical value".
#[derive(Clone, Debug, PartialEq)]
pub enum Number {
    NaN,
    Infinity { negative: bool },
    Finite(Decimal),
}

/// `0.DIGITS` times ten to the power of `point`. Zero has no digits, and
/// other numbers have no zeros at either end.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decimal {
    pub negative: bool,
    digits: Vec<u8>,
    point: i64,
}

choices! {
    RoundingMode {
        Ceil = "ceil", Floor = "floor", Expand = "expand", Trunc = "trunc", HalfCeil = "halfCeil",
        HalfFloor = "halfFloor", HalfExpand = "halfExpand", HalfTrunc = "halfTrunc", HalfEven = "halfEven",
    }
    RoundingPriority { Auto = "auto", MorePrecision = "morePrecision", LessPrecision = "lessPrecision" }
    TrailingZeros { Auto = "auto", StripIfInteger = "stripIfInteger" }
}

/// Which digits of a number to show.
#[derive(Clone, Debug)]
pub struct DigitOptions {
    pub min_integer: usize,
    /// The least and most digits after the point.
    pub fraction: Option<(usize, usize)>,
    /// The least and most digits from the first one that is not zero.
    pub significant: Option<(usize, usize)>,
    pub increment: u32,
    pub mode: RoundingMode,
    /// Decides if both of the limits above are present.
    pub priority: RoundingPriority,
    pub trailing_zeros: TrailingZeros,
}

impl Default for DigitOptions {
    /// What `NumberFormat` uses for plain numbers.
    fn default() -> Self {
        Self {
            min_integer: 1,
            fraction: Some((0, 3)),
            significant: None,
            increment: 1,
            mode: RoundingMode::HalfExpand,
            priority: RoundingPriority::Auto,
            trailing_zeros: TrailingZeros::Auto,
        }
    }
}

/// A rounded number and its digits as text, without a sign.
#[derive(Clone, Debug)]
pub struct Rounded {
    pub number: Decimal,
    pub integer: String,
    pub fraction: String,
}

impl Rounded {
    pub fn text(&self) -> String {
        if self.fraction.is_empty() {
            return self.integer.clone();
        }
        format!("{}.{}", self.integer, self.fraction)
    }
}

impl From<f64> for Number {
    fn from(value: f64) -> Self {
        if value.is_nan() {
            return Self::NaN;
        }
        if value.is_infinite() {
            return Self::Infinity { negative: value < 0.0 };
        }
        // The fewest digits that identify the number.
        let mut number = Decimal::parse(&format!("{:e}", value.abs())).unwrap_or_default();
        number.negative = value.is_sign_negative();
        Self::Finite(number)
    }
}

impl From<&BigInt> for Number {
    fn from(value: &BigInt) -> Self {
        let mut number = Decimal::parse(&value.magnitude().to_string()).unwrap_or_default();
        number.negative = value.sign() == num_bigint::Sign::Minus;
        Self::Finite(number)
    }
}

impl Number {
    /// `StringIntlMV`: like `Number(text)`, but exact.
    pub fn from_text(text: &str) -> Self {
        let nearest = numeric::string_to_number(text);
        if !nearest.is_finite() || nearest == 0.0 {
            return nearest.into();
        }
        let text = numeric::trim(text);
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        match Decimal::parse(digits) {
            Some(number) => Self::Finite(Decimal { negative, ..number }),
            // Another radix.
            None => numeric::string_to_bigint(text).map_or(Self::NaN, |value| (&value).into()),
        }
    }
}

impl Decimal {
    /// Reads digits with an optional point and exponent.
    fn parse(text: &str) -> Option<Self> {
        let (digits, exponent) = match text.split_once(['e', 'E']) {
            Some((digits, exponent)) => (digits, exponent.parse::<i64>().ok()?),
            None => (text, 0),
        };
        let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let all = || integer.bytes().chain(fraction.bytes());
        if !all().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = all().map(|b| b - b'0').collect();
        Some(Self { negative: false, digits, point: integer.len() as i64 + exponent }.normalized())
    }

    fn normalized(mut self) -> Self {
        let zeros = self.digits.iter().take_while(|d| **d == 0).count();
        self.digits.drain(..zeros);
        self.point -= zeros as i64;
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.point = 0;
        }
        self
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    /// The power of ten of the first digit.
    pub fn magnitude(&self) -> i64 {
        self.point - 1
    }

    /// Multiplies by a power of ten.
    pub fn shifted(mut self, power: i64) -> Self {
        if !self.is_zero() {
            self.point += power;
        }
        self
    }

    fn is_integer(&self) -> bool {
        self.point >= self.digits.len() as i64
    }

    /// The digit that counts a power of ten.
    fn digit(&self, power: i64) -> u8 {
        let index = self.point - 1 - power;
        usize::try_from(index).ok().and_then(|index| self.digits.get(index)).copied().unwrap_or(0)
    }

    /// The nearest multiple of `increment` times ten to the power of `power`.
    fn round(&self, power: i64, increment: u32, mode: RoundingMode) -> Self {
        // The digits that stay, as an integer, and the rest.
        let kept = usize::try_from(self.point - power).unwrap_or(0);
        let mut whole: Vec<u8> = self.digits.iter().copied().take(kept).collect();
        whole.resize(kept, 0);
        let rest = self.digits.get(kept..).unwrap_or_default();
        let rest_to_half = match rest {
            _ if self.point < power => Ordering::Less,
            [5] => Ordering::Equal,
            [first, ..] if *first >= 5 => Ordering::Greater,
            _ => Ordering::Less,
        };
        let is_exact = rest.is_empty();
        if increment == 1 {
            let is_odd = whole.last().is_some_and(|d| d % 2 == 1);
            if !is_exact && self.rounds_up(rest_to_half, is_odd, mode) {
                add_one(&mut whole);
            }
            let point = whole.len() as i64 + power;
            return Self { negative: self.negative, digits: whole, point }.normalized();
        }
        let increment = BigInt::from(increment);
        let value = BigInt::from_radix_be(num_bigint::Sign::Plus, &whole, 10).unwrap_or_default();
        let (mut quotient, remainder) = (&value / &increment, &value % &increment);
        if !(is_exact && remainder.is_zero()) {
            let missing: BigInt = &increment - &remainder * 2;
            let to_half = match missing.cmp(&BigInt::from(0)) {
                Ordering::Less => Ordering::Greater,
                Ordering::Equal if is_exact => Ordering::Equal,
                Ordering::Equal => Ordering::Greater,
                Ordering::Greater if missing == BigInt::from(1) => rest_to_half,
                Ordering::Greater => Ordering::Less,
            };
            if self.rounds_up(to_half, quotient.bit(0), mode) {
                quotient += 1;
            }
        }
        let digits = (quotient * increment).to_radix_be(10).1;
        let point = digits.len() as i64 + power;
        Self { negative: self.negative, digits, point }.normalized()
    }

    /// Whether an inexact number becomes the one further from zero.
    fn rounds_up(&self, to_half: Ordering, is_odd: bool, mode: RoundingMode) -> bool {
        let up_at_half = match mode {
            RoundingMode::Ceil => return !self.negative,
            RoundingMode::Floor => return self.negative,
            RoundingMode::Expand => return true,
            RoundingMode::Trunc => return false,
            RoundingMode::HalfCeil => !self.negative,
            RoundingMode::HalfFloor => self.negative,
            RoundingMode::HalfExpand => true,
            RoundingMode::HalfTrunc => false,
            RoundingMode::HalfEven => is_odd,
        };
        to_half == Ordering::Greater || (to_half == Ordering::Equal && up_at_half)
    }

    /// Writes the number with a fixed count of decimals, less some zeros.
    fn write(self, decimals: usize, mut removable: usize) -> Rounded {
        let text = |powers: std::ops::Range<i64>| -> String {
            powers.rev().map(|power| char::from(b'0' + self.digit(power))).collect()
        };
        let integer = text(0..self.point.max(1));
        let mut fraction = text(-(decimals as i64)..0);
        while removable > 0 && fraction.ends_with('0') {
            fraction.pop();
            removable -= 1;
        }
        Rounded { integer, fraction, number: self }
    }

    /// `FormatNumericToString`
    pub fn format(&self, options: &DigitOptions) -> Rounded {
        // Each with the power of ten of its last digit.
        let fixed = options.fraction.map(|(min, max)| {
            let rounded = self.round(-(max as i64), options.increment, options.mode);
            (-(max as i64), rounded.write(max, max - min))
        });
        let precise = options.significant.map(|(min, max)| {
            let power = if self.is_zero() { 0 } else { self.magnitude() } - max as i64 + 1;
            let rounded = self.round(power, 1, options.mode);
            // One digit more if all were nines.
            let power = if rounded.is_zero() { power } else { rounded.magnitude() - max as i64 + 1 };
            (power, rounded.write(usize::try_from(-power).unwrap_or(0), max - min))
        });
        let mut rounded = match (fixed, precise) {
            (Some((fixed_power, fixed)), Some((power, precise))) => {
                let wants_more = options.priority != RoundingPriority::LessPrecision;
                if (fixed_power < power) == wants_more { fixed } else { precise }
            }
            (Some((_, rounded)), None) | (None, Some((_, rounded))) => rounded,
            (None, None) => self.clone().write(0, 0),
        };
        if options.trailing_zeros == TrailingZeros::StripIfInteger && rounded.number.is_integer() {
            rounded.fraction.clear();
        }
        let missing = options.min_integer.saturating_sub(rounded.integer.len());
        rounded.integer.insert_str(0, &"0".repeat(missing));
        rounded
    }
}

fn add_one(digits: &mut Vec<u8>) {
    for digit in digits.iter_mut().rev() {
        if *digit < 9 {
            *digit += 1;
            return;
        }
        *digit = 0;
    }
    digits.insert(0, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(min: usize, max: usize) -> DigitOptions {
        DigitOptions {
            min_integer: 1,
            fraction: Some((min, max)),
            significant: None,
            increment: 1,
            mode: RoundingMode::HalfExpand,
            priority: RoundingPriority::Auto,
            trailing_zeros: TrailingZeros::Auto,
        }
    }

    fn format(value: f64, options: &DigitOptions) -> String {
        let Number::Finite(number) = value.into() else { return String::new() };
        number.format(options).text()
    }

    #[test]
    fn decimals_are_rounded() {
        assert_eq!(format(1.005, &fixed(0, 2)), "1.01");
        assert_eq!(format(999.9996, &fixed(0, 3)), "1000");
        assert_eq!(format(0.5, &fixed(0, 0)), "1");
        assert_eq!(format(0.0004, &fixed(0, 3)), "0");
        assert_eq!(format(0.05, &fixed(0, 0)), "0");
        assert_eq!(format(1e21, &fixed(2, 2)), "1000000000000000000000.00");
        let even = DigitOptions { mode: RoundingMode::HalfEven, ..fixed(0, 0) };
        assert_eq!(format(2.5, &even), "2");
        assert_eq!(format(3.5, &even), "4");
    }

    #[test]
    fn increments_are_kept() {
        let nickels = DigitOptions { increment: 5, ..fixed(2, 2) };
        assert_eq!(format(1.025, &nickels), "1.05");
        assert_eq!(format(1.0249, &nickels), "1.00");
        assert_eq!(format(0.0, &nickels), "0.00");
    }

    #[test]
    fn significant_digits() {
        let two = DigitOptions { fraction: None, significant: Some((2, 2)), ..fixed(0, 0) };
        assert_eq!(format(0.0159, &two), "0.016");
        assert_eq!(format(99.6, &two), "100");
        assert_eq!(format(0.0, &two), "0.0");
        assert_eq!(format(0.996, &two), "1.0");
        assert_eq!(format(98765.0, &two), "99000");
    }

    #[test]
    fn text_is_exact() {
        let number = |text: &str| match Number::from_text(text) {
            Number::Finite(number) => number.format(&fixed(0, 20)).text(),
            other => format!("{other:?}"),
        };
        assert_eq!(number(" 987654321987654321.5 "), "987654321987654321.5");
        assert_eq!(number("0x10"), "16");
        assert_eq!(number("1e400"), "Infinity { negative: false }");
        assert_eq!(number("x"), "NaN");
    }
}
