//! The time between two dates and times, and rounding it. How long units are
//! depends on the calendar and the time zone, so all of it is relative to a
//! starting point.

use super::calendar::Calendar;
use super::duration::{DateDuration, Duration, InternalDuration, check_time};
use super::iso::{DAY, IsoDate, IsoDateTime, Time, check_instant};
use super::round::{self, RoundingMode};
use super::{Disambiguation, OUT_OF_RANGE, Out, Overflow, Unit, zone};
use crate::intl::zone::Zone;

/// What the result of a difference may consist of.
#[derive(Clone, Copy, Debug)]
pub struct Rounding {
    pub largest: Unit,
    pub smallest: Unit,
    pub increment: i128,
    pub mode: RoundingMode,
}

impl Rounding {
    fn is_exact(&self) -> bool {
        self.smallest == Unit::Nanosecond && self.increment == 1
    }

    fn time(&self, time: i128) -> Out<i128> {
        check_time(round::to_multiple(time, self.increment * self.smallest.nanoseconds(), self.mode))
    }
}

/// `AddInstant`
pub fn add_to_instant(instant: i128, time: i128) -> Out<i128> {
    check_instant(instant + time)
}

/// `DifferenceInstant`
pub fn between_instants(start: i128, end: i128, rounding: &Rounding) -> Out<InternalDuration> {
    rounding.time(end - start).map(InternalDuration::from_time)
}

/// `AddDurationToDateTime`
pub fn add_to_plain(
    start: IsoDateTime,
    calendar: Calendar,
    duration: &Duration,
    overflow: Overflow,
) -> Out<IsoDateTime> {
    let InternalDuration { date, time } = duration.internal_with_days_as_time();
    let (days, time) = Time::balance(i128::from(start.time.0) + time);
    let date = DateDuration { days, ..date }.check()?;
    calendar.add(start.date, date, overflow)?.at(time).check()
}

/// `AddZonedDateTime`
pub fn add_to_zoned(
    start: i128,
    zone: &Zone,
    calendar: Calendar,
    duration: InternalDuration,
    overflow: Overflow,
) -> Out<i128> {
    if duration.date.sign() == 0 {
        return add_to_instant(start, duration.time);
    }
    let shown = zone::local(zone, start);
    let date = calendar.add(shown.date, duration.date, overflow)?;
    let moment = zone::moment(zone, date.at(shown.time).check()?, Disambiguation::Compatible)?;
    add_to_instant(moment, duration.time)
}

/// Where a duration starts.
struct Origin<'a> {
    moment: i128,
    shown: IsoDateTime,
    zone: Option<&'a Zone>,
    calendar: Calendar,
}

/// `DifferencePlainDateTimeWithRounding`
pub fn between_plain(
    start: IsoDateTime,
    end: IsoDateTime,
    calendar: Calendar,
    rounding: &Rounding,
) -> Out<InternalDuration> {
    if start == end {
        return Ok(InternalDuration::default());
    }
    let (start, end) = (start.check()?, end.check()?);
    let difference = plain_difference(start, end, calendar, rounding.largest)?;
    if rounding.is_exact() {
        return Ok(difference);
    }
    let origin = Origin { moment: start.epoch(), shown: start, zone: None, calendar };
    origin.round(difference, end.epoch(), rounding)
}

/// `DifferencePlainDateTimeWithTotal`
pub fn total_plain(start: IsoDateTime, end: IsoDateTime, calendar: Calendar, unit: Unit) -> Out<f64> {
    if start == end {
        return Ok(0.0);
    }
    let (start, end) = (start.check()?, end.check()?);
    let difference = plain_difference(start, end, calendar, unit)?;
    let origin = Origin { moment: start.epoch(), shown: start, zone: None, calendar };
    origin.total(difference, end.epoch(), unit)
}

/// The rounded time between two dates.
pub fn between_dates(
    start: IsoDate,
    end: IsoDate,
    calendar: Calendar,
    rounding: &Rounding,
) -> Out<InternalDuration> {
    let difference = InternalDuration::from_date(calendar.until(start, end, rounding.largest));
    if rounding.smallest == Unit::Day && rounding.increment == 1 {
        return Ok(difference);
    }
    let (start, end) = (start.at(Time::MIDNIGHT), end.at(Time::MIDNIGHT));
    Origin { moment: start.epoch(), shown: start, zone: None, calendar }.round(
        difference,
        end.epoch(),
        rounding,
    )
}

