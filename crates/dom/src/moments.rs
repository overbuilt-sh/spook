//! Dates and times in form controls:
//! <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#dates-and-times>

use crate::Element;
use std::ops::Range;

/// Days from the start of 1970 to a date in the Gregorian calendar.
pub fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so that a leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

pub fn date_of(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// The Monday that the first week of a year starts with.
pub fn first_monday(year: i64) -> i64 {
    let fourth = days(year, 1, 4);
    fourth - (fourth + 3).rem_euclid(7)
}

/// A date or time as a number: milliseconds, or months for `month`.
pub fn moment(kind: &str, text: &str) -> Option<f64> {
    let digits = |s: &str, least: usize| -> Option<i64> {
        (s.len() >= least && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let two = |s: &str, max: i64| digits(s, 2).filter(|n| s.len() == 2 && *n <= max);
    let month = |s: &str| {
        let (year, month) = s.split_once('-')?;
        Some((digits(year, 4).filter(|y| *y > 0)?, two(month, 12).filter(|m| *m > 0)?))
    };
    let date = |s: &str| {
        let (rest, day) = s.rsplit_once('-')?;
        let ((year, month), day) = (month(rest)?, two(day, 31).filter(|d| *d > 0)?);
        let number = days(year, month, day);
        (date_of(number) == (year, month, day)).then_some(number)
    };
    let time = |s: &str| {
        let mut parts = s.split(':');
        let (hours, minutes) = (two(parts.next()?, 23)?, two(parts.next()?, 59)?);
        let millis = match parts.next() {
            None => 0,
            Some(seconds) => {
                let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
                let places = fraction.len() as u32;
                let fraction = digits(fraction, 1).filter(|_| places <= 3)?;
                two(whole, 59)? * 1000 + fraction * 10_i64.pow(3 - places)
            }
        };
        parts.next().is_none().then_some((hours * 60 + minutes) * 60_000 + millis)
    };
    const DAY: f64 = 86_400_000.0;
    Some(match kind {
        "date" => date(text)? as f64 * DAY,
        "month" => {
            let (year, month) = month(text)?;
            ((year - 1970) * 12 + month - 1) as f64
        }
        "week" => {
            let (year, week) = text.split_once("-W")?;
            let (year, week) = (digits(year, 4).filter(|y| *y > 0)?, two(week, 53).filter(|w| *w > 0)?);
            let monday = first_monday(year) + (week - 1) * 7;
            (monday < first_monday(year + 1)).then_some(monday as f64 * DAY)?
        }
        "time" => time(text)? as f64,
        "datetime-local" => {
            let (day, clock) = text.split_once('T')?;
            date(day)? as f64 * DAY + time(clock)? as f64
        }
        _ => return None,
    })
}

pub fn moment_text(kind: &str, value: f64) -> String {
    let value = value.floor() as i64;
    let clock = |millis: i64| {
        let (seconds, rest) = (millis / 1000, millis % 1000);
        let mut text = format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
        if seconds % 60 != 0 || rest != 0 {
            text.push_str(&format!(":{:02}", seconds % 60));
        }
        if rest != 0 {
            text.push_str(format!(".{rest:03}").trim_end_matches('0'));
        }
        text
    };
    const DAY: i64 = 86_400_000;
    let (year, month, day) = date_of(value.div_euclid(DAY));
    let date = format!("{year:04}-{month:02}-{day:02}");
    match kind {
        "date" => date,
        "month" => format!("{:04}-{:02}", 1970 + value.div_euclid(12), value.rem_euclid(12) + 1),
        "week" => {
            let day = value.div_euclid(DAY);
            let year =
                [year + 1, year, year - 1].into_iter().find(|y| first_monday(*y) <= day).unwrap_or(year);
            format!("{year:04}-W{:02}", (day - first_monday(year)) / 7 + 1)
        }
        "time" => clock(value.rem_euclid(DAY)),
        _ => format!("{date}T{}", clock(value.rem_euclid(DAY))),
    }
}

/// How wide the sign is that opens a picker, in CSS pixels.
pub const ICON: f32 = 16.0;

/// What a control for a date or a time consists of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Year,
    Month,
    Day,
    Week,
    /// Before noon, or after it.
    HalfDay,
    Hour,
    Minute,
    Second,
}

const UNITS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Field(Unit),
    Between(String),
}

/// How the user's language writes dates and times in numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formats {
    pub date: Vec<Piece>,
    pub month: Vec<Piece>,
    pub week: Vec<Piece>,
    pub time: Vec<Piece>,
    pub time_with_seconds: Vec<Piece>,
    /// What stands for letters of a field that is empty: "y", "m", "d" and "w".
    /// Dashes suit every language.
    pub letters: [char; 4],
}

