//! Text that runs from right to left, on lines and in boxes:
//! <https://drafts.csswg.org/css-writing-modes/#inline-alignment>

use super::{Event, Lines, OpenBox, Piece, Style};
use crate::bidi::{self, Unit};
use icu_properties::props::BidiClass as Class;
use spook_css::{ComputedStyle, UnicodeBidi};
use spook_dom::NodeId;

/// The levels of everything in a text: odd ones run from right to left.
pub struct Order {
    levels: Vec<u8>,
    /// Those of the paragraph around each place.
    bases: Vec<u8>,
    /// Those of the start and the end of each box, in the order of the events,
    /// where they keep apart what is around them.
    edges: Vec<Option<u8>>,
}

impl Order {
    /// `None` if all of it runs from left to right.
    #[inline(never)]
    pub fn new(text: &str, events: &[Event], block: &ComputedStyle) -> Option<Box<Self>> {
        let has_rtl_box = || {
            events.iter().any(|event| {
                matches!(event, Event::Open { style, .. } if style.rtl && style.unicode_bidi != UnicodeBidi::Normal)
            })
        };
        if !block.rtl && !bidi::is_mixed(text) && !has_rtl_box() {
            return None;
        }
        let base = (block.unicode_bidi != UnicodeBidi::Plaintext).then_some(block.rtl);
        let mut order = Self { levels: vec![0; text.len()], bases: vec![0; text.len()], edges: Vec::new() };
        // The control characters of the boxes around.
        let mut open: Vec<Controls> = Vec::new();
        open.push(match block.unicode_bidi {
            UnicodeBidi::Override | UnicodeBidi::IsolateOverride => {
                controls(UnicodeBidi::Override, block.rtl)
            }
            _ => Controls::default(),
        });
        let mut paragraph = Paragraph { base, last: block.rtl, units: Vec::new(), places: Vec::new() };
        paragraph.add(open[0][0], None);
        for event in events {
            let range = match event {
                Event::Text { range, .. } => range.clone(),
                Event::Atomic { end, .. } => end - super::OBJECT_REPLACEMENT.len_utf8()..*end,
                Event::Open { style, .. } => {
                    let controls = controls(style.unicode_bidi, style.rtl);
                    paragraph.add(controls[0], Some(order.edges.len()));
                    order.edges.push(None);
                    open.push(controls);
                    continue;
                }
                Event::Close { .. } => {
                    if open.len() > 1 {
                        let controls = open.pop().unwrap_or_default();
                        paragraph.add(controls[1], Some(order.edges.len()));
                    }
                    order.edges.push(None);
                    continue;
                }
                Event::OutOfFlow(_) | Event::Float(_) | Event::Clear(_) => continue,
            };
            for (at, c) in text[range.clone()].char_indices() {
                let unit = Unit::new(c);
                paragraph.places.push(Place::Text(range.start + at, c.len_utf8()));
                paragraph.units.push(unit);
                if unit.class == Class::ParagraphSeparator {
                    paragraph.finish(&mut order);
                    // Boxes go on in the next one.
                    open.iter().for_each(|controls| paragraph.add(controls[0], None));
                }
            }
        }
        paragraph.finish(&mut order);
        Some(Box::new(order))
    }

    pub fn level(&self, at: usize) -> u8 {
        self.levels.get(at).copied().unwrap_or(0)
    }

    /// The level of the start or the end of a box, counting all of them.
    pub fn edge(&self, index: usize) -> Option<u8> {
        self.edges.get(index).copied().flatten()
    }

    pub fn base(&self, at: usize) -> u8 {
        self.bases.get(at).copied().unwrap_or(0)
    }
}

/// What is before and after a box.
type Controls = [[Option<Class>; 2]; 2];

fn controls(bidi: UnicodeBidi, rtl: bool) -> Controls {
    let either = |on_left, on_right| Some(if rtl { on_right } else { on_left });
    let embed = either(Class::LeftToRightEmbedding, Class::RightToLeftEmbedding);
    let isolate = either(Class::LeftToRightIsolate, Class::RightToLeftIsolate);
    let force = either(Class::LeftToRightOverride, Class::RightToLeftOverride);
    let (pop, end) = (Some(Class::PopDirectionalFormat), Some(Class::PopDirectionalIsolate));
    match bidi {
        UnicodeBidi::Normal => Controls::default(),
        UnicodeBidi::Embed => [[embed, None], [pop, None]],
        UnicodeBidi::Isolate => [[isolate, None], [end, None]],
        UnicodeBidi::Override => [[force, None], [pop, None]],
        UnicodeBidi::IsolateOverride => [[isolate, force], [pop, end]],
        UnicodeBidi::Plaintext => [[Some(Class::FirstStrongIsolate), None], [end, None]],
    }
}

