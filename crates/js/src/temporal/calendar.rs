//! Dates in all calendars. ICU4X does the arithmetic of those other than ISO 8601.

use icu_calendar::error::{DateAddError, DateFromFieldsError};
use icu_calendar::options::{
    DateAddOptions, DateDifferenceOptions, DateDurationUnit, DateFromFieldsOptions, MissingFieldsStrategy,
    Overflow as IcuOverflow,
};
use icu_calendar::types::{DateDuration as IcuDuration, DateFields, Month, RataDie, YearInfo};
use icu_calendar::{AnyCalendar, AnyCalendarKind, Date, Ref};

use super::duration::DateDuration;
use super::iso::{IsoDate, days_in_month, is_leap_year};
use super::{Fault, OUT_OF_RANGE, Out, Overflow, Unit};
use crate::intl::{Choice, choices};

choices! {
    Calendar {
        Iso = "iso8601", Buddhist = "buddhist", Chinese = "chinese", Coptic = "coptic", Dangi = "dangi",
        EthiopicAmeteAlem = "ethioaa", Ethiopic = "ethiopic", Gregory = "gregory", Hebrew = "hebrew",
        Indian = "indian", IslamicCivil = "islamic-civil", IslamicTabular = "islamic-tbla",
        IslamicUmmAlQura = "islamic-umalqura", Japanese = "japanese", Persian = "persian", Roc = "roc",
    }
}

/// The number of days between the first day of ICU4X and the Unix epoch.
const EPOCH: i64 = 719_163;

/// A month by the name it has in every year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonthCode {
    pub number: u8,
    /// Whether this is an extra month after the one with that number.
    pub is_leap: bool,
}

impl MonthCode {
    /// `ParseMonthCode`
    pub fn parse(text: &str) -> Option<Self> {
        let (digits, is_leap) = match text.len() {
            3 => (text.strip_prefix('M')?, false),
            4 => (text.strip_prefix('M')?.strip_suffix('L')?, true),
            _ => return None,
        };
        let number = digits.parse().ok().filter(|_| digits.bytes().all(|b| b.is_ascii_digit()))?;
        (number > 0 || is_leap).then_some(Self { number, is_leap })
    }
}

impl std::fmt::Display for MonthCode {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "M{:02}{}", self.number, if self.is_leap { "L" } else { "" })
    }
}

/// What is known about a date.
#[derive(Clone, Debug, Default)]
pub struct Fields {
    pub era: Option<String>,
    pub era_year: Option<f64>,
    pub year: Option<f64>,
    pub month: Option<f64>,
    pub month_code: Option<MonthCode>,
    pub day: Option<f64>,
}

impl Fields {
    /// `CalendarMergeFields`
    pub fn merged(self, new: Self) -> Self {
        let has_year = new.year.is_some() || new.era.is_some() || new.era_year.is_some();
        let has_month = new.month.is_some() || new.month_code.is_some();
        let (years, months) = (if has_year { &new } else { &self }, if has_month { &new } else { &self });
        Self {
            era: years.era.clone(),
            era_year: years.era_year,
            year: years.year,
            month: months.month,
            month_code: months.month_code,
            day: new.day.or(self.day),
        }
    }
}

/// A date in the words of its calendar.
#[derive(Clone, Debug)]
pub struct Description {
    pub era: Option<(String, i32)>,
    pub year: i32,
    pub month: u8,
    pub month_code: MonthCode,
    pub day: u8,
    pub day_of_year: u16,
    pub days_in_month: u8,
    pub days_in_year: u16,
    pub months_in_year: u8,
    pub is_leap_year: bool,
}

const MISSING: Fault = Fault::Type("The date needs a year, a month and a day");
const NO_MONTH: Fault = Fault::Range("There is no such month in that calendar");

