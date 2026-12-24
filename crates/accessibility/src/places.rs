//! Where the letters of texts are: on which line and how far along it, and
//! where the user is among them.

use crate::Id;
use serde::{Deserialize, Serialize};

/// Which way the letters of a line go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Way {
    #[default]
    Right,
    Left,
    Down,
}

/// Part of a text that is on one line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// Its first character in the text.
    pub at: u32,
    pub area: [f32; 4],
    pub way: Way,
    /// How far each character goes from where the line starts.
    pub ends: Vec<f32>,
}

impl Line {
    /// Where some of its characters are, or a place between two.
    pub fn part(&self, from: usize, to: usize) -> [f32; 4] {
        let until = |at: usize| match at.checked_sub(1) {
            Some(last) => self.ends.get(last).or(self.ends.last()).copied().unwrap_or(0.0),
            None => 0.0,
        };
        let (from, to) = (until(from), until(to.max(from)));
        let ([x, y, width, height], size) = (self.area, (to - from).max(0.0));
        match self.way {
            Way::Right => [x + from, y, size, height],
            Way::Left => [x + width - to, y, size, height],
            Way::Down => [x, y + from, width, size],
        }
    }
}

/// A place before a character of a text or field, or before something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub id: Id,
    pub at: u32,
}

/// What a layout shows of a text on one line, which can be without some of its
/// spaces and with a hyphen that is not in it.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub text: String,
    pub area: [f32; 4],
    pub way: Way,
    /// For each character of `text`.
    pub ends: Vec<f32>,
}

/// Which character of a text each one of another is that only has other spaces,
/// or hyphens at the ends of lines. `at` is where to start.
fn matching(text: &[char], mut at: usize, other: impl Iterator<Item = char>) -> (Vec<usize>, usize) {
    let mut found = Vec::new();
    for c in other {
        let is_space = c.is_whitespace();
        while !is_space && text.get(at).is_some_and(|own| own.is_whitespace()) {
            at += 1;
        }
        found.push(at);
        let is_same = |own: &char| {
            own.is_whitespace() == is_space && (*own == c || !matches!(c, '-' | '\u{2010}' | '\u{ad}'))
        };
        at += usize::from(text.get(at).is_some_and(is_same));
    }
    (found, at)
}

/// The lines of a text, from what is shown of it.
pub(crate) fn lines(text: &str, shown: Vec<Shown>) -> Vec<Line> {
    let text: Vec<char> = text.chars().collect();
    let mut next = 0;
    let line = |shown: Shown| {
        let (places, after) = matching(&text, next, shown.text.chars());
        next = after;
        let first = places.first().copied().unwrap_or(next);
        let mut ends = Vec::with_capacity(places.len());
        for (place, end) in places.into_iter().zip(shown.ends) {
            ends.resize((place - first + 1).max(ends.len()), end);
            ends[place - first] = end;
        }
        // Not more than there is.
        ends.truncate(text.len().saturating_sub(first));
        Line { at: first as u32, area: shown.area, way: shown.way, ends }
    };
    shown.into_iter().map(line).collect()
}

/// The character of a text that a UTF-16 unit of what the document has is in.
pub(crate) fn place_in(text: &str, source: &str, offset: u32) -> u32 {
    let text: Vec<char> = text.chars().collect();
    let (places, end) = matching(&text, 0, source.chars());
    let mut units = 0;
    for (c, place) in source.chars().zip(places) {
        if units >= offset {
            return place as u32;
        }
        units += c.len_utf16() as u32;
    }
    end as u32
}

/// The UTF-16 unit of what the document has that a character of a text is from.
pub fn source_of(text: &str, source: &str, at: u32) -> u32 {
    let text: Vec<char> = text.chars().collect();
    let (places, _) = matching(&text, 0, source.chars());
    // Spaces that are left out come before it.
    let index = places.iter().rposition(|place| *place == at as usize);
    let index = index.or_else(|| places.iter().position(|place| *place > at as usize));
    source.chars().take(index.unwrap_or(usize::MAX)).map(|c| c.len_utf16() as u32).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str, y: f32) -> Shown {
        let ends: Vec<f32> = (1..=text.chars().count()).map(|n| n as f32 * 10.0).collect();
        let width = ends.last().copied().unwrap_or(0.0);
        Shown { text: text.to_owned(), area: [5.0, y, width, 20.0], way: Way::Right, ends }
    }

    #[test]
    fn lines_can_miss_spaces_and_add_hyphens() {
        let found = lines(
            "one two-three four",
            vec![shown("one", 0.0), shown("two-", 20.0), shown("three four", 40.0)],
        );
        assert_eq!(found.iter().map(|line| line.at).collect::<Vec<_>>(), [0, 4, 8]);
        assert_eq!(found[1].part(1, 2), [15.0, 20.0, 10.0, 20.0]);
        let found = lines("unbroken", vec![shown("un-", 0.0), shown("broken", 20.0)]);
        assert_eq!(found.iter().map(|line| line.at).collect::<Vec<_>>(), [0, 2]);
    }

    #[test]
    fn letters_can_go_the_other_way() {
        let line = Line { at: 0, area: [0.0, 0.0, 30.0, 10.0], way: Way::Left, ends: vec![10.0, 30.0] };
        assert_eq!(line.part(0, 1), [20.0, 0.0, 10.0, 10.0]);
        assert_eq!(line.part(2, 2), [0.0, 0.0, 0.0, 10.0]);
    }

    #[test]
    fn places_go_both_ways() {
        let source = "\n  a 😀\n  bc ";
        assert_eq!(place_in("a 😀 bc", source, 0), 0);
        assert_eq!(place_in("a 😀 bc", source, 7), 3);
        assert_eq!(source_of("a 😀 bc", source, 2), 5);
        assert_eq!(source_of("a 😀 bc", source, 4), 10);
        assert_eq!(place_in("a 😀 bc", source, source_of("a 😀 bc", source, 5)), 5);
    }
}
