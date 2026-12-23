//! `DateTimeFormat`: moments in the words of a language and calendar.

use std::cell::OnceCell;
use std::rc::Rc;

use super::calendar::{Calendar, Moment};
use super::data::{self, Section};
use super::interval::Ranges;
use super::number::{Part, Symbols};
use super::pattern::{Item, Kind, Patterns, Skeleton, kind_of, parse};
use super::zone::Zone;
use super::zone_name;
use super::{Choice, choices};

choices! {
    Style { Full = "full", Long = "long", Medium = "medium", Short = "short" }
    Text { Narrow = "narrow", Short = "short", Long = "long" }
    Digits { TwoDigit = "2-digit", Numeric = "numeric" }
    Month { TwoDigit = "2-digit", Numeric = "numeric", Narrow = "narrow", Short = "short", Long = "long" }
    ZoneName {
        Short = "short", Long = "long", ShortOffset = "shortOffset", LongOffset = "longOffset",
        ShortGeneric = "shortGeneric", LongGeneric = "longGeneric",
    }
    HourCycle { H11 = "h11", H12 = "h12", H23 = "h23", H24 = "h24" }
}

impl HourCycle {
    pub fn letter(self) -> char {
        match self {
            Self::H11 => 'K',
            Self::H12 => 'h',
            Self::H23 => 'H',
            Self::H24 => 'k',
        }
    }

    pub fn is_half_day(self) -> bool {
        matches!(self, Self::H11 | Self::H12)
    }
}

/// What a format is made from.
#[derive(Clone, Debug)]
pub struct Setup {
    pub locale: String,
    pub data: String,
    pub calendar: String,
    pub numbering_system: String,
    pub zone: Zone,
    pub hour_cycle: HourCycle,
    pub date_style: Option<Style>,
    pub time_style: Option<Style>,
    /// The fields that the options ask for.
    pub asked: Vec<(char, usize)>,
    /// The wanted fields if there is no style, which are those and maybe usual ones.
    pub fields: Vec<(char, usize)>,
    /// Whether the format is for something without a time zone.
    pub is_plain: bool,
}

/// The objects of `Temporal` that can be formatted. Each shows only the fields it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Instant,
    Date,
    Time,
    DateTime,
    YearMonth,
    MonthDay,
}

#[derive(Debug)]
pub struct DateTimeFormat {
    pub setup: Setup,
    pub pattern: Vec<Item>,
    pub calendar: Calendar,
    pub section: Rc<Section>,
    pub patterns: Patterns,
    symbols: Symbols,
    /// Special numbers for a field, or for all.
    numbers: Vec<(Option<char>, String)>,
    ranges: OnceCell<Ranges>,
    /// The formats for objects of `Temporal` that were needed so far.
    variants: [OnceCell<Option<Rc<DateTimeFormat>>>; 6],
}