impl Calendar {
    /// `CanonicalizeCalendar`
    pub fn parse(name: &str) -> Out<Self> {
        let name = name.to_ascii_lowercase();
        let name = match name.as_str() {
            "ethiopic-amete-alem" => "ethioaa",
            "islamicc" => "islamic-civil",
            name => name,
        };
        let found = Self::ALL.iter().find(|calendar| calendar.name() == name);
        found.copied().ok_or(Fault::Range("Unknown calendar"))
    }

    pub fn is_iso(self) -> bool {
        self == Self::Iso
    }

    pub fn has_eras(self) -> bool {
        !matches!(self, Self::Iso | Self::Chinese | Self::Dangi)
    }

    fn icu(self) -> AnyCalendar {
        AnyCalendar::new(match self {
            Self::Iso => AnyCalendarKind::Iso,
            Self::Buddhist => AnyCalendarKind::Buddhist,
            Self::Chinese => AnyCalendarKind::Chinese,
            Self::Coptic => AnyCalendarKind::Coptic,
            Self::Dangi => AnyCalendarKind::Dangi,
            Self::EthiopicAmeteAlem => AnyCalendarKind::EthiopianAmeteAlem,
            Self::Ethiopic => AnyCalendarKind::Ethiopian,
            Self::Gregory => AnyCalendarKind::Gregorian,
            Self::Hebrew => AnyCalendarKind::Hebrew,
            Self::Indian => AnyCalendarKind::Indian,
            Self::IslamicCivil => AnyCalendarKind::HijriTabularTypeIIFriday,
            Self::IslamicTabular => AnyCalendarKind::HijriTabularTypeIIThursday,
            Self::IslamicUmmAlQura => AnyCalendarKind::HijriUmmAlQura,
            Self::Japanese => AnyCalendarKind::Japanese,
            Self::Persian => AnyCalendarKind::Persian,
            Self::Roc => AnyCalendarKind::Roc,
        })
    }

    /// `CalendarISOToDate`
    pub fn describe(self, date: IsoDate) -> Description {
        if self.is_iso() {
            let year = date.year.into();
            let is_leap_year = is_leap_year(year);
            return Description {
                era: None,
                year: date.year,
                month: date.month,
                month_code: MonthCode { number: date.month, is_leap: false },
                day: date.day,
                day_of_year: date.day_of_year(),
                days_in_month: days_in_month(year, date.month),
                days_in_year: 365 + u16::from(is_leap_year),
                months_in_year: 12,
                is_leap_year,
            };
        }
        let calendar = self.icu();
        let date = to_icu(date, &calendar);
        let era = match date.year() {
            YearInfo::Era(year) if self.has_eras() => Some((year.era.as_str().to_owned(), year.year)),
            _ => None,
        };
        Description {
            era,
            year: date.year().extended_year(),
            month: date.month().ordinal,
            month_code: code_of(&date),
            day: date.day_of_month().0,
            day_of_year: date.day_of_year().0,
            days_in_month: date.days_in_month(),
            days_in_year: date.days_in_year(),
            months_in_year: date.months_in_year(),
            is_leap_year: date.is_in_leap_year(),
        }
    }

    /// `ISODateToFields`. Not all kinds of objects need all fields.
    pub fn fields(self, date: IsoDate) -> Fields {
        let Description { year, month_code, day, .. } = self.describe(date);
        Fields {
            year: Some(year.into()),
            month_code: Some(month_code),
            day: Some(day.into()),
            ..Fields::default()
        }
    }

    /// `CalendarDateFromFields`
    pub fn date(self, fields: &Fields, overflow: Overflow) -> Out<IsoDate> {
        self.date_in_any_range(fields, overflow)?.check()
    }

    /// `CalendarYearMonthFromFields`
    pub fn year_month(self, fields: &Fields, overflow: Overflow) -> Out<IsoDate> {
        let fields = Fields { day: Some(1.0), ..fields.clone() };
        self.date_in_any_range(&fields, overflow)?.check_month()
    }

