//! Finding words in what a page shows.

use crate::geometry::{Around, Placed};
use crate::scroll::{Link, Tree};
use spook_css::Color;
use spook_css::{Display, WritingMode};
use spook_layout::{Fragment, FragmentContent};
use spook_text::{Fonts, TextShaper};
use std::collections::HashMap;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// What to look for in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    pub directive: bool,
    /// As [`fold`] makes them.
    pub words: String,
    /// The place that the user is at, if it is in this document.
    pub active: Option<usize>,
}

impl Search {
    /// There is nothing to look for in empty text.
    pub fn new(text: &str) -> Option<Self> {
        let mut words = Folded::default();
        words.add(text, 0);
        (!words.text.is_empty()).then_some(Self { words: words.text, active: None, directive: false })
    }

    pub fn has_same_words(&self, other: &Self) -> bool {
        self.words == other.words
    }
}

/// Part of a text that was found, along its line.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub from: f32,
    pub to: f32,
    pub is_active: bool,
}

/// Where a search found something.
#[derive(Debug, Default)]
pub struct Finds {
    /// The first piece of each find, in the order of the text.
    pub places: Vec<Placed>,
    /// By the address of the text.
    marks: HashMap<*const Fragment, Vec<Mark>>,
}

impl Finds {
    pub fn marks(&self, fragment: &Fragment) -> &[Mark] {
        self.marks.get(&std::ptr::from_ref(fragment)).map_or(&[], Vec::as_slice)
    }
}

/// Behind what was found.
pub const MARK: Color = Color { r: 255, g: 224, b: 102, a: 255 };
/// Behind the one that the user is at.
pub const ACTIVE: Color = Color { r: 255, g: 159, b: 67, a: 255 };
/// Text on both.
pub const INK: Color = Color { r: 29, g: 29, b: 31, a: 255 };

/// Text without the differences that do not matter to someone who searches,
/// and where each byte of it comes from.
#[derive(Default)]
struct Folded {
    text: String,
    sources: Vec<Range<usize>>,
}

impl Folded {
    /// `at` is where the text starts in the whole.
    fn add(&mut self, text: &str, at: usize) {
        for (start, char) in text.char_indices() {
            let source = at + start..at + start + char.len_utf8();
            match char {
                '\u{ad}' | '\u{200b}' | '\u{2060}' => {}
                _ if char.is_whitespace() => self.space(source),
                '‘' | '’' => self.push('\'', &source),
                '“' | '”' => self.push('"', &source),
                _ => char.to_lowercase().for_each(|char| self.push(char, &source)),
            }
        }
    }

    fn space(&mut self, source: Range<usize>) {
        if !self.text.ends_with(' ') {
            self.push(' ', &source);
        }
    }

    fn push(&mut self, char: char, source: &Range<usize>) {
        self.text.push(char);
        self.sources.resize(self.text.len(), source.clone());
    }

    /// The parts of the whole that have these words.
    fn find(&self, search: &Search) -> impl Iterator<Item = Range<usize>> {
        let mut boundaries = self.text.split_word_bound_indices().map(|(at, _)| at).peekable();
        let mut boundary = move |index| {
            while boundaries.peek().is_some_and(|&pos| pos < index) {
                boundaries.next();
            }
            index == self.text.len() || boundaries.peek() == Some(&index)
        };
        self.text.match_indices(search.words.as_str()).filter_map(move |(at, found)| {
            let end = at + found.len();
            if search.directive && !(boundary(at) && boundary(end)) {
                return None;
            }
            Some(self.sources[at].start..self.sources[end - 1].end)
        })
    }
}

/// A piece of text in a line.
struct Run<'a> {
    fragment: &'a Fragment,
    text: &'a str,
    /// Where it starts in the text of its block.
    start: usize,
    around: Around,
    link: Link,
}

struct Finder<'a> {
    movers: &'a Tree,
    fonts: &'a Fonts,
    search: &'a Search,
    /// The text of a block so far.
    runs: Vec<Run<'a>>,
    folded: Folded,
    end: usize,
    finds: Finds,
}

pub fn find(root: &Fragment, movers: &Tree, fonts: &Fonts, search: &Search) -> Finds {
    let (runs, folded, finds) = Default::default();
    let mut finder = Finder { movers, fonts, search, runs, folded, end: 0, finds };
    finder.walk(root, Around::default());
    finder.finish_block();
    finder.finds
}

