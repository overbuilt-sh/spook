//! Text that the user selects in a page: which text is at a point, what is
//! drawn behind it, and what it is when it is copied. The selection itself is
//! that of the document, which scripts see as well.

mod near;

use self::near::{Choice, Course};
use crate::geometry::{Around, invert};
use crate::laid::{Laid, all_around, around};
use crate::scroll::{Link, Tree};
use crate::svg_selecting::text_around;
use crate::view::View;
use spook_accessibility::{Shown as ShownLine, Way};
use spook_bindings::{Point, Rect, TextPlace, TextStep, TextUnit};
use spook_css::background::Shadow;
use spook_css::decoration::TextDecoration;
use spook_css::{
    Color, ComputedStyle, Display, Float, HighlightPaint, LineHeight, UserSelect, Viewport, WritingMode,
};
use spook_dom::{Document, NodeId};
use spook_layout::{Fragment, FragmentContent, Origin};
use spook_svg::{Highlight, Highlights};
use spook_text::{Fonts, ShapedText, TextShaper, words};
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Behind selected text, unless the page wants something else.
pub const SELECTION: Color = Color { r: 76, g: 159, b: 254, a: 110 };

/// Private paint data, never a DOM Range or a registered CSS highlight.
/// Keep source bytes so rewrapping works without searching for the directive
/// again or transferring a match to different text after an edit.
pub(crate) struct Article {
    nodes: HashMap<NodeId, (String, Vec<Range<usize>>)>,
}

const ARTICLE_BYTES: usize = 256 * 1024;

impl Article {
    pub fn capture(document: &Document, laid: &Laid, found: &crate::find::Finds) -> Option<Self> {
        let mut left = found.matched.len();
        if left == 0 {
            return None;
        }
        let mut budget = ARTICLE_BYTES;
        let mut nodes = HashMap::new();
        for run in &laid.texts().runs {
            let Some(found) = found.matched.get(&run.address) else { continue };
            left = left.checked_sub(1)?;
            let node = run.origin.node;
            let Some(text) = document.text(node) else { continue };
            if let std::collections::hash_map::Entry::Vacant(entry) = nodes.entry(node) {
                budget = budget.checked_sub(text.len())?;
                entry.insert((text.to_owned(), Vec::new()));
            }
            budget = budget.checked_sub(run.text.len())?;
            let places = sources(&run.text, run.source(document));
            budget = budget.checked_sub(places.last()?.1)?;
            let at = |byte| {
                let index = places.partition_point(|&(shown, _)| shown < byte);
                run.origin.at as usize + places[index].1
            };
            let spans = found.iter().map(|part| at(part.start)..at(part.end));
            nodes.get_mut(&node)?.1.extend(spans.filter(|span| !span.is_empty()));
        }
        for (_, parts) in nodes.values_mut() {
            parts.sort_unstable_by_key(|part| part.start);
            parts.dedup_by(|next, previous| {
                if next.start > previous.end {
                    return false;
                }
                previous.end = previous.end.max(next.end);
                true
            });
        }
        (left == 0 && !nodes.is_empty()).then_some(Self { nodes })
    }

    pub fn paint(&self, view: &View, laid: &Laid, selected: &mut Selected) -> Option<()> {
        let document = view.document.borrow();
        let texts = laid.texts();
        let mut marks = Vec::new();
        let styles = view.styles.borrow();
        let units = |font: &_, unit| view.fonts.unit(font, unit);
        let mut paints: HashMap<Option<NodeId>, Option<HighlightPaint>> = HashMap::new();
        let mut budget = ARTICLE_BYTES;
        for (&node, (original, parts)) in &self.nodes {
            if document.text(node)? != original.as_str() {
                return None;
            }
            for &index in texts.of_node.get(&node)? {
                let run = &texts.runs[index];
                budget = budget.checked_sub(run.text.len() + 16)?;
                let first = run.origin.at as usize;
                let start = parts.partition_point(|part| part.end <= first);
                if start == parts.len() {
                    continue;
                }
                let places = sources(&run.text, run.source(&document));
                budget = budget.checked_sub(places.last()?.1)?;
                let last = first + places.last()?.1;
                let paint = paints
                    .entry(run.element)
                    .or_insert_with(|| styles.target_text_paint(&document, run.element?, &units));
                let look = ArticleLook::new(view, run, paint.as_ref(), selected);
                for part in parts[start..].iter().take_while(|part| part.start < last) {
                    let shown = run.shown_in(&places, part);
                    if !shown.is_empty() {
                        if marks.len() == crate::find::MAX_ARTICLE_MARKS {
                            return None;
                        }
                        marks.push((
                            run.address,
                            look.on(run.mark(&view.fonts, shown, look.background, look.ink)),
                        ));
                    }
                }
            }
        }
        for (address, mark) in marks {
            selected.custom.entry(address).or_default().push(mark);
        }
        Some(())
    }
}

/// How text that an address names looks in a run, which the page can change
/// with `::target-text`.
struct ArticleLook {
    background: Color,
    background_follows: bool,
    ink: Option<Color>,
    own_lines: OwnLines,
    decoration: Option<usize>,
    follows_ink: bool,
    shadow: Option<usize>,
    shadow_follows: bool,
}

impl ArticleLook {
    fn new(view: &View, run: &Run, paint: Option<&HighlightPaint>, selected: &mut Selected) -> Self {
        use crate::find::{INK, MARK};

        let usual = Self {
            background: MARK,
            background_follows: false,
            ink: Some(INK),
            own_lines: OwnLines::Original,
            decoration: None,
            follows_ink: false,
            shadow: None,
            shadow_follows: false,
        };
        let Some(paint) = paint else { return usual };
        // The usual colors only go together: one of the page replaces both.
        let is_colored = paint.background_follows || paint.background.is_some() || paint.ink.is_some();
        let ink = if is_colored { paint.ink.filter(|_| !paint.follows) } else { Some(INK) };
        let decoration = added_lines(paint);
        let shadows = paint.shadows.as_ref();
        Self {
            background: if is_colored { background_of(paint, ink.unwrap_or(run.style.color)) } else { MARK },
            background_follows: paint.background_follows && ink.is_none(),
            ink,
            own_lines: ink.map_or(OwnLines::Below, OwnLines::Ink),
            decoration: decoration.map(|own| {
                let offset = paint.underline_offset.as_ref();
                let lines = spook_layout::highlight_lines(&run.style, (own, offset), ink, &*view.fonts);
                selected.decorations.push(lines);
                selected.decorations.len() - 1
            }),
            follows_ink: ink.is_none() && decoration.is_some_and(|own| own.color.is_none()),
            shadow: shadows.map(|list| {
                selected.shadows.push((list.clone(), ink.unwrap_or(run.style.color)));
                selected.shadows.len() - 1
            }),
            shadow_follows: ink.is_none() && shadows.is_some_and(|own| has_ink(own)),
        }
    }

    fn on(&self, mark: Mark) -> Mark {
        Mark {
            background_follows: self.background_follows,
            own_lines: self.own_lines,
            decoration: self.decoration,
            follows_ink: self.follows_ink,
            shadow: self.shadow,
            shadow_follows: self.shadow_follows,
            ..mark
        }
    }
}

/// Words are looked for in this much text around a place.
const NEAR: usize = 1000;

/// What a layer does to the lines and emphasis marks that the text has itself:
/// <https://drafts.csswg.org/css-pseudo-4/#highlight-text>
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnLines {
    /// They look as in the layer below, as the text does.
    Below,
    /// They have their own colors, whatever is below.
    Original,
    /// They have the color of the text in this layer.
    Ink(Color),
}

/// Part of a text that is selected, along its line.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub from: f32,
    pub to: f32,
    /// How far it goes beyond the letters above and below, to fill the line.
    pub beyond: f32,
    pub background: Color,
    /// Whether this is the color of the text below this layer, if that has one.
    pub background_follows: bool,
    /// The color of the text, if it is another one.
    pub ink: Option<Color>,
    /// What becomes of the lines that the text has without it.
    pub own_lines: OwnLines,
    /// Lines that it adds, as an index into [`Selected::decorations`].
    pub decoration: Option<usize>,
    /// Whether these lines have the color of the text below this layer.
    pub follows_ink: bool,
    /// Shadows that it adds, as an index into [`Selected::shadows`]. Only the
    /// intervals of one highlight in a run share them.
    pub shadow: Option<usize>,
    /// Whether one of these has the color of the text below this layer.
    pub shadow_follows: bool,
}

/// What is selected in a layout, by the address of the text.
#[derive(Debug, Default)]
pub struct Selected {
    marks: HashMap<*const Fragment, Mark>,
    /// Named highlights, from the lowest layer to the highest. Selection
    /// and find results are still drawn on top of these.
    custom: HashMap<*const Fragment, Vec<Mark>>,
    /// All intervals of the same highlight in a run share line geometry.
    pub decorations: Vec<spook_layout::TextLines>,
    /// The same for shadows, with the color of those that do not say one.
    pub shadows: Vec<(Rc<[Shadow]>, Color)>,
    /// The same for the text in SVG elements.
    pub highlights: Highlights,
    /// Which text the caret is in, and how far along its line.
    caret: Option<(*const Fragment, f32)>,
    /// Parts that an input method is changing.
    composing: HashMap<*const Fragment, [f32; 2]>,
    /// The nodes that all of this is in, with all around them, if that is known.
    pub around: Option<HashSet<NodeId>>,
}

/// What one can see of the selection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub range: Option<(Point, Point)>,
    pub caret: Option<Point>,
    pub composing: Option<(Point, Point)>,
    pub custom: Option<u64>,
}

impl Shown {
    /// The nodes with all text that is selected or being composed.
    fn nodes(&self, document: &Document) -> HashSet<NodeId> {
        let mut nodes = HashSet::new();
        for (start, end) in self.range.into_iter().chain(self.composing) {
            visit(document, start, end, &mut |visit| {
                if let Visit::Text(node, _) = visit {
                    nodes.insert(node);
                }
            });
        }
        nodes
    }
}

impl Selected {
    /// All fragments that something in here is for.
    pub fn shown(&self) -> HashSet<*const Fragment> {
        let caret = self.caret.iter().map(|(address, _)| address);
        let marked = self.marks.keys().chain(self.custom.keys());
        marked.chain(self.composing.keys()).chain(caret).copied().collect()
    }

    pub fn mark(&self, fragment: &Fragment) -> Option<Mark> {
        self.marks.get(&std::ptr::from_ref(fragment)).copied()
    }

    pub fn custom(&self, fragment: &Fragment) -> &[Mark] {
        self.custom.get(&std::ptr::from_ref(fragment)).map_or(&[], Vec::as_slice)
    }

    pub fn caret(&self, fragment: &Fragment) -> Option<f32> {
        let is_it = |(address, _): &(*const Fragment, f32)| std::ptr::eq(*address, fragment);
        self.caret.filter(is_it).map(|(_, along)| along)
    }

    pub fn composing(&self, fragment: &Fragment) -> Option<[f32; 2]> {
        self.composing.get(&std::ptr::from_ref(fragment)).copied()
    }
}

/// The color behind a highlight whose text has the color `ink`.
fn background_of(paint: &HighlightPaint, ink: Color) -> Color {
    if paint.background_follows { ink } else { paint.background.unwrap_or(Color::TRANSPARENT) }
}

/// Whether some of the shadows have the color of the text.
fn has_ink(shadows: &[Shadow]) -> bool {
    shadows.iter().any(|shadow| shadow.color.is_none())
}

/// The lines that a highlight adds, if it has any.
fn added_lines(paint: &HighlightPaint) -> Option<&TextDecoration> {
    paint.decoration.as_ref().filter(|own| own.lines.under || own.lines.over || own.lines.through)
}

/// A piece of the text of a document in a line.
struct Run {
    address: *const Fragment,
    element: Option<NodeId>,
    origin: Origin,
    /// Whether it only is the place of a line break.
    is_break: bool,
    text: Rc<str>,
    shaped: Arc<ShapedText>,
    rtl: bool,
    style: Rc<ComputedStyle>,
    size: [f32; 2],
    around: Around,
    link: Link,
}

