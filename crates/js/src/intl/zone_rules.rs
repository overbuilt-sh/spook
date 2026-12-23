//! When the clocks of a time zone changed: the compiled files of the IANA
//! database, in the format of RFC 9636.

/// What clocks show from some moment on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offset {
    /// Seconds ahead of UTC.
    pub seconds: i32,
    /// Whether this is daylight saving time.
    pub is_daylight: bool,
}

#[derive(Debug)]
pub struct Rules {
    /// Moments in seconds since the Unix epoch, and the offset from then on.
    changes: Vec<(i64, Offset)>,
    first: Offset,
    /// What happens every year after the last change.
    yearly: Option<Yearly>,
}

#[derive(Debug)]
struct Yearly {
    standard: Offset,
    daylight: Option<Daylight>,
}

#[derive(Debug)]
struct Daylight {
    offset: Offset,
    start: Change,
    end: Change,
}

/// A day of the year and the seconds since its midnight.
#[derive(Debug)]
struct Change {
    day: Day,
    time: i64,
}

#[derive(Debug)]
enum Day {
    /// Counted from 1, without 29 February.
    Julian(i64),
    /// Counted from 0.
    Plain(i64),
    /// Month, week and day of the week. Week 5 is the last.
    Week(i64, i64, i64),
}

const DAY: i64 = 86_400;

impl Rules {
    pub fn parse(file: &[u8]) -> Option<Self> {
        let first = Header::parse(file)?;
        // The first half is for readers from before times had 64 bits.
        let rest = file.get(Header::SIZE + first.data_size(4)..)?;
        let header = Header::parse(rest)?;
        let data = rest.get(Header::SIZE..)?;
        let (times, data) = data.split_at_checked(header.times * 8)?;
        let (indices, data) = data.split_at_checked(header.times)?;
        let (types, _) = data.split_at_checked(header.types * 6)?;
        let types: Vec<Offset> = types
            .as_chunks::<6>()
            .0
            .iter()
            .map(|t| Offset { seconds: i32::from_be_bytes([t[0], t[1], t[2], t[3]]), is_daylight: t[4] != 0 })
            .collect();
        let times = times.as_chunks::<8>().0.iter().map(|t| i64::from_be_bytes(*t));
        let changes = times.zip(indices).map(|(time, index)| Some((time, *types.get(usize::from(*index))?)));
        let footer = rest.get(Header::SIZE + header.data_size(8)..)?;
        let footer = std::str::from_utf8(footer).ok()?.trim_matches('\n');
        Some(Self {
            changes: changes.collect::<Option<_>>()?,
            first: *types.first()?,
            yearly: Yearly::parse(footer),
        })
    }

    /// The offset at a time in seconds since the Unix epoch.
    pub fn at(&self, time: i64) -> Offset {
        let next = self.changes.partition_point(|(from, _)| *from <= time);
        match &self.yearly {
            Some(yearly) if next == self.changes.len() => yearly.at(time),
            _ => next.checked_sub(1).map_or(self.first, |last| self.changes[last].1),
        }
    }

    /// The first time after another when the offset changes.
    pub fn next_change(&self, time: i64) -> Option<i64> {
        let from = self.changes.partition_point(|(at, _)| *at <= time);
        let known = self.changes[from..].iter().map(|(at, _)| *at);
        // The rules for all later years start with the last known change.
        let last = self.changes.last().map_or(i64::MIN, |(at, _)| *at);
        let yearly = self.yearly.iter().flat_map(|yearly| yearly.changes_around(time.max(last)));
        known.chain(yearly.filter(|at| *at > time && *at > last)).find(|at| self.is_change(*at))
    }

    /// The last time before another when the offset changed.
    pub fn previous_change(&self, time: i64) -> Option<i64> {
        let last = self.changes.last().map_or(i64::MIN, |(at, _)| *at);
        let mut yearly: Vec<i64> = self
            .yearly
            .iter()
            .flat_map(|yearly| yearly.changes_around(time))
            .filter(|at| *at > last)
            .collect();
        yearly.reverse();
        let known = self.changes.iter().rev().map(|(at, _)| *at);
        yearly.into_iter().chain(known).find(|at| *at < time && self.is_change(*at))
    }

    /// Whether the offset changes, and not just its name.
    fn is_change(&self, time: i64) -> bool {
        self.at(time).seconds != self.at(time - 1).seconds
    }

    /// The offset, if it is and was always the same.
    pub fn fixed(&self) -> Option<i32> {
        let is_fixed =
            self.changes.is_empty() && self.yearly.as_ref().is_none_or(|yearly| yearly.daylight.is_none());
        is_fixed.then_some(self.first.seconds)
    }
}

