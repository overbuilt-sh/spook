//! `DurationFormat`: "1 hr, 40 min" and "1:40:00".

use super::data::Section;
use super::decimal::{DigitOptions, Number, RoundingMode};
use super::list::{ListFormat, ListStyle, ListType, Piece};
use super::number::{Grouping, NumberFormat, Part, SignDisplay, Style, Width};
use super::{Choice, choices};

choices! {
    DurationStyle { Long = "long", Short = "short", Narrow = "narrow", Digital = "digital" }
    Display { Auto = "auto", Always = "always" }
    /// Milliseconds and smaller units are "fractional" if they are digits of the unit before.
    UnitStyle {
        Long = "long", Short = "short", Narrow = "narrow", Numeric = "numeric", TwoDigit = "2-digit",
        Fractional = "fractional",
    }
}

impl UnitStyle {
    fn is_digits(self) -> bool {
        matches!(self, Self::Numeric | Self::TwoDigit)
    }
}

/// The units of a duration, the largest first.
pub const UNITS: [&str; 10] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
];
const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;

/// An amount for each unit.
pub type Duration = [f64; UNITS.len()];

/// `IsValidDuration`
pub fn is_valid(duration: &Duration) -> bool {
    const NANOSECONDS: [i128; 7] =
        [86_400_000_000_000, 3_600_000_000_000, 60_000_000_000, 1_000_000_000, 1_000_000, 1000, 1];
    let has_one_sign = !(duration.iter().any(|v| *v < 0.0) && duration.iter().any(|v| *v > 0.0));
    let (dates, times) = duration.split_at(3);
    let amounts = times.iter().zip(NANOSECONDS);
    let total = amounts.fold(0_i128, |sum, (v, n)| sum.saturating_add((*v as i128).saturating_mul(n)));
    has_one_sign
        && duration.iter().all(|v| v.is_finite())
        && dates.iter().all(|v| v.abs() < 4_294_967_296.0)
        && total.saturating_abs() < (1 << 53) * 1_000_000_000
}

#[derive(Clone, Copy, Debug)]
pub struct UnitOptions {
    pub style: UnitStyle,
    pub display: Display,
}

#[derive(Debug)]
pub struct DurationFormat {
    pub locale: String,
    pub data: String,
    pub numbering_system: String,
    pub style: DurationStyle,
    pub units: [UnitOptions; UNITS.len()],
    pub fractional_digits: Option<usize>,
}

