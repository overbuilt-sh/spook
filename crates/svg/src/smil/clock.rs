//! Times, and what `begin` and `end` say:
//! <https://svgwg.org/specs/animations/#TimingAttributes>

/// A time or a duration in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(i64);

impl Time {
    pub const ZERO: Self = Self(0);
    /// Earlier than any other.
    pub const EARLIEST: Self = Self(i64::MIN);
    /// The last one that is a number.
    const LATEST: Self = Self(i64::MAX - 1);
    /// Later than any other. Also for what is not known yet.
    pub const INDEFINITE: Self = Self(i64::MAX);

    pub fn from_seconds(seconds: f64) -> Self {
        // Too large numbers are cut off, and are still numbers.
        Self((seconds * 1e6).round() as i64).min(Self::LATEST)
    }

    pub fn seconds(self) -> f64 {
        self.0 as f64 / 1e6
    }

    pub fn is_definite(self) -> bool {
        self != Self::INDEFINITE
    }

    pub fn plus(self, other: Self) -> Self {
        if !self.is_definite() || !other.is_definite() {
            return Self::INDEFINITE;
        }
        Self(self.0.saturating_add(other.0)).min(Self::LATEST)
    }

    pub fn minus(self, other: Self) -> Self {
        if !self.is_definite() {
            return self;
        }
        Self(self.0.saturating_sub(other.0)).min(Self::LATEST)
    }

    pub fn times(self, factor: f64) -> Self {
        if !self.is_definite() {
            return self;
        }
        Self((self.0 as f64 * factor) as i64).min(Self::LATEST)
    }

    /// How often a duration fits, and what remains.
    pub fn divided(self, by: Self) -> (u64, Self) {
        if !by.is_definite() || by.0 <= 0 || self.0 <= 0 {
            return (0, self);
        }
        ((self.0 / by.0) as u64, Self(self.0 % by.0))
    }

    pub fn part_of(self, whole: Self) -> f64 {
        if whole.is_definite() && whole.0 > 0 { self.0 as f64 / whole.0 as f64 } else { 0.0 }
    }
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A number without a sign or an exponent.
fn decimal(text: &str) -> Option<f64> {
    let (whole, part) = text.split_once('.').map_or((text, None), |(whole, part)| (whole, Some(part)));
    let is_right = match part {
        Some(part) => digits(part) && (whole.is_empty() || digits(whole)),
        None => digits(whole),
    };
    if is_right { text.parse().ok() } else { None }
}

/// <https://www.w3.org/TR/SMIL3/smil-timing.html#Timing-ClockValueSyntax>
pub fn clock_value(text: &str) -> Option<Time> {
    let text = text.trim_ascii();
    if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        let (hours, minutes, seconds) = match parts[..] {
            [minutes, seconds] => ("0", minutes, seconds),
            [hours, minutes, seconds] => (hours, minutes, seconds),
            _ => return None,
        };
        let (whole, _) = seconds.split_once('.').unwrap_or((seconds, ""));
        if !digits(hours) || !digits(minutes) || minutes.len() != 2 || whole.len() != 2 {
            return None;
        }
        let (minutes, seconds) = (decimal(minutes)?, decimal(seconds)?);
        if minutes >= 60.0 || seconds >= 60.0 {
            return None;
        }
        return Some(Time::from_seconds(decimal(hours)? * 3600.0 + minutes * 60.0 + seconds));
    }
    let units = [("ms", 1e-3), ("min", 60.0), ("h", 3600.0), ("s", 1.0), ("", 1.0)];
    let (number, factor) =
        units.iter().find_map(|(unit, factor)| Some((text.strip_suffix(unit)?, factor)))?;
    Some(Time::from_seconds(decimal(number)? * factor))
}

