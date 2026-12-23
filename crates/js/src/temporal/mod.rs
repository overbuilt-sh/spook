//! The arithmetic behind `Temporal`, apart from its objects, which are in
//! `builtins/temporal`.
//!
//! Everything is exact: moments and lengths of time are whole nanoseconds.

pub mod calendar;
pub mod duration;
pub mod iso;
pub mod parse;
pub mod relative;
pub mod round;
pub mod text;
pub mod zone;

use crate::intl::choices;
use crate::intl::zone::Zone;
use calendar::Calendar;
use duration::Duration;
use iso::{IsoDate, IsoDateTime, Time};

/// Why something does not work, as the error that scripts get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Type(&'static str),
    Range(&'static str),
}

pub type Out<T> = Result<T, Fault>;

pub const OUT_OF_RANGE: Fault = Fault::Range("The result is outside of the supported range");

/// The internal slots of an object of `Temporal`.
#[derive(Clone, Debug)]
pub enum Object {
    Instant(i128),
    ZonedDateTime(ZonedDateTime),
    PlainDate(IsoDate, Calendar),
    PlainTime(Time),
    PlainDateTime(IsoDateTime, Calendar),
    /// With the first day of the month.
    PlainYearMonth(IsoDate, Calendar),
    /// With a year in which there is such a day.
    PlainMonthDay(IsoDate, Calendar),
    Duration(Duration),
}

#[derive(Clone, Debug)]
pub struct ZonedDateTime {
    /// Nanoseconds since the Unix epoch.
    pub time: i128,
    pub zone: Zone,
    pub calendar: Calendar,
}

impl ZonedDateTime {
    pub fn local(&self) -> IsoDateTime {
        zone::local(&self.zone, self.time)
    }
}

choices! {
    Overflow { Constrain = "constrain", Reject = "reject" }
    Disambiguation { Compatible = "compatible", Earlier = "earlier", Later = "later", Reject = "reject" }
    /// What to do about an offset that the time zone does not have at that time.
    OffsetChoice { Prefer = "prefer", Use = "use", Ignore = "ignore", Reject = "reject" }
    ShowCalendar { Auto = "auto", Always = "always", Never = "never", Critical = "critical" }
    ShowZone { Auto = "auto", Never = "never", Critical = "critical" }
    ShowOffset { Auto = "auto", Never = "never" }
    Direction { Next = "next", Previous = "previous" }
    /// From the largest to the smallest.
    Unit {
        Year = "year", Month = "month", Week = "week", Day = "day", Hour = "hour", Minute = "minute",
        Second = "second", Millisecond = "millisecond", Microsecond = "microsecond",
        Nanosecond = "nanosecond",
    }
}

impl Unit {
    /// Whether the length of the unit depends on the calendar.
    pub fn is_calendar_unit(self) -> bool {
        self < Self::Day
    }

    pub fn is_date_unit(self) -> bool {
        self <= Self::Day
    }

    /// The larger of two units.
    pub fn or_larger(self, other: Self) -> Self {
        self.min(other)
    }

    /// The length of days, and of units of time.
    pub fn nanoseconds(self) -> i128 {
        match self {
            Self::Year | Self::Month | Self::Week | Self::Day => iso::DAY,
            Self::Hour => 3_600_000_000_000,
            Self::Minute => 60_000_000_000,
            Self::Second => 1_000_000_000,
            Self::Millisecond => 1_000_000,
            Self::Microsecond => 1000,
            Self::Nanosecond => 1,
        }
    }

    /// How many make the next larger unit, for units of time.
    pub fn per_larger(self) -> Option<i128> {
        match self {
            Self::Year | Self::Month | Self::Week | Self::Day => None,
            Self::Hour => Some(24),
            Self::Minute | Self::Second => Some(60),
            Self::Millisecond | Self::Microsecond | Self::Nanosecond => Some(1000),
        }
    }
}
