//! Patterns of dates such as "EEE, d MMM y", and finding the one that shows
//! the wanted fields, from Unicode Technical Standard #35, part 4.
//!
//! A locale has patterns for some skeletons, which are lists of fields such as
//! "yMMMEd". What a script asks for is a skeleton too. If there is no pattern
//! for it, the closest one is adapted, or several are put together.

use std::collections::BTreeMap;

use super::data::Section;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Literal(String),
    /// A letter that stands for a field, and how often it is repeated.
    Field(char, usize),
}

pub fn parse(pattern: &str) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut is_quoted = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        let literal = match c {
            // Two quotes are one that is meant.
            '\'' if chars.peek() == Some(&'\'') => chars.next().unwrap_or(c),
            '\'' => {
                is_quoted = !is_quoted;
                continue;
            }
            c if c.is_ascii_alphabetic() && !is_quoted => {
                match items.last_mut() {
                    Some(Item::Field(last, count)) if *last == c => *count += 1,
                    _ => items.push(Item::Field(c, 1)),
                }
                continue;
            }
            c => c,
        };
        push_literal(&mut items, literal.encode_utf8(&mut [0; 4]));
    }
    items
}

pub fn push_literal(items: &mut Vec<Item>, text: &str) {
    match items.last_mut() {
        _ if text.is_empty() => {}
        Some(Item::Literal(last)) => last.push_str(text),
        _ => items.push(Item::Literal(text.to_owned())),
    }
}

/// Fills in a pattern with places such as "{0}", with quotes around letters.
pub fn join(pattern: &str, parts: &[&[Item]]) -> Vec<Item> {
    let mut out = Vec::new();
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        push_literal(&mut out, &rest[..start].replace('\'', ""));
        let index = rest[start + 1..].chars().next().and_then(|c| c.to_digit(10)).unwrap_or(0);
        for item in parts.get(index as usize).copied().unwrap_or_default() {
            match item {
                Item::Literal(text) => push_literal(&mut out, text),
                field => out.push(field.clone()),
            }
        }
        rest = rest[start..].find('}').map_or("", |end| &rest[start + end + 1..]);
    }
    push_literal(&mut out, &rest.replace('\'', ""));
    out
}

/// The kinds of fields in the order of skeletons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Era,
    Year,
    Month,
    WeekDay,
    Day,
    DayPeriod,
    Hour,
    Minute,
    Second,
    Fraction,
    Zone,
}

const KINDS: usize = Kind::Zone as usize + 1;

/// The kind of a field, and a number that is close to that of similar fields.
/// Numbers above zero are for fields made of digits.
fn classify(c: char, length: usize) -> Option<(Kind, i32)> {
    const DIGITS: i32 = 0x100;
    let digits = |variant: i32| DIGITS + variant * 0x10 + length as i32;
    let text = |variant: i32| {
        let width = match length {
            1..=3 => 3,
            4 => 4,
            5 => 1,
            _ => 2,
        };
        -0x100 - width - variant * 0x10
    };
    Some(match c {
        'G' => (Kind::Era, text(0)),
        'y' => (Kind::Year, digits(0)),
        'r' => (Kind::Year, digits(3)),
        'U' => (Kind::Year, text(0)),
        'M' => (Kind::Month, if length < 3 { digits(0) } else { text(0) }),
        'L' => (Kind::Month, if length < 3 { digits(1) } else { text(1) }),
        'E' => (Kind::WeekDay, text(0)),
        'c' => (Kind::WeekDay, if length < 3 { digits(2) } else { text(2) }),
        'e' => (Kind::WeekDay, if length < 3 { digits(1) } else { text(1) }),
        'd' => (Kind::Day, digits(0)),
        'a' => (Kind::DayPeriod, text(0)),
        'b' => (Kind::DayPeriod, text(1)),
        'B' => (Kind::DayPeriod, text(3)),
        'h' => (Kind::Hour, digits(0)),
        'K' => (Kind::Hour, digits(1)),
        'H' => (Kind::Hour, digits(10)),
        'k' => (Kind::Hour, digits(11)),
        'm' => (Kind::Minute, digits(0)),
        's' => (Kind::Second, digits(0)),
        'S' => (Kind::Fraction, digits(0)),
        'z' => (Kind::Zone, text(0)),
        'O' | 'Z' => (Kind::Zone, text(1)),
        'v' => (Kind::Zone, text(2)),
        _ => return None,
    })
}

