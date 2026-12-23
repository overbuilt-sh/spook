//! Ranges of moments, which say what both ends share only once.
//!
//! Which pattern to use depends on the largest field in which the ends
//! differ. If there is none for it, both ends are written in full.

use std::collections::BTreeMap;

use super::calendar::Moment;
use super::date::{DateTimeFormat, set_hour_letter};
use super::number::{Part, Source};
use super::pattern::{Item, Kind, Skeleton, join, kind_of, parse};

/// Fields by their size, the largest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Difference {
    Era,
    Year,
    Month,
    Day,
    HalfDay,
    Hour,
    Minute,
    Second,
    Fraction,
}

const DIFFERENCES: [Difference; 9] = [
    Difference::Era,
    Difference::Year,
    Difference::Month,
    Difference::Day,
    Difference::HalfDay,
    Difference::Hour,
    Difference::Minute,
    Difference::Second,
    Difference::Fraction,
];

#[derive(Debug)]
pub struct Ranges {
    patterns: BTreeMap<Difference, Pattern>,
    /// What to put between ends that are written in full.
    fallback: String,
}

#[derive(Debug)]
enum Pattern {
    /// A pattern with the fields of both ends, and the position where the second begins.
    Shared(Vec<Item>, usize),
    /// A pattern for each of the ends.
    Full(Vec<Item>),
}

impl Ranges {
    pub fn new(format: &DateTimeFormat) -> Self {
        let mut skeleton = Skeleton::of(&format.pattern);
        let entries = format.section.all("interval/");
        let fallback = entries.get("intervalFormatFallback").copied().unwrap_or("{0} – {1}");
        let mut ranges = Self { patterns: BTreeMap::new(), fallback: fallback.to_owned() };
        if format.setup.calendar == "iso8601" {
            return ranges;
        }
        let finder = Finder::new(&entries);
        let (date, time) = (skeleton.half(false), skeleton.half(true));
        if time.is_empty() {
            let patterns = finder.date_patterns(&date).into_iter();
            ranges.patterns = patterns.map(|(difference, pattern)| (difference, split(pattern))).collect();
            return ranges;
        }

        let letter = format.setup.hour_cycle.letter();
        let full = |skeleton: &Skeleton| {
            let mut pattern = format.patterns.best(skeleton);
            set_hour_letter(&mut pattern, letter);
            Pattern::Full(pattern)
        };
        let mut patterns = finder.time_patterns(&time);
        // Clocks alone do not say on which day they are.
        if date.is_empty() || !patterns.is_empty() {
            for (field, difference) in [
                ('d', Difference::Day),
                ('M', Difference::Month),
                ('y', Difference::Year),
                ('G', Difference::Era),
            ] {
                if date.is_empty() && field == 'd' {
                    skeleton.set('y', 1);
                    skeleton.set('M', 1);
                    skeleton.set('d', 1);
                    ranges.patterns.insert(difference, full(&skeleton));
                } else if date.is_empty() || kind_of(field).is_some_and(|kind| !skeleton.has(kind)) {
                    skeleton.set(field, 1);
                    ranges.patterns.insert(difference, full(&skeleton));
                }
            }
        }
        if !date.is_empty() {
            // On the same day, the date needs to be said only once.
            let date = format.patterns.best(&date);
            let time = format.patterns.best(&time);
            let both = join(&ranges.fallback, &[&time, &time]);
            for difference in DIFFERENCES.into_iter().filter(|d| *d > Difference::Day) {
                if !is_hidden(&format.pattern, difference) {
                    patterns.entry(difference).or_insert_with(|| both.clone());
                }
            }
            let wanted = Skeleton::of(&format.pattern);
            for pattern in patterns.values_mut() {
                *pattern = format.patterns.join_range(&wanted, &date, pattern);
            }
        }
        for (difference, mut pattern) in patterns {
            set_hour_letter(&mut pattern, letter);
            ranges.patterns.insert(difference, split(pattern));
        }
        ranges
    }