/// All text of a document that shows, in the order of the boxes.
#[derive(Default)]
pub struct Texts {
    runs: Vec<Run>,
    /// Which runs are in the box of an element.
    spans: HashMap<NodeId, Range<usize>>,
    of_node: HashMap<NodeId, Vec<usize>>,
    /// The nodes with text.
    order: Vec<NodeId>,
    /// These still separate lines, but are not caret or pointer targets.
    hidden_breaks: HashSet<NodeId>,
    /// Whether there may be more before and after these.
    missing: [bool; 2],
    /// Elements with text that was left out on one side of where lines were looked
    /// for, and how far that went at least.
    cut: HashMap<NodeId, [bool; 2]>,
    reach: Option<f32>,
    /// Whether an answer needs some of what is missing.
    lacks: Cell<bool>,
}

impl Run {
    fn is_selectable(&self) -> bool {
        self.style.used_user_select != UserSelect::None
    }

    /// How long and how high it is, seen along its line.
    fn sides(&self) -> [f32; 2] {
        let [width, height] = self.size;
        if self.style.writing.is_vertical() { [height, width] } else { [width, height] }
    }

    /// A point of the window as seen from the start of its line. `moved` is
    /// how far it is from its place in the layout.
    fn local(&self, [x, y]: [f32; 2], moved: [f32; 2]) -> Option<[f32; 2]> {
        let [a, b, c, d, e, f] = invert(self.around.matrix())?;
        let (x, y) = (x - moved[0], y - moved[1]);
        let (x, y) = (a * x + c * y + e, b * x + d * y + f);
        Some(match self.style.writing {
            WritingMode::HorizontalTb => [x, y],
            WritingMode::SidewaysLr => [self.size[1] - y, x],
            _ => [y, self.size[0] - x],
        })
    }

    /// Where a part of its line is on the page.
    fn rect(&self, part: [f32; 2]) -> Rect {
        self.around.part(self.size, self.style.writing, part)
    }

    /// How far the text goes until a byte of it, in the direction it runs.
    fn until(&self, fonts: &Fonts, at: usize) -> f32 {
        match at {
            0 => 0.0,
            at if at >= self.text.len() => self.sides()[0],
            at => {
                #[cfg(test)]
                tests::MEASURED.set(tests::MEASURED.get() + 1);
                let (shaped, clusters) =
                    &*fonts.clusters_of(&self.style.font(), &self.shaped, &self.text, self.rtl);
                let start = clusters.iter().map(|own| own.start).filter(|start| *start <= at).max();
                let next = clusters.iter().map(|own| own.start).filter(|start| *start > at).min();
                // Several glyphs can stand for the same letters.
                let own = clusters.iter().filter(|own| Some(own.start) == start);
                let (left, right) = own.fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), own| {
                    (left.min(own.left), right.max(own.right))
                });
                let Some(start) = start else { return 0.0 };
                // Letters that share a glyph have equal parts of it.
                let letters = |part: Range<usize>| self.text[part].graphemes(true).count() as f32;
                let all = letters(start..next.unwrap_or(self.text.len())).max(1.0);
                let before = if self.rtl { shaped.width - right } else { left };
                before + (right - left) * letters(start..at) / all
            }
        }
    }

    /// How far each letter goes, in the direction that the text runs.
    fn ends(&self, fonts: &Fonts) -> Vec<f32> {
        ends(fonts, &self.style, Some(&self.shaped), &self.text, self.rtl)
    }

    /// Where a part of it starts and ends along the line.
    fn extent(&self, fonts: &Fonts, part: Range<usize>) -> [f32; 2] {
        let from = self.until(fonts, part.start);
        let to = if part.start == part.end { from } else { self.until(fonts, part.end) };
        let length = self.sides()[0];
        if self.rtl { [length - to, length - from] } else { [from, to] }
    }

    fn mark(&self, fonts: &Fonts, shown: Range<usize>, background: Color, ink: Option<Color>) -> Mark {
        self.mark_at(self.extent(fonts, shown), background, ink)
    }

    fn mark_at(&self, [from, to]: [f32; 2], background: Color, ink: Option<Color>) -> Mark {
        let line = match self.style.line_height {
            LineHeight::Normal => 0.0,
            LineHeight::Number(n) => n * self.style.font_size,
            LineHeight::Px(px) => px,
        };
        // Not so far that it looks as if other lines were selected.
        let height = self.sides()[1];
        let beyond = ((line - height) / 2.0).clamp(0.0, height / 2.0);
        let own_lines = OwnLines::Original;
        Mark {
            from,
            to,
            beyond,
            background,
            background_follows: false,
            ink,
            own_lines,
            decoration: None,
            follows_ink: false,
            shadow: None,
            shadow_follows: false,
        }
    }

    /// The end of a letter that is nearest to a place on the line, and the
    /// start of the letter there.
    fn letter_at(&self, fonts: &Fonts, along: f32) -> [usize; 2] {
        let along = if self.rtl { self.sides()[0] - along } else { along };
        let mut ends: Vec<usize> = self.text.grapheme_indices(true).map(|(at, _)| at).collect();
        let last = ends.last().copied().unwrap_or(0);
        ends.push(self.text.len());
        let next = ends.partition_point(|at| self.until(fonts, *at) <= along).min(ends.len() - 1);
        let before = ends[next.saturating_sub(1)];
        let is_nearer = |at: usize| (self.until(fonts, at) - along).abs();
        let nearest = if is_nearer(ends[next]) < is_nearer(before) { ends[next] } else { before };
        [nearest, before.min(last)]
    }

    /// Which of its bytes show a part of the text that it is from.
    fn shown(&self, document: &Document, part: &Range<usize>) -> Range<usize> {
        let first = self.origin.at as usize;
        if self.text.is_empty() || part.end <= first {
            return 0..0;
        }
        self.shown_in(&sources(&self.text, self.source(document)), part)
    }

    /// Several ranges in a run can share the mapping to the original text.
    fn shown_in(&self, places: &[(usize, usize)], part: &Range<usize>) -> Range<usize> {
        let first = self.origin.at as usize;
        let at = |place: usize| {
            let index = places.partition_point(|(_, source)| first + *source < place);
            places.get(index).map_or(self.text.len(), |(shown, _)| *shown)
        };
        // A hyphen that layout adds belongs to what is before it.
        let is_all = places.last().is_some_and(|(_, source)| first + *source <= part.end);
        at(part.start)..if is_all { self.text.len() } else { at(part.end) }
    }

    /// The place in the document of a byte of what it is from.
    fn point(&self, document: &Document, at: usize) -> Option<Point> {
        let node = self.origin.node;
        if self.is_break {
            return break_point(document, node);
        }
        Some((node, units(document.text(node)?, self.origin.at as usize + at)))
    }

    /// The part of its node that it shows, without what is left out after it.
    fn source<'a>(&self, document: &'a Document) -> &'a str {
        let text = document.text(self.origin.node).unwrap_or("");
        text.get(self.origin.at as usize..).unwrap_or("")
    }
}

/// How far each letter of a text on a line goes from where it starts. `known`
/// is how the line shows it.
pub fn ends(
    fonts: &Fonts,
    style: &ComputedStyle,
    known: Option<&Arc<ShapedText>>,
    text: &str,
    rtl: bool,
) -> Vec<f32> {
    let (shaped, clusters) = &*match known {
        Some(known) => fonts.clusters_of(&style.font(), known, text, rtl),
        None => fonts.clusters(&style.font(), text, Some(rtl)),
    };
    // Several glyphs can stand for the same letters.
    let mut parts: BTreeMap<usize, [f32; 2]> = BTreeMap::new();
    for own in clusters {
        let part = parts.entry(own.start).or_insert([own.left, own.right]);
        *part = [part[0].min(own.left), part[1].max(own.right)];
    }
    let mut ends = Vec::new();
    let mut next = parts.iter().peekable();
    while let Some((start, [left, right])) = next.next() {
        let end = next.peek().map_or(text.len(), |(start, _)| **start);
        let count = text.get(*start..end).map_or(0, |part| part.chars().count());
        let before = if rtl { shaped.width - right } else { *left };
        // Letters that share a glyph have equal parts of it.
        ends.extend((1..=count).map(|n| before + (right - left) * n as f32 / count as f32));
    }
    ends
}

/// Where the caret is on a line that has nothing but a line break, or is empty.
fn break_point(document: &Document, node: NodeId) -> Option<Point> {
    match document.element(node)?.is_html("br") {
        true => Some((document.parent(node)?, document.index_of(node))),
        false => Some((node, 0)),
    }
}

/// Which byte of `source` each letter of a text comes from, and where the text
/// ends there. Layout leaves out spaces, and may change letters.
fn sources(text: &str, source: &str) -> Vec<(usize, usize)> {
    let mut places = Vec::with_capacity(text.len() + 1);
    let mut rest = source.char_indices().peekable();
    let mut covered = 0;
    let here = |rest: &mut std::iter::Peekable<std::str::CharIndices>| {
        rest.peek().map_or(source.len(), |(at, _)| *at)
    };
    for (at, c) in text.char_indices() {
        if at < covered {
            continue;
        }
        // A discarded space cannot be the source of a following NBSP.
        // Layout converts tabs and segment breaks to ordinary or full-width spaces.
        let is_same = |s: char| s == c || (s.is_ascii_whitespace() && matches!(c, ' ' | '\u{3000}'));
        while rest.next_if(|(_, s)| !is_same(*s) && (s.is_ascii_whitespace() || *s == '\u{ad}')).is_some() {}
        places.push((at, here(&mut rest)));
        // A hyphen at the end of a line is not in the source.
        let is_added = matches!(c, '\u{2010}' | '-');
        let Some((_, s)) = rest.next_if(|(_, s)| !is_added || *s == c) else { continue };
        if s != c && !s.is_ascii() {
            // Some letters become two.
            let upper: String = s.to_uppercase().collect();
            let is_longer = upper.chars().count() > 1 && text[at..].starts_with(&upper);
            covered = if is_longer { at + upper.len() } else { 0 };
        }
    }
    places.push((text.len(), here(&mut rest)));
    places
}

/// Index the same positions as Run::until at displayed grapheme boundaries.
/// Multiple ranges and layers share the shaping and cluster traversal.
fn highlight_positions(run: &Run, fonts: &Fonts) -> BTreeMap<usize, f32> {
    let (shaped, clusters) = &*fonts.clusters_of(&run.style.font(), &run.shaped, &run.text, run.rtl);
    let mut bounds = BTreeMap::new();
    for own in clusters {
        let [left, right] = bounds.entry(own.start).or_insert([own.left, own.right]);
        *left = left.min(own.left);
        *right = right.max(own.right);
    }
    let mut positions = BTreeMap::new();
    let mut parts = bounds.into_iter().peekable();
    while let Some((start, [left, right])) = parts.next() {
        let end = parts.peek().map_or(run.text.len(), |p| p.0);
        let part = &run.text[start..end];
        let count = part.graphemes(true).count() as f32;
        let before = if run.rtl { shaped.width - right } else { left };
        for (i, (at, _)) in part.grapheme_indices(true).enumerate() {
            positions.insert(start + at, before + (right - left) * i as f32 / count);
        }
    }
    positions.insert(0, 0.0);
    positions.insert(run.text.len(), run.sides()[0]);
    positions
}

/// How many UTF-16 units come before a byte.
fn units(text: &str, at: usize) -> u32 {
    let before = text.get(..at).unwrap_or(text);
    if before.is_ascii() { before.len() as u32 } else { before.encode_utf16().count() as u32 }
}

/// The byte that a UTF-16 unit is in.
fn byte(text: &str, offset: u32) -> usize {
    if text.is_ascii() {
        return (offset as usize).min(text.len());
    }
    let mut left = offset as usize;
    let is_it = |(_, c): &(usize, char)| {
        let is_there = left < c.len_utf16();
        left = left.saturating_sub(c.len_utf16());
        is_there
    };
    text.char_indices().find(is_it).map_or(text.len(), |(at, _)| at)
}

/// Sparse UTF-8/UTF-16 checkpoints shared by all ranges on a node during
/// one paint. ASCII needs no table; other lookups scan at most one block.
struct Offsets(Vec<(usize, u32)>);

