//! Finding words in what a page shows.

use crate::geometry::{Around, Placed};
use crate::scroll::{Link, Tree};
use crate::selecting::ends;
use spook_css::Color;
use spook_css::{ComputedStyle, Display, StyleMap, WritingMode};
use spook_dom::{Document, Element, Namespace, NodeId};
use spook_layout::{Fragment, FragmentContent};
use spook_text::{Fonts, TextShaper};
use std::collections::HashMap;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// What to look for in a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    /// What an address names instead of words, in its order.
    pub(crate) directives: Vec<Context>,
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
        (!words.text.is_empty()).then_some(Self { words: words.text, active: None, directives: Vec::new() })
    }

    /// Whether an address names what to look for, and not the user.
    fn is_by_address(&self) -> bool {
        !self.directives.is_empty()
    }

    pub fn has_same_words(&self, other: &Self) -> bool {
        self.words == other.words
    }
}

/// <https://wicg.github.io/scroll-to-text-fragment/#text-directives>
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Context {
    prefix: Option<String>,
    start: String,
    end: Option<String>,
    suffix: Option<String>,
}

/// How many texts an address may name.
const MAX_DIRECTIVES: usize = 32;
/// How many bytes of these are compared with a page in all, which matters for
/// long ones on pages that say the same over and over.
const MAX_COMPARED: usize = 8 * 1024 * 1024;

impl Search {
    /// The texts that the directives of an address name.
    pub fn directives(all: &str) -> Option<Self> {
        if all.len() > 16384 {
            return None;
        }
        let known = all.split('&').filter_map(|part| Context::parse(part.strip_prefix("text=")?));
        let directives: Vec<Context> = known.take(MAX_DIRECTIVES).collect();
        (!directives.is_empty()).then_some(Self { words: String::new(), active: None, directives })
    }
}

impl Context {
    /// Parse separators while they are still distinct from escaped punctuation.
    fn parse(value: &str) -> Option<Self> {
        if value.len() > 4096 {
            return None;
        }
        let term = |raw: &str| {
            if raw.starts_with('-') || raw.ends_with('-') || raw.contains(',') {
                return None;
            }
            let decoded = String::from_utf8(crate::view::url_decode(raw.as_bytes())).ok()?;
            let words = Search::new(decoded.trim())?.words;
            (!words.trim().is_empty()).then_some(words)
        };
        let (prefix, rest) = match value.split_once("-,") {
            Some((prefix, rest)) => (Some(term(prefix)?), rest),
            None => (None, value),
        };
        let (rest, suffix) = match rest.rsplit_once(",-") {
            Some((rest, suffix)) => (rest, Some(term(suffix)?)),
            None => (rest, None),
        };
        let (start, end) = match rest.split_once(',') {
            Some((start, end)) => (start, Some(term(end)?)),
            None => (rest, None),
        };
        Some(Self { prefix, start: term(start)?, end, suffix })
    }

    /// The first part of a text that this names. `boundaries` says where its
    /// words start and end, and `budget` how much may still be compared.
    /// <https://wicg.github.io/scroll-to-text-fragment/#find-a-range-from-a-text-directive>
    fn locate(&self, text: &str, boundaries: &[bool], budget: &mut usize) -> Option<Range<usize>> {
        let mut spend = |bytes: usize| {
            *budget = budget.checked_sub(bytes)?;
            Some(())
        };
        let length = |term: &Option<String>| term.as_ref().map_or(0, String::len);
        let follows = |end: usize| {
            self.suffix.as_ref().map_or(boundaries[end], |suffix| {
                let after = text[end..].trim_start();
                after.starts_with(suffix) && boundaries[text.len() - after.len() + suffix.len()]
            })
        };
        for at in occurrences(text, &self.start, 0) {
            spend(self.start.len() + length(&self.prefix))?;
            let before = text[..at].trim_end();
            let preceded = self.prefix.as_ref().map_or(boundaries[at], |prefix| {
                before.ends_with(prefix) && boundaries[before.len() - prefix.len()]
            });
            let from = at + self.start.len();
            if !preceded {
                continue;
            }
            let Some(end) = &self.end else {
                spend(length(&self.suffix))?;
                if follows(from) {
                    return Some(at..from);
                }
                continue;
            };
            // The suffix belongs to the end, so this has to be a whole word.
            if !boundaries[from] {
                continue;
            }
            for last in occurrences(text, end, from) {
                spend(end.len() + length(&self.suffix))?;
                if boundaries[last] && follows(last + end.len()) {
                    return Some(at..last + end.len());
                }
            }
            // A later start cannot rescue a missing end. Search the tail only once.
            return None;
        }
        None
    }
}

