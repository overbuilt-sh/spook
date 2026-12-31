//! The order of text that runs in both directions, by the Unicode
//! bidirectional algorithm: <https://www.unicode.org/reports/tr9/>
//!
//! Boxes take part through `unicode-bidi`, which stands for control characters
//! around them: <https://drafts.csswg.org/css-writing-modes/#unicode-bidi>

use icu_properties::CodePointMapData;
use icu_properties::props::{BidiClass as Class, BidiMirroringGlyph, BidiPairedBracketType};
use std::collections::HashMap;

/// The deepest that text can be nested.
const MAX_DEPTH: u8 = 125;
/// How many brackets can be open at once.
const MAX_BRACKETS: usize = 63;

/// A character, or a control character that only this module sees.
#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub c: char,
    pub class: Class,
}

impl Unit {
    pub fn new(c: char) -> Self {
        Self { c, class: CodePointMapData::<Class>::new().get(c) }
    }

    pub fn control(class: Class) -> Self {
        Self { c: '\0', class }
    }
}

/// The levels of letters without boxes around them. With each goes the direction
/// that it is made to have, if any.
pub fn letter_levels(letters: impl Iterator<Item = (char, Option<bool>)>, rtl: bool) -> Vec<u8> {
    let units: Vec<Unit> = letters
        .map(|(c, forced)| match forced {
            Some(true) => Unit { c, class: Class::RightToLeft },
            Some(false) => Unit { c, class: Class::LeftToRight },
            None => Unit::new(c),
        })
        .collect();
    levels(&units, Some(rtl), rtl).1
}

/// Whether a text may have anything that runs from right to left.
pub fn is_mixed(text: &str) -> bool {
    // No such character has a shorter encoding.
    text.bytes().any(|byte| byte >= 0xd6)
        && text.chars().any(|c| {
            matches!(c, '\u{590}'..='\u{8ff}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}' | '\u{10800}'..='\u{10fff}'
                | '\u{1e800}'..='\u{1efff}')
        })
}

pub fn opens_isolate(class: Class) -> bool {
    matches!(class, Class::LeftToRightIsolate | Class::RightToLeftIsolate | Class::FirstStrongIsolate)
}

/// What the rules for levels look past.
fn is_removed(class: Class) -> bool {
    matches!(
        class,
        Class::LeftToRightEmbedding
            | Class::RightToLeftEmbedding
            | Class::LeftToRightOverride
            | Class::RightToLeftOverride
            | Class::PopDirectionalFormat
            | Class::BoundaryNeutral
    )
}

fn is_neutral(class: Class) -> bool {
    matches!(
        class,
        Class::ParagraphSeparator | Class::SegmentSeparator | Class::WhiteSpace | Class::OtherNeutral
    ) || opens_isolate(class)
        || class == Class::PopDirectionalIsolate
}

/// Whether a strong character runs from right to left.
fn strong(class: Class) -> Option<bool> {
    match class {
        Class::LeftToRight => Some(false),
        Class::RightToLeft | Class::ArabicLetter => Some(true),
        _ => None,
    }
}

/// The same with numbers, which count as part of text from right to left.
fn strong_or_number(class: Class) -> Option<bool> {
    match class {
        Class::EuropeanNumber | Class::ArabicNumber => Some(true),
        class => strong(class),
    }
}

fn direction(rtl: bool) -> Class {
    if rtl { Class::RightToLeft } else { Class::LeftToRight }
}

/// Whether the first strong character of a paragraph runs from right to left,
/// if it has any: <https://www.unicode.org/reports/tr9/#P2>
pub fn first_direction(units: &[Unit]) -> Option<bool> {
    first_outside(units, &isolates(units))
}

fn first_outside(units: &[Unit], pairs: &[Option<usize>]) -> Option<bool> {
    let mut at = 0;
    while let Some(unit) = units.get(at) {
        if let Some(rtl) = strong(unit.class) {
            return Some(rtl);
        }
        at = if opens_isolate(unit.class) { pairs[at].unwrap_or(units.len()) } else { at } + 1;
    }
    None
}

