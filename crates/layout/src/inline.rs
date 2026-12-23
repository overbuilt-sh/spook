//! Inline formatting: <https://drafts.csswg.org/css2/visuren.html#inline-formatting>
//!
//! Inline content becomes one string. Its line break opportunities cut it into
//! chunks that cannot be split, and lines are filled with whole chunks.

use crate::block::{Contents, Intrinsic, Layout, Sizing, inset};
use crate::boxes::{BoxNode, InlineItem};
use crate::floats::Flow;
use crate::position::{placeholder, relative_offset};
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Display, Edges, LineHeight, TextAlign, VerticalAlign};
use spook_dom::NodeId;
use spook_text::{FontMetrics, ShapedText};
use std::ops::Range;
use std::rc::Rc;
use unicode_linebreak::{BreakOpportunity, linebreaks};

/// Stands in for an inline-block in the text given to the line breaker.
const OBJECT_REPLACEMENT: char = '\u{fffc}';

type Style = Rc<ComputedStyle>;

enum Event<'a> {
    Text { range: Range<usize>, node: Option<NodeId>, style: Style },
    Open { node: NodeId, style: Style, start: bool },
    Close { end: bool },
    Atomic { node: &'a BoxNode, end: usize },
    OutOfFlow(&'a Rc<BoxNode>),
    Float(&'a Rc<BoxNode>),
}

/// Something on a line. `Open` and `Close` mark the edges of inline boxes.
enum Piece {
    Text { text: String, shaped: Rc<ShapedText>, node: Option<NodeId>, style: Style },
    Open { node: NodeId, style: Style, start: bool },
    Close { style: Style, end: bool },
    Atomic(Atomic),
    OutOfFlow(Rc<BoxNode>),
}

struct Atomic {
    /// Size of the margin box, and where its baseline is from the top.
    width: f32,
    height: f32,
    baseline: f32,
    align: VerticalAlign,
    /// Positioned relative to its margin box. Absent when only measuring.
    fragment: Option<Fragment>,
}

#[derive(Default)]
struct Chunk {
    pieces: Vec<Piece>,
    width: f32,
    /// Width of the spaces at the end, which may hang past the line's edge.
    trailing: f32,
    /// The line must end after this chunk.
    forced: bool,
    /// Whether this is enough to make a line exist.
    solid: bool,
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

/// Collapses white space and joins the text of `items` into one string.
fn collect<'a>(items: &'a [InlineItem]) -> (String, Vec<Event<'a>>) {
    let mut text = String::new();
    let mut events = Vec::new();
    // Spaces at the start of a line are dropped, so begin as if after one.
    let mut after_space = true;
    for item in items {
        let start = text.len();
        match item {
            InlineItem::Text { text: source, node, style } => {
                let space = style.white_space;
                for c in source.chars() {
                    match c {
                        '\n' if space.preserves_newlines() => {
                            text.push('\n');
                            after_space = true;
                        }
                        ' ' | '\t' | '\n' | '\r' | '\u{c}' if space.collapses_spaces() => {
                            if !after_space {
                                text.push(' ');
                            }
                            after_space = true;
                        }
                        '\t' => text.push_str("        "),
                        // Reserved for the breaks and boxes added below.
                        OBJECT_REPLACEMENT => text.push('\u{fffd}'),
                        _ => {
                            text.push(c);
                            after_space = false;
                        }
                    }
                }
                if text.len() > start {
                    events.push(Event::Text { range: start..text.len(), node: *node, style: style.clone() });
                }
            }
            InlineItem::LineBreak { style } => {
                text.push('\n');
                after_space = true;
                events.push(Event::Text { range: start..text.len(), node: None, style: style.clone() });
            }
            InlineItem::Open { node, style, start } => {
                events.push(Event::Open { node: *node, style: style.clone(), start: *start });
            }
            InlineItem::Close { end } => events.push(Event::Close { end: *end }),
            InlineItem::OutOfFlow(node) => events.push(Event::OutOfFlow(node)),
            InlineItem::Float(node) => events.push(Event::Float(node)),
            InlineItem::Atomic(node) => {
                text.push(OBJECT_REPLACEMENT);
                after_space = false;
                events.push(Event::Atomic { node, end: text.len() });
            }
        }
    }
    (text, events)
}

impl Layout<'_> {
    /// Cuts inline content into unbreakable chunks. `basis` resolves percentage
    /// padding and margins.
    fn chunks(&self, items: &[InlineItem], basis: f32, atomic: &dyn Fn(&BoxNode) -> Atomic) -> Vec<Chunk> {
        let (text, events) = collect(items);
        if events.is_empty() {
            return Vec::new();
        }
        let mut breaks = linebreaks(&text).peekable();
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
                Event::Text { range, node, style } => {
                    let request = style.font();
                    let mut start = range.start;
                    while start < range.end {
                        if broken {
                            chunks.push(std::mem::take(&mut chunk));
                        }
                        while breaks.next_if(|(at, _)| *at <= start).is_some() {}
                        let next = breaks.peek().copied().filter(|(at, _)| *at <= range.end);
                        let end = next.map_or(range.end, |(at, _)| at);
                        let forced = next.is_some_and(|(_, kind)| {
                            // The end of the text also counts as mandatory.
                            kind == BreakOpportunity::Mandatory && text[..end].ends_with('\n')
                        });
                        let content = text[start..end].trim_end_matches('\n');
                        let shaped = self.shaper.shape(&request, content);
                        chunk.width += shaped.width;
                        let trimmed = content.trim_end_matches(' ');
                        let hangs = style.white_space.collapses_spaces() || style.white_space.wraps();
                        chunk.trailing = if hangs && trimmed.len() < content.len() {
                            shaped.width - self.shaper.shape(&request, trimmed).width
                        } else {
                            0.0
                        };
                        // Nearly all chunks are one word.
                        if chunk.pieces.is_empty() {
                            chunk.pieces.reserve_exact(1);
                        }
                        chunk.pieces.push(Piece::Text {
                            text: content.to_owned(),
                            shaped,
                            node,
                            style: style.clone(),
                        });
                        chunk.solid = true;
                        chunk.forced |= forced;
                        broken = forced || (next.is_some() && style.white_space.wraps());
                        start = end;
                    }
                }
                Event::Open { node, style, start } => {
                    let edge = left_edge(&style, basis, start);
                    chunk.width += edge.margin + edge.inset;
                    // <https://drafts.csswg.org/css2/visuren.html#phantom-line-box>
                    chunk.solid |= edge.margin != 0.0 || edge.inset != 0.0;
                    open.push(style.clone());
                    chunk.pieces.push(Piece::Open { node, style, start });
                }
                Event::Close { end } => {
                    let Some(style) = open.pop() else { continue };
                    let edge = right_edge(&style, basis, end);
                    if edge.margin != 0.0 || edge.inset != 0.0 {
                        chunk.trailing = 0.0;
                        chunk.solid = true;
                    }
                    chunk.width += edge.margin + edge.inset;
                    chunk.pieces.push(Piece::Close { style, end });
                }
                Event::Atomic { node, end } => {
                    let atomic = atomic(node);
                    chunk.width += atomic.width;
                    chunk.trailing = 0.0;
                    chunk.solid = true;
                    chunk.pieces.push(Piece::Atomic(atomic));
                    while breaks.next_if(|(at, _)| *at < end).is_some() {}
                    broken = breaks.peek().is_some_and(|(at, _)| *at == end);
                }
                Event::OutOfFlow(node) => chunk.pieces.push(Piece::OutOfFlow(node.clone())),
                Event::Float(node) => chunk.floats.push(node.clone()),
            }
        }
        chunks.push(chunk);
        chunks
    }

    /// The width of the longest line if lines only end where they must, or
    /// wherever they can.
    pub fn intrinsic_inline(&self, items: &[InlineItem], indent: f32, intrinsic: Intrinsic) -> f32 {
        let measure = |node: &BoxNode| Atomic {
            width: self.outer_intrinsic(node, intrinsic),
            height: 0.0,
            baseline: 0.0,
            align: VerticalAlign::Baseline,
            fragment: None,
        };
        let (mut widest, mut line, mut trailing) = (0.0f32, indent, 0.0);
        for chunk in self.chunks(items, 0.0, &measure) {
            for float in &chunk.floats {
                let width = self.outer_intrinsic(float, intrinsic);
                match intrinsic {
                    Intrinsic::Min => widest = widest.max(width),
                    Intrinsic::Max => line += width,
                }
            }
            line += chunk.width;
            trailing = chunk.trailing;
            if chunk.forced || intrinsic == Intrinsic::Min {
                widest = widest.max(line - trailing);
                line = 0.0;
                trailing = 0.0;
            }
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
            let mut laid = self.inline_block(node, width, height);
            let margin = laid.margin;
            laid.fragment.rect.x = margin.left;
            laid.fragment.rect.y = margin.top;
            laid.fragment.shift(relative_offset(&node.style, width, height));
            let outer = margin.top + laid.fragment.rect.height + margin.bottom;
            // <https://drafts.csswg.org/css2/visudet.html#propdef-vertical-align>
            let scrolls = node.style.overflow_y.scrolls() && node.style.display == Display::InlineBlock;
            let baseline = match node.style.display {
                Display::InlineTable => laid.first_baseline,
                _ => laid.last_baseline.filter(|_| !scrolls),
            };
            Atomic {
                width: margin.left + laid.fragment.rect.width + margin.right,
                height: outer,
                baseline: baseline.map_or(outer, |b| margin.top + b),
                align: node.style.vertical_align.clone(),
                fragment: Some(laid.fragment),
            }
        };
        let strut = self.extent(block);
        let indent = block.text_indent.resolve(width);
        let contents = Contents::default();
        let line_height = strut.above + strut.below;
        let mut lines = Lines {
            layout: self,
            block,
            strut,
            width,
            height,
            edges: flow.free(0.0, line_height, width),
            indent,
            contents,
            open: Vec::new(),
        };
        let mut line: Vec<Chunk> = Vec::new();
        // Floats that did not fit beside the current line.
        let mut waiting: Vec<Rc<BoxNode>> = Vec::new();
        let mut used = indent;
        let mut trailing = 0.0;
        let mut tall = line_height;
        let mut solid = false;
        for mut chunk in self.chunks(items, width, &atomic) {
            for float in std::mem::take(&mut chunk.floats) {
                let room = lines.edges.1 - lines.edges.0 - (used - trailing);
                if !waiting.is_empty() || (solid && self.float_width(&float, width, height) > room + 0.01) {
                    waiting.push(float);
                    continue;
                }
                let top = lines.contents.height;
                lines.contents.fragments.push(self.float(&float, top, width, height, flow));
                lines.edges = flow.free(top, tall, width);
            }
            let needed = chunk.width - chunk.trailing;
            if !flow.is_empty() {
                let height = self.chunk_height(&chunk);
                if solid && height > tall {
                    lines.edges = flow.free(lines.contents.height, height, width);
                }
                tall = tall.max(height);
            }
            if solid && used + needed > lines.edges.1 - lines.edges.0 + 0.01 {
                lines.finish(std::mem::take(&mut line), false);
                lines.next(&mut waiting, line_height, flow);
                used = 0.0;
                tall = if flow.is_empty() { line_height } else { line_height.max(self.chunk_height(&chunk)) };
                solid = false;
            }
            if !solid && chunk.solid && !flow.is_empty() {
                // Without room for even one word, go below the next float.
                let (top, left, right) = flow.fit(lines.contents.height, [used + needed, tall], width);
                lines.contents.height = top;
                lines.edges = (left, right);
            }
            used += chunk.width;
            trailing = chunk.trailing;
            solid |= chunk.solid;
            let forced = chunk.forced;
            line.push(chunk);
            if forced {
                lines.finish(std::mem::take(&mut line), true);
                lines.next(&mut waiting, line_height, flow);
                (used, trailing, tall) = (0.0, 0.0, line_height);
                solid = false;
            }
        }
        if !line.is_empty() {
            lines.finish(line, true);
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
        let above = metrics.ascent + (height - content) / 2.0;
        Extent { metrics, above, below: height - above }
    }
}

