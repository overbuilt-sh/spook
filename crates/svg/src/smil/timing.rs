//! When animations are active:
//! <https://www.w3.org/TR/SMIL3/smil-timing.html#Timing-BeginEnd-LifeCycle>

use super::clock::{Base, Condition, Time, clock_value, conditions};
use spook_dom::Element;

/// How long and how often an animation runs, from its attributes.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub begins: Vec<Condition>,
    pub ends: Vec<Condition>,
    has_end: bool,
    /// How long it takes once.
    pub simple: Time,
    repeats: Option<f64>,
    repeats_for: Option<Time>,
    shortest: Time,
    longest: Time,
    restart: Restart,
    pub freezes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Restart {
    Always,
    WhenNotActive,
    Never,
}

impl Rules {
    pub fn new(element: &Element) -> Self {
        let attr = |name: &str| element.attr(name).map(str::trim_ascii);
        let time = |name: &str| match attr(name)? {
            "indefinite" => Some(Time::INDEFINITE),
            text => clock_value(text).filter(|time| *time > Time::ZERO),
        };
        let repeats = match attr("repeatCount") {
            Some("indefinite") => Some(f64::INFINITY),
            Some(text) => text.parse().ok().filter(|count: &f64| *count > 0.0 && count.is_finite()),
            None => None,
        };
        let limit = |name: &str| attr(name).and_then(clock_value);
        let (mut shortest, mut longest) =
            (limit("min").unwrap_or(Time::ZERO), limit("max").unwrap_or(Time::INDEFINITE));
        if shortest > longest || longest == Time::ZERO {
            (shortest, longest) = (Time::ZERO, Time::INDEFINITE);
        }
        Self {
            begins: conditions(attr("begin").unwrap_or("0")),
            ends: attr("end").map(conditions).unwrap_or_default(),
            has_end: attr("end").is_some_and(|text| !conditions(text).is_empty()),
            simple: time("dur").unwrap_or(Time::INDEFINITE),
            repeats,
            repeats_for: time("repeatDur"),
            shortest,
            longest,
            restart: match attr("restart") {
                Some("never") => Restart::Never,
                Some("whenNotActive") => Restart::WhenNotActive,
                _ => Restart::Always,
            },
            freezes: attr("fill") == Some("freeze"),
        }
    }

    /// How long it takes in all, if nothing ends it before.
    fn active(&self) -> Time {
        let by_count = self.repeats.map(|count| match count.is_finite() {
            true => self.simple.times(count),
            false => Time::INDEFINITE,
        });
        match (by_count, self.repeats_for) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => self.simple,
        }
    }
}

/// Where a known begin or end comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Attribute,
    /// A script or an event. Going back in time forgets these.
    Dynamic,
    /// An interval of another animation, by the place of the condition.
    Sync(usize, u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Interval {
    pub id: u64,
    pub begin: Time,
    pub end: Time,
}

/// How far an animation is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    /// Where it is in this repetition, from 0 to 1.
    pub part: f64,
    pub repetition: u64,
    pub begin: Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Begin,
    Repeat(u64),
    End,
}

/// The state of one animation element.
#[derive(Clone, Debug)]
pub struct Timing {
    pub rules: Rules,
    begins: Vec<(Time, Origin)>,
    ends: Vec<(Time, Origin)>,
    /// The one that is active, or the next one.
    pub current: Option<Interval>,
    /// Those before, the last at the end.
    pub past: Vec<Interval>,
    /// Whether scripts know that the current one began.
    pub is_active: bool,
    /// The last repetition that scripts know of.
    pub repetition: u64,
    next_id: u64,
}

/// How many intervals others can still refer to.
const MAX_PAST: usize = 16;

impl Timing {
    /// Intervals get numbers after `first_id`.
    pub fn new(rules: Rules, first_id: u64) -> Self {
        let mut timing = Self {
            rules,
            begins: Vec::new(),
            ends: Vec::new(),
            current: None,
            past: Vec::new(),
            is_active: false,
            repetition: 0,
            next_id: first_id,
        };
        timing.read_attributes();
        timing.current = timing.next();
        timing
    }