/// Where a text has these words from a place on, even if they overlap.
fn occurrences<'a>(text: &'a str, words: &'a str, from: usize) -> impl Iterator<Item = usize> + 'a {
    let mut next = Some(from);
    std::iter::from_fn(move || {
        let from = next.take()?;
        let at = from + text[from..].find(words)?;
        next = text[at..].chars().next().map(|first| at + first.len_utf8());
        Some(at)
    })
}

/// Where the words of a text start and end, for each byte and its end.
fn boundaries(text: &str) -> Vec<bool> {
    let mut boundaries = vec![false; text.len() + 1];
    for (at, _) in text.split_word_bound_indices() {
        boundaries[at] = true;
    }
    boundaries[text.len()] = true;
    boundaries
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
    /// Only for a navigation match, and only while converting this layout
    /// to source offsets. These addresses must never survive a reflow.
    pub matched: HashMap<*const Fragment, Vec<Range<usize>>>,
    /// The text that a match of a navigation starts in.
    pub first: Option<NodeId>,
    /// The first piece of each find, in the order of the text.
    pub places: Vec<Placed>,
    /// The text of those that only show once something around them opens.
    pub hidden: HashMap<usize, NodeId>,
    /// The element that each find starts in.
    pub holders: Vec<Option<NodeId>>,
    /// By the address of the text.
    marks: HashMap<*const Fragment, Vec<Mark>>,
}

pub const MAX_ARTICLE_MARKS: usize = 2048;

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
        let mut named = Vec::new();
        if search.is_by_address() {
            let (boundaries, mut budget) = (boundaries(&self.text), MAX_COMPARED);
            let texts = search.directives.iter();
            named.extend(texts.filter_map(|text| text.locate(&self.text, &boundaries, &mut budget)));
        }
        let ordinary = self
            .text
            .match_indices(search.words.as_str())
            .take(if search.is_by_address() { 0 } else { usize::MAX })
            .map(|(at, found)| at..at + found.len());
        named
            .into_iter()
            .chain(ordinary)
            .map(|range| self.sources[range.start].start..self.sources[range.end - 1].end)
    }
}

/// A piece of text in a line.
struct Run<'a> {
    /// The text itself, or the box that hides it.
    fragment: &'a Fragment,
    hidden: Option<NodeId>,
    text: &'a str,
    /// Where it starts in the text of its block.
    start: usize,
    around: Around,
    link: Link,
    holder: Option<NodeId>,
}

struct Finder<'a> {
    remaining: usize,
    document: &'a Document,
    styles: &'a StyleMap,
    /// The innermost element around what is looked at.
    holder: Option<NodeId>,
    movers: &'a Tree,
    fonts: &'a Fonts,
    search: &'a Search,
    /// The text of a block so far.
    runs: Vec<Run<'a>>,
    folded: Folded,
    end: usize,
    /// Pieces of what an address names, if these are few enough to be marked.
    pieces: usize,
    finds: Finds,
}

/// What there is to search.
pub struct Place<'a> {
    pub document: &'a Document,
    pub styles: &'a StyleMap,
    pub root: &'a Fragment,
    pub movers: &'a Tree,
}