impl DateTimeFormat {
    pub fn new(setup: Setup) -> Self {
        let calendar = Calendar::new(&setup.calendar);
        let section = Section::open(calendar.section, &setup.data);
        let symbols = Symbols::new(&setup.data, &setup.numbering_system);
        let names = Section::open("fields", &setup.data);
        let is_iso = setup.calendar == "iso8601";
        let patterns = Patterns::new(&section, &names, symbols.get("decimal"), is_iso);
        let letter = setup.hour_cycle.letter();

        let mut numbers = Vec::new();
        let mut pattern = if setup.date_style.is_none() && setup.time_style.is_none() {
            let fields =
                setup.fields.iter().map(|(c, length)| (if *c == 'j' { letter } else { *c }, *length));
            patterns.best(&Skeleton::new(fields))
        } else {
            let date = setup.date_style.map(|style| {
                if let Some(special) = section.get(&format!("numbers/date/{}", style.name())) {
                    numbers.extend(special.split(';').map(|entry| match entry.split_once('=') {
                        Some((field, system)) => (field.chars().next(), system.to_owned()),
                        None => (None, entry.to_owned()),
                    }));
                }
                let is_iso_date = is_iso && style == Style::Short;
                parse(if is_iso_date { "y-MM-dd" } else { section.text(&format!("date/{}", style.name())) })
            });
            let time = setup.time_style.map(|style| {
                let pattern = parse(section.text(&format!("time/{}", style.name())));
                let mut skeleton = Skeleton::of(&pattern);
                let is_half_day = matches!(skeleton.get(Kind::Hour), Some(('h' | 'K', _)));
                let is_plain = !setup.is_plain || !skeleton.has(Kind::Zone);
                if is_plain && is_half_day == setup.hour_cycle.is_half_day() {
                    return pattern;
                }
                skeleton.set(letter, skeleton.get(Kind::Hour).map_or(1, |(_, length)| length));
                let is_shown = |c| c != 'a' && !(setup.is_plain && kind_of(c) == Some(Kind::Zone));
                let fields: Vec<_> = skeleton.fields().filter(|(c, _)| is_shown(*c)).collect();
                patterns.best(&Skeleton::new(fields))
            });
            match (date, time) {
                (Some(date), Some(time)) => {
                    let style = setup.date_style.unwrap_or(Style::Short) as usize;
                    patterns.join(style, &date, &time)
                }
                (date, time) => date.or(time).unwrap_or_default(),
            }
        };
        set_hour_letter(&mut pattern, letter);
        let (ranges, variants) = (OnceCell::new(), Default::default());
        Self { setup, pattern, calendar, section, patterns, symbols, numbers, ranges, variants }
    }

    /// The format for an object of `Temporal`, if it has any of the fields that are asked for.
    pub fn variant(&self, shown: Shown) -> Option<&Rc<Self>> {
        self.variants[shown as usize].get_or_init(|| self.make_variant(shown).map(Rc::new)).as_ref()
    }

    fn make_variant(&self, shown: Shown) -> Option<Self> {
        let mut setup = self.setup.clone();
        if shown != Shown::Instant {
            setup.is_plain = true;
            setup.zone = Zone::Fixed(0);
        }
        if setup.date_style.is_none() && setup.time_style.is_none() {
            setup.fields = fields_for(&setup.asked, shown)?;
            return Some(Self::new(setup));
        }
        match shown {
            Shown::Instant | Shown::DateTime => {}
            Shown::Time => {
                setup.time_style?;
                setup.date_style = None;
            }
            Shown::Date | Shown::YearMonth | Shown::MonthDay => {
                setup.date_style?;
                setup.time_style = None;
            }
        }
        let format = Self::new(setup);
        let kinds = match shown {
            Shown::YearMonth => [Kind::Era, Kind::Year, Kind::Month],
            Shown::MonthDay => [Kind::Month, Kind::Day, Kind::Day],
            _ => return Some(format),
        };
        // There are no styles without a day or a year, so take the pattern with these fields that is closest.
        let is_shown = |c| kind_of(c).is_some_and(|kind| kinds.contains(&kind));
        let fields = Skeleton::of(&format.pattern).fields().filter(|(c, _)| is_shown(*c)).collect();
        Some(Self::new(Setup { date_style: None, fields, ..format.setup }))
    }

    pub fn moment(&self, time: f64) -> Moment {
        self.calendar.moment(time, &self.setup.zone)
    }

    pub fn format(&self, time: f64) -> Vec<Part> {
        self.fill(&self.pattern, &self.moment(time))
    }

    pub fn ranges(&self) -> &Ranges {
        self.ranges.get_or_init(|| Ranges::new(self))
    }

    /// The cycle of the hours if there are any.
    pub fn hour_cycle(&self) -> Option<HourCycle> {
        Skeleton::of(&self.pattern).has(Kind::Hour).then_some(self.setup.hour_cycle)
    }

