//! Reads dates, times and durations in the format of RFC 9557.

use super::calendar::Calendar;
use super::duration::Duration;
use super::iso::{IsoDate, Time, days_in_month};
use super::zone::GivenOffset;
use super::{Fault, Out};
use crate::intl::zone::Zone;

/// What a text says, as far as it says it.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub year: Option<i32>,
    pub month: u8,
    pub day: u8,
    pub time: Option<Time>,
    /// Whether the time is in UTC.
    pub is_utc: bool,
    pub offset: Option<ParsedOffset>,
    /// The name or offset in brackets.
    pub zone: Option<String>,
    pub calendar: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedOffset {
    pub nanoseconds: i64,
    pub has_seconds: bool,
}

/// What a text can stand for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// A date, with a time or without.
    DateTime,
    /// The same with a time zone in brackets.
    Zoned,
    /// A date and a time with an offset.
    Instant,
    Time,
    YearMonth,
    MonthDay,
}

const INVALID: Fault = Fault::Range("The text is not a date, time or time zone that can be read");
const INVALID_DURATION: Fault = Fault::Range("The text is not a duration that can be read");

/// All goals, in the order in which calendars and time zones look for them.
const ANY: [Goal; 6] =
    [Goal::Zoned, Goal::DateTime, Goal::Instant, Goal::Time, Goal::MonthDay, Goal::YearMonth];

impl Parsed {
    /// `ParseISODateTime`
    pub fn new(text: &str, goals: &[Goal]) -> Out<Self> {
        for goal in goals {
            let mut input = Reader(text);
            let mut parsed = Self { month: 1, day: 1, ..Self::default() };
            if let Some(annotations) = input.goal(*goal, &mut parsed).filter(|_| input.0.is_empty()) {
                parsed.calendar = calendar_in(&annotations)?;
                // Without a day or year, only the calendar that has these numbers makes sense.
                let has_no_year = *goal == Goal::MonthDay && parsed.year.is_none();
                if has_no_year || parsed.day == 0 {
                    parsed.day = parsed.day.max(1);
                    if parsed.calendar.as_ref().is_some_and(|name| !name.eq_ignore_ascii_case("iso8601")) {
                        return Err(Fault::Range("Only a full date can have a calendar"));
                    }
                }
                return Ok(parsed);
            }
        }
        Err(INVALID)
    }

    pub fn date(&self) -> IsoDate {
        IsoDate::new(self.year.unwrap_or(1972), self.month, self.day)
    }

    /// The calendar, which is ISO 8601 unless the text says otherwise.
    pub fn calendar(&self) -> Out<Calendar> {
        self.calendar.as_ref().map_or(Ok(Calendar::Iso), |name| Calendar::parse(name))
    }

    pub fn given_offset(&self) -> GivenOffset {
        match self.offset {
            _ if self.is_utc => GivenOffset::Exact,
            None => GivenOffset::None,
            Some(offset) => {
                GivenOffset::Nanoseconds { offset: offset.nanoseconds, is_rounded: !offset.has_seconds }
            }
        }
    }
}

/// `ParseTemporalCalendarString`, and then finds the calendar.
pub fn calendar(text: &str) -> Out<Calendar> {
    match Parsed::new(text, &ANY) {
        Ok(parsed) => parsed.calendar(),
        Err(_) => Calendar::parse(text),
    }
}

/// `ToTemporalTimeZoneIdentifier` for text.
pub fn time_zone(text: &str) -> Out<Zone> {
    const UNKNOWN: Fault = Fault::Range("Unknown time zone");
    if let Some(zone) = Zone::parse(text) {
        return Ok(zone);
    }
    let parsed = Parsed::new(text, &ANY)?;
    if let Some(name) = parsed.zone {
        return Zone::parse(&name).ok_or(UNKNOWN);
    }
    match parsed.offset {
        _ if parsed.is_utc => Zone::parse("UTC").ok_or(UNKNOWN),
        Some(offset) if !offset.has_seconds => Ok(Zone::Fixed((offset.nanoseconds / 60_000_000_000) as i32)),
        _ => Err(UNKNOWN),
    }
}