pub fn find(place: &Place, fonts: &Fonts, search: &Search) -> Finds {
    let Place { document, styles, root, movers } = *place;
    let (runs, folded, finds) = Default::default();
    let remaining = if search.is_by_address() { 1024 * 1024 } else { usize::MAX };
    let mut finder = Finder {
        document,
        styles,
        movers,
        fonts,
        search,
        runs,
        folded,
        end: 0,
        pieces: 0,
        finds,
        remaining,
        holder: None,
    };
    finder.walk(root, Around::default());
    if finder.remaining != 0 {
        finder.finish_block();
    }
    finder.finds
}

/// Whether words go on from what is around a box into it.
fn is_in_line(fragment: &Fragment) -> bool {
    matches!(fragment.content, FragmentContent::Text { .. }) || flows_in_line(&fragment.style)
}

fn flows_in_line(style: &ComputedStyle) -> bool {
    matches!(style.display, Display::Inline | Display::Contents)
        && !style.is_item
        && !style.position.leaves_flow()
}

/// Whether an element shows something else than the text in it.
fn is_replaced(element: &Element) -> bool {
    const NAMES: [&str; 8] = ["audio", "canvas", "iframe", "meter", "object", "progress", "select", "video"];
    element.is_text_control()
        || match element.namespace {
            Namespace::Html => NAMES.contains(&element.name.as_str()),
            Namespace::Svg => true,
            _ => false,
        }
}