    /// What `resolvedOptions` says about the fields of the pattern, with the
    /// number of digits of a fraction.
    pub fn resolved_fields(&self) -> (Vec<(&'static str, &'static str)>, usize) {
        let skeleton = Skeleton::of(&self.pattern);
        let text = |length| match length {
            4 => "long",
            5 => "narrow",
            _ => "short",
        };
        let digits = |length| if length == 2 { "2-digit" } else { "numeric" };
        let mut out = Vec::new();
        for (c, length) in skeleton.fields() {
            let kind = kind_of(c);
            out.push(match (kind, c) {
                (Some(Kind::Era), _) => ("era", text(length)),
                (Some(Kind::Year), _) => ("year", digits(length)),
                (Some(Kind::Month), _) => ("month", if length < 3 { digits(length) } else { text(length) }),
                (Some(Kind::WeekDay), _) => ("weekday", text(length)),
                (Some(Kind::Day), _) => ("day", digits(length)),
                (Some(Kind::DayPeriod), 'B') => ("dayPeriod", text(length)),
                (Some(Kind::Hour), _) => ("hour", digits(length)),
                (Some(Kind::Minute), _) => ("minute", digits(length)),
                (Some(Kind::Second), _) => ("second", digits(length)),
                (Some(Kind::Zone), 'O') => {
                    ("timeZoneName", if length == 4 { "longOffset" } else { "shortOffset" })
                }
                (Some(Kind::Zone), 'v') => {
                    ("timeZoneName", if length == 4 { "longGeneric" } else { "shortGeneric" })
                }
                (Some(Kind::Zone), _) => ("timeZoneName", text(length)),
                _ => continue,
            });
        }
        (out, skeleton.get(Kind::Fraction).map_or(0, |(_, length)| length))
    }

