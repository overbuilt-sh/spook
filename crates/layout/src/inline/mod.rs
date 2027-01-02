//! Inline formatting: <https://drafts.csswg.org/css2/visuren.html#inline-formatting>
//!
//! Inline content becomes one string. Its line break opportunities cut it into
//! chunks that cannot be split, and lines are filled with whole chunks.

mod decoration;
pub use decoration::highlight_lines;
mod letter;
mod order;
mod text;
pub mod transform;

use crate::align::{clamp_baseline, static_part};
use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, inset};
use crate::boxes::{BoxContent, BoxNode, FirstLine, InlineItem};
use crate::breaks::{Breaking, LineSpan};
use crate::clamp::{Clamp, Escaped, Held};
use crate::counts::{Work, count};
use crate::floats::Flow;
use crate::position::{placeholder, relative_offset};
use crate::ruby::Reach;
use crate::{Emphasis, Fragment, FragmentContent, Fragments, Origin, Rect, TextLines};
use order::Order;
use spook_css::inline::{Baseline, BaselineSource, Shift, TextEdge};
use spook_css::svg::SvgProperty;
use spook_css::text::{Justify, TabSize};
use spook_css::{
    Clear, ComputedStyle, Display, Edges, LengthPercentage, LineHeight, Position, Size, TextAlign,
    UnicodeBidi, VerticalAlign,
};
use spook_dom::NodeId;
use spook_text::{Contact, FontMetrics, FontRequest, ShapedText};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::{Rc, Weak};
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