    /// Writes the range between two times.
    pub fn format(&self, format: &DateTimeFormat, start: f64, end: f64) -> Vec<(Part, Source)> {
        let (a, b) = (format.moment(start), format.moment(end));
        let difference = find_difference(format, &a, &b);
        let pattern = difference.and_then(|difference| self.patterns.get(&difference));
        match (difference, pattern) {
            (Some(_), Some(Pattern::Shared(pattern, second))) => {
                shared_range(format, pattern, *second, &a, &b)
            }
            (Some(_), Some(Pattern::Full(pattern))) => self.full(format, pattern, &a, &b),
            (Some(difference), None) if !is_hidden(&format.pattern, difference) => {
                self.full(format, &format.pattern, &a, &b)
            }
            _ => tagged(format.fill(&format.pattern, &a), Source::Shared).collect(),
        }
    }

    /// Writes both ends with all fields.
    fn full(&self, format: &DateTimeFormat, pattern: &[Item], a: &Moment, b: &Moment) -> Vec<(Part, Source)> {
        let mut out = Vec::new();
        let mut rest = self.fallback.as_str();
        let literal = |text: &str| (!text.is_empty()).then(|| (Part::new("literal", text), Source::Shared));
        while let Some((before, after)) = rest.split_once('{') {
            out.extend(literal(before));
            let (moment, source) = if after.starts_with('0') { (a, Source::Start) } else { (b, Source::End) };
            out.extend(tagged(format.fill(pattern, moment), source));
            rest = after.split_once('}').map_or("", |(_, rest)| rest);
        }
        out.extend(literal(rest));
        out
    }
}

fn tagged(parts: Vec<Part>, source: Source) -> impl Iterator<Item = (Part, Source)> {
    parts.into_iter().map(move |part| (part, source))
}

/// Finds where the second end begins in a pattern: at the first field that was there before.
fn split(pattern: Vec<Item>) -> Pattern {
    let mut seen = Vec::new();
    let second = pattern.iter().position(|item| match item {
        Item::Field(c, _) => {
            let kind = kind_of(*c);
            let is_repeated = seen.contains(&kind);
            seen.push(kind);
            is_repeated
        }
        Item::Literal(_) => false,
    });
    let second = second.unwrap_or(pattern.len());
    Pattern::Shared(pattern, second)
}

/// Writes a pattern with fields of both ends. Fields that are there once belong to both.
fn shared_range(
    format: &DateTimeFormat,
    pattern: &[Item],
    second: usize,
    a: &Moment,
    b: &Moment,
) -> Vec<(Part, Source)> {
    let (first_half, second_half) = pattern.split_at(second);
    let mut out: Vec<(Part, Source)> = Vec::new();
    for (half, other, moment, source) in
        [(first_half, second_half, a, Source::Start), (second_half, first_half, b, Source::End)]
    {
        let has = |items: &[Item], c: char| {
            items.iter().any(|item| matches!(item, Item::Field(other, _) if kind_of(*other) == kind_of(c)))
        };
        let is_own = |item: &Item| matches!(item, Item::Field(c, _) if has(other, *c));
        let from = half.iter().position(is_own).unwrap_or(half.len());
        let to = half.iter().rposition(is_own).map_or(from, |last| last + 1);
        let spans =
            [(&half[..from], Source::Shared), (&half[from..to], source), (&half[to..], Source::Shared)];
        for (items, source) in spans {
            for (part, source) in tagged(format.fill(items, moment), source) {
                match out.last_mut() {
                    Some((last, s)) if last.kind == "literal" && part.kind == "literal" && *s == source => {
                        last.text += &part.text;
                    }
                    _ => out.push((part, source)),
                }
            }
        }
    }
    out
}

