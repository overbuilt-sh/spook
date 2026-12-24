//! Parts of texts that screen readers go through one by one. Places in a text
//! are counted in characters.

use std::ops::Range;

/// How large the parts are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Character,
    /// With what comes after it, up to the next one.
    Word,
    Sentence,
    /// What ends with a line break of the text itself. See [`line`].
    Line,
    All,
}

/// The part that the character at `at` is in.
pub fn part(text: &str, at: usize, unit: Unit) -> Range<usize> {
    let text: Vec<char> = text.chars().collect();
    let at = at.min(text.len());
    let starts = |index: usize| {
        let Some(before) = index.checked_sub(1).map(|before| text[before]) else { return true };
        match unit {
            Unit::Character => true,
            Unit::Word => {
                let is_word = |c: char| c.is_alphanumeric() || c == '_';
                let now = text[index];
                let joins = |c: char| matches!(c, '\'' | '’' | '.' | ',');
                // What is in a word or a number does not end it.
                let is_inside = is_word(before) && joins(now)
                    || joins(before) && is_word(now) && {
                        index.checked_sub(2).is_some_and(|index| is_word(text[index]))
                    };
                !now.is_whitespace() && !is_inside && !(is_word(before) && is_word(now))
            }
            Unit::Sentence => {
                let mut back = text[..index].iter().rev();
                let spaces = back.by_ref().take_while(|c| c.is_whitespace()).count();
                if text[index].is_whitespace() || before == '\n' {
                    return before == '\n';
                }
                // The end of a sentence can have a quote or a bracket after it.
                let mut ends = text[..index - spaces].iter().rev();
                let last = ends.find(|c| !matches!(c, '"' | '\'' | '”' | '’' | ')' | ']' | '»'));
                match last {
                    Some('.' | '!' | '?' | '…') => spaces > 0,
                    Some('。' | '！' | '？') => true,
                    _ => false,
                }
            }
            Unit::Line => before == '\n',
            Unit::All => false,
        }
    };
    if at == text.len() && (at == 0 || unit == Unit::Character) {
        return at..at;
    }
    let from = (0..=at.min(text.len() - 1)).rev().find(|index| starts(*index)).unwrap_or(0);
    let to = (from + 1..text.len()).find(|index| starts(*index)).unwrap_or(text.len());
    from..to
}

/// The line that the character at `at` is on, if others start there.
pub fn line(text: &str, at: usize, starts: &[usize]) -> Range<usize> {
    let whole = part(text, at, Unit::Line);
    let from = starts.iter().copied().filter(|start| *start <= at).max().unwrap_or(0);
    let to = starts.iter().copied().filter(|start| *start > at).min().unwrap_or(usize::MAX);
    whole.start.max(from)..whole.end.min(to)
}

/// These characters of a text.
pub fn slice(text: &str, range: Range<usize>) -> String {
    text.chars().skip(range.start).take(range.end.saturating_sub(range.start)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(text: &str, unit: Unit) -> Vec<String> {
        let mut found = Vec::new();
        let mut at = 0;
        while at < text.chars().count() {
            let range = part(text, at, unit);
            assert_eq!(range, part(text, range.end - 1, unit), "{text} {at}");
            at = range.end;
            found.push(slice(text, range));
        }
        found
    }

    #[test]
    fn texts_have_words() {
        assert_eq!(parts("It’s 3.5 km, ok", Unit::Word), ["It’s ", "3.5 ", "km, ", "ok"]);
        assert_eq!(parts("a-b", Unit::Word), ["a", "-", "b"]);
    }

    #[test]
    fn texts_have_sentences_and_lines() {
        assert_eq!(
            parts("Hi there. “Go!” Now 3.5 ways", Unit::Sentence),
            ["Hi there. ", "“Go!” ", "Now 3.5 ways"]
        );
        assert_eq!(parts("a\nb c\n", Unit::Line), ["a\n", "b c\n"]);
        assert_eq!(part("", 3, Unit::Word), 0..0);
        assert_eq!(part("ab", 2, Unit::Word), 0..2);
    }
}