struct Header {
    /// Counts of the parts of a file that nothing here needs, and of others.
    utc_flags: usize,
    standard_flags: usize,
    leap_seconds: usize,
    times: usize,
    types: usize,
    letters: usize,
}

impl Header {
    const SIZE: usize = 44;

    fn parse(data: &[u8]) -> Option<Self> {
        if !data.starts_with(b"TZif") {
            return None;
        }
        let count = |index: usize| {
            let at = 20 + index * 4;
            Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
        };
        Some(Self {
            utc_flags: count(0)?,
            standard_flags: count(1)?,
            leap_seconds: count(2)?,
            times: count(3)?,
            types: count(4)?,
            letters: count(5)?,
        })
    }

    fn data_size(&self, time_size: usize) -> usize {
        self.times * (time_size + 1)
            + self.types * 6
            + self.letters
            + self.leap_seconds * (time_size + 4)
            + self.standard_flags
            + self.utc_flags
    }
}

impl Yearly {
    /// Reads the value of a `TZ` variable, such as "CET-1CEST,M3.5.0,M10.5.0/3".
    fn parse(text: &str) -> Option<Self> {
        let mut text = Reader(text);
        text.name()?;
        let standard = Offset { seconds: -i32::try_from(text.time()?).ok()?, is_daylight: false };
        if text.0.is_empty() {
            return Some(Self { standard, daylight: None });
        }
        text.name()?;
        let seconds = if text.0.starts_with(',') {
            standard.seconds + 3600
        } else {
            -i32::try_from(text.time()?).ok()?
        };
        let start = text.change()?;
        let end = text.change()?;
        Some(Self {
            standard,
            daylight: Some(Daylight { offset: Offset { seconds, is_daylight: true }, start, end }),
        })
    }

    fn at(&self, time: i64) -> Offset {
        let Some(daylight) = &self.daylight else { return self.standard };
        // Clock changes are never close enough to a new year for the offset to matter here.
        let (year, _, _) = date_of((time + i64::from(self.standard.seconds)).div_euclid(DAY));
        let start = daylight.start.in_year(year) - i64::from(self.standard.seconds);
        let end = daylight.end.in_year(year) - i64::from(daylight.offset.seconds);
        let is_daylight =
            if start < end { (start..end).contains(&time) } else { !(end..start).contains(&time) };
        if is_daylight { daylight.offset } else { self.standard }
    }
}

impl Yearly {
    /// The changes in the year of a time and those next to it, in order.
    fn changes_around(&self, time: i64) -> impl Iterator<Item = i64> {
        let year = date_of(time.div_euclid(DAY)).0;
        let mut changes = Vec::new();
        for (year, daylight) in (year - 1..=year + 1).zip(self.daylight.iter().cycle()) {
            changes.push(daylight.start.in_year(year) - i64::from(self.standard.seconds));
            changes.push(daylight.end.in_year(year) - i64::from(daylight.offset.seconds));
        }
        changes.sort_unstable();
        changes.into_iter()
    }
}

impl Change {
    /// Seconds from the Unix epoch on the clock before the change.
    fn in_year(&self, year: i64) -> i64 {
        let new_year = days_until(year, 1, 1);
        let is_leap = days_until(year + 1, 1, 1) - new_year == 366;
        let day = match self.day {
            Day::Julian(day) => new_year + day - 1 + i64::from(is_leap && day >= 60),
            Day::Plain(day) => new_year + day,
            Day::Week(month, week, week_day) => {
                let first = days_until(year, month, 1);
                let next_month = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
                let length = days_until(next_month.0, next_month.1, 1) - first;
                // The epoch was a Thursday.
                let to_week_day = (week_day - (first + 4)).rem_euclid(7);
                let day = to_week_day + (week - 1) * 7;
                first + if day >= length { day - 7 } else { day }
            }
        };
        day * DAY + self.time
    }
}

struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn skip(&mut self, c: char) -> bool {
        self.0.strip_prefix(c).map(|rest| self.0 = rest).is_some()
    }

    fn name(&mut self) -> Option<()> {
        let end = if self.0.starts_with('<') {
            self.0.find('>')? + 1
        } else {
            self.0.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(self.0.len())
        };
        self.0 = &self.0[end..];
        (end > 0).then_some(())
    }

    fn number(&mut self) -> Option<i64> {
        let end = self.0.find(|c: char| !c.is_ascii_digit()).unwrap_or(self.0.len());
        let number = self.0[..end].parse().ok();
        self.0 = &self.0[end..];
        number
    }

    /// Hours, and minutes and seconds if there are any, in seconds.
    fn time(&mut self) -> Option<i64> {
        let is_negative = self.skip('-');
        if !is_negative {
            self.skip('+');
        }
        let mut seconds = self.number()? * 3600;
        for unit in [60, 1] {
            if self.skip(':') {
                seconds += self.number()? * unit;
            }
        }
        Some(if is_negative { -seconds } else { seconds })
    }

    fn change(&mut self) -> Option<Change> {
        self.skip(',').then_some(())?;
        let day = if self.skip('M') {
            let month = self.number()?;
            self.skip('.');
            let week = self.number()?;
            self.skip('.');
            Day::Week(month, week, self.number()?)
        } else if self.skip('J') {
            Day::Julian(self.number()?)
        } else {
            Day::Plain(self.number()?)
        };
        let time = if self.skip('/') { self.time()? } else { 2 * 3600 };
        Some(Change { day, time })
    }
}

/// Days from the Unix epoch to a day in the Gregorian calendar. Months and days count from 1.
pub fn days_until(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so that leap days are at the end of one.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// The year, month and day that is some days after the Unix epoch.
pub fn date_of(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset(zone: &str, time: i64) -> (i32, bool) {
        let rules = Rules::parse(jiff_tzdb::get(zone).unwrap().1).unwrap();
        let offset = rules.at(time);
        (offset.seconds, offset.is_daylight)
    }

    #[test]
    fn offsets_follow_the_rules_of_a_zone() {
        // January and July, long ago, now and far ahead.
        assert_eq!(offset("Europe/Berlin", 1_700_000_000), (3600, false));
        assert_eq!(offset("Europe/Berlin", 1_720_000_000), (7200, true));
        assert_eq!(offset("Europe/Berlin", 4_102_444_800 + 180 * DAY), (7200, true));
        assert_eq!(offset("Europe/Berlin", -3_000_000_000), (3208, false));
        assert_eq!(offset("Australia/Sydney", 1_704_067_200), (39_600, true));
        assert_eq!(offset("Asia/Kolkata", 1_704_067_200), (19_800, false));
        assert_eq!(offset("Europe/Dublin", 1_720_000_000), (3600, true));
        // The clocks in New York change at 7:00 UTC on 10 March 2030.
        let change = days_until(2030, 3, 10) * DAY + 7 * 3600;
        assert_eq!(offset("America/New_York", change - 1), (-18_000, false));
        assert_eq!(offset("America/New_York", change), (-14_400, true));
    }

    #[test]
    fn changes_can_be_found_in_both_directions() {
        let zone = |name| Rules::parse(jiff_tzdb::get(name).unwrap().1).unwrap();
        let (new_york, utc) = (zone("America/New_York"), zone("UTC"));
        assert_eq!(new_york.next_change(1_710_054_000 - 1), Some(1_710_054_000));
        assert_eq!(new_york.next_change(1_710_054_000), Some(1_730_613_600));
        assert_eq!(new_york.previous_change(1_730_613_600), Some(1_710_054_000));
        assert_eq!(new_york.previous_change(-2_717_650_800), None);
        assert_eq!(new_york.next_change(i64::from(i32::MIN) * 100), Some(-2_717_650_800));
        assert_eq!((utc.next_change(0), utc.previous_change(0)), (None, None));
        // Every way through the changes gives the same, also far ahead.
        for name in ["America/New_York", "Africa/Casablanca", "Australia/Lord_Howe", "Europe/Dublin"] {
            let (zone, mut time, mut found) = (zone(name), -4_000_000_000, Vec::new());
            while let Some(next) = zone.next_change(time).filter(|next| *next < 8_000_000_000) {
                found.push(next);
                time = next;
            }
            let mut time = 8_000_000_000;
            while let Some(previous) = zone.previous_change(time) {
                assert_eq!(found.pop(), Some(previous), "{name}");
                time = previous;
            }
            assert!(found.is_empty(), "{name}");
        }
    }

    #[test]
    fn all_files_can_be_read() {
        for name in jiff_tzdb::available() {
            assert!(Rules::parse(jiff_tzdb::get(name).unwrap().1).is_some(), "{name}");
        }
    }

    #[test]
    fn days_and_dates_match() {
        for day in (-10_000_000..10_000_000).step_by(997) {
            let (year, month, date) = date_of(day);
            assert_eq!(days_until(year, month, date), day);
        }
        assert_eq!(date_of(0), (1970, 1, 1));
    }
}