impl Default for Formats {
    /// As in ISO 8601.
    fn default() -> Self {
        let fields = |units: &[Unit], between: &str| {
            let mut pieces = Vec::new();
            for unit in units {
                if !pieces.is_empty() {
                    pieces.push(Piece::Between(between.to_owned()));
                }
                pieces.push(Piece::Field(*unit));
            }
            pieces
        };
        Self {
            date: fields(&[Unit::Year, Unit::Month, Unit::Day], "-"),
            month: fields(&[Unit::Year, Unit::Month], "-"),
            week: fields(&[Unit::Year, Unit::Week], "-W"),
            time: fields(&[Unit::Hour, Unit::Minute], ":"),
            time_with_seconds: fields(&[Unit::Hour, Unit::Minute, Unit::Second], ":"),
            letters: ['-'; 4],
        }
    }
}

impl Formats {
    /// Whether hours are counted from noon and midnight.
    pub fn has_half_days(&self) -> bool {
        self.time.contains(&Piece::Field(Unit::HalfDay))
    }
}

/// The parts of a date or time that are there so far. With [`Unit::HalfDay`], 1
/// is after noon, and hours go from 1 to 12.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Draft([Option<u32>; UNITS]);

impl Draft {
    /// The parts of a valid value.
    pub fn read(kind: &str, value: &str, has_half_days: bool) -> Option<Self> {
        moment(kind, value)?;
        let mut draft = Self::default();
        let (day, clock) = match kind {
            "time" => ("", value),
            _ => value.split_once('T').unwrap_or((value, "")),
        };
        let mut numbers = day.split('-');
        draft.set(Unit::Year, numbers.next().and_then(|year| year.parse().ok()));
        if let Some(second) = numbers.next() {
            match second.strip_prefix('W') {
                Some(week) => draft.set(Unit::Week, week.parse().ok()),
                None => draft.set(Unit::Month, second.parse().ok()),
            }
        }
        draft.set(Unit::Day, numbers.next().and_then(|day| day.parse().ok()));
        let mut numbers = clock.split([':', '.']).map(|number| number.parse::<u32>().ok());
        if let Some(Some(hour)) = numbers.next() {
            draft.set(Unit::Hour, Some(if has_half_days { (hour + 11) % 12 + 1 } else { hour }));
            draft.set(Unit::HalfDay, has_half_days.then_some(hour / 12));
            draft.set(Unit::Minute, numbers.next().flatten());
            draft.set(Unit::Second, Some(numbers.next().flatten().unwrap_or(0)));
        }
        Some(draft)
    }

    pub fn get(&self, unit: Unit) -> Option<u32> {
        self.0[unit as usize]
    }