impl Offsets {
    fn new(text: &str) -> Self {
        let mut checkpoints = Vec::new();
        if !text.is_ascii() {
            let mut unit = 0;
            for (i, (at, c)) in text.char_indices().enumerate() {
                if i % 128 == 0 {
                    checkpoints.push((at, unit));
                }
                unit += c.len_utf16() as u32;
            }
        }
        Self(checkpoints)
    }

    fn byte(&self, text: &str, offset: u32) -> usize {
        let i = self.0.partition_point(|&(_, unit)| unit <= offset);
        if i == 0 {
            return (offset as usize).min(text.len());
        }
        let (at, unit) = self.0[i - 1];
        let end = self.0.get(i).map_or(text.len(), |p| p.0);
        at + byte(&text[at..end], offset - unit)
    }

    fn units(&self, text: &str, offset: usize) -> u32 {
        let i = self.0.partition_point(|&(at, _)| at <= offset);
        if i == 0 {
            return offset as u32;
        }
        let (at, unit) = self.0[i - 1];
        unit + units(&text[at..], offset - at)
    }

    /// A nonempty range touching either UTF-16 half covers the letter.
    /// `byte` already rounds starts down; round only split ends up.
    fn highlight_end(&self, text: &str, offset: u32) -> usize {
        let at = self.byte(text, offset);
        if let Some(c) = text[at..].chars().next()
            && c.len_utf16() == 2
            && self.units(text, at) < offset
        {
            return at + c.len_utf8();
        }
        at
    }
}

impl Texts {
    pub fn of(root: &Fragment, movers: &Tree) -> Self {
        let mut texts = Self::default();
        texts.walk(root, movers, Around::default(), &Choice::All);
        texts
    }

    /// Those in the boxes of some elements.
    pub fn within(root: &Fragment, movers: &Tree, elements: &HashSet<NodeId>) -> Self {
        let mut texts = Self::default();
        texts.walk(root, movers, Around::default(), &Choice::Elements(elements));
        texts
    }

    /// Returns on which sides text was left out.
    fn walk(&mut self, fragment: &Fragment, movers: &Tree, mut around: Around, choice: &Choice) -> [bool; 2] {
        let mut cut = [false; 2];
        if movers.hides(fragment) {
            return cut;
        }
        let link = around.enter(movers, fragment);
        let first = self.runs.len();
        if let FragmentContent::Text { text, shaped, rtl, origin, .. } = &fragment.content {
            let Some(origin) = *origin else { return cut };
            if !fragment.style.visible {
                if fragment.node == Some(origin.node) {
                    self.hidden_breaks.insert(origin.node);
                }
                return cut;
            }
            let known = self.of_node.entry(origin.node).or_insert_with(|| {
                self.order.push(origin.node);
                Vec::new()
            });
            known.push(first);
            #[cfg(test)]
            tests::FOUND.set(tests::FOUND.get() + 1);
            self.runs.push(Run {
                address: fragment,
                element: fragment.node,
                origin,
                is_break: fragment.node == Some(origin.node),
                text: text.clone(),
                shaped: shaped.clone(),
                rtl: *rtl,
                style: fragment.style.clone(),
                size: [fragment.rect.width, fragment.rect.height],
                around,
                link,
            });
            return cut;
        }
        let inside = around.inside(movers, fragment, link);
        for child in fragment.children.iter() {
            let around = inside(child);
            match choice.way(child, around) {
                Course::In => {
                    let [before, after] = self.walk(child, movers, around, choice);
                    cut = [cut[0] || before, cut[1] || after];
                }
                Course::Past => {}
                Course::Beyond(side) => cut[side] = true,
            }
        }
        if let Some(node) = fragment.node.filter(|_| cut != [false; 2]) {
            let known = self.cut.entry(node).or_default();
            *known = [known[0] || cut[0], known[1] || cut[1]];
        }
        if let Some(node) = fragment.node.filter(|_| self.runs.len() > first) {
            let own = first..self.runs.len();
            let span = self.spans.entry(node).or_insert_with(|| own.clone());
            *span = span.start.min(own.start)..span.end.max(own.end);
        }
        cut
    }

    /// The run in some of them that is nearest to a point, and how far along
    /// its line that is. The line counts first.
    fn nearest(
        &self,
        range: Range<usize>,
        point: [f32; 2],
        moved: &dyn Fn(&Run) -> [f32; 2],
    ) -> Option<(&Run, f32)> {
        let beyond = |at: f32, end: f32| (-at).max(at - end).max(0.0);
        let mut line: Option<(&Run, [f32; 2])> = None;
        let runs = || self.runs[range.clone()].iter().filter(|run| run.is_selectable());
        for run in runs() {
            let Some([along, across]) = run.local(point, moved(run)) else { continue };
            let [length, height] = run.sides();
            let far = beyond(across, height);
            if far == 0.0 && beyond(along, length) == 0.0 && length > 0.0 {
                return Some((run, along));
            }
            let key = [far, (across - height / 2.0).abs()];
            if line.is_none_or(|(_, best)| key < best) {
                line = Some((run, key));
            }
        }
        let (line, _) = line?;
        let axis = usize::from(!line.style.writing.is_vertical());
        let span = |run: &Run| {
            let rect = run.rect([0.0, run.sides()[0]]);
            let start = [rect.x, rect.y][axis] as f32 + moved(run)[axis];
            [start, start + [rect.width, rect.height][axis] as f32]
        };
        let [top, bottom] = span(line);
        let is_beside = |run: &Run| {
            let [start, end] = span(run);
            end.min(bottom) - start.max(top) >= (bottom - top).min(end - start) / 2.0
        };
        let mut found: Option<(&Run, f32, f32)> = None;
        for run in runs().filter(|run| is_beside(run)) {
            let Some([along, _]) = run.local(point, moved(run)) else { continue };
            let far = beyond(along, run.sides()[0]);
            if found.is_none_or(|(.., best)| far < best) {
                found = Some((run, along, far));
            }
        }
        found.map(|(run, along, _)| (run, along))
    }

    /// The run that shows a place in a text, and the byte of it.
    fn run_of(&self, document: &Document, (node, offset): Point) -> Option<(usize, usize)> {
        let runs = self.of_node.get(&node)?;
        let Some(text) = document.text(node) else { return Some((*runs.first()?, 0)) };
        let at = byte(text, offset);
        // They can be out of order where text runs both ways.
        let before = runs.iter().copied().filter(|run| self.runs[*run].origin.at as usize <= at);
        let index = before.max_by_key(|run| self.runs[*run].origin.at).or(runs.first().copied())?;
        let run = &self.runs[index];
        let places = sources(&run.text, run.source(document));
        let at = at.saturating_sub(run.origin.at as usize);
        let place = places.iter().find(|(_, source)| *source >= at).or(places.last())?;
        Some((index, place.0))
    }
}

/// The area of two boxes that are next to each other on a line.
fn join(a: Rect, b: Rect, is_vertical: bool) -> Option<Rect> {
    let is_near = |a: f64, b: f64| (a - b).abs() < 0.02;
    let touch = |a: [f64; 2], b: [f64; 2]| is_near(a[0] + a[1], b[0]) || is_near(b[0] + b[1], a[0]);
    if is_vertical {
        let is_line = is_near(a.x, b.x) && is_near(a.width, b.width);
        let touches = is_line && touch([a.y, a.height], [b.y, b.height]);
        return touches.then(|| Rect { y: a.y.min(b.y), height: a.height + b.height, ..a });
    }
    let is_line = is_near(a.y, b.y) && is_near(a.height, b.height);
    let touches = is_line && touch([a.x, a.width], [b.x, b.width]);
    touches.then(|| Rect { x: a.x.min(b.x), width: a.width + b.width, ..a })
}

impl Texts {
    /// The first or last rendered character boundary, in source order.
    fn edge(&self, document: &Document, node: NodeId, is_end: bool) -> Option<Point> {
        let runs = self.of_node.get(&node)?.iter().map(|run| &self.runs[*run]);
        if !is_end {
            return runs.min_by_key(|run| run.origin.at)?.point(document, 0);
        }
        let run = runs.max_by_key(|run| run.origin.at)?;
        let end = sources(&run.text, run.source(document)).last().map_or(0, |(_, source)| *source);
        run.point(document, end)
    }

    fn is_break(&self, node: NodeId) -> bool {
        self.of_node.get(&node).and_then(|runs| runs.first()).is_some_and(|run| self.runs[*run].is_break)
    }

    fn keeps_lines(&self, node: NodeId) -> bool {
        let run = self.of_node.get(&node).and_then(|runs| runs.last());
        run.is_some_and(|run| self.runs[*run].style.white_space.preserves_newlines())
    }

    /// The place in a text that shows, or the line break, that is where
    /// something is in the document.
    fn resolve(&self, document: &Document, (node, offset): Point) -> Option<Point> {
        if self.of_node.contains_key(&node) {
            // After a line that ends in the text comes that of the next node.
            let is_after = document.text(node).is_some_and(|text| {
                text.ends_with('\n') && offset == units(text, text.len()) && self.keeps_lines(node)
            });
            let index = if is_after { self.order.iter().position(|own| *own == node) } else { None };
            let next = index.and_then(|index| self.node_at(Some(index + 1)));
            let next = next.filter(|next| self.is_break(*next));
            return Some(next.map_or((node, offset), |next| (next, 0)));
        }
        let end = |node: NodeId| (node, document.text(node).map_or(0, |text| units(text, text.len())));
        let shows = |node: &NodeId| self.of_node.contains_key(node);
        let inside = |node: NodeId| std::iter::once(node).chain(document.descendants(node)).filter(shows);
        if document.text(node).is_some() {
            // White space between two lines.
            let after = document.next_sibling(node).and_then(|next| inside(next).next());
            return match after {
                Some(after) => Some((after, 0)),
                None => document.previous_sibling(node).and_then(|node| inside(node).last()).map(end),
            };
        }
        let mut children = document.children(node).skip((offset as usize).saturating_sub(1));
        let before = if offset > 0 { children.next() } else { None };
        // Text right before it says how it goes on.
        let text_before = before.filter(|node| document.text(*node).is_some() && shows(node));
        text_before
            .map(end)
            .or_else(|| children.next().and_then(|child| inside(child).next()).map(|node| (node, 0)))
            .or_else(|| before.and_then(|child| inside(child).last()).map(end))
    }

    /// Whether a line break has a line of its own, and does not end one with
    /// something else.
    fn has_own_line(&self, index: usize) -> bool {
        let run_of = |node: NodeId| Some(&self.runs[*self.of_node.get(&node)?.last()?]);
        let Some(own) = self.node_at(Some(index)).and_then(run_of) else { return false };
        let before = self.node_at(index.checked_sub(1)).and_then(run_of);
        let Some(before) = before.filter(|run| !run.is_break) else { return true };
        let across = |run: &Run| {
            let rect = run.rect([0.0, run.sides()[0]]);
            match own.style.writing.is_vertical() {
                true => [rect.x, rect.x + rect.width],
                false => [rect.y, rect.y + rect.height],
            }
        };
        let ([top, bottom], [from, to]) = (across(own), across(before));
        to.min(bottom) - from.max(top) < (bottom - top).min(to - from) / 2.0
    }
}

/// Whether a box is that of one of some elements, or of none.
pub fn leads_to(fragment: &Fragment, around: &HashSet<NodeId>) -> bool {
    fragment.node.is_none_or(|node| around.contains(&node))
}

/// What one comes across on the way from one place in a document to another.
enum Visit {
    Enter(NodeId),
    Leave(NodeId),
    /// Text, and which part of it, in bytes.
    Text(NodeId, Range<usize>),
}

/// The first node in an element: that of its shadow tree, if it has one.
fn first_inside(document: &Document, node: NodeId) -> Option<NodeId> {
    let shadow = document.shadow_root(node).and_then(|root| document.first_child(root));
    shadow.or_else(|| document.first_child(node))
}

/// The next node that is not in this one. Says which elements end before it.
fn next_after(document: &Document, mut node: NodeId, leave: &mut dyn FnMut(NodeId)) -> Option<NodeId> {
    loop {
        if let Some(next) = document.next_sibling(node) {
            return Some(next);
        }
        let parent = document.parent(node).unwrap_or(node);
        node = match document.host(parent) {
            // What is in the host itself comes after its shadow tree.
            Some(host) => match document.first_child(host) {
                Some(first) => return Some(first),
                None => host,
            },
            None if parent == node => return None,
            None => parent,
        };
        leave(node);
    }
}