    fn date_in_any_range(self, fields: &Fields, overflow: Overflow) -> Out<IsoDate> {
        if self.is_iso() {
            let (Some(year), Some(day)) = (fields.year, fields.day) else { return Err(MISSING) };
            return IsoDate::regulate(year, iso_month(fields)?, day, overflow);
        }
        if fields.day.is_none() {
            return Err(MISSING);
        }
        let calendar = self.icu();
        let date = Date::try_from_fields(icu_fields(fields), from_fields_options(overflow), Ref(&calendar));
        from_icu(&date.map_err(fields_fault)?)
    }

    /// `CalendarMonthDayFromFields`
    pub fn month_day(self, fields: &Fields, overflow: Overflow) -> Out<IsoDate> {
        if self.is_iso() {
            let day = fields.day.ok_or(MISSING)?;
            let month = iso_month(fields)?;
            // Only whether it is a leap year matters. All years are allowed here.
            let year = fields.year.map_or(1972.0, |year| year.rem_euclid(400.0) + 2000.0);
            let date = IsoDate::regulate(year, month, day, overflow)?;
            return Ok(IsoDate { year: 1972, ..date });
        }
        let day = fields.day.ok_or(MISSING)?;
        let calendar = self.icu();
        let mut options = from_fields_options(overflow);
        let mut code = fields.month_code;
        let mut day = day;
        if fields.year.is_some() || fields.era.is_some() || fields.era_year.is_some() {
            let date = Date::try_from_fields(icu_fields(fields), options, Ref(&calendar));
            let date = date.map_err(fields_fault)?;
            from_icu(&date)?.check()?;
            code = Some(code_of(&date));
            day = date.day_of_month().0.into();
        } else if fields.month.is_some() || code.is_none() {
            return Err(Fault::Type("The date needs a month code, or a year and a month"));
        }
        options.missing_fields_strategy = Some(MissingFieldsStrategy::Ecma);
        let fields = Fields { month_code: code, day: Some(day), ..Fields::default() };
        let date = Date::try_from_fields(icu_fields(&fields), options, Ref(&calendar));
        from_icu(&date.map_err(fields_fault)?)
    }

    /// `CalendarDateAdd`
    pub fn add(self, date: IsoDate, duration: DateDuration, overflow: Overflow) -> Out<IsoDate> {
        let DateDuration { years, months, weeks, days } = duration;
        let start = if years == 0 && months == 0 {
            date
        } else if self.is_iso() {
            let months = i64::from(date.year) * 12 + i64::from(date.month) - 1 + years * 12 + months;
            let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
            IsoDate::regulate(year as f64, month as f64, date.day.into(), overflow)?
        } else {
            let calendar = self.icu();
            let duration = IcuDuration {
                is_negative: years < 0 || months < 0,
                years: years.unsigned_abs() as u32,
                months: months.unsigned_abs() as u32,
                weeks: 0,
                days: 0,
            };
            let mut options = DateAddOptions::default();
            options.overflow = Some(icu_overflow(overflow));
            let date = to_icu(date, &calendar).try_added_with_options(duration, options);
            from_icu(&date.map_err(|error| match error {
                DateAddError::Overflow => OUT_OF_RANGE,
                _ => Fault::Range("There is no such day"),
            })?)?
        };
        start.plus_days(weeks * 7 + days)?.check()
    }