fn find_difference(format: &DateTimeFormat, a: &Moment, b: &Moment) -> Option<Difference> {
    let digits = Skeleton::of(&format.pattern).get(Kind::Fraction).map_or(3, |(_, length)| length);
    let fraction = |m: &Moment| m.millisecond / 10_u16.pow(3_u32.saturating_sub(digits as u32));
    let has_periods = format.pattern.iter().any(|item| matches!(item, Item::Field('B', _)));
    let period = |m: &Moment| if has_periods { format.day_period_key(m) } else { None };
    let is_different = |difference| match difference {
        Difference::Era => a.era != b.era,
        Difference::Year => (a.year, a.related_year) != (b.year, b.related_year),
        Difference::Month => (a.month, a.month_key) != (b.month, b.month_key),
        Difference::Day => a.day != b.day,
        Difference::HalfDay => a.hour / 12 != b.hour / 12 || period(a) != period(b),
        Difference::Hour => a.hour != b.hour,
        Difference::Minute => a.minute != b.minute,
        Difference::Second => a.second != b.second,
        Difference::Fraction => fraction(a) != fraction(b),
    };
    DIFFERENCES.into_iter().find(|difference| is_different(*difference))
}

/// Whether a pattern has no field as small as a difference.
fn is_hidden(pattern: &[Item], difference: Difference) -> bool {
    let shown = pattern.iter().filter_map(|item| match item {
        Item::Field(c, _) => kind_of(*c),
        Item::Literal(_) => None,
    });
    let smallest = shown.filter_map(|kind| match kind {
        Kind::Era => Some(Difference::Era),
        Kind::Year => Some(Difference::Year),
        Kind::Month => Some(Difference::Month),
        Kind::WeekDay | Kind::Day => Some(Difference::Day),
        Kind::DayPeriod => Some(Difference::HalfDay),
        Kind::Hour => Some(Difference::Hour),
        Kind::Minute => Some(Difference::Minute),
        Kind::Second => Some(Difference::Second),
        Kind::Fraction => Some(Difference::Fraction),
        Kind::Zone => None,
    });
    smallest.max().is_none_or(|smallest| smallest < difference)
}

/// The letters of a skeleton and how often each is repeated.
type Widths = BTreeMap<char, usize>;

/// How well a skeleton with patterns fits another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Exact,
    /// The fields are the same, some are longer or shorter.
    Length,
    /// There are other fields.
    None,
}

/// Looks for patterns by skeleton and difference.
struct Finder<'a> {
    entries: &'a BTreeMap<&'a str, &'a str>,
    skeletons: Vec<(&'a str, Widths)>,
}

impl<'a> Finder<'a> {
    fn new(entries: &'a BTreeMap<&'a str, &'a str>) -> Self {
        let mut names: Vec<&str> = entries.keys().filter_map(|key| Some(key.rsplit_once('/')?.0)).collect();
        names.dedup();
        let widths = |name: &str| {
            let fields = parse(name).into_iter().filter_map(|item| match item {
                Item::Field(c, length) => Some((c, length)),
                Item::Literal(_) => None,
            });
            fields.collect()
        };
        Self { entries, skeletons: names.into_iter().map(|name| (name, widths(name))).collect() }
    }

    /// Finds the skeleton closest to the wanted one.
    fn best(&self, wanted: &Widths) -> (&'a str, &Widths, Fit) {
        const EMPTY: &Widths = &Widths::new();
        let mut best = ("", EMPTY, Fit::None);
        let mut best_distance = usize::MAX;
        for (name, widths) in &self.skeletons {
            let mut fit = Fit::Exact;
            let mut distance = 0;
            for c in wanted.keys().chain(widths.keys().filter(|c| !wanted.contains_key(c))) {
                match (wanted.get(c), widths.get(c)) {
                    (Some(a), Some(b)) if a == b => {}
                    (Some(a), Some(b)) => {
                        // Names and numbers of months have little in common.
                        distance += if *c == 'M' && (*a > 2) != (*b > 2) { 0x100 } else { a.abs_diff(*b) };
                        fit = if fit == Fit::None { fit } else { Fit::Length };
                    }
                    _ => {
                        distance += 0x1000;
                        fit = Fit::None;
                    }
                }
            }
            if distance < best_distance {
                best_distance = distance;
                best = (name, widths, fit);
            }
        }
        best
    }