/// Where a character is from.
enum Place {
    /// Where it is in the text, and how long.
    Text(usize, usize),
    /// It is one end of a box.
    Edge(usize),
    Nowhere,
}

struct Paragraph {
    /// `None` if the text decides.
    base: Option<bool>,
    /// The direction of the last one, for lines without any letters.
    last: bool,
    units: Vec<Unit>,
    places: Vec<Place>,
}

impl Paragraph {
    fn add(&mut self, controls: [Option<Class>; 2], edge: Option<usize>) {
        for class in controls.into_iter().flatten() {
            self.units.push(Unit::control(class));
            let isolates = bidi::opens_isolate(class) || class == Class::PopDirectionalIsolate;
            self.places.push(edge.filter(|_| isolates).map_or(Place::Nowhere, Place::Edge));
        }
    }

    fn finish(&mut self, order: &mut Order) {
        if self.units.is_empty() {
            return;
        }
        // Text without any letters is put in order from left to right, also on
        // a line that goes along with the one before:
        // <https://drafts.csswg.org/css-text/#bidi-linebox>
        let found = self.base.or_else(|| bidi::first_direction(&self.units));
        let (_, levels) = bidi::levels(&self.units, Some(found.unwrap_or(false)), false);
        self.last = found.unwrap_or(self.last);
        let base = u8::from(self.last);
        for (place, level) in self.places.iter().zip(levels) {
            match place {
                Place::Text(at, length) => {
                    order.levels[*at..at + length].fill(level);
                    order.bases[*at..at + length].fill(base);
                }
                Place::Edge(index) => order.edges[*index] = Some(level),
                Place::Nowhere => {}
            }
        }
        self.units.clear();
        self.places.clear();
    }
}

/// An inline box on a line.
struct Boxed {
    node: NodeId,
    style: Style,
    parent: Option<usize>,
    /// Whether it starts and ends on this line.
    starts: bool,
    ends: bool,
    /// The first thing in it, in the order of the text.
    first: Option<usize>,
    /// The first and the last place where it is seen.
    seen: [usize; 2],
}

/// Something that is moved as a whole. Without a piece it is what an empty box
/// has in it.
struct Leaf {
    piece: Option<Piece>,
    gap: f32,
    level: u8,
    parent: Option<usize>,
}

impl Lines<'_> {
    /// Whether anything on a line runs from right to left.
    pub fn is_mixed(&self, pieces: &[Piece], base: u8) -> bool {
        let is_rtl = |piece: &Piece| match piece {
            Piece::Text { level, .. } => *level > 0,
            Piece::Atomic(atomic) => atomic.level > 0,
            Piece::Open { style, .. } => style.rtl,
            Piece::Close { .. } | Piece::OutOfFlow { .. } => false,
        };
        base > 0 || self.block.rtl || pieces.iter().any(is_rtl) || self.open.iter().any(|open| open.style.rtl)
    }

    /// Puts a line in the order in which it is seen. `gaps` is the extra space
    /// after each piece. Boxes may end up in several parts, whose flags then
    /// say which of them have the left and the right edge. Also returns the
    /// boxes that go on in the next line.
    pub fn reorder(
        &mut self,
        pieces: Vec<Piece>,
        gaps: &[f32],
        base: u8,
    ) -> (Vec<Piece>, Vec<f32>, Vec<OpenBox>) {
        let mut boxes: Vec<Boxed> = Vec::new();
        let mut leaves: Vec<Leaf> = Vec::with_capacity(pieces.len());
        let mut current: Option<usize> = None;
        for open in std::mem::take(&mut self.open) {
            boxes.push(Boxed::new(open.node, open.style, current, false));
            current = Some(boxes.len() - 1);
        }
        for (piece, gap) in pieces.into_iter().zip(gaps) {
            match piece {
                Piece::Open { node, style, start, level } => {
                    add_edge(&mut leaves, &mut boxes, level, current);
                    boxes.push(Boxed::new(node, style, current, start));
                    current = Some(boxes.len() - 1);
                }
                Piece::Close { end, level, .. } => {
                    let Some(index) = current else { continue };
                    if boxes[index].first.is_none() {
                        add(&mut leaves, &mut boxes, None, 0.0, current, base);
                    }
                    boxes[index].ends = end;
                    current = boxes[index].parent;
                    add_edge(&mut leaves, &mut boxes, level, current);
                }
                piece => add(&mut leaves, &mut boxes, Some(piece), *gap, current, base),
            }
        }
        // At the end of the line, these are where more text would start.
        let is_aside = |leaf: &&mut Leaf| matches!(leaf.piece, None | Some(Piece::OutOfFlow { .. }));
        leaves.iter_mut().rev().take_while(is_aside).for_each(|leaf| leaf.level = base);
        // What is still open goes on.
        let mut going_on = Vec::new();
        if current.is_some_and(|index| boxes[index].first.is_none()) {
            add(&mut leaves, &mut boxes, None, 0.0, current, base);
        }
        while let Some(index) = current {
            let Boxed { node, style, parent, .. } = &boxes[index];
            going_on.push(OpenBox {
                node: *node,
                style: style.clone(),
                metrics: self.layout.extent(style).metrics,
                first: false,
                start: 0.0,
                baseline: 0.0,
                children: Vec::new(),
            });
            current = *parent;
        }
        going_on.reverse();

        let order = bidi::visual_order(&leaves.iter().map(|leaf| leaf.level).collect::<Vec<_>>());
        for (place, leaf) in order.iter().enumerate() {
            let mut next = leaves[*leaf].parent;
            while let Some(index) = next {
                boxes[index].seen = [boxes[index].seen[0].min(place), place];
                next = boxes[index].parent;
            }
        }
        let mut out = Placed { pieces: Vec::new(), gaps: Vec::new(), stack: Vec::new() };
        let mut is_open = vec![false; boxes.len()];
        for (place, leaf) in order.into_iter().enumerate() {
            let Leaf { piece, gap, parent, .. } = &mut leaves[leaf];
            // From the box around this up to one that is open already.
            let mut path = Vec::new();
            let mut next = *parent;
            while let Some(index) = next.filter(|index| !is_open[*index]) {
                path.push(index);
                next = boxes[index].parent;
            }
            while out.stack.last().is_some_and(|(index, ..)| Some(*index) != next) {
                out.close(&boxes, place, &mut is_open);
            }
            for index in path.into_iter().rev() {
                let Boxed { node, style, .. } = &boxes[index];
                out.stack.push((index, out.pieces.len(), place));
                is_open[index] = true;
                out.pieces.push(Piece::Open { node: *node, style: style.clone(), start: false, level: None });
                out.gaps.push(0.0);
            }
            if let Some(piece) = piece.take() {
                out.pieces.push(piece);
                out.gaps.push(*gap);
            }
        }
        while !out.stack.is_empty() {
            out.close(&boxes, leaves.len(), &mut is_open);
        }
        (out.pieces, out.gaps, going_on)
    }
}

