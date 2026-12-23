//! How dates, times and durations are written, as in RFC 9557.

use super::calendar::Calendar;
use super::duration::Duration;
use super::iso::{IsoDate, IsoDateTime, Time};
use super::round::{self, RoundingMode};
use super::{ShowCalendar, Unit};
use crate::intl::Choice;

/// How much of a time of day to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Precision {
    Minute,
    /// As many digits of the seconds as there are.
    Auto,
    Digits(usize),
}

pub fn date(date: IsoDate) -> String {
    let IsoDate { year, month, day } = date;
    format!("{}-{month:02}-{day:02}", self::year(year))
}

pub fn year(year: i32) -> String {
    match year {
        0..=9999 => format!("{year:04}"),
        _ => format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.unsigned_abs()),
    }
}

/// `FormatFractionalSeconds`
fn fraction(nanoseconds: i128, precision: Precision) -> String {
    let digits = format!("{nanoseconds:09}");
    let digits = match precision {
        Precision::Digits(count) => &digits[..count],
        _ => digits.trim_end_matches('0'),
    };
    if digits.is_empty() { String::new() } else { format!(".{digits}") }
}

/// `FormatTimeString`
pub fn time(time: Time, precision: Precision) -> String {
    let [hour, minute, second, ..] = time.parts();
    if precision == Precision::Minute {
        return format!("{hour:02}:{minute:02}");
    }
    let fraction = fraction(i128::from(time.0 % 1_000_000_000), precision);
    format!("{hour:02}:{minute:02}:{second:02}{fraction}")
}

pub fn date_time(shown: IsoDateTime, precision: Precision) -> String {
    format!("{}T{}", date(shown.date), time(shown.time, precision))
}

/// `FormatUTCOffsetNanoseconds`
pub fn offset(nanoseconds: i128) -> String {
    let sign = if nanoseconds < 0 { '-' } else { '+' };
    let size = Time(nanoseconds.abs() as i64);
    let is_whole = nanoseconds % Unit::Minute.nanoseconds() == 0;
    format!("{sign}{}", time(size, if is_whole { Precision::Minute } else { Precision::Auto }))
}

/// `FormatDateTimeUTCOffsetRounded`
pub fn rounded_offset(nanoseconds: i128) -> String {
    offset(round::to_multiple(nanoseconds, Unit::Minute.nanoseconds(), RoundingMode::HalfExpand))
}

/// `FormatCalendarAnnotation`
pub fn calendar(calendar: Calendar, show: ShowCalendar) -> String {
    match show {
        ShowCalendar::Never => String::new(),
        ShowCalendar::Auto if calendar.is_iso() => String::new(),
        ShowCalendar::Critical => format!("[!u-ca={}]", calendar.name()),
        ShowCalendar::Auto | ShowCalendar::Always => format!("[u-ca={}]", calendar.name()),
    }
}

/// `TemporalYearMonthToString`
pub fn year_month(date: IsoDate, calendar: Calendar, show: ShowCalendar) -> String {
    let annotation = self::calendar(calendar, show);
    if calendar.is_iso() && !matches!(show, ShowCalendar::Always | ShowCalendar::Critical) {
        return format!("{}-{:02}{annotation}", year(date.year), date.month);
    }
    format!("{}{annotation}", self::date(date))
}

/// `TemporalMonthDayToString`
pub fn month_day(date: IsoDate, calendar: Calendar, show: ShowCalendar) -> String {
    let annotation = self::calendar(calendar, show);
    if calendar.is_iso() && !matches!(show, ShowCalendar::Always | ShowCalendar::Critical) {
        return format!("{:02}-{:02}{annotation}", date.month, date.day);
    }
    format!("{}{annotation}", self::date(date))
}

/// `TemporalDurationToString`
pub fn duration(duration: &Duration, precision: Precision) -> String {
    let mut out = String::new();
    if duration.sign() < 0 {
        out.push('-');
    }
    out.push('P');
    let mut add = |index: usize, letter: char| {
        let number = duration.0[index].abs();
        if number != 0.0 {
            // Whole numbers never get an exponent here.
            out += &format!("{number}{letter}");
        }
    };
    for (index, letter) in ['Y', 'M', 'W', 'D'].into_iter().enumerate() {
        add(index, letter);
    }
    let seconds = duration.seconds().abs();
    let has_seconds = seconds != 0 || duration.largest_unit() >= Unit::Second || precision != Precision::Auto;
    if !has_seconds && duration.0[4] == 0.0 && duration.0[5] == 0.0 {
        return out;
    }
    out.push('T');
    let mut add = |index: usize, letter: char| {
        let number = duration.0[index].abs();
        if number != 0.0 {
            out += &format!("{number}{letter}");
        }
    };
    add(4, 'H');
    add(5, 'M');
    if has_seconds {
        out += &format!("{}{}S", seconds / 1_000_000_000, fraction(seconds % 1_000_000_000, precision));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_written_with_their_units() {
        let text = |numbers| duration(&Duration::new(numbers).unwrap(), Precision::Auto);
        assert_eq!(text([0.0; 10]), "PT0S");
        assert_eq!(
            text([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 987.0, 654.0, 321.0]),
            "P1Y2M3W4DT5H6M7.987654321S"
        );
        assert_eq!(text([0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]), "-P1D");
        assert_eq!(text([0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1500.0, 0.0, 0.0]), "PT1M1.5S");
        let day = Duration::new([0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]).unwrap();
        assert_eq!(duration(&day, Precision::Digits(2)), "P1DT0.00S");
    }

    #[test]
    fn years_and_offsets_have_signs() {
        assert_eq!(date(IsoDate::new(-1, 2, 3)), "-000001-02-03");
        assert_eq!(date(IsoDate::new(12_345, 2, 3)), "+012345-02-03");
        assert_eq!(offset(-3_600_000_000_001), "-01:00:00.000000001");
        assert_eq!(rounded_offset(-2_670_000_000_000), "-00:45");
    }
}