/// The level of a paragraph and of everything in it. Odd levels run from right
/// to left. Without a `base`, the first strong character decides, and
/// `otherwise` if there is none.
pub fn levels(units: &[Unit], base: Option<bool>, otherwise: bool) -> (u8, Vec<u8>) {
    let pairs = isolates(units);
    let base = u8::from(base.or_else(|| first_outside(units, &pairs)).unwrap_or(otherwise));
    let (mut levels, mut classes) = explicit(units, &pairs, base);
    for sequence in sequences(units, &pairs, &levels, base) {
        sequence.resolve(units, &mut levels, &mut classes);
    }
    // What was left out goes along with what is before it. Spaces before a tab
    // or the end belong to the paragraph.
    let mut last = base;
    for (unit, level) in units.iter().zip(&mut levels) {
        if is_removed(unit.class) { *level = last } else { last = *level }
    }
    let mut resets = true;
    for (unit, level) in units.iter().zip(&mut levels).rev() {
        let separates = matches!(unit.class, Class::ParagraphSeparator | Class::SegmentSeparator);
        let is_space = unit.class == Class::WhiteSpace
            || opens_isolate(unit.class)
            || unit.class == Class::PopDirectionalIsolate;
        resets = separates || (resets && (is_space || is_removed(unit.class)));
        if resets {
            *level = base;
        }
    }
    (base, levels)
}

/// The other end of each isolate.
fn isolates(units: &[Unit]) -> Vec<Option<usize>> {
    let mut pairs = vec![None; units.len()];
    let mut open = Vec::new();
    for (at, unit) in units.iter().enumerate() {
        if opens_isolate(unit.class) {
            open.push(at);
        } else if unit.class == Class::PopDirectionalIsolate
            && let Some(start) = open.pop()
        {
            (pairs[start], pairs[at]) = (Some(at), Some(start));
        }
    }
    pairs
}

/// Rules X1 to X8: levels that follow from control characters.
fn explicit(units: &[Unit], pairs: &[Option<usize>], base: u8) -> (Vec<u8>, Vec<Class>) {
    // For each place, the first strong character from there to the end of the
    // isolate around it.
    let mut first: Vec<Option<bool>> = vec![None; units.len() + 1];
    for (at, unit) in units.iter().enumerate().rev() {
        first[at] = match unit.class {
            Class::PopDirectionalIsolate => None,
            class if opens_isolate(class) => pairs[at].and_then(|end| first[end + 1]),
            class => strong(class).or(first[at + 1]),
        };
    }

    struct Status {
        level: u8,
        forced: Option<Class>,
        isolates: bool,
    }
    let mut stack = vec![Status { level: base, forced: None, isolates: false }];
    // Controls that are too deep, and isolates that are not.
    let (mut deep_isolates, mut deep_embeddings, mut isolates) = (0usize, 0usize, 0usize);
    let mut levels = Vec::with_capacity(units.len());
    let mut classes = Vec::with_capacity(units.len());
    for (at, unit) in units.iter().enumerate() {
        let mut class = unit.class;
        if class == Class::PopDirectionalIsolate {
            if deep_isolates > 0 {
                deep_isolates -= 1;
            } else if isolates > 0 {
                deep_embeddings = 0;
                while stack.pop_if(|top| !top.isolates).is_some() {}
                stack.pop();
                isolates -= 1;
            }
        }
        let top = &stack[stack.len() - 1];
        let (level, forced) = (top.level, top.forced);
        let next = |rtl: bool| if rtl { (level + 1) | 1 } else { (level + 2) & !1 };
        match class {
            Class::LeftToRightEmbedding
            | Class::RightToLeftEmbedding
            | Class::LeftToRightOverride
            | Class::RightToLeftOverride => {
                let rtl = matches!(class, Class::RightToLeftEmbedding | Class::RightToLeftOverride);
                let forces = matches!(class, Class::LeftToRightOverride | Class::RightToLeftOverride);
                if next(rtl) <= MAX_DEPTH && deep_isolates == 0 && deep_embeddings == 0 {
                    let forced = forces.then(|| direction(rtl));
                    stack.push(Status { level: next(rtl), forced, isolates: false });
                } else if deep_isolates == 0 {
                    deep_embeddings += 1;
                }
            }
            Class::PopDirectionalFormat => {
                if deep_isolates > 0 {
                } else if deep_embeddings > 0 {
                    deep_embeddings -= 1;
                } else if stack.len() > 1 {
                    stack.pop_if(|top| !top.isolates);
                }
            }
            Class::BoundaryNeutral | Class::ParagraphSeparator => {}
            _ => {
                if opens_isolate(class) {
                    let rtl = match class {
                        Class::FirstStrongIsolate => first[at + 1].unwrap_or(false),
                        class => class == Class::RightToLeftIsolate,
                    };
                    if next(rtl) <= MAX_DEPTH && deep_isolates == 0 && deep_embeddings == 0 {
                        isolates += 1;
                        stack.push(Status { level: next(rtl), forced: None, isolates: true });
                    } else {
                        deep_isolates += 1;
                    }
                }
                class = forced.unwrap_or(class);
            }
        }
        levels.push(if class == Class::ParagraphSeparator { base } else { level });
        classes.push(class);
    }
    (levels, classes)
}

