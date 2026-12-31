//! Words of scripts that have no spaces between them: Thai, Lao, Khmer and
//! Myanmar. Lines, word steps and double clicks all use the same ones.

use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{WordSegmenter, WordSegmenterBorrowed};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;
use unicode_linebreak::{BreakClass, break_property};

/// Finds words with the models that `Intl.Segmenter` uses as well.
static SEGMENTER: LazyLock<WordSegmenterBorrowed<'static>> =
    LazyLock::new(|| WordSegmenter::new_lstm(WordBreakInvariantOptions::default()));

/// Bytes of text kept before the cache starts over.
const MAX_KEPT: usize = 128 * 1024;

/// Finding words is slow, and the same text is laid out many times.
#[derive(Default)]
struct Cache {
    found: HashMap<Box<str>, Rc<[usize]>>,
    size: usize,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::default();
}

/// Whether words next to this letter can only be told apart by knowing them.
pub fn is_unspaced(c: char) -> bool {
    matches!(
        c,
        '\u{e01}'..='\u{eff}'
            | '\u{1000}'..='\u{109f}'
            | '\u{1780}'..='\u{17ff}'
            | '\u{a9e0}'..='\u{a9ff}'
            | '\u{aa60}'..='\u{aa7f}'
    ) && break_property(c.into()) == BreakClass::ComplexContext
}

/// Whether such letters are on both sides of a place.
pub fn is_inside(text: &str, at: usize) -> bool {
    let (before, after) = text.split_at(at);
    before.chars().next_back().is_some_and(is_unspaced) && after.chars().next().is_some_and(is_unspaced)
}

/// The places between two such words, in order. Those where other text starts
/// are not among them. Nothing is allocated for text without these scripts.
pub fn breaks(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for run in runs(text) {
        found.extend(within(&text[run.clone()]).iter().map(|at| run.start + at));
    }
    found
}

/// The parts of a text that are in these scripts.
fn runs(text: &str) -> impl Iterator<Item = Range<usize>> {
    let text = if text.is_ascii() { "" } else { text };
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, c) = chars.find(|(_, c)| is_unspaced(*c))?;
        let mut end = start + c.len_utf8();
        while let Some((at, c)) = chars.next_if(|(_, c)| is_unspaced(*c)) {
            end = at + c.len_utf8();
        }
        Some(start..end)
    })
}

fn within(run: &str) -> Rc<[usize]> {
    CACHE.with_borrow_mut(|cache| {
        if let Some(found) = cache.found.get(run) {
            return found.clone();
        }
        let ends = SEGMENTER.segment_str(run);
        let found: Rc<[usize]> = ends.filter(|at| (1..run.len()).contains(at)).collect();
        if run.len() <= MAX_KEPT {
            if cache.size + run.len() > MAX_KEPT {
                *cache = Cache::default();
            }
            cache.size += run.len();
            cache.found.insert(run.into(), found.clone());
        }
        found
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_without_spaces_are_found() {
        // Twice, as the second time they are known.
        for _ in 0..2 {
            assert_eq!(breaks("ภาษาไทยภาษาไทย"), [12, 21, 33]);
        }
        assert_eq!(breaks("ab ภาษาไทยภาษาไทย, é"), [15, 24, 36]);
        assert_eq!(breaks("မြန်မာဘာသာစကား"), [12, 18, 30]);
        assert_eq!(breaks("សេចក្ដីប្រកាសជាសកលស្ដីពីសិទ្ធិមនុស្ស"), [39, 48, 54, 72]);
        assert_eq!(breaks("ກ່ຽວກັບສິດຂອງມະນຸດ"), [12, 21, 30, 39]);
    }

    #[test]
    fn other_text_has_none() {
        let known = || CACHE.with_borrow(|cache| cache.found.len());
        let before = known();
        for text in ["", "some words", "é 語文 한국어", "๑๒๓"] {
            assert!(breaks(text).is_empty(), "{text}");
        }
        assert_eq!(known(), before);
        assert!(is_inside("ไทย", 3));
        assert!(!is_inside("ไทย", 0) && !is_inside("ไทยa", 9) && !is_inside("ab", 1));
    }
}
