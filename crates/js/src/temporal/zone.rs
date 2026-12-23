//! From the clocks of a time zone to moments and back.

use super::iso::{IsoDate, IsoDateTime, Time, check_instant};
use super::{Direction, Disambiguation, Fault, OffsetChoice, Out, round};
use crate::intl::zone::Zone;
use round::RoundingMode;

const SECOND: i128 = 1_000_000_000;
const MINUTE: i128 = 60 * SECOND;

/// Nanoseconds ahead of UTC at a time.
pub fn offset(zone: &Zone, time: i128) -> i128 {
    i128::from(zone.offset_at(time.div_euclid(SECOND) as i64).seconds) * SECOND
}

/// What the clocks show at a time in range.
pub fn local(zone: &Zone, time: i128) -> IsoDateTime {
    let shown = IsoDateTime::from_epoch(time + offset(zone, time));
    shown.unwrap_or(IsoDate::new(1970, 1, 1).at(Time::MIDNIGHT))
}

/// `TimeZoneEquals`
pub fn is_same(one: &Zone, two: &Zone) -> bool {
    match (one, two) {
        (Zone::Named(one, _), Zone::Named(two, _)) => one.primary == two.primary,
        (Zone::Fixed(one), Zone::Fixed(two)) => one == two,
        _ => false,
    }
}

/// The next change of the offset after a time, or the last one before it.
pub fn transition(zone: &Zone, time: i128, direction: Direction) -> Option<i128> {
    let Zone::Named(_, rules) = zone else { return None };
    let found = match direction {
        Direction::Next => rules.next_change(time.div_euclid(SECOND) as i64),
        // Any change in the second before a moment within a second counts.
        Direction::Previous => rules.previous_change((time + SECOND - 1).div_euclid(SECOND) as i64),
    };
    check_instant(i128::from(found?) * SECOND).ok()
}

/// The moments when the clocks show something.
enum Possible {
    /// Clocks can show the same twice, before and after they are set back.
    Times(Vec<i128>),
    /// They skip it. This has the time of the change, and the offsets before and after it.
    Skipped { change: i128, before: i128, after: i128 },
}

/// `GetPossibleEpochNanoseconds`
fn possible(zone: &Zone, shown: IsoDateTime) -> Out<Possible> {
    let shown = shown.epoch();
    let Zone::Named(_, rules) = zone else {
        return Ok(Possible::Times(vec![check_instant(shown - offset(zone, 0))?]));
    };
    // Offsets are less than a day, so only changes within a day matter.
    let second = shown.div_euclid(SECOND) as i64;
    let (mut from, end) = (second - 86_400, second + 86_400);
    let mut times = Vec::new();
    let mut skipped = None;
    loop {
        let offset = i128::from(rules.at(from).seconds) * SECOND;
        let next = rules.next_change(from).filter(|next| *next <= end);
        let time = shown - offset;
        let next_time = next.map(|next| i128::from(next) * SECOND);
        if time >= i128::from(from) * SECOND && next_time.is_none_or(|next| time < next) {
            times.push(check_instant(time)?);
        }
        let (Some(next), Some(change)) = (next, next_time) else { break };
        let after = i128::from(rules.at(next).seconds) * SECOND;
        if change + offset <= shown && shown < change + after {
            skipped = Some(Possible::Skipped { change, before: offset, after });
        }
        from = next;
    }
    match skipped {
        Some(skipped) if times.is_empty() => Ok(skipped),
        _ => Ok(Possible::Times(times)),
    }
}

/// `GetEpochNanosecondsFor`
pub fn moment(zone: &Zone, shown: IsoDateTime, choice: Disambiguation) -> Out<i128> {
    choose(possible(zone, shown)?, shown, choice)
}

/// `DisambiguatePossibleEpochNanoseconds`
fn choose(possible: Possible, shown: IsoDateTime, choice: Disambiguation) -> Out<i128> {
    let is_earlier = match (&possible, choice) {
        (Possible::Times(times), _) if times.len() == 1 => true,
        (_, Disambiguation::Reject) => {
            return Err(Fault::Range("The clocks show this time twice or not at all"));
        }
        (_, Disambiguation::Earlier) => true,
        (_, Disambiguation::Later) => false,
        (Possible::Times(_), Disambiguation::Compatible) => true,
        (Possible::Skipped { .. }, Disambiguation::Compatible) => false,
    };
    let time = match possible {
        Possible::Times(times) => if is_earlier { times.first() } else { times.last() }.copied(),
        Possible::Skipped { before, after, .. } => {
            Some(shown.epoch() - if is_earlier { after } else { before })
        }
    };
    check_instant(time.ok_or(super::OUT_OF_RANGE)?)
}