#[derive(Clone, Copy)]
pub struct Extent {
    metrics: FontMetrics,
    pub above: f32,
    pub below: f32,
}

/// Boxes on a line whose baselines are tied to each other. The first group is
/// the line itself; `vertical-align: top` and `bottom` start others.
struct Group {
    align: VerticalAlign,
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
    /// Inline boxes that continue onto the next line.
    open: Vec<OpenBox>,
}

impl Lines<'_> {
    fn advance(&self, piece: &Piece) -> f32 {
        let edge = match piece {
            Piece::Text { shaped, .. } => return shaped.width,
            Piece::Atomic(atomic) => return atomic.width,
            Piece::OutOfFlow(_) => return 0.0,
            Piece::Open { style, start, .. } => left_edge(style, self.width, *start),
            Piece::Close { style, end } => right_edge(style, self.width, *end),
        };
        edge.margin + edge.inset
    }

    /// Puts a box in a group, and works out its place in there.
    fn align(
        &self,
        align: &VerticalAlign,
        parent: Level,
        [above, below]: [f32; 2],
        metrics: FontMetrics,
        style: Option<&ComputedStyle>,
        groups: &mut Vec<Group>,
    ) -> Level {
        let own = parent.shift;
        let shift = match align {
            VerticalAlign::Baseline => own,
            // How much is up to us. These are common choices.
            VerticalAlign::Sub => own + parent.font_size / 5.0 + 1.0,
            VerticalAlign::Super => own - parent.font_size / 3.0 - 1.0,
            VerticalAlign::TextTop => own - parent.metrics.ascent + above,
            VerticalAlign::TextBottom => own + parent.metrics.descent - below,
            VerticalAlign::Middle => own - parent.metrics.x_height / 2.0 + (above - below) / 2.0,
            VerticalAlign::Raise(length) => own - length.resolve(above + below),
            VerticalAlign::Top | VerticalAlign::Bottom => {
                groups.push(Group { align: align.clone(), above, below, baseline: 0.0 });
                let font_size = style.map_or(0.0, |style| style.font_size);
                return Level { group: groups.len() - 1, shift: 0.0, metrics, font_size };
            }
        };
        groups[parent.group].include(shift, above, below);
        let font_size = style.map_or(0.0, |style| style.font_size);
        Level { group: parent.group, shift, metrics, font_size }
    }

    /// Vertical positions for everything on a line, in the order its open
    /// boxes, `Open` pieces and atomic pieces come. Also returns its height.
    /// <https://drafts.csswg.org/css2/visudet.html#line-height>
    fn levels(&self, pieces: &[Piece]) -> (Vec<Group>, Vec<Level>, f32) {
        let Extent { metrics, above, below } = self.strut;
        let mut groups = vec![Group { align: VerticalAlign::Baseline, above, below, baseline: 0.0 }];
        let mut stack = vec![Level { group: 0, shift: 0.0, metrics, font_size: self.block.font_size }];
        let mut levels = Vec::new();
        let enter = |style: &Style, stack: &mut Vec<Level>, groups: &mut Vec<Group>| {
            let Extent { metrics, above, below } = self.layout.extent(style);
            let parent = stack[stack.len() - 1];
            let level =
                self.align(&style.vertical_align, parent, [above, below], metrics, Some(style), groups);
            stack.push(level);
            level
        };
        for open in &self.open {
            levels.push(enter(&open.style, &mut stack, &mut groups));
        }
        for piece in pieces {
            match piece {
                Piece::Open { style, .. } => levels.push(enter(style, &mut stack, &mut groups)),
                Piece::Close { .. } => _ = stack.pop(),
                Piece::Atomic(atomic) => {
                    let extent = [atomic.baseline, atomic.height - atomic.baseline];
                    let parent = stack[stack.len() - 1];
                    levels.push(self.align(&atomic.align, parent, extent, metrics, None, &mut groups));
                }
                Piece::Text { .. } | Piece::OutOfFlow(_) => {}
            }
        }
        // Boxes aligned to the edges only matter if they are taller than the rest.
        let (mut above, mut below) = (groups[0].above, groups[0].below);
        let tallest =
            |align| groups.iter().filter(|g| g.align == align).map(|g| g.above + g.below).fold(0.0, f32::max);
        below = below.max(tallest(VerticalAlign::Top) - above);
        above = above.max(tallest(VerticalAlign::Bottom) - below);
        let height = above + below;
        for group in &mut groups {
            group.baseline = match group.align {
                VerticalAlign::Top => group.above,
                VerticalAlign::Bottom => height - group.below,
                _ => above,
            };
        }
        (groups, levels, height)
    }

    /// Starts another line, after placing the floats that waited for it.
    fn next(&mut self, waiting: &mut Vec<Rc<BoxNode>>, line_height: f32, flow: &mut Flow) {
        let top = self.contents.height;
        for float in waiting.drain(..) {
            let fragment = self.layout.float(&float, top, self.width, self.height, flow);
            self.contents.fragments.push(fragment);
        }
        self.edges = flow.free(top, line_height, self.width);
    }

    /// Places a line. `last` lines are not justified.
    fn finish(&mut self, chunks: Vec<Chunk>, last: bool) {
        let solid = chunks.iter().any(|chunk| chunk.solid);
        let mut pieces = Vec::with_capacity(chunks.iter().map(|chunk| chunk.pieces.len()).sum());
        pieces.extend(chunks.into_iter().flat_map(|chunk| chunk.pieces));
        self.trim_end(&mut pieces);
        if self.block.ellipsis {
            self.truncate(&mut pieces);
        }
        let top = self.contents.height;
        let (groups, levels, height) = self.levels(&pieces);
        let mut levels = levels.into_iter();
        // The first line of a box that is only there to hold others has no height.
        let bottom = if solid { top + height } else { top };

        let (left, right) = self.edges;
        let indent = std::mem::take(&mut self.indent);
        let used: f32 = indent + pieces.iter().map(|piece| self.advance(piece)).sum::<f32>();
        let spare = (right - left - used).max(0.0);
        let start = left + indent;
        let mut x = start;
        let mut gap = 0.0;
        match self.block.text_align {
            TextAlign::Start => {}
            TextAlign::Center => x += spare / 2.0,
            TextAlign::End => x += spare,
            TextAlign::Justify if last => {}
            TextAlign::Justify => {
                let gaps = pieces.iter().filter(|piece| ends_in_space(piece)).count();
                gap = if gaps > 0 { spare / gaps as f32 } else { 0.0 };
            }
        }

        // Everything is placed relative to the block first. Boxes make their
        // children relative to themselves when they close.
        let mut fragments: Vec<Fragment> = Vec::with_capacity(pieces.len());
        let mut open = std::mem::take(&mut self.open);
        for open in &mut open {
            let baseline = levels.next().map_or(0.0, |l| top + groups[l.group].baseline + l.shift);
            (open.first, open.start, open.baseline) = (false, x, baseline);
        }
        let own_baseline = top + groups[0].baseline;
        for piece in pieces {
            let baseline = open.last().map_or(own_baseline, |open| open.baseline);
            let gap = if ends_in_space(&piece) { gap } else { 0.0 };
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
                Piece::Text { shaped, node, style, .. } => {
                    let metrics = if Rc::ptr_eq(&own, &style) {
                        metrics
                    } else {
                        self.layout.shaper.metrics(&style.font())
                    };
                    let width = shaped.width;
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
                        content: FragmentContent::Text { shaped, metrics },
                        children: Vec::new(),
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
                Piece::OutOfFlow(node) => {
                    // A block would have started a line of its own.
                    let (x, y) = match node.style.was_inline {
                        true => (x, top),
                        false if x > start => (0.0, bottom),
                        false => (0.0, top),
                    };
                    let width = if node.style.was_inline { 0.0 } else { self.width };
                    siblings.push(placeholder(&node, Rect { x, y, width, height: 0.0 }, [0.0; 2]));
                }
                Piece::Open { node, style, start } => {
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
                Piece::Close { style, end } => {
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
        self.open = open;

        self.contents.fragments.append(&mut fragments);
        self.contents.height = bottom;
        if solid {
            self.contents.first_baseline.get_or_insert(own_baseline);
            self.contents.last_baseline = Some(own_baseline);
        }
    }

    /// Replaces the end of a line that is too long with an ellipsis:
    /// <https://drafts.csswg.org/css-overflow/#text-overflow>
    fn truncate(&self, pieces: &mut Vec<Piece>) {
        let shaper = self.layout.shaper;
        let width = self.edges.1 - self.edges.0;
        let mut used = self.indent;
        if used + pieces.iter().map(|piece| self.advance(piece)).sum::<f32>() <= width + 0.01 {
            return;
        }
        let ellipsis = shaper.shape(&self.block.font(), "…");
        let limit = width - ellipsis.width;
        // The first letter or box stays, however little room there is.
        let mut first = true;
        let mut cut = pieces.len();
        for (index, piece) in pieces.iter_mut().enumerate() {
            let end = used + self.advance(piece);
            match piece {
                Piece::Text { text, shaped, style, .. } if end > limit => {
                    let request = style.font();
                    let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
                    let fit =
                        ends.partition_point(|at| used + shaper.shape(&request, &text[..*at]).width <= limit);
                    let fit = fit.saturating_sub(1).max(usize::from(first));
                    text.truncate(ends.get(fit).copied().unwrap_or(text.len()));
                    *shaped = shaper.shape(&request, text);
                    cut = index + 1;
                    break;
                }
                Piece::Atomic(_) if end > limit => {
                    cut = index + usize::from(first);
                    break;
                }
                Piece::Text { text, .. } => first &= text.is_empty(),
                Piece::Atomic(_) => first = false,
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow(_) => {}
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
            Piece::Close { .. } | Piece::OutOfFlow(_) => true,
            _ => false,
        });
        pieces.push(Piece::Text {
            text: "…".to_owned(),
            shaped: ellipsis,
            node: None,
            style: self.block.clone(),
        });
        pieces.extend(ends);
    }

    /// Removes the spaces at the end of a line, so that alignment and
    /// underlines ignore them.
    fn trim_end(&self, pieces: &mut [Piece]) {
        for piece in pieces.iter_mut().rev() {
            match piece {
                Piece::Text { text, shaped, style, .. } => {
                    if style.white_space.collapses_spaces() && text.ends_with(' ') {
                        text.truncate(text.trim_end_matches(' ').len());
                        *shaped = self.layout.shaper.shape(&style.font(), text);
                    }
                    return;
                }
                Piece::Atomic(_) => return,
                Piece::Open { .. } | Piece::Close { .. } | Piece::OutOfFlow(_) => {}
            }
        }
    }

    /// Makes the fragment of an inline box, or of its part on one line, now
    /// that its end is known.
    fn close(&self, open: &mut OpenBox, end: f32, last: bool) -> Fragment {
        let style = &open.style;
        let above = open.metrics.ascent + style.padding.top.resolve(self.width) + style.border_width.top;
        let below =
            open.metrics.descent + style.padding.bottom.resolve(self.width) + style.border_width.bottom;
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
            content: FragmentContent::Box,
            children,
        };
        fragment.shift(relative_offset(style, self.width, self.height));
        fragment
    }
}

/// Whether a word is followed by a space that can grow to justify the line.
fn ends_in_space(piece: &Piece) -> bool {
    matches!(piece, Piece::Text { text, style, .. } if style.white_space.collapses_spaces() && text.ends_with(' '))
}