    /// `CalendarDateUntil`
    pub fn until(self, start: IsoDate, end: IsoDate, largest: Unit) -> DateDuration {
        let mut out = DateDuration::default();
        let days = end.days() - start.days();
        if days == 0 || largest >= Unit::Day {
            out.days = days;
        } else if largest == Unit::Week {
            (out.weeks, out.days) = (days / 7, days % 7);
        } else if self.is_iso() {
            let sign = days.signum();
            let mut months = (i64::from(end.year) - i64::from(start.year)) * 12 + i64::from(end.month)
                - i64::from(start.month);
            if sign * (i64::from(start.day) - i64::from(end.day)) > 0 {
                months -= sign;
            }
            let month = i64::from(start.year) * 12 + i64::from(start.month) - 1 + months;
            let (year, month) = (month.div_euclid(12), month.rem_euclid(12) as u8 + 1);
            let day = start.day.min(days_in_month(year, month));
            out.days = end.days() - IsoDate::new(year as i32, month, day).days();
            if largest == Unit::Year {
                (out.years, out.months) = (months / 12, months % 12);
            } else {
                out.months = months;
            }
        } else {
            let calendar = self.icu();
            let mut options = DateDifferenceOptions::default();
            let is_year = largest == Unit::Year;
            options.largest_unit =
                Some(if is_year { DateDurationUnit::Years } else { DateDurationUnit::Months });
            let found = to_icu(start, &calendar).try_until_with_options(&to_icu(end, &calendar), options);
            if let Ok(found) = found {
                let signed = |n: u32| if found.is_negative { -i64::from(n) } else { i64::from(n) };
                let IcuDuration { years, months, days, .. } = found;
                out = DateDuration {
                    years: signed(years),
                    months: signed(months),
                    weeks: 0,
                    days: signed(days),
                };
            }
        }
        out
    }
}

fn to_icu(date: IsoDate, calendar: &AnyCalendar) -> Date<Ref<'_, AnyCalendar>> {
    Date::from_rata_die(RataDie::new(date.days() + EPOCH), Ref(calendar))
}

fn from_icu(date: &Date<Ref<AnyCalendar>>) -> Out<IsoDate> {
    IsoDate::from_days(date.to_rata_die().to_i64_date() - EPOCH)
}

fn code_of(date: &Date<Ref<AnyCalendar>>) -> MonthCode {
    let month = date.month().to_input();
    MonthCode { number: month.number(), is_leap: month.is_leap() }
}

/// The number of the month in fields for the ISO calendar.
fn iso_month(fields: &Fields) -> Out<f64> {
    let Some(code) = fields.month_code else { return fields.month.ok_or(MISSING) };
    let number = f64::from(code.number);
    if code.is_leap || number > 12.0 {
        return Err(NO_MONTH);
    }
    match fields.month {
        Some(month) if month != number => Err(Fault::Range("The month and its code differ")),
        _ => Ok(number),
    }
}

fn icu_overflow(overflow: Overflow) -> IcuOverflow {
    match overflow {
        Overflow::Constrain => IcuOverflow::Constrain,
        Overflow::Reject => IcuOverflow::Reject,
    }
}

fn from_fields_options(overflow: Overflow) -> DateFromFieldsOptions {
    let mut options = DateFromFieldsOptions::default();
    options.overflow = Some(icu_overflow(overflow));
    options
}

/// Conversions to integers keep numbers that are out of range out of range.
fn icu_fields(fields: &Fields) -> DateFields<'_> {
    let mut out = DateFields::default();
    out.era = fields.era.as_ref().map(|era| era.as_bytes());
    out.era_year = fields.era_year.map(|year| year as i32);
    out.extended_year = fields.year.map(|year| year as i32);
    out.ordinal_month = fields.month.map(|month| month as u8);
    out.month = fields
        .month_code
        .map(|code| if code.is_leap { Month::leap(code.number) } else { Month::new(code.number) });
    out.day = fields.day.map(|day| day as u8);
    out
}

