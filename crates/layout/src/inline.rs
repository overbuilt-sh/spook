//! Inline formatting: <https://drafts.csswg.org/css2/visuren.html#inline-formatting>
//!
//! Inline content becomes one string. Its line break opportunities cut it into
//! chunks that cannot be split, and lines are filled with whole chunks.

use crate::block::{Contents, Intrinsic, Layout};
use crate::boxes::{BoxNode, InlineItem};
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Edges, LineHeight, TextAlign, VerticalAlign};
use spook_dom::NodeId;
use spook_text::{FontMetrics, FontRequest, ShapedText};
use std::ops::Range;
use std::rc::Rc;
use unicode_linebreak::{BreakOpportunity, linebreaks};

/// Stands in for an inline-block in the text given to the line breaker.
const OBJECT_REPLACEMENT: char = '\u{fffc}';

pub fn font_request(style: &ComputedStyle) -> FontRequest {
    FontRequest {
        families: style.font_family.clone(),
        weight: style.font_weight,
        style: style.font_style,
        size: style.font_size,
    }
}

type Style = Rc<ComputedStyle>;

enum Event<'a> {
    Text { range: Range<usize>, node: Option<NodeId>, style: Style },
    Open { node: NodeId, style: Style },
    Close,
    Atomic { node: &'a BoxNode, end: usize },
}

/// Something on a line. `Open` and `Close` mark the edges of inline boxes.
enum Piece {
    Text { text: String, shaped: Rc<ShapedText>, node: Option<NodeId>, style: Style },
    Open { node: NodeId, style: Style },
    Close { style: Style },
    Atomic(Atomic),
}

struct Atomic {
    width: f32,
    /// Extent of the margin box around the baseline.
    ascent: f32,
    descent: f32,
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
}

struct OpenBox {
    node: NodeId,
    style: Style,
    /// Its fragment in the current line, reserved so it paints under its text.
    index: usize,
    start: f32,
    /// Whether this line holds the box's left edge.
    first: bool,
}

/// Horizontal margin, border and padding at the start or end of an inline box.
struct InlineEdge {
    margin: f32,
    inset: f32,
}

fn left_edge(style: &ComputedStyle, basis: f32) -> InlineEdge {
    InlineEdge {
        margin: style.margin.left.resolve(basis).unwrap_or(0.0),
        inset: style.border_width.left + style.padding.left.resolve(basis),
    }
}