/// What a time in `begin` or `end` is relative to.
#[derive(Clone, Debug, PartialEq)]
pub enum Base {
    /// The start of the timeline.
    Start,
    /// When another animation begins or ends.
    Sync { id: String, ends: bool },
    /// When another animation, or this one, starts over for this time.
    Repeat { id: Option<String>, count: u64 },
    /// An event at an element, or at the target.
    Event { id: Option<String>, kind: String },
    /// Nothing but scripts.
    Indefinite,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Condition {
    pub base: Base,
    pub offset: Time,
}

/// Cuts off an offset at the end, which has a sign.
fn offset(text: &str) -> Option<(&str, Time)> {
    let is_escaped = |at: usize| text[..at].ends_with('\\');
    let signs = text.char_indices().filter(|(at, c)| matches!(c, '+' | '-') && !is_escaped(*at));
    for (at, sign) in signs {
        if let Some(time) = clock_value(&text[at + 1..]) {
            let time = if sign == '-' { time.times(-1.0) } else { time };
            return Some((text[..at].trim_ascii(), time));
        }
    }
    None
}

fn condition(text: &str) -> Option<Condition> {
    let text = text.trim_ascii();
    if text == "indefinite" {
        return Some(Condition { base: Base::Indefinite, offset: Time::ZERO });
    }
    if let Some(offset) = clock_value(text) {
        return Some(Condition { base: Base::Start, offset });
    }
    let (name, offset) = offset(text).unwrap_or((text, Time::ZERO));
    if name.is_empty() {
        // Only an offset.
        return (offset != Time::ZERO || text.len() > 1).then_some(Condition { base: Base::Start, offset });
    }
    let lower = name.to_ascii_lowercase();
    if name.contains(char::is_whitespace)
        || lower.starts_with("accesskey(")
        || lower.starts_with("wallclock(")
    {
        return None;
    }
    // A backslash says that a dot is part of the name.
    let dot = name.char_indices().find(|(at, c)| *c == '.' && !name[..*at].ends_with('\\'));
    let (id, kind) = match dot {
        Some((at, _)) => (Some(name[..at].replace('\\', "")), &name[at + 1..]),
        None => (None, name),
    };
    if kind.is_empty() || id.as_ref().is_some_and(String::is_empty) {
        return None;
    }
    let base = match (kind, id) {
        ("begin" | "end", Some(id)) => Base::Sync { id, ends: kind == "end" },
        (_, id) => match kind.strip_prefix("repeat(").and_then(|rest| rest.strip_suffix(')')) {
            Some(count) if digits(count) => Base::Repeat { id, count: count.parse().ok()? },
            Some(_) => return None,
            None => Base::Event { id, kind: kind.replace('\\', "") },
        },
    };
    Some(Condition { base, offset })
}

/// A list of times. What is wrong is left out.
pub fn conditions(text: &str) -> Vec<Condition> {
    text.split(';').filter_map(condition).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_values_have_many_forms() {
        let seconds = |text: &str| clock_value(text).map(Time::seconds);
        assert_eq!(seconds("00:30:01"), Some(1801.0));
        assert_eq!(seconds("101:00:01.5"), Some(363_601.5));
        assert_eq!(seconds("01.50"), Some(1.5));
        assert_eq!(seconds(" 20ms "), Some(0.02));
        assert_eq!(seconds("2min"), Some(120.0));
        assert_eq!(seconds("0.5h"), Some(1800.0));
        for wrong in
            ["", "1 s", "01:99:01", "00:59:59.", "00:59:9.9", ":30:01", "01::01", "5:30", "-1s", "1e3"]
        {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
        assert!(clock_value(&"9".repeat(400)).unwrap().is_definite());
    }

    #[test]
    fn conditions_name_what_they_wait_for() {
        let one = |text: &str| condition(text).map(|c| (c.base, c.offset.seconds()));
        let id = |id: &str| Some(id.to_owned());
        assert_eq!(one("-100ms"), Some((Base::Start, -0.1)));
        assert_eq!(one("a.begin + 2s"), Some((Base::Sync { id: "a".into(), ends: false }, 2.0)));
        assert_eq!(one(r"my\.a.end"), Some((Base::Sync { id: "my.a".into(), ends: true }, 0.0)));
        assert_eq!(one("a-b.click-1s"), Some((Base::Event { id: id("a-b"), kind: "click".into() }, -1.0)));
        assert_eq!(one("click"), Some((Base::Event { id: None, kind: "click".into() }, 0.0)));
        assert_eq!(one("a.repeat(3)"), Some((Base::Repeat { id: id("a"), count: 3 }, 0.0)));
        assert_eq!(one("indefinite"), Some((Base::Indefinite, 0.0)));
        for wrong in ["", "accessKey(a)", "accesskey(a) + 2s", "a b", ".click", "a.repeat(x)"] {
            assert_eq!(one(wrong), None, "{wrong}");
        }
    }
}