/// Inline content, and how it looks on the first line if that is different.
type Content<'a> = (&'a [InlineItem], Option<&'a FirstLine>);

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
        node: &'a Rc<BoxNode>,
        end: usize,
    },
    OutOfFlow(&'a Rc<BoxNode>),
    Float(&'a Rc<BoxNode>),
}

const NO_BREAK_SPACE: char = '\u{a0}';

/// Where lines can end.
#[derive(Clone, Copy, PartialEq)]
enum Wrapping {
    Normal,
    /// Also where only the smallest width counts.
    Smallest,
    /// The same, but not beside pictures.
    Glued,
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
        /// Extra space after it, unless the line ends there.
        space: f32,
        /// Whether it is shaped together with the text before it.
        joined: bool,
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

#[derive(Clone)]
struct Atomic {
    /// How far the notes of ruby hang over the text next to it.
    reach: Reach,
    /// How far it is over what is before it on the same line.
    hangs: f32,
    /// Extra space after it, unless the line ends there.
    space: f32,
    /// Size of the margin box, and where its baseline is from the top.
    width: f32,
    height: f32,
    baseline: f32,
    align: VerticalAlign,
    level: u8,
    /// Positioned relative to its margin box. Absent when only measuring.
    fragment: Option<Fragment>,
    /// The ruby column that this is, if it has tabs in its base.
    tabbed: Option<Rc<BoxNode>>,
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

/// What is on the lines of a box in the order of its text, and whether it was
/// taken by now.
pub struct ReadyText(Cell<Vec<Chunk>>);

/// How many words are kept until they are laid out.
const MAX_READY: usize = 1 << 16;

impl Chunk {
    /// Adds space after the last text, which is not there at the end of a line.
    fn loosen(&mut self, by: f32) {
        if let Some(Piece::Text { space, .. }) = self.pieces.last_mut() {
            *space = by;
            self.width += by;
            self.trailing += by;
        }
    }

    /// Has ruby and the text next to it overlap, if there is nothing between
    /// that and the last text or box in here. `by` tells how far for that and
    /// whether an element ends in between. Nothing of it is left where the line
    /// ends. Returns whether there was any.
    fn overlap(&mut self, basis: f32, by: impl Fn(&Piece, bool) -> f32) -> bool {
        let mut is_closed = false;
        for piece in self.pieces.iter_mut().rev() {
            let is_flat = advance(piece, basis) == 0.0;
            match piece {
                Piece::OutOfFlow { .. } => continue,
                Piece::Open { .. } if is_flat => continue,
                Piece::Close { .. } if is_flat => {
                    is_closed = true;
                    continue;
                }
                _ => {}
            }
            let by = by(piece, is_closed);
            if let Piece::Text { space, .. } = piece {
                *space -= by;
            } else if let Piece::Atomic(atomic) = piece {
                atomic.space -= by;
            }
            self.width -= by;
            self.trailing -= by;
            return true;
        }
        false
    }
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
        inset: style.border_width.left + style.padding.left.resolve_size(basis),
    }
}

fn right_edge(style: &ComputedStyle, basis: f32, end: bool) -> InlineEdge {
    if !end {
        return InlineEdge { margin: 0.0, inset: 0.0 };
    }
    InlineEdge {
        margin: style.margin.right.resolve(basis).unwrap_or(0.0),
        inset: style.border_width.right + style.padding.right.resolve_size(basis),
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
        Piece::Text { shaped, space, .. } => return shaped.width + space,
        Piece::Atomic(atomic) => return atomic.width + atomic.space,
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
    let moved = relative_offset(&node.style, width, height, block.rtl);
    laid.fragment.relate(moved);
    let outer = margin.top + laid.fragment.rect.height + margin.bottom;
    let is_flipped = block.writing.is_flipped();
    let is_central = block.font().vertical.is_some();
    if is_flipped {
        laid.fragment.rect.y = outer - laid.fragment.rect.y - laid.fragment.rect.height;
    }
    // <https://drafts.csswg.org/css2/visudet.html#propdef-vertical-align>
    let scrolls = node.style.overflow_y.scrolls();
    let baseline = match (node.style.vertical_align.source, node.style.display) {
        (BaselineSource::First, _)
        | (
            BaselineSource::Auto,
            Display::InlineFlex
            | Display::InlineTable
            | Display::InlineGrid
            | Display::InlineGridLanes
            | Display::InlineGridLanesPair,
        ) => laid.first_baseline,
        (BaselineSource::Last, _) => laid.last_baseline,
        // Buttons line up with their text even if they scroll.
        _ => {
            // Tables have no line boxes that an inline block would line up by,
            // unless it asks for its last baseline.
            let last_baseline = laid.outside_tables.unwrap_or(laid.last_baseline);
            last_baseline.filter(|_| !scrolls || node.is_button || node.style.display != Display::InlineBlock)
        }
    };
    Atomic {
        reach: Reach::default(),
        space: 0.0,
        hangs: 0.0,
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
        tabbed: None,
    }
}

impl Layout<'_> {
    /// Cuts inline content into unbreakable chunks. `basis` resolves percentage
    /// padding and margins. Also returns those for the first line if it looks
    /// different. Its styles have no say in where a line can end, so both are cut
    /// in the same places, and the boxes in the text are the same.
    fn chunks(
        &self,
        (items, first): Content,
        block: &ComputedStyle,
        basis: f32,
        wrapping: Wrapping,
        atomic: &dyn Fn(&BoxNode) -> Atomic,
    ) -> (Vec<Chunk>, Option<Vec<Chunk>>) {
        let (text, events, steps) = text::collect(items, block);
        if events.is_empty() {
            return (Vec::new(), None);
        }
        count(Work::Text);
        let mut atomics = Vec::new();
        for event in &events {
            if let Event::Atomic { node, .. } = event {
                let mut own = atomic(node);
                if let BoxContent::Ruby(column) = &node.content {
                    own.reach = self.ruby_reach(column);
                    own.tabbed = column.has_tabs.then(|| Rc::clone(node));
                }
                atomics.push(own);
            }
        }
        let on_line = first.map(|first| {
            let content = text::collect(&first.items, &first.style);
            self.pieces(content, atomics.clone(), &first.style, basis, wrapping)
        });
        let chunks = self.pieces((text, events, steps), atomics, block, basis, wrapping);
        let on_line = on_line.filter(|on_line| on_line.len() == chunks.len());
        (chunks, on_line)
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
        wrapping: Wrapping,
    ) -> Vec<Chunk> {
        let has_ruby = atomics.iter().any(|atomic| atomic.reach.by > 0.0);
        let mut atomics = atomics.into_iter();
        let order = Order::new(&text, &events, block);
        let mut edge_levels = (0..).map(|index| order.as_ref()?.edge(index));
        let is_picture = |node: &BoxNode| {
            let element = node.node.and_then(|id| self.document.element(id));
            node.replaced.is_some() && element.is_some_and(|element| element.is_html("img"))
        };
        let glued: Vec<usize> = match wrapping {
            Wrapping::Glued => events
                .iter()
                .filter_map(|event| match event {
                    Event::Atomic { node, end } if is_picture(node) => Some(*end),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let breaks = text::breaks(&text, &events, wrapping != Wrapping::Normal, &glued);
        let mut breaks = breaks.into_iter().peekable();
        let mut spaces = text::spaces(&text, &events, block, basis).into_iter().peekable();
        let joints = if atomics.len() > 0 { text::joints(&events, block) } else { Vec::new() };
        let mut joints = joints.into_iter();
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
                    let is_beside = has_ruby
                        && !range.is_empty()
                        && !text[range.clone()].starts_with(text::hangs)
                        && order.as_ref().is_none_or(|order| order.level(range.start) % 2 == 0);
                    if is_beside {
                        let by = |piece: &Piece, _: bool| match piece {
                            Piece::Atomic(atomic) => atomic.reach.next_to(&style),
                            _ => 0.0,
                        };
                        if !chunk.overlap(basis, by)
                            && let Some(before) = chunks.last_mut().filter(|before| !before.forced)
                        {
                            before.overlap(basis, by);
                        }
                    }
                    // It is the same for all words of a text.
                    let font = style.font();
                    let own = (&style, &font);
                    let from = |at: usize| origin.map(|node| Origin { node, at: steps.source(at) });
                    let mut start = range.start;
                    // A space only depends on the element that it is in.
                    let joint = joints.next().flatten().filter(|_| !text[..range.end].ends_with(text::hangs));
                    while start < range.end {
                        if broken {
                            chunks.push(std::mem::take(&mut chunk));
                        }
                        while breaks.next_if(|(at, _)| *at <= start).is_some() {}
                        let next = breaks.peek().copied().filter(|(at, _)| *at <= range.end);
                        let end = next.map_or(range.end, |(at, _)| at);
                        let forced = next.is_some_and(|(_, forced)| forced);
                        while let Some((at, space)) = spaces.next_if(|(at, _)| *at <= end) {
                            self.runs(&mut chunk, order.as_deref(), &text, start..at, (node, &from), own);
                            // Where the direction changes, what is after this in
                            // the text is not beside it.
                            if order.as_ref().is_none_or(|order| order.level(at - 1) == order.level(at)) {
                                chunk.loosen(space);
                            }
                            start = at;
                        }
                        if start < end {
                            self.runs(&mut chunk, order.as_deref(), &text, start..end, (node, &from), own);
                        }
                        chunk.solid = true;
                        chunk.forced |= forced;
                        let wraps = joint.filter(|_| end == range.end).unwrap_or(style.white_space.wraps);
                        broken = forced || (next.is_some() && wraps);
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
                        if atomic.level % 2 == 1 {
                            atomic.reach = Reach::default();
                        }
                    }
                    if atomic.reach.by > 0.0 {
                        let reach = atomic.reach;
                        let hangs = Cell::new(0.0);
                        // What is left if the notes before it hang over it too. In
                        // another element it would lose a part of its background.
                        let by = |piece: &Piece, is_closed: bool| match piece {
                            Piece::Text { shaped, style, level, .. } if !is_closed && *level % 2 == 0 => {
                                let size = style.font_size;
                                hangs.set(reach.next_to(style).min((shaped.width - size / 4.0).max(0.0)));
                                hangs.get()
                            }
                            _ => 0.0,
                        };
                        if !chunk.overlap(basis, by)
                            && let Some(before) = chunks.last_mut().filter(|before| !before.forced)
                        {
                            before.overlap(basis, by);
                        }
                        atomic.hangs = hangs.get();
                    }
                    chunk.width += atomic.width;
                    chunk.trailing = 0.0;
                    chunk.solid = true;
                    chunk.tabs |= atomic.tabbed.is_some();
                    chunk.pieces.push(Piece::Atomic(atomic.into()));
                    while breaks.next_if(|(at, _)| *at < end).is_some() {}
                    let wraps = joints.next().flatten().unwrap_or(true);
                    broken = wraps && breaks.peek().is_some_and(|(at, _)| *at == end);
                }
                Event::OutOfFlow(node) => {
                    chunk.pieces.push(Piece::OutOfFlow { node: node.clone(), after: false })
                }
                Event::Float(node) => chunk.floats.push(self.sized_letter(node, block, basis)),
                Event::Clear(clear) => chunk.clear = clear,
            }
        }
        chunks.push(chunk);
        for chunk in &mut chunks {
            if chunk.pieces.len() > 1 && self.join(&mut chunk.pieces, basis) {
                chunk.width += self.shape_joined(&mut chunk.pieces, false);
            }
        }
        chunks
    }

    /// Finds text that goes on as if there were nothing between, across the
    /// edges of boxes that take no room and across nodes. Returns whether
    /// there is any: <https://drafts.csswg.org/css-text/#boundary-shaping>
    fn join(&self, pieces: &mut [Piece], basis: f32) -> bool {
        // The last text and how long all that is joined to it is, and whether
        // it is moved or seen through in another way.
        let mut last: Option<(usize, usize)> = None;
        let mut apart = false;
        // Whether there is room between it and text that goes on to the right,
        // or to the left.
        let mut room = [false; 2];
        let mut some = false;
        for index in 0..pieces.len() {
            let (before, rest) = pieces.split_at_mut(index);
            let (style, [own, other]) = match &mut rest[0] {
                Piece::Text { text, .. } if text.is_empty() => continue,
                Piece::Text { text, style, level, joined, .. } => {
                    let mut length = text.len();
                    if let Some((at, all)) = last
                        && let Piece::Text { text: first, style: own, level: side, space, .. } = &before[at]
                        && *side == *level
                        && !room[usize::from(*level % 2)]
                        && *space == 0.0
                        && all + length <= MAX_CUT
                        && *text != "\t"
                        && *first != "\t"
                    {
                        let font = own.font();
                        let is_same = Rc::ptr_eq(own, style) || font == style.font();
                        let contact = match is_same {
                            true => {
                                self.shaper.contact(&font, [first.as_str(), text.as_str()], *level % 2 == 1)
                            }
                            false => Contact::None,
                        };
                        if contact == Contact::Merged {
                            self.shares_glyphs.set(true);
                        }
                        // A glyph has one color.
                        let looks_same = !apart
                            && own.color == style.color
                            && own.visible == style.visible
                            && own.text_shadows == style.text_shadows;
                        *joined = contact == Contact::Near || (contact == Contact::Merged && looks_same);
                        if *joined {
                            some = true;
                            length += all;
                        }
                    }
                    (last, apart, room) = (Some((index, length)), false, [false; 2]);
                    continue;
                }
                Piece::Atomic(_) => {
                    last = None;
                    continue;
                }
                Piece::OutOfFlow { .. } => continue,
                Piece::Open { style, start, .. } => {
                    (&*style, [start_edge(style, basis, *start), end_edge(style, basis, true)])
                }
                Piece::Close { style, end, .. } => {
                    (&*style, [end_edge(style, basis, *end), start_edge(style, basis, true)])
                }
            };
            // Text in the other direction than the box starts at its far side.
            let has_room = |edge: InlineEdge| edge.margin != 0.0 || edge.inset != 0.0;
            room[usize::from(style.rtl)] |= has_room(own);
            room[usize::from(!style.rtl)] |= has_room(other);
            let is_isolated = matches!(
                style.unicode_bidi,
                UnicodeBidi::Isolate | UnicodeBidi::IsolateOverride | UnicodeBidi::Plaintext
            );
            if is_isolated || style.vertical_align != VerticalAlign::default() {
                last = None;
            }
            apart |= style.position != Position::Static || style.opacity < 1.0;
        }
        some
    }

    /// Shapes the text that belongs together, and returns how much wider it
    /// got. `seen` is whether the pieces are in the order in which they are
    /// seen.
    fn shape_joined(&self, pieces: &mut [Piece], seen: bool) -> f32 {
        let texts: Vec<usize> = (0..pieces.len())
            .filter(|index| matches!(&pieces[*index], Piece::Text { text, .. } if !text.is_empty()))
            .collect();
        let state = |index: usize| match &pieces[index] {
            Piece::Text { level, joined, .. } => (*level, *joined),
            _ => (0, false),
        };
        let goes_on = |a: &usize, b: &usize| {
            let ((first, own), (second, next)) = (state(*a), state(*b));
            first == second && if seen && first % 2 == 1 { own } else { next }
        };
        let groups: Vec<Vec<usize>> =
            texts.chunk_by(goes_on).filter(|group| group.len() > 1).map(<[usize]>::to_vec).collect();
        let mut wider = 0.0;
        for mut group in groups {
            let mut whole = String::new();
            let mut ends = Vec::with_capacity(group.len());
            let mut font = None;
            if seen && matches!(&pieces[group[0]], Piece::Text { level, .. } if level % 2 == 1) {
                group.reverse();
            }
            for index in &group {
                if let Piece::Text { text, style, level, .. } = &pieces[*index] {
                    whole.push_str(text);
                    ends.push(whole.len());
                    font.get_or_insert_with(|| (style.font(), *level % 2 == 1));
                }
            }
            let Some((font, rtl)) = font else { continue };
            count(Work::Join);
            let parts = self.shaper.shape_parts(&font, &whole, rtl, &ends);
            for (index, part) in group.iter().zip(parts.iter()) {
                let Piece::Text { text, shaped, style, level, .. } = &mut pieces[*index] else { continue };
                let trimmed = text.trim_end_matches(text::hangs);
                if trimmed.len() < text.len() {
                    // The spaces are as wide as without the rest.
                    let own = self.shape(style, text, *level);
                    let kept = self.kept_width(&own, || self.shape(style, trimmed, *level));
                    part.kept.get_or_init(|| part.width - (own.width - kept));
                }
                wider += part.width - shaped.width;
                *shaped = part.clone();
            }
        }
        wider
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
        style: (&Style, &FontRequest),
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
        (style, request): (&Style, &FontRequest),
        level: u8,
    ) {
        let (first, text) = (range.start, &text[range]);
        let shape = |text: &str| self.shaper.shape_in(request, text, Some(level % 2 == 1));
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
                space: 0.0,
                joined: false,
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
        } else if matches!(style.text_align, TextAlign::Justify | TextAlign::JustifyAll)
            && text.contains(NO_BREAK_SPACE)
        {
            // These grow as well, and there is only room between pieces.
            let mut at = 0;
            for part in text.split_inclusive(NO_BREAK_SPACE) {
                add(part, at);
                at += part.len();
            }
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
    /// That is `from` after the place where the line starts, if this is in ruby.
    fn tabs(&self, chunk: &mut Chunk, [start, from]: [f32; 2], basis: f32, block: Option<&Style>) {
        if !chunk.tabs {
            return;
        }
        let mut x = start;
        for piece in &mut chunk.pieces {
            if let Piece::Atomic(atomic) = piece {
                self.move_tabs(atomic, x + from, basis, block);
            }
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
                    let x = x + from;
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

    /// Lays out a ruby column again that has tabs, now that it is known how far from
    /// the start of the line it is.
    #[inline(never)]
    fn move_tabs(&self, atomic: &mut Atomic, from: f32, basis: f32, block: Option<&Style>) {
        let Some(tabbed) = atomic.tabbed.take() else { return };
        if let Some(node) = tabbed.with_tabs_from(from) {
            let new = match (&atomic.fragment, block) {
                (Some(_), Some(block)) => {
                    as_atomic(&node, self.inline_block(&node, basis, None), (basis, None), block)
                }
                _ => Atomic { width: self.outer_intrinsic(&node, Intrinsic::Max), ..atomic.clone() },
            };
            *atomic = Atomic {
                reach: atomic.reach,
                hangs: atomic.hangs,
                space: atomic.space,
                level: atomic.level,
                ..new
            };
        }
        atomic.tabbed = Some(tabbed);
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
        self.split(chunk, found?, basis)
    }

    /// Cuts a chunk at a byte of one of its pieces. Without anything to leave for
    /// the next lines it stays whole.
    fn split(&self, chunk: &mut Chunk, (index, at): (usize, usize), basis: f32) -> Option<Chunk> {
        let mut rest = chunk.pieces.split_off(index);
        // Whether what is cut here is shaped together with text next to it.
        let is_shaped_again = rest
            .iter()
            .filter_map(|piece| match piece {
                Piece::Text { text, joined, .. } if !text.is_empty() => Some(*joined),
                _ => None,
            })
            .take(2)
            .any(|joined| joined);
        if let Some(Piece::Text { text, shaped, node, style, level, origin, joined, .. }) = rest.first_mut()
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
            let joined = std::mem::take(joined);
            let kept =
                Piece::Text { text: kept, shaped, node, style, level, origin: start, space: 0.0, joined };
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
        if is_shaped_again {
            let first = rest.iter_mut().find_map(|piece| match piece {
                Piece::Text { text, joined, .. } if !text.is_empty() => Some(joined),
                _ => None,
            });
            first.into_iter().for_each(|joined| *joined = false);
            self.shape_joined(&mut chunk.pieces, false);
            // Only what belongs to the first text, as the others stay the same.
            // There may be thousands of them, and as many lines.
            let mut texts = 0;
            let others = rest.iter().position(|piece| match piece {
                Piece::Text { text, joined, .. } if !text.is_empty() => {
                    texts += 1;
                    texts > 1 && !joined
                }
                _ => false,
            });
            let end = others.unwrap_or(rest.len());
            self.shape_joined(&mut rest[..end], false);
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

    /// Cuts a chunk where `kept` ends, which is the start of the same one in
    /// other styles.
    fn split_like(&self, chunk: &mut Chunk, kept: &Chunk, basis: f32) -> Option<Chunk> {
        let count = |piece: &Piece| match piece {
            Piece::Text { text, .. } => text.chars().count(),
            Piece::Atomic(_) => 1,
            _ => 0,
        };
        let mut left: usize = kept.pieces.iter().map(count).sum();
        for (index, piece) in chunk.pieces.iter().enumerate() {
            let own = count(piece);
            if own > left {
                let at = match piece {
                    Piece::Text { text, .. } => text.char_indices().nth(left).map_or(0, |(at, _)| at),
                    _ => 0,
                };
                return self.split(chunk, (index, at), basis);
            }
            left -= own;
        }
        None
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
        let starts = block.text_indent.starts(width);
        let [first, forced, soft] = starts;
        let mut ellipsis = 0.0;
        // Only lines that show count.
        if let Some(clamp) = clamp
            && let Some(left) = clamp.left()
        {
            let shown = shown(chunks, width, starts, left);
            if shown < chunks.len() || clamp.more {
                let text = clamp.ellipsis.as_deref().unwrap_or_default();
                ellipsis = self.shaper.shape(&block.font(), text).width;
            }
            chunks = &chunks[..shown];
        }
        let count = |limit: f32| {
            let (mut lines, mut used, mut solid) = (1, first, false);
            for (index, chunk) in chunks.iter().enumerate() {
                let limit = if index + 1 == chunks.len() { limit - ellipsis } else { limit };
                if solid && used + chunk.width - chunk.trailing > limit + 0.01 {
                    (lines, used, solid) = (lines + 1, soft, false);
                }
                used += chunk.width;
                solid |= chunk.solid;
                if chunk.forced {
                    (lines, used, solid) = (lines + 1, forced, false);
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
            // Numbers this large can be further apart than that.
            if middle <= low || middle >= high {
                break;
            }
            if count(middle) > lines { low = middle } else { high = middle }
        }
        high
    }

    /// The width of the longest line if lines only end where they must, or
    /// wherever they can.
    pub fn intrinsic_inline(&self, content: Content, block: &ComputedStyle, intrinsic: Intrinsic) -> f32 {
        self.intrinsic_inline_in(content, block, intrinsic, self.glues_pictures(block))
    }

    /// Whether a box with this style is a cell whose pictures stay on one line for
    /// its smallest width:
    /// <https://quirks.spec.whatwg.org/#the-table-cell-width-calculation-quirk>
    pub fn glues_pictures(&self, style: &ComputedStyle) -> bool {
        self.quirks && style.display == Display::Cell && style.width == Size::Auto
    }

    /// The same if it is already known whether pictures do that.
    pub fn intrinsic_inline_in(
        &self,
        content: Content,
        block: &ComputedStyle,
        intrinsic: Intrinsic,
        glues: bool,
    ) -> f32 {
        self.intrinsic_chunks(content, block, intrinsic, glues).0
    }

    /// The same for a box, which keeps all that is needed to lay out the lines if
    /// that does not depend on how wide it gets.
    pub fn measure_inline(
        &self,
        (items, first): Content,
        block: &ComputedStyle,
        intrinsic: Intrinsic,
        known: &RefCell<Weak<ReadyText>>,
    ) -> f32 {
        let glues = self.glues_pictures(block);
        let stays = |item: &InlineItem| match item {
            InlineItem::Text { style, .. } | InlineItem::LineBreak { style, .. } => {
                intrinsic == Intrinsic::Max || !text::cuts_smallest(style)
            }
            InlineItem::Open { style, .. } => {
                let (margin, padding) = (&style.margin, &style.padding);
                ![&margin.left, &margin.right].iter().any(|side| side.has_percentage())
                    && ![&padding.left, &padding.right].iter().any(|side| side.has_percentage())
            }
            InlineItem::Close { .. } | InlineItem::OutOfFlow(_) => true,
            InlineItem::Atomic(_) | InlineItem::Float(_) => false,
        };
        let can_stay = !glues && first.is_none() && items.iter().all(stays);
        // Often both widths are asked for. What stays is cut the same for them.
        if can_stay && let Some(ready) = known.borrow().upgrade() {
            let mut chunks = ready.0.take();
            if !chunks.is_empty() {
                let width = self.widest_line(&mut chunks, None, block, intrinsic);
                ready.0.set(chunks);
                return width;
            }
        }
        let (width, chunks) = self.intrinsic_chunks((items, first), block, intrinsic, glues);
        if can_stay
            && !chunks.is_empty()
            && self.ready_words.get() + chunks.len() <= MAX_READY
            && !chunks.iter().any(|chunk| chunk.tabs)
        {
            self.ready_words.set(self.ready_words.get() + chunks.len());
            let ready = Rc::new(ReadyText(Cell::new(chunks)));
            known.replace(Rc::downgrade(&ready));
            self.readied.borrow_mut().push(ready);
        }
        width
    }

    fn intrinsic_chunks(
        &self,
        content: Content,
        block: &ComputedStyle,
        intrinsic: Intrinsic,
        glues: bool,
    ) -> (f32, Vec<Chunk>) {
        let measure = |node: &BoxNode| Atomic {
            reach: Reach::default(),
            space: 0.0,
            hangs: 0.0,
            width: self.outer_intrinsic(node, intrinsic),
            height: 0.0,
            baseline: 0.0,
            align: VerticalAlign::default(),
            level: 0,
            fragment: None,
            tabbed: None,
        };
        let wrapping = match intrinsic {
            Intrinsic::Min if glues => Wrapping::Glued,
            Intrinsic::Min => Wrapping::Smallest,
            Intrinsic::Max => Wrapping::Normal,
        };
        let (mut chunks, on_line) = self.chunks(content, block, 0.0, wrapping, &measure);
        (self.widest_line(&mut chunks, on_line, block, intrinsic), chunks)
    }

    /// How wide the longest line of these is. `on_line` has those for the first
    /// line if it looks different.
    fn widest_line(
        &self,
        chunks: &mut [Chunk],
        on_line: Option<Vec<Chunk>>,
        block: &ComputedStyle,
        intrinsic: Intrinsic,
    ) -> f32 {
        let [first, forced, soft] = block.text_indent.starts(0.0);
        let (mut widest, mut line, mut trailing, mut preserved) = (0.0f32, first, 0.0, false);
        // Whether anything is on the line, as the space before it is not enough.
        let mut is_there = true;
        let mut on_line = on_line.map(Vec::into_iter);
        for chunk in chunks {
            if let Some(own) = on_line.as_mut().and_then(Iterator::next) {
                *chunk = own;
            }
            self.tabs(chunk, [line, block.text.ruby.tabs_from], 0.0, None);
            for float in &chunk.floats {
                if float.is_letter {
                    // The indent is before the letter.
                    line -= first;
                }
                let width = self.outer_intrinsic(float, intrinsic);
                match intrinsic {
                    Intrinsic::Min => widest = widest.max(width),
                    Intrinsic::Max => line += width,
                }
            }
            line += chunk.width;
            is_there |= chunk.solid || !chunk.floats.is_empty();
            trailing = if chunk.preserved && chunk.forced && intrinsic == Intrinsic::Max {
                0.0
            } else {
                chunk.trailing
            };
            preserved = chunk.preserved;
            if chunk.forced || intrinsic == Intrinsic::Min {
                if is_there {
                    widest = widest.max(line - trailing);
                }
                line = if chunk.forced { forced } else { soft };
                trailing = 0.0;
                is_there = false;
                on_line = None;
            }
        }
        if preserved && intrinsic == Intrinsic::Max {
            trailing = 0.0;
        }
        if is_there { widest.max(line - trailing).max(0.0) } else { widest }
    }

    pub fn inline(
        &self,
        (items, first): Content,
        width: f32,
        height: Option<f32>,
        block: &Style,
        flow: &mut Flow,
    ) -> Contents {
        let ready = self.ready.take().map(|ready| ready.0.take()).filter(|chunks| !chunks.is_empty());
        let is_borrowed = self.borrows.take();
        let atomic = |node: &BoxNode| {
            let own = &node.style.height;
            let passes_on = own.has_percentage() || *own == Size::Auto && node.replaced.is_none();
            let height = height.filter(|_| !is_borrowed || passes_on);
            let mut laid = self.inline_block(node, width, height);
            let (size, scrolls) = (laid.fragment.rect.height, self.scrolls_down(node));
            let outside = laid.outside_tables.as_mut();
            for baseline in [&mut laid.first_baseline, &mut laid.last_baseline].into_iter().chain(outside) {
                *baseline = baseline.map(|at| clamp_baseline(at, size, scrolls));
            }
            as_atomic(node, laid, (width, height), block)
        };
        if flow.is_done() {
            let mut escaped = Escaped::default();
            escaped.items(items, Held::default());
            let place = Rect { width, ..Rect::default() };
            let shown = escaped.found.iter().map(|node| placeholder(node, place, [0.0; 2]));
            return Contents { fragments: shown.collect(), ..Contents::default() };
        }
        let trims = self.trims.take();
        let keeps_long_lines = self.keeps_long_lines.take();
        let (chunks, on_line) = match ready {
            Some(chunks) => {
                self.ready_words.set(self.ready_words.get().saturating_sub(chunks.len()));
                (chunks, None)
            }
            None => self.chunks((items, first), block, width, Wrapping::Normal, &atomic),
        };
        let first = on_line.zip(first.map(|first| &first.style));
        let first_style = first.as_ref().map(|first| first.1);
        self.trims.set(trims);
        self.keeps_long_lines.set(keeps_long_lines);
        let (mut contents, is_alone) = self.fill(chunks, first, (width, height), block, flow);
        let block = first_style.filter(|_| is_alone).unwrap_or(block);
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
    /// should be on the stack while boxes in boxes are laid out. `first` is for
    /// the first line. Also returns whether no other
    /// line came after that.
    fn fill(
        &self,
        chunks: Vec<Chunk>,
        first: Option<(Vec<Chunk>, &Style)>,
        (width, height): (f32, Option<f32>),
        block: &Style,
        flow: &mut Flow,
    ) -> (Contents, bool) {
        let trims = self.trims.take();
        // Those for the lines after the first, if they look different there.
        let (chunks, mut later, block) = match first {
            Some((on_line, style)) => (on_line, Some((chunks, block)), style),
            None => (chunks, None, block),
        };
        let plain = later.as_ref().map_or(block, |(_, plain)| *plain);
        let strut = self.extent(block);
        let [indent, forced_indent, soft_indent] = block.text_indent.starts(width);
        let contents = Contents::default();
        let mut line_height = strut.above + strut.below;
        let mut lines = Lines {
            layout: self,
            block,
            plain,
            strut,
            width,
            height,
            edges: flow.free(0.0, line_height, width),
            indent,
            contents,
            trims: trims[0],
            trims_at_breaks: [trims[3], trims[4]],
            truncates: block.ellipsis && !self.keeps_long_lines.take(),
            open: Vec::new(),
            ellipsis: None,
            spans: Vec::new(),
            dropped: Vec::new(),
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
        let limit = match block.text.wrap_style == spook_css::text::TextWrapStyle::Balance
            && flow.is_clear(0.0)
        {
            true => {
                let (chunks, block) = later.as_ref().map_or((&chunks, block), |later| (&later.0, later.1));
                self.balanced(chunks, width, block, flow.clamp.as_ref())
            }
            false => f32::INFINITY,
        };
        let mut chunks = chunks.into_iter().peekable();
        // What is left of a word that was cut.
        let mut rest = None;
        let mut is_rest = false;
        // How many chunks are on this line or before it.
        let mut taken = 0;
        while let Some(mut chunk) = rest.take().or_else(|| chunks.next()) {
            taken += usize::from(!is_rest);
            for float in std::mem::take(&mut chunk.floats) {
                let room = lines.edges.1 - lines.edges.0 - (used - trailing);
                if !waiting.is_empty() || (solid && self.float_width(&float, width, height) > room + 0.01) {
                    waiting.push(float);
                    continue;
                }
                if float.is_letter {
                    // It is not beside earlier ones, and what is above the first
                    // line because of it moves that down.
                    let top = flow.below_letters(lines.contents.height, None);
                    let raised = float.style.initial_letter.map_or(0.0, |letter| letter.raised());
                    // `text-box-trim` does not count what sticks out.
                    let letter_top = if lines.trims { top - raised * line_height } else { top };
                    lines.contents.height = letter_top + raised * line_height;
                    // The line goes on where the letter ends, which is the one
                    // that is indented.
                    used -= std::mem::take(&mut lines.indent);
                    let fragment = self.float(&float, letter_top, (width, height), lines.block, flow);
                    lines.contents.fragments.push(fragment);
                    lines.edges = flow.free(lines.contents.height, tall, width);
                    continue;
                }
                let top = lines.contents.height;
                lines.contents.fragments.push(self.float(&float, top, (width, height), lines.block, flow));
                lines.edges = flow.free(top, tall, width);
            }
            left -= usize::from(chunk.solid && !std::mem::take(&mut is_rest));
            self.tabs(&mut chunk, [used, lines.block.text.ruby.tabs_from], width, Some(lines.block));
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
                    lines.leave_out(waiting, std::iter::once(chunk).chain(chunks));
                    return (lines.contents, later.is_some());
                }
                if let Some((all, block)) = later.take() {
                    let mut left = lines.start_later(all, taken - 1, block).into_iter();
                    // Its floats have been seen to.
                    if let Some(own) = left.next() {
                        chunk = Chunk { floats: Vec::new(), ..own };
                        needed = chunk.width - chunk.trailing;
                    }
                    chunks = left.peekable();
                    line_height = lines.strut.above + lines.strut.below;
                }
                lines.next(&mut waiting, line_height, flow);
                lines.indent = soft_indent;
                used = soft_indent;
                tall = if flow.is_empty() { line_height } else { line_height.max(self.chunk_height(&chunk)) };
                solid = false;
                self.tabs(&mut chunk, [used, lines.block.text.ruby.tabs_from], width, Some(lines.block));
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
            // Where the first line ends in this one, for the others.
            let cut = later
                .as_mut()
                .filter(|_| rest.is_some())
                .and_then(|(all, _)| self.split_like(all.get_mut(taken - 1)?, &chunk, width));
            line.push(chunk);
            if forced || rest.is_some() {
                is_rest = rest.is_some();
                if lines.end(&mut line, forced, is_rest || left > 0, flow) {
                    lines.leave_out(waiting, rest.into_iter().chain(chunks));
                    return (lines.contents, later.is_some());
                }
                if let Some((all, block)) = later.take() {
                    chunks = lines.start_later(all, taken, block).into_iter().peekable();
                    (is_rest, rest) = (cut.is_some(), cut);
                    line_height = lines.strut.above + lines.strut.below;
                }
                lines.next(&mut waiting, line_height, flow);
                lines.contents.clear = if forced { clear } else { Clear::default() };
                if let Some(end) = flow.end(lines.contents.clear, lines.contents.height) {
                    lines.contents.height = end;
                    lines.edges = flow.free(end, line_height, width);
                }
                lines.indent = if forced { forced_indent } else { soft_indent };
                (used, trailing, tall) = (lines.indent, 0.0, line_height);
                solid = false;
            }
        }
        if !line.is_empty() {
            if solid {
                lines.contents.clear = Clear::default();
            }
            lines.end(&mut line, true, false, flow);
            if !lines.dropped.is_empty() {
                lines.leave_out(Vec::new(), std::iter::empty());
            }
        }
        lines.next(&mut waiting, line_height, flow);
        (lines.contents, later.is_some())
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
        self.extent_of(style, style.text.ruby.is_tight)
    }

    /// How far a line reaches above and below its baseline, for one in ruby
    /// that is as high as its letters otherwise.
    pub fn loose_extent(&self, style: &ComputedStyle) -> [f32; 2] {
        let extent = self.extent_of(style, false);
        [extent.above, extent.below]
    }

    fn extent_of(&self, style: &ComputedStyle, is_tight: bool) -> Extent {
        let metrics = self.shaper.metrics(&style.font());
        let content = metrics.ascent + metrics.descent;
        let height = match style.line_height {
            _ if is_tight => content,
            LineHeight::Normal => content + metrics.line_gap,
            LineHeight::Number(n) => n * style.font_size,
            LineHeight::Px(px) => px,
        };
        let mut half = (height - content) / 2.0;
        if metrics.ascent.fract() == 0.0 {
            // Text stays at whole pixels, as in other browsers.
            half = half.floor();
        }
        let above = metrics.ascent + half;
        Extent { metrics, above, below: height - above }
    }

    /// How far a line in the font of a box is above its baseline.
    fn line_in(&self, style: &ComputedStyle, line: Baseline) -> f32 {
        let lines = || self.shaper.baselines(&style.font());
        match line {
            Baseline::Own | Baseline::Halfway => 0.0,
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
/// Adds a fragment to the last one that an inline box has, if it has any.
fn add_to(fragments: &mut [Fragment], span: NodeId, added: &mut Fragment) -> bool {
    let boxes = fragments.iter_mut().rev().filter(|f| f.is_box() && f.style.display == Display::Inline);
    for fragment in boxes {
        let Rect { x, y, .. } = fragment.rect;
        added.shift([-x, -y]);
        if fragment.node == Some(span) {
            fragment.children.edit(|children| children.push(added.clone()));
            return true;
        }
        if !fragment.children.is_empty() && fragment.children.edit(|list| add_to(list, span, added)) {
            return true;
        }
        added.shift([x, y]);
    }
    false
}

/// What stands for the rest of a line. Its fragments are placed from its left
/// edge and the baseline.
struct EndMark {
    fragments: Vec<Fragment>,
    width: f32,
}

struct Lines<'a> {
    layout: &'a Layout<'a>,
    block: &'a Style,
    /// The same without `::first-line`, which is not around what ends a line.
    plain: &'a Style,
    /// What the block's own font asks of every line.
    strut: Extent,
    width: f32,
    /// The block's height if it does not depend on the content.
    height: Option<f32>,
    /// Where the current line starts and ends between the floats.
    edges: (f32, f32),
    /// Space before the next line.
    indent: f32,
    contents: Contents,
    /// Whether to leave out what is above the text in the first line.
    trims: bool,
    /// The same where a column starts, and below the text where one ends.
    trims_at_breaks: [bool; 2],
    /// Whether lines that are too long are cut off.
    truncates: bool,
    /// Inline boxes that continue onto the next line.
    open: Vec<OpenBox>,
    /// Goes at the end of the next line, where the content is cut off.
    ellipsis: Option<EndMark>,
    /// The inline boxes that were open where the content was cut off.
    spans: Vec<(NodeId, Style)>,
    /// What had to make room for the ellipsis.
    dropped: Vec<Chunk>,
}

impl<'a> Lines<'a> {
    /// Puts a box in a group, and works out its place in there. `own` is what a
    /// box with text looks like, and `counts` whether the line has to be as high.
    fn align(
        &self,
        align: &VerticalAlign,
        (parent, around): (Level, &ComputedStyle),
        [above, below]: [f32; 2],
        own: Option<(&ComputedStyle, FontMetrics)>,
        counts: bool,
        groups: &mut Vec<Group>,
    ) -> Level {
        let (metrics, font_size) =
            own.map_or((parent.metrics, 0.0), |(style, metrics)| (metrics, style.font_size));
        let line = match align.line {
            Baseline::Own => Baseline::named(around.svg.word(SvgProperty::DominantBaseline)),
            line => line,
        };
        let mut shift = parent.shift;
        if matches!(line, Baseline::Middle | Baseline::Halfway) {
            // The middle of the box itself, whatever is in it.
            let theirs = if line == Baseline::Middle { parent.metrics.x_height } else { 0.0 };
            shift += (above - below - theirs) / 2.0;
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
        let [above, below] = if counts { [above, below] } else { [f32::NEG_INFINITY; 2] };
        if part.is_some() {
            groups.push(Group { part, above, below, baseline: 0.0 });
            return Level { group: groups.len() - 1, shift: 0.0, metrics, font_size };
        }
        groups[parent.group].include(shift, above, below);
        Level { group: parent.group, shift, metrics, font_size }
    }

    /// Whether the block has text of its own on a line, and each box in it:
    /// <https://quirks.spec.whatwg.org/#the-line-height-calculation-quirk>
    fn with_text(&self, pieces: &[Piece]) -> Vec<bool> {
        let mut found = vec![false; self.open.len() + 1];
        let mut stack: Vec<usize> = (0..found.len()).collect();
        for piece in pieces {
            match piece {
                Piece::Open { .. } => {
                    stack.push(found.len());
                    found.push(false);
                }
                Piece::Close { .. } => _ = stack.pop(),
                Piece::Text { text, .. } if !text.is_empty() => {
                    if let Some(index) = stack.last() {
                        found[*index] = true;
                    }
                }
                _ => {}
            }
        }
        found
    }

    /// Vertical positions for everything on a line, in the order its open
    /// boxes, `Open` pieces and atomic pieces come. Also returns its height.
    /// `forced` is whether it ends in a line break.
    /// <https://drafts.csswg.org/css2/visudet.html#line-height>
    fn levels(
        &self,
        pieces: &[Piece],
        forced: bool,
        marks: &mut Vec<(usize, Emphasis)>,
    ) -> (Vec<Group>, Vec<Level>, f32) {
        let Extent { metrics, above, below } = self.strut;
        let with_text = if self.layout.skips_textless { self.with_text(pieces) } else { Vec::new() };
        let mut with_text = with_text.into_iter();
        // Items of lists have lines as high as their markers, with or without text.
        let counts = with_text.next() != Some(false) || self.block.display == Display::ListItem;
        let [above, below] = if counts { [above, below] } else { [f32::NEG_INFINITY; 2] };
        let mut groups = vec![Group { part: None, above, below, baseline: 0.0 }];
        let line = Level { group: 0, shift: 0.0, metrics, font_size: self.block.font_size };
        let mut stack: Vec<(Level, &ComputedStyle)> = vec![(line, self.block)];
        let mut levels = Vec::new();
        fn enter<'a>(
            lines: &Lines,
            style: &'a ComputedStyle,
            has_text: bool,
            stack: &mut Vec<(Level, &'a ComputedStyle)>,
            groups: &mut Vec<Group>,
        ) -> Level {
            let is_empty = |length: &LengthPercentage| length.resolve(lines.width) == 0.0;
            let counts = has_text
                || style.border_width.left + style.border_width.right > 0.0
                || !is_empty(&style.padding.left)
                || !is_empty(&style.padding.right);
            let Extent { metrics, above, below } = lines.layout.extent(style);
            let parent = stack[stack.len() - 1];
            let own = Some((style, metrics));
            let level = lines.align(&style.vertical_align, parent, [above, below], own, counts, groups);
            stack.push((level, style));
            level
        }
        let mut has_text = || with_text.next() != Some(false);
        for open in &self.open {
            levels.push(enter(self, &open.style, has_text(), &mut stack, &mut groups));
        }
        // The line break at the end.
        let mut end = None;
        for (index, piece) in pieces.iter().enumerate() {
            match piece {
                Piece::Open { style, .. } => {
                    levels.push(enter(self, style, has_text(), &mut stack, &mut groups));
                }
                Piece::Close { .. } => _ = stack.pop(),
                Piece::Atomic(atomic) => {
                    let extent = [atomic.baseline, atomic.height - atomic.baseline];
                    let parent = stack[stack.len() - 1];
                    levels.push(self.align(&atomic.align, parent, extent, None, true, &mut groups));
                }
                Piece::Text { shaped, style, text, .. } => {
                    let level = stack[stack.len() - 1].0;
                    if text.is_empty() {
                        end = Some((level, style));
                    }
                    let group = &mut groups[level.group];
                    // Each font that is used counts.
                    if let ([above, below], LineHeight::Normal) = (shaped.fallback, style.line_height)
                        && !style.generated.is_symbol
                    {
                        group.include(level.shift, above, below);
                    }
                    // A placeholder has no element around it that would count.
                    if self.block.field_sizing_content && style.font_size > self.block.font_size {
                        let Extent { above, below, .. } = self.layout.extent(style);
                        group.include(level.shift, above, below);
                    }
                    if let Some(mark) = decoration::emphasis(style, text, self.layout.shaper, group, level) {
                        marks.push((index, mark));
                    }
                }
                Piece::OutOfFlow { .. } => {}
            }
        }
        if self.layout.skips_textless {
            // A line break counts where there is nothing else.
            if let Some((level, style)) = end.filter(|_| forced)
                && groups.iter().all(|group| group.above == f32::NEG_INFINITY)
            {
                let Extent { above, below, .. } = self.layout.extent(style);
                groups[level.group].include(level.shift, above, below);
            }
            for group in groups.iter_mut().filter(|group| group.above == f32::NEG_INFINITY) {
                (group.above, group.below) = (0.0, 0.0);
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
            let base = line.first().map_or(u8::from(self.block.rtl), |chunk| chunk.base);
            let ellipsis = self.end_mark(text, base);
            let room = self.edges.1 - self.edges.0 - self.indent - ellipsis.width;
            let width = |line: &[Chunk]| {
                let after = line.last().map_or(0.0, |chunk| chunk.hyphen.unwrap_or(0.0) - chunk.trailing);
                line.iter().map(|chunk| chunk.width).sum::<f32>() + after
            };
            while line.len() > 1 && width(line) > room + 0.01 {
                self.dropped.extend(line.pop());
            }
            if width(line) > room + 0.01
                && let [chunk] = line.as_mut_slice()
            {
                if chunk.width - chunk.trailing > room + 0.01 {
                    self.dropped.extend(self.layout.cut(chunk, room, self.width, true));
                }
                // Places between letters get no hyphen, and one that does not fit
                // makes this such a place.
                chunk.hyphen = None;
            }
            self.dropped.reverse();
            self.ellipsis = Some(ellipsis);
        }
        if flow.clamp.is_some() {
            self.spans = self.open.iter().map(|open| (open.node, open.style.clone())).collect();
            for piece in line.iter().flat_map(|chunk| &chunk.pieces) {
                match piece {
                    Piece::Open { node, style, .. } => self.spans.push((*node, style.clone())),
                    Piece::Close { .. } => _ = self.spans.pop(),
                    _ => {}
                }
            }
        }
        self.finish(std::mem::take(line), last);
        if solid {
            // Where this ends if nothing comes after it.
            let is_flipped = self.block.writing.is_flipped();
            let trimmed = flow.clamp.as_ref().filter(|clamp| clamp.trims_end()).and_then(|_| {
                Some(self.contents.last_baseline? + self.layout.text_edge(self.block, is_flipped))
            });
            let is_counting = flow.clamp.as_ref().is_some_and(|clamp| clamp.left().is_none());
            flow.line(trimmed.filter(|_| is_counting).unwrap_or(self.contents.height));
            if let Some(bottom) = trimmed.filter(|_| flow.is_done()) {
                self.contents.height = bottom;
                if let Some(line) = self.contents.lines.last_mut() {
                    line.bottom = bottom;
                }
            }
        }
        flow.is_done()
    }

    /// Goes on after a first line that looks different, with `block` as it is
    /// otherwise. `chunks` are all of them, of which `taken` were on that line.
    /// Returns those that are left.
    fn start_later(&mut self, mut chunks: Vec<Chunk>, taken: usize, block: &'a Style) -> Vec<Chunk> {
        let left = chunks.split_off(taken.min(chunks.len()));
        let mut open: Vec<Style> = Vec::new();
        for piece in chunks.into_iter().flat_map(|chunk| chunk.pieces) {
            match piece {
                Piece::Open { style, .. } => open.push(style),
                Piece::Close { .. } => _ = open.pop(),
                _ => {}
            }
        }
        // The outermost ones are only around the first line.
        let around = self.open.len().saturating_sub(open.len());
        self.open.drain(..around);
        for (own, style) in self.open.iter_mut().zip(open) {
            own.metrics = self.layout.extent(&style).metrics;
            own.style = style;
        }
        (self.block, self.strut) = (block, self.layout.extent(block));
        left
    }

    /// Hides chunks. Only what is not part of the lines may still show.
    fn leave_out(&mut self, floats: Vec<Rc<BoxNode>>, chunks: impl Iterator<Item = Chunk>) {
        let place = Rect { x: 0.0, y: self.contents.height, width: self.width, height: 0.0 };
        let mut spans = std::mem::take(&mut self.spans);
        // How many of these are on the last line that shows, and what the
        // hidden ones contain.
        let mut shown = spans.len();
        let mut hidden: Vec<Held> = Vec::new();
        let dropped = std::mem::take(&mut self.dropped);
        let waiting = Chunk { floats, ..Chunk::default() };
        for mut chunk in std::iter::once(waiting).chain(dropped).chain(chunks) {
            let mut escaped = Escaped::default();
            let held = hidden.last().copied().unwrap_or_default();
            chunk.floats.drain(..).for_each(|float| escaped.look(&float, held));
            for piece in chunk.pieces {
                let held = hidden.last().copied().unwrap_or_default();
                match piece {
                    Piece::OutOfFlow { node, .. } => escaped.look(&node, held),
                    Piece::Atomic(atomic) => {
                        atomic.fragment.iter().for_each(|fragment| escaped.fragment(fragment, held));
                    }
                    Piece::Open { style, .. } => hidden.push(held.by(&style)),
                    Piece::Close { .. } if hidden.pop().is_none() => {
                        shown = shown.saturating_sub(1);
                        self.show(&mut escaped, &spans, place);
                        spans.truncate(shown);
                    }
                    _ => {}
                }
            }
            self.show(&mut escaped, &spans, place);
        }
    }

    /// Adds positioned boxes from hidden content, to the inline box that they are
    /// placed relative to if there is one.
    fn show(&mut self, escaped: &mut Escaped, spans: &[(NodeId, Style)], place: Rect) {
        for node in escaped.found.drain(..) {
            let around = spans.iter().rev().find(|(_, style)| Held::default().by(style).holds(&node.style));
            let mut aside = placeholder(&node, place, [0.0; 2]);
            match around {
                Some((span, _)) => _ = add_to(&mut self.contents.fragments, *span, &mut aside),
                None => self.contents.fragments.push(aside),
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
        let hyphen =
            (!last || self.ellipsis.is_some()) && chunks.last().is_some_and(|chunk| chunk.hyphen.is_some());
        let forced = chunks.last().is_some_and(|chunk| chunk.forced);
        let mut pieces = Vec::with_capacity(chunks.iter().map(|chunk| chunk.pieces.len()).sum());
        pieces.extend(chunks.into_iter().flat_map(|chunk| chunk.pieces));
        self.trim_end(&mut pieces);
        if hyphen {
            self.hyphenate(&mut pieces);
        }
        let has_joined = pieces.iter().any(|piece| matches!(piece, Piece::Text { joined: true, .. }));
        if has_joined {
            self.layout.shape_joined(&mut pieces, false);
        }
        // The boxes that go on in the next line, once the pieces are in the order
        // in which they are seen.
        let mut going_on = None;
        let mut mark = None;
        let is_too_wide = |pieces: &[Piece]| {
            let used = self.indent + pieces.iter().map(|piece| advance(piece, self.width)).sum::<f32>();
            used > self.edges.1 - self.edges.0 + 0.01
        };
        if self.truncates && is_too_wide(&pieces) {
            if self.is_mixed(&pieces, base) {
                let mut gaps = vec![0.0; pieces.len()];
                self.loosen_end(&mut pieces, &mut gaps, base);
                gaps.resize(pieces.len(), 0.0);
                let boxes;
                (pieces, _, boxes) = self.reorder(pieces, &gaps, base);
                going_on = Some(boxes);
            }
            mark = Some(self.truncate(&mut pieces, base));
            if has_joined {
                self.layout.shape_joined(&mut pieces, going_on.is_some());
            }
        } else if let Some(ellipsis) = self.ellipsis.take() {
            self.drop_spaces(&mut pieces);
            if has_joined {
                self.layout.shape_joined(&mut pieces, false);
            }
            mark = Some(ellipsis);
        }
        // Nothing hangs in front of a mark.
        let (hung, spaces) = if mark.is_some() { (0.0, 0) } else { self.trailing(&pieces) };
        let hung = if last { 0.0 } else { hung };
        let mut top = self.contents.height;
        let (left, right) = self.edges;
        let indent = std::mem::take(&mut self.indent);
        let mark_width = mark.as_ref().map_or(0.0, |mark: &EndMark| mark.width);
        let content = pieces.iter().map(|piece| advance(piece, self.width)).sum::<f32>() + mark_width - hung;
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
        let stretches = self.block.text.justifies != Justify::None;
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
        // Whether there is no text and no box yet.
        let mut is_first = true;
        // Where the line ends in its own direction.
        let mark_at = x;
        x += if rtl { mark_width } else { 0.0 };
        let mut has_content = false;
        for piece in &mut pieces {
            has_content |= advance(piece, self.width) > 0.0;
            if let Piece::OutOfFlow { after, .. } = piece {
                *after = has_content;
            }
        }
        if going_on.is_none() && self.is_mixed(&pieces, base) {
            self.loosen_end(&mut pieces, &mut gaps, base);
            gaps.resize(pieces.len(), 0.0);
            let boxes;
            (pieces, gaps, boxes) = self.reorder(pieces, &gaps, base);
            going_on = Some(boxes);
        }
        let mut marks = Vec::new();
        let (groups, levels, height) = self.levels(&pieces, forced, &mut marks);
        let mut marks = marks.into_iter().peekable();
        let mut levels = levels.into_iter();
        if solid && std::mem::take(&mut self.trims) {
            let is_flipped = self.block.writing.is_flipped();
            let above = if is_flipped { height - groups[0].baseline } else { groups[0].baseline };
            top -= above - self.layout.text_edge(self.block, !is_flipped);
        }
        // The first line of a box that is only there to hold others has no height.
        let bottom = if solid { top + height } else { top };
        let flat = (!solid).then_some(top);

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
                Piece::Text { text, mut shaped, node, style, level, origin, space, .. } => {
                    let gap = gap + space;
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
                    let mut lines = style.decorations.as_ref().map(|list| {
                        let block = (&**self.block, own_baseline);
                        let text = (baseline, &metrics);
                        let lines = decoration::lines(list, &open, block, text, self.layout.shaper);
                        TextLines { line: top, ..lines }
                    });
                    if let Some((_, mark)) = marks.next_if(|(at, _)| *at == index) {
                        lines.get_or_insert_default().emphasis = Some(mark);
                    }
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
                            ascent: metrics.ascent,
                            lines: lines.map(Rc::new),
                            rtl: level % 2 == 1,
                            origin,
                        },
                        children: Fragments::default(),
                    });
                    x += width + gap;
                    is_first = false;
                }
                Piece::Atomic(atomic) => {
                    let level = levels.next();
                    if atomic.hangs > 0.0 && !is_first {
                        // Only the notes are over what is before. The background of
                        // the element that they are in does not hide it.
                        let is_new = |open: &&mut OpenBox| open.start == x && open.children.is_empty();
                        for open in open.iter_mut().rev().take_while(is_new) {
                            open.start += atomic.hangs;
                        }
                    }
                    is_first = false;
                    let siblings = open.last_mut().map_or(&mut fragments, |open| &mut open.children);
                    if let (Some(mut fragment), Some(level)) = (atomic.fragment, level) {
                        let baseline = top + groups[level.group].baseline + level.shift;
                        fragment.shift([x, baseline - atomic.baseline]);
                        siblings.push(fragment);
                    }
                    x += atomic.width + atomic.space;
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
                    let align = match node.style.was_inline {
                        true => [f32::from(base % 2), 0.0],
                        false => static_part(&node, self.block, base % 2 == 1),
                    };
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
                        let fragment = self.close(&mut closed, x, end, flat);
                        open.last_mut().map_or(&mut fragments, |parent| &mut parent.children).push(fragment);
                    }
                    x += edge.margin;
                }
            }
        }
        for index in (0..open.len()).rev() {
            let fragment = self.close(&mut open[index], x, false, flat);
            let parent = index.checked_sub(1).map(|parent| &mut open[parent].children);
            parent.unwrap_or(&mut fragments).push(fragment);
        }
        self.open = going_on.unwrap_or(open);
        if let Some(EndMark { fragments: mut marks, .. }) = mark {
            let at = [if rtl { mark_at } else { x }, own_baseline];
            marks.iter_mut().for_each(|fragment| fragment.shift(at));
            fragments.append(&mut marks);
        }

        let mut own_baseline = own_baseline;
        if self.block.writing.is_flipped() {
            flip(&mut fragments, 2.0 * top + height);
            own_baseline = 2.0 * top + height - own_baseline;
        }
        let from = self.contents.fragments.len();
        self.contents.fragments.append(&mut fragments);
        if self.layout.cutting.get() {
            let children = from..self.contents.fragments.len();
            let ascent = solid.then_some(own_baseline - top);
            let trims = [0, 1].map(|side| {
                if !solid || !self.trims_at_breaks[side] {
                    return 0.0;
                }
                let is_above = (side == 0) != self.block.writing.is_flipped();
                let half = if side == 0 { own_baseline - top } else { bottom - own_baseline };
                half - self.layout.text_edge(self.block, is_above)
            });
            self.contents.lines.push(LineSpan { children, top, bottom, ascent, trims });
        }
        self.contents.height = bottom;
        if solid {
            self.contents.first_baseline.get_or_insert(own_baseline);
            self.contents.last_baseline = Some(own_baseline);
        }
    }

    /// Makes what ends a line that is cut off. It is not part of any box on the
    /// line, and has a text direction of its own.
    fn end_mark(&self, text: &str, base: u8) -> EndMark {
        let rtl = base % 2 == 1;
        if crate::bidi::is_mixed(text) || (rtl && text.chars().any(char::is_alphabetic)) {
            let mut style = ComputedStyle::clone(self.plain);
            (style.ellipsis, style.rtl) = (false, rtl);
            (style.text_indent, style.text_align) = (Default::default(), TextAlign::Start);
            style.unicode_bidi = Default::default();
            style.text.emphasis_style = spook_css::emphasis::Style::None;
            let style = Rc::new(style);
            let item =
                InlineItem::Text { text: text.to_owned(), node: None, style: style.clone(), origin: None };
            // Wide enough for anything, and still exact.
            let contents = self.layout.inline((&[item], None), 1e4, None, &style, &mut Flow::default());
            let mut fragments = contents.fragments;
            let left = fragments.iter().map(|f| f.rect.x).fold(f32::INFINITY, f32::min);
            let right = fragments.iter().map(|f| f.rect.x + f.rect.width).fold(f32::NEG_INFINITY, f32::max);
            if left <= right {
                let baseline = contents.last_baseline.unwrap_or(0.0);
                fragments.iter_mut().for_each(|fragment| fragment.shift([-left, -baseline]));
                return EndMark { fragments, width: right - left };
            }
        }
        let shaped = self.layout.shape(self.plain, text, base);
        let metrics = self.layout.shaper.metrics(&self.plain.font());
        let lines = self.plain.decorations.as_ref().map(|list| {
            let block = (&**self.plain, 0.0);
            Rc::new(decoration::lines(list, &[], block, (0.0, &metrics), self.layout.shaper))
        });
        let width = shaped.width;
        let height = metrics.ascent + metrics.descent;
        let content = FragmentContent::Text {
            text: text.into(),
            shaped,
            ascent: metrics.ascent,
            lines,
            rtl,
            origin: None,
        };
        let rect = Rect { x: 0.0, y: -metrics.ascent, width, height };
        let fragment = Fragment { content, ..Fragment::plain(self.plain.clone(), rect) };
        EndMark { fragments: vec![fragment], width }
    }

    /// Makes room for an ellipsis at the end of a line that is too long:
    /// <https://drafts.csswg.org/css-overflow/#text-overflow>
    /// The pieces are in the order in which they are seen.
    fn truncate(&self, pieces: &mut Vec<Piece>, base: u8) -> EndMark {
        let text =
            self.block.overflow_marker.as_deref().map_or_else(|| "…".to_owned(), text::overflow_marker);
        let mut mark = self.end_mark(&text, base);
        let rtl = base % 2 == 1;
        let limit = self.edges.1 - self.edges.0 - mark.width;
        let mut used = self.indent;
        // The first letter or box stays, however little room there is.
        let mut first = true;
        // How many pieces stay, from the start of the line.
        let mut kept = pieces.len();
        // The element with what is cut off first, which the mark stands for.
        let mut elided = None;
        for count in 0..pieces.len() {
            let index = if rtl { pieces.len() - 1 - count } else { count };
            let piece = &mut pieces[index];
            let end = used + advance(piece, self.width);
            match piece {
                Piece::Text { text, shaped, node, style, level, space, origin, .. } if end > limit => {
                    *space = 0.0;
                    elided = *node;
                    let shape = |text: &str| self.layout.shape(style, text, *level);
                    let places: Vec<usize> =
                        text.grapheme_indices(true).map(|(at, _)| at).chain([text.len()]).collect();
                    let all = places.len() - 1;
                    // Text that runs the other way starts with what is cut off.
                    let is_along = (*level % 2 == 1) == rtl;
                    let part = |count: usize| match is_along {
                        true => 0..places[count],
                        false => places[all - count]..text.len(),
                    };
                    let counts: Vec<usize> = (0..=all).collect();
                    let fit =
                        counts.partition_point(|count| used + shape(&text[part(*count)]).width <= limit);
                    let range = part(fit.saturating_sub(1).max(usize::from(first)).min(all));
                    *origin = moved(*origin, range.start);
                    let shown = text[range].to_owned();
                    *shaped = shape(&shown);
                    *text = shown;
                    kept = count + 1;
                    break;
                }
                Piece::Atomic(atomic) if end > limit => {
                    elided = atomic.fragment.as_ref().and_then(|fragment| fragment.node);
                    kept = count + usize::from(first);
                    break;
                }
                Piece::Text { text, .. } => first &= text.is_empty(),
                Piece::Atomic(_) => first = false,
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
            used = end;
        }
        for fragment in &mut mark.fragments {
            fragment.node = elided;
        }
        let rest: Vec<Piece> = match rtl {
            true => pieces.drain(..pieces.len() - kept).rev().collect(),
            false => pieces.split_off(kept),
        };
        // Boxes that go on where the line is cut off stay open on that side.
        let mut inside = 0;
        let mut edges = Vec::new();
        for mut piece in rest {
            let is_open = matches!(piece, Piece::Open { .. });
            match &mut piece {
                Piece::OutOfFlow { .. } => {}
                Piece::Open { start, .. } if rtl && inside == 0 => *start = false,
                Piece::Close { end, .. } if !rtl && inside == 0 => *end = false,
                Piece::Open { .. } | Piece::Close { .. } => {
                    inside = if is_open != rtl { inside + 1 } else { inside - 1 };
                    continue;
                }
                Piece::Text { .. } | Piece::Atomic(_) => continue,
            }
            edges.push(piece);
        }
        if rtl {
            edges.reverse();
            pieces.splice(0..0, edges);
        } else {
            pieces.extend(edges);
        }
        mark
    }

    /// Removes all spaces and tabs at the end of a line that collapse or would
    /// hang. Those that take room like letters stay.
    fn drop_spaces(&self, pieces: &mut [Piece]) {
        // Whether the text before was closer to a space that is gone.
        let mut was_near = false;
        for piece in pieces.iter_mut().rev() {
            match piece {
                Piece::Text { text, .. } if text.is_empty() => {}
                Piece::Text { style, .. }
                    if !style.white_space.hangs() && !style.white_space.collapses_spaces() =>
                {
                    return;
                }
                Piece::Text { text, shaped, style, level, space, joined, .. } => {
                    let kept = text.trim_end_matches(|c| c == '\t' || text::hangs(c)).len();
                    *space = 0.0;
                    if kept < text.len() || was_near {
                        text.truncate(kept);
                        *shaped = self.layout.shape(style, text, *level);
                    }
                    if kept > 0 {
                        return;
                    }
                    was_near = *joined;
                }
                Piece::Atomic(atomic) => {
                    atomic.space = 0.0;
                    return;
                }
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
        }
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
        // Whether the text before was closer to a space that is gone.
        let mut was_near = false;
        for piece in pieces.iter_mut().rev() {
            match piece {
                Piece::Text { text, .. } if text.is_empty() => {}
                Piece::Text { text, shaped, style, level, space, joined, .. } => {
                    *space = 0.0;
                    if style.white_space.collapses_spaces() && text.ends_with(' ') {
                        text.truncate(text.trim_end_matches(text::hangs).len());
                        *shaped = self.layout.shape(style, text, *level);
                        if text.is_empty() && *joined {
                            was_near = true;
                            continue;
                        }
                    } else if was_near {
                        *shaped = self.layout.shape(style, text, *level);
                    }
                    return;
                }
                Piece::Atomic(atomic) => {
                    atomic.space = 0.0;
                    return;
                }
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow { .. } => {}
            }
        }
    }

    /// Spaces at the end of a line run in the direction of the paragraph,
    /// whatever is before them.
    fn loosen_end(&self, pieces: &mut Vec<Piece>, gaps: &mut Vec<f32>, base: u8) {
        for index in (0..pieces.len()).rev() {
            let Piece::Text { text, shaped, node, style, level, origin, .. } = &mut pieces[index] else {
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
                let spaces = Piece::Text {
                    text: spaces,
                    shaped,
                    node,
                    style,
                    level: base,
                    origin,
                    space: 0.0,
                    joined: false,
                };
                pieces.insert(index + 1, spaces);
                self.layout.shape_joined(pieces, false);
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
    /// that its end is known. `flat` is where a line without height is.
    fn close(&self, open: &mut OpenBox, end: f32, last: bool, flat: Option<f32>) -> Fragment {
        let style = &open.style;
        let is_flipped = self.block.writing.is_flipped();
        let top = style.padding.top.resolve_size(self.width) + style.border_width.top;
        let bottom = style.padding.bottom.resolve_size(self.width) + style.border_width.bottom;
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
        let (y, height) = flat.map_or((open.baseline - above, above + below), |top| (top, 0.0));
        let rect = Rect { x: open.start, y, width: (end - open.start).max(0.0), height };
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
        if self.layout.cutting.get() && [x, y] != [0.0; 2] {
            // This waits until all is cut. The line can be turned over before.
            fragment.breaking = Some(Box::new(Breaking { moved: [x, y], ..Breaking::default() }));
        } else {
            fragment.shift([x, if is_flipped { -y } else { y }]);
        }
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
        Piece::Text { text, .. } => {
            text.chars().rev().take_while(|c| matches!(*c, ' ' | NO_BREAK_SPACE)).count()
        }
        _ => 0,
    }
}

/// How many chunks go on this many lines.
fn shown(chunks: &[Chunk], width: f32, [first, forced, soft]: [f32; 3], mut lines: u32) -> usize {
    let (mut used, mut solid) = (first, false);
    for (index, chunk) in chunks.iter().enumerate() {
        if solid && used + chunk.width - chunk.trailing > width + 0.01 {
            (lines, used, solid) = (lines.saturating_sub(1), soft, false);
        }
        if lines == 0 {
            return index;
        }
        used += chunk.width;
        solid |= chunk.solid;
        if chunk.forced {
            (lines, used, solid) = (lines - 1, forced, false);
        }
    }
    chunks.len()
}
