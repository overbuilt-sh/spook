//! Sets of characters and case-insensitive comparison.

use std::sync::OnceLock;

use icu_casemap::CaseMapper;

use super::property::binary;

const MAX: u32 = 0x10_FFFF;

/// Code points as sorted ranges that do not touch. May include surrogates.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharSet {
    ranges: Vec<(u32, u32)>,
}

impl CharSet {
    pub fn from_ranges(ranges: impl IntoIterator<Item = (u32, u32)>) -> Self {
        let mut set = Self { ranges: ranges.into_iter().collect() };
        set.normalize();
        set
    }

    pub fn all() -> Self {
        Self { ranges: vec![(0, MAX)] }
    }

    fn normalize(&mut self) {
        self.ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(self.ranges.len());
        for (start, end) in self.ranges.drain(..) {
            match out.last_mut() {
                Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
                _ => out.push((start, end)),
            }
        }
        self.ranges = out;
    }

    pub fn union(&mut self, other: &Self) {
        self.ranges.extend_from_slice(&other.ranges);
        self.normalize();
    }

    pub fn complement(&self) -> Self {
        let mut ranges = Vec::with_capacity(self.ranges.len() + 1);
        let mut next = 0;
        for (start, end) in &self.ranges {
            if *start > next {
                ranges.push((next, start - 1));
            }
            next = end + 1;
        }
        if next <= MAX {
            ranges.push((next, MAX));
        }
        Self { ranges }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        let mut union = self.complement();
        union.union(&other.complement());
        union.complement()
    }

    pub fn subtract(&self, other: &Self) -> Self {
        self.intersect(&other.complement())
    }

    pub fn contains(&self, c: u32) -> bool {
        let index = self.ranges.partition_point(|(_, end)| *end < c);
        self.ranges.get(index).is_some_and(|(start, _)| *start <= c)
    }

    /// The only member, if there is just one.
    pub fn single(&self) -> Option<u32> {
        match self.ranges[..] {
            [(start, end)] if start == end => Some(start),
            _ => None,
        }
    }

    pub fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    /// Adds every character that equals a member when case is ignored.
    pub fn close_over_case(&mut self, unicode: bool) {
        let CaseClasses { classes, members } = case_classes(unicode);
        let mut added = Vec::new();
        for (start, end) in &self.ranges {
            let first = members.partition_point(|(member, _)| member < start);
            for (_, class) in members[first..].iter().take_while(|(member, _)| member <= end) {
                let others = classes[*class as usize].iter().filter(|c| !self.contains(**c));
                added.extend(others.map(|c| (*c, *c)));
            }
        }
        if !added.is_empty() {
            self.ranges.extend(added);
            self.normalize();
        }
    }
}

/// `Canonicalize` without the `u` flag: to upper case, where that is one unit
/// and does not turn other characters into ASCII.
fn upper(unit: u32) -> u32 {
    let Some(c) = char::from_u32(unit) else { return unit };
    let mut mapped = c.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(up), None) => {
            let up = u32::from(up);
            if up > 0xFFFF || (unit >= 128 && up < 128) { unit } else { up }
        }
        _ => unit,
    }
}

/// `Canonicalize` with the `u` or `v` flag: simple case folding.
fn fold(point: u32) -> u32 {
    let folded = char::from_u32(point).map(|c| CaseMapper::new().simple_fold(c));
    folded.map_or(point, u32::from)
}

/// Groups of characters that are equal when case is ignored.
struct CaseClasses {
    classes: Vec<Vec<u32>>,
    /// All characters in them, in order, with the index of the group.
    members: Vec<(u32, u32)>,
}

fn case_classes(unicode: bool) -> &'static CaseClasses {
    static CLASSES: [OnceLock<CaseClasses>; 2] = [const { OnceLock::new() }; 2];
    CLASSES[usize::from(unicode)].get_or_init(|| {
        // Every group has members that change.
        let property = if unicode { "Changes_When_Casemapped" } else { "Changes_When_Uppercased" };
        let changing = binary(property).unwrap_or_default();
        let mut classes = std::collections::BTreeMap::<u32, Vec<u32>>::new();
        for point in changing.ranges().iter().flat_map(|(start, end)| *start..=*end) {
            let canonical = if unicode { fold(point) } else { upper(point) };
            if canonical != point {
                classes.entry(canonical).or_insert_with(|| vec![canonical]).push(point);
            }
        }
        let classes: Vec<Vec<u32>> = classes.into_values().collect();
        let of_class = |(index, class): (usize, &Vec<u32>)| -> Vec<_> {
            class.iter().map(|member| (*member, index as u32)).collect()
        };
        let mut members: Vec<_> = classes.iter().enumerate().flat_map(of_class).collect();
        members.sort_unstable();
        CaseClasses { classes, members }
    })
}

/// Whether two characters are the same when case is ignored.
pub fn equal_ignoring_case(a: u32, b: u32, unicode: bool) -> bool {
    a == b || if unicode { fold(a) == fold(b) } else { upper(a) == upper(b) }
}

pub fn digits() -> CharSet {
    CharSet::from_ranges([(0x30, 0x39)])
}

pub fn spaces() -> CharSet {
    CharSet::from_ranges([
        (0x09, 0x0D),
        (0x20, 0x20),
        (0xA0, 0xA0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x2028, 0x2029),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
        (0xFEFF, 0xFEFF),
    ])
}

/// `WordCharacters`
pub fn word(ignore_case: bool, unicode: bool) -> CharSet {
    let mut set = CharSet::from_ranges([(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)]);
    if ignore_case && unicode {
        set.close_over_case(true);
    }
    set
}

pub fn line_terminators() -> CharSet {
    CharSet::from_ranges([(0x0A, 0x0A), (0x0D, 0x0D), (0x2028, 0x2029)])
}