    /// Writes a moment in a pattern.
    pub fn fill(&self, pattern: &[Item], moment: &Moment) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        for item in pattern {
            let part = match item {
                Item::Literal(text) => Part::new("literal", text.as_str()),
                Item::Field(c, length) => self.field(*c, *length, moment, pattern),
            };
            match parts.last_mut() {
                _ if part.text.is_empty() => {}
                Some(last) if last.kind == "literal" && part.kind == "literal" => last.text += &part.text,
                _ => parts.push(part),
            }
        }
        parts
    }

    fn field(&self, c: char, length: usize, moment: &Moment, pattern: &[Item]) -> Part {
        let number = |value: i64, length: usize| self.number(c, value, length);
        let width = match length {
            4 => "wide",
            5 => "narrow",
            _ => "abbreviated",
        };
        let context = if matches!(c, 'L' | 'c') { "alone" } else { "format" };
        match c {
            'G' => Part::new("era", self.era(moment, width)),
            // These calendars count years in cycles, for which patterns for ranges have no letter.
            'y' if moment.cycle_year.is_some() => {
                let year = i64::from(moment.related_year);
                Part::new(
                    "relatedYear",
                    number(if length == 2 { year.rem_euclid(100) } else { year }, length),
                )
            }
            'y' if length == 2 => Part::new("year", number(i64::from(moment.year).rem_euclid(100), 2)),
            'y' => Part::new("year", number(moment.year.into(), length)),
            'r' => Part::new("relatedYear", number(moment.related_year.into(), length)),
            'U' => {
                let name = moment.cycle_year.and_then(|year| self.section.get(&format!("years/{year}")));
                let name = name.map_or_else(|| number(moment.year.into(), 1), str::to_owned);
                Part::new("yearName", name)
            }
            'M' | 'L' if length < 3 => {
                let text = number(moment.month.into(), length);
                let leap =
                    self.section.get("monthPatterns/numeric/all/leap").filter(|_| moment.month_key.is_leap);
                Part::new("month", leap.map_or(text.clone(), |leap| leap.replace("{0}", &text)))
            }
            'M' | 'L' => {
                let key = moment.month_key;
                let base = format!("months/{context}/{width}/{}", key.number);
                let special = format!("{base}-yeartype-leap");
                let name = self.section.get(&special).filter(|_| key.is_second_adar);
                let name = name.unwrap_or_else(|| self.section.text(&base));
                let leap = self.section.get(&format!("monthPatterns/{context}/{width}/leap"));
                let leap = leap.filter(|_| key.is_leap);
                Part::new("month", leap.map_or(name.to_owned(), |leap| leap.replace("{0}", name)))
            }
            'E' | 'c' | 'e' => {
                let day = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"][moment.week_day];
                Part::new("weekday", self.section.text(&format!("days/{context}/{width}/{day}")))
            }
            'd' => Part::new("day", number(moment.day.into(), length)),
            'a' | 'b' => {
                let half = if moment.hour < 12 { "am" } else { "pm" };
                Part::new("dayPeriod", self.section.text(&format!("dayPeriods/format/{width}/{half}")))
            }
            'B' => Part::new("dayPeriod", self.day_period(moment, width, pattern)),
            'H' => Part::new("hour", number(moment.hour.into(), length)),
            'k' => Part::new("hour", number(if moment.hour == 0 { 24 } else { moment.hour.into() }, length)),
            'K' => Part::new("hour", number((moment.hour % 12).into(), length)),
            'h' => Part::new("hour", number(i64::from((moment.hour + 11) % 12) + 1, length)),
            'm' => Part::new("minute", number(moment.minute.into(), length)),
            's' => Part::new("second", number(moment.second.into(), length)),
            'S' => {
                let value = i64::from(moment.millisecond) / 10_i64.pow(3_u32.saturating_sub(length as u32));
                Part::new("fractionalSecond", number(value, length))
            }
            'z' | 'O' | 'v' => {
                let style = match c {
                    'z' => zone_name::Style::Specific,
                    'O' => zone_name::Style::Offset,
                    _ => zone_name::Style::Generic,
                };
                let names = zone_name::Names::new(&self.setup.data, &self.symbols);
                Part::new("timeZoneName", names.get(&self.setup.zone, moment.time, style, length == 4))
            }
            _ => Part::new("literal", ""),
        }
    }

    fn number(&self, field: char, value: i64, length: usize) -> String {
        let special = self.numbers.iter().find(|(c, _)| c.is_none_or(|c| c == field));
        let special = special.and_then(|(_, system)| special_number(system, value, field));
        special.unwrap_or_else(|| {
            let sign = if value < 0 { self.symbols.get("minusSign") } else { "" };
            format!("{sign}{}", self.symbols.localize(&format!("{:0length$}", value.unsigned_abs())))
        })
    }

    fn era(&self, moment: &Moment, width: &str) -> String {
        let key = format!("eras/{width}/{}", moment.era.number);
        if moment.era.is_gregorian {
            return Section::open("calendar-gregory", &self.setup.data).text(&key).to_owned();
        }
        self.section.text(&key).to_owned()
    }

    /// The name of the part of the day, such as "in the morning".
    fn day_period(&self, moment: &Moment, width: &str, pattern: &[Item]) -> String {
        let shows =
            |kind| pattern.iter().any(|item| matches!(item, Item::Field(c, _) if kind_of(*c) == Some(kind)));
        let is_sharp =
            (moment.minute == 0 || !shows(Kind::Minute)) && (moment.second == 0 || !shows(Kind::Second));
        let name = |period: &str| self.section.get(&format!("dayPeriods/format/{width}/{period}"));
        let found = day_periods(&self.setup.data, moment.hour, is_sharp).into_iter().find_map(|p| name(&p));
        let half = if moment.hour < 12 { "am" } else { "pm" };
        found.or_else(|| name(half)).unwrap_or_default().to_owned()
    }

    /// Something that differs between moments in different parts of the day.
    pub fn day_period_key(&self, moment: &Moment) -> Option<String> {
        day_periods(&self.setup.data, moment.hour, false).into_iter().next()
    }
}

/// `GetDateTimeFormat`: the fields for an object of `Temporal`, with "j" for hours in the locale's way.
fn fields_for(asked: &[(char, usize)], shown: Shown) -> Option<Vec<(char, usize)>> {
    const ALL: &str = "EyMdBjmsS";
    let (own, usual, others) = match shown {
        Shown::Instant => (ALL, "yMdjms", "GzOv"),
        Shown::DateTime => (ALL, "yMdjms", "G"),
        Shown::Date => ("EyMd", "yMd", "G"),
        Shown::Time => ("BjmsS", "jms", ""),
        Shown::YearMonth => ("yM", "yM", "G"),
        Shown::MonthDay => ("Md", "Md", ""),
    };
    let has = |letters: &str| asked.iter().any(|(c, _)| letters.contains(*c));
    let mut fields: Vec<_> =
        asked.iter().filter(|(c, _)| own.contains(*c) || others.contains(*c)).copied().collect();
    if !has(own) {
        if has(ALL) {
            return None;
        }
        fields.extend(usual.chars().map(|c| (c, 1)));
    }
    Some(fields)
}