pub fn kind_of(c: char) -> Option<Kind> {
    classify(c, 1).map(|(kind, _)| kind)
}

/// Which fields there are and how they look.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skeleton([Option<(char, usize)>; KINDS]);

impl Skeleton {
    pub fn new(fields: impl IntoIterator<Item = (char, usize)>) -> Self {
        let mut skeleton = Self::default();
        for (c, length) in fields {
            if let Some(kind) = kind_of(c) {
                skeleton.0[kind as usize] = Some((c, length));
            }
        }
        // Fractions belong to seconds, and what the hour is decides about parts of the day.
        if skeleton.has(Kind::Fraction) && skeleton.has(Kind::Minute) && !skeleton.has(Kind::Second) {
            skeleton.set('s', 1);
        }
        match skeleton.get(Kind::Hour) {
            Some(('h' | 'K', _)) if !skeleton.has(Kind::DayPeriod) => skeleton.set('a', 1),
            Some(('H' | 'k', _)) => skeleton.0[Kind::DayPeriod as usize] = None,
            _ => {}
        }
        skeleton
    }

    pub fn of(items: &[Item]) -> Self {
        Self::new(items.iter().filter_map(|item| match item {
            Item::Field(c, length) => Some((*c, *length)),
            Item::Literal(_) => None,
        }))
    }

    pub fn get(&self, kind: Kind) -> Option<(char, usize)> {
        self.0[kind as usize]
    }

    pub fn has(&self, kind: Kind) -> bool {
        self.get(kind).is_some()
    }