/// `DifferenceISODateTime`
fn plain_difference(
    start: IsoDateTime,
    end: IsoDateTime,
    calendar: Calendar,
    largest: Unit,
) -> Out<InternalDuration> {
    let mut time = i128::from(end.time.0 - start.time.0);
    let mut end_date = end.date;
    // The time must not go in the other direction than the date.
    let sign = time.signum() as i64;
    if sign == start.date.days().cmp(&end.date.days()) as i64 {
        end_date = end_date.plus_days(sign)?;
        time -= i128::from(sign) * DAY;
    }
    let mut date = calendar.until(start.date, end_date, largest.or_larger(Unit::Day));
    if !largest.is_date_unit() {
        time += i128::from(date.days) * DAY;
        date.days = 0;
    }
    Ok(InternalDuration { date, time })
}

/// `DifferenceZonedDateTimeWithRounding`
pub fn between_zoned(
    start: i128,
    end: i128,
    zone: &Zone,
    calendar: Calendar,
    rounding: &Rounding,
) -> Out<InternalDuration> {
    if !rounding.largest.is_date_unit() {
        return between_instants(start, end, rounding);
    }
    let difference = zoned_difference(start, end, zone, calendar, rounding.largest)?;
    if rounding.is_exact() {
        return Ok(difference);
    }
    let origin = Origin { moment: start, shown: zone::local(zone, start), zone: Some(zone), calendar };
    origin.round(difference, end, rounding)
}

/// `DifferenceZonedDateTimeWithTotal`
pub fn total_zoned(start: i128, end: i128, zone: &Zone, calendar: Calendar, unit: Unit) -> Out<f64> {
    if !unit.is_date_unit() {
        return Ok(round::divide(end - start, unit.nanoseconds()));
    }
    let difference = zoned_difference(start, end, zone, calendar, unit)?;
    let origin = Origin { moment: start, shown: zone::local(zone, start), zone: Some(zone), calendar };
    origin.total(difference, end, unit)
}

/// `DifferenceZonedDateTime`
fn zoned_difference(
    start: i128,
    end: i128,
    zone: &Zone,
    calendar: Calendar,
    largest: Unit,
) -> Out<InternalDuration> {
    let (first, last) = (zone::local(zone, start), zone::local(zone, end));
    if first.date == last.date {
        return Ok(InternalDuration::from_time(end - start));
    }
    let sign = if end < start { 1 } else { -1 };
    let mut correction = i64::from(i64::signum(last.time.0 - first.time.0) == sign);
    loop {
        // The last day on which the clocks show the same as at the start, before the end.
        let date = last.date.plus_days(correction * sign)?;
        let moment = zone::moment(zone, date.at(first.time), Disambiguation::Compatible)?;
        let time = end - moment;
        if time.signum() as i64 != sign || correction == 2 {
            let date = calendar.until(first.date, date, largest.or_larger(Unit::Day));
            return Ok(InternalDuration { date, time });
        }
        correction += 1;
    }
}

/// A result of rounding, and the moment it leads to.
struct Nudged {
    duration: InternalDuration,
    moment: i128,
    /// Whether rounding may have filled the next larger unit.
    has_expanded: bool,
}

/// Two multiples of a unit from the origin with the end in between.
struct Window {
    /// The number of units.
    numbers: (i64, i64),
    durations: (DateDuration, DateDuration),
    moments: (i128, i128),
}

impl Window {
    fn contains(&self, moment: i128) -> bool {
        let (start, end) = self.moments;
        (start.min(end)..=start.max(end)).contains(&moment)
    }
}