/// Goes through everything between two places, in the order of the tree.
/// Shadow trees come before what else is in their hosts.
fn visit(document: &Document, start: Point, end: Point, visitor: &mut dyn FnMut(Visit)) {
    visit_with(document, start, end, |_, text, offset, _| byte(text, offset), visitor);
}

fn visit_with(
    document: &Document,
    start: Point,
    end: Point,
    mut to_byte: impl FnMut(NodeId, &str, u32, bool) -> usize,
    visitor: &mut dyn FnMut(Visit),
) {
    let after = |(node, offset): Point| {
        if offset == 0 {
            return first_inside(document, node).or_else(|| next_after(document, node, &mut |_| {}));
        }
        let child = document.children(node).nth(offset as usize);
        child.or_else(|| match document.host(node) {
            Some(host) => document.first_child(host).or_else(|| next_after(document, host, &mut |_| {})),
            None => next_after(document, node, &mut |_| {}),
        })
    };
    let length = |node: NodeId| document.text(node).map(str::len);
    let from = document.text(start.0).map(|text| to_byte(start.0, text, start.1, false));
    let to = document.text(end.0).map(|text| to_byte(end.0, text, end.1, true));
    let first = if length(start.0).is_some() { Some(start.0) } else { after(start) };
    // The end of a text is in it, and that of anything else is after it.
    let (last, stop) = if length(end.0).is_some() { (Some(end.0), None) } else { (None, after(end)) };
    let Some(mut node) = first else { return };
    if Some(node) == stop || compare(document, start, end) != Ordering::Less {
        return;
    }
    loop {
        match length(node) {
            Some(length) => {
                let from = from.filter(|_| node == start.0).unwrap_or(0);
                let to = to.filter(|_| node == end.0).unwrap_or(length);
                visitor(Visit::Text(node, from..to.max(from)));
            }
            None => visitor(Visit::Enter(node)),
        }
        if last == Some(node) {
            return;
        }
        let next = first_inside(document, node).or_else(|| {
            if length(node).is_none() {
                visitor(Visit::Leave(node));
            }
            next_after(document, node, &mut |node| visitor(Visit::Leave(node)))
        });
        match next.filter(|next| Some(*next) != stop) {
            Some(next) => node = next,
            None => return,
        }
    }
}

fn compare(document: &Document, a: Point, b: Point) -> Ordering {
    spook_bindings::compare_points(document, a, b)
}

/// Whether an element is part of the lines around it, or nothing by itself.
fn is_in_line(style: &ComputedStyle) -> bool {
    matches!(style.display, Display::Inline | Display::Contents) && !style.is_item && is_in_flow(style)
}

/// Whether an element is in the lines around it as one box, like a picture.
fn is_box_in_line(style: &ComputedStyle) -> bool {
    let display = style.display;
    !style.is_item && !display.is_table_part() && display.blockify() != display
}

fn is_in_flow(style: &ComputedStyle) -> bool {
    style.float == Float::None && !style.position.leaves_flow()
}

/// Text that belongs together, between two blocks or line breaks.
#[derive(Default)]
struct Paragraph {
    text: String,
    /// The nodes that it is from, and where each starts in it.
    pieces: Vec<(NodeId, usize)>,
    /// Whether something without text may come after it, such as a picture.
    goes_on: bool,
}

impl Paragraph {
    /// The box that all of it is in.
    fn block(document: &Document, view: &View, node: NodeId) -> Option<NodeId> {
        let styles = view.styles.borrow();
        let mut chain = document.flat_ancestors(node).skip(1);
        // An inline editor can share a visual line with labels and other
        // editors. Its words and line boundaries still end at the host.
        chain.find(|node| {
            styles.map().get(node).is_none_or(|style| !is_in_line(style)) || document.is_editing_host(*node)
        })
    }

    /// That around a text.
    fn around(document: &Document, view: &View, texts: &Texts, node: NodeId) -> Self {
        let styles = view.styles.borrow();
        let style = |node: NodeId| styles.map().get(&node);
        let block = Self::block(document, view, node);
        let mut own = Self::default();
        let mut is_found = false;
        let mut work: Vec<NodeId> = Vec::new();
        let push = |work: &mut Vec<NodeId>, node: NodeId| {
            let children: Vec<NodeId> = document.flat_children(node).collect();
            work.extend(children.into_iter().rev());
        };
        push(&mut work, block.unwrap_or(node));
        while let Some(next) = work.pop() {
            let ends = match (document.text(next), style(next)) {
                (Some(text), _) => {
                    if texts.of_node.contains_key(&next) {
                        is_found |= next == node;
                        own.pieces.push((next, own.text.len()));
                        own.text.push_str(text);
                        own.goes_on = false;
                    }
                    false
                }
                _ if document.element(next).is_some_and(|e| e.is_html("br")) => {
                    own.goes_on = true;
                    true
                }
                (_, Some(style)) if is_in_line(style) => {
                    own.goes_on = true;
                    push(&mut work, next);
                    false
                }
                (_, Some(style)) => {
                    let ends = is_in_flow(style) && style.display != Display::None;
                    own.goes_on |= ends && is_box_in_line(style);
                    ends
                }
                _ => false,
            };
            if ends {
                if is_found {
                    break;
                }
                own = Self::default();
            }
        }
        if !is_found {
            own = Self::default();
            own.pieces.push((node, 0));
            own.text.push_str(document.text(node).unwrap_or(""));
        }
        own
    }

    fn place(&self, document: &Document, (node, offset): Point) -> Option<usize> {
        let (_, start) = self.pieces.iter().find(|(piece, _)| *piece == node)?;
        Some(start + byte(document.text(node)?, offset))
    }

    /// Between two nodes, the end of something is in the first.
    fn point(&self, document: &Document, at: usize, is_end: bool) -> Option<Point> {
        let before = |start: usize| if is_end { start < at } else { start <= at };
        let index = self.pieces.partition_point(|(_, start)| before(*start)).saturating_sub(1);
        let (node, start) = *self.pieces.get(index)?;
        Some((node, units(document.text(node)?, at - start)))
    }

    /// Where words and what is between them start and end, near a place.
    fn words(&self, at: usize) -> impl DoubleEndedIterator<Item = Range<usize>> + '_ {
        let cut = |mut at: usize| {
            while !self.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let (mut from, mut to) = (cut(at.saturating_sub(NEAR)), cut((at + NEAR).min(self.text.len())));
        // Words without spaces are only the same as in lines if all of them
        // are looked at together.
        while from > 0 && words::is_inside(&self.text, from) {
            from = cut(from - 1);
        }
        while to < self.text.len() && words::is_inside(&self.text, to) {
            to += self.text[to..].chars().next().map_or(1, char::len_utf8);
        }
        let text = &self.text[from..to];
        let breaks = words::breaks(text);
        let mut words: Vec<Range<usize>> = Vec::new();
        for (start, word) in text.split_word_bound_indices() {
            let end = from + start + word.len();
            match words.last_mut() {
                // Otherwise each letter would be one.
                Some(last) if words::is_inside(text, start) && breaks.binary_search(&start).is_err() => {
                    last.end = end;
                }
                _ => words.push(from + start..end),
            }
        }
        words.into_iter()
    }
}

impl View {
    /// How the text of a run moved since layout.
    fn moved(&self, laid: &Laid, link: Link) -> [f32; 2] {
        laid.movers.on_window(link, self.scroll.get())
    }

    /// Whether the user can select text in an element.
    pub fn allows_selecting(&self, node: NodeId) -> bool {
        self.style_of(node).is_none_or(|style| style.used_user_select != UserSelect::None)
    }

    /// The place in the text that is nearest to a point, in the innermost box
    /// there with any text.
    pub fn text_place(&self, x: f32, y: f32) -> Option<TextPlace> {
        let Viewport { width, height, .. } = self.current_viewport();
        let (x, y) = (x.clamp(0.0, (width - 1.0).max(0.0)), y.clamp(0.0, (height - 1.0).max(0.0)));
        let hit = self.hit_box(x, y);
        if let Some(place) = hit.and_then(|node| self.svg_text_place(node, [x, y])) {
            return Some(place);
        }
        let laid = self.laid();
        let document = &*self.document.borrow();
        let near = hit.filter(|_| !laid.has_texts()).and_then(|node| {
            let texts = near::beside(&laid, &near::subtrees(document, &[node])?, 0)?;
            let span = texts.spans.get(&node)?.clone();
            let is_enough = texts.nearest(span, [x, y], &|run| self.moved(&laid, run.link)).is_some();
            is_enough.then_some(texts)
        });
        let texts = near.as_ref().unwrap_or_else(|| laid.texts());
        let around = hit.into_iter().flat_map(|node| document.flat_ancestors(node));
        let spans = around.filter_map(|node| texts.spans.get(&node).cloned());
        let moved = |run: &Run| self.moved(&laid, run.link);
        let all = std::iter::once(0..texts.runs.len());
        let (run, along) = spans.chain(all).find_map(|span| texts.nearest(span, [x, y], &moved))?;
        let places = sources(&run.text, run.source(document));
        let [nearest, under] = run.letter_at(&self.fonts, along).map(|at| {
            let place = places.iter().find(|(shown, _)| *shown >= at).or(places.last());
            run.point(document, place.map_or(0, |(_, source)| *source))
        });
        Some(TextPlace { nearest: nearest?, under: under? })
    }

    /// Whether a point is over text of an element that the user can select.
    pub fn is_over_text(&self, node: NodeId, point: [f32; 2]) -> bool {
        let laid = self.lay_out(true);
        let document = self.document.borrow();
        if text_around(&document, node).is_some() {
            return self.allows_selecting(node);
        }
        let Some(root) = &laid.tree.root else { return false };
        let texts = Texts::within(root, &laid.movers, &around(&document, node));
        texts.runs.iter().filter(|run| run.element == Some(node) && run.is_selectable()).any(|run| {
            run.local(point, self.moved(&laid, run.link)).is_some_and(|[along, across]| {
                let [length, height] = run.sides();
                (0.0..length).contains(&along) && (0.0..height).contains(&across)
            })
        })
    }

    /// The word or paragraph that a place is in.
    pub fn unit_around(&self, at: Point, unit: TextUnit) -> Option<(Point, Point)> {
        let laid = self.laid();
        let document = &*self.document.borrow();
        let near = Paragraph::block(document, self, at.0).filter(|_| !laid.has_texts());
        let near = near.and_then(|block| near::beside(&laid, &near::subtrees(document, &[block])?, 0));
        let texts = near.as_ref().unwrap_or_else(|| laid.texts());
        let paragraph = Paragraph::around(document, self, texts, at.0);
        let place = paragraph.place(document, at)?;
        let range = match unit {
            TextUnit::Word => paragraph
                .words(place)
                .find(|word| word.end > place)
                .unwrap_or_else(|| paragraph.words(place).next_back().unwrap_or(place..place)),
            TextUnit::Paragraph => {
                let text = &paragraph.text;
                let styles = self.styles.borrow();
                let parent = document.flat_parent(at.0).and_then(|parent| styles.map().get(&parent));
                match parent.is_some_and(|style| style.white_space.preserves_newlines()) {
                    true => {
                        let start = text[..place].rfind('\n').map_or(0, |at| at + 1);
                        start..text[place..].find('\n').map_or(text.len(), |at| place + at)
                    }
                    false => {
                        let start = text.len() - text.trim_ascii_start().len();
                        start..text.trim_ascii_end().len().max(start)
                    }
                }
            }
        };
        let end = paragraph.point(document, range.end, true)?;
        Some((paragraph.point(document, range.start, false)?, end))
    }