    pub fn set(&mut self, c: char, length: usize) {
        if let Some(kind) = kind_of(c) {
            self.0[kind as usize] = Some((c, length));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    pub fn fields(&self) -> impl Iterator<Item = (char, usize)> {
        self.0.iter().flatten().copied()
    }

    /// The fields of a date, or those of a time.
    pub fn half(&self, is_time: bool) -> Self {
        let mut half = self.clone();
        let split = Kind::DayPeriod as usize;
        if is_time {
            half.0[..split].fill(None)
        } else {
            half.0[split..].fill(None)
        }
        half
    }

    fn class(&self, kind: usize) -> i32 {
        self.0[kind].and_then(|(c, length)| classify(c, length)).map_or(0, |(_, class)| class)
    }
}

#[derive(Debug)]
struct Entry {
    skeleton: Skeleton,
    pattern: Vec<Item>,
    /// Whether the skeleton comes with the pattern and is not made from it.
    is_specified: bool,
}

/// All patterns of a calendar in a locale.
#[derive(Debug)]
pub struct Patterns {
    entries: Vec<Entry>,
    append: BTreeMap<&'static str, String>,
    /// For a date and a time, such as "{1} 'at' {0}", in styles from "full" to "short".
    joins: [String; 4],
    /// The same for a range of times.
    range_joins: [String; 4],
    decimal: String,
}

const WIDTHS: [&str; 4] = ["full", "long", "medium", "short"];

/// The patterns of ISO 8601, which are the same in all languages.
const ISO: &[(&str, &str)] = &[
    ("yMd", "y-MM-dd"),
    ("yMMdd", "y-MM-dd"),
    ("yM", "y-MM"),
    ("yMM", "y-MM"),
    ("Md", "MM-dd"),
    ("MMdd", "MM-dd"),
    ("yMEd", "y-MM-dd, E"),
    ("MEd", "MM-dd, E"),
];

/// Which fields a pattern lacks, as the bits of their kinds.
type Missing = u16;

impl Patterns {
    /// Reads the patterns of a calendar. The names of fields are for patterns made of others.
    pub fn new(calendar: &Section, names: &Section, decimal: &str, is_iso: bool) -> Self {
        let mut entries: Vec<Entry> = Vec::new();
        let mut add = |skeleton: Skeleton, pattern: Vec<Item>, is_specified: bool| match entries
            .iter_mut()
            .find(|entry| entry.skeleton == skeleton)
        {
            Some(entry) if is_specified && !entry.is_specified => {
                *entry = Entry { skeleton, pattern, is_specified };
            }
            Some(_) => {}
            None => entries.push(Entry { skeleton, pattern, is_specified }),
        };
        if is_iso {
            for (skeleton, pattern) in ISO {
                add(Skeleton::of(&parse(skeleton)), parse(pattern), true);
            }
        }
        for c in "GyMEdaHmsSv".chars() {
            let single = vec![Item::Field(c, 1)];
            add(Skeleton::of(&single), single, false);
        }
        for width in WIDTHS {
            for half in ["date", "time"] {
                let pattern = parse(calendar.text(&format!("{half}/{width}")));
                add(Skeleton::of(&pattern), pattern, false);
            }
        }
        for (name, pattern) in calendar.all("available/") {
            add(Skeleton::of(&parse(name)), parse(pattern), true);
        }
        let append = [
            ("Era", "era"),
            ("Year", "year"),
            ("Month", "month"),
            ("Day-Of-Week", "weekday"),
            ("Day", "day"),
            ("Hour", "hour"),
            ("Minute", "minute"),
            ("Second", "second"),
            ("Timezone", "zone"),
        ];
        let append = append.into_iter().map(|(name, field)| {
            let pattern = calendar.get(&format!("append/{name}")).unwrap_or("{0} {1}");
            (name, pattern.replace("{2}", names.text(&format!("{field}/long/name"))))
        });
        let join = |width: &str| {
            let pattern = calendar.get(&format!("join-at/{width}"));
            pattern.unwrap_or_else(|| calendar.text(&format!("join/{width}"))).to_owned()
        };
        Self {
            append: append.collect(),
            entries,
            joins: WIDTHS.map(join),
            range_joins: WIDTHS.map(|width| calendar.text(&format!("join/{width}")).to_owned()),
            decimal: decimal.to_owned(),
        }
    }

    /// The pattern that has a date in style 0 to 3 for "full" to "short" and a time.
    pub fn join(&self, style: usize, date: &[Item], time: &[Item]) -> Vec<Item> {
        join(&self.joins[style], &[time, date])
    }

    /// Finds or makes a pattern.
    pub fn best(&self, wanted: &Skeleton) -> Vec<Item> {
        if let (Some(entry), missing, has_more) = self.closest(wanted, Missing::MAX)
            && missing == 0
            && !has_more
        {
            return self.adjust(entry, wanted, false);
        }
        let date = self.assemble(wanted, false);
        let time = self.assemble(wanted, true);
        if date.is_empty() || time.is_empty() {
            return if date.is_empty() { time } else { date };
        }
        join(&self.joins[Self::join_style(wanted)], &[&time, &date])
    }

    /// Puts a date and a range of times together.
    pub fn join_range(&self, wanted: &Skeleton, date: &[Item], times: &[Item]) -> Vec<Item> {
        join(&self.range_joins[Self::join_style(wanted)], &[times, date])
    }

    /// The style that suits the names of months.
    fn join_style(wanted: &Skeleton) -> usize {
        match wanted.get(Kind::Month) {
            Some((_, 4)) if wanted.has(Kind::WeekDay) => 0,
            Some((_, 4)) => 1,
            Some((_, 3)) => 2,
            _ => 3,
        }
    }

    /// Makes a pattern for a date or a time, of several if there is none with all fields.
    fn assemble(&self, wanted: &Skeleton, is_time: bool) -> Vec<Item> {
        let mut missing: Missing = 0;
        let half = wanted.half(is_time);
        (0..KINDS).filter(|kind| half.0[*kind].is_some()).for_each(|kind| missing |= 1 << kind);
        if missing == 0 {
            return Vec::new();
        }
        let wants_seconds = half.has(Kind::Second);
        let (entry, mut missing, _) = self.closest(wanted, missing);
        let mut out = entry.map_or_else(Vec::new, |entry| self.adjust(entry, wanted, false));
        while missing != 0 {
            let fraction = 1 << Kind::Fraction as usize;
            if missing & fraction != 0 && wants_seconds {
                let entry = Entry { skeleton: Skeleton::default(), pattern: out, is_specified: false };
                out = self.adjust(&entry, wanted, true);
                missing &= !fraction;
                continue;
            }
            let (entry, still_missing, _) = self.closest(wanted, missing);
            let found = missing & !still_missing;
            let (Some(entry), true) = (entry, found != 0) else { break };
            let kind = (Missing::BITS - 1 - found.leading_zeros()) as usize;
            let name = match kind {
                k if k == Kind::Era as usize => "Era",
                k if k == Kind::Year as usize => "Year",
                k if k == Kind::Month as usize => "Month",
                k if k == Kind::WeekDay as usize => "Day-Of-Week",
                k if k == Kind::Day as usize => "Day",
                k if k == Kind::Hour as usize => "Hour",
                k if k == Kind::Minute as usize => "Minute",
                k if k == Kind::Second as usize => "Second",
                k if k == Kind::Zone as usize => "Timezone",
                _ => "",
            };
            let pattern = self.append.get(name).map_or("{0} {1}", String::as_str);
            out = join(pattern, &[&out, &self.adjust(entry, wanted, false)]);
            missing = still_missing;
        }
        out
    }

    /// The entry most like a skeleton, of which only some fields matter. Also
    /// returns the fields it lacks and whether it has others.
    fn closest(&self, wanted: &Skeleton, mask: Missing) -> (Option<&Entry>, Missing, bool) {
        let mut best = (None, mask, false);
        let mut best_distance = i32::MAX;
        for entry in &self.entries {
            let (mut distance, mut missing, mut has_more) = (0, 0, false);
            for kind in 0..KINDS {
                let mine = if mask & (1 << kind) == 0 { 0 } else { wanted.class(kind) };
                let other = entry.skeleton.class(kind);
                if mine == other {
                    continue;
                }
                if mine == 0 {
                    has_more = true;
                    distance += 0x10000;
                } else if other == 0 {
                    missing |= 1 << kind;
                    distance += 0x1000;
                } else {
                    distance += (mine - other).abs();
                }
            }
            // Of two that lack one field, take the one that lacks the smaller.
            if distance < best_distance || (distance == best_distance && missing > best.1) {
                best_distance = distance;
                best = (Some(entry), missing, has_more);
            }
        }
        best
    }

    /// Makes the fields of a pattern as long as wanted.
    fn adjust(&self, entry: &Entry, wanted: &Skeleton, adds_fraction: bool) -> Vec<Item> {
        let mut out = Vec::new();
        for item in &entry.pattern {
            let Item::Field(c, length) = *item else {
                out.push(item.clone());
                continue;
            };
            let Some((kind, class)) = classify(c, length) else { continue };
            if adds_fraction {
                out.push(item.clone());
                if let (Kind::Second, Some((c, length))) = (kind, wanted.get(Kind::Fraction)) {
                    push_literal(&mut out, &self.decimal);
                    out.push(Item::Field(c, length));
                }
                continue;
            }
            let Some((wanted_letter, wanted_length)) = wanted.get(kind) else {
                out.push(item.clone());
                continue;
            };
            let wanted_length = if wanted_letter == 'E' { wanted_length.max(3) } else { wanted_length };
            let mut new_length = wanted_length;
            let is_name = |class: i32| class < 0;
            if matches!(kind, Kind::Minute | Kind::Second)
                || is_name(class) != is_name(wanted.class(kind as usize))
            {
                new_length = length;
            } else if entry.is_specified
                && let Some((skeleton_letter, skeleton_length)) = entry.skeleton.get(kind)
            {
                // The author of the pattern saw reasons to make the field longer or shorter.
                let has_digits = class > 0;
                let skeleton_digits = classify(skeleton_letter, skeleton_length).is_some_and(|(_, c)| c > 0);
                let skeleton_length =
                    if skeleton_letter == 'E' { skeleton_length.max(3) } else { skeleton_length };
                if skeleton_length == wanted_length || has_digits != skeleton_digits {
                    new_length = length;
                }
            }
            let keeps_letter = matches!(kind, Kind::Hour | Kind::Month | Kind::WeekDay | Kind::Year);
            out.push(Item::Field(if keeps_letter { c } else { wanted_letter }, new_length));
        }
        out
    }
}
