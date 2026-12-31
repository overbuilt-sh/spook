//! Finding the place where a box with `line-clamp` ends:
//! <https://drafts.csswg.org/css-overflow-4/#line-clamp>
//!
//! Known gaps: floats are not clipped where the box ends if its lines are
//! vertical or it is cut into pages or columns. Positioned boxes that show even
//! though they are in hidden ones do not get the opacity and the like of those.

use crate::boxes::{BoxContent, BoxNode, InlineItem};
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Display, Float, Overflow, Position};
use std::rc::Rc;

/// Follows the lines of one block formatting context.
pub struct Clamp {
    goal: Goal,
    /// What ends the last line.
    pub ellipsis: Option<Rc<str>>,
    /// Whether anything comes after the block that is being laid out.
    pub more: bool,
    /// Whether the end was reached. Nothing after it shows.
    pub done: bool,
    /// Whether the clamped box cuts off what is below the text of its last line.
    pub trims: bool,
    /// The boxes around the content that is being laid out.
    around: Vec<Around>,
}

enum Goal {
    /// Shows this many lines, and this many parts: lines and boxes without any.
    /// `empty` is how many blocks that take no room still show after the last part.
    Show { lines: u32, parts: u32, empty: u32 },
    /// Counts the parts that end above `limit`, and the empty blocks after them.
    Count { limit: f32, fitting: u32, empty: u32, over: bool },
}

/// A box inside of the clamped one.
pub struct Around {
    /// Where its content ends at least and at most.
    pub limits: [f32; 2],
    /// Its padding and border below the content.
    pub inset: f32,
    pub margin: f32,
    /// Whether it cuts off what is below the text of its last line itself.
    pub trims: bool,
}

impl Clamp {
    /// Ends after some lines, or after the number that [`Self::count`] came to
    /// if that is earlier. `None` if there is neither.
    pub fn new(lines: Option<u32>, parts: Option<[u32; 2]>, ellipsis: Option<Rc<str>>) -> Option<Self> {
        if lines.is_none() && parts.is_none() {
            return None;
        }
        let done = parts == Some([0; 2]);
        let [parts, empty] = parts.unwrap_or([u32::MAX, 0]);
        let goal = Goal::Show { lines: lines.unwrap_or(u32::MAX), parts, empty };
        Some(Self { goal, ellipsis, more: false, done, trims: false, around: Vec::new() })
    }

    pub fn count(limit: f32) -> Self {
        let goal = Goal::Count { limit, fitting: 0, empty: 0, over: false };
        Self { goal, ellipsis: None, more: false, done: false, trims: false, around: Vec::new() }
    }

    /// How many lines and boxes fit, and how many empty blocks after those,
    /// unless all of them do.
    pub fn fitting(&self) -> Option<[u32; 2]> {
        match self.goal {
            Goal::Count { fitting, empty, over: true, .. } => Some([fitting, empty]),
            _ => None,
        }
    }

    /// Whether the content ends right after the next line.
    pub fn is_last(&self) -> bool {
        matches!(self.goal, Goal::Show { lines: 1, .. } | Goal::Show { parts: 1, empty: 0, .. })
    }

    /// How many more lines may show, if that is known.
    pub fn left(&self) -> Option<u32> {
        match self.goal {
            Goal::Show { lines, parts, .. } => Some(lines.min(parts)),
            Goal::Count { .. } => None,
        }
    }

    /// Takes note of a line that ends at `bottom`.
    pub fn line(&mut self, bottom: f32) {
        if let Goal::Show { lines, .. } = &mut self.goal {
            *lines = lines.saturating_sub(1);
            self.done |= *lines == 0;
        }
        self.block(bottom);
    }

