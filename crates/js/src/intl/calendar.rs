//! What a moment is called in a calendar.

use icu_calendar::types::{RataDie, YearInfo};
use icu_calendar::{AnyCalendar, AnyCalendarKind, Date, Ref};

use super::zone::Zone;

/// The fields of a moment on the clocks and calendars of a place.
#[derive(Clone, Debug, PartialEq)]
pub struct Moment {
    /// The time in milliseconds since the Unix epoch.
    pub time: f64,
    /// The number of the era in our tables, or its name if that is in those of the Gregorian calendar.
    pub era: Era,
    pub year: i32,
    /// The Gregorian year in which the year begins, for calendars that name years in cycles.
    pub related_year: i32,
    /// The position of the year in its cycle, from 1.
    pub cycle_year: Option<u8>,
    /// The month as a number, from 1.
    pub month: u8,
    /// The key of the month's name.
    pub month_key: MonthKey,
    pub day: u8,
    /// From 0 for Sunday.
    pub week_day: usize,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millisecond: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Era {
    pub number: u8,
    pub is_gregorian: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonthKey {
    pub number: u8,
    /// Whether this is an extra month after the one with that number.
    pub is_leap: bool,
    /// Whether this is the second Adar of a year with two.
    pub is_second_adar: bool,
}

/// A calendar that `Intl` supports.
pub struct Calendar {
    /// Its section in our tables.
    pub section: &'static str,
    calendar: AnyCalendar,
}

impl std::fmt::Debug for Calendar {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Calendar({})", self.section)
    }
}

impl Calendar {
    pub fn new(name: &str) -> Self {
        use AnyCalendarKind as Kind;
        let (section, kind) = match name {
            "buddhist" => ("calendar-buddhist", Kind::Buddhist),
            "chinese" => ("calendar-chinese", Kind::Chinese),
            "coptic" => ("calendar-coptic", Kind::Coptic),
            "dangi" => ("calendar-dangi", Kind::Dangi),
            "ethioaa" => ("calendar-ethioaa", Kind::EthiopianAmeteAlem),
            "ethiopic" => ("calendar-ethiopic", Kind::Ethiopian),
            "hebrew" => ("calendar-hebrew", Kind::Hebrew),
            "indian" => ("calendar-indian", Kind::Indian),
            "islamic-civil" => ("calendar-islamic", Kind::HijriTabularTypeIIFriday),
            "islamic-tbla" => ("calendar-islamic", Kind::HijriTabularTypeIIThursday),
            "islamic-umalqura" => ("calendar-islamic", Kind::HijriUmmAlQura),
            "japanese" => ("calendar-japanese", Kind::Japanese),
            "persian" => ("calendar-persian", Kind::Persian),
            "roc" => ("calendar-roc", Kind::Roc),
            _ => ("calendar-gregory", Kind::Gregorian),
        };
        Self { section, calendar: AnyCalendar::new(kind) }
    }

    /// Finds out what a time is called in a time zone.
    pub fn moment(&self, time: f64, zone: &Zone) -> Moment {
        const DAY: i64 = 86_400_000;
        // The first day of the Gregorian calendar has number 1.
        const EPOCH: i64 = 719_163;
        let local = time as i64 + i64::from(zone.offset(time).seconds) * 1000;
        let (days, rest) = (local.div_euclid(DAY), local.rem_euclid(DAY));
        let date = Date::from_rata_die(RataDie::new(days + EPOCH), Ref(&self.calendar));
        let (year, related_year, cycle_year) = match date.year() {
            YearInfo::Era(year) => (year.year, year.extended_year, None),
            YearInfo::Cyclic(year) => (year.related_iso, year.related_iso, Some(year.year)),
            year => (year.era_year_or_related_iso(), year.era_year_or_related_iso(), None),
        };
        let is_hebrew = self.section == "calendar-hebrew";
        let month = date.month().to_input();
        let (number, is_leap) = (month.number(), month.is_leap());
        let is_leap_year = date.is_in_leap_year();
        let month_key = match (is_hebrew, number, is_leap) {
            // The tables count the first Adar, which most years do not have.
            (true, 5, true) => MonthKey { number: 6, is_leap: false, is_second_adar: false },
            (true, 6.., _) => {
                MonthKey { number: number + 1, is_leap: false, is_second_adar: number == 6 && is_leap_year }
            }
            _ => MonthKey { number, is_leap, is_second_adar: false },
        };
        Moment {
            time,
            era: self.era(&date),
            year,
            related_year,
            cycle_year,
            month: if is_hebrew { date.month().ordinal } else { number },
            month_key,
            day: date.day_of_month().0,
            week_day: (days + 4).rem_euclid(7) as usize,
            hour: (rest / 3_600_000) as u8,
            minute: (rest / 60_000 % 60) as u8,
            second: (rest / 1000 % 60) as u8,
            millisecond: (rest % 1000) as u16,
        }
    }

    fn era(&self, date: &Date<Ref<AnyCalendar>>) -> Era {
        let YearInfo::Era(year) = date.year() else { return Era { number: 0, is_gregorian: false } };
        let own = |number| Era { number, is_gregorian: false };
        match (self.section, year.era.as_str()) {
            ("calendar-japanese", "meiji") => own(232),
            ("calendar-japanese", "taisho") => own(233),
            ("calendar-japanese", "showa") => own(234),
            ("calendar-japanese", "heisei") => own(235),
            ("calendar-japanese", "reiwa") => own(236),
            // Years before these are those of the Gregorian calendar.
            ("calendar-japanese", era) => Era { number: u8::from(era == "ce"), is_gregorian: true },
            ("calendar-coptic", _) => own(1),
            _ => own(year.era_index.unwrap_or(0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(calendar: &str, days: i64) -> (i32, u8, u8, u8) {
        let moment = Calendar::new(calendar).moment(days as f64 * 86_400_000.0, &Zone::Fixed(0));
        (moment.year, moment.month_key.number, moment.day, moment.era.number)
    }

    #[test]
    fn calendars_count_differently() {
        // 1 March 2024.
        let day = 19_783;
        assert_eq!(date("gregory", day), (2024, 3, 1, 1));
        assert_eq!(date("japanese", day), (6, 3, 1, 236));
        assert_eq!(date("buddhist", day), (2567, 3, 1, 0));
        assert_eq!(date("hebrew", day), (5784, 6, 21, 0));
        assert_eq!(date("persian", day), (1402, 12, 11, 0));
        assert_eq!(date("chinese", day), (2024, 1, 21, 0));
        assert_eq!(date("roc", day), (113, 3, 1, 1));
        assert_eq!(date("gregory", -719_163), (1, 12, 31, 0));
    }
}