/// A part, and the unit that it belongs to.
pub type UnitPart = (Part, Option<&'static str>);

/// How a locale writes clocks: "h:mm:ss" or in similar ways.
pub fn has_two_digit_hours(data: &str) -> bool {
    Section::open("units", data).text("digital/hm").starts_with("hh")
}

impl DurationFormat {
    /// `PartitionDurationFormatPattern`
    pub fn format(&self, duration: &Duration) -> Vec<UnitPart> {
        let is_negative = duration.iter().any(|value| *value < 0.0);
        let mut groups: Vec<Vec<UnitPart>> = Vec::new();
        // The sign goes to the first number.
        let mut shows_sign = true;
        for (index, options) in self.units.iter().enumerate() {
            if options.style.is_digits() {
                let group = self.clock(duration, index, shows_sign, is_negative);
                groups.extend(Some(group).filter(|group| !group.is_empty()));
                break;
            }
            let has_fraction =
                self.units.get(index + 1).is_some_and(|next| next.style == UnitStyle::Fractional);
            let value =
                if has_fraction { self.with_fraction(duration, index) } else { amount(duration[index]) };
            if options.display == Display::Always || !is_zero(&value) {
                let mut format = self.numbers(shows_sign);
                format.style = Style::Unit;
                format.unit = Some(singular(index).to_owned());
                format.unit_display = match options.style {
                    UnitStyle::Long => Width::Long,
                    UnitStyle::Narrow => Width::Narrow,
                    _ => Width::Short,
                };
                if has_fraction {
                    self.limit_fraction(&mut format.digits);
                }
                let value = if shows_sign { signed(value, is_negative) } else { value };
                shows_sign = false;
                groups.push(parts(&format, &value, index));
            }
            if has_fraction {
                break;
            }
        }
        self.join(groups)
    }

    /// Hours, minutes and seconds from the given unit on. `FormatNumericUnits`
    fn clock(
        &self,
        duration: &Duration,
        first: usize,
        mut shows_sign: bool,
        is_negative: bool,
    ) -> Vec<UnitPart> {
        let values: [Number; 3] =
            [amount(duration[HOURS]), amount(duration[MINUTES]), self.with_fraction(duration, SECONDS)];
        let is_shown = |unit: usize| {
            unit >= first && (!is_zero(&values[unit - HOURS]) || self.units[unit].display == Display::Always)
        };
        let (hours, seconds) = (is_shown(HOURS), is_shown(SECONDS));
        let minutes = is_shown(MINUTES) || (hours && seconds);
        let separators = self.separators();
        let mut out: Vec<UnitPart> = Vec::new();
        for (index, is_shown) in [hours, minutes, seconds].into_iter().enumerate() {
            if !is_shown {
                continue;
            }
            let unit = HOURS + index;
            if index > 0 && [hours, minutes][index - 1] {
                out.push((Part::new("literal", separators[index - 1].as_str()), None));
            }
            let mut format = self.numbers(shows_sign);
            format.grouping = Grouping::Never;
            if self.units[unit].style == UnitStyle::TwoDigit {
                format.digits.min_integer = 2;
            }
            if unit == SECONDS {
                self.limit_fraction(&mut format.digits);
            }
            let value = values[index].clone();
            let value = if shows_sign { signed(value, is_negative) } else { value };
            shows_sign = false;
            out.extend(parts(&format, &value, unit));
        }
        out
    }

    fn numbers(&self, shows_sign: bool) -> NumberFormat {
        let digits = DigitOptions::default();
        let mut format =
            NumberFormat::new(self.locale.clone(), self.data.clone(), &self.numbering_system, digits);
        if !shows_sign {
            format.sign_display = SignDisplay::Never;
        }
        format
    }

    fn limit_fraction(&self, digits: &mut DigitOptions) {
        digits.fraction = Some(self.fractional_digits.map_or((0, 9), |digits| (digits, digits)));
        digits.mode = RoundingMode::Trunc;
    }

    /// The amount of a unit with that of the smaller ones that are its digits.
    fn with_fraction(&self, duration: &Duration, unit: usize) -> Number {
        let mut total = duration[unit] as i128;
        let mut digits = 0;
        for (value, options) in duration.iter().zip(&self.units).skip(unit + 1) {
            if options.style == UnitStyle::Fractional {
                total = total * 1000 + *value as i128;
                digits += 3;
            }
        }
        match Number::from_text(&total.to_string()) {
            Number::Finite(number) => Number::Finite(number.shifted(-digits)),
            number => number,
        }
    }

    /// What goes between hours and minutes, and between minutes and seconds.
    fn separators(&self) -> [String; 2] {
        let section = Section::open("units", &self.data);
        let pattern = section.text("digital/hms").trim_matches(|c: char| c.is_ascii_alphabetic());
        let mut separators = pattern.split('m').filter(|text| !text.is_empty()).map(str::to_owned);
        let mut next = || separators.next().unwrap_or_else(|| ":".to_owned());
        [next(), next()]
    }

    /// `ListFormatParts`
    fn join(&self, groups: Vec<Vec<UnitPart>>) -> Vec<UnitPart> {
        let style = match self.style {
            DurationStyle::Long => ListStyle::Long,
            DurationStyle::Narrow => ListStyle::Narrow,
            _ => ListStyle::Short,
        };
        let list = ListFormat::new(self.locale.clone(), &self.data, ListType::Unit, style);
        let texts: Vec<String> =
            groups.iter().map(|group| group.iter().map(|(part, _)| part.text.as_str()).collect()).collect();
        let pieces = list.pieces(&texts).into_iter().flat_map(|piece| match piece {
            Piece::Literal(text) => vec![(Part::new("literal", text), None)],
            Piece::Item(index) => groups[index].clone(),
        });
        pieces.collect()
    }
}

fn singular(unit: usize) -> &'static str {
    UNITS[unit].trim_end_matches('s')
}