impl Origin<'_> {
    /// The moment some time after the origin.
    fn plus(&self, duration: DateDuration) -> Out<i128> {
        let date = self.calendar.add(self.shown.date, duration, Overflow::Constrain)?;
        self.moment_at(date)
    }

    /// The moment on a date when the clocks show the same as at the origin.
    fn moment_at(&self, date: IsoDate) -> Out<i128> {
        let shown = date.at(self.shown.time);
        match self.zone {
            Some(zone) => zone::moment(zone, shown, Disambiguation::Compatible),
            None => Ok(shown.epoch()),
        }
    }

    /// `RoundRelativeDuration`
    fn round(&self, duration: InternalDuration, end: i128, rounding: &Rounding) -> Out<InternalDuration> {
        let sign = if duration.sign() < 0 { -1 } else { 1 };
        let smallest = rounding.smallest;
        let nudged = if smallest.is_calendar_unit() || (self.zone.is_some() && smallest == Unit::Day) {
            self.nudge_to_calendar_unit(sign, duration, end, rounding)?
        } else if let Some(zone) = self.zone {
            self.nudge_to_zoned_time(sign, duration, zone, rounding)?
        } else {
            nudge_to_day_or_time(duration, end, rounding)?
        };
        if nudged.has_expanded && smallest != Unit::Week {
            return self.bubble(sign, nudged, rounding.largest, smallest.or_larger(Unit::Day));
        }
        Ok(nudged.duration)
    }

    /// `TotalRelativeDuration`
    fn total(&self, duration: InternalDuration, end: i128, unit: Unit) -> Out<f64> {
        if unit.is_calendar_unit() || (self.zone.is_some() && unit == Unit::Day) {
            let sign = if duration.sign() < 0 { -1 } else { 1 };
            let (window, _) = self.window_around(sign, duration, end, 1, unit)?;
            let (start, stop) = window.moments;
            let whole = i128::from(window.numbers.0) * (stop - start);
            return Ok(round::divide(whole + (end - start) * i128::from(sign), stop - start));
        }
        let time = duration.time + i128::from(duration.date.days) * DAY;
        Ok(round::divide(time, unit.nanoseconds()))
    }

    /// `ComputeNudgeWindow`
    fn window(
        &self,
        sign: i64,
        duration: InternalDuration,
        increment: i64,
        unit: Unit,
        is_shifted: bool,
    ) -> Out<Window> {
        let date = duration.date;
        let whole = |number: i64| number / increment * increment;
        let shift = if is_shifted { increment * sign } else { 0 };
        let step = increment * sign;
        let (first, make): (i64, fn(DateDuration, i64) -> DateDuration) = match unit {
            Unit::Year => {
                (whole(date.years) + shift, |_, years| DateDuration { years, ..Default::default() })
            }
            Unit::Month => (whole(date.months) + shift, |date, months| DateDuration {
                months,
                weeks: 0,
                days: 0,
                ..date
            }),
            Unit::Week => {
                let months = DateDuration { weeks: 0, days: 0, ..date };
                self.calendar.add(self.shown.date, months, Overflow::Constrain)?.plus_days(date.days)?;
                (whole(date.weeks + date.days / 7), |date, weeks| DateDuration { weeks, days: 0, ..date })
            }
            _ => (whole(date.days), |date, days| DateDuration { days, ..date }),
        };
        let durations = (make(date, first).check()?, make(date, first + step).check()?);
        let start = if durations.0.sign() == 0 { self.moment } else { self.plus(durations.0)? };
        let moments = (start, self.plus(durations.1)?);
        Ok(Window { numbers: (first, first + step), durations, moments })
    }

    /// The window with the end in it, and whether that is a later one than expected.
    fn window_around(
        &self,
        sign: i64,
        duration: InternalDuration,
        end: i128,
        increment: i64,
        unit: Unit,
    ) -> Out<(Window, bool)> {
        let window = self.window(sign, duration, increment, unit, false)?;
        if window.contains(end) {
            return Ok((window, false));
        }
        Ok((self.window(sign, duration, increment, unit, true)?, true))
    }

    /// `NudgeToCalendarUnit`
    fn nudge_to_calendar_unit(
        &self,
        sign: i64,
        duration: InternalDuration,
        end: i128,
        rounding: &Rounding,
    ) -> Out<Nudged> {
        let increment = rounding.increment as i64;
        let (window, is_later) = self.window_around(sign, duration, end, increment, rounding.smallest)?;
        let (start, stop) = window.moments;
        let (progress, length) = ((end - start).abs(), (stop - start).abs());
        let is_odd = window.numbers.0 / increment % 2 != 0;
        let is_stop = progress != 0
            && (progress == length
                || round::is_away_from_zero(rounding.mode, sign < 0, (progress * 2).cmp(&length), is_odd));
        let (date, moment) = if is_stop { (window.durations.1, stop) } else { (window.durations.0, start) };
        Ok(Nudged { duration: InternalDuration::from_date(date), moment, has_expanded: is_stop || is_later })
    }

    /// `NudgeToZonedTime`
    fn nudge_to_zoned_time(
        &self,
        sign: i64,
        duration: InternalDuration,
        zone: &Zone,
        rounding: &Rounding,
    ) -> Out<Nudged> {
        let start_date = self.calendar.add(self.shown.date, duration.date, Overflow::Constrain)?;
        let end_date = start_date.plus_days(sign)?;
        debug_assert!(self.zone.is_some_and(|own| zone::is_same(own, zone)));
        let (start, end) = (self.moment_at(start_date)?, self.moment_at(end_date)?);
        let mut time = rounding.time(duration.time)?;
        let beyond_day = time - (end - start);
        // The day may be shorter or longer than others.
        let has_expanded = beyond_day.signum() as i64 != -sign;
        let mut date = duration.date;
        if has_expanded {
            date.days += sign;
            time = rounding.time(beyond_day)?;
        }
        Ok(Nudged {
            duration: InternalDuration { date, time },
            moment: time + if has_expanded { end } else { start },
            has_expanded,
        })
    }

    /// `BubbleRelativeDuration`: turns a full unit into one of the next larger unit.
    fn bubble(&self, sign: i64, nudged: Nudged, largest: Unit, smallest: Unit) -> Out<InternalDuration> {
        let mut duration = nudged.duration;
        for unit in [Unit::Week, Unit::Month, Unit::Year] {
            if unit >= smallest || unit < largest || (unit == Unit::Week && largest != Unit::Week) {
                continue;
            }
            let date = duration.date;
            let next = match unit {
                Unit::Year => DateDuration { years: date.years + sign, ..Default::default() },
                Unit::Month => DateDuration { months: date.months + sign, weeks: 0, days: 0, ..date },
                _ => DateDuration { weeks: date.weeks + sign, days: 0, ..date },
            };
            let moment = self.plus(next.check()?)?;
            if (nudged.moment - moment).signum() as i64 == -sign {
                break;
            }
            duration = InternalDuration::from_date(next);
        }
        Ok(duration)
    }
}