    /// The same for a box that has no lines of this context.
    pub fn block(&mut self, bottom: f32) {
        let end = self.end(bottom);
        match &mut self.goal {
            Goal::Show { parts, empty, .. } => {
                *parts = parts.saturating_sub(1);
                self.done |= *parts == 0 && *empty == 0;
            }
            Goal::Count { limit, fitting, empty, over } => {
                *over |= end > *limit + 0.01;
                if !*over {
                    (*fitting, *empty) = (*fitting + 1, 0);
                }
            }
        }
    }

    /// The same for a block that takes no room, apart from its margins.
    pub fn empty(&mut self, bottom: f32) {
        let end = self.end(bottom);
        match &mut self.goal {
            Goal::Show { parts: 0, empty, .. } => {
                *empty = empty.saturating_sub(1);
                self.done |= *empty == 0;
            }
            Goal::Show { .. } => {}
            Goal::Count { limit, empty, over, .. } => {
                *over |= end > *limit + 0.01;
                *empty += u32::from(!*over);
            }
        }
    }

    /// Whether `text-box-trim` is for the next line, if that is the last one.
    pub fn trims_end(&self) -> bool {
        self.around
            .iter()
            .rev()
            .find(|around| around.trims || around.inset != 0.0)
            .map_or(self.trims, |a| a.trims)
    }

    /// Something to tell whether a block had any lines.
    pub fn progress(&self) -> u32 {
        match self.goal {
            Goal::Show { parts, .. } => parts,
            Goal::Count { fitting, over, .. } => fitting + u32::from(over),
        }
    }

    /// Where all the boxes around content that ends at `bottom` would end.
    fn end(&self, bottom: f32) -> f32 {
        if matches!(self.goal, Goal::Show { .. }) {
            return bottom;
        }
        let (mut bottom, mut margin) = (bottom, 0.0f32);
        for Around { limits: [least, most], inset, margin: own, .. } in self.around.iter().rev() {
            // Margins stay inside of a box that has a height of its own.
            let is_open = *inset == 0.0 && bottom + margin >= *least && bottom <= *most;
            if !is_open {
                bottom = (bottom + margin).min(*most).max(*least) + inset;
                margin = 0.0;
            }
            margin = margin.max(*own);
        }
        bottom + margin
    }

    pub fn enter(&mut self, around: Around) {
        self.around.push(around);
    }

    pub fn leave(&mut self) {
        self.around.pop();
    }
}

/// Cuts off the floats of a box that has `line-clamp`, in case they go further
/// down than `end`. Anything else about them stays the same.
pub fn clip_floats(fragments: &mut [Fragment], end: f32, style: &ComputedStyle) {
    if !fragments.iter().any(|fragment| sticks_out(fragment, end)) {
        return;
    }
    let mut around = ComputedStyle::inheriting(style);
    around.display = Display::Block;
    around.overflow_y = Overflow::Clip;
    clip(fragments, end, &around.into());
}

fn clip(fragments: &mut [Fragment], end: f32, style: &Rc<ComputedStyle>) {
    for fragment in fragments.iter_mut().filter(|fragment| sticks_out(fragment, end)) {
        let Rect { x, y, .. } = fragment.rect;
        if fragment.style.float == Float::None {
            fragment.children.edit(|children| clip(children, end - y, style));
            continue;
        }
        let y = y.min(end);
        let mut around = Fragment::plain(style.clone(), Rect { x, y, width: 0.0, height: end - y });
        // It is not a box of its own.
        around.ends = [false; 2];
        let mut float = std::mem::replace(fragment, around);
        float.shift([-x, -y]);
        fragment.children = vec![float].into();
    }
}

