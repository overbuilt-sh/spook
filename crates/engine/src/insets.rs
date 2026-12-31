//! Where the lines on text start and end if `text-decoration-inset` moves that:
//! <https://drafts.csswg.org/css-text-decor-4/#text-decoration-inset-property>
//!
//! That depends on all lines of text of the box that has the decoration, so it
//! is only known once everything is laid out.
//!
//! Known gap: the lines on text in SVG do not move.

use spook_css::decoration::{Inset, Lines};
use spook_css::{ComputedStyle, Display, WritingMode};
use spook_dom::NodeId;
use spook_layout::{Fragment, FragmentContent};
use std::collections::HashMap;

/// From where to where a decoration goes on a text, from the text's start. It
/// is told by the address of the text, and which of its decorations it is.
pub type Spans = HashMap<(*const Fragment, usize), [f32; 2]>;

/// A text on a line.
struct Piece {
    text: *const Fragment,
    from: f32,
    to: f32,
}

/// Text whose lines share a start and an end. A box that is not on a line hands
/// its decoration to each block of text in it, which all have their own. Blocks
/// that go on in the next column are told by their element.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Group {
    owner: NodeId,
    index: usize,
    block: Option<Result<NodeId, *const Fragment>>,
}

/// What a box has on one line of text.
struct Line {
    /// The block around it, and where the line is in there.
    key: (*const Fragment, u32),
    pieces: Vec<Piece>,
    /// The parts of the box itself, if it is an inline one.
    boxes: Vec<(*const Fragment, f32)>,
}

/// A box with a decoration whose ends are moved.
struct Decorated<'a> {
    style: &'a ComputedStyle,
    lines: Vec<Line>,
}

/// The box that a decoration is from.
#[derive(Clone, Copy)]
struct Owner {
    node: NodeId,
    /// The part around the text, if it is on a line.
    part: Option<(*const Fragment, f32)>,
}

#[derive(Default)]
struct Walk<'a> {
    found: HashMap<Group, Decorated<'a>>,
    owners: Vec<Option<(Owner, &'a ComputedStyle)>>,
}

pub fn spans(root: &Fragment) -> Spans {
    let mut walk = Walk::default();
    walk.enter(root, [0.0; 2], root);
    let mut spans = Spans::new();
    for (group, decorated) in &walk.found {
        decorated.place(group.index, &mut spans);
    }
    spans
}

impl<'a> Walk<'a> {
    /// `block` is the innermost box around it that is not on a line.
    fn enter(&mut self, fragment: &'a Fragment, [x, y]: [f32; 2], block: &'a Fragment) {
        let rect = fragment.rect.translate(x, y);
        let style = &*fragment.style;
        // Where it is along its line.
        let (from, length) = match style.writing {
            WritingMode::HorizontalTb => (rect.x, rect.width),
            WritingMode::SidewaysLr => (-rect.y - rect.height, rect.height),
            _ => (rect.y, rect.height),
        };
        let count = style.decorations.as_ref().map_or(0, |list| list.len());
        if let FragmentContent::Text { lines, text, .. } = &fragment.content {
            // Nothing is left of spaces at the end of a line.
            let Some(lines) = lines.as_ref().filter(|_| !text.is_empty()) else { return };
            let all = lines.below.iter().chain(&lines.overlines).chain(&lines.above);
            let mut known = None;
            for index in all.filter_map(|line| line.inset) {
                if known.replace(index) == Some(index) {
                    continue;
                }
                let Some((owner, own)) = self.owners.get(index).copied().flatten() else { continue };
                let around = block.node.ok_or(std::ptr::from_ref(block));
                let group = Group { owner: owner.node, index, block: owner.part.is_none().then_some(around) };
                let found = self.found.entry(group);
                let found = found.or_insert_with(|| Decorated { style: own, lines: Vec::new() });
                let key = (std::ptr::from_ref(block), lines.line.to_bits());
                let at = found.lines.iter().rposition(|line| line.key == key).unwrap_or_else(|| {
                    found.lines.push(Line { key, pieces: Vec::new(), boxes: Vec::new() });
                    found.lines.len() - 1
                });
                let line = &mut found.lines[at];
                // Each decoration can have several lines.
                if line.pieces.last().is_none_or(|last| !std::ptr::eq(last.text, fragment)) {
                    line.pieces.push(Piece { text: fragment, from, to: from + length });
                }
                if let Some(part) = owner.part.filter(|part| !line.boxes.contains(part)) {
                    line.boxes.push(part);
                }
            }
            return;
        }
        let is_inline = style.display == Display::Inline;
        let before = self.owners.clone();
        let has_lines = style.decoration.as_ref().is_some_and(|own| own.lines != Lines::default());
        let own = fragment.node.filter(|_| has_lines && count > 0);
        self.owners.resize(count - usize::from(own.is_some()), None);
        if let Some(node) = own {
            let part = is_inline.then_some((std::ptr::from_ref(fragment), length));
            self.owners.push(Some((Owner { node, part }, style)));
        }
        let block = if is_inline { block } else { fragment };
        for child in &fragment.children {
            self.enter(child, [rect.x, rect.y], block);
        }
        self.owners = before;
    }
}