impl Boxed {
    fn new(node: NodeId, style: Style, parent: Option<usize>, starts: bool) -> Self {
        Self { node, style, parent, starts, ends: false, first: None, seen: [usize::MAX, 0] }
    }
}

fn add(
    leaves: &mut Vec<Leaf>,
    boxes: &mut [Boxed],
    piece: Option<Piece>,
    gap: f32,
    parent: Option<usize>,
    base: u8,
) {
    // What has no direction stays with what is before it.
    let level = match &piece {
        Some(Piece::Text { level, .. }) => *level,
        Some(Piece::Atomic(atomic)) => atomic.level,
        _ => leaves.last().map_or(base, |leaf| leaf.level),
    };
    push(leaves, boxes, Leaf { piece, gap, level, parent });
}

/// Keeps apart what is inside and outside of a box.
fn add_edge(leaves: &mut Vec<Leaf>, boxes: &mut [Boxed], level: Option<u8>, parent: Option<usize>) {
    if let Some(level) = level {
        push(leaves, boxes, Leaf { piece: None, gap: 0.0, level, parent });
    }
}

fn push(leaves: &mut Vec<Leaf>, boxes: &mut [Boxed], leaf: Leaf) {
    let mut next = leaf.parent;
    while let Some(index) = next.filter(|index| boxes[*index].first.is_none()) {
        boxes[index].first = Some(leaves.len());
        next = boxes[index].parent;
    }
    leaves.push(leaf);
}

/// The line in its new order.
struct Placed {
    pieces: Vec<Piece>,
    gaps: Vec<f32>,
    /// Open boxes, each with where its `Open` is and the first thing in it.
    stack: Vec<(usize, usize, usize)>,
}

impl Placed {
    fn close(&mut self, boxes: &[Boxed], end: usize, is_open: &mut [bool]) {
        let Some((index, at, from)) = self.stack.pop() else { return };
        is_open[index] = false;
        let Boxed { style, starts, ends, seen, .. } = &boxes[index];
        // Its edges are where it is seen to start and end, whatever text is there:
        // <https://drafts.csswg.org/css2/#bidi-box-model>
        let [on_left, on_right] = if style.rtl { [*ends, *starts] } else { [*starts, *ends] };
        let left = on_left && (from..end).contains(&seen[0]);
        let right = on_right && (from..end).contains(&seen[1]);
        if let Piece::Open { start, .. } = &mut self.pieces[at] {
            *start = left;
        }
        self.pieces.push(Piece::Close { style: style.clone(), end: right, level: None });
        self.gaps.push(0.0);
    }
}
