//! Keyboard positions are between visible characters. Script selections are in
//! UTF-16 units and can also be inside a character.

use crate::dom::text::{byte, length};
use spook_text::words;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// First caret position at or after the requested offset, in bytes and units.
/// Start at the preceding unit so a position inside a surrogate pair works too.
fn edge(text: &str, at: u32) -> (usize, u32) {
    if at == 0 {
        return (0, 0);
    }
    if text.is_ascii() {
        let end = (at as usize).min(text.len());
        return (end, end as u32);
    }
    let mut cursor = GraphemeCursor::new(byte(text, at - 1), text.len(), true);
    let end = cursor.next_boundary(text, 0).ok().flatten().unwrap_or(text.len());
    (end, length(&text[..end]))
}

pub(super) fn caret(text: &str, at: u32) -> u32 {
    edge(text, at).1
}

fn kind(letter: &str) -> (bool, bool) {
    let c = letter.chars().next().unwrap_or_default();
    (c.is_alphanumeric() || c == '_', c.is_whitespace())
}

/// A double click selects adjacent letters of the same kind. At the end of
/// the field, use the last letter instead.
pub(super) fn word_around(text: &str, at: u32) -> (u32, u32) {
    let (pos, at) = edge(text, at);
    let (before, after) = text.split_at(pos);
    let right = after.graphemes(true);
    let left = before.graphemes(true).rev();
    let Some(here) = right.clone().next().or_else(|| left.clone().next()) else { return (0, 0) };
    let class = kind(here);
    let same = |letter: &str| kind(letter) == class;
    let breaks = words::breaks(text);
    let is_break = |at: usize| breaks.binary_search(&at).is_ok();
    let mut start = pos;
    let left = left.take_while(|letter| {
        let is_in = same(letter) && !is_break(start);
        start -= letter.len();
        is_in
    });
    let from = left.map(length).sum::<u32>();
    let mut end = pos;
    let right = right.take_while(|letter| {
        let is_in = same(letter) && (end == pos || !is_break(end));
        end += letter.len();
        is_in
    });
    let to = right.map(length).sum::<u32>();
    (at - from, at + to)
}

/// One letter, or the gap to the next word and that word. `is_break` is for
/// words without a gap, after a number of bytes.
fn distance<'a>(letters: impl Iterator<Item = &'a str>, word: bool, is_break: impl Fn(usize) -> bool) -> u32 {
    let mut in_word = false;
    let mut units = 0;
    let mut bytes = 0;
    for letter in letters {
        if word {
            let is_word = kind(letter).0;
            if in_word && (!is_word || is_break(bytes)) {
                break;
            }
            in_word = is_word;
        }
        units += length(letter);
        bytes += letter.len();
        if !word {
            break;
        }
    }
    units
}

/// Both ends of a step, so deletion uses the same positions as movement.
pub(super) fn travel(text: &str, at: u32, forward: bool, word: bool) -> (u32, u32) {
    let (pos, at) = edge(text, at);
    let breaks = if word { words::breaks(text) } else { Vec::new() };
    let is_break = |at: usize| breaks.binary_search(&at).is_ok();
    let next = if forward {
        at + distance(text[pos..].graphemes(true), word, |bytes| is_break(pos + bytes))
    } else {
        at - distance(text[..pos].graphemes(true).rev(), word, |bytes| is_break(pos - bytes))
    };
    (at, next)
}

/// Keep the column in characters even when one line has longer UTF-16 sequences.
pub(super) fn another_line(text: &str, at: u32, down: bool) -> u32 {
    let (pos, _) = edge(text, at);
    let (above, line) = text[..pos].rsplit_once('\n').map_or(("", &text[..pos]), |(a, b)| (a, b));
    let column = line.graphemes(true).count();
    let (start, next) = if down {
        let Some((_, rest)) = text[pos..].split_once('\n') else { return length(text) };
        (text.len() - rest.len(), rest.split('\n').next().unwrap_or_default())
    } else {
        let previous = above.rsplit('\n').next().unwrap_or_default();
        (above.len() - previous.len(), previous)
    };
    let offset = next.grapheme_indices(true).nth(column).map_or(next.len(), |(i, _)| i);
    length(&text[..start + offset])
}