/// The names of the parts of the day that an hour is in, the most special first.
fn day_periods(locale: &str, hour: u8, is_sharp: bool) -> Vec<String> {
    let supplement = data::supplement();
    let language = locale.split('-').next().unwrap_or_default();
    let rules = supplement.get(&format!("day-periods/{locale}"));
    let Some(rules) = rules.or_else(|| supplement.get(&format!("day-periods/{language}"))) else {
        return Vec::new();
    };
    let hour_of = |text: &str| text.split(':').next().and_then(|hour| hour.parse::<u8>().ok());
    let mut out = Vec::new();
    let rules = rules.split(' ').filter_map(|rule| rule.split_once('='));
    // The start of a day and its end are both midnight, so that would be ambiguous.
    for (name, times) in rules.filter(|(name, _)| *name != "midnight") {
        match times.split_once('-') {
            None if is_sharp && hour_of(times) == Some(hour) => out.insert(0, name.to_owned()),
            Some((from, before)) => {
                let (from, before) = (hour_of(from).unwrap_or(0), hour_of(before).unwrap_or(24));
                let is_in = if from < before {
                    (from..before).contains(&hour)
                } else {
                    hour >= from || hour < before
                };
                if is_in {
                    out.push(name.to_owned());
                }
            }
            None => {}
        }
    }
    out
}

pub fn set_hour_letter(pattern: &mut [Item], letter: char) {
    for item in pattern {
        if let Item::Field(c, _) = item
            && kind_of(*c) == Some(Kind::Hour)
        {
            *c = letter;
        }
    }
}

/// Numbers that are not made of ten digits, which some calendars use.
fn special_number(system: &str, value: i64, field: char) -> Option<String> {
    match system {
        "hebr" => {
            // The thousands of a year go without saying.
            let value = if field == 'y' && (5001..6000).contains(&value) { value - 5000 } else { value };
            hebrew_number(value)
        }
        "hanidec" => {
            let digit = |c: char| "〇一二三四五六七八九".chars().nth(c.to_digit(10)? as usize);
            value.to_string().chars().map(digit).collect()
        }
        "hanidays" => {
            let digit = |n: i64| "十一二三四五六七八九".chars().nth(n as usize);
            Some(match value {
                1..=9 => format!("初{}", digit(value)?),
                10 => "初十".to_owned(),
                11..=19 => format!("十{}", digit(value - 10)?),
                20 => "二十".to_owned(),
                21..=29 => format!("廿{}", digit(value - 20)?),
                30 => "三十".to_owned(),
                _ => return None,
            })
        }
        "jpanyear" if value == 1 => Some("元".to_owned()),
        _ => None,
    }
}

fn hebrew_number(value: i64) -> Option<String> {
    const LETTERS: [(i64, char); 22] = [
        (400, 'ת'),
        (300, 'ש'),
        (200, 'ר'),
        (100, 'ק'),
        (90, 'צ'),
        (80, 'פ'),
        (70, 'ע'),
        (60, 'ס'),
        (50, 'נ'),
        (40, 'מ'),
        (30, 'ל'),
        (20, 'כ'),
        (10, 'י'),
        (9, 'ט'),
        (8, 'ח'),
        (7, 'ז'),
        (6, 'ו'),
        (5, 'ה'),
        (4, 'ד'),
        (3, 'ג'),
        (2, 'ב'),
        (1, 'א'),
    ];
    if !(1..1000).contains(&value) {
        return None;
    }
    let mut rest = value;
    let mut letters = Vec::new();
    while rest > 0 {
        // The usual letters for these two would be a name of God.
        if matches!(rest, 15 | 16) {
            letters.extend(['ט', if rest == 15 { 'ו' } else { 'ז' }]);
            break;
        }
        let (number, letter) = LETTERS.iter().find(|(number, _)| *number <= rest)?;
        letters.push(*letter);
        rest -= number;
    }
    match letters.len() {
        1 => letters.push('׳'),
        count => letters.insert(count - 1, '״'),
    }
    Some(letters.into_iter().collect())
}