/// `NudgeToDayOrTime`
fn nudge_to_day_or_time(duration: InternalDuration, end: i128, rounding: &Rounding) -> Out<Nudged> {
    let time = duration.time + i128::from(duration.date.days) * DAY;
    let rounded = rounding.time(time)?;
    let (days, rounded_days) = (time / DAY, rounded / DAY);
    let mut date = DateDuration { days: 0, ..duration.date };
    let mut rest = rounded;
    if rounding.largest.is_date_unit() {
        date.days = i64::try_from(rounded_days).map_err(|_| OUT_OF_RANGE)?;
        rest -= rounded_days * DAY;
    }
    Ok(Nudged {
        duration: InternalDuration { date, time: rest },
        moment: end + rounded - time,
        has_expanded: (rounded_days - days).signum() == time.signum(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rounding(largest: Unit, smallest: Unit, increment: i128, mode: RoundingMode) -> Rounding {
        Rounding { largest, smallest, increment, mode }
    }

    fn date(year: i32, month: u8, day: u8) -> IsoDate {
        IsoDate::new(year, month, day)
    }

    #[test]
    fn rounding_fills_larger_units() {
        let between = |start, end, rounding: Rounding| {
            between_dates(start, end, Calendar::Iso, &rounding).unwrap().date
        };
        let expand = RoundingMode::Expand;
        let found =
            between(date(2023, 1, 15), date(2023, 12, 20), rounding(Unit::Year, Unit::Month, 1, expand));
        assert_eq!(found, DateDuration { years: 1, ..Default::default() });
        let found =
            between(date(2023, 1, 15), date(2023, 12, 20), rounding(Unit::Month, Unit::Month, 5, expand));
        assert_eq!(found, DateDuration { months: 15, ..Default::default() });
        let even = RoundingMode::HalfEven;
        let found = between(date(2024, 1, 1), date(2024, 1, 22), rounding(Unit::Week, Unit::Week, 2, even));
        assert_eq!(found, DateDuration { weeks: 4, ..Default::default() });
    }

    #[test]
    fn days_can_have_other_lengths() {
        let zone = Zone::parse("Europe/Berlin").unwrap();
        let noon =
            |day| zone::moment(&zone, date(2024, 3, day).at(Time::NOON), Disambiguation::Reject).unwrap();
        // The clocks were set forward on the 31st.
        let (start, end) = (noon(30), noon(31));
        assert_eq!(end - start, 23 * Unit::Hour.nanoseconds());
        let exact = rounding(Unit::Day, Unit::Nanosecond, 1, RoundingMode::Trunc);
        let found = between_zoned(start, end, &zone, Calendar::Iso, &exact).unwrap();
        assert_eq!(found.date.days, 1);
        assert_eq!(total_zoned(start, end, &zone, Calendar::Iso, Unit::Day), Ok(1.0));
        assert_eq!(total_zoned(start, end, &zone, Calendar::Iso, Unit::Hour), Ok(23.0));
        let day = InternalDuration::from_date(DateDuration { days: 1, ..Default::default() });
        assert_eq!(add_to_zoned(start, &zone, Calendar::Iso, day, Overflow::Reject), Ok(end));
    }
}