/// Whether lines may break between any two of these without a space.
fn is_ideograph(char: char) -> bool {
    matches!(char, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

impl<'a> Finder<'a> {
    fn walk(&mut self, fragment: &'a Fragment, mut around: Around) {
        if self.search.is_by_address() {
            // Charge for empty boxes too. Never match against an artificial EOF.
            self.remaining = self.remaining.saturating_sub(16);
            if self.remaining == 0 {
                return;
            }
        }
        let link = around.enter(self.movers, fragment);
        if let FragmentContent::Text { text, origin, .. } = &fragment.content {
            if self.search.is_by_address() && origin.is_none() {
                self.block_edge();
                return;
            }
            if fragment.style.visible {
                if self.search.is_by_address() {
                    self.remaining = self.remaining.saturating_sub(text.len());
                    if self.remaining == 0 {
                        return;
                    }
                }
                self.add(Run {
                    fragment,
                    hidden: None,
                    text,
                    start: self.end,
                    around,
                    link,
                    holder: self.holder,
                });
            }
            return;
        }
        let inside = around.inside(self.movers, fragment, link);
        let is_apart = !is_in_line(fragment);
        if is_apart {
            self.block_edge();
        }
        let outer = self.holder;
        self.holder = fragment.node.or(outer);
        if fragment.style.skips_content() {
            self.walk_hidden(fragment, around, link);
        }
        for child in &fragment.children {
            self.walk(child, inside(child));
            if self.remaining == 0 {
                return;
            }
        }
        self.holder = outer;
        if is_apart {
            self.block_edge();
        }
    }

    /// Goes through what a box hides until somebody looks for it. As that has no
    /// layout, all of it counts as being where the box is.
    fn walk_hidden(&mut self, fragment: &'a Fragment, around: Around, link: Link) {
        let (document, styles) = (self.document, self.styles);
        let Some(outer) = fragment.node else { return };
        let Some(style) = styles.get(&outer) else { return };
        // The box in a `<details>` hides all but the summary.
        let is_part = !style.skips_content();
        if is_part && style.details_content().is_none() || document.element(outer).is_none_or(is_replaced) {
            return;
        }
        // Nothing stands for the end of a block.
        let mut work: Vec<Option<NodeId>> = Vec::new();
        work.extend(self.content(outer, style, is_part).into_iter().rev().map(Some));
        while let Some(next) = work.pop() {
            let Some(node) = next else {
                self.block_edge();
                continue;
            };
            let text = document.text(node);
            if self.search.is_by_address() {
                self.remaining = self.remaining.saturating_sub(16 + text.map_or(0, str::len));
                if self.remaining == 0 {
                    return;
                }
            }
            if let Some(text) = text {
                let around_it = document.flat_parent(node).and_then(|parent| styles.get(&parent));
                if around_it.is_some_and(|style| style.visible) {
                    self.folded.add(text, self.end);
                    let (start, holder) = (self.end, self.holder);
                    self.runs.push(Run { fragment, hidden: Some(node), text, start, around, link, holder });
                    self.end += text.len();
                }
                continue;
            }
            let Some(element) = document.element(node) else { continue };
            let Some(style) = styles.get(&node).filter(|style| style.display != Display::None) else {
                continue;
            };
            if element.is_html("br") {
                self.folded.space(self.end..self.end);
                continue;
            }
            if !flows_in_line(style) {
                self.block_edge();
                work.push(None);
            }
            if !is_replaced(element) {
                work.extend(self.content(node, style, false).into_iter().rev().map(Some));
            }
        }
    }

    /// What is in an element, without what stays hidden if somebody looks for
    /// it. `is_part` leaves out the summary of a `<details>`.
    fn content(&self, node: NodeId, style: &ComputedStyle, is_part: bool) -> Vec<NodeId> {
        let Some(element) = self.document.element(node) else { return Vec::new() };
        if !is_part && style.skips_content() && !element.is_until_found() {
            return Vec::new();
        }
        let can_open = element.attr("open").is_none()
            && style.details_content().is_some_and(|content| content.display != Display::None);
        let shows_rest = can_open || !style.is_folded();
        let is_wanted = |child: &NodeId| match self.document.is_main_summary(*child) {
            true => !is_part,
            false => shows_rest,
        };
        self.document.flat_children(node).filter(is_wanted).collect()
    }

    fn block_edge(&mut self) {
        if !self.search.is_by_address() {
            self.finish_block();
        } else if !self.folded.text.is_empty() && !self.folded.text.ends_with('\n') {
            // Terms fold all whitespace to spaces. Only context and ranges can
            // cross this separator, which has no source glyph.
            self.folded.push('\n', &(self.end..self.end));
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
            let index = self.finds.places.len();
            let is_active = self.search.active == Some(index);
            let first = self.runs.partition_point(|run| run.start + run.text.len() <= range.start);
            let mut place = None;
            for run in self.runs[first..].iter().take_while(|run| run.start < range.end) {
                let inside = |at: usize| at.clamp(run.start, run.start + run.text.len()) - run.start;
                let part = inside(range.start)..inside(range.end);
                if let Some(node) = run.hidden {
                    if place.is_none() {
                        self.finds.hidden.insert(index, node);
                        place = Some(run.around.place(run.fragment, [0.0; 2], run.link));
                    }
                    continue;
                }
                if self.search.is_by_address() {
                    self.pieces += 1;
                    if self.pieces > MAX_ARTICLE_MARKS {
                        // Still scroll to the start, without painting a partial range.
                        self.finds.matched.clear();
                        if place.is_some() {
                            break;
                        }
                    } else {
                        self.finds.matched.entry(run.fragment).or_default().push(part.clone());
                    }
                    if place.is_none() {
                        if index == 0
                            && let FragmentContent::Text { origin, .. } = &run.fragment.content
                        {
                            self.finds.first = origin.as_ref().map(|origin| origin.node);
                        }
                        let (from, to) = self.extent(run, part);
                        place = Some(run.around.place(run.fragment, [from, to], run.link));
                    }
                    continue;
                }
                let (from, to) = self.extent(run, part);
                let mark = Mark { from, to, is_active };
                self.finds.marks.entry(run.fragment).or_default().push(mark);
                place = place.or_else(|| Some(run.around.place(run.fragment, [from, to], run.link)));
            }
            if place.is_some() {
                self.finds.holders.push(self.runs.get(first).and_then(|run| run.holder));
            }
            self.finds.places.extend(place);
        }
        self.runs.clear();
        self.end = 0;
    }

    /// Where a part of a text starts and ends along its line.
    fn extent(&self, run: &Run, part: Range<usize>) -> (f32, f32) {
        let FragmentContent::Text { shaped, rtl, .. } = &run.fragment.content else { return (0.0, 0.0) };
        let style = &run.fragment.style;
        let font = style.font();
        // Text that was shaped with what is around it.
        let ends = shaped.clusters.as_ref().map(|_| ends(self.fonts, style, Some(shaped), run.text, *rtl));
        let until = |at: usize| match at {
            0 => 0.0,
            at if at == run.text.len() => shaped.width,
            at if let Some(ends) = &ends => {
                ends.get(run.text[..at].chars().count() - 1).copied().unwrap_or(0.0)
            }
            at => self.fonts.shape(&font, &run.text[..at]).width,
        };
        let (from, to) = (until(part.start), until(part.end));
        if *rtl { (shaped.width - to, shaped.width - from) } else { (from, to) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directive_context_and_range_boundaries() {
        let locate = |text: &str, raw: &str| {
            Context::parse(raw)?.locate(text, &boundaries(text), &mut { MAX_COMPARED })
        };
        assert_eq!(locate("a cat no a cat yes", "a-,cat,-yes"), Some(11..14));
        assert_eq!(locate("a,b\nend no end yes", "a%2Cb,end,-yes"), Some(0..14));
        assert_eq!(locate("badcat end", "ad-,cat,end"), None);
        assert_eq!(locate("cat ending", "cat,end"), None);
        assert_eq!(locate("end cat", "cat,end"), None);
        assert_eq!(locate("a\nb", "a%20b"), None);
        assert_eq!(locate("a-b", "a%2Db"), Some(0..3));
        for invalid in ["-,cat", "cat,-", "cat,", "a,b,c", "cat,,end", "cat,%FF"] {
            assert!(Context::parse(invalid).is_none(), "{invalid}");
        }
        assert!(Context::parse(&"x".repeat(4097)).is_none());
        let repeated = "a".repeat(4090);
        let selector = format!("{repeated}-,x");
        assert_eq!(locate(&format!("{repeated} x"), &selector), Some(4091..4092));
        assert_eq!(locate(&format!("{}{repeated} x", "x ".repeat(3000)), &selector), None);
    }

    #[test]
    fn directives_match_what_overlaps_and_only_whole_words() {
        let locate = |text: &str, raw: &str| {
            Context::parse(raw)?.locate(text, &boundaries(text), &mut { MAX_COMPARED })
        };
        // The first of these is rejected, and the next one starts inside of it.
        assert_eq!(locate("a a b b b c", "b%20b,-c"), Some(6..9));
        assert_eq!(locate("foo foo foo bar bar", "foo%20foo-,bar"), Some(12..15));
        assert_eq!(locate("hand and a net", "hand,and%20a"), Some(0..10));
        assert_eq!(locate("caught hand and a net", "caught,and%20a"), Some(0..17));
        // Only a prefix or suffix lets the word next to it go on.
        assert_eq!(locate("fox jumped over", "jum,-ped"), Some(4..7));
        assert_eq!(locate("fox jumped over", "jum-,ped"), Some(7..10));
        assert_eq!(locate("fox jumped over", "jum,over"), None);
        assert_eq!(locate("the quick brown", "quick,ro,-wn"), None);
        assert_eq!(locate("the quick brown", "bro,wn"), None);
        assert_eq!(locate("the quick brown", "quick,bro,-wn"), Some(4..13));
        // What is no escape stands for itself.
        assert_eq!(locate("100 %f", "%F"), Some(4..6));
        assert_eq!(locate("a %", "%"), Some(2..3));
    }

    #[test]
    fn several_directives_are_found_in_the_order_of_the_address() {
        let mut folded = Folded::default();
        folded.add("One two three", 0);
        let found = |all: &str| -> Vec<_> {
            Search::directives(all).map(|search| folded.find(&search).collect()).unwrap_or_default()
        };
        assert_eq!(found("text=three&text=missing&other=1&text=,,&text=one,two"), [8..13, 0..7]);
        assert!(found("text=,,,&other").is_empty());
    }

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