/// `ParseDateTimeUTCOffset`
pub fn offset(text: &str) -> Out<ParsedOffset> {
    let mut input = Reader(text);
    input.offset().filter(|_| input.0.is_empty()).ok_or(Fault::Range("The text is not an offset from UTC"))
}

struct Annotation<'a> {
    key: &'a str,
    value: &'a str,
    is_critical: bool,
}

/// The calendar in annotations. All others are ignored if they allow it.
fn calendar_in(annotations: &[Annotation]) -> Out<Option<String>> {
    if annotations.iter().any(|a| a.key != "u-ca" && a.is_critical) {
        return Err(Fault::Range("The text has a critical annotation that is not known"));
    }
    let calendars: Vec<_> = annotations.iter().filter(|a| a.key == "u-ca").collect();
    if calendars.len() > 1 && calendars.iter().any(|a| a.is_critical) {
        return Err(Fault::Range("The text has more than one calendar"));
    }
    Ok(calendars.first().map(|a| a.value.to_owned()))
}

/// What is left of a text.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a str);

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<char> {
        self.0.chars().next()
    }

    /// Takes the next character if it is one of some, in any case.
    fn take(&mut self, chars: &str) -> Option<char> {
        let c = self.peek().filter(|c| chars.contains(c.to_ascii_lowercase()))?;
        self.0 = &self.0[c.len_utf8()..];
        Some(c)
    }

    fn has(&mut self, chars: &str) -> bool {
        self.take(chars).is_some()
    }

    /// Exactly `count` digits.
    fn number(&mut self, count: usize) -> Option<u32> {
        let digits = self.0.get(..count).filter(|text| text.bytes().all(|b| b.is_ascii_digit()))?;
        self.0 = &self.0[count..];
        digits.parse().ok()
    }

    fn number_in(&mut self, range: std::ops::RangeInclusive<u32>) -> Option<u8> {
        self.number(2).filter(|number| range.contains(number)).map(|number| number as u8)
    }

    /// Takes all that `rest` does, or nothing.
    fn optional<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let mut rest = *self;
        let found = read(&mut rest)?;
        *self = rest;
        Some(found)
    }

    fn goal(&mut self, goal: Goal, out: &mut Parsed) -> Option<Vec<Annotation<'a>>> {
        match goal {
            Goal::DateTime | Goal::Zoned => self.date_time(goal, out)?,
            Goal::Instant => {
                self.date(out)?;
                self.has(" t").then_some(())?;
                out.time = Some(self.time()?);
                self.offset_or_utc(true, out)?;
            }
            Goal::Time => {
                let mut start = *self;
                if self.optional(|input| input.time_only(out)).is_none() {
                    *out = Parsed { month: 1, day: 1, ..Parsed::default() };
                    start.date_time(Goal::Time, out)?;
                    *self = start;
                }
            }
            Goal::YearMonth => {
                let year_month = self.optional(|input| {
                    let found = input.year_month()?;
                    input.at_end_or_bracket().then_some(found)
                });
                match year_month {
                    Some((year, month)) => {
                        (out.year, out.month, out.day) = (Some(year), month, 0);
                    }
                    None => self.date_time(goal, out)?,
                }
            }
            Goal::MonthDay => {
                let month_day = self.optional(|input| {
                    let found = input.month_day()?;
                    input.at_end_or_bracket().then_some(found)
                });
                match month_day {
                    Some((month, day)) => (out.month, out.day) = (month, day),
                    None => self.date_time(goal, out)?,
                }
            }
        }
        out.zone = self.optional(Self::zone_annotation).map(str::to_owned);
        if goal == Goal::Zoned && out.zone.is_none() {
            return None;
        }
        let mut annotations = Vec::new();
        while !self.0.is_empty() {
            annotations.push(self.annotation()?);
        }
        Some(annotations)
    }

    fn at_end_or_bracket(&self) -> bool {
        self.0.is_empty() || self.0.starts_with('[')
    }

    /// A date and maybe a time. Only a `Zoned` one can say that it is in UTC,
    /// and only a `Time` needs to have one.
    fn date_time(&mut self, goal: Goal, out: &mut Parsed) -> Option<()> {
        self.date(out)?;
        if self.has(" t") {
            out.time = Some(self.time()?);
            if !self.at_end_or_bracket() {
                self.offset_or_utc(goal == Goal::Zoned, out)?;
            }
        }
        (goal != Goal::Time || out.time.is_some()).then_some(())
    }

    /// A time without a date. It needs a "T" if it could also be a part of a date.
    fn time_only(&mut self, out: &mut Parsed) -> Option<()> {
        let is_marked = self.has("t");
        let start = *self;
        out.time = Some(self.time()?);
        if !self.at_end_or_bracket() {
            self.offset_or_utc(false, out)?;
        }
        let text = &start.0[..start.0.len() - self.0.len()];
        let is_all = |read: fn(&mut Reader<'a>) -> bool| {
            let mut input = Reader(text);
            read(&mut input) && input.0.is_empty()
        };
        let is_ambiguous =
            is_all(|input| input.month_day().is_some()) || is_all(|input| input.year_month().is_some());
        (is_marked || !is_ambiguous).then_some(())
    }

    fn year(&mut self) -> Option<i32> {
        match self.take("+-") {
            None => self.number(4).map(|year| year as i32),
            Some(sign) => {
                let year = self.number(6)? as i32;
                match (sign, year) {
                    ('-', 0) => None,
                    ('-', year) => Some(-year),
                    (_, year) => Some(year),
                }
            }
        }
    }

    fn date(&mut self, out: &mut Parsed) -> Option<()> {
        let year = self.year()?;
        let is_extended = self.has("-");
        let month = self.number_in(1..=12)?;
        if self.has("-") != is_extended {
            return None;
        }
        let day = self.number_in(1..=days_in_month(year.into(), month).into())?;
        (out.year, out.month, out.day) = (Some(year), month, day);
        Some(())
    }

    fn year_month(&mut self) -> Option<(i32, u8)> {
        let year = self.year()?;
        self.has("-");
        Some((year, self.number_in(1..=12)?))
    }

    fn month_day(&mut self) -> Option<(u8, u8)> {
        self.optional(|input| (input.has("-") && input.has("-")).then_some(()));
        let month = self.number_in(1..=12)?;
        self.has("-");
        Some((month, self.number_in(1..=days_in_month(1972, month).into())?))
    }

    /// A decimal fraction in billionths.
    fn fraction(&mut self) -> Option<Option<i64>> {
        if !self.has(".,") {
            return Some(None);
        }
        let count = self.0.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&count) {
            return None;
        }
        let digits: i64 = self.0[..count].parse().ok()?;
        self.0 = &self.0[count..];
        Some(Some(digits * 10_i64.pow(9 - count as u32)))
    }

    /// Hours, and maybe minutes and seconds, in nanoseconds. Also returns how many of them there are.
    fn clock(&mut self, max_second: u32) -> Option<(i64, usize)> {
        let mut parts = [i64::from(self.number_in(0..=23)?), 0, 0];
        let mut nanoseconds = 0;
        let is_extended = self.0.starts_with(':');
        let mut count = 1;
        for (index, max) in [(1, 59), (2, max_second)] {
            if self.peek().is_none_or(|c| if is_extended { c != ':' } else { !c.is_ascii_digit() }) {
                break;
            }
            if is_extended {
                self.has(":");
            }
            parts[index] = i64::from(self.number_in(0..=max)?).min(59);
            count += 1;
        }
        if count == 3 {
            nanoseconds = self.fraction()?.unwrap_or(0);
        }
        let [hour, minute, second] = parts;
        Some((((hour * 60 + minute) * 60 + second) * 1_000_000_000 + nanoseconds, count))
    }

    fn time(&mut self) -> Option<Time> {
        // A leap second counts as the one before it.
        self.clock(60).map(|(time, _)| Time(time))
    }

    fn offset(&mut self) -> Option<ParsedOffset> {
        let sign = if self.take("+-")? == '-' { -1 } else { 1 };
        let (size, count) = self.clock(59)?;
        Some(ParsedOffset { nanoseconds: sign * size, has_seconds: count == 3 })
    }

    fn offset_or_utc(&mut self, may_be_utc: bool, out: &mut Parsed) -> Option<()> {
        if may_be_utc && self.has("z") {
            out.is_utc = true;
        } else {
            out.offset = Some(self.offset()?);
        }
        Some(())
    }

    /// The text up to a bracket, and whether it is critical.
    fn bracket(&mut self) -> Option<(&'a str, bool)> {
        let text = self.0.strip_prefix('[')?;
        let (text, rest) = text.split_once(']')?;
        self.0 = rest;
        Some(text.strip_prefix('!').map_or((text, false), |text| (text, true)))
    }

    fn zone_annotation(&mut self) -> Option<&'a str> {
        let (text, _) = self.bracket()?;
        let is_offset = text.starts_with(['+', '-']) && matches!(Zone::parse(text), Some(Zone::Fixed(_)));
        let is_start = |c: char| c.is_ascii_alphabetic() || c == '.' || c == '_';
        let is_name = text.split('/').all(|part| {
            part.starts_with(is_start)
                && part.chars().all(|c| is_start(c) || c.is_ascii_digit() || c == '-' || c == '+')
        });
        (is_offset || is_name).then_some(text)
    }

    fn annotation(&mut self) -> Option<Annotation<'a>> {
        let (text, is_critical) = self.bracket()?;
        let (key, value) = text.split_once('=')?;
        let is_start = |c: char| c.is_ascii_lowercase() || c == '_';
        let is_key =
            key.starts_with(is_start) && key.chars().all(|c| is_start(c) || c.is_ascii_digit() || c == '-');
        let is_value =
            value.split('-').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()));
        (is_key && is_value).then_some(Annotation { key, value, is_critical })
    }

    /// Digits, of any number, and maybe a fraction.
    fn amount(&mut self) -> Option<(f64, Option<i64>)> {
        let count = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let number = self.0[..count].parse().ok()?;
        self.0 = &self.0[count..];
        Some((number, self.fraction()?))
    }
}