/// Whether this is a float that may show below `end`, or has one inside that is
/// in the same formatting context.
fn sticks_out(fragment: &Fragment, end: f32) -> bool {
    let (style, inside) = (&fragment.style, fragment.children.summary());
    if matches!(fragment.content, FragmentContent::Text { .. } | FragmentContent::OutOfFlow(_))
        || style.position.leaves_flow()
    {
        return false;
    }
    let Rect { y, height, .. } = fragment.rect;
    if style.float != Float::None {
        let is_plain = fragment.is_simple() && inside.is_simple && style.position == Position::Static;
        return !is_plain || y + height.max(inside.reach[3]) > end;
    }
    let is_open = matches!(style.display, Display::Block | Display::ListItem | Display::Inline)
        && !style.is_item
        && !style.overflow_y.scrolls()
        && style.clamp.is_none()
        && !style.containment(false).layout
        && !style.containment(false).paint
        && !fragment.is_replaced();
    is_open
        && (inside.has_floats || inside.has_layers)
        && fragment.children.iter().any(|child| sticks_out(child, end - y))
}

/// Which of the positioned boxes in hidden content show, as their containing
/// blocks do.
#[derive(Default)]
pub struct Escaped {
    pub found: Vec<Rc<BoxNode>>,
}

/// Whether anything hidden around a box contains absolutely positioned ones, and
/// `fixed` ones.
#[derive(Clone, Copy, Default)]
pub struct Held([bool; 2]);

impl Held {
    pub fn by(self, style: &ComputedStyle) -> Self {
        Self([self.0[0] || style.contains_absolute(), self.0[1] || style.contains_fixed()])
    }

    /// Whether it hides a positioned box too.
    pub fn holds(self, style: &ComputedStyle) -> bool {
        !style.is_on_top && self.0[usize::from(style.position == Position::Fixed)]
    }
}

impl Escaped {
    /// Looks at a hidden box, or a positioned one inside of others.
    pub fn look(&mut self, node: &Rc<BoxNode>, held: Held) {
        if node.style.position.leaves_flow() && !held.holds(&node.style) {
            self.found.push(node.clone());
        } else {
            self.inside(node, held.by(&node.style));
        }
    }

    fn inside(&mut self, node: &BoxNode, held: Held) {
        let mut all = |nodes: &[Rc<BoxNode>]| nodes.iter().for_each(|node| self.look(node, held));
        match &node.content {
            BoxContent::Blocks(nodes)
            | BoxContent::Flex(nodes)
            | BoxContent::Grid(nodes)
            | BoxContent::Parts(nodes)
            | BoxContent::Foreign(nodes) => all(nodes),
            BoxContent::Inlines(items) => self.items(items, held),
            BoxContent::Turned(inner, _) => self.inside(inner, held),
            BoxContent::Table(table) => {
                table.cells.iter().for_each(|cell| self.look(&cell.node, held));
                table.asides.iter().for_each(|aside| self.look(&aside.node, held));
            }
            BoxContent::Captioned(captioned) => {
                all(&captioned.top);
                all(&captioned.bottom);
                self.inside(&captioned.table, held.by(&captioned.table.style));
            }
            BoxContent::Ruby(column) => {
                self.look(&column.base, held);
                column.notes.iter().for_each(|note| self.look(&note.node, held));
            }
            BoxContent::Math(_) => {}
        }
    }

    pub fn items(&mut self, items: &[InlineItem], held: Held) {
        let mut open = vec![held];
        for item in items {
            let held = open.last().copied().unwrap_or(held);
            match item {
                InlineItem::Open { style, .. } => open.push(held.by(style)),
                InlineItem::Close { .. } => _ = open.pop(),
                InlineItem::Atomic(node) | InlineItem::OutOfFlow(node) | InlineItem::Float(node) => {
                    self.look(node, held);
                }
                InlineItem::Text { .. } | InlineItem::LineBreak { .. } => {}
            }
        }
    }

    /// The same for a box that is laid out already.
    pub fn fragment(&mut self, fragment: &Fragment, held: Held) {
        if let FragmentContent::OutOfFlow(aside) = &fragment.content {
            self.look(&aside.node, held);
        } else if fragment.children.summary().is_open {
            let held = if fragment.is_box() { held.by(&fragment.style) } else { held };
            fragment.children.iter().for_each(|child| self.fragment(child, held));
        }
    }
}