    fn get(&self, skeleton: &str, letter: char) -> Option<&'a str> {
        self.entries.get(format!("{skeleton}/{letter}").as_str()).copied()
    }

    fn date_patterns(&self, date: &Skeleton) -> BTreeMap<Difference, Vec<Item>> {
        let mut out = BTreeMap::new();
        let mut wanted: Widths = date.fields().map(|(c, length)| normal(c, length)).collect();
        let (mut name, mut widths, fit) = self.best(&wanted);
        if fit == Fit::None {
            return out;
        }
        let fields = [
            ('d', Difference::Day),
            ('M', Difference::Month),
            ('y', Difference::Year),
            ('G', Difference::Era),
        ];
        for (letter, difference) in fields {
            let mut found = self.get(name, letter);
            let is_smaller = wanted.keys().all(|c| {
                let sizes = ['G', 'y', 'M', 'E', 'd'];
                let size = |letter: &char| sizes.iter().position(|c| c == letter);
                size(c) < size(&letter)
            });
            if found.is_none() && !is_smaller && !wanted.contains_key(&letter) {
                // Months in different years need the year, for instance.
                let mut extended = wanted.clone();
                extended.insert(letter, 1);
                let (new_name, new_widths, fit) = self.best(&extended);
                if fit != Fit::None {
                    found = self.get(new_name, letter);
                    if found.is_some() {
                        (wanted, name, widths) = (extended, new_name, new_widths);
                    }
                }
            }
            if let Some(pattern) = found {
                out.insert(difference, adjust(pattern, &wanted, widths));
            }
        }
        out
    }

    fn time_patterns(&self, time: &Skeleton) -> BTreeMap<Difference, Vec<Item>> {
        let mut out = BTreeMap::new();
        let mut zone = None;
        let mut wanted = Widths::new();
        for (c, length) in time.fields() {
            match c {
                'a' | 'b' => {}
                'z' | 'O' | 'v' => {
                    zone = Some((c, length));
                    wanted.insert('v', 1);
                }
                _ => {
                    let (letter, length) = normal(c, length);
                    wanted.insert(letter, length);
                }
            }
        }
        let (name, widths, fit) = self.best(&wanted);
        if fit == Fit::None {
            return out;
        }
        let half = self.get(name, 'a').or_else(|| self.get(name, 'B'));
        let hour = self.get(name, 'h').or_else(|| self.get(name, 'H'));
        let found = [
            (Difference::HalfDay, half.or(hour)),
            (Difference::Hour, hour),
            (Difference::Minute, self.get(name, 'm')),
        ];
        for (difference, pattern) in found {
            let Some(pattern) = pattern else { continue };
            let mut items = adjust(pattern, &wanted, widths);
            for item in &mut items {
                if let (Item::Field(c @ 'v', length), Some(zone)) = (item, zone) {
                    (*c, *length) = zone;
                }
            }
            out.insert(difference, items);
        }
        out
    }
}

/// A field as the skeletons of ranges have it.
fn normal(c: char, length: usize) -> (char, usize) {
    match c {
        'M' | 'L' => ('M', if length < 3 { 1 } else { length }),
        'E' | 'c' | 'e' => ('E', if length < 4 { 1 } else { length }),
        'G' | 'B' => (c, if length < 4 { 1 } else { length }),
        'y' => ('y', length.min(2)),
        'K' => ('h', 1),
        'k' => ('H', 1),
        _ => (c, 1),
    }
}

/// Makes fields longer if they are in the wanted skeleton.
fn adjust(pattern: &str, wanted: &Widths, widths: &Widths) -> Vec<Item> {
    let mut items = parse(pattern);
    for item in &mut items {
        let Item::Field(c, length) = item else { continue };
        let (letter, _) = normal(*c, 1);
        let (Some(wanted), Some(own)) = (wanted.get(&letter), widths.get(&letter)) else { continue };
        // One letter and three mean the same for these.
        let is_usual = own == length || (matches!(letter, 'E' | 'G' | 'B') && *own < 4 && *length < 4);
        if is_usual && wanted > length {
            *length = *wanted;
        }
    }
    items
}