/// `GetStartOfDay`
pub fn start_of_day(zone: &Zone, date: IsoDate) -> Out<i128> {
    let midnight = date.at(Time::MIDNIGHT);
    match possible(zone, midnight)? {
        Possible::Skipped { change, .. } => check_instant(change),
        times => choose(times, midnight, Disambiguation::Earlier),
    }
}

/// What a text or object says about the offset from UTC.
#[derive(Clone, Copy, Debug)]
pub enum GivenOffset {
    None,
    /// The time is in UTC.
    Exact,
    Nanoseconds {
        offset: i64,
        /// Whether an offset in minutes may stand for one with seconds.
        is_rounded: bool,
    },
}

/// `InterpretISODateTimeOffset`. Without a time, this is the start of the day.
pub fn interpret(
    zone: &Zone,
    date: IsoDate,
    time: Option<Time>,
    given: GivenOffset,
    disambiguation: Disambiguation,
    choice: OffsetChoice,
) -> Out<i128> {
    let Some(time) = time else { return start_of_day(zone, date) };
    let shown = date.at(time);
    let (offset, is_rounded) = match given {
        GivenOffset::None => return moment(zone, shown, disambiguation),
        GivenOffset::Exact => return check_instant(shown.epoch()),
        GivenOffset::Nanoseconds { offset, is_rounded } => (i128::from(offset), is_rounded),
    };
    match choice {
        OffsetChoice::Ignore => return moment(zone, shown, disambiguation),
        OffsetChoice::Use => return check_instant(shown.epoch() - offset),
        OffsetChoice::Prefer | OffsetChoice::Reject => {}
    }
    if date.days().abs() > 100_000_000 {
        return Err(super::OUT_OF_RANGE);
    }
    let possible = possible(zone, shown)?;
    if let Possible::Times(times) = &possible {
        let fits = |time: &&i128| {
            let actual = shown.epoch() - **time;
            actual == offset
                || (is_rounded && round::to_multiple(actual, MINUTE, RoundingMode::HalfExpand) == offset)
        };
        if let Some(time) = times.iter().find(fits) {
            return Ok(*time);
        }
    }
    if choice == OffsetChoice::Reject {
        return Err(Fault::Range("The time zone does not have this offset at that time"));
    }
    choose(possible, shown, disambiguation)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(zone: &str, date: (i32, u8, u8), hour: i64, choice: Disambiguation) -> Option<i128> {
        let zone = Zone::parse(zone).unwrap();
        let time = IsoDate::new(date.0, date.1, date.2).at(Time::new([hour, 30, 0, 0, 0, 0]));
        moment(&zone, time, choice).ok().map(|time| time / SECOND)
    }

    #[test]
    fn clocks_skip_and_repeat_times() {
        let berlin = |date, hour| {
            let choices = [Disambiguation::Earlier, Disambiguation::Later, Disambiguation::Compatible];
            choices.map(|choice| seconds("Europe/Berlin", date, hour, choice).unwrap())
        };
        assert_eq!(berlin((2024, 3, 31), 2), [1_711_845_000, 1_711_848_600, 1_711_848_600]);
        assert_eq!(berlin((2024, 10, 27), 2), [1_729_989_000, 1_729_992_600, 1_729_989_000]);
        assert_eq!(berlin((2024, 6, 1), 2), [1_717_201_800; 3]);
        let rejected = |date, hour| seconds("Europe/Berlin", date, hour, Disambiguation::Reject);
        assert_eq!(rejected((2024, 3, 31), 2), None);
        assert_eq!(rejected((2024, 10, 27), 2), None);
        assert_eq!(rejected((2024, 6, 1), 2), Some(1_717_201_800));
    }

    #[test]
    fn days_can_start_late_or_never() {
        let start = |zone, date: (i32, u8, u8)| {
            let zone = Zone::parse(zone).unwrap();
            let start = start_of_day(&zone, IsoDate::new(date.0, date.1, date.2)).unwrap();
            local(&zone, start)
        };
        let hour = |hour| Time::new([hour, 0, 0, 0, 0, 0]);
        assert_eq!(start("America/Sao_Paulo", (2018, 11, 4)), IsoDate::new(2018, 11, 4).at(hour(1)));
        // Samoa went from one side of the date line to the other.
        assert_eq!(start("Pacific/Apia", (2011, 12, 30)), IsoDate::new(2011, 12, 31).at(hour(0)));
        assert_eq!(start("UTC", (2011, 12, 30)), IsoDate::new(2011, 12, 30).at(hour(0)));
    }
}