    /// A hidden inline node leaves the caret at the end of the text before
    /// it. At the start of a line, use the following text or break instead.
    pub(super) fn beside_hidden(&self, host: NodeId, hidden: NodeId) -> Option<Point> {
        let laid = self.lay_out(true);
        let texts = laid.texts();
        let document = &*self.document.borrow();
        let editor = (host != document.owner(hidden)).then_some(host);
        let styles = self.styles.borrow();
        let inline = |node| styles.map().get(&node).is_some_and(|style| is_in_line(style));
        let side = |forward: bool| {
            let mut at = hidden;
            while at != host {
                let sibling = if forward { document.next_sibling(at) } else { document.previous_sibling(at) };
                let Some(node) = sibling else {
                    at = document.parent(at)?;
                    if !inline(at) {
                        break;
                    }
                    continue;
                };
                at = node;
                let text = if texts.of_node.contains_key(&node) {
                    node
                } else if let Some(span) = texts.spans.get(&node) {
                    let run = if forward { span.start } else { span.end - 1 };
                    texts.runs[run].origin.node
                } else {
                    // display:contents has no box in the span index.
                    let mut inside = document.descendants(node).filter(|n| texts.of_node.contains_key(n));
                    let Some(text) = (if forward { inside.next() } else { inside.last() }) else { continue };
                    text
                };
                let parent = document.parent(node)?;
                let mut path = document.ancestors(text).take_while(|n| *n != parent);
                if !forward && (texts.is_break(text) || path.any(|n| !inline(n))) {
                    break;
                }
                if !document.is_inclusive_descendant(text, node)
                    || document.is_inert(text)
                    || spook_bindings::editing_host(document, text) != editor
                {
                    break;
                }
                return texts.edge(document, text, !forward);
            }
            None
        };
        side(false).or_else(|| side(true))
    }

    /// Where a place in the text goes with a key.
    pub fn step_from(&self, from: Point, step: TextStep, forward: bool) -> Option<Point> {
        let window = self.current_viewport();
        let laid = self.lay_out(true);
        if let Some(to) = self.step_near(&laid, from, step, forward, window) {
            return to;
        }
        self.step_through(&laid, laid.texts(), from, step, forward)
    }

    /// The same with all texts of the page.
    fn step_through(
        &self,
        laid: &Laid,
        texts: &Texts,
        from: Point,
        step: TextStep,
        forward: bool,
    ) -> Option<Point> {
        let document = &*self.document.borrow();
        // Those next to nodes that are not text start from the text there.
        let from = texts.resolve(document, from).or_else(|| {
            let next = document.children(from.0).nth(from.1 as usize);
            let next = next.or_else(|| document.next_outside(from.0));
            let mut after = std::iter::successors(next, |node| document.next_in_tree(*node));
            Some((after.find(|node| texts.of_node.contains_key(node))?, 0))
        })?;
        self.step_among(laid, texts, from, step, forward)
    }

    /// Where the box of a part of a run is in the window.
    fn area_of(&self, laid: &Laid, run: &Run, part: [f32; 2]) -> [f32; 4] {
        let rect = run.rect(part);
        let [x, y] = self.moved(laid, run.link).map(f64::from);
        [rect.x + x, rect.y + y, rect.width, rect.height].map(|side| side as f32)
    }

    /// The same for a place that shows, in some of the texts.
    fn step_among(
        &self,
        laid: &Laid,
        texts: &Texts,
        from: Point,
        step: TextStep,
        forward: bool,
    ) -> Option<Point> {
        let document = &*self.document.borrow();
        // Some may only have part of the next text.
        let edge = |node, is_end| match texts.is_partial() {
            true => near::only(laid, document, node)?.edge(document, node, is_end),
            false => texts.edge(document, node, is_end),
        };
        // The next text or empty line, that way.
        let beyond = |index: usize| {
            let step = |index: usize| if forward { index.checked_add(1) } else { index.checked_sub(1) };
            let mut next = step(index);
            loop {
                let node = texts.node_at(next)?;
                let index = next?;
                if !texts.is_break(node) || texts.has_own_line(index) {
                    return edge(node, !forward);
                }
                next = step(index);
            }
        };
        match step {
            TextStep::Letter | TextStep::Word if texts.is_break(from.0) => {
                beyond(texts.order.iter().position(|node| *node == from.0)?)
            }
            TextStep::LineEnd if texts.is_break(from.0) => break_point(document, from.0),
            TextStep::Letter | TextStep::Word => {
                let paragraph = Paragraph::around(document, self, texts, from.0);
                paragraph.place(document, from)?;
                if let Some(to) = self.step_in(&paragraph, from, step, forward) {
                    return Some(to);
                }
                let is_own = |node: &NodeId| paragraph.pieces.iter().any(|(own, _)| own == node);
                let last = texts.order.iter().rposition(is_own)?;
                let first = texts.order.iter().position(is_own)?;
                beyond(if forward { last } else { first })
            }
            TextStep::Line => {
                let (index, at) = texts.run_of(document, from)?;
                let run = &texts.runs[index];
                let is_vertical = run.style.writing.is_vertical();
                let area = |run: &Run, part: [f32; 2]| self.area_of(laid, run, part);
                let along = run.extent(&self.fonts, at..at)[0];
                let caret = area(run, [along, along]);
                let (axis, size) = if is_vertical { (0, 2) } else { (1, 3) };
                let forward = forward != matches!(run.style.writing, WritingMode::VerticalRl);
                let middle = |[x, y, width, height]: [f32; 4]| [x + width / 2.0, y + height / 2.0];
                let own = middle(caret)[axis];
                // The nearest line that way, in the same box if there is one.
                let distance = |other: &Run| {
                    let by = middle(area(other, [0.0, other.sides()[0]]))[axis] - own;
                    let by = if forward { by } else { -by };
                    (by > caret[size] / 2.0 && other.is_selectable()).then_some(by)
                };
                let moved = |run: &Run| self.moved(laid, run.link);
                let mut found = None;
                for node in document.flat_ancestors(from.0) {
                    let Some(span) = texts.spans.get(&node).cloned() else { continue };
                    let ways = texts.runs[span.clone()].iter().filter_map(distance);
                    let by = ways.min_by(f32::total_cmp);
                    if texts.may_miss_line(node, forward, by) {
                        texts.lacks.set(true);
                        return None;
                    }
                    let Some(by) = by else { continue };
                    let mut point = middle(caret);
                    point[axis] += if forward { by } else { -by };
                    found = texts.nearest(span, point, &moved);
                    if found.is_some() {
                        break;
                    }
                }
                if found.is_none() && texts.is_partial() {
                    texts.lacks.set(true);
                    return None;
                }
                let Some((run, along)) = found else {
                    // From the first or last line to its end.
                    let last = if forward { texts.order.last() } else { texts.order.first() };
                    return edge(*last?, forward);
                };
                let [nearest, _] = run.letter_at(&self.fonts, along);
                let places = sources(&run.text, run.source(document));
                let place = places.iter().find(|(shown, _)| *shown >= nearest).or(places.last())?;
                run.point(document, place.1)
            }
            TextStep::LineEnd => {
                let (index, _) = texts.run_of(document, from)?;
                let paragraph = Paragraph::around(document, self, texts, from.0);
                let area = |run: &Run| run.rect([0.0, run.sides()[0]]);
                let axis = |rect: Rect| match texts.runs[index].style.writing.is_vertical() {
                    true => [rect.x, rect.x + rect.width],
                    false => [rect.y, rect.y + rect.height],
                };
                let [top, bottom] = axis(area(&texts.runs[index]));
                let is_beside = |run: &&Run| {
                    let [start, end] = axis(area(run));
                    end.min(bottom) - start.max(top) >= (bottom - top).min(end - start) / 2.0
                };
                let own = paragraph.pieces.iter().filter_map(|(node, start)| {
                    let runs = texts.of_node.get(node)?.iter().map(|run| &texts.runs[*run]);
                    Some(runs.map(move |run| (*start + run.origin.at as usize, run)))
                });
                let line = own.flatten().filter(|(_, run)| is_beside(run));
                let end = |(_, run): &(usize, &Run)| run.origin.at;
                let (_, run) = match forward {
                    true => line.max_by_key(|run| (run.0, end(run))),
                    false => line.min_by_key(|run| (run.0, end(run))),
                }?;
                let places = sources(&run.text, run.source(document));
                run.point(document, if forward { places.last()?.1 } else { places.first()?.1 })
            }
            TextStep::Document => {
                let node = if let Some(host) = spook_bindings::editing_host(document, from.0) {
                    let mut visible =
                        document.descendants(host).filter(|node| texts.of_node.contains_key(node));
                    if forward { visible.last() } else { visible.next() }
                } else {
                    if forward { texts.order.last() } else { texts.order.first() }.copied()
                };
                edge(node?, forward)
            }
        }
    }

    /// The same, if that is in the same paragraph.
    fn step_in(&self, paragraph: &Paragraph, from: Point, step: TextStep, forward: bool) -> Option<Point> {
        let document = &*self.document.borrow();
        let at = paragraph.place(document, from)?;
        let styles = self.styles.borrow();
        let parent = document.flat_parent(from.0).and_then(|parent| styles.map().get(&parent));
        let collapses = parent.is_none_or(|style| style.white_space.collapses_spaces());
        let keeps_lines = parent.is_some_and(|style| style.white_space.preserves_newlines());
        let end = paragraph.end(keeps_lines);
        let to = paragraph.step(at, end, step == TextStep::Word, forward, collapses)?;
        paragraph.point(document, to, forward)
    }

    /// Where a place in the text is in the window, and what moves it.
    pub fn text_rect(&self, laid: &Laid, at: Point) -> Option<(Rect, Link)> {
        let document = self.document.borrow();
        let near = self.caret_texts(laid, &document, at);
        let (texts, at) = match &near {
            Some((texts, at)) => (texts, *at),
            None => (laid.texts(), laid.texts().resolve(&document, at)?),
        };
        let (index, at) = texts.run_of(&document, at)?;
        let run = &texts.runs[index];
        let along = run.extent(&self.fonts, at..at)[0];
        let ([x, y], rect) = (self.moved(laid, run.link).map(f64::from), run.rect([along, along]));
        Some((Rect { x: rect.x + x, y: rect.y + y, ..rect }, run.link))
    }

    /// The lines of a text for screen readers, in the document.
    pub fn read_lines(&self, laid: &Laid, node: NodeId) -> Vec<ShownLine> {
        let (texts, scroll) = (laid.texts(), self.scroll.get());
        let runs = texts.of_node.get(&node).into_iter().flatten().map(|run| &texts.runs[*run]);
        let line = |run: &Run| {
            let [x, y] = self.moved(laid, run.link);
            let rect = run.rect([0.0, run.sides()[0]]);
            let way = match (run.style.writing.is_vertical(), run.rtl) {
                (true, _) => Way::Down,
                (false, true) => Way::Left,
                (false, false) => Way::Right,
            };
            ShownLine {
                text: run.text.to_string(),
                area: [
                    rect.x as f32 + x + scroll[0],
                    rect.y as f32 + y + scroll[1],
                    rect.width as f32,
                    rect.height as f32,
                ],
                way,
                ends: run.ends(&self.fonts),
            }
        };
        let mut runs: Vec<&Run> = runs.filter(|run| !run.is_break).collect();
        // Text that runs both ways is out of order.
        runs.sort_by_key(|run| run.origin.at);
        runs.into_iter().map(line).collect()
    }

    /// Where part of a text is in the window, with a box for each line. A place
    /// between two letters has a box without a width.
    pub fn text_areas(&self, node: NodeId, part: Range<u32>) -> Vec<Rect> {
        let laid = self.laid_for(node);
        let document = &*self.document.borrow();
        // Scripts can ask for thousands.
        let near = laid.takes_glance().then(|| near::only(&laid, document, node).unwrap_or_default());
        let texts = near.as_ref().unwrap_or_else(|| laid.texts());
        let on_window = |run: &Run, extent: [f32; 2]| {
            let ([x, y], rect) = (self.moved(&laid, run.link).map(f64::from), run.rect(extent));
            Rect { x: rect.x + x, y: rect.y + y, ..rect }
        };
        if part.is_empty() {
            let Some((index, at)) = texts.run_of(document, (node, part.start)) else { return Vec::new() };
            let run = &texts.runs[index];
            return vec![on_window(run, run.extent(&self.fonts, at..at))];
        }
        let Some(text) = document.text(node) else { return Vec::new() };
        let part = byte(text, part.start)..byte(text, part.end);
        let runs = texts.of_node.get(&node).into_iter().flatten().map(|run| &texts.runs[*run]);
        let mut found: Vec<(Rect, bool)> = Vec::new();
        for run in runs.filter(|run| part.end > run.origin.at as usize) {
            let is_all = part == (0..text.len());
            let shown = if is_all { 0..run.text.len() } else { run.shown(document, &part) };
            if shown.is_empty() {
                continue;
            }
            let own = on_window(run, run.extent(&self.fonts, shown));
            let is_vertical = run.style.writing.is_vertical();
            let last = found.last_mut().filter(|(_, rtl)| *rtl == run.rtl);
            match last.and_then(|last| Some((join(last.0, own, is_vertical)?, last))) {
                Some((both, last)) => last.0 = both,
                None => found.push((own, run.rtl)),
            }
        }
        found.into_iter().map(|(area, _)| area).collect()
    }

