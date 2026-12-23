//! `Segmenter`: finding the characters, words and sentences of a text.

use std::cell::Cell;
use std::rc::Rc;

use icu_segmenter::options::{SentenceBreakOptions, WordBreakOptions};
use icu_segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};

use super::{choices, locale};
use crate::string::JsString;

choices! {
    Granularity { Grapheme = "grapheme", Word = "word", Sentence = "sentence" }
}

#[derive(Debug)]
pub struct Segmenter {
    pub locale: String,
    pub granularity: Granularity,
    rules: Rules,
}

#[derive(Debug)]
enum Rules {
    Grapheme,
    Word(Box<WordSegmenter>),
    Sentence(Box<SentenceSegmenter>),
}

/// A text and the positions where its segments end.
#[derive(Debug)]
pub struct Segments {
    pub text: JsString,
    pub granularity: Granularity,
    ends: Vec<Segment>,
}

/// What a script goes through segment by segment.
#[derive(Debug)]
pub struct SegmentIterator {
    pub segments: Rc<Segments>,
    pub position: Cell<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub end: usize,
    /// Whether it is a word or number, and not what is between those.
    pub is_word_like: bool,
}

impl Segmenter {
    pub fn new(locale: String, data: &str, granularity: Granularity) -> Self {
        let id = locale::canonicalize(data).map(|locale| locale.tag.id);
        let rules = match granularity {
            Granularity::Grapheme => Rules::Grapheme,
            Granularity::Word => {
                let mut options = WordBreakOptions::default();
                options.content_locale = id.as_ref();
                WordSegmenter::try_new_auto(options)
                    .map_or(Rules::Grapheme, |rules| Rules::Word(Box::new(rules)))
            }
            Granularity::Sentence => {
                let mut options = SentenceBreakOptions::default();
                options.content_locale = id.as_ref();
                let rules = SentenceSegmenter::try_new(options);
                rules.map_or(Rules::Grapheme, |rules| Rules::Sentence(Box::new(rules)))
            }
        };
        Self { locale, granularity, rules }
    }

    pub fn segment(&self, text: JsString) -> Segments {
        let units = text.to_units();
        let plain = |end| Segment { end, is_word_like: false };
        let ends: Vec<Segment> = match &self.rules {
            Rules::Grapheme => GraphemeClusterSegmenter::new().segment_utf16(&units).map(plain).collect(),
            Rules::Word(rules) => {
                let found = rules.as_borrowed().segment_utf16(&units).iter_with_word_type();
                let mut start = 0;
                let segments = found.map(|(end, kind)| {
                    // The kind is wrong for some words that are found with a dictionary.
                    let units = units[start..end].iter().copied();
                    let has_letters =
                        || char::decode_utf16(units).any(|c| c.is_ok_and(char::is_alphanumeric));
                    start = end;
                    Segment { end, is_word_like: kind.is_word_like() || has_letters() }
                });
                segments.collect()
            }
            Rules::Sentence(rules) => rules.as_borrowed().segment_utf16(&units).map(plain).collect(),
        };
        // The start of the text is a boundary as well.
        let ends = ends.into_iter().filter(|segment| segment.end > 0).collect();
        Segments { text, granularity: self.granularity, ends }
    }
}

impl Segments {
    /// The segment that a position is in, and where it starts.
    pub fn containing(&self, position: usize) -> Option<(usize, Segment)> {
        let index = self.ends.partition_point(|segment| segment.end <= position);
        let start = index.checked_sub(1).map_or(0, |before| self.ends[before].end);
        Some((start, *self.ends.get(index)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(locale: &str, granularity: Granularity, text: &str) -> Vec<String> {
        let segmenter = Segmenter::new(locale.to_owned(), locale, granularity);
        let segments = segmenter.segment(text.into());
        let mut out = Vec::new();
        let mut position = 0;
        while let Some((start, segment)) = segments.containing(position) {
            out.push(segments.text.slice(start, segment.end).to_string());
            position = segment.end;
        }
        out
    }

    #[test]
    fn texts_have_segments() {
        assert_eq!(split("en", Granularity::Grapheme, "e\u{301}👨‍👩‍👧🇫🇷!"), ["e\u{301}", "👨‍👩‍👧", "🇫🇷", "!"]);
        assert_eq!(split("en", Granularity::Word, "Can't stop"), ["Can't", " ", "stop"]);
        assert_eq!(split("ja", Granularity::Word, "東京に行く"), ["東京", "に", "行く"]);
        assert_eq!(split("en", Granularity::Sentence, "Hi! How are you?"), ["Hi! ", "How are you?"]);
        assert!(split("en", Granularity::Word, "").is_empty());
        let words = Segmenter::new("ja".to_owned(), "ja", Granularity::Word).segment("東京に行く。".into());
        assert_eq!(
            words.ends.iter().map(|word| word.is_word_like).collect::<Vec<_>>(),
            [true, true, true, false]
        );
    }
}
