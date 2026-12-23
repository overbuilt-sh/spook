//! Lengths of time.

use super::iso::DAY;
use super::{Fault, Out, Unit};

/// Numbers of each unit, from years to nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Duration(pub [f64; 10]);

/// The part of a duration that needs a calendar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DateDuration {
    pub years: i64,
    pub months: i64,
    pub weeks: i64,
    pub days: i64,
}

/// Days and larger units, and the nanoseconds in the smaller ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InternalDuration {
    pub date: DateDuration,
    pub time: i128,
}

const TOO_LONG: Fault = Fault::Range("The duration is too long");

const MAX_TIME: i128 = (1 << 53) * 1_000_000_000 - 1;

pub fn check_time(time: i128) -> Out<i128> {
    if time.abs() <= MAX_TIME { Ok(time) } else { Err(TOO_LONG) }
}

impl Duration {
    /// Checks that all numbers have the same sign and are in range. They must be integers.
    pub fn new(numbers: [f64; 10]) -> Out<Self> {
        if numbers.iter().any(|n| *n < 0.0) && numbers.iter().any(|n| *n > 0.0) {
            return Err(Fault::Range("All parts of a duration must have the same sign"));
        }
        if numbers[..3].iter().any(|n| n.abs() >= 4_294_967_296.0) {
            return Err(TOO_LONG);
        }
        // So that the exact sum cannot overflow.
        let is_huge = |(n, unit): (&f64, &Unit)| (n * unit.nanoseconds() as f64).abs() > 1e26;
        if numbers.iter().zip(&UNITS).skip(3).any(is_huge) {
            return Err(TOO_LONG);
        }
        // Adding zero turns -0 into 0.
        let duration = Self(numbers.map(|n| n + 0.0));
        check_time(duration.time() + duration.days() * DAY)?;
        Ok(duration)
    }

    fn days(&self) -> i128 {
        self.0[3] as i128
    }

    /// The nanoseconds in hours and smaller units.
    fn time(&self) -> i128 {
        let [.., hours, minutes, seconds, ms, us, ns] = self.0.map(|n| n as i128);
        ((((hours * 60 + minutes) * 60 + seconds) * 1000 + ms) * 1000 + us) * 1000 + ns
    }

    /// The nanoseconds in seconds and smaller units.
    pub fn seconds(&self) -> i128 {
        let [.., seconds, ms, us, ns] = self.0.map(|n| n as i128);
        ((seconds * 1000 + ms) * 1000 + us) * 1000 + ns
    }

    pub fn sign(&self) -> i8 {
        self.0.iter().find(|n| **n != 0.0).map_or(0, |n| if *n < 0.0 { -1 } else { 1 })
    }

    pub fn negated(&self) -> Self {
        Self(self.0.map(|n| 0.0 - n))
    }

    /// `DefaultTemporalLargestUnit`
    pub fn largest_unit(&self) -> Unit {
        let used = self.0.iter().zip(UNITS).find(|(n, _)| **n != 0.0);
        used.map_or(Unit::Nanosecond, |(_, unit)| unit)
    }

    /// `ToInternalDurationRecord`
    pub fn internal(&self) -> InternalDuration {
        let [years, months, weeks, days, ..] = self.0.map(|n| n as i64);
        InternalDuration { date: DateDuration { years, months, weeks, days }, time: self.time() }
    }

    /// `ToInternalDurationRecordWith24HourDays`
    pub fn internal_with_days_as_time(&self) -> InternalDuration {
        let mut internal = self.internal();
        internal.time += i128::from(internal.date.days) * DAY;
        internal.date.days = 0;
        internal
    }

    /// `ToDateDurationRecordWithoutTime`
    pub fn date_only(&self) -> DateDuration {
        let InternalDuration { date, time } = self.internal_with_days_as_time();
        DateDuration { days: (time / DAY) as i64, ..date }
    }
}

/// All units in the order of `Duration`.
pub const UNITS: [Unit; 10] = [
    Unit::Year,
    Unit::Month,
    Unit::Week,
    Unit::Day,
    Unit::Hour,
    Unit::Minute,
    Unit::Second,
    Unit::Millisecond,
    Unit::Microsecond,
    Unit::Nanosecond,
];

impl DateDuration {
    /// `CreateDateDurationRecord`
    pub fn check(self) -> Out<Self> {
        let Self { years, months, weeks, days } = self;
        let mut numbers = [0.0; 10];
        for (out, number) in numbers.iter_mut().zip([years, months, weeks, days]) {
            *out = number as f64;
        }
        Duration::new(numbers).map(|_| self)
    }

    pub fn sign(&self) -> i64 {
        let Self { years, months, weeks, days } = *self;
        [years, months, weeks, days].into_iter().find(|n| *n != 0).map_or(0, i64::signum)
    }
}

impl InternalDuration {
    pub fn from_time(time: i128) -> Self {
        Self { date: DateDuration::default(), time }
    }

    pub fn from_date(date: DateDuration) -> Self {
        Self { date, time: 0 }
    }

    pub fn sign(&self) -> i64 {
        match self.date.sign() {
            0 => self.time.signum() as i64,
            sign => sign,
        }
    }

    /// `TemporalDurationFromInternal`
    pub fn duration(&self, largest: Unit) -> Out<Duration> {
        let DateDuration { years, months, weeks, days } = self.date;
        let mut numbers = [0.0; 10];
        numbers[0] = years as f64;
        numbers[1] = months as f64;
        numbers[2] = weeks as f64;
        let mut rest = self.time;
        let largest = largest.max(Unit::Day);
        for (number, unit) in numbers.iter_mut().zip(UNITS).filter(|(_, unit)| *unit >= largest) {
            *number = (rest / unit.nanoseconds()) as f64;
            rest %= unit.nanoseconds();
        }
        numbers[3] += days as f64;
        Duration::new(numbers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn duration(numbers: &[(usize, f64)]) -> Out<Duration> {
        let mut all = [0.0; 10];
        numbers.iter().for_each(|(index, number)| all[*index] = *number);
        Duration::new(all)
    }

    #[test]
    fn durations_have_limits() {
        assert!(duration(&[(0, 4_294_967_295.0)]).is_ok());
        assert!(duration(&[(0, 4_294_967_296.0)]).is_err());
        assert!(duration(&[(6, 9_007_199_254_740_991.0), (9, 999_999_999.0)]).is_ok());
        assert!(duration(&[(6, 9_007_199_254_740_991.0), (9, 1_000_000_000.0)]).is_err());
        assert!(duration(&[(9, f64::MAX)]).is_err());
        assert!(duration(&[(3, 1.0), (4, -1.0)]).is_err());
    }

    #[test]
    fn time_balances_up_to_the_largest_unit() {
        let internal = InternalDuration::from_time(-(90 * 60 + 1) * 1_000_000_000 - 5);
        let hours = duration(&[(4, -1.0), (5, -30.0), (6, -1.0), (9, -5.0)]).unwrap();
        assert_eq!(internal.duration(Unit::Hour), Ok(hours));
        assert_eq!(internal.duration(Unit::Second), duration(&[(6, -5401.0), (9, -5.0)]));
        assert_eq!(hours.largest_unit(), Unit::Hour);
        assert_eq!(hours.internal(), internal);
    }
}