    fn read_attributes(&mut self) {
        let fixed = |list: &[Condition]| -> Vec<(Time, Origin)> {
            let own = list.iter().filter(|condition| condition.base == Base::Start);
            own.map(|condition| (condition.offset, Origin::Attribute)).collect()
        };
        for (list, conditions) in [(&mut self.begins, &self.rules.begins), (&mut self.ends, &self.rules.ends)]
        {
            list.retain(|(_, origin)| *origin == Origin::Dynamic);
            list.extend(fixed(conditions));
            list.sort_by_key(|(time, _)| *time);
        }
    }

    /// Takes in changed attributes.
    pub fn change(&mut self, rules: Rules, now: Time) {
        self.rules = rules;
        self.read_attributes();
        self.adapt(now);
    }

    /// Adds or moves a begin or an end. Returns whether that is new.
    pub fn add(&mut self, ends: bool, time: Time, origin: Origin) -> bool {
        let list = if ends { &mut self.ends } else { &mut self.begins };
        if let Origin::Sync(..) = origin {
            if list.contains(&(time, origin)) {
                return false;
            }
            let before = list.len();
            list.retain(|(_, known)| *known != origin);
            if !time.is_definite() {
                return list.len() != before;
            }
        }
        if !time.is_definite() {
            return false;
        }
        let at = list.partition_point(|(known, _)| *known <= time);
        list.insert(at, (time, origin));
        true
    }

    /// Forgets what other animations added, except for what is in `keep`.
    pub fn retain_synced(&mut self, keep: impl Fn(bool, usize, u64) -> bool) -> bool {
        let mut changed = false;
        for (ends, list) in [(false, &mut self.begins), (true, &mut self.ends)] {
            let before = list.len();
            list.retain(
                |(_, origin)| {
                    if let Origin::Sync(place, id) = origin { keep(ends, *place, *id) } else { true }
                },
            );
            changed |= list.len() != before;
        }
        changed
    }

    /// Whether a script or an event can begin it now.
    pub fn can_begin(&self, now: Time) -> bool {
        match self.rules.restart {
            Restart::Always => true,
            Restart::WhenNotActive => !self.is_running(now),
            Restart::Never => !self.is_running(now) && self.past.is_empty(),
        }
    }

    /// Begins or ends it some time from now, if that is possible.
    pub fn trigger(&mut self, ends: bool, now: Time, offset: Time) {
        let is_possible = if ends { self.is_running(now) } else { self.can_begin(now) };
        if is_possible && self.add(ends, now.plus(offset), Origin::Dynamic) {
            self.adapt(now);
        }
    }

    pub fn repetition_at(&self, now: Time) -> u64 {
        self.current.map_or(0, |current| now.minus(current.begin).divided(self.rules.simple).0)
    }

    pub fn is_running(&self, now: Time) -> bool {
        self.current.is_some_and(|current| current.begin <= now && now < current.end)
    }

    /// When something that begins at some time ends. `None` if it cannot begin.
    fn end_of(&self, begin: Time) -> Option<Time> {
        let mut active = self.rules.active();
        if self.rules.has_end {
            match self.ends.iter().find(|(end, _)| *end >= begin) {
                Some((end, _)) => active = active.min(end.minus(begin)),
                None => {
                    let can_come = |c: &Condition| c.base != Base::Start;
                    if !self.ends.is_empty() && !self.rules.ends.iter().any(can_come) {
                        return None;
                    }
                }
            }
        } else if let Some((end, _)) = self.ends.iter().find(|(end, _)| *end >= begin) {
            active = active.min(end.minus(begin));
        }
        let mut end = begin.plus(active.min(self.rules.longest).max(self.rules.shortest));
        if self.rules.restart == Restart::Always
            && let Some((next, _)) = self.begins.iter().find(|(next, _)| *next > begin)
        {
            end = end.min(*next);
        }
        Some(end)
    }