/// Text of one level that belongs together, though isolates may be in between.
struct Sequence {
    places: Vec<usize>,
    level: u8,
    /// Whether what is around it runs from right to left.
    before: bool,
    after: bool,
}

/// Rule X10.
fn sequences(units: &[Unit], pairs: &[Option<usize>], levels: &[u8], base: u8) -> Vec<Sequence> {
    let mut sequences: Vec<Sequence> = Vec::new();
    // Those that go on where the isolate at a place ends.
    let mut waiting: HashMap<usize, usize> = HashMap::new();
    let kept: Vec<usize> = (0..units.len()).filter(|at| !is_removed(units[*at].class)).collect();
    let mut start = 0;
    while start < kept.len() {
        let level = levels[kept[start]];
        let length = kept[start..].iter().take_while(|at| levels[**at] == level).count();
        let end = start + length;
        let (first, last) = (kept[start], kept[end - 1]);
        let known = pairs[first].filter(|_| units[first].class == Class::PopDirectionalIsolate);
        let index = known.and_then(|open| waiting.remove(&open)).unwrap_or_else(|| {
            let before = start.checked_sub(1).map_or(base, |before| levels[kept[before]]);
            let before = level.max(before) % 2 == 1;
            sequences.push(Sequence { places: Vec::new(), level, before, after: false });
            sequences.len() - 1
        });
        sequences[index].places.extend_from_slice(&kept[start..end]);
        let isolates = opens_isolate(units[last].class);
        if isolates && pairs[last].is_some() {
            waiting.insert(last, index);
        }
        let after = kept.get(end).filter(|_| !isolates).map_or(base, |after| levels[*after]);
        sequences[index].after = level.max(after) % 2 == 1;
        start = end;
    }
    sequences
}

impl Sequence {
    fn resolve(&self, units: &[Unit], levels: &mut [u8], all: &mut [Class]) {
        let mut classes: Vec<Class> = self.places.iter().map(|at| all[*at]).collect();
        self.weak(&mut classes);
        self.brackets(units, all, &mut classes);
        self.neutral(&mut classes);
        for (at, class) in self.places.iter().zip(&classes) {
            levels[*at] += match (self.level % 2, *class) {
                (0, Class::RightToLeft) => 1,
                (0, Class::EuropeanNumber | Class::ArabicNumber) => 2,
                (1, Class::LeftToRight | Class::EuropeanNumber | Class::ArabicNumber) => 1,
                _ => 0,
            };
        }
    }