/// Whether words go on from what is around a box into it.
fn is_in_line(fragment: &Fragment) -> bool {
    let style = &fragment.style;
    let is_text = matches!(fragment.content, FragmentContent::Text { .. });
    is_text || style.display == Display::Inline && !style.is_item && !style.position.leaves_flow()
}

/// Whether lines may break between any two of these without a space.
fn is_ideograph(char: char) -> bool {
    matches!(char, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

impl<'a> Finder<'a> {
    fn walk(&mut self, fragment: &'a Fragment, mut around: Around) {
        let link = around.enter(self.movers, fragment);
        if let FragmentContent::Text { text, origin, .. } = &fragment.content {
            if self.search.directive && origin.is_none() {
                self.finish_block();
                return;
            }
            if fragment.style.visible {
                self.add(Run { fragment, text, start: self.end, around, link });
            }
            return;
        }
        around.go_inside(self.movers, fragment, link);
        let is_apart = !is_in_line(fragment);
        if is_apart {
            self.finish_block();
        }
        for child in &fragment.children {
            self.walk(child, around);
        }
        if is_apart {
            self.finish_block();
        }
    }

    fn add(&mut self, run: Run<'a>) {
        if let Some(last) = self.runs.last() {
            let top = |run: &Run| run.around.corner()[1];
            let is_below = top(&run) >= top(last) + last.fragment.rect.height * 0.7;
            let breaks_word = last.text.ends_with(|c| c == '-' || is_ideograph(c));
            if is_below && !breaks_word && last.fragment.style.writing == WritingMode::HorizontalTb {
                self.folded.space(self.end..self.end);
            }
        }
        self.folded.add(run.text, self.end);
        self.end += run.text.len();
        self.runs.push(run);
    }

    fn finish_block(&mut self) {
        let folded = std::mem::take(&mut self.folded);
        for range in folded.find(self.search) {
            if self.search.directive && !self.finds.places.is_empty() {
                break;
            }
            let index = self.finds.places.len();
            let is_active = self.search.active == Some(index);
            let first = self.runs.partition_point(|run| run.start + run.text.len() <= range.start);
            let mut place = None;
            for run in self.runs[first..].iter().take_while(|run| run.start < range.end) {
                let inside = |at: usize| at.clamp(run.start, run.start + run.text.len()) - run.start;
                let (from, to) = self.extent(run, inside(range.start)..inside(range.end));
                let mark = Mark { from, to, is_active };
                self.finds.marks.entry(run.fragment).or_default().push(mark);
                place = place.or_else(|| Some(run.around.place(run.fragment, [from, to], run.link)));
            }
            self.finds.places.extend(place);
        }
        self.runs.clear();
        self.end = 0;
    }

    /// Where a part of a text starts and ends along its line.
    fn extent(&self, run: &Run, part: Range<usize>) -> (f32, f32) {
        let FragmentContent::Text { shaped, rtl, .. } = &run.fragment.content else { return (0.0, 0.0) };
        let font = run.fragment.style.font();
        let until = |at: usize| match at {
            0 => 0.0,
            at if at == run.text.len() => shaped.width,
            at => self.fonts.shape(&font, &run.text[..at]).width,
        };
        let (from, to) = (until(part.start), until(part.end));
        if *rtl { (shaped.width - to, shaped.width - from) } else { (from, to) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, words: &str) -> Vec<(usize, usize)> {
        let mut folded = Folded::default();
        folded.add(text, 0);
        let Some(search) = Search::new(words) else { return Vec::new() };
        folded.find(&search).map(|range| (range.start, range.end)).collect()
    }

    #[test]
    fn small_differences_do_not_matter() {
        assert_eq!(found("Ghosts, gHOST", "Ghost"), [(0, 5), (8, 13)]);
        assert_eq!(found("don’t", "don't"), [(0, 7)]);
        assert_eq!(found("a \n\u{a0} b", "a b"), [(0, 7)]);
        assert_eq!(found("soft\u{ad}ware", "software"), [(0, 10)]);
        // The dot of this letter becomes one of its own.
        assert_eq!(found("İx", "x"), [(2, 3)]);
        assert!(found("anything", "").is_empty());
    }
}