    /// The interval after the past ones.
    fn next(&mut self) -> Option<Interval> {
        let last = self.past.last().copied();
        if last.is_some() && self.rules.restart == Restart::Never {
            return None;
        }
        for (begin, _) in &self.begins {
            let fits = last
                .is_none_or(|last| *begin >= last.end && !(last.begin == last.end && *begin == last.begin));
            if !fits {
                continue;
            }
            // The first one has to reach into the time that there is.
            let Some(end) = self.end_of(*begin) else { continue };
            if end > Time::ZERO || *begin >= Time::ZERO {
                self.next_id += 1;
                return Some(Interval { id: self.next_id, begin: *begin, end });
            }
        }
        None
    }

    /// Finds out what else is current after begins or ends were added. Returns
    /// whether it is.
    pub fn adapt(&mut self, now: Time) -> bool {
        let old = self.current;
        match &mut self.current {
            Some(current) if current.begin <= now => {
                let begin = current.begin;
                // It cannot have ended before now without anyone noticing.
                let end = self.end_of(begin).unwrap_or(now).max(now.min(old.map_or(now, |old| old.end)));
                self.current = Some(Interval { end, ..old.unwrap_or(Interval { id: 0, begin, end }) });
            }
            _ => {
                self.current = None;
                self.current = self.next();
                // The same one again.
                if let (Some(old), Some(new)) = (old, &mut self.current)
                    && (old.begin, old.end) == (new.begin, new.end)
                {
                    new.id = old.id;
                }
            }
        }
        old != self.current
    }

    /// Goes on to the next interval if one is over. Returns whether it was.
    fn pass(&mut self, now: Time) -> bool {
        let Some(current) = self.current.filter(|current| current.end <= now) else { return false };
        if self.past.len() >= MAX_PAST {
            self.past.remove(0);
        }
        self.past.push(current);
        self.current = None;
        self.current = self.next();
        true
    }

    /// Brings it to a time, and says what happened until then in `changes`.
    /// Returns whether there is another interval or, if repetitions `count`,
    /// another one of those.
    pub fn update(&mut self, now: Time, count: bool, changes: &mut Vec<Change>) -> bool {
        let mut moved = false;
        loop {
            if let Some(current) = self.current
                && current.begin <= now
            {
                if !self.is_active {
                    // Nobody is told about repetitions before it was there.
                    (self.is_active, self.repetition) = (true, self.repetition_at(now));
                    changes.push(Change::Begin);
                }
                if count && now < current.end {
                    let (repetition, _) = now.minus(current.begin).divided(self.rules.simple);
                    if repetition > self.repetition {
                        self.repetition = repetition;
                        changes.push(Change::Repeat(repetition));
                        moved = true;
                    }
                }
            }
            if !self.pass(now) {
                return moved;
            }
            moved = true;
            if std::mem::take(&mut self.is_active) {
                changes.push(Change::End);
            }
        }
    }

    /// Goes back in time. What began before that stays.
    pub fn rewind(&mut self, now: Time) {
        if self.current.is_some_and(|current| current.begin <= now) {
            return;
        }
        while self.past.last().is_some_and(|past| past.begin > now) {
            self.past.pop();
        }
        if let Some(past) = self.past.pop() {
            (self.current, self.is_active) = (Some(past), true);
            return;
        }
        for list in [&mut self.begins, &mut self.ends] {
            list.retain(|(_, origin)| *origin == Origin::Attribute);
        }
        self.is_active = false;
        self.current = None;
        self.current = self.next();
    }

    /// When something happens next that matters to others or to scripts.
    pub fn next_change(&self, after: Time) -> Option<Time> {
        let current = self.current?;
        [current.begin, current.end].into_iter().filter(|time| *time > after && time.is_definite()).min()
    }

    /// When a repetition started, if scripts know of it, and its interval.
    pub fn repeated(&self, count: u64) -> Option<(Time, u64)> {
        let current = self.current.filter(|_| (1..=self.repetition).contains(&count))?;
        Some((current.begin.plus(self.rules.simple.times(count as f64)), current.id))
    }