    /// A highlight covers the union of its ranges. Merge them before shaping:
    /// overlapping ranges must not make a translucent background any darker.
    fn custom_marks(&self, document: &Document, texts: &Texts, selected: &mut Selected) {
        let registry = self.custom_highlights.borrow();
        let Some(registry) = registry.as_ref() else { return };
        let styles = self.styles.borrow();
        let font_units = |font: &_, unit| self.fonts.unit(font, unit);
        let has_text = |node| texts.of_node.contains_key(&node) || text_around(document, node).is_some();
        let mut offsets = HashMap::new();
        let mut positions = HashMap::new();
        let mut mappings = HashMap::new();
        registry.for_each_layer(document, self.root, |name, ranges| {
            let mut spans: HashMap<NodeId, Vec<Range<usize>>> = HashMap::new();
            let mut to_byte = |node, text: &str, offset, is_end: bool| {
                let index = offsets.entry(node).or_insert_with(|| Offsets::new(text));
                if is_end { index.highlight_end(text, offset) } else { index.byte(text, offset) }
            };
            for &(start, end) in ranges {
                // Most editor annotations stay within one text node.
                if start.0 == end.0
                    && let Some(text) = document.text(start.0)
                {
                    let part = to_byte(start.0, text, start.1, false)..to_byte(end.0, text, end.1, true);
                    if !part.is_empty() && has_text(start.0) {
                        spans.entry(start.0).or_default().push(part);
                    }
                    continue;
                }
                // A DOM range cannot select the contents of a shadow root
                // merely by spanning its host.
                let tree = document.root_of(start.0);
                visit_with(document, start, end, &mut to_byte, &mut |visit| {
                    let Visit::Text(node, part) = visit else { return };
                    let visible = !part.is_empty() && has_text(node);
                    if visible && document.root_of(node) == tree {
                        spans.entry(node).or_default().push(part);
                    }
                });
            }
            let mut colors = HashMap::new();
            let mut svg_colors = HashMap::new();
            for (node, mut parts) in spans {
                parts.sort_unstable_by_key(|part| part.start);
                parts.dedup_by(|next, previous| {
                    if next.start > previous.end {
                        return false;
                    }
                    previous.end = previous.end.max(next.end);
                    true
                });
                let Some(indices) = texts.of_node.get(&node) else {
                    // SVG positions glyphs in its own coordinate system. Keep
                    // offsets in the same units as the SVG letter origins.
                    let Some(element) = document.parent(node) else { continue };
                    let own = svg_colors
                        .entry(element)
                        .or_insert_with(|| styles.svg_highlight(document, element, Some(name), &font_units));
                    let Some([background, ink]) = *own else { continue };
                    let background = background.unwrap_or(Color::TRANSPARENT);
                    if background.a != 0 || ink.is_some() {
                        let text = document.text(node).unwrap_or("");
                        let index = offsets.entry(node).or_insert_with(|| Offsets::new(text));
                        let at = |offset| index.units(text, offset);
                        let ranges = parts.iter().map(|p| at(p.start)..at(p.end)).collect();
                        let layer = Highlight { ranges, background, ink, selection: false };
                        selected.highlights.entry(node).or_default().push(layer);
                    }
                    continue;
                };
                let length = document.text(node).map_or(0, str::len);
                for &index in indices {
                    let run = &texts.runs[index];
                    let Some(element) = run.element else { continue };
                    let own = colors.entry(element).or_insert_with(|| {
                        if document.element(element)?.is_text_control() {
                            return None;
                        }
                        styles.highlight_paint(document, element, Some(name), &font_units)
                    });
                    let Some(paint) = own.as_ref() else { continue };
                    // currentColor is the color of whichever layer is below.
                    let ink = paint.ink.filter(|_| !paint.follows);
                    let background = background_of(paint, ink.unwrap_or(run.style.color));
                    let background_follows = paint.background_follows && ink.is_none();
                    let decoration = added_lines(paint);
                    let shadows = paint.shadows.as_ref();
                    let is_seen = background.a != 0 || background_follows || ink.is_some();
                    if !is_seen && decoration.is_none() && shadows.is_none() {
                        continue;
                    }
                    let (mut geometry, mut shadow) = (None, None);
                    let mut add = |shown: Range<usize>| {
                        if !shown.is_empty() {
                            if let Some(own) = decoration
                                && geometry.is_none()
                            {
                                let fonts = &*self.fonts;
                                let own = (own, paint.underline_offset.as_ref());
                                let lines = spook_layout::highlight_lines(&run.style, own, ink, fonts);
                                geometry = Some(selected.decorations.len());
                                selected.decorations.push(lines);
                            }
                            if let Some(list) = shadows
                                && shadow.is_none()
                            {
                                shadow = Some(selected.shadows.len());
                                selected.shadows.push((list.clone(), ink.unwrap_or(run.style.color)));
                            }
                            let length = run.sides()[0];
                            let extent = if shown == (0..run.text.len()) {
                                [0.0, length]
                            } else {
                                let edges = positions
                                    .entry(index)
                                    .or_insert_with(|| highlight_positions(run, &self.fonts));
                                // Leading invisible characters can have no glyph.
                                let at = |i| edges.range(..=i).next_back().map_or(0.0, |(_, x)| *x);
                                let (from, to) = (at(shown.start), at(shown.end));
                                if run.rtl { [length - to, length - from] } else { [from, to] }
                            };
                            let mut mark = run.mark_at(extent, background, ink);
                            mark.background_follows = background_follows;
                            mark.own_lines = ink.map_or(OwnLines::Below, OwnLines::Ink);
                            mark.decoration = geometry;
                            mark.follows_ink =
                                ink.is_none() && decoration.is_some_and(|own| own.color.is_none());
                            mark.shadow = shadow;
                            mark.shadow_follows = ink.is_none() && shadows.is_some_and(|own| has_ink(own));
                            selected.custom.entry(run.address).or_default().push(mark);
                        }
                    };
                    let first = run.origin.at as usize;
                    let start = parts.partition_point(|part| part.end <= first);
                    let Some(part) = parts.get(start) else { continue };
                    if *part == (0..length) {
                        add(0..run.text.len());
                        continue;
                    }
                    let (places, boundaries) = mappings.entry(index).or_insert_with(|| {
                        let places = sources(&run.text, run.source(document));
                        let boundaries = (!run.text.is_ascii()).then(|| {
                            run.text
                                .grapheme_indices(true)
                                .map(|(at, _)| at)
                                .chain(std::iter::once(run.text.len()))
                                .collect::<Vec<_>>()
                        });
                        (places, boundaries)
                    });
                    let last = first + places.last().map_or(0, |(_, source)| *source);
                    // A combining mark can share all its ink with the base.
                    // Expand in displayed text (after text-transform), then
                    // union again so one translucent layer paints only once.
                    let mut pending = 0..0;
                    for part in parts[start..].iter().take_while(|part| part.start <= last) {
                        let mut shown = run.shown_in(places, part);
                        if shown.is_empty() {
                            continue;
                        }
                        if let Some(edges) = boundaries.as_ref() {
                            shown.start = edges[edges.partition_point(|&at| at <= shown.start) - 1];
                            shown.end = edges[edges.partition_point(|&at| at < shown.end)];
                        }
                        if shown.start > pending.end {
                            add(pending);
                            pending = shown;
                        } else {
                            pending.end = pending.end.max(shown.end);
                        }
                    }
                    add(pending);
                }
            }
        });
    }

    /// What of the text is selected, and how that looks.
    pub fn selected(&self, laid: &Laid, shown: Shown) -> Selected {
        let mut selected = Selected::default();
        let document = &*self.document.borrow();
        let caret = shown.caret.and_then(|at| {
            let near = self.caret_texts(laid, document, at);
            let (texts, at) = match &near {
                Some((texts, at)) => (texts, *at),
                None => (laid.texts(), laid.texts().resolve(document, at)?),
            };
            let (run, at) = texts.run_of(document, at)?;
            let run = &texts.runs[run];
            Some((run.origin.node, (run.address, run.extent(&self.fonts, at..at)[0])))
        });
        selected.caret = caret.map(|(_, caret)| caret);
        // Only the text that is part of it matters.
        let around = shown.custom.is_none().then(|| all_around(document, &shown.nodes(document)));
        let near = around.as_ref().filter(|_| !laid.has_texts());
        let near = near.map(|around| near::beside(laid, around, 0).unwrap_or_default());
        selected.around = around.map(|mut around| {
            around.extend(caret.iter().flat_map(|(node, _)| document.flat_ancestors(*node)));
            around
        });
        let texts = near.as_ref().unwrap_or_else(|| laid.texts());
        if shown.custom.is_some() {
            self.custom_marks(document, texts, &mut selected);
        }
        if let Some((start, end)) = shown.composing {
            visit(document, start, end, &mut |visit| {
                let Visit::Text(node, part) = visit else { return };
                let runs = texts.of_node.get(&node).map_or(&[][..], Vec::as_slice);
                for run in runs.iter().map(|run| &texts.runs[*run]) {
                    let shown = run.shown(document, &part);
                    if !shown.is_empty() {
                        selected.composing.insert(run.address, run.extent(&self.fonts, shown));
                    }
                }
            });
        }
        let Some((start, end)) = shown.range else { return selected };
        let styles = self.styles.borrow();
        let mut paints: HashMap<Option<NodeId>, Option<HighlightPaint>> = HashMap::new();
        visit(document, start, end, &mut |visit| {
            let Visit::Text(node, part) = visit else { return };
            if document.is_inert(node) {
                return;
            }
            let runs = texts.of_node.get(&node).map_or(&[][..], Vec::as_slice);
            let length = document.text(node).map_or(0, str::len);
            if let Some(parent) = document.parent(node).filter(|_| text_around(document, node).is_some()) {
                let is_off = |style: &Rc<ComputedStyle>| style.used_user_select == UserSelect::None;
                if !part.is_empty() && !styles.map().get(&parent).is_none_or(is_off) {
                    let text = document.text(node).unwrap_or("");
                    let font_units = |font: &_, unit| self.fonts.unit(font, unit);
                    let own = styles.svg_highlight(document, parent, None, &font_units);
                    let [background, ink] = own.unwrap_or([Some(SELECTION), None]);
                    let units = units(text, part.start)..units(text, part.end);
                    selected.highlights.entry(node).or_default().push(Highlight {
                        ranges: vec![units],
                        background: background.unwrap_or(Color::TRANSPARENT),
                        ink,
                        selection: true,
                    });
                }
                return;
            }
            for run in runs.iter().map(|run| &texts.runs[*run]).filter(|run| run.is_selectable()) {
                let shown = if part == (0..length) { 0..run.text.len() } else { run.shown(document, &part) };
                if shown.is_empty() {
                    continue;
                }
                let paint = paints.entry(run.element).or_insert_with(|| {
                    let units = |font: &_, unit| self.fonts.unit(font, unit);
                    styles.highlight_paint(document, run.element?, None, &units)
                });
                let Some(paint) = paint else {
                    let mut mark = run.mark(&self.fonts, shown, SELECTION, None);
                    mark.own_lines = OwnLines::Below;
                    selected.marks.insert(run.address, mark);
                    continue;
                };
                let custom = selected.custom.get(&run.address);
                let colored = custom.is_some_and(|marks| marks.iter().any(|mark| mark.ink.is_some()));
                // A rule with neither color leaves both as they are by default.
                let is_default = paint.background.is_none() && paint.ink.is_none();
                let follows = paint.follows || is_default;
                // Without a color of its own it shows that of the element, even
                // above a highlight. Only currentColor asks for what is below.
                let (ink, own_lines) = match paint.ink {
                    _ if follows => (None, OwnLines::Below),
                    Some(ink) => (Some(ink), OwnLines::Ink(ink)),
                    None => {
                        let own = run.element.and_then(|node| styles.map().get(&node));
                        (own.map(|style| style.color), OwnLines::Original)
                    }
                };
                let shown_ink = ink.filter(|ink| *ink != run.style.color || colored);
                let background = match is_default {
                    true => SELECTION,
                    false => background_of(paint, ink.unwrap_or(run.style.color)),
                };
                let mut mark = run.mark(&self.fonts, shown, background, shown_ink);
                mark.background_follows = paint.background_follows && follows;
                mark.own_lines = own_lines;
                if let Some(added) = added_lines(paint) {
                    let ink = paint.ink.filter(|_| !follows);
                    mark.decoration = Some(selected.decorations.len());
                    mark.follows_ink = follows && added.color.is_none();
                    let added = (added, paint.underline_offset.as_ref());
                    let lines = spook_layout::highlight_lines(&run.style, added, ink, &*self.fonts);
                    selected.decorations.push(lines);
                }
                if let Some(list) = &paint.shadows {
                    mark.shadow = Some(selected.shadows.len());
                    mark.shadow_follows = follows && has_ink(list);
                    selected.shadows.push((list.clone(), ink.unwrap_or(run.style.color)));
                }
                selected.marks.insert(run.address, mark);
            }
        });
        selected
    }

