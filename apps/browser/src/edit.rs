//! Editing a line of text, as in the address field.

/// A line of text with a caret and a selection, both in bytes.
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
        self.composing = Some((part.0, self.caret));
        if let Some((from, to)) = selected
            && text.is_char_boundary(from)
            && text.is_char_boundary(to)
        {
            (self.anchor, self.caret) = (part.0 + from, part.0 + to);
        }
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
        self.caret = start + text.len();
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
    pub fn complete(&mut self, rest: &str) {
        self.anchor = self.text.len();
        self.text += rest;
        self.caret = self.text.len();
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

    pub fn put_caret(&mut self, at: usize, extends: bool) {
        (self.is_typing, self.composing) = (false, None);
        self.caret = at.min(self.text.len());
        if !extends {
            self.anchor = self.caret;
        }
    }

    pub fn select(&mut self, start: usize, end: usize) {
        (self.is_typing, self.composing) = (false, None);
        (self.anchor, self.caret) = (start.min(self.text.len()), end.min(self.text.len()));
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// Selects the word at a place, or what is between two.
    pub fn select_word(&mut self, at: usize) {
        let at = at.min(self.text.len());
        let kind = |c: char| c.is_alphanumeric();
        let Some(here) = self.text[at..].chars().next().or_else(|| self.text.chars().next_back()) else {
            return;
        };
        let same = |c: &char| kind(*c) == kind(here);
        let before: usize = self.text[..at].chars().rev().take_while(same).map(char::len_utf8).sum();
        let after: usize = self.text[at..].chars().take_while(same).map(char::len_utf8).sum();
        self.select(at - before, at + after);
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
        let is_word = |c: &char| c.is_alphanumeric();
        let length = |chars: &mut dyn Iterator<Item = char>| chars.map(char::len_utf8).sum::<usize>();
        // The gap before the next word, and the word.
        let word = |chars: Vec<char>| {
            let gap = chars.iter().take_while(|c| !is_word(c)).count();
            let all = gap + chars[gap..].iter().take_while(|c| is_word(c)).count();
            length(&mut chars.into_iter().take(all))
        };
        match step {
            Step::Start => 0,
            Step::End => self.text.len(),
            Step::Left => {
                let marks = length(&mut before.chars().rev().take_while(|c| is_mark(*c)));
                let letter = before[..before.len() - marks].chars().next_back().map_or(0, char::len_utf8);
                self.caret - marks - letter
            }
            Step::Right => {
                let letter = after.chars().next().map_or(0, char::len_utf8);
                self.caret + letter + length(&mut after[letter..].chars().take_while(|c| is_mark(*c)))
            }
            Step::WordLeft => self.caret - word(before.chars().rev().collect()),
            Step::WordRight => self.caret + word(after.chars().collect()),
        }
    }
}

/// Marks that belong to the letter before them.
fn is_mark(c: char) -> bool {
    matches!(u32::from(c), 0x300..=0x36F | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0x200D)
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
}