/// `ParseTemporalDurationString`
pub fn duration(text: &str) -> Out<Duration> {
    let numbers = read_duration(text).ok_or(INVALID_DURATION)?;
    if numbers.iter().any(|number| number.is_infinite()) {
        return Err(INVALID_DURATION);
    }
    Duration::new(numbers)
}

fn read_duration(text: &str) -> Option<[f64; 10]> {
    let mut input = Reader(text);
    let is_negative = input.take("+-") == Some('-');
    input.has("p").then_some(())?;
    let mut numbers = [0.0; 10];
    // Every unit can be there once, from the largest to the smallest.
    let (mut next, mut is_time) = (0, false);
    while !input.0.is_empty() {
        if !is_time && input.has("t") {
            (next, is_time) = (4, true);
        }
        let (number, fraction) = input.amount()?;
        let units = if is_time { "ymwdhms" } else { "ymwd" };
        let unit = input.take(&units[next..])?.to_ascii_lowercase();
        let index = next + units[next..].find(unit)?;
        numbers[index] = number;
        next = index + 1;
        if let Some(fraction) = fraction {
            // Only the last number can have a fraction, and only one of time.
            if !is_time || !input.0.is_empty() {
                return None;
            }
            let mut rest = fraction * [3600, 60, 1][index - 4];
            let below = [60_000_000_000, 1_000_000_000, 1_000_000, 1000, 1];
            for (number, unit) in numbers[5..].iter_mut().zip(below).skip(index - 4) {
                *number = (rest / unit) as f64;
                rest %= unit;
            }
        }
    }
    if next == 0 {
        return None;
    }
    Some(if is_negative { numbers.map(|n| 0.0 - n) } else { numbers })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times_can_be_written_in_many_ways() {
        let read = |text, goal| Parsed::new(text, &[goal]).ok();
        let all =
            read("+002020-02-29t10:20:30,5-08[America/New_York][u-ca=hebrew][x=y]", Goal::DateTime).unwrap();
        assert_eq!(all.date(), IsoDate::new(2020, 2, 29));
        assert_eq!(all.time, Some(Time::new([10, 20, 30, 500, 0, 0])));
        assert_eq!(all.offset, Some(ParsedOffset { nanoseconds: -28_800_000_000_000, has_seconds: false }));
        assert_eq!(all.zone.as_deref(), Some("America/New_York"));
        assert_eq!(all.calendar.as_deref(), Some("hebrew"));
        for text in ["20200229 102030", "2020-02-29T10:20:60", "2020-02-29"] {
            assert!(read(text, Goal::DateTime).is_some(), "{text}");
        }
        let wrong = [
            "2020-0229",
            "2021-02-29",
            "-000000-01-01",
            "2020-01-01T10:2030",
            "2020-01-01T10Z",
            "2020-01-01T",
            "2020-01-01T10:20:30.0000000000",
            "2020-01-01[!x=y]",
            "2020-01-01[u-ca=iso8601][!u-ca=iso8601]",
            "2020-01-01[X=y]",
            "\u{2212}002020-01-01",
            "2020-01-01T10+01:0000",
        ];
        for text in wrong {
            assert!(read(text, Goal::DateTime).is_none(), "{text}");
        }
        assert!(read("2020-01-01T10Z", Goal::Instant).is_some());
        assert!(read("2020-01-01T10", Goal::Instant).is_none());
        assert!(read("2020-01-01", Goal::Zoned).is_none());
        assert!(read("2020-01-01T10Z[+01:00]", Goal::Zoned).is_some());
    }

    #[test]
    fn times_that_look_like_dates_need_a_mark() {
        let read = |text| Parsed::new(text, &[Goal::Time]).ok().map(|parsed| parsed.time.unwrap().parts());
        assert_eq!(read("1530"), Some([15, 30, 0, 0, 0, 0]));
        assert_eq!(read("T1214"), Some([12, 14, 0, 0, 0, 0]));
        assert_eq!(read("0230"), Some([2, 30, 0, 0, 0, 0]));
        assert_eq!(read("2020-01-01T03"), Some([3, 0, 0, 0, 0, 0]));
        for text in ["1214", "12-14", "2021-12", "202112", "202112[UTC]", "2020-01-01", "10Z"] {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn parts_of_dates_have_no_calendar() {
        let read = |text, goal| Parsed::new(text, &[goal]).ok().map(|parsed| parsed.date());
        assert_eq!(read("--02-29", Goal::MonthDay), Some(IsoDate::new(1972, 2, 29)));
        assert_eq!(read("0229", Goal::MonthDay), Some(IsoDate::new(1972, 2, 29)));
        assert_eq!(read("2019-10-01T09", Goal::MonthDay), Some(IsoDate::new(2019, 10, 1)));
        assert_eq!(read("201910", Goal::YearMonth), Some(IsoDate::new(2019, 10, 1)));
        assert_eq!(read("2019-10[u-ca=ISO8601]", Goal::YearMonth), Some(IsoDate::new(2019, 10, 1)));
        assert_eq!(read("2019-10[u-ca=hebrew]", Goal::YearMonth), None);
        assert_eq!(read("2019-10-05[u-ca=hebrew]", Goal::YearMonth), Some(IsoDate::new(2019, 10, 5)));
    }

    #[test]
    fn durations_have_units_in_order() {
        let read = |text| duration(text).ok().map(|duration| duration.0);
        assert_eq!(read("P1Y2M3W4DT5H6M7.5S"), Some([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 500.0, 0.0, 0.0]));
        assert_eq!(read("-pt1,03125h"), Some([0.0, 0.0, 0.0, 0.0, -1.0, -1.0, -52.0, -500.0, 0.0, 0.0]));
        assert_eq!(read("+PT0.000000001H"), Some([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 3.0, 600.0]));
        let wrong = [
            "P", "PT", "P1DT", "P1", "P1M1Y", "P1.5D", "PT1.5H1M", "P1H", "PT1D", "P1D 1H", "P-1D", "1D",
            "PTT1H",
        ];
        for text in wrong {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn zones_and_calendars_can_come_from_dates() {
        let zone = |text| time_zone(text).ok().map(|zone| zone.identifier());
        assert_eq!(zone("2020-01-01T10Z").as_deref(), Some("UTC"));
        assert_eq!(zone("2020-01-01T10Z[-08:00]").as_deref(), Some("-08:00"));
        assert_eq!(zone("2020-01-01T10+0530").as_deref(), Some("+05:30"));
        assert_eq!(zone("2020-01-01T10+05:30:00"), None);
        assert_eq!(zone("2020-01-01"), None);
        assert_eq!(calendar("2020-01-01[u-ca=Hebrew]"), Ok(Calendar::Hebrew));
        assert_eq!(calendar("11:30"), Ok(Calendar::Iso));
        assert!(calendar("islamic").is_err());
    }
}