    /// Rules W1 to W7: marks and what goes with numbers.
    fn weak(&self, classes: &mut [Class]) {
        let before = direction(self.before);
        let mut last = before;
        for class in classes.iter_mut() {
            if *class == Class::NonspacingMark {
                *class = match last {
                    last if opens_isolate(last) || last == Class::PopDirectionalIsolate => {
                        Class::OtherNeutral
                    }
                    last => last,
                };
            }
            last = *class;
        }
        let mut last = before;
        for class in classes.iter_mut() {
            if strong(*class).is_some() {
                last = *class;
            }
            *class = match *class {
                Class::EuropeanNumber if last == Class::ArabicLetter => Class::ArabicNumber,
                class => class,
            };
        }
        for class in classes.iter_mut().filter(|class| **class == Class::ArabicLetter) {
            *class = Class::RightToLeft;
        }
        for at in 1..classes.len().saturating_sub(1) {
            let (before, after) = (classes[at - 1], classes[at + 1]);
            let joins = match classes[at] {
                Class::EuropeanSeparator => before == Class::EuropeanNumber,
                Class::CommonSeparator => matches!(before, Class::EuropeanNumber | Class::ArabicNumber),
                _ => false,
            };
            if joins && before == after {
                classes[at] = before;
            }
        }
        let mut start = 0;
        while start < classes.len() {
            let run = classes[start..].iter().take_while(|c| **c == Class::EuropeanTerminator).count();
            let end = start + run;
            let is_number = |at: Option<usize>| {
                at.and_then(|at| classes.get(at)).is_some_and(|class| *class == Class::EuropeanNumber)
            };
            if run > 0 && (is_number(start.checked_sub(1)) || is_number(Some(end))) {
                classes[start..end].fill(Class::EuropeanNumber);
            }
            start = end + 1;
        }
        let mut last = before;
        for class in classes.iter_mut() {
            *class = match *class {
                Class::EuropeanSeparator | Class::EuropeanTerminator | Class::CommonSeparator => {
                    Class::OtherNeutral
                }
                Class::EuropeanNumber if last == Class::LeftToRight => Class::LeftToRight,
                class => class,
            };
            if strong(*class).is_some() {
                last = *class;
            }
        }
    }

    /// Rule N0: both brackets of a pair run in the same direction. `original`
    /// has the classes from before the other rules.
    fn brackets(&self, units: &[Unit], original: &[Class], classes: &mut [Class]) {
        let own = self.level % 2 == 1;
        // Two characters for the same bracket.
        let same = |c| match c {
            '\u{2329}' => '\u{3008}',
            '\u{232a}' => '\u{3009}',
            c => c,
        };
        let data = CodePointMapData::<BidiMirroringGlyph>::new();
        let mut open: Vec<(char, usize)> = Vec::new();
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        for (index, at) in self.places.iter().enumerate() {
            if classes[index] != Class::OtherNeutral {
                continue;
            }
            let bracket = data.get(units[*at].c);
            match bracket.paired_bracket_type {
                BidiPairedBracketType::Open => {
                    if open.len() == MAX_BRACKETS {
                        pairs.clear();
                        break;
                    }
                    open.push((same(bracket.mirroring_glyph.unwrap_or(units[*at].c)), index));
                }
                BidiPairedBracketType::Close => {
                    let c = same(units[*at].c);
                    if let Some(found) = open.iter().rposition(|(close, _)| *close == c) {
                        pairs.push((open[found].1, index));
                        open.truncate(found);
                    }
                }
                _ => {}
            }
        }
        pairs.sort_unstable();
        let (mut done, mut context) = (0, self.before);
        for (start, end) in pairs {
            for class in &classes[done..start] {
                context = strong_or_number(*class).unwrap_or(context);
            }
            done = start;
            let mut inside = classes[start + 1..end].iter().filter_map(|class| strong_or_number(*class));
            let found = match inside.next() {
                None => continue,
                Some(first) if first == own || inside.any(|rtl| rtl == own) => own,
                Some(other) if context == other => other,
                Some(_) => own,
            };
            for bracket in [start, end] {
                classes[bracket] = direction(found);
                // Marks on brackets go along.
                for index in bracket + 1..classes.len() {
                    if original[self.places[index]] != Class::NonspacingMark {
                        break;
                    }
                    classes[index] = direction(found);
                }
            }
        }
    }