    pub fn set(&mut self, unit: Unit, number: Option<u32>) {
        self.0[unit as usize] = number;
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// The value, once all parts are there and make a real date.
    pub fn value(&self, kind: &str, has_half_days: bool) -> Option<String> {
        let date = || {
            let (year, month, day) = (self.get(Unit::Year)?, self.get(Unit::Month)?, self.get(Unit::Day)?);
            Some(format!("{year:04}-{month:02}-{day:02}"))
        };
        let time = || {
            let (hour, minute) = (self.get(Unit::Hour)?, self.get(Unit::Minute)?);
            let hour = if has_half_days { hour % 12 + 12 * self.get(Unit::HalfDay)? } else { hour };
            let second = self.get(Unit::Second).filter(|second| *second > 0);
            let second = second.map(|second| format!(":{second:02}")).unwrap_or_default();
            Some(format!("{hour:02}:{minute:02}{second}"))
        };
        let value = match kind {
            "date" => date()?,
            "month" => format!("{:04}-{:02}", self.get(Unit::Year)?, self.get(Unit::Month)?),
            "week" => format!("{:04}-W{:02}", self.get(Unit::Year)?, self.get(Unit::Week)?),
            "time" => time()?,
            _ => format!("{}T{}", date()?, time()?),
        };
        moment(kind, &value).map(|_| value)
    }
}

impl Element {
    /// Whether this is a control for a date or a time.
    pub fn is_dated(&self) -> bool {
        self.is_html("input")
            && matches!(self.input_type(), "date" | "month" | "week" | "time" | "datetime-local")
    }
}

/// A part of a date or time, and where it is in the text of its control, in bytes.
pub type Field = (Unit, Range<usize>);

/// What a control for a date or time shows, and where the fields are in that.
pub fn shown(
    element: &Element,
    value: &str,
    draft: Option<&Draft>,
    formats: &Formats,
) -> (String, Vec<Field>) {
    let kind = element.input_type();
    let value = value.replacen(' ', "T", 1);
    let draft =
        draft.copied().or_else(|| Draft::read(kind, &value, formats.has_half_days())).unwrap_or_default();
    let step = element.attr("step").and_then(|step| step.trim().parse::<f64>().ok());
    let has_seconds =
        step.is_some_and(|step| step > 0.0 && step % 60.0 != 0.0) || draft.get(Unit::Second) > Some(0);
    let time = if has_seconds { &formats.time_with_seconds } else { &formats.time };
    let between = [Piece::Between(" ".to_owned())];
    let pieces: Vec<&Piece> = match kind {
        "date" => formats.date.iter().collect(),
        "month" => formats.month.iter().collect(),
        "week" => formats.week.iter().collect(),
        "time" => time.iter().collect(),
        _ => formats.date.iter().chain(&between).chain(time).collect(),
    };
    let (mut text, mut fields) = (String::new(), Vec::new());
    for piece in pieces {
        let unit = match piece {
            Piece::Between(between) => {
                text.push_str(between);
                continue;
            }
            Piece::Field(unit) => *unit,
        };
        let start = text.len();
        let digits = if unit == Unit::Year { 4 } else { 2 };
        let [year, month, day, week] = formats.letters;
        let letter = match unit {
            Unit::Year => year,
            Unit::Month => month,
            Unit::Day => day,
            Unit::Week => week,
            _ => '-',
        };
        match (unit, draft.get(unit)) {
            (_, None) => text.extend(std::iter::repeat_n(letter, digits)),
            (Unit::HalfDay, Some(half)) => text.push_str(if half == 0 { "AM" } else { "PM" }),
            (_, Some(number)) => text.push_str(&format!("{number:0digits$}")),
        }
        fields.push((unit, start..text.len()));
    }
    (text, fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_go_both_ways() {
        for (kind, text) in [
            ("date", "2024-02-29"),
            ("date", "1969-12-31"),
            ("month", "1968-03"),
            ("week", "2020-W53"),
            ("week", "2019-W01"),
            ("time", "13:05"),
            ("time", "13:05:07.25"),
            ("datetime-local", "2001-01-01T00:00:01"),
        ] {
            let value = moment(kind, text).unwrap_or_else(|| panic!("{text} is valid"));
            assert_eq!(moment_text(kind, value), text);
        }
        assert_eq!(moment("date", "2023-02-29"), None);
        assert_eq!(moment("week", "2019-W53"), None);
        assert_eq!(moment("date", "2023-2-9"), None);
    }

    #[test]
    fn parts_make_values() {
        for (kind, value) in [
            ("date", "2026-12-24"),
            ("month", "2026-01"),
            ("week", "2026-W53"),
            ("time", "00:30"),
            ("time", "12:00:05"),
            ("datetime-local", "2026-12-24T23:59"),
        ] {
            for has_half_days in [false, true] {
                let draft = Draft::read(kind, value, has_half_days).unwrap();
                assert_eq!(draft.value(kind, has_half_days).as_deref(), Some(value));
            }
        }
        let mut draft = Draft::read("date", "2026-12-31", false).unwrap();
        draft.set(Unit::Month, Some(2));
        assert_eq!(draft.value("date", false), None);
        draft.set(Unit::Day, None);
        assert!(!draft.is_empty() && draft.value("date", false).is_none());
    }
}
