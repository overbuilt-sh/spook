//! Dates in the calendar of ISO 8601, and times of day.

use super::round::{RoundingMode, to_multiple};
use super::{Fault, OUT_OF_RANGE, Out, Overflow};
pub use crate::intl::zone_rules::{date_of, days_until};

/// The length of a day in nanoseconds.
pub const DAY: i128 = 86_400_000_000_000;

/// How far moments can be from the Unix epoch, in nanoseconds.
pub const MAX_INSTANT: i128 = 100_000_000 * DAY;

/// Epoch days further away than this are not worth turning into dates.
const MAX_DAYS: i64 = 200_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IsoDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

/// Nanoseconds since midnight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IsoDateTime {
    pub date: IsoDate,
    pub time: Time,
}

pub fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        2 => 28 + u8::from(is_leap_year(year)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl IsoDate {
    pub fn new(year: i32, month: u8, day: u8) -> Self {
        Self { year, month, day }
    }

    /// `IsValidISODate`, for numbers that scripts give.
    pub fn valid(year: f64, month: f64, day: f64) -> Out<Self> {
        Self::regulate(year, month, day, Overflow::Reject)
    }

    /// `RegulateISODate`. Years that are far out of range are an error too.
    pub fn regulate(year: f64, month: f64, day: f64, overflow: Overflow) -> Out<Self> {
        if year.abs() > 1e6 {
            return Err(OUT_OF_RANGE);
        }
        let month_in_year = month.clamp(1.0, 12.0) as u8;
        let day_in_month = day.clamp(1.0, days_in_month(year as i64, month_in_year).into()) as u8;
        let is_valid = f64::from(month_in_year) == month && f64::from(day_in_month) == day;
        if overflow == Overflow::Reject && !is_valid {
            return Err(Fault::Range("There is no such day"));
        }
        Ok(Self::new(year as i32, month_in_year, day_in_month))
    }

    /// Days since the Unix epoch.
    pub fn days(self) -> i64 {
        days_until(self.year.into(), self.month.into(), self.day.into())
    }

    pub fn from_days(days: i64) -> Out<Self> {
        if days.abs() > MAX_DAYS {
            return Err(OUT_OF_RANGE);
        }
        let (year, month, day) = date_of(days);
        Ok(Self::new(year as i32, month as u8, day as u8))
    }

    /// `AddDaysToISODate`
    pub fn plus_days(self, days: i64) -> Out<Self> {
        Self::from_days(self.days().saturating_add(days))
    }

    /// `ISODateWithinLimits`
    pub fn check(self) -> Out<Self> {
        self.at(Time::NOON).check().map(|_| self)
    }

    /// Checks that some day of the month is in range.
    pub fn check_month(self) -> Out<Self> {
        let supported = (-271_821, 4)..=(275_760, 9);
        if supported.contains(&(self.year, self.month)) { Ok(self) } else { Err(OUT_OF_RANGE) }
    }

    pub fn at(self, time: Time) -> IsoDateTime {
        IsoDateTime { date: self, time }
    }

    /// From 1 for Monday.
    pub fn day_of_week(self) -> u8 {
        (self.days() + 3).rem_euclid(7) as u8 + 1
    }

    pub fn day_of_year(self) -> u16 {
        (self.days() - days_until(self.year.into(), 1, 1) + 1) as u16
    }

    /// The number of the week, and the year it belongs to.
    pub fn week_of_year(self) -> (u8, i32) {
        // A week belongs to the year that its Thursday is in.
        let thursday = self.days() + 4 - i64::from(self.day_of_week());
        let (year, _, _) = date_of(thursday);
        (((thursday - days_until(year, 1, 1)) / 7) as u8 + 1, year as i32)
    }
}

impl Time {
    pub const MIDNIGHT: Self = Self(0);
    pub const NOON: Self = Self(DAY as i64 / 2);

    /// From hours, minutes, seconds, milliseconds, microseconds and nanoseconds.
    pub fn new([hour, minute, second, ms, us, ns]: [i64; 6]) -> Self {
        Self((((((hour * 60 + minute) * 60 + second) * 1000 + ms) * 1000) + us) * 1000 + ns)
    }

    /// `RegulateTime`
    pub fn regulate(parts: [f64; 6], overflow: Overflow) -> Out<Self> {
        let limits = [23.0, 59.0, 59.0, 999.0, 999.0, 999.0];
        let mut regulated = [0; 6];
        for ((out, part), limit) in regulated.iter_mut().zip(parts).zip(limits) {
            let clamped = part.clamp(0.0, limit);
            if overflow == Overflow::Reject && clamped != part {
                return Err(Fault::Range("There is no such time of day"));
            }
            *out = clamped as i64;
        }
        Ok(Self::new(regulated))
    }

    /// The opposite of `new`.
    pub fn parts(self) -> [i64; 6] {
        let ns = self.0;
        [
            ns / 3_600_000_000_000,
            ns / 60_000_000_000 % 60,
            ns / 1_000_000_000 % 60,
            ns / 1_000_000 % 1000,
            ns / 1000 % 1000,
            ns % 1000,
        ]
    }

    /// Splits nanoseconds from a midnight into days and the time on the last.
    pub fn balance(nanoseconds: i128) -> (i64, Self) {
        (nanoseconds.div_euclid(DAY) as i64, Self(nanoseconds.rem_euclid(DAY) as i64))
    }

    /// `RoundTime`, to a multiple of some nanoseconds. Also returns 1 if this reaches the next day.
    pub fn rounded(self, multiple: i128, mode: RoundingMode) -> (i64, Self) {
        Self::balance(to_multiple(self.0.into(), multiple, mode))
    }
}

impl IsoDateTime {
    /// The moment in nanoseconds since the Unix epoch if the clocks show UTC.
    pub fn epoch(self) -> i128 {
        i128::from(self.date.days()) * DAY + i128::from(self.time.0)
    }

    pub fn from_epoch(time: i128) -> Out<Self> {
        let (days, time) = Time::balance(time);
        Ok(IsoDate::from_days(days)?.at(time))
    }

    /// `RoundISODateTime`
    pub fn rounded(self, multiple: i128, mode: RoundingMode) -> Out<Self> {
        let (days, time) = self.time.rounded(multiple, mode);
        self.date.plus_days(days)?.at(time).check()
    }

    /// `ISODateTimeWithinLimits`: everything that is in range in some time zone.
    pub fn check(self) -> Out<Self> {
        if self.epoch().abs() < MAX_INSTANT + DAY { Ok(self) } else { Err(OUT_OF_RANGE) }
    }
}

/// Checks that a moment is in range.
pub fn check_instant(time: i128) -> Out<i128> {
    if time.abs() <= MAX_INSTANT { Ok(time) } else { Err(OUT_OF_RANGE) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_belong_to_the_year_of_their_thursday() {
        assert_eq!(IsoDate::new(2021, 1, 3).week_of_year(), (53, 2020));
        assert_eq!(IsoDate::new(2024, 12, 30).week_of_year(), (1, 2025));
        assert_eq!(IsoDate::new(1976, 11, 18).week_of_year(), (47, 1976));
        assert_eq!(IsoDate::new(1976, 11, 18).day_of_week(), 4);
        assert_eq!(IsoDate::new(1976, 11, 18).day_of_year(), 323);
    }

    #[test]
    fn limits_are_those_of_date_and_a_day() {
        assert!(IsoDate::new(-271_821, 4, 19).check().is_ok());
        assert!(IsoDate::new(-271_821, 4, 18).check().is_err());
        assert!(IsoDate::new(275_760, 9, 13).check().is_ok());
        assert!(IsoDate::new(275_760, 9, 14).check().is_err());
        assert!(IsoDate::new(-271_821, 4, 19).at(Time(0)).check().is_err());
        assert!(IsoDate::new(-271_821, 4, 19).at(Time(1)).check().is_ok());
    }

    #[test]
    fn times_have_parts() {
        let parts = [23, 59, 58, 7, 8, 9];
        assert_eq!(Time::new(parts).parts(), parts);
        assert_eq!(Time::balance(-1), (-1, Time(DAY as i64 - 1)));
        assert_eq!(
            Time::regulate([25.0, 0.0, 0.0, 0.0, 0.0, 0.0], Overflow::Constrain),
            Ok(Time::new([23, 0, 0, 0, 0, 0]))
        );
    }
}