    /// How far it is, if it has an effect.
    pub fn progress(&self, now: Time) -> Option<Progress> {
        let is_running = self.is_running(now);
        let interval = match is_running {
            true => self.current?,
            false => self.past.last().copied().filter(|past| self.rules.freezes && past.end <= now)?,
        };
        let (time, simple) = (now.min(interval.end).minus(interval.begin), self.rules.simple);
        let (mut repetition, rest) = time.divided(simple);
        let mut part = rest.part_of(simple);
        // One that ends with a whole repetition stays at the end of it.
        if !is_running && rest == Time::ZERO && repetition > 0 {
            (repetition, part) = (repetition - 1, 1.0);
        }
        Some(Progress { part, repetition, begin: interval.begin })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_dom::Attribute;

    fn timing(attributes: &[(&str, &str)]) -> Timing {
        let attributes = attributes.iter().map(|(name, value)| Attribute::new(*name, *value)).collect();
        Timing::new(Rules::new(&Element::new("animate", attributes)), 0)
    }

    fn at(seconds: f64) -> Time {
        Time::from_seconds(seconds)
    }

    fn bounds(timing: &Timing) -> Option<(f64, f64)> {
        timing.current.map(|current| (current.begin.seconds(), current.end.seconds()))
    }

    #[test]
    fn intervals_follow_each_other() {
        let mut one = timing(&[("begin", "1s; 3s"), ("dur", "1s")]);
        let mut changes = Vec::new();
        assert_eq!(bounds(&one), Some((1.0, 2.0)));
        one.update(at(1.5), true, &mut changes);
        assert_eq!((bounds(&one), changes.as_slice()), (Some((1.0, 2.0)), &[Change::Begin][..]));
        one.update(at(2.0), true, &mut changes);
        assert_eq!((bounds(&one), changes.len()), (Some((3.0, 4.0)), 2));
        one.update(at(9.0), true, &mut changes);
        assert_eq!((bounds(&one), changes.len()), (None, 4));
        one.rewind(at(0.0));
        assert_eq!(bounds(&one), Some((1.0, 2.0)));
    }

    #[test]
    fn another_begin_cuts_an_interval_short() {
        let mut one = timing(&[("begin", "0s; 10ms"), ("end", "20ms")]);
        assert_eq!(bounds(&one), Some((0.0, 0.01)));
        let mut changes = Vec::new();
        one.update(at(1.0), true, &mut changes);
        assert_eq!(changes, [Change::Begin, Change::End, Change::Begin, Change::End]);
        // What ends before the start never was.
        assert_eq!(bounds(&timing(&[("begin", "-1s"), ("dur", "1s")])), None);
        assert_eq!(bounds(&timing(&[("begin", "5s"), ("end", "2s")])), None);
    }

    #[test]
    fn progress_counts_repetitions() {
        let mut one = timing(&[("dur", "2s"), ("repeatCount", "2.5"), ("fill", "freeze")]);
        let mut changes = Vec::new();
        one.update(at(0.0), true, &mut changes);
        one.update(at(3.0), true, &mut changes);
        assert_eq!(changes, [Change::Begin, Change::Repeat(1)]);
        let progress = |one: &Timing, time| one.progress(at(time)).map(|p| (p.part, p.repetition));
        assert_eq!(progress(&one, 3.0), Some((0.5, 1)));
        one.update(at(9.0), true, &mut changes);
        assert_eq!(progress(&one, 9.0), Some((0.5, 2)));
        let mut whole = timing(&[("dur", "2s"), ("fill", "freeze")]);
        whole.update(at(9.0), true, &mut changes);
        assert_eq!(progress(&whole, 9.0), Some((1.0, 0)));
    }

    #[test]
    fn scripts_can_begin_and_end() {
        let mut one = timing(&[("begin", "indefinite"), ("dur", "3s")]);
        assert_eq!(bounds(&one), None);
        one.add(false, at(1.0), Origin::Dynamic);
        one.adapt(at(1.0));
        one.update(at(1.0), true, &mut Vec::new());
        assert_eq!(bounds(&one), Some((1.0, 4.0)));
        one.add(false, at(2.0), Origin::Dynamic);
        one.adapt(at(2.0));
        one.update(at(2.0), true, &mut Vec::new());
        assert_eq!(bounds(&one), Some((2.0, 5.0)));
        one.rewind(at(0.0));
        assert_eq!(bounds(&one), None);
    }
}
