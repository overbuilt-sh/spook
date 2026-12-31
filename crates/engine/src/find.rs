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
    pub(crate) directive: Option<Context>,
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
        (!words.text.is_empty()).then_some(Self { words: words.text, active: None, directive: None })
    }

    pub fn has_same_words(&self, other: &Self) -> bool {
        self.words == other.words
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Context {
    prefix: Option<String>,
    end: Option<String>,
    suffix: Option<String>,
}

impl Search {
    /// The first text that the directives of an address name.
    pub fn directives(all: &str) -> Option<Self> {
        if all.len() > 16384 {
            return None;
        }
        all.split('&').find_map(|part| Self::directive(part.strip_prefix("text=")?))
    }

    /// Parse separators while they are still distinct from escaped punctuation.
    pub fn directive(value: &str) -> Option<Self> {
        if value.len() > 4096 {
            return None;
        }
        let term = |raw: &str| {
            if raw.starts_with('-') || raw.ends_with('-') || raw.contains(',') {
                return None;
            }
            let decoded = String::from_utf8(crate::view::url_decode(raw.as_bytes())).ok()?;
            let words = Self::new(decoded.trim())?.words;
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
        let directive = Some(Context { prefix, end, suffix });
        Some(Self { words: term(start)?, active: None, directive })
    }
}

impl Context {
    fn locate(&self, text: &str, start: &str) -> Option<Range<usize>> {
        let mut boundaries = vec![false; text.len() + 1];
        for (at, _) in text.split_word_bound_indices() {
            boundaries[at] = true;
        }
        boundaries[text.len()] = true;
        // Avoid repeatedly comparing a long context on highly repetitive pages.
        let mut budget = 8 * 1024 * 1024usize;
        let follows = |end: usize| {
            self.suffix.as_ref().map_or(boundaries[end], |suffix| {
                let after = text[end..].trim_start();
                after.starts_with(suffix) && boundaries[text.len() - after.len() + suffix.len()]
            })
        };
        // A later start cannot rescue a missing end. Search the tail only once.
        for (at, _) in text.match_indices(start) {
            budget = budget.checked_sub(self.prefix.as_ref().map_or(1, String::len))?;
            let before = text[..at].trim_end();
            let preceded = self.prefix.as_ref().map_or(boundaries[at], |prefix| {
                before.ends_with(prefix) && boundaries[before.len() - prefix.len()]
            });
            if !preceded {
                continue;
            }
            let from = at + start.len();
            if let Some(end) = &self.end {
                for (offset, _) in text[from..].match_indices(end.as_str()) {
                    budget = budget.checked_sub(self.suffix.as_ref().map_or(1, String::len))?;
                    if follows(from + offset + end.len()) {
                        return Some(at..from + offset + end.len());
                    }
                }
                return None;
            }
            budget = budget.checked_sub(self.suffix.as_ref().map_or(1, String::len))?;
            if follows(from) {
                return Some(at..from);
            }
        }
        None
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
    /// Only for a navigation match, and only while converting this layout
    /// to source offsets. These addresses must never survive a reflow.
    pub matched: HashMap<*const Fragment, Range<usize>>,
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
        let directive = search.directive.as_ref().and_then(|c| c.locate(&self.text, &search.words));
        let ordinary = self
            .text
            .match_indices(search.words.as_str())
            .take(if search.directive.is_some() { 0 } else { usize::MAX })
            .map(|(at, found)| at..at + found.len());
        directive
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
    let remaining = if search.directive.is_some() { 1024 * 1024 } else { usize::MAX };
    let mut finder = Finder {
        document,
        styles,
        movers,
        fonts,
        search,
        runs,
        folded,
        end: 0,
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
        if self.search.directive.is_some() {
            // Charge for empty boxes too. Never match against an artificial EOF.
            self.remaining = self.remaining.saturating_sub(16);
            if self.remaining == 0 {
                return;
            }
        }
        let link = around.enter(self.movers, fragment);
        if let FragmentContent::Text { text, origin, .. } = &fragment.content {
            if self.search.directive.is_some() && origin.is_none() {
                self.block_edge();
                return;
            }
            if fragment.style.visible {
                if self.search.directive.is_some() {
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
            if self.search.directive.is_some() {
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
        if self.search.directive.is_none() {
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
                if self.search.directive.is_some() {
                    if self.finds.matched.len() == MAX_ARTICLE_MARKS {
                        // Still scroll to the start, without painting a partial range.
                        self.finds.matched.clear();
                        break;
                    }
                    self.finds.matched.insert(run.fragment, part.clone());
                    if place.is_none() {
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
        let ends = shaped.clusters.as_ref().map(|_| ends(self.fonts, style, Some(shaped), &run.text, *rtl));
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
            let search = Search::directive(raw)?;
            search.directive.as_ref()?.locate(text, &search.words)
        };
        assert_eq!(locate("a cat no a cat yes", "a-,cat,-yes"), Some(11..14));
        assert_eq!(locate("a,b\nend no end yes", "a%2Cb,end,-yes"), Some(0..14));
        assert_eq!(locate("badcat end", "ad-,cat,end"), None);
        assert_eq!(locate("cat ending", "cat,end"), None);
        assert_eq!(locate("end cat", "cat,end"), None);
        assert_eq!(locate("a\nb", "a%20b"), None);
        assert_eq!(locate("a-b", "a%2Db"), Some(0..3));
        for invalid in ["-,cat", "cat,-", "cat,", "a,b,c", "cat,,end", "cat,%FF"] {
            assert!(Search::directive(invalid).is_none(), "{invalid}");
        }
        assert!(Search::directive(&"x".repeat(4097)).is_none());
        let repeated = "a".repeat(4090);
        let selector = format!("{repeated}-,x");
        assert_eq!(locate(&format!("{repeated} x"), &selector), Some(4091..4092));
        assert_eq!(locate(&format!("{}{repeated} x", "x ".repeat(3000)), &selector), None);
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