    /// Rules N1 and N2: spaces and punctuation take the direction of what is
    /// around them if that agrees.
    fn neutral(&self, classes: &mut [Class]) {
        let mut before = self.before;
        let mut start = 0;
        while start < classes.len() {
            let end = start + classes[start..].iter().take_while(|class| is_neutral(**class)).count();
            let after = classes.get(end).map_or(Some(self.after), |class| strong_or_number(*class));
            let after = after.unwrap_or(self.after);
            let rtl = if before == after { before } else { self.level % 2 == 1 };
            classes[start..end].fill(direction(rtl));
            before = after;
            start = end + 1;
        }
    }
}

/// Rule L2: the order in which things with these levels are shown from left to
/// right.
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let highest = levels.iter().copied().max().unwrap_or(0);
    let lowest = levels.iter().copied().filter(|level| level % 2 == 1).min().unwrap_or(u8::MAX);
    for level in (lowest..=highest).rev() {
        let mut start = 0;
        while start < order.len() {
            let end = start + order[start..].iter().take_while(|at| levels[**at] >= level).count();
            order[start..end].reverse();
            start = end + 1;
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How a text looks. Upper case letters stand for Hebrew ones.
    fn show(text: &str, base: Option<bool>) -> String {
        let hebrew = |c: char| match c {
            'A'..='Z' => char::from_u32(0x5d0 + u32::from(c) - u32::from('A')).unwrap_or(c),
            '>' => '\u{202b}',
            '<' => '\u{202a}',
            '=' => '\u{202c}',
            c => c,
        };
        let units: Vec<Unit> = text.chars().map(|c| Unit::new(hebrew(c))).collect();
        let (_, levels) = levels(&units, base, false);
        let chars: Vec<char> = text.chars().collect();
        visual_order(&levels).into_iter().map(|at| chars[at]).filter(|c| !"<>=".contains(*c)).collect()
    }

    #[test]
    fn orders_text() {
        assert_eq!(show("car is THE CAR in arabic", None), "car is RAC EHT in arabic");
        assert_eq!(show("CAR IS the car IN ENGLISH", None), "HSILGNE NI the car SI RAC");
        assert_eq!(show("he said >IT IS 123, 456, OK=.", None), "he said KO ,456 ,123 SI TI.");
        assert_eq!(
            show("DID YOU SAY 'he said >car MEANS CAR='?", None),
            "?'RAC SNAEM car he said' YAS UOY DID"
        );
        assert_eq!(show("a (B) c", Some(true)), "c )B( a");
        assert_eq!(show("AB (cd) EF", Some(false)), "BA (cd) FE");
        assert_eq!(show("one TWO ", Some(true)), " OWT one");
    }

    #[test]
    fn first_letters_decide() {
        let first = |text: &str| first_direction(&text.chars().map(Unit::new).collect::<Vec<_>>());
        assert_eq!(first("...!"), None);
        assert_eq!(first("1. \u{5d0} a"), Some(true));
        // Not those in an isolate.
        assert_eq!(first("\u{2067}\u{5d0}\u{2069} a"), Some(false));
    }

    #[test]
    fn nesting_ends() {
        let units = [vec![Unit::new('\u{2067}'); 5000], vec![Unit::new('a'); 3]].concat();
        let (_, levels) = levels(&units, None, false);
        assert!(levels.iter().all(|level| *level <= MAX_DEPTH + 1));
    }
}