fn right_edge(style: &ComputedStyle, basis: f32) -> InlineEdge {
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
            InlineItem::Open { node, style } => {
                events.push(Event::Open { node: *node, style: style.clone() });
            }
            InlineItem::Close => events.push(Event::Close),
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
        if text.is_empty() {
            return Vec::new();
        }
        let mut breaks = linebreaks(&text).peekable();
        let mut chunks = Vec::new();
        let mut chunk = Chunk::default();
        // A break was reached. It takes effect before the next piece, except
        // that the end of an inline box stays with the text it encloses.
        let mut broken = false;
        let mut open: Vec<Style> = Vec::new();
        for event in events {
            if broken && !matches!(event, Event::Close) {
                chunks.push(std::mem::take(&mut chunk));
                broken = false;
            }
            match event {
                Event::Text { range, node, style } => {
                    let request = font_request(&style);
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
                        chunk.trailing = if trimmed.len() < content.len() {
                            shaped.width - self.shaper.shape(&request, trimmed).width
                        } else {
                            0.0
                        };
                        chunk.pieces.push(Piece::Text {
                            text: content.to_owned(),
                            shaped,
                            node,
                            style: style.clone(),
                        });
                        chunk.forced |= forced;
                        broken = forced || (next.is_some() && style.white_space.wraps());
                        start = end;
                    }
                }
                Event::Open { node, style } => {
                    let edge = left_edge(&style, basis);
                    chunk.width += edge.margin + edge.inset;
                    open.push(style.clone());
                    chunk.pieces.push(Piece::Open { node, style });
                }
                Event::Close => {
                    let Some(style) = open.pop() else { continue };
                    let edge = right_edge(&style, basis);
                    if edge.margin + edge.inset != 0.0 {
                        chunk.trailing = 0.0;
                    }
                    chunk.width += edge.margin + edge.inset;
                    chunk.pieces.push(Piece::Close { style });
                }
                Event::Atomic { node, end } => {
                    let atomic = atomic(node);
                    chunk.width += atomic.width;
                    chunk.trailing = 0.0;
                    chunk.pieces.push(Piece::Atomic(atomic));
                    while breaks.next_if(|(at, _)| *at < end).is_some() {}
                    broken = breaks.peek().is_some_and(|(at, _)| *at == end);
                }
            }
        }
        chunks.push(chunk);
        chunks
    }

    /// The width of the longest line if lines only end where they must, or
    /// wherever they can.
    pub fn intrinsic_inline(&self, items: &[InlineItem], intrinsic: Intrinsic) -> f32 {
        let measure = |node: &BoxNode| Atomic {
            width: self.outer_intrinsic(node, intrinsic),
            ascent: 0.0,
            descent: 0.0,
            fragment: None,
        };
        let (mut widest, mut line, mut trailing) = (0.0f32, 0.0, 0.0);
        for chunk in self.chunks(items, 0.0, &measure) {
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

    pub fn inline(&self, items: &[InlineItem], width: f32, block: &Style) -> Contents {
        let atomic = |node: &BoxNode| {
            let mut laid = self.inline_block(node, width);
            let margin = laid.margin;
            laid.fragment.rect.x = margin.left;
            laid.fragment.rect.y = margin.top;
            let height = margin.top + laid.fragment.rect.height + margin.bottom;
            let ascent = match node.style.vertical_align {
                VerticalAlign::Baseline => laid.last_baseline.map_or(height, |b| margin.top + b),
                // Centered on the middle of a lowercase letter, taken as half an em tall.
                VerticalAlign::Middle => height / 2.0 + block.font_size / 4.0,
            };
            Atomic {
                width: margin.left + laid.fragment.rect.width + margin.right,
                ascent,
                descent: height - ascent,
                fragment: Some(laid.fragment),
            }
        };
        let mut lines = Lines { layout: self, block, width, contents: Contents::default(), open: Vec::new() };
        let mut line: Vec<Chunk> = Vec::new();
        let mut used = 0.0;
        for chunk in self.chunks(items, width, &atomic) {
            if !line.is_empty() && used + chunk.width - chunk.trailing > width + 0.01 {
                lines.finish(std::mem::take(&mut line));
                used = 0.0;
            }
            used += chunk.width;
            let forced = chunk.forced;
            line.push(chunk);
            if forced {
                lines.finish(std::mem::take(&mut line));
                used = 0.0;
            }
        }
        if !line.is_empty() {
            lines.finish(line);
        }
        lines.contents
    }
}

/// Places finished lines one below the other.
struct Lines<'a> {
    layout: &'a Layout<'a>,
    block: &'a Style,
    width: f32,
    contents: Contents,
    /// Inline boxes that continue onto the next line.
    open: Vec<OpenBox>,
}

