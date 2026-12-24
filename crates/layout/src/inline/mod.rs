//! Inline formatting: <https://drafts.csswg.org/css2/visuren.html#inline-formatting>
//!
//! Inline content becomes one string. Its line break opportunities cut it into
//! chunks that cannot be split, and lines are filled with whole chunks.

mod decoration;
mod emphasis;
mod order;
mod text;
pub mod transform;

use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, inset};
use crate::boxes::{BoxNode, InlineItem};
use crate::breaks::LineSpan;
use crate::clamp::Clamp;
use crate::floats::Flow;
use crate::position::{placeholder, relative_offset};
use crate::{Fragment, FragmentContent, Fragments, Origin, Rect, TextLines};
use order::Order;
use spook_css::inline::{Baseline, BaselineSource, InitialLetter, InitialLetterSink, Shift, TextEdge};
use spook_css::svg::SvgProperty;
use spook_css::text::TabSize;
use spook_css::{Clear, ComputedStyle, Display, Edges, LineHeight, TextAlign, VerticalAlign};
use spook_dom::NodeId;
use spook_text::{FontMetrics, ShapedText};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use text::Steps;
use unicode_segmentation::UnicodeSegmentation;

const SOFT_HYPHEN: char = '\u{ad}';
const HYPHEN: &str = "\u{2010}";
/// Words that may be cut are kept in parts of at most this many bytes.
const MAX_CUT: usize = 256;
/// The most lines worth balancing.
const MAX_BALANCED: usize = 10;

/// Stands in for an inline-block in the text given to the line breaker.
const OBJECT_REPLACEMENT: char = '\u{fffc}';

type Style = Rc<ComputedStyle>;

enum Event<'a> {
    /// `origin` is the node that the text comes from.
    Text {
        range: Range<usize>,
        node: Option<NodeId>,
        style: Style,
        origin: Option<NodeId>,
    },
    /// What the line break after this clears.
    Clear(Clear),
    Open {
        node: NodeId,
        style: Style,
        start: bool,
    },
    Close {
        end: bool,
    },
    Atomic {
        node: &'a BoxNode,
        end: usize,
    },
    OutOfFlow(&'a Rc<BoxNode>),
    Float(&'a Rc<BoxNode>),
}

/// The element that some text is in, and where each byte of it comes from.
type Sourced<'a> = (Option<NodeId>, &'a dyn Fn(usize) -> Option<Origin>);

/// The origin of what is some bytes further in a word, where nothing is left
/// out in between.
fn moved(origin: Option<Origin>, by: usize) -> Option<Origin> {
    origin.map(|origin| Origin { at: origin.at + by as u32, ..origin })
}

/// Something on a line. `Open` and `Close` mark the edges of inline boxes.
/// What has an odd level runs from right to left.
enum Piece {
    Text {
        text: String,
        shaped: Arc<ShapedText>,
        node: Option<NodeId>,
        style: Style,
        level: u8,
        origin: Option<Origin>,
    },
    Open {
        node: NodeId,
        style: Style,
        start: bool,
        level: Option<u8>,
    },
    Close {
        style: Style,
        end: bool,
        level: Option<u8>,
    },
    /// In a box of its own as it is large, and nearly all pieces are text.
    Atomic(Box<Atomic>),
    /// `after` is whether it follows anything on its line.
    OutOfFlow {
        node: Rc<BoxNode>,
        after: bool,
    },
}

struct Atomic {
    /// Size of the margin box, and where its baseline is from the top.
    width: f32,
    height: f32,
    baseline: f32,
    align: VerticalAlign,
    level: u8,
    /// Positioned relative to its margin box. Absent when only measuring.
    fragment: Option<Fragment>,
}

#[derive(Default)]
struct Chunk {
    pieces: Vec<Piece>,
    width: f32,
    /// Width of the spaces at the end, which may hang past the line's edge.
    trailing: f32,
    /// Whether they count for the width of a box that is as wide as its lines.
    preserved: bool,
    /// The line must end after this chunk.
    forced: bool,
    /// The floats that the next line has to be below, then.
    clear: Clear,
    /// Whether this is enough to make a line exist.
    solid: bool,
    /// Whether it has tabs, whose width depends on where they are.
    tabs: bool,
    /// Whether it may be cut if it does not fit on a line of its own.
    cuts: bool,
    /// The width of the hyphen that shows if the line ends here.
    hyphen: Option<f32>,
    /// The level of the paragraph that this is in.
    base: u8,
    /// Floats to place before this goes on a line.
    floats: Vec<Rc<BoxNode>>,
}

/// An inline box that is being filled.
struct OpenBox {
    node: NodeId,
    style: Style,
    metrics: FontMetrics,
    /// Whether the current line holds the box's left edge.
    first: bool,
    start: f32,
    baseline: f32,
    children: Vec<Fragment>,
}

/// Horizontal margin, border and padding at the start or end of an inline box.
struct InlineEdge {
    margin: f32,
    inset: f32,
}

fn left_edge(style: &ComputedStyle, basis: f32, start: bool) -> InlineEdge {
    if !start {
        return InlineEdge { margin: 0.0, inset: 0.0 };
    }
    InlineEdge {
        margin: style.margin.left.resolve(basis).unwrap_or(0.0),
        inset: style.border_width.left + style.padding.left.resolve(basis),
    }
}

fn right_edge(style: &ComputedStyle, basis: f32, end: bool) -> InlineEdge {
    if !end {
        return InlineEdge { margin: 0.0, inset: 0.0 };
    }
    InlineEdge {
        margin: style.margin.right.resolve(basis).unwrap_or(0.0),
        inset: style.border_width.right + style.padding.right.resolve(basis),
    }
}

fn start_edge(style: &ComputedStyle, basis: f32, start: bool) -> InlineEdge {
    if style.rtl { right_edge(style, basis, start) } else { left_edge(style, basis, start) }
}

fn end_edge(style: &ComputedStyle, basis: f32, end: bool) -> InlineEdge {
    if style.rtl { left_edge(style, basis, end) } else { right_edge(style, basis, end) }
}

/// The room a piece takes on a line.
fn advance(piece: &Piece, basis: f32) -> f32 {
    let edge = match piece {
        Piece::Text { shaped, .. } => return shaped.width,
        Piece::Atomic(atomic) => return atomic.width,
        Piece::OutOfFlow { .. } => return 0.0,
        Piece::Open { style, start, .. } => start_edge(style, basis, *start),
        Piece::Close { style, end, .. } => end_edge(style, basis, *end),
    };
    edge.margin + edge.inset
}

/// Puts a box into a line of `block`. Percentages refer to `basis`.
#[inline(never)]
fn as_atomic(
    node: &BoxNode,
    mut laid: LaidOut,
    (width, height): (f32, Option<f32>),
    block: &Style,
) -> Atomic {
    let margin = laid.margin;
    laid.fragment.rect.x = margin.left;
    laid.fragment.rect.y = margin.top;
    laid.fragment.shift(relative_offset(&node.style, width, height, block.rtl));
    let outer = margin.top + laid.fragment.rect.height + margin.bottom;
    let is_flipped = block.writing.is_flipped();
    let is_central = block.font().vertical.is_some();
    if is_flipped {
        laid.fragment.rect.y = outer - laid.fragment.rect.y - laid.fragment.rect.height;
    }
    // <https://drafts.csswg.org/css2/visudet.html#propdef-vertical-align>
    let scrolls = node.style.overflow_y.scrolls() && node.style.display == Display::InlineBlock;
    let baseline = match (node.style.vertical_align.source, node.style.display) {
        (BaselineSource::First, _) | (BaselineSource::Auto, Display::InlineTable) => laid.first_baseline,
        (BaselineSource::Last, _) => laid.last_baseline,
        _ => laid.last_baseline.filter(|_| !scrolls),
    };
    // What is scrolled out of sight is not lined up with.
    let limit = if scrolls { laid.fragment.rect.height } else { f32::INFINITY };
    let baseline = baseline.map(|baseline| baseline.min(limit));
    Atomic {
        width: margin.left + laid.fragment.rect.width + margin.right,
        height: outer,
        baseline: match baseline {
            Some(baseline) if is_flipped => outer - margin.top - baseline,
            Some(baseline) => margin.top + baseline,
            None if is_central => outer / 2.0,
            None => outer,
        },
        align: node.style.vertical_align.clone(),
        level: 0,
        fragment: Some(laid.fragment),
    }
}