impl Line {
    fn ends(&self) -> [f32; 2] {
        let ends = |[from, to]: [f32; 2], piece: &Piece| [from.min(piece.from), to.max(piece.to)];
        self.pieces.iter().fold([f32::INFINITY, f32::NEG_INFINITY], ends)
    }

    fn length(&self) -> f32 {
        let [from, to] = self.ends();
        if self.boxes.is_empty() { to - from } else { self.boxes.iter().map(|part| part.1).sum() }
    }
}

impl Decorated<'_> {
    /// How far the start and the end move in if the box is this long.
    fn amounts(&self, length: f32) -> [f32; 2] {
        match self.style.decoration.as_ref().map(|own| &own.inset) {
            Some(Inset::By(ends)) => ends.each_ref().map(|end| end.resolve(length)),
            Some(Inset::Auto) => [(self.style.font_size / 20.0).max(1.0); 2],
            None => [0.0; 2],
        }
    }

    fn place(&self, index: usize, spans: &mut Spans) {
        let lengths: Vec<f32> = self.lines.iter().map(Line::length).collect();
        let mut trims = vec![[0.0; 2]; lengths.len()];
        if self.style.breaks.clones {
            for (trim, length) in trims.iter_mut().zip(&lengths) {
                *trim = self.amounts(*length);
            }
        } else {
            let [start, end] = self.amounts(lengths.iter().sum());
            let last = lengths.len() - 1;
            // What is longer than a line goes on in the next one.
            let mut rest = start;
            for at in 0..=last {
                trims[at][0] = if at < last { rest.min(lengths[at]) } else { rest };
                rest = (rest - lengths[at]).max(0.0);
                if rest <= 0.0 {
                    break;
                }
            }
            let mut rest = end;
            for at in (0..=last).rev() {
                trims[at][1] = if at > 0 { rest.min(lengths[at]) } else { rest };
                rest = (rest - lengths[at]).max(0.0);
                if rest <= 0.0 {
                    break;
                }
            }
        }
        for (line, [mut left, mut right]) in self.lines.iter().zip(trims) {
            if self.style.rtl {
                std::mem::swap(&mut left, &mut right);
            }
            let [first, last] = line.ends();
            let [start, end] = [first + left, last - right];
            // Places come from sums that can differ in the last bits.
            const NEAR: f32 = 0.01;
            for piece in &line.pieces {
                let from = if piece.from <= first + NEAR { start } else { piece.from.max(start) };
                let to = if piece.to >= last - NEAR { end } else { piece.to.min(end) };
                spans.insert((piece.text, index), [from - piece.from, to - piece.from]);
            }
        }
    }
}