impl Lines<'_> {
    /// Font metrics, and how far a line holding this text extends above and
    /// below the baseline once `line-height` is applied.
    fn extent(&self, style: &ComputedStyle) -> (FontMetrics, f32, f32) {
        let metrics = self.layout.shaper.metrics(&font_request(style));
        let content = metrics.ascent + metrics.descent;
        let height = match style.line_height {
            LineHeight::Normal => content + metrics.line_gap,
            LineHeight::Number(n) => n * style.font_size,
            LineHeight::Px(px) => px,
        };
        let above = metrics.ascent + (height - content) / 2.0;
        (metrics, above, height - above)
    }

    fn finish(&mut self, chunks: Vec<Chunk>) {
        let mut pieces: Vec<Piece> = chunks.into_iter().flat_map(|c| c.pieces).collect();
        self.trim_end(&mut pieces);
        if self.block.ellipsis {
            self.truncate(&mut pieces);
        }

        // The block's own font sets a minimum height for every line.
        let (_, mut above, mut below) = self.extent(self.block);
        for piece in &pieces {
            let (a, b) = match piece {
                Piece::Text { style, .. } => {
                    let (_, a, b) = self.extent(style);
                    (a, b)
                }
                Piece::Atomic(atomic) => (atomic.ascent, atomic.descent),
                Piece::Open { .. } | Piece::Close { .. } => continue,
            };
            above = above.max(a);
            below = below.max(b);
        }
        let top = self.contents.height;
        let baseline = top + above;

        let mut fragments: Vec<Fragment> = Vec::new();
        let mut x = 0.0;
        for index in 0..self.open.len() {
            self.open[index].index = fragments.len();
            self.open[index].start = 0.0;
            self.open[index].first = false;
            let (node, style) = (self.open[index].node, self.open[index].style.clone());
            fragments.push(self.placeholder(node, &style));
        }
        for piece in pieces {
            match piece {
                Piece::Text { shaped, node, style, .. } => {
                    let (metrics, ..) = self.extent(&style);
                    let width = shaped.width;
                    fragments.push(Fragment {
                        node,
                        style,
                        rect: Rect {
                            x,
                            y: baseline - metrics.ascent,
                            width,
                            height: metrics.ascent + metrics.descent,
                        },
                        border: Edges::default(),
                        ends: [true; 2],
                        content: FragmentContent::Text { shaped, metrics },
                        children: Vec::new(),
                    });
                    x += width;
                }
                Piece::Atomic(atomic) => {
                    if let Some(mut fragment) = atomic.fragment {
                        fragment.rect = fragment.rect.translate(x, baseline - atomic.ascent);
                        fragments.push(fragment);
                    }
                    x += atomic.width;
                }
                Piece::Open { node, style } => {
                    let edge = left_edge(&style, self.width);
                    x += edge.margin;
                    let index = fragments.len();
                    fragments.push(self.placeholder(node, &style));
                    self.open.push(OpenBox { node, style, index, start: x, first: true });
                    x += edge.inset;
                }
                Piece::Close { style } => {
                    let edge = right_edge(&style, self.width);
                    x += edge.inset;
                    if let Some(open) = self.open.pop() {
                        self.close(&open, x, baseline, true, &mut fragments);
                    }
                    x += edge.margin;
                }
            }
        }
        for open in &self.open {
            self.close(open, x, baseline, false, &mut fragments);
        }

        let spare = (self.width - x).max(0.0);
        let shift = match self.block.text_align {
            TextAlign::Start => 0.0,
            TextAlign::Center => spare / 2.0,
            TextAlign::End => spare,
        };
        for fragment in &mut fragments {
            fragment.rect.x += shift;
        }
        self.contents.fragments.append(&mut fragments);
        self.contents.height = top + above + below;
        self.contents.first_baseline.get_or_insert(baseline);
        self.contents.last_baseline = Some(baseline);
    }

    /// Replaces the end of a line that is too long with an ellipsis:
    /// <https://drafts.csswg.org/css-overflow/#text-overflow>
    fn truncate(&self, pieces: &mut Vec<Piece>) {
        let shaper = self.layout.shaper;
        let advance = |piece: &Piece| match piece {
            Piece::Text { shaped, .. } => shaped.width,
            Piece::Atomic(atomic) => atomic.width,
            Piece::Open { style, .. } => {
                let edge = left_edge(style, self.width);
                edge.margin + edge.inset
            }
            Piece::Close { style } => {
                let edge = right_edge(style, self.width);
                edge.margin + edge.inset
            }
        };
        if pieces.iter().map(advance).sum::<f32>() <= self.width + 0.01 {
            return;
        }
        let ellipsis = shaper.shape(&font_request(self.block), "…");
        let limit = self.width - ellipsis.width;
        let mut used = 0.0;
        // The first letter or box stays, however little room there is.
        let mut first = true;
        let mut cut = pieces.len();
        for (index, piece) in pieces.iter_mut().enumerate() {
            let end = used + advance(piece);
            match piece {
                Piece::Text { text, shaped, style, .. } if end > limit => {
                    let request = font_request(style);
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
                Piece::Open { .. } | Piece::Close { .. } => {}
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
            Piece::Close { .. } => true,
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
                        *shaped = self.layout.shaper.shape(&font_request(style), text.trim_end_matches(' '));
                    }
                    return;
                }
                Piece::Atomic(_) => return,
                Piece::Open { .. } | Piece::Close { .. } => {}
            }
        }
    }

    fn placeholder(&self, node: NodeId, style: &Style) -> Fragment {
        Fragment {
            node: Some(node),
            style: style.clone(),
            rect: Rect::default(),
            border: Edges::default(),
            ends: [true; 2],
            content: FragmentContent::Box,
            children: Vec::new(),
        }
    }

    /// Gives an inline box's fragment its size, now that its end is known.
    fn close(&self, open: &OpenBox, end: f32, baseline: f32, last: bool, fragments: &mut [Fragment]) {
        let style = &open.style;
        let metrics = self.layout.shaper.metrics(&font_request(style));
        let above = metrics.ascent + style.padding.top.resolve(self.width) + style.border_width.top;
        let below = metrics.descent + style.padding.bottom.resolve(self.width) + style.border_width.bottom;
        let fragment = &mut fragments[open.index];
        fragment.rect = Rect {
            x: open.start,
            y: baseline - above,
            width: (end - open.start).max(0.0),
            height: above + below,
        };
        fragment.ends = [open.first, last];
        fragment.border = Edges {
            left: if open.first { style.border_width.left } else { 0.0 },
            right: if last { style.border_width.right } else { 0.0 },
            ..style.border_width
        };
    }
}
