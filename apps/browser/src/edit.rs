//! Editing a line of text, as in the address field.

use std::iter::Peekable;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// A line of text with a caret and a selection, in bytes at grapheme boundaries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit {
    text: String,
    /// The end of the selection that stays where it is.
    anchor: usize,
    caret: usize,
    before: Vec<(String, usize)>,
    undone: Vec<(String, usize)>,
    /// Whether the last change was typed, so that the next one goes with it.
    is_typing: bool,
    /// The part of the text that an input method still changes.
    composing: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

/// Changes that can be taken back.
const MAX_UNDO: usize = 100;
/// Nobody types more than this, but some paste it.
const MAX_LENGTH: usize = 1 << 16;

impl From<&str> for Edit {
    fn from(text: &str) -> Self {
        Self { text: text.to_owned(), anchor: text.len(), caret: text.len(), ..Self::default() }
    }
}

impl Edit {
    /// A text that typing replaces.
    pub fn selected(text: &str) -> Self {
        Self { anchor: 0, ..text.into() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// Where the selection starts and ends.
    pub fn selection(&self) -> (usize, usize) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    pub fn selected_text(&self) -> &str {
        let (start, end) = self.selection();
        &self.text[start..end]
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    pub fn composing(&self) -> Option<(usize, usize)> {
        self.composing
    }

    /// Shows text that an input method is still changing, and which part of it
    /// is selected. Nothing is left of what is empty.
    pub fn compose(&mut self, text: &str, selected: Option<(usize, usize)>) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if self.text.len() + text.len() > MAX_LENGTH || (text.is_empty() && self.composing.is_none()) {
            return;
        }
        let part = self.composing.unwrap_or_else(|| {
            self.remember(false);
            self.selection()
        });
        self.put(part, &text);
        if text.is_empty() {
            return;
        }
        if let Some((from, to)) = selected
            && text.is_char_boundary(from)
            && text.is_char_boundary(to)
        {
            self.select(part.0 + from, part.0 + to);
        }
        // Replace exactly the preedit bytes, even when they join a neighboring grapheme.
        self.composing = Some((part.0, part.0 + text.len()));
    }

    /// Ends that with the text that was meant.
    pub fn commit(&mut self, text: &str) {
        if self.composing.is_none() {
            return self.insert(text);
        }
        self.compose(text, None);
        self.composing = None;
    }

    fn remember(&mut self, is_typing: bool) {
        self.undone.clear();
        if !(is_typing && self.is_typing) {
            if self.before.len() == MAX_UNDO {
                self.before.remove(0);
            }
            self.before.push((self.text.clone(), self.caret));
        }
        self.is_typing = is_typing;
    }

    fn put(&mut self, (start, end): (usize, usize), text: &str) {
        self.composing = None;
        self.text.replace_range(start..end, text);
        // Inserting a joiner or removing a separator can join the two sides.
        self.caret = self.boundary(start + text.len(), true);
        self.anchor = self.caret;
    }

    /// Puts text in place of the selection. Line breaks and other control
    /// characters are left out.
    pub fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if text.is_empty() || self.text.len() + text.len() > MAX_LENGTH {
            return;
        }
        self.remember(text.chars().count() == 1);
        self.put(self.selection(), &text);
    }

    /// Adds what the text is probably going to be. It is selected, so typing goes
    /// on as if it was not there.
    pub fn complete(&mut self, rest: &str) -> bool {
        let start = self.text.len();
        self.text += rest;
        // Reject a suffix that cannot be replaced without losing typed text.
        if self.boundary(start, false) != start {
            self.text.truncate(start);
            return false;
        }
        self.anchor = start;
        self.caret = self.text.len();
        true
    }

    /// Deletes the selection or, without one, up to where a step leads.
    pub fn delete(&mut self, step: Step) {
        let range = if self.has_selection() {
            self.selection()
        } else {
            let to = self.after(step);
            (self.caret.min(to), self.caret.max(to))
        };
        if range.0 != range.1 {
            self.remember(false);
            self.put(range, "");
        }
    }

    /// Moves the caret, and the selection with it if `extends`.
    pub fn go(&mut self, step: Step, extends: bool) {
        (self.is_typing, self.composing) = (false, None);
        let (start, end) = self.selection();
        self.caret = match step {
            Step::Left if self.has_selection() && !extends => start,
            Step::Right if self.has_selection() && !extends => end,
            step => self.after(step),
        };
        if !extends {
            self.anchor = self.caret;
        }
    }

    /// Keeps a boundary as is, otherwise goes to the requested edge of the grapheme.
    fn boundary(&self, at: usize, forward: bool) -> usize {
        let text = self.text();
        let at = if forward { text.ceil_char_boundary(at) } else { text.floor_char_boundary(at) };
        // The cursor has the whole line, so it never needs another chunk.
        let mut cursor = GraphemeCursor::new(at, text.len(), true);
        if cursor.is_boundary(text, 0).unwrap() {
            at
        } else if forward {
            cursor.next_boundary(text, 0).unwrap().unwrap_or(text.len())
        } else {
            cursor.prev_boundary(text, 0).unwrap().unwrap_or(0)
        }
    }

    pub fn put_caret(&mut self, at: usize, extends: bool) {
        self.select(if extends { self.anchor } else { at }, at);
    }

    pub fn select(&mut self, start: usize, end: usize) {
        (self.is_typing, self.composing) = (false, None);
        // Expand a nonempty selection to whole graphemes, preserving its direction.
        self.anchor = self.boundary(start, start > end);
        self.caret = self.boundary(end, end > start);
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// Selects the word at a place, or what is between two.
    pub fn select_word(&mut self, at: usize) {
        let at = self.boundary(at, false);
        let (before, after) = self.text.split_at(at);
        let mut before = before.graphemes(true).rev().peekable();
        let mut after = after.graphemes(true).peekable();
        let Some(here) = after.peek().or(before.peek()) else { return };
        let word = is_word(here);
        self.select(at - run(&mut before, word), at + run(&mut after, word));
    }

    pub fn undo(&mut self) {
        if let Some((text, caret)) = self.before.pop() {
            self.undone.push((std::mem::replace(&mut self.text, text), self.caret));
            self.put_caret(caret, false);
        }
    }

    pub fn redo(&mut self) {
        if let Some((text, caret)) = self.undone.pop() {
            self.before.push((std::mem::replace(&mut self.text, text), self.caret));
            self.put_caret(caret, false);
        }
    }

    fn after(&self, step: Step) -> usize {
        let (before, after) = self.text.split_at(self.caret);
        match step {
            Step::Start => 0,
            Step::End => self.text.len(),
            Step::Left => self.caret - before.graphemes(true).next_back().map_or(0, str::len),
            Step::Right => self.caret + after.graphemes(true).next().map_or(0, str::len),
            Step::WordLeft => self.caret - word_step(before.graphemes(true).rev()),
            Step::WordRight => self.caret + word_step(after.graphemes(true)),
        }
    }
}

fn is_word(grapheme: &str) -> bool {
    grapheme.chars().any(char::is_alphanumeric)
}

/// The byte length of consecutive letters and digits, or of the gap between words.
fn run<'a>(letters: &mut Peekable<impl Iterator<Item = &'a str>>, word: bool) -> usize {
    let mut length = 0;
    while let Some(letter) = letters.next_if(|letter| is_word(letter) == word) {
        length += letter.len();
    }
    length
}

/// Cross the gap, then the word, in either direction.
fn word_step<'a>(letters: impl Iterator<Item = &'a str>) -> usize {
    let mut letters = letters.peekable();
    run(&mut letters, false) + run(&mut letters, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_replaces_the_selection_and_can_be_undone() {
        let mut edit = Edit::selected("https://example.org/");
        edit.insert("a");
        edit.insert("b\n");
        assert_eq!((edit.text(), edit.caret()), ("ab", 2));
        edit.undo();
        assert_eq!(edit.text(), "https://example.org/");
        edit.redo();
        assert_eq!(edit.text(), "ab");
    }

    #[test]
    fn input_methods_change_text_until_it_is_right() {
        let mut edit = Edit::from("ab");
        edit.go(Step::Left, false);
        edit.compose("に", Some((3, 3)));
        edit.compose("にほん", Some((0, 3)));
        assert_eq!((edit.text(), edit.composing(), edit.selection()), ("aにほんb", Some((1, 10)), (1, 4)));
        edit.commit("日本");
        assert_eq!((edit.text(), edit.composing(), edit.selection()), ("a日本b", None, (7, 7)));
        edit.undo();
        assert_eq!(edit.text(), "ab");
        // Given up
        edit.compose("x", None);
        edit.compose("", None);
        assert_eq!((edit.text(), edit.composing()), ("ab", None));
        edit.commit("é");
        assert_eq!(edit.text(), "aéb");
    }

    #[test]
    fn carets_move_by_letters_and_words() {
        let mut edit = Edit::from("one two.e\u{301}x");
        edit.go(Step::Left, false);
        edit.go(Step::Left, false);
        assert_eq!(edit.caret(), 8);
        edit.go(Step::Right, false);
        assert_eq!(edit.caret(), 11);
        edit.go(Step::WordLeft, false);
        edit.go(Step::WordLeft, true);
        assert_eq!(edit.selected_text(), "two.");
        edit.go(Step::Left, false);
        assert_eq!((edit.caret(), edit.has_selection()), (4, false));
        edit.delete(Step::Start);
        assert_eq!((edit.text(), edit.caret()), ("two.e\u{301}x", 0));
        edit.delete(Step::WordRight);
        assert_eq!(edit.text(), ".e\u{301}x");
    }

    #[test]
    fn double_clicks_select_words() {
        let mut edit = Edit::from("https://example.org");
        edit.select_word(10);
        assert_eq!(edit.selected_text(), "example");
        edit.select_word(19);
        assert_eq!(edit.selected_text(), "org");
        let mut empty = Edit::default();
        empty.select_word(0);
        assert!(!empty.has_selection());
    }

    #[test]
    fn graphemes_move_select_and_delete_in_one_step() {
        for letter in ["ن\u{64e}\u{651}", "e\u{301}", "क्ष", "🇱🇧", "👩🏽\u{200d}💻"] {
            let text = format!("a{letter}b");
            let mut edit = Edit::from(text.as_str());
            edit.go(Step::Left, false);
            edit.go(Step::Left, true);
            assert_eq!((edit.selected_text(), edit.caret()), (letter, 1));
            edit.go(Step::Right, false);
            edit.go(Step::Left, false);
            assert_eq!(edit.caret(), 1);
            edit.go(Step::Right, true);
            assert_eq!((edit.selected_text(), edit.caret()), (letter, 1 + letter.len()));
            edit.go(Step::Left, false);
            edit.delete(Step::Right);
            assert_eq!((edit.text(), edit.caret()), ("ab", 1));
            edit.undo();
            edit.go(Step::Right, false);
            edit.delete(Step::Left);
            assert_eq!((edit.text(), edit.caret()), ("ab", 1));
        }
    }

    #[test]
    fn graphemes_stay_in_their_words_and_gaps() {
        let first = "cafe\u{301}";
        let gap = ".🇱🇧👩🏽\u{200d}💻";
        let last = "ب\u{64e}يت";
        let text = format!("{first}{gap}{last}");
        let mut edit = Edit::from(text.as_str());
        edit.go(Step::Start, false);
        edit.go(Step::WordRight, false);
        assert_eq!(edit.caret(), first.len());
        edit.go(Step::WordRight, true);
        assert_eq!(edit.selected_text(), format!("{gap}{last}"));
        edit.go(Step::Right, false);
        edit.go(Step::WordLeft, false);
        edit.go(Step::WordLeft, true);
        assert_eq!(edit.selected_text(), format!("{first}{gap}"));
        edit.go(Step::Right, false);
        edit.delete(Step::WordLeft);
        assert_eq!(edit.text(), last);
        edit.undo();
        edit.go(Step::Start, false);
        edit.go(Step::WordRight, false);
        edit.delete(Step::WordRight);
        assert_eq!(edit.text(), first);
    }

    #[test]
    fn graphemes_cover_partial_byte_ranges_and_double_clicks() {
        let mut edit = Edit::from("ae\u{301}b🇯🇵c");
        edit.select_word("ae".len());
        assert_eq!(edit.selected_text(), "ae\u{301}b");
        let start = "ae\u{301}b".len();
        let end = start + "🇯🇵".len();
        edit.select_word(start + 1);
        assert_eq!(edit.selected_text(), "🇯🇵");
        edit.put_caret(start + 4, false);
        assert_eq!(edit.selection(), (start, start));
        edit.put_caret(end - 1, true);
        assert_eq!(edit.selection(), (start, end));
        edit.select(end - 1, start + 1);
        assert_eq!((edit.selected_text(), edit.caret()), ("🇯🇵", start));
        edit.insert("d");
        assert_eq!(edit.text(), "ae\u{301}bdc");
        edit.put_caret(usize::MAX, false);
        assert_eq!(edit.caret(), edit.text().len());
    }

    #[test]
    fn graphemes_can_join_across_an_edit_and_be_undone() {
        let mut edit = Edit::from("🇱-🇧x");
        edit.put_caret("🇱".len(), false);
        edit.delete(Step::Right);
        assert_eq!((edit.text(), edit.caret()), ("🇱🇧x", "🇱🇧".len()));
        edit.undo();
        assert_eq!((edit.text(), edit.caret()), ("🇱-🇧x", "🇱".len()));
        edit.redo();
        edit.delete(Step::Left);
        assert_eq!(edit.text(), "x");

        let mut edit = Edit::from("👩💻");
        edit.put_caret("👩".len(), false);
        edit.insert("\u{200d}");
        assert_eq!(edit.caret(), edit.text().len());
        edit.delete(Step::Left);
        assert_eq!(edit.text(), "");
    }

    #[test]
    fn graphemes_joined_by_preedit_keep_the_exact_replacement_range() {
        let mut edit = Edit::from("👩💻");
        let start = "👩".len();
        let joiner = "\u{200d}";
        edit.put_caret(start, false);
        edit.compose(joiner, None);
        assert_eq!(edit.composing(), Some((start, start + joiner.len())));
        assert_eq!(edit.caret(), edit.text().len());
        edit.compose("", None);
        assert_eq!((edit.text(), edit.caret()), ("👩💻", start));
        edit.compose(joiner, Some((0, joiner.len())));
        edit.commit("x");
        assert_eq!(edit.text(), "👩x💻");
        edit.undo();
        assert_eq!(edit.text(), "👩💻");
    }

    #[test]
    fn graphemes_in_the_typed_prefix_survive_completion() {
        let mut edit = Edit::from("cafe");
        assert!(!edit.complete("\u{301}.org"));
        assert_eq!((edit.text(), edit.has_selection()), ("cafe", false));
        edit.insert("\u{301}");
        assert!(edit.complete(".org"));
        assert_eq!(edit.selected_text(), ".org");
        edit.insert("s");
        assert_eq!(edit.text(), "cafe\u{301}s");
    }
}