fn fields_fault(error: DateFromFieldsError) -> Fault {
    match error {
        DateFromFieldsError::NotEnoughFields => MISSING,
        DateFromFieldsError::InvalidEra => Fault::Range("There is no such era in that calendar"),
        DateFromFieldsError::InconsistentYear => Fault::Range("The year and the year of the era differ"),
        DateFromFieldsError::InconsistentMonth => Fault::Range("The month and its code differ"),
        DateFromFieldsError::MonthNotInCalendar => NO_MONTH,
        DateFromFieldsError::MonthNotInYear => Fault::Range("There is no such month in that year"),
        DateFromFieldsError::Overflow => OUT_OF_RANGE,
        _ => Fault::Range("There is no such day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn duration(years: i64, months: i64, weeks: i64, days: i64) -> DateDuration {
        DateDuration { years, months, weeks, days }
    }

    #[test]
    fn iso_dates_add_and_subtract() {
        let (start, end) = (IsoDate::new(2020, 2, 29), IsoDate::new(2021, 2, 28));
        let until = |largest| Calendar::Iso.until(start, end, largest);
        assert_eq!(until(Unit::Year), duration(0, 11, 0, 30));
        assert_eq!(until(Unit::Week), duration(0, 0, 52, 1));
        assert_eq!(Calendar::Iso.until(end, start, Unit::Year), duration(0, -11, 0, -28));
        let add = |duration, overflow| Calendar::Iso.add(start, duration, overflow);
        assert_eq!(add(duration(1, 0, 0, 0), Overflow::Constrain), Ok(end));
        assert!(add(duration(1, 0, 0, 0), Overflow::Reject).is_err());
        assert_eq!(add(duration(0, -12, 1, 1), Overflow::Constrain), Ok(IsoDate::new(2019, 3, 8)));
        assert!(add(duration(300_000, 0, 0, 0), Overflow::Constrain).is_err());
    }

    #[test]
    fn calendars_agree_on_arithmetic() {
        // The Gregorian calendar goes through ICU4X, ISO 8601 through our own code.
        let days = [0_i64, 58, 59, 60, 364, 365, 366, 789, 790, 1460, 1461, 5000];
        let date = |day| IsoDate::from_days(day + 18_262).unwrap();
        for start in days.map(date) {
            for end in days.map(date) {
                for unit in [Unit::Year, Unit::Month, Unit::Week, Unit::Day] {
                    let duration = Calendar::Iso.until(start, end, unit);
                    assert_eq!(Calendar::Gregory.until(start, end, unit), duration, "{start:?} {end:?}");
                    let added = Calendar::Iso.add(start, duration, Overflow::Constrain);
                    assert_eq!(Calendar::Gregory.add(start, duration, Overflow::Constrain), added);
                    assert_eq!(added, Ok(end));
                }
            }
        }
    }

    #[test]
    fn leap_months_have_codes() {
        let date = IsoDate::new(2024, 2, 20);
        let described = Calendar::Hebrew.describe(date);
        assert_eq!(described.month_code.to_string(), "M05L");
        assert_eq!((described.year, described.month, described.day), (5784, 6, 11));
        let fields = Calendar::Hebrew.fields(date);
        assert_eq!(Calendar::Hebrew.date(&fields, Overflow::Reject), Ok(date));
        assert_eq!(Calendar::Hebrew.month_day(&fields, Overflow::Reject), Ok(IsoDate::new(1970, 2, 17)));
        let next = Fields { year: Some(5785.0), ..fields };
        assert!(Calendar::Hebrew.date(&next, Overflow::Reject).is_err());
        assert_eq!(MonthCode::parse("M00"), None);
        assert_eq!(MonthCode::parse("M+1"), None);
        assert_eq!(MonthCode::parse("M13L"), Some(MonthCode { number: 13, is_leap: true }));
    }

    #[test]
    fn days_without_a_year_have_one_for_reference() {
        let code = MonthCode::parse("M02");
        let fields = Fields { month_code: code, day: Some(30.0), ..Fields::default() };
        for calendar in [Calendar::Iso, Calendar::Gregory] {
            assert_eq!(calendar.month_day(&fields, Overflow::Constrain), Ok(IsoDate::new(1972, 2, 29)));
            assert!(calendar.month_day(&fields, Overflow::Reject).is_err());
            let fields = Fields { year: Some(2001.0), ..fields.clone() };
            assert_eq!(calendar.month_day(&fields, Overflow::Constrain), Ok(IsoDate::new(1972, 2, 28)));
        }
        let fields = Fields { month: Some(2.0), day: Some(1.0), ..Fields::default() };
        assert!(matches!(Calendar::Gregory.month_day(&fields, Overflow::Constrain), Err(Fault::Type(_))));
    }
}