impl Layout<'_> {
    /// Cuts inline content into unbreakable chunks. `basis` resolves percentage
    /// padding and margins.
    fn chunks(
        &self,
        items: &[InlineItem],
        block: &ComputedStyle,
        basis: f32,
        smallest: bool,
        atomic: &dyn Fn(&BoxNode) -> Atomic,
    ) -> Vec<Chunk> {
        let (text, events, steps) = text::collect(items);
        if events.is_empty() {
            return Vec::new();
        }
        let mut atomics = Vec::new();
        for event in &events {
            if let Event::Atomic { node, .. } = event {
                atomics.push(atomic(node));
            }
        }
        self.pieces((text, events, steps), atomics, block, basis, smallest)
    }

    /// The boxes in the text are laid out by now, so that boxes in boxes do not
    /// have all of this on the stack.
    #[inline(never)]
    fn pieces(
        &self,
        (text, events, steps): (String, Vec<Event>, Steps),
        atomics: Vec<Atomic>,
        block: &ComputedStyle,
        basis: f32,
        smallest: bool,
    ) -> Vec<Chunk> {
        let mut atomics = atomics.into_iter();
        let order = Order::new(&text, &events, block);
        let mut edge_levels = (0..).map(|index| order.as_ref()?.edge(index));
        let mut breaks = text::breaks(&text, &events, smallest).into_iter().peekable();
        // Words are about this long.
        let mut chunks = Vec::with_capacity(text.len() / 5 + 1);
        let mut chunk = Chunk::default();
        // A break was reached. It takes effect before the next piece, except
        // that the end of an inline box stays with the text it encloses.
        let mut broken = false;
        let mut open: Vec<Style> = Vec::new();
        for event in events {
            let stays = match event {
                Event::Close { .. } => true,
                Event::OutOfFlow(_) => !chunk.forced,
                _ => false,
            };
            if broken && !stays {
                chunks.push(std::mem::take(&mut chunk));
                broken = false;
            }
            match event {
                Event::Text { range, node, style, origin } => {
                    let from = |at: usize| origin.map(|node| Origin { node, at: steps.source(at) });
                    let mut start = range.start;
                    while start < range.end {
                        if broken {
                            chunks.push(std::mem::take(&mut chunk));
                        }
                        while breaks.next_if(|(at, _)| *at <= start).is_some() {}
                        let next = breaks.peek().copied().filter(|(at, _)| *at <= range.end);
                        let end = next.map_or(range.end, |(at, _)| at);
                        let forced = next.is_some_and(|(_, forced)| forced);
                        self.runs(&mut chunk, order.as_deref(), &text, start..end, (node, &from), &style);
                        chunk.solid = true;
                        chunk.forced |= forced;
                        broken = forced || (next.is_some() && style.white_space.wraps);
                        start = end;
                    }
                }
                Event::Open { node, style, start } => {
                    let edge = start_edge(&style, basis, start);
                    chunk.width += edge.margin + edge.inset;
                    // <https://drafts.csswg.org/css2/visuren.html#phantom-line-box>
                    chunk.solid |= edge.margin != 0.0 || edge.inset != 0.0;
                    open.push(style.clone());
                    chunk.pieces.push(Piece::Open {
                        node,
                        style,
                        start,
                        level: edge_levels.next().flatten(),
                    });
                }
                Event::Close { end } => {
                    let level = edge_levels.next().flatten();
                    let Some(style) = open.pop() else { continue };
                    let edge = end_edge(&style, basis, end);
                    if edge.margin != 0.0 || edge.inset != 0.0 {
                        chunk.trailing = 0.0;
                        chunk.solid = true;
                    }
                    chunk.width += edge.margin + edge.inset;
                    chunk.pieces.push(Piece::Close { style, end, level });
                }
                Event::Atomic { end, .. } => {
                    let Some(mut atomic) = atomics.next() else { continue };
                    if let Some(order) = &order {
                        (atomic.level, chunk.base) = (order.level(end - 1), order.base(end - 1));
                    }
                    chunk.width += atomic.width;
                    chunk.trailing = 0.0;
                    chunk.solid = true;
                    chunk.pieces.push(Piece::Atomic(atomic.into()));
                    while breaks.next_if(|(at, _)| *at < end).is_some() {}
                    broken = breaks.peek().is_some_and(|(at, _)| *at == end);
                }
                Event::OutOfFlow(node) => {
                    chunk.pieces.push(Piece::OutOfFlow { node: node.clone(), after: false })
                }
                Event::Float(node) => chunk.floats.push(node.clone()),
                Event::Clear(clear) => chunk.clear = clear,
            }
        }
        chunks.push(chunk);
        chunks
    }

    /// Adds text that has no break before its end, cut where its direction
    /// changes.
    #[inline(never)]
    fn runs(
        &self,
        chunk: &mut Chunk,
        order: Option<&Order>,
        text: &str,
        range: Range<usize>,
        source: Sourced,
        style: &Style,
    ) {
        let Some(order) = order else { return self.words(chunk, text, range, source, style, 0) };
        let Range { start: mut from, end } = range;
        chunk.base = order.base(from);
        while from < end {
            let level = order.level(from);
            let to = (from..end).find(|at| order.level(*at) != level).unwrap_or(end);
            self.words(chunk, text, from..to, source, style, level);
            from = to;
        }
    }

    /// The same for text of one direction.
    fn words(
        &self,
        chunk: &mut Chunk,
        text: &str,
        range: Range<usize>,
        (node, origin): Sourced,
        style: &Style,
        level: u8,
    ) {
        let (first, text) = (range.start, &text[range]);
        let request = style.font();
        let shape = |text: &str| self.shaper.shape_in(&request, text, Some(level % 2 == 1));
        let hangs = style.white_space.hangs();
        chunk.hyphen = None;
        let mut text = text.trim_end_matches('\n');
        if let Some(rest) = text.strip_suffix(SOFT_HYPHEN) {
            text = rest;
            chunk.hyphen = Some(shape(hyphen(style)).width);
        }
        // Nearly all chunks are one word.
        if chunk.pieces.is_empty() {
            chunk.pieces.reserve_exact(1);
        }
        chunk.preserved = !text.is_empty() && !style.white_space.collapses_spaces();
        let cuts = text::cuts_words(style);
        chunk.cuts |= cuts;
        let mut add = |content: &str, at: usize| {
            let shaped = if content == "\t" {
                chunk.tabs = true;
                Arc::default()
            } else {
                shape(content)
            };
            chunk.width += shaped.width;
            let trimmed = content.trim_end_matches(text::hangs);
            chunk.trailing = match () {
                // A forced break.
                () if content.is_empty() => chunk.trailing,
                () if !hangs || trimmed.len() == content.len() => 0.0,
                () if trimmed.is_empty() => chunk.trailing + shaped.width,
                () => shaped.width - self.kept_width(&shaped, || shape(trimmed)),
            };
            let style = style.clone();
            chunk.pieces.push(Piece::Text {
                text: content.to_owned(),
                shaped,
                node,
                style,
                level,
                origin: origin(first + at),
            });
        };
        if cuts && text.len() > MAX_CUT {
            // Cutting a line off takes as long as what it is cut from.
            let mut start = 0;
            for (at, cluster) in text.grapheme_indices(true) {
                let end = at + cluster.len();
                if cluster == "\t" || end - start > MAX_CUT {
                    if start < at {
                        add(&text[start..at], start);
                    }
                    start = at;
                }
                if cluster == "\t" {
                    add(cluster, at);
                    start = end;
                }
            }
            add(&text[start..], start);
        } else if text.contains('\t') {
            let mut at = 0;
            for part in text.split_inclusive('\t') {
                match part.strip_suffix('\t') {
                    Some("") => add("\t", at),
                    Some(before) => {
                        add(before, at);
                        add("\t", at + before.len());
                    }
                    None => add(part, at),
                }
                at += part.len();
            }
        } else {
            add(text, 0);
        }
    }

    /// The width without spaces that hang, which is measured only once.
    fn kept_width(&self, shaped: &ShapedText, shape: impl FnOnce() -> Arc<ShapedText>) -> f32 {
        *shaped.kept.get_or_init(|| shape().width)
    }

    /// Stretches the tabs of a chunk that starts at `x` to the next tab stop:
    /// <https://drafts.csswg.org/css-text/#tab-size-property>
    fn tabs(&self, chunk: &mut Chunk, start: f32, basis: f32, block: Option<&Style>) {
        if !chunk.tabs {
            return;
        }
        let mut x = start;
        for piece in &mut chunk.pieces {
            if let Piece::Text { text, shaped, style, .. } = piece
                && text == "\t"
            {
                let request = block.unwrap_or(style).font();
                let stop = match style.text.tab_size {
                    TabSize::Px(px) => px,
                    TabSize::Spaces(count) => count * self.shaper.shape(&request, " ").width,
                };
                let least = (self.shaper.shape(&request, "0").width - request.letter_spacing) / 2.0;
                let mut width = 0.0;
                if stop > 0.0 {
                    width = ((x / stop + 0.001).floor() + 1.0) * stop - x;
                    if width < least {
                        width += stop;
                    }
                }
                *shaped = Arc::new(ShapedText { width, ..ShapedText::default() });
            }
            x += advance(piece, basis);
        }
        chunk.width = x - start;
        chunk.trailing = 0.0;
        for piece in chunk.pieces.iter().rev() {
            match piece {
                Piece::Text { text, shaped, style, .. }
                    if style.white_space.hangs() && text.bytes().all(|b| matches!(b, b' ' | b'\t')) =>
                {
                    chunk.trailing += shaped.width;
                }
                Piece::OutOfFlow { .. } => {}
                _ => break,
            }
        }
    }

    /// Cuts a word that is wider than `room`, and returns the part that is left
    /// for the next lines: <https://drafts.csswg.org/css-text/#overflow-wrap-property>
    /// `any` is for words that would rather stay whole.
    fn cut(&self, chunk: &mut Chunk, room: f32, basis: f32, any: bool) -> Option<Chunk> {
        let mut x = 0.0;
        // Whether there is something to leave on this line, and the last place
        // to cut, as a piece and a part of its text.
        let mut some = false;
        let mut found = None;
        for (index, piece) in chunk.pieces.iter().enumerate() {
            let end = x + advance(piece, basis);
            match piece {
                Piece::Text { text, style, level, .. } if any || text::cuts_words(style) => {
                    if some {
                        found = Some((index, 0));
                    }
                    if end > room + 0.01 {
                        let at = self.fitting(text, style, *level, room - x);
                        let first = text.graphemes(true).next().map_or(0, str::len);
                        let at = if some { at } else { at.max(first) };
                        if at > 0 {
                            found = Some((index, at));
                        }
                    }
                    some |= !text.is_empty();
                }
                Piece::Text { text, .. } => some |= !text.is_empty(),
                Piece::Atomic(_) => some = true,
                _ => {}
            }
            if end > room + 0.01 && found.is_some() {
                break;
            }
            x = end;
        }
        let (index, at) = found?;
        let mut rest = chunk.pieces.split_off(index);
        if let Some(Piece::Text { text, shaped, node, style, level, origin }) = rest.first_mut()
            && at > 0
        {
            let level = *level;
            let kept = text[..at].to_owned();
            text.drain(..at);
            *shaped = self.shape(style, text, level);
            let whole = text.is_empty();
            let shaped = self.shape(style, &kept, level);
            let (node, style, start) = (*node, style.clone(), *origin);
            *origin = moved(start, at);
            let kept = Piece::Text { text: kept, shaped, node, style, level, origin: start };
            chunk.pieces.push(kept);
            if whole {
                rest.remove(0);
            }
        }
        // The ends of boxes stay with what they enclose.
        let ends = rest.iter().take_while(|piece| matches!(piece, Piece::Close { .. })).count();
        chunk.pieces.extend(rest.drain(..ends));
        if !rest.iter().any(|piece| matches!(piece, Piece::Text { .. } | Piece::Atomic(_))) {
            chunk.pieces.append(&mut rest);
            return None;
        }
        let kept: f32 = chunk.pieces.iter().map(|piece| advance(piece, basis)).sum();
        let rest = Chunk {
            // Without adding it all up again.
            width: (chunk.width - kept).max(0.0),
            pieces: rest,
            floats: Vec::new(),
            ..*chunk
        };
        (chunk.width, chunk.trailing, chunk.hyphen, chunk.forced) = (kept, 0.0, None, false);
        Some(rest)
    }

    fn shape(&self, style: &ComputedStyle, text: &str, level: u8) -> Arc<ShapedText> {
        self.shaper.shape_in(&style.font(), text, Some(level % 2 == 1))
    }

    /// How much of `text` fits, in whole letters.
    fn fitting(&self, text: &str, style: &Style, level: u8, room: f32) -> usize {
        let ends: Vec<usize> = text.grapheme_indices(true).map(|(at, c)| at + c.len()).collect();
        let count = ends.partition_point(|end| {
            let hangs = style.white_space.hangs();
            let text = &text[..*end];
            let text = if hangs { text.trim_end_matches(text::hangs) } else { text };
            self.shape(style, text, level).width <= room + 0.01
        });
        count.checked_sub(1).map_or(0, |last| ends[last])
    }

    /// The width that makes lines about equally long without adding any:
    /// <https://drafts.csswg.org/css-text-4/#text-wrap-style>
    fn balanced(&self, mut chunks: &[Chunk], width: f32, block: &Style, clamp: Option<&Clamp>) -> f32 {
        let indent = block.text_indent.resolve(width);
        let mut ellipsis = 0.0;
        // Only lines that show count.
        if let Some(clamp) = clamp
            && let Some(left) = clamp.left()
        {
            let shown = shown(chunks, width, indent, left);
            if shown < chunks.len() || clamp.more {
                let text = clamp.ellipsis.as_deref().unwrap_or_default();
                ellipsis = self.shaper.shape(&block.font(), text).width;
            }
            chunks = &chunks[..shown];
        }
        let count = |limit: f32| {
            let (mut lines, mut used, mut solid) = (1, indent, false);
            for (index, chunk) in chunks.iter().enumerate() {
                let limit = if index + 1 == chunks.len() { limit - ellipsis } else { limit };
                if solid && used + chunk.width - chunk.trailing > limit + 0.01 {
                    (lines, used, solid) = (lines + 1, 0.0, false);
                }
                used += chunk.width;
                solid |= chunk.solid;
                if chunk.forced {
                    (lines, used, solid) = (lines + 1, 0.0, false);
                }
            }
            lines
        };
        let lines = count(width);
        if !(2..=MAX_BALANCED).contains(&lines) || chunks.iter().any(|c| c.tabs || !c.floats.is_empty()) {
            return width;
        }
        let widest = chunks.iter().map(|chunk| chunk.width - chunk.trailing).fold(0.0, f32::max);
        let (mut low, mut high) = (widest.min(width), width);
        if count(low) == lines {
            return low;
        }
        while high - low > 0.5 {
            let middle = (low + high) / 2.0;
            if count(middle) > lines { low = middle } else { high = middle }
        }
        high
    }

    /// The width of the longest line if lines only end where they must, or
    /// wherever they can.
    pub fn intrinsic_inline(&self, items: &[InlineItem], block: &ComputedStyle, intrinsic: Intrinsic) -> f32 {
        let indent = block.text_indent.resolve(0.0);
        let measure = |node: &BoxNode| Atomic {
            width: self.outer_intrinsic(node, intrinsic),
            height: 0.0,
            baseline: 0.0,
            align: VerticalAlign::default(),
            level: 0,
            fragment: None,
        };
        let (mut widest, mut line, mut trailing, mut preserved) = (0.0f32, indent, 0.0, false);
        for mut chunk in self.chunks(items, block, 0.0, intrinsic == Intrinsic::Min, &measure) {
            self.tabs(&mut chunk, line, 0.0, None);
            for float in &chunk.floats {
                let width = self.outer_intrinsic(float, intrinsic);
                match intrinsic {
                    Intrinsic::Min => widest = widest.max(width),
                    Intrinsic::Max => line += width,
                }
            }
            line += chunk.width;
            trailing = if chunk.preserved && chunk.forced && intrinsic == Intrinsic::Max {
                0.0
            } else {
                chunk.trailing
            };
            preserved = chunk.preserved;
            if chunk.forced || intrinsic == Intrinsic::Min {
                widest = widest.max(line - trailing);
                line = 0.0;
                trailing = 0.0;
            }
        }
        if preserved && intrinsic == Intrinsic::Max {
            trailing = 0.0;
        }
        widest.max(line - trailing).max(0.0)
    }

    pub fn inline(
        &self,
        items: &[InlineItem],
        width: f32,
        height: Option<f32>,
        block: &Style,
        flow: &mut Flow,
    ) -> Contents {
        let atomic = |node: &BoxNode| {
            let laid = self.inline_block(node, width, height);
            as_atomic(node, laid, (width, height), block)
        };
        if flow.is_done() {
            return Contents::default();
        }
        let mut rest = items;
        let mut initial = None;
        let mut owned = Vec::new();
        let first = items.iter().position(|item| match item {
            InlineItem::Text { text, .. } => !text.chars().all(char::is_whitespace),
            _ => true,
        });
        if let Some(at) = first
            && let [
                InlineItem::Open { start: true, .. },
                InlineItem::Text { text, node, style: letter_style, origin },
                InlineItem::Close { end: true, .. },
                ..,
            ] = &items[at..]
            && matches!(letter_style.initial_letter, InitialLetter::Size { .. })
        {
            initial = Some((letter_style.clone(), text.clone(), *node, *origin));
            if at == 0 {
                rest = &items[3..];
            } else {
                owned.extend(items[..at].iter().cloned());
                owned.extend(items[at + 3..].iter().cloned());
                rest = &owned;
            }
        }
        let trims = self.trims.take();
        let chunks = self.chunks(rest, block, width, false, &atomic);
        self.trims.set(trims);
        let shaper = self.shaper;
        let mut initial_fragment = None;
        let mut start = 0.0;
        if let Some((style, text, node, origin)) = &initial
            && let InitialLetter::Size { size, sink } = style.initial_letter
        {
            let block_metrics = shaper.metrics(&block.font());
            let extent = self.extent(block);
            let line_height = extent.above + extent.below;
            let dropped = size.floor().max(1.0);
            let sunk = match sink {
                None | Some(InitialLetterSink::Drop) => dropped,
                Some(InitialLetterSink::Raise) => 1.0,
                Some(InitialLetterSink::Lines(lines)) => lines as f32,
            };
            let raw = shaper.metrics(&style.font());
            let ratio = (raw.cap_height / style.font_size.max(1.0)).max(0.01);
            let wanted = (size - 1.0).max(0.0) * line_height + block_metrics.cap_height;
            let used = (wanted / ratio).max(1.0);
            start = (dropped - sunk).max(0.0) * line_height;
            let mut letter = (**style).clone();
            letter.font_size = used;
            let font = letter.font();
            let shaped = shaper.shape_in(&font, text, Some(block.rtl));
            let metrics = shaper.metrics(&font);
            let width_used = shaped.width;
            let height_used = metrics.ascent + metrics.descent;
            let baseline = extent.above + (dropped - 1.0) * line_height;
            let top = (baseline - metrics.ascent).max(0.0);
            let on_left = !block.rtl;
            let [fx, fy] = flow.place(0.0, [width_used, top + height_used], width, on_left, None);
            let fragment = Fragment {
                node: *node,
                style: Rc::new(letter),
                rect: Rect { x: fx, y: fy + top, width: width_used, height: height_used },
                border: Edges::default(),
                ends: [true; 2],
                cut: None,
                breaking: None,
                scrolling: None,
                content: FragmentContent::Text {
                    text: text.as_str().into(),
                    shaped,
                    metrics,
                    lines: None,
                    rtl: block.rtl,
                    origin: *origin,
                },
                children: Fragments::default(),
            };
            initial_fragment = Some(fragment);
        }
        let mut contents = self.fill(chunks, width, height, block, flow, start);
        if let Some(fragment) = initial_fragment {
            contents.fragments.insert(0, fragment);
        }
        if let (true, Some(baseline)) = (trims[1], contents.last_baseline) {
            contents.height = baseline + self.text_edge(block, block.writing.is_flipped());
            if let Some(line) = contents.lines.last_mut() {
                line.bottom = contents.height;
            }
            contents.height = flow.end(contents.clear, contents.height).unwrap_or(contents.height);
        }
        contents
    }

    /// Fills lines with chunks. Apart from the above, as few locals as possible
    /// should be on the stack while boxes in boxes are laid out.
    fn fill(
        &self,
        chunks: Vec<Chunk>,
        width: f32,
        height: Option<f32>,
        block: &Style,
        flow: &mut Flow,
        start: f32,
    ) -> Contents {
        let trims = self.trims.take();
        let strut = self.extent(block);
        let indent = block.text_indent.resolve(width);
        let contents = Contents { height: start, ..Contents::default() };
        let line_height = strut.above + strut.below;
        let mut lines = Lines {
            layout: self,
            block,
            strut,
            width,
            height,
            edges: flow.free(start, line_height, width),
            indent,
            contents,
            trims: trims[0],
            open: Vec::new(),
            ellipsis: None,
        };
        // How many chunks are left that make a line exist.
        let mut left = chunks.iter().filter(|chunk| chunk.solid).count();
        let mut line: Vec<Chunk> = Vec::new();
        // Floats that did not fit beside the current line.
        let mut waiting: Vec<Rc<BoxNode>> = Vec::new();
        let mut used = indent;
        let mut trailing = 0.0;
        let mut tall = line_height;
        let mut solid = false;
        let limit = match block.text.balance && flow.is_clear(0.0) {
            true => self.balanced(&chunks, width, block, flow.clamp.as_ref()),
            false => f32::INFINITY,
        };
        let mut chunks = chunks.into_iter().peekable();
        // What is left of a word that was cut.
        let mut rest = None;
        let mut is_rest = false;
        while let Some(mut chunk) = rest.take().or_else(|| chunks.next()) {
            for float in std::mem::take(&mut chunk.floats) {
                let room = lines.edges.1 - lines.edges.0 - (used - trailing);
                if !waiting.is_empty() || (solid && self.float_width(&float, width, height) > room + 0.01) {
                    waiting.push(float);
                    continue;
                }
                let top = lines.contents.height;
                lines.contents.fragments.push(self.float(&float, top, (width, height), block, flow));
                lines.edges = flow.free(top, tall, width);
            }
            left -= usize::from(chunk.solid && !std::mem::take(&mut is_rest));
            self.tabs(&mut chunk, used, width, Some(block));
            let mut needed = chunk.width - chunk.trailing;
            if let Some(hyphen) = chunk.hyphen {
                // The hyphen needs room too, unless the word goes on.
                let room = lines.edges.1 - lines.edges.0 - used;
                let whole = needed + chunks.peek().map_or(0.0, |next| next.width - next.trailing);
                if whole > room + 0.01 {
                    needed += hyphen;
                }
            }
            let before = lines.edges;
            if !flow.is_empty() {
                let height = self.chunk_height(&chunk);
                if solid && height > tall {
                    lines.edges = flow.free(lines.contents.height, height, width);
                }
                tall = tall.max(height);
            }
            if solid && used + needed > (lines.edges.1 - lines.edges.0).min(limit) + 0.01 {
                // The line has no room for this, so it is not as tall either.
                lines.edges = before;
                if lines.end(&mut line, false, true, flow) {
                    lines.leave_out(std::iter::once(chunk).chain(chunks));
                    return lines.contents;
                }
                lines.next(&mut waiting, line_height, flow);
                used = 0.0;
                tall = if flow.is_empty() { line_height } else { line_height.max(self.chunk_height(&chunk)) };
                solid = false;
                self.tabs(&mut chunk, used, width, Some(block));
            }
            if !solid && chunk.solid && !flow.is_empty() {
                // Without room for even one word, go below the next float.
                let (top, left, right) = flow.fit_line(lines.contents.height, [used + needed, tall], width);
                lines.contents.height = top;
                lines.edges = (left, right);
            }
            if !solid && chunk.cuts {
                let room = lines.edges.1 - lines.edges.0 - used;
                if chunk.width - chunk.trailing > room + 0.01 {
                    rest = self.cut(&mut chunk, room, width, false);
                }
            }
            used += chunk.width;
            trailing = chunk.trailing;
            solid |= chunk.solid;
            let (forced, clear) = (chunk.forced, chunk.clear);
            line.push(chunk);
            if forced || rest.is_some() {
                is_rest = rest.is_some();
                if lines.end(&mut line, forced, is_rest || left > 0, flow) {
                    lines.leave_out(rest.into_iter().chain(chunks));
                    return lines.contents;
                }
                lines.next(&mut waiting, line_height, flow);
                lines.contents.clear = if forced { clear } else { Clear::default() };
                if let Some(end) = flow.end(lines.contents.clear, lines.contents.height) {
                    lines.contents.height = end;
                    lines.edges = flow.free(end, line_height, width);
                }
                (used, trailing, tall) = (0.0, 0.0, line_height);
                solid = false;
            }
        }
        if !line.is_empty() {
            if solid {
                lines.contents.clear = Clear::default();
            }
            lines.end(&mut line, true, false, flow);
        }
        lines.next(&mut waiting, line_height, flow);
        lines.contents
    }

    /// How tall a chunk makes a line, leaving out any vertical alignment.
    fn chunk_height(&self, chunk: &Chunk) -> f32 {
        let heights = chunk.pieces.iter().map(|piece| match piece {
            Piece::Text { style, .. } => {
                let extent = self.extent(style);
                extent.above + extent.below
            }
            Piece::Atomic(atomic) => atomic.height,
            _ => 0.0,
        });
        heights.fold(0.0, f32::max)
    }

    /// The width of a float's margin box.
    fn float_width(&self, node: &BoxNode, width: f32, height: Option<f32>) -> f32 {
        let margin = [&node.style.margin.left, &node.style.margin.right];
        let margin: f32 = margin.iter().filter_map(|m| m.resolve(width)).sum();
        let inset = inset(&node.style, width);
        let horizontal = inset.left + inset.right + margin;
        let available = (width - horizontal).max(0.0);
        self.content_width(node, (width, height), available, Sizing::ShrinkToFit) + horizontal
    }

    /// Font metrics, and how far a line holding this text extends above and
    /// below the baseline once `line-height` is applied.
    pub fn extent(&self, style: &ComputedStyle) -> Extent {
        let metrics = self.shaper.metrics(&style.font());
        let content = metrics.ascent + metrics.descent;
        let height = match style.line_height {
            LineHeight::Normal => content + metrics.line_gap,
            LineHeight::Number(n) => n * style.font_size,
            LineHeight::Px(px) => px,
        };
        let mut half = (height - content) / 2.0;
        if metrics.ascent.fract() == 0.0 {
            // Text stays at whole pixels, as in other browsers.
            half = half.floor();
        }
        let mut above = metrics.ascent + half;
        let mut below = height - above;
        if let Some([up, down]) = emphasis::extent(style, self.shaper) {
            above = above.max(up);
            below = below.max(down);
        }
        Extent { metrics, above, below }
    }

    /// How far a line in the font of a box is above its baseline.
    fn line_in(&self, style: &ComputedStyle, line: Baseline) -> f32 {
        let lines = || self.shaper.baselines(&style.font());
        match line {
            Baseline::Own => 0.0,
            Baseline::TextTop => self.shaper.metrics(&style.font()).ascent,
            Baseline::TextBottom => -self.shaper.metrics(&style.font()).descent,
            Baseline::Alphabetic => lines().alphabetic,
            Baseline::Ideographic => lines().ideographic[1],
            Baseline::Middle => lines().middle,
            Baseline::Central => lines().central,
            Baseline::Mathematical => lines().mathematical,
            Baseline::Hanging => lines().hanging,
        }
    }

    /// How far the text of a box goes above its baseline, or below it, for
    /// `text-box-trim`: <https://drafts.csswg.org/css-inline-3/#text-edges>
    fn text_edge(&self, style: &ComputedStyle, is_above: bool) -> f32 {
        let [above, below] = style.text.box_edges.unwrap_or([TextEdge::Text; 2]);
        let font = style.font();
        let metrics = self.shaper.metrics(&font);
        let lines = || self.shaper.baselines(&font);
        if is_above {
            return match above {
                TextEdge::Text => metrics.ascent,
                TextEdge::Cap => metrics.cap_height - metrics.sunk,
                TextEdge::Ex => metrics.x_height - metrics.sunk,
                TextEdge::Ideographic => lines().ideographic[0],
                TextEdge::IdeographicInk => lines().ink[0],
                TextEdge::Alphabetic => lines().alphabetic,
            };
        }
        match below {
            TextEdge::Ideographic => -lines().ideographic[1],
            TextEdge::IdeographicInk => -lines().ink[1],
            TextEdge::Alphabetic => -lines().alphabetic,
            _ => metrics.descent,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Extent {
    metrics: FontMetrics,
    pub above: f32,
    pub below: f32,
}

/// Boxes on a line whose baselines are tied to each other. The first group is
/// the line itself; those at the edges or in the center of lines start others.
struct Group {
    /// How much of the rest of the line is above it, if that is what counts.
    part: Option<f32>,
    above: f32,
    below: f32,
    baseline: f32,
}

impl Group {
    fn include(&mut self, shift: f32, above: f32, below: f32) {
        self.above = self.above.max(above - shift);
        self.below = self.below.max(below + shift);
    }
}

/// How far an inline box's baseline is below that of its group.
#[derive(Clone, Copy)]
struct Level {
    group: usize,
    shift: f32,
    metrics: FontMetrics,
    font_size: f32,
}

/// Places finished lines one below the other.
struct Lines<'a> {
    layout: &'a Layout<'a>,
    block: &'a Style,
    /// What the block's own font asks of every line.
    strut: Extent,
    width: f32,
    /// The block's height if it does not depend on the content.
    height: Option<f32>,
    /// Where the current line starts and ends between the floats.
    edges: (f32, f32),
    /// Space before the next line, which only the first one has.
    indent: f32,
    contents: Contents,
    /// Whether to leave out what is above the text in the first line.
    trims: bool,
    /// Inline boxes that continue onto the next line.
    open: Vec<OpenBox>,
    /// Goes at the end of the next line, where the content is cut off.
    ellipsis: Option<Arc<ShapedText>>,
}

impl Lines<'_> {
    /// Puts a box in a group, and works out its place in there. `own` is what a
    /// box with text looks like.
    fn align(
        &self,
        align: &VerticalAlign,
        (parent, around): (Level, &ComputedStyle),
        [above, below]: [f32; 2],
        own: Option<(&ComputedStyle, FontMetrics)>,
        groups: &mut Vec<Group>,
    ) -> Level {
        let (metrics, font_size) =
            own.map_or((parent.metrics, 0.0), |(style, metrics)| (metrics, style.font_size));
        let line = match align.line {
            Baseline::Own => Baseline::named(around.svg.word(SvgProperty::DominantBaseline)),
            line => line,
        };
        let mut shift = parent.shift;
        if line == Baseline::Middle {
            // The middle of the box itself, whatever is in it.
            shift += (above - below - parent.metrics.x_height) / 2.0;
        } else if line != Baseline::Own {
            let theirs = self.layout.line_in(around, line);
            let ours = match (line, own) {
                (Baseline::TextTop, _) | (Baseline::Hanging, None) => above,
                (Baseline::TextBottom, _) | (Baseline::Ideographic, None) => -below,
                (_, Some((style, _))) => self.layout.line_in(style, line),
                (Baseline::Alphabetic, None) if metrics.sunk == 0.0 => 0.0,
                (Baseline::Alphabetic, None) => -below,
                (_, None) => (above - below) / 2.0,
            };
            shift += ours - theirs;
        }
        let part = match &align.shift {
            Shift::By(length) => {
                shift -= length.resolve(above + below);
                None
            }
            // How much is up to us. These are common choices.
            Shift::Sub => {
                shift += parent.font_size / 5.0 + 1.0;
                None
            }
            Shift::Super => {
                shift -= parent.font_size / 3.0 + 1.0;
                None
            }
            Shift::Top => Some(0.0),
            Shift::Center => Some(0.5),
            Shift::Bottom => Some(1.0),
        };
        if part.is_some() {
            groups.push(Group { part, above, below, baseline: 0.0 });
            return Level { group: groups.len() - 1, shift: 0.0, metrics, font_size };
        }
        groups[parent.group].include(shift, above, below);
        Level { group: parent.group, shift, metrics, font_size }
    }

    /// Vertical positions for everything on a line, in the order its open
    /// boxes, `Open` pieces and atomic pieces come. Also returns its height.
    /// <https://drafts.csswg.org/css2/visudet.html#line-height>
    fn levels(&self, pieces: &[Piece]) -> (Vec<Group>, Vec<Level>, f32) {
        let Extent { metrics, above, below } = self.strut;
        let mut groups = vec![Group { part: None, above, below, baseline: 0.0 }];
        let line = Level { group: 0, shift: 0.0, metrics, font_size: self.block.font_size };
        let mut stack: Vec<(Level, &ComputedStyle)> = vec![(line, self.block)];
        let mut levels = Vec::new();
        fn enter<'a>(
            lines: &Lines,
            style: &'a ComputedStyle,
            stack: &mut Vec<(Level, &'a ComputedStyle)>,
            groups: &mut Vec<Group>,
        ) -> Level {
            let Extent { metrics, above, below } = lines.layout.extent(style);
            let parent = stack[stack.len() - 1];
            let own = Some((style, metrics));
            let level = lines.align(&style.vertical_align, parent, [above, below], own, groups);
            stack.push((level, style));
            level
        }
        for open in &self.open {
            levels.push(enter(self, &open.style, &mut stack, &mut groups));
        }
        for piece in pieces {
            match piece {
                Piece::Open { style, .. } => levels.push(enter(self, style, &mut stack, &mut groups)),
                Piece::Close { .. } => _ = stack.pop(),
                Piece::Atomic(atomic) => {
                    let extent = [atomic.baseline, atomic.height - atomic.baseline];
                    let parent = stack[stack.len() - 1];
                    levels.push(self.align(&atomic.align, parent, extent, None, &mut groups));
                }
                Piece::Text { shaped, style, .. } => {
                    // Each font that is used counts.
                    if let ([above, below], LineHeight::Normal) = (shaped.fallback, style.line_height) {
                        let Level { group, shift, .. } = stack[stack.len() - 1].0;
                        groups[group].include(shift, above, below);
                    }
                }
                Piece::OutOfFlow { .. } => {}
            }
        }
        // Boxes aligned to the edges only matter if they are taller than the rest.
        let (mut above, mut below) = (groups[0].above, groups[0].below);
        for part in [0.0, 1.0, 0.5] {
            let own = groups.iter().filter(|group| group.part == Some(part));
            let more = own.map(|group| group.above + group.below).fold(0.0, f32::max) - above - below;
            if more > 0.0 {
                (above, below) = (above + more * part, below + more * (1.0 - part));
            }
        }
        let height = above + below;
        for group in &mut groups {
            group.baseline = match group.part {
                Some(part) => (height - group.above - group.below) * part + group.above,
                None => above,
            };
        }
        (groups, levels, height)
    }

    /// Ends a line. `more` is whether anything follows in this block. Returns
    /// whether that is hidden: <https://drafts.csswg.org/css-overflow-4/#block-ellipsis>
    fn end(&mut self, line: &mut Vec<Chunk>, last: bool, more: bool, flow: &mut Flow) -> bool {
        let solid = line.iter().any(|chunk| chunk.solid);
        if solid
            && let Some(clamp) = flow.clamp.as_ref().filter(|clamp| clamp.is_last() && (more || clamp.more))
            && let Some(text) = clamp.ellipsis.as_ref().filter(|text| !text.is_empty())
        {
            let mut ellipsis = self.layout.shaper.shape(&self.block.font(), text);
            // It does not make the line higher.
            Arc::make_mut(&mut ellipsis).fallback = [0.0; 2];
            let room = self.edges.1 - self.edges.0 - self.indent - ellipsis.width;
            let width = |line: &[Chunk]| {
                let trailing = line.last().map_or(0.0, |chunk| chunk.trailing);
                line.iter().map(|chunk| chunk.width).sum::<f32>() - trailing
            };
            while line.len() > 1 && width(line) > room + 0.01 {
                line.pop();
            }
            if let [chunk] = line.as_mut_slice()
                && chunk.width - chunk.trailing > room + 0.01
            {
                self.layout.cut(chunk, room, self.width, true);
            }
            if let Some(chunk) = line.last_mut() {
                chunk.hyphen = None;
            }
            self.ellipsis = Some(ellipsis);
        }
        self.finish(std::mem::take(line), last);
        if solid {
            flow.line(self.contents.height);
        }
        flow.is_done()
    }

    /// Hides chunks. Only what is not part of the lines may still show.
    fn leave_out(&mut self, chunks: impl Iterator<Item = Chunk>) {
        let place = Rect { x: 0.0, y: self.contents.height, width: self.width, height: 0.0 };
        for piece in chunks.flat_map(|chunk| chunk.pieces) {
            if let Piece::OutOfFlow { node, .. } = piece {
                self.contents.fragments.push(placeholder(&node, place, [0.0; 2]));
            }
        }
    }

    /// Starts another line, after placing the floats that waited for it.
    fn next(&mut self, waiting: &mut Vec<Rc<BoxNode>>, line_height: f32, flow: &mut Flow) {
        let top = self.contents.height;
        for float in waiting.drain(..) {
            let size = (self.width, self.height);
            let fragment = self.layout.float(&float, top, size, self.block, flow);
            self.contents.fragments.push(fragment);
        }
        self.edges = flow.free(top, line_height, self.width);
    }

    /// Places a line. `last` lines are not justified.
    fn finish(&mut self, chunks: Vec<Chunk>, last: bool) {
        let solid = chunks.iter().any(|chunk| chunk.solid);
        let base = chunks.first().map_or(u8::from(self.block.rtl), |chunk| chunk.base);
        let rtl = base % 2 == 1;
        let hyphen = !last && chunks.last().is_some_and(|chunk| chunk.hyphen.is_some());
        let mut pieces = Vec::with_capacity(chunks.iter().map(|chunk| chunk.pieces.len()).sum());
        pieces.extend(chunks.into_iter().flat_map(|chunk| chunk.pieces));
        self.trim_end(&mut pieces);
        // Other spaces hang past the edge.
        let (hung, spaces) = self.trailing(&pieces);
        let hung = if last { 0.0 } else { hung };
        if hyphen {
            self.hyphenate(&mut pieces);
        }
        if self.block.ellipsis {
            self.truncate(&mut pieces, base);
        }
        if let Some(shaped) = self.ellipsis.take() {
            // It is not part of any box on the line.
            let mut open = self.open.len();
            for piece in &pieces {
                match piece {
                    Piece::Open { .. } => open += 1,
                    Piece::Close { .. } => open = open.saturating_sub(1),
                    _ => {}
                }
            }
            pieces.extend((0..open).map(|_| Piece::Close {
                style: self.block.clone(),
                end: false,
                level: None,
            }));
            let style = self.block.clone();
            pieces.push(Piece::Text {
                text: "…".into(),
                shaped,
                node: None,
                style,
                level: base,
                origin: None,
            });
        }
        let mut top = self.contents.height;
        let (left, right) = self.edges;
        let indent = std::mem::take(&mut self.indent);
        let content = pieces.iter().map(|piece| advance(piece, self.width)).sum::<f32>() - hung;
        let spare = (right - left - indent - content).max(0.0);
        let mut offset = 0.0;
        let mut gap = 0.0;
        let align = match (self.block.text_align.of_lines(), self.block.text.align_last) {
            (_, Some(align)) if last => align,
            (TextAlign::Justify, _) if last => TextAlign::Start,
            (align, _) => align,
        };
        // What comes before a tab stays where it is.
        let is_tab = |piece: &Piece| matches!(piece, Piece::Text { text, .. } if text == "\t");
        let end = pieces.len() - spaces;
        let stretched = pieces.iter().rposition(is_tab).map_or(0, |tab| tab + 1).min(end)..end;
        let stretches = self.block.text.justifies;
        match align {
            TextAlign::Center => offset = spare / 2.0,
            TextAlign::End => offset = spare,
            TextAlign::Left if rtl => offset = spare,
            TextAlign::Right if !rtl => offset = spare,
            TextAlign::Justify | TextAlign::JustifyAll if stretches => {
                let gaps: usize = pieces[stretched.clone()].iter().map(final_spaces).sum();
                if gaps > 0 {
                    (gap, offset) = (spare / gaps as f32, if rtl { spare } else { 0.0 });
                }
            }
            _ => {}
        }
        let mut gaps = Vec::new();
        if gap > 0.0 {
            let own = pieces.iter().enumerate().map(|(index, piece)| match stretched.contains(&index) {
                true => gap * final_spaces(piece) as f32,
                false => 0.0,
            });
            gaps.extend(own);
        }
        let start = if rtl { right - indent - content - offset - hung } else { left + indent };
        let mut x = if rtl { start } else { start + offset };
        let mut has_content = false;
        for piece in &mut pieces {
            has_content |= advance(piece, self.width) > 0.0;
            if let Piece::OutOfFlow { after, .. } = piece {
                *after = has_content;
            }
        }
        let mut going_on = None;
        if self.is_mixed(&pieces, base) {
            self.loosen_end(&mut pieces, &mut gaps, base);
            gaps.resize(pieces.len(), 0.0);
            let boxes;
            (pieces, gaps, boxes) = self.reorder(pieces, &gaps, base);
            going_on = Some(boxes);
        }
        let mut bounds: Vec<Option<decoration::DecorationSpan>> = Vec::new();
        {
            let mut px = x;
            for (index, piece) in pieces.iter().enumerate() {
                let gap = gaps.get(index).copied().unwrap_or(0.0);
                match piece {
                    Piece::Text { shaped, style, .. } => {
                        if let Some(list) = style.decorations.as_ref() {
                            if bounds.len() < list.len() {
                                bounds.resize(list.len(), None);
                            }
                            for (at, _) in list.iter().enumerate() {
                                let slot = &mut bounds[at];
                                *slot = Some(match *slot {
                                    Some(span) => decoration::DecorationSpan {
                                        min: span.min.min(px),
                                        max: span.max.max(px + shaped.width),
                                        rtl: span.rtl,
                                    },
                                    None => decoration::DecorationSpan {
                                        min: px,
                                        max: px + shaped.width,
                                        rtl: style.rtl,
                                    },
                                });
                            }
                        }
                        px += shaped.width + gap;
                    }
                    Piece::Atomic(atomic) => px += atomic.width,
                    Piece::Open { style, start, .. } => {
                        let edge = left_edge(style, self.width, *start);
                        px += edge.margin + edge.inset;
                    }
                    Piece::Close { style, end, .. } => {
                        let edge = right_edge(style, self.width, *end);
                        px += edge.inset + edge.margin;
                    }
                    Piece::OutOfFlow { .. } => {}
                }
            }
        }
        let first_text = pieces.iter().position(|piece| matches!(piece, Piece::Text { .. }));
        let last_text = pieces.iter().rposition(|piece| matches!(piece, Piece::Text { .. }));
        let (groups, levels, height) = self.levels(&pieces);
        let mut levels = levels.into_iter();
        if solid && std::mem::take(&mut self.trims) {
            let is_flipped = self.block.writing.is_flipped();
            let above = if is_flipped { height - groups[0].baseline } else { groups[0].baseline };
            top -= above - self.layout.text_edge(self.block, !is_flipped);
        }
        // The first line of a box that is only there to hold others has no height.
        let bottom = if solid { top + height } else { top };

        // Everything is placed relative to the block first. Boxes make their
        // children relative to themselves when they close.
        let mut fragments: Vec<Fragment> = Vec::with_capacity(pieces.len());
        let mut open = std::mem::take(&mut self.open);
        for open in &mut open {
            let baseline = levels.next().map_or(0.0, |l| top + groups[l.group].baseline + l.shift);
            (open.first, open.start, open.baseline) = (false, x, baseline);
        }
        let own_baseline = top + groups[0].baseline;
        for (index, piece) in pieces.into_iter().enumerate() {
            let baseline = open.last().map_or(own_baseline, |open| open.baseline);
            let gap = gaps.get(index).copied().unwrap_or(0.0);
            // Text nearly always has the style of the box around it.
            let (own, metrics) = match open.last() {
                Some(open) => (open.style.clone(), open.metrics),
                None => (self.block.clone(), self.strut.metrics),
            };
            let siblings = match open.last_mut() {
                Some(open) => &mut open.children,
                None => &mut fragments,
            };
            match piece {
                Piece::Text { text, mut shaped, node, style, level, origin } => {
                    if gap > 0.0 && level % 2 == 1 {
                        // The space is to the left of the letters.
                        let glyphs =
                            Arc::make_mut(&mut shaped).runs.iter_mut().flat_map(|run| &mut run.glyphs);
                        glyphs.for_each(|glyph| glyph.x += gap);
                    }
                    let metrics = if Rc::ptr_eq(&own, &style) {
                        metrics
                    } else {
                        self.layout.shaper.metrics(&style.font())
                    };
                    let width = shaped.width;
                    let spans = style.decorations.as_ref().and_then(|_| {
                        let rtl = level % 2 == 1;
                        let edges = (first_text == Some(index), last_text == Some(index));
                        decoration::skip_spans(&style, &text, &shaped, self.layout.shaper, rtl, edges)
                    });
                    let marks = emphasis::marks(&style, &text, &shaped, self.layout.shaper);
                    let lines = if style.decorations.is_some() || marks.is_some() {
                        let block = (&**self.block, own_baseline);
                        let text_metrics = (baseline, &metrics);
                        let placement = decoration::Placement {
                            shaper: self.layout.shaper,
                            basis: width + gap,
                            spans: spans.as_deref(),
                            bounds: &bounds,
                            x,
                        };
                        let mut lines = style.decorations.as_ref().map_or_else(TextLines::default, |list| {
                            decoration::lines(list, &open, block, text_metrics, &placement)
                        });
                        lines.emphasis = marks.map(Into::into);
                        Some(Rc::new(lines))
                    } else {
                        None
                    };
                    let siblings = open.last_mut().map_or(&mut fragments, |open| &mut open.children);
                    siblings.push(Fragment {
                        node,
                        style,
                        rect: Rect {
                            x,
                            y: baseline - metrics.ascent,
                            // Underlines continue through the gap.
                            width: width + gap,
                            height: metrics.ascent + metrics.descent,
                        },
                        border: Edges::default(),
                        ends: [true; 2],
                        cut: None,
                        breaking: None,
                        scrolling: None,
                        content: FragmentContent::Text {
                            text: text.into(),
                            shaped,
                            metrics,
                            lines,
                            rtl: level % 2 == 1,
                            origin,
                        },
                        children: Fragments::default(),
                    });
                    x += width + gap;
                }
                Piece::Atomic(atomic) => {
                    let level = levels.next();
                    if let (Some(mut fragment), Some(level)) = (atomic.fragment, level) {
                        let baseline = top + groups[level.group].baseline + level.shift;
                        fragment.shift([x, baseline - atomic.baseline]);
                        siblings.push(fragment);
                    }
                    x += atomic.width;
                }
                Piece::OutOfFlow { node, after } => {
                    // A block would have started a line of its own.
                    let (x, y) = match node.style.was_inline {
                        true => (x, top),
                        false if after => (0.0, bottom),
                        false => (0.0, top),
                    };
                    let y = if self.block.writing.is_flipped() { 2.0 * top + height - y } else { y };
                    let width = if node.style.was_inline { 0.0 } else { self.width };
                    let align = [f32::from(base % 2), 0.0];
                    siblings.push(placeholder(&node, Rect { x, y, width, height: 0.0 }, align));
                }
                Piece::Open { node, style, start, .. } => {
                    let edge = left_edge(&style, self.width, start);
                    x += edge.margin;
                    let Some(level) = levels.next() else { continue };
                    open.push(OpenBox {
                        node,
                        style,
                        metrics: level.metrics,
                        first: start,
                        start: x,
                        baseline: top + groups[level.group].baseline + level.shift,
                        children: Vec::new(),
                    });
                    x += edge.inset;
                }
                Piece::Close { style, end, .. } => {
                    let edge = right_edge(&style, self.width, end);
                    x += edge.inset;
                    if let Some(mut closed) = open.pop() {
                        let fragment = self.close(&mut closed, x, end);
                        open.last_mut().map_or(&mut fragments, |parent| &mut parent.children).push(fragment);
                    }
                    x += edge.margin;
                }
            }
        }
        for index in (0..open.len()).rev() {
            let fragment = self.close(&mut open[index], x, false);
            let parent = index.checked_sub(1).map(|parent| &mut open[parent].children);
            parent.unwrap_or(&mut fragments).push(fragment);
        }
        self.open = going_on.unwrap_or(open);

        let mut own_baseline = own_baseline;
        if self.block.writing.is_flipped() {
            flip(&mut fragments, 2.0 * top + height);
            own_baseline = 2.0 * top + height - own_baseline;
        }
        let from = self.contents.fragments.len();
        self.contents.fragments.append(&mut fragments);
        if self.layout.cutting.get() {
            let children = from..self.contents.fragments.len();
            self.contents.lines.push(LineSpan { children, top, bottom });
        }
        self.contents.height = bottom;
        if solid {
            self.contents.first_baseline.get_or_insert(own_baseline);
            self.contents.last_baseline = Some(own_baseline);
        }
    }

    /// Replaces the end of a line that is too long with an ellipsis:
    /// <https://drafts.csswg.org/css-overflow/#text-overflow>
    fn truncate(&self, pieces: &mut Vec<Piece>, base: u8) {
        let shaper = self.layout.shaper;
        let width = self.edges.1 - self.edges.0;
        let mut used = self.indent;
        if used + pieces.iter().map(|piece| advance(piece, self.width)).sum::<f32>() <= width + 0.01 {
            return;
        }
        let ellipsis = shaper.shape(&self.block.font(), "…");
        let limit = width - ellipsis.width;
        // The first letter or box stays, however little room there is.
        let mut first = true;
        let mut cut = pieces.len();
        for (index, piece) in pieces.iter_mut().enumerate() {
            let end = used + advance(piece, self.width);
            match piece {
                Piece::Text { text, shaped, style, level, .. } if end > limit => {
                    let shape = |text: &str| self.layout.shape(style, text, *level);
                    let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
                    let fit = ends.partition_point(|at| used + shape(&text[..*at]).width <= limit);
                    let fit = fit.saturating_sub(1).max(usize::from(first));
                    text.truncate(ends.get(fit).copied().unwrap_or(text.len()));
                    *shaped = shape(text);
                    cut = index + 1;
                    break;
                }
                Piece::Atomic(_) if end > limit => {
                    cut = index + usize::from(first);
                    break;
                }
                Piece::Text { text, .. } => first &= text.is_empty(),
                Piece::Atomic(_) => first = false,
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
            used = end;
        }
        // Boxes that were open still need their end.
        let rest = pieces.split_off(cut);
        let mut opened = 0;
        let ends = rest.into_iter().filter(|piece| match piece {
            Piece::Open { .. } => {
                opened += 1;
                false
            }
            Piece::Close { .. } if opened > 0 => {
                opened -= 1;
                false
            }
            Piece::Close { .. } | Piece::OutOfFlow { .. } => true,
            _ => false,
        });
        pieces.push(Piece::Text {
            text: "…".to_owned(),
            shaped: ellipsis,
            node: None,
            style: self.block.clone(),
            level: base,
            origin: None,
        });
        pieces.extend(ends);
    }

    /// Shows the hyphen of a word that goes on in the next line.
    fn hyphenate(&self, pieces: &mut [Piece]) {
        let last = pieces.iter_mut().rev().find_map(|piece| match piece {
            Piece::Text { text, shaped, style, level, .. } => Some((text, shaped, style, *level)),
            _ => None,
        });
        if let Some((text, shaped, style, level)) = last {
            text.push_str(hyphen(style));
            *shaped = self.layout.shape(style, text, level);
        }
    }

    /// Removes the spaces at the end of a line, so that alignment and
    /// underlines ignore them.
    fn trim_end(&self, pieces: &mut [Piece]) {
        for piece in pieces.iter_mut().rev() {
            match piece {
                Piece::Text { text, .. } if text.is_empty() => {}
                Piece::Text { text, shaped, style, level, .. } => {
                    if style.white_space.collapses_spaces() && text.ends_with(' ') {
                        text.truncate(text.trim_end_matches(text::hangs).len());
                        *shaped = self.layout.shape(style, text, *level);
                    }
                    return;
                }
                Piece::Atomic(_) => return,
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
        }
    }

    /// Spaces at the end of a line run in the direction of the paragraph,
    /// whatever is before them.
    fn loosen_end(&self, pieces: &mut Vec<Piece>, gaps: &mut Vec<f32>, base: u8) {
        for index in (0..pieces.len()).rev() {
            let Piece::Text { text, shaped, node, style, level, origin } = &mut pieces[index] else {
                if matches!(pieces[index], Piece::Atomic(_)) { return } else { continue }
            };
            let kept = text.trim_end_matches(|c| c == '\t' || text::hangs(c)).len();
            if kept == text.len() && kept > 0 {
                return;
            }
            if kept == 0 {
                *level = base;
                continue;
            }
            if *level != base {
                let spaces = text.split_off(kept);
                *shaped = self.layout.shape(style, text, *level);
                let shaped = self.layout.shape(style, &spaces, base);
                let (node, style, origin) = (*node, style.clone(), moved(*origin, kept));
                let spaces = Piece::Text { text: spaces, shaped, node, style, level: base, origin };
                pieces.insert(index + 1, spaces);
                if index < gaps.len() {
                    gaps.insert(index + 1, 0.0);
                }
            }
            return;
        }
    }

    /// The width of the spaces that hang at the end of a line, and how many
    /// pieces are nothing else.
    fn trailing(&self, pieces: &[Piece]) -> (f32, usize) {
        let mut width = 0.0;
        for (index, piece) in pieces.iter().enumerate().rev() {
            match piece {
                Piece::Text { text, shaped, style, level, .. } if style.white_space.hangs() => {
                    let kept = text.trim_end_matches(|c| c == '\t' || text::hangs(c));
                    width += shaped.width;
                    if !kept.is_empty() {
                        if kept.len() == text.len() {
                            width -= shaped.width;
                        } else {
                            let shape = || self.layout.shape(style, kept, *level);
                            width -= match kept.len() == text.trim_end_matches(text::hangs).len() {
                                true => self.layout.kept_width(shaped, shape),
                                false => shape().width,
                            };
                        }
                        return (width, pieces.len() - index);
                    }
                }
                Piece::Text { .. } | Piece::Atomic(_) => return (width, pieces.len() - index - 1),
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
        }
        (width, pieces.len())
    }

    /// Makes the fragment of an inline box, or of its part on one line, now
    /// that its end is known.
    fn close(&self, open: &mut OpenBox, end: f32, last: bool) -> Fragment {
        let style = &open.style;
        let is_flipped = self.block.writing.is_flipped();
        let top = style.padding.top.resolve(self.width) + style.border_width.top;
        let bottom = style.padding.bottom.resolve(self.width) + style.border_width.bottom;
        let (top, bottom) = if is_flipped { (bottom, top) } else { (top, bottom) };
        let (mut above, mut below) = (open.metrics.ascent + top, open.metrics.descent + bottom);
        if style.text_box_trim != [false; 2] {
            let [start, end] = style.text_box_trim;
            if if is_flipped { end } else { start } {
                above += self.layout.text_edge(style, true) - open.metrics.ascent;
            }
            if if is_flipped { start } else { end } {
                below += self.layout.text_edge(style, false) - open.metrics.descent;
            }
        }
        let rect = Rect {
            x: open.start,
            y: open.baseline - above,
            width: (end - open.start).max(0.0),
            height: above + below,
        };
        let mut children = std::mem::take(&mut open.children);
        children.iter_mut().for_each(|child| child.shift([-rect.x, -rect.y]));
        let mut fragment = Fragment {
            node: Some(open.node),
            style: style.clone(),
            rect,
            border: Edges {
                left: if open.first { style.border_width.left } else { 0.0 },
                right: if last { style.border_width.right } else { 0.0 },
                ..style.border_width
            },
            ends: [open.first, last],
            cut: None,
            breaking: None,
            scrolling: None,
            content: FragmentContent::Box,
            children: children.into(),
        };
        let [x, y] = relative_offset(style, self.width, self.height, self.block.rtl);
        fragment.shift([x, if is_flipped { -y } else { y }]);
        fragment
    }
}

/// Turns a line over, whose top and bottom add up to `ends`: the letters are
/// upside down to the way that the lines follow each other.
fn flip(fragments: &mut [Fragment], ends: f32) {
    for fragment in fragments {
        fragment.rect.y = ends - fragment.rect.y - fragment.rect.height;
        if fragment.style.display == Display::Inline && matches!(fragment.content, FragmentContent::Box) {
            fragment.children.edit(|children| flip(children, fragment.rect.height));
        }
    }
}

/// What shows where a line ends within a word.
fn hyphen(style: &ComputedStyle) -> &str {
    style.text.hyphen.as_deref().unwrap_or(HYPHEN)
}

/// The number of spaces after a word, which can grow to justify the line.
fn final_spaces(piece: &Piece) -> usize {
    match piece {
        Piece::Text { text, .. } => text.len() - text.trim_end_matches(' ').len(),
        _ => 0,
    }
}

/// How many chunks go on this many lines.
fn shown(chunks: &[Chunk], width: f32, indent: f32, mut lines: u32) -> usize {
    let (mut used, mut solid) = (indent, false);
    for (index, chunk) in chunks.iter().enumerate() {
        if solid && used + chunk.width - chunk.trailing > width + 0.01 {
            (lines, used, solid) = (lines.saturating_sub(1), 0.0, false);
        }
        if lines == 0 {
            return index;
        }
        used += chunk.width;
        solid |= chunk.solid;
        if chunk.forced {
            (lines, used, solid) = (lines - 1, 0.0, false);
        }
    }
    chunks.len()
}