    /// The text between two places as it looks: with a line for each block, and
    /// without what the page does not show or keeps from being selected.
    pub fn text_between(&self, start: Point, end: Point) -> String {
        // Both visibility and user-select can change without moving a box.
        let laid = self.lay_out(true);
        let texts = laid.texts();
        let document = &*self.document.borrow();
        let styles = self.styles.borrow();
        let mut out = String::new();
        // Line breaks that are only needed if text follows.
        let mut breaks = 0;
        // Only a collapsed space can disappear at the end of a line. Text
        // from a preformatted run keeps all its spaces, including the last.
        let mut trim_space = false;
        // A range around a component does not include the component's own
        // shadow text. Explicit cross-tree selections can traverse the trees
        // containing either endpoint, including their common document.
        let roots = [start.0, end.0].map(|node| document.root_of(node));
        let included = |node| {
            let root = document.root_of(node);
            roots.contains(&root)
                || roots[0] != roots[1]
                    && roots.iter().any(|&own| document.is_shadow_including_ancestor(root, own))
        };
        // A skipped word or preserved space keeps neighboring collapsible
        // spaces apart. Text with no layout at all never separates them.
        let mut separated = false;
        let around = |node: NodeId| {
            let style = styles.map().get(&node)?;
            // What is far away can be selected like everything else.
            if !included(node) || style.display == Display::None || style.skips_content() {
                return None;
            }
            let is_paragraph = document.element(node).is_some_and(|e| e.is_html("p"));
            if text_around(document, node) == Some(node) {
                return Some(1);
            }
            Some(match style.display {
                Display::None | Display::Contents | Display::Inline => 0,
                Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineGridLanes
                | Display::InlineGridLanesPair => 0,
                Display::InlineTable | Display::InlineMath | Display::Cell => 0,
                _ if styles.map().is_skipped(document, node) => return None,
                _ if is_paragraph => 2,
                _ => 1,
            })
        };
        // A caret at the end of a line can select just the transition to
        // the next one, without selecting a character on either side.
        let shown = |node: &NodeId| {
            (texts.of_node.contains_key(node) || texts.spans.contains_key(node))
                && included(*node)
                && !document.is_inert(*node)
        };
        let before = std::cell::LazyCell::new(|| {
            if texts.of_node.contains_key(&start.0) {
                return Some(start.0).filter(shown);
            }
            let index = start.1.checked_sub(1)?;
            let previous = document.children(start.0).nth(index as usize);
            std::iter::successors(previous, |node| document.previous_sibling(*node)).find(shown)
        });
        let mut leading = false;
        // Cells that cannot be selected, as with the numbers of lines, are no
        // columns of what is copied.
        let is_column = |node: &NodeId| {
            let style = styles.map().get(node);
            style.is_some_and(|s| s.display == Display::Cell && s.used_user_select != UserSelect::None)
        };
        let mut column = None;
        visit(document, start, end, &mut |visit| match visit {
            Visit::Text(node, part) => {
                let of_svg = || {
                    let parent = document.parent(node).filter(|_| text_around(document, node).is_some());
                    styles.map().get(&parent?).filter(|style| style.visible && style.display != Display::None)
                };
                let run = texts.of_node.get(&node).map(|runs| &texts.runs[runs[0]].style);
                let Some(style) = run.or_else(of_svg) else { return };
                if part.is_empty() {
                    return;
                }
                if !included(node) || document.is_inert(node) || style.used_user_select == UserSelect::None {
                    separated = true;
                    return;
                }
                let whole = document.text(node).unwrap_or("");
                let (before, rest) = whole.split_at(part.start);
                let (text, rest) = rest.split_at(part.end - part.start);
                // Spaces in the middle of text are seen.
                let starts_inside = before.ends_with(|c: char| !c.is_ascii_whitespace());
                let space = style.white_space;
                let mut words = String::with_capacity(text.len());
                for c in text.chars().filter(|c| *c != '\u{ad}') {
                    let is_space = c.is_ascii_whitespace() && space.collapses_spaces();
                    if !is_space || (c == '\n' && space.preserves_newlines()) {
                        words.push(c);
                        continue;
                    }
                    let is_first = words.is_empty()
                        && !starts_inside
                        && (breaks > 0 || out.is_empty() || !separated && out.ends_with([' ', '\n', '\t']));
                    if !is_first && !words.ends_with([' ', '\n']) {
                        words.push(' ');
                    }
                }
                if words.is_empty() {
                    return;
                }
                separated = !space.collapses_spaces() && words.ends_with([' ', '\t']);
                if breaks > 0 {
                    if trim_space {
                        out.pop();
                    }
                    if !out.is_empty() {
                        let present = usize::from(out.ends_with('\n'));
                        out.extend(std::iter::repeat_n('\n', breaks - present));
                    } else if leading {
                        out.push('\n');
                    }
                    breaks = 0;
                }
                trim_space = space.collapses_spaces() && words.ends_with(' ') && rest.trim_ascii().is_empty();
                out.push_str(&words);
            }
            Visit::Enter(node) => {
                if document.element(node).is_some_and(|e| e.is_html("br")) {
                    // Styles alone cannot tell whether the break is under a
                    // hidden ancestor, unslotted, or display:contents.
                    if (texts.is_break(node) || texts.hidden_breaks.contains(&node))
                        && included(node)
                        && styles.map().get(&node).is_some_and(|s| s.used_user_select != UserSelect::None)
                        && !document.is_inert(node)
                    {
                        if trim_space {
                            out.pop();
                            trim_space = false;
                        }
                        if !out.is_empty() {
                            out.extend(std::iter::repeat_n('\n', breaks));
                        }
                        breaks = 0;
                        separated = false;
                        out.push('\n');
                    }
                    return;
                }
                let Some(space) = around(node) else { return };
                let style = &styles.map()[&node];
                if !style.visible || document.element(node).is_some_and(|e| e.is_text_control()) {
                    separated = true;
                }
                if is_column(&node) {
                    let mut siblings = std::iter::successors(document.previous_sibling(node), |node| {
                        document.previous_sibling(*node)
                    });
                    let previous = siblings.find(is_column);
                    // Empty cells count, or others would end up in their
                    // columns. What is before the selection does not.
                    if previous.is_some() && (!out.is_empty() || previous == column) {
                        if trim_space {
                            out.pop();
                            trim_space = false;
                        }
                        if !out.is_empty() {
                            let present = usize::from(out.ends_with('\n'));
                            out.extend(std::iter::repeat_n('\n', breaks.max(present) - present));
                        }
                        breaks = 0;
                        out.push('\t');
                        separated = false;
                    }
                    column = Some(node);
                }
                // A range starting between two whole blocks starts on the
                // second line. An inline prefix ends on the previous one.
                if space > 0 && out.is_empty() && !leading && shown(&node) {
                    leading |= before.is_some_and(|previous| {
                        around(previous).unwrap_or(0) == 0 || document.is_editing_host(node)
                    });
                }
                breaks = breaks.max(space);
            }
            Visit::Leave(node) => breaks = breaks.max(around(node).unwrap_or(0)),
        });
        if trim_space {
            out.pop();
        }
        // A range that stops inside the following line, or immediately
        // before it in the parent, includes the preceding block's ending.
        // Selecting all the contents of a container stops inside it.
        if breaks > 0 {
            let next = if texts.of_node.contains_key(&end.0) {
                Some(end.0).filter(shown)
            } else {
                document.children(end.0).skip(end.1 as usize).find(shown)
            };
            if out.is_empty() {
                if leading || before.is_some() && next.is_some_and(|node| around(node).unwrap_or(0) > 0) {
                    out.push('\n');
                }
            } else if next.is_some() {
                let present = usize::from(out.ends_with('\n'));
                out.extend(std::iter::repeat_n('\n', breaks - present));
            }
        }
        out
    }
}

impl Paragraph {
    /// The last place in it that shows. No line comes after a line break at the end
    /// of a block: <https://drafts.csswg.org/css-text-3/#white-space-phase-2>
    fn end(&self, keeps_lines: bool) -> usize {
        let is_shown = !keeps_lines || self.goes_on;
        let text = if is_shown { None } else { self.text.strip_suffix('\n') };
        text.map_or(self.text.len(), str::len)
    }