fn parts(format: &NumberFormat, value: &Number, unit: usize) -> Vec<UnitPart> {
    format.format(value).into_iter().map(|part| (part, Some(singular(unit)))).collect()
}

/// There is no minus zero in a duration.
fn amount(value: f64) -> Number {
    Number::from(value + 0.0)
}

fn is_zero(value: &Number) -> bool {
    matches!(value, Number::Finite(number) if number.is_zero())
}

/// Makes zero negative if the rest of the duration is.
fn signed(value: Number, is_negative: bool) -> Number {
    if is_zero(&value) && is_negative { Number::from(-0.0) } else { value }
}

/// The styles that a script can choose for a unit.
pub fn styles_of(unit: usize) -> impl Iterator<Item = &'static UnitStyle> {
    UnitStyle::ALL.iter().filter(move |style| match style {
        UnitStyle::Numeric => unit >= HOURS,
        UnitStyle::TwoDigit => (HOURS..=SECONDS).contains(&unit),
        UnitStyle::Fractional => false,
        _ => true,
    })
}

/// The style and display of a unit that was asked for in a way, if they fit
/// the unit before it. `GetDurationUnitOptions`
#[derive(Debug)]
pub struct UnitDefaults {
    pub style: UnitStyle,
    pub display: Display,
}

impl UnitDefaults {
    pub fn new(
        unit: usize,
        asked: Option<UnitStyle>,
        base: DurationStyle,
        previous: Option<UnitStyle>,
    ) -> Self {
        let is_clock = (HOURS..=SECONDS).contains(&unit);
        let follows_digits = previous.is_some_and(|p| p.is_digits() || p == UnitStyle::Fractional);
        let (mut style, mut display) = match asked {
            Some(style) => (style, Display::Always),
            None if base == DurationStyle::Digital => {
                let style = if unit < HOURS { UnitStyle::Short } else { UnitStyle::Numeric };
                (style, if is_clock { Display::Always } else { Display::Auto })
            }
            None if follows_digits => {
                let is_needed = is_clock && unit != HOURS;
                (UnitStyle::Numeric, if is_needed { Display::Always } else { Display::Auto })
            }
            None => {
                let style = match base {
                    DurationStyle::Long => UnitStyle::Long,
                    DurationStyle::Narrow => UnitStyle::Narrow,
                    _ => UnitStyle::Short,
                };
                (style, Display::Auto)
            }
        };
        if style == UnitStyle::Numeric && unit > SECONDS {
            (style, display) = (UnitStyle::Fractional, Display::Auto);
        }
        Self { style, display }
    }

    /// Checks the options and fits the style to the unit before.
    pub fn finish(
        self,
        unit: usize,
        display: Option<Display>,
        previous: Option<UnitStyle>,
        has_two_digit_hours: bool,
    ) -> Option<UnitOptions> {
        let display = display.unwrap_or(self.display);
        let mut style = self.style;
        let is_fractional = style == UnitStyle::Fractional;
        let follows_digits = previous.is_some_and(UnitStyle::is_digits);
        if (is_fractional && display == Display::Always)
            || (previous == Some(UnitStyle::Fractional) && !is_fractional)
            || (follows_digits && !is_fractional && !style.is_digits())
        {
            return None;
        }
        let is_after_digits = matches!(unit, MINUTES | SECONDS) && follows_digits;
        if is_after_digits || (unit == HOURS && has_two_digit_hours && style == UnitStyle::Numeric) {
            style = UnitStyle::TwoDigit;
        }
        Some(UnitOptions { style, display })
    }
}