    /// Where the next letter or word that way ends, in a paragraph that shows until
    /// `end`. `None` if that is beyond it.
    fn step(&self, at: usize, end: usize, word: bool, forward: bool, collapses: bool) -> Option<usize> {
        let is_word = |range: &Range<usize>| self.text[range.clone()].contains(char::is_alphanumeric);
        let is_space = |c: char| c.is_ascii_whitespace() && collapses;
        let at = at.min(end);
        let (before, after) = self.text[..end].split_at(at);
        if (forward && after.trim_start_matches(is_space).is_empty())
            || (!forward && before.trim_end_matches(is_space).is_empty())
        {
            return None;
        }
        match (word, forward) {
            (true, true) => {
                let next = self.words(at).find(|word| word.end > at && is_word(word));
                Some(next.map_or(end, |word| word.end))
            }
            (true, false) => {
                let next = self.words(at).rev().find(|word| word.start < at && is_word(word));
                Some(next.map_or(0, |word| word.start))
            }
            (false, true) => {
                let spaces = after.len() - after.trim_start_matches(is_space).len();
                let letter = after.graphemes(true).next().map_or(0, str::len);
                Some(at + if spaces > 0 { spaces } else { letter })
            }
            (false, false) => {
                let spaces = before.len() - before.trim_end_matches(is_space).len();
                let letter = before.graphemes(true).next_back().map_or(0, str::len);
                Some(at - if spaces > 0 { spaces } else { letter })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::is_checking;
    use crate::{Key, Modifiers, Page};

    thread_local! {
        /// How many pieces of text were gathered.
        pub static FOUND: Cell<u64> = const { Cell::new(0) };
        /// How many times a position inside a run was measured from its glyphs.
        pub static MEASURED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn collapsed_carets_measure_one_endpoint() {
        let mut page = crate::Page::new(400.0, 120.0);
        page.load_html(
            "<div id=latin contenteditable>e\u{301}x</div><div id=arabic dir=rtl contenteditable>بِسم</div>
            <script>
                function check(element, at) {
                    const text = element.firstChild, range = new Range();
                    function rect(start, end) {
                        range.setStart(text, start);
                        range.setEnd(text, end);
                        return range.getClientRects()[0];
                    }
                    const before = rect(0, at), after = rect(at, text.length), caret = rect(at, at);
                    const [left, right] = element === arabic ? [after, before] : [before, after];
                    return left.width > 0 && right.width > 0 && caret.width === 0 &&
                        Math.abs(left.right - caret.x) < 0.01 && Math.abs(right.left - caret.x) < 0.01;
                }
            </script>",
            None,
        );
        page.wait();
        // Both first letters have a combining mark. The offsets here are UTF-16 units.
        for script in [
            "check(latin, 2)",
            "check(arabic, 2)",
            "latin.firstChild.insertData(2, 'y'); check(latin, 3)",
            "arabic.firstChild.insertData(2, 'ن'); check(arabic, 3)",
            "latin.firstChild.deleteData(2, 1); check(latin, 2)",
            "arabic.firstChild.deleteData(2, 1); check(arabic, 2)",
        ] {
            MEASURED.set(0);
            assert_eq!(page.evaluate(script).unwrap(), "true", "{script}");
            // One interior endpoint per adjoining range, and one for the caret.
            assert_eq!(MEASURED.get(), 3, "{script}");
        }
    }

    #[test]
    fn typing_does_not_look_at_all_text_of_the_page() {
        let found = |count: usize| {
            let mut page = Page::new(400.0, 300.0);
            let lines = "<p>one <b>two</b> three</p>".repeat(count);
            page.load_html(&format!("<!doctype html><div contenteditable id=q>{lines}</div>"), None);
            page.wait();
            page.evaluate("q.focus(); getSelection().collapse(q.children[1].lastChild, 3); 0").unwrap();
            page.wait();
            page.scene(1.0);
            let before = FOUND.get();
            for key in ["a", "b", "Backspace", "ArrowLeft", "c"] {
                page.key_pressed(&Key { key: key.into(), ..Key::default() });
                page.wait();
                page.scene(1.0);
                assert!(page.caret_area().is_some());
            }
            assert_eq!(page.evaluate("q.children[1].textContent").unwrap(), "one two thcaree");
            FOUND.get() - before
        };
        let few = found(20);
        assert!(few > 0);
        let many = found(3000);
        assert!(many == few || is_checking(), "{many} and not {few}");
    }

    /// Does something in an editor with so many paragraphs, some of them empty, and
    /// says how many pieces of text that gathered, and where the caret is then.
    fn gathered(count: usize, act: &dyn Fn(&mut Page)) -> (u64, String) {
        let mut page = Page::new(400.0, 300.0);
        let lines = "<p>one <b>two</b> three</p><p><br></p><p style='white-space:pre-wrap'>four\n</p>";
        let html = format!(
            "<!doctype html><style>* {{ margin: 0; font: 20px/30px monospace }}</style>
             <div contenteditable id=q>{}</div>",
            lines.repeat(count)
        );
        page.load_html(&html, None);
        page.wait();
        page.evaluate("q.focus(); getSelection().collapse(q.children[60].firstChild, 2); 0").unwrap();
        page.wait();
        page.scene(1.0);
        let before = FOUND.get();
        act(&mut page);
        page.wait();
        page.scene(1.0);
        let caret = "(s => { let n = s.focusNode, at = 0;
            while (n.parentNode != q) { while (n.previousSibling) { n = n.previousSibling; at++ } n = n.parentNode }
            return [[...q.children].indexOf(n), at, s.focusOffset, s.isCollapsed].join(' ') })(getSelection())";
        let found = FOUND.get() - before;
        (found, page.evaluate(caret).unwrap())
    }

    fn press(page: &mut Page, key: &str, modifiers: Modifiers) {
        page.key_pressed(&Key { key: key.into(), modifiers, ..Key::default() });
        page.wait();
        page.scene(1.0);
    }

    #[test]
    fn carets_move_without_all_text_of_the_page() {
        let shift = Modifiers { shift: true, ..Modifiers::default() };
        // Which paragraph the caret is in then, and whether nothing is selected.
        for (keys, modifiers, place, is_caret) in [
            (&["ArrowDown"][..], Modifiers::default(), 61, true),
            (&["ArrowDown"; 2], Modifiers::default(), 62, true),
            (&["ArrowUp"; 2], Modifiers::default(), 58, true),
            // Through the ends of paragraphs, also of one that ends with a line break.
            (&["ArrowRight"; 13], Modifiers::default(), 62, true),
            (&["ArrowRight"; 18], Modifiers::default(), 63, true),
            (&["ArrowLeft"; 3], Modifiers::default(), 59, true),
            // A selection over several paragraphs.
            (&["ArrowDown", "ArrowDown", "ArrowRight"], shift, 62, false),
        ] {
            let act = |page: &mut Page| keys.iter().for_each(|key| press(page, key, modifiers));
            let (few, end) = gathered(60, &act);
            let (many, other_end) = gathered(2000, &act);
            assert_eq!(other_end, end, "{keys:?}");
            let is_few = few > 0 && few < 100 * keys.len() as u64 && many == few;
            assert!(is_few || is_checking(), "{keys:?} {few} {many}");
            let ends = [format!("{place} "), format!(" {is_caret}")];
            assert!(end.starts_with(&ends[0]) && end.ends_with(&ends[1]), "{keys:?} {end}");
        }
    }

    /// One letter in a long page, or a few words at the end of a chat.
    #[test]
    fn only_the_text_at_the_caret_is_read() {
        let mut page = Page::new(300.0, 400.0);
        let line = "<p>some <b>text</b> on a line</p>";
        let html = format!(
            "<!doctype html><body><div id=before>{0}</div><div id=editor contenteditable><p id=own>one <i>two</i></p>\
            <p id=empty><br></p>{0}</div><div id=after>{0}</div><script></script>",
            line.repeat(100)
        );
        page.load_html(&html, None);
        page.wait();
        page.evaluate("getSelection().collapse(own.firstChild, 2)").unwrap();
        page.scene(1.0);
        for (step, is_drawn) in [
            ("own.firstChild.data = 'ones '", true),
            ("after.append('more')", true),
            ("own.firstChild.data = 'one '; getSelection().modify('move', 'forward', 'character')", true),
            ("own.firstChild.appendData('s'); getSelection().modify('move', 'backward', 'word')", true),
            ("getSelection().collapse(empty, 0)", true),
            ("after.append('more')", true),
            (
                "getSelection().setBaseAndExtent(own.firstChild, 1, own.lastChild, 1); after.append('more')",
                true,
            ),
            (
                "after.append('more'); range = new Range(); range.selectNodeContents(own.firstChild);
                range.getBoundingClientRect()",
                false,
            ),
        ] {
            FOUND.set(0);
            page.evaluate(step).unwrap();
            if is_drawn {
                page.scene(1.0);
                let frame = page.frame();
                let selected = frame.marks.as_ref().expect("a caret or a selection shows");
                assert!(!selected.shown().is_empty(), "after {step}");
            }
            let is_few = (1..40).contains(&FOUND.get()) || is_checking();
            assert!(is_few, "{} after {step}", FOUND.get());
        }
    }

    #[test]
    fn highlight_offsets_round_trip_across_multilingual_blocks() {
        let text = "aé🙂界b".repeat(4096);
        let offsets = Offsets::new(&text);
        assert_eq!(offsets.0.len(), 160);
        for i in (0..4096).rev() {
            let start = i * 11;
            let unit = i as u32 * 6;
            assert_eq!(offsets.byte(&text, unit + 2), start + 3);
            assert_eq!(offsets.byte(&text, unit + 3), start + 3);
            assert_eq!(offsets.highlight_end(&text, unit + 2), start + 3);
            assert_eq!(offsets.highlight_end(&text, unit + 3), start + 7);
            assert_eq!(offsets.highlight_end(&text, unit + 4), start + 7);
            assert_eq!(offsets.units(&text, start + 7), unit + 4);
        }
        assert_eq!(offsets.byte(&text, u32::MAX), text.len());
    }

    #[test]
    fn letters_know_where_they_come_from() {
        assert_eq!(sources("a \u{a0}b", "a  \u{a0}b"), [(0, 0), (1, 1), (2, 3), (4, 5), (5, 6)]);
        assert_eq!(sources("ab", "abc"), [(0, 0), (1, 1), (2, 2)]);
        assert_eq!(sources("a b", "a \n  b"), [(0, 0), (1, 1), (2, 5), (3, 6)]);
        assert_eq!(sources("AB", "a\u{ad}b"), [(0, 0), (1, 3), (2, 4)]);
        assert_eq!(sources("SSE", "ße"), [(0, 0), (2, 2), (3, 3)]);
        assert_eq!(sources("hy\u{2010}", "hyphen"), [(0, 0), (1, 1), (2, 2), (5, 2)]);
        assert_eq!(sources("", ""), [(0, 0)]);
    }

    #[test]
    fn units_and_bytes_are_the_same_places() {
        let text = "a\u{1F600}é";
        assert_eq!([0, 1, 5, 7].map(|at| units(text, at)), [0, 1, 3, 4]);
        assert_eq!([0, 1, 2, 3, 4, 9].map(|at| byte(text, at)), [0, 1, 1, 5, 7, 7]);
    }

    #[test]
    fn steps_go_by_letters_and_words() {
        let paragraph = Paragraph { text: "  It isn’t  so ".into(), ..Paragraph::default() };
        let step = |at, word, forward| paragraph.step(at, paragraph.text.len(), word, forward, true);
        assert_eq!(step(2, false, false), None);
        assert_eq!(step(2, false, true), Some(3));
        assert_eq!(step(4, false, true), Some(5));
        assert_eq!(step(12, false, true), Some(14));
        assert_eq!(step(4, true, true), Some(12));
        assert_eq!(step(12, true, false), Some(5));
        assert_eq!(step(16, true, true), None);
    }

    #[test]
    fn steps_go_by_words_without_spaces() {
        let paragraph = Paragraph {
            text: "a ภาษาไทยภาษาไทย b".into(), ..Paragraph::default()
        };
        let step = |at, forward| paragraph.step(at, paragraph.text.len(), true, forward, true);
        assert_eq!([2, 14, 20, 23, 35].map(|at| step(at, true)), [14, 23, 23, 35, 44].map(Some));
        assert_eq!([44, 35, 23, 17, 14].map(|at| step(at, false)), [35, 23, 14, 14, 2].map(Some));
        // The same words are found in the middle of a long text.
        let text = "ภาษาไทย".repeat(200);
        let paragraph = Paragraph { text, ..Paragraph::default() };
        let breaks = words::breaks(&paragraph.text);
        let at = breaks[breaks.len() / 2];
        let end = paragraph.text.len();
        assert_eq!(paragraph.step(at, end, true, true, true), Some(breaks[breaks.len() / 2 + 1]));
    }

    #[test]
    fn nothing_comes_after_a_line_break_that_ends_a_block() {
        for (text, goes_on, keeps_lines, forward, back) in [
            ("four\n", false, true, [Some(4), None, None], Some(3)),
            // Something without text is on the next line.
            ("four\n", true, true, [Some(4), Some(5), None], Some(4)),
            ("four\n", false, false, [Some(4), Some(5), None], Some(4)),
            ("abc\n\n", false, true, [Some(4), None, None], Some(3)),
        ] {
            let paragraph = Paragraph { text: text.into(), goes_on, ..Paragraph::default() };
            let end = paragraph.end(keeps_lines);
            let step = |at, forward| paragraph.step(at, end, false, forward, false);
            assert_eq!([3, 4, 5].map(|at| step(at, true)), forward, "{text:?} {goes_on} {keeps_lines}");
            assert_eq!(step(5, false), back, "{text:?} {goes_on} {keeps_lines}");
            assert_eq!(paragraph.step(4, end, true, true, false), forward[1]);
        }
    }

    /// The caret can be in front of a picture on its own line.
    #[test]
    fn carets_stop_before_what_has_no_text() {
        for (after, expected) in [
            ("<img width=9 height=9>", "5 true"),
            ("<b style='display:inline-block'>x</b>", "5 true"),
            ("<b style='display:block'>x</b>", "0 false"),
            ("", "0 false"),
        ] {
            let mut page = Page::new(400.0, 300.0);
            let html = format!(
                "<!doctype html><div contenteditable id=q><p style='white-space:pre-wrap'>four\n{after}</p><p>on</p></div>"
            );
            page.load_html(&html, None);
            page.wait();
            page.evaluate("text = q.firstChild.firstChild; q.focus(); getSelection().collapse(text, 4); 0")
                .unwrap();
            press(&mut page, "ArrowRight", Modifiers::default());
            let place = "(s => s.focusOffset + ' ' + (s.focusNode == text))(getSelection())";
            assert_eq!(page.evaluate(place).unwrap(), expected, "{after}");
        }
    }
}
