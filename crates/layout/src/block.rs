//! Block formatting: <https://drafts.csswg.org/css2/visuren.html#block-formatting>

use crate::align::{block_space, clamp_baseline, legend_space, static_part};
use crate::anchors::{Anchors, Scrolls};
use crate::boxes::{BoxContent, BoxNode, FirstLine, InlineItem, Marker, is_atomic, makes_line};
use crate::breaks::{Breaking, Groups, LineSpan, move_lines, room_for_repeats};
use crate::clamp::{Clamp, Escaped, Held, clip_floats};
use crate::columns::{Strips, columns_of};
use crate::counts::{self, Work};
use crate::flex::is_collapsed;
use crate::flex_lines::balanced;
use crate::floats::{Flow, Seen, room_beside};
use crate::fragment::{Cut, OverBorder, Scrolling};
use crate::inline::{Extent, ReadyText};
use crate::math::{Metrics, Stretch};
use crate::position::{Hold, Surroundings, placeholder, relative_offset};
use crate::replaced::{Proportion, stretched, transferred};
use crate::shapes::Outline;
use crate::{Drawing, Foreign, Fragment, FragmentContent, Rect};
use spook_css::align::{Alignment, Direction};
use spook_css::clamp::LineClamp;
use spook_css::{
    Align, Clear, ComputedStyle, Display, Edges, FlexWrap, Float, LengthPercentage, LineHeight, Overflow,
    Size, StyleMap, TextAlign, transform,
};
use spook_dom::Document;
use spook_text::{FontUnit, TextShaper};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// A set of adjoining margins. They collapse to the largest positive one plus
/// the most negative one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MarginStrut {
    positive: f32,
    negative: f32,
}

impl MarginStrut {
    fn new(margin: f32) -> Self {
        Self { positive: margin.max(0.0), negative: margin.min(0.0) }
    }

    fn join(self, other: Self) -> Self {
        Self { positive: self.positive.max(other.positive), negative: self.negative.min(other.negative) }
    }

    fn resolve(self) -> f32 {
        self.positive + self.negative
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sizing {
    /// Fill the containing block.
    Stretch,
    /// Fit the content, as inline-blocks do.
    ShrinkToFit,
    /// Fill it even as something that would not do so by itself.
    Fill,
}

/// Which of a box's two natural widths: as narrow as it goes without anything
/// sticking out, or as wide as it gets without wrapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intrinsic {
    Min,
    Max,
}

/// What a box is given to be laid out in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub width: f32,
    /// `None` if it depends on the content.
    pub height: Option<f32>,
    /// Whether that is from further out, in quirks mode. That is only for boxes
    /// whose own height is a percentage, and those in boxes without a height.
    pub is_borrowed: bool,
    pub sizing: Sizing,
    /// Whether the box establishes a new formatting context, which keeps its
    /// children's margins inside it.
    pub isolated: bool,
    /// Whether nothing separates the margins above and below the box from the
    /// edges of what is around it. `stretch` does not count those:
    /// <https://drafts.csswg.org/css-sizing-4/#stretch-fit-sizing>
    pub open: [bool; 2],
    /// Border box sizes that override the box's own properties.
    pub exact_width: Option<f32>,
    pub exact_height: Option<f32>,
    /// The width that is left for the margin box, if not all of `width`.
    pub available: Option<f32>,
    /// Take the height from the content, whatever `height` says.
    pub ignore_height: bool,
    /// Whether limits of the height do not count either.
    pub ignore_limits: bool,
    /// Whether `exact_height` only came from the content, so that percentages
    /// cannot refer to it.
    pub is_loose: bool,
    /// Whether what is around the box starts on the right.
    pub rtl: bool,
    /// How much of the free space goes to the left, if what is around the box
    /// aligns it, and how much of what is missing.
    pub align: Option<[f32; 2]>,
    /// For a box whose content is turned: whether its width and height
    /// are given.
    pub turned: Option<[bool; 2]>,
}

impl Space {
    pub fn new(width: f32, height: Option<f32>, sizing: Sizing, isolated: bool) -> Self {
        Self {
            width,
            height,
            is_borrowed: false,
            sizing,
            isolated,
            open: [false; 2],
            exact_width: None,
            exact_height: None,
            available: None,
            ignore_height: false,
            ignore_limits: false,
            is_loose: false,
            rtl: false,
            align: None,
            turned: None,
        }
    }
}

/// The border box height an item took, and its baselines.
#[derive(Clone, Copy)]
pub struct Measured {
    pub height: f32,
    /// What it would be without a given height.
    pub natural: f32,
    pub baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

impl Measured {
    /// For a box of which nobody needs to know the baselines.
    pub fn of_height(height: f32) -> Self {
        Self { height, natural: height, baseline: None, last_baseline: None }
    }
}

/// What the margins of a box depend on.
#[derive(Clone, Copy, PartialEq)]
struct Situation {
    /// The size of the containing block.
    width: f32,
    height: Option<f32>,
    /// The margins just before the box.
    before: MarginStrut,
    /// How far the left and right floats reach down from there.
    floats: [f32; 2],
    /// How much room those on the left and right take that start right there, if
    /// that is known and no others are around.
    taken: Option<[f32; 2]>,
}

impl Situation {
    fn new((width, height): (f32, Option<f32>), before: MarginStrut, floats: [f32; 2]) -> Self {
        Self { width, height, before, floats, taken: (floats == NO_FLOATS).then_some([0.0; 2]) }
    }
}

const NO_FLOATS: [f32; 2] = [f32::NEG_INFINITY; 2];

/// The margins of a box, joined with those that they touch.
#[derive(Clone, Copy)]
struct Margins {
    top: MarginStrut,
    bottom: MarginStrut,
    /// Whether the box is so empty that its margins touch each other.
    through: bool,
    /// [`Situation::floats`] after the box, if it is empty.
    floats: [f32; 2],
    /// [`Situation::taken`] after it.
    taken: Option<[f32; 2]>,
    /// Whether the floats and margins before the box change nothing about its own
    /// margins, as nothing that decides about them floats or clears anything.
    is_plain: bool,
}

/// The width that a block needs next to floats.
struct Needs {
    width: f32,
    margin: [f32; 2],
    /// Whether it takes all the room there is.
    stretches: bool,
}

impl Needs {
    /// Whether there is enough between these edges. Margins may lie under a
    /// float, and the one at the end gives way.
    fn fits(&self, [left, right]: [f32; 2], width: f32, rtl: bool) -> bool {
        let between = match rtl {
            true => right.min(width - self.margin[1]) - left,
            false => right - left.max(self.margin[0]),
        };
        between >= self.width - 0.01
    }
}

/// Measurements of a box. Flex containers measure their items before they
/// place them, so without this the work would double with each nested one.
#[derive(Default)]
pub struct Cache {
    /// For each kind without a known height, and with one. Grids ask for both in
    /// turns, so with one place the work would double with each nested one.
    intrinsic: [[Cell<Option<Known>>; 2]; 2],
    margins: Cell<Option<(Situation, Margins)>>,
    /// Also whether that was a rough one, if it matters: see [`Layout::rough`].
    pub measured: RefCell<Vec<(Space, Option<bool>, Measured)>>,
    laid: RefCell<Vec<Kept>>,
    /// The same box in the tracks that it shares with the grid around it.
    pub bound: RefCell<Vec<Rc<BoxNode>>>,
    /// What was looked for in a subgrid already.
    pub sought: [Cell<Option<bool>>; 5],
    /// See [`BoxNode::turns`].
    pub turns: Cell<Option<u8>>,
    /// Its text, from when its width was measured. The layout that did so has it.
    pub ready: RefCell<Weak<ReadyText>>,
}

impl Cache {
    /// Whether how wide its content was measured to be depends on how high it is.
    pub fn width_relied(&self) -> bool {
        self.intrinsic.iter().flatten().any(|known| known.get().is_some_and(|known| known.height.is_some()))
    }
}

/// The natural width of a box, along with the height of its content area if
/// that made a difference.
#[derive(Clone, Copy)]
struct Known {
    width: f32,
    height: Option<Option<f32>>,
}

/// More are not worth their memory.
const MAX_KEPT: usize = 4;

/// What came out for a box, and all that it depends on.
struct Kept {
    space: Space,
    room: [f32; 2],
    retries: u32,
    trims: [bool; 5],
    /// Whether it was a rough one, if it matters: see [`Layout::rough`].
    rough: Option<bool>,
    /// How far up it looked for floats, from the top of the box.
    asked: f64,
    /// Those that it found there, and its own.
    floats: Option<Box<Seen>>,
    laid: LaidOut,
}

/// A laid out block whose position its parent has yet to decide.
#[derive(Clone)]
pub struct LaidOut {
    pub fragment: Fragment,
    pub margin: Edges<f32>,
    /// `margin.bottom` joined with those of the last children.
    bottom: MarginStrut,
    /// The height that the content takes up, borders included.
    pub natural: f32,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
    /// If the last baseline is that of a table inside: the last one outside of
    /// tables, if any. Inline blocks only have that one.
    pub outside_tables: Option<Option<f32>>,
    pub formula: Metrics,
}

/// The legend of a fieldset, and what that does to the border behind it.
struct Titled {
    fragment: Fragment,
    /// How far down the border starts.
    above: f32,
    /// How much more room the two take than the border alone.
    spill: f32,
    /// Where the border does not show.
    gap: Rect,
}

/// Which boxes stay placeholders in columns.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Settling {
    /// Those whose containing block is somewhere else.
    #[default]
    All,
    /// Also those that depend on heights which breaks can still change.
    Early,
    /// The same as for `All`, but breaks are known. The rest goes where the box
    /// will start.
    Late,
}

/// The size of a box before its content is laid out.
struct Sizes {
    border: Edges<f32>,
    /// Border and padding, and what a legend takes besides that.
    inset: Edges<f32>,
    margin: Edges<f32>,
    /// That of the content.
    width: f32,
    horizontal: f32,
    vertical: f32,
    is_formula: bool,
    has_ratio: bool,
    /// Whether `height` is a length that is known.
    is_told: bool,
    natural_height: Option<f32>,
    fixed_height: Option<f32>,
    min_height: f32,
    max_height: f32,
    /// The height and its limits for contents that only take a definite height
    /// or limits.
    item_height: Option<f32>,
    limits: (f32, f32),
    /// Whether the content makes the box higher than `fixed_height`, or lower.
    grows: bool,
    shrinks: bool,
    emptied: Option<f32>,
    /// The length that the height is on its way to or from.
    mixed: Option<f32>,
    title: Option<Box<Titled>>,
    spill: f32,
    over: f32,
}

/// What was there before a box, and what its content goes by.
struct Entered {
    before: [f64; 2],
    /// Whether lines in the box count for something around it that clamps them.
    inside: bool,
    room: [f32; 2],
    /// The height that percentages refer to.
    basis: Option<f32>,
    bottom: MarginStrut,
    /// What shows of lines that end in an ellipsis.
    short: Option<Vec<Fragment>>,
}

pub struct Layout<'a> {
    pub document: &'a Document,
    pub styles: &'a StyleMap,
    pub anchors: Anchors,
    pub scrolls: Option<Scrolls<'a>>,
    pub shaper: &'a dyn TextShaper,
    /// The size of the window.
    pub window: [f32; 2],
    /// How high the box around the current one can be at most, and the nearest
    /// one that scrolls.
    pub room: Cell<[f32; 2]>,
    /// How many boxes around the current one may be laid out again.
    pub retries: Cell<u32>,
    /// Whether a grid around is only looking for how high its rows get, and will
    /// lay its items out again. Grids in there do not size their columns again
    /// then, as the work would double with each grid in another.
    pub rough: Cell<bool>,
    /// Whether there is a grid to which that matters in what was laid out.
    pub follows: Cell<bool>,
    /// Whether percentages in tables do not widen them, as in items and cells
    /// that ask how wide their content is.
    pub unwidened: Cell<bool>,
    /// Whether the content will be cut in pieces.
    pub cutting: Cell<bool>,
    pub settling: Cell<Settling>,
    /// How many fragments columns have added or copied.
    pub added: Cell<usize>,
    /// How often columns in others can still be filled.
    pub fills: Cell<u32>,
    /// How many absolutely positioned boxes have found their place.
    pub placed: Cell<usize>,
    /// The outermost containing block that any of these asked for lately, by how
    /// many are around it.
    pub reached: Cell<u32>,
    pub root_font_size: f32,
    pub foreign: Foreign<'a>,
    pub draw: Drawing<'a>,
    /// How large the next box should get, if it is an operator.
    pub stretch: Cell<Stretch>,
    /// Whether letters of several elements could share a glyph.
    pub shares_glyphs: Cell<bool>,
    /// Whether only the size of a formula matters.
    pub measuring: Cell<bool>,
    /// Whether to leave out what is above the text of the first line in the box
    /// that is laid out next, and below that of the last one. The third is
    /// whether the margins that touch its bottom go away. The others are whether
    /// lines are trimmed where a column starts and where one ends.
    pub trims: Cell<[bool; 5]>,
    /// Whether the next lines stay whole in spite of `text-overflow`.
    pub keeps_long_lines: Cell<bool>,
    /// While natural widths are measured: the height that percentages refer to,
    /// if it is known, and whether anything asked for it.
    pub basis: Cell<Option<f32>>,
    pub relied: Cell<bool>,
    /// Whether percentages look for a height beyond blocks without one, and
    /// whether that is what the blocks to be laid out next get.
    pub quirks: bool,
    /// Whether only boxes with text make lines higher, as in old documents.
    pub skips_textless: bool,
    pub borrows: Cell<bool>,
    /// All text that was measured and maybe not laid out yet. It takes much more
    /// memory than the boxes, so it goes away with this.
    pub readied: RefCell<Vec<Rc<ReadyText>>>,
    /// That of the box whose lines are laid out next, if there is any.
    pub ready: Cell<Option<Rc<ReadyText>>>,
    /// How many words there are in all of these.
    pub ready_words: Cell<usize>,
}

/// Lays out one box's contents: fragments relative to its content box, plus
/// what its parent needs to know about them.
#[derive(Default)]
pub struct Contents {
    pub fragments: Vec<Fragment>,
    pub height: f32,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
    /// See [`LaidOut::outside_tables`].
    pub outside_tables: Option<Option<f32>>,
    /// The floats that what comes after the last line has to be below.
    pub clear: Clear,
    /// Where the lines are, if someone needs to know.
    pub lines: Vec<LineSpan>,
    /// What is side by side, if this can be cut.
    pub groups: Groups,
    /// Columns that do not know their place yet.
    pub columns: Option<Box<Strips>>,
    /// How much narrower the box gets without columns that were removed.
    pub removed: f32,
    /// The same for the height without rows that were removed.
    pub lowered: f32,
    /// The width of a formula, which is only known once it is laid out.
    pub width: Option<f32>,
    pub formula: Metrics,
    /// Where the tracks of a grid end, even if nothing is in the last ones.
    pub tracks: Option<[f32; 2]>,
    pub grid: Option<Rc<[crate::fragment::UsedTracks; 2]>>,
    pub reading: Option<Rc<Vec<spook_dom::NodeId>>>,
    pub(crate) grid_lines: Option<crate::fragment::PlacedLines>,
}

impl Layout<'_> {
    /// Lays out the root box, returning it and the bottom of its margin box.
    pub fn root(&self, node: &BoxNode, [width, height]: [f32; 2]) -> (Fragment, f32) {
        if node.style.position.leaves_flow() {
            // Pages do this to keep what is behind a dialog from scrolling. So that
            // nothing moves then, it stays as wide as the window if no width is
            // set, and the page as high as it is.
            let is_plain = node.replaced.is_none() && !node.style.display.is_table();
            let filling = (is_plain && node.style.width == Size::Auto).then(|| {
                let mut style = ComputedStyle::clone(&node.style);
                style.width = Size::Stretch;
                node.with_style(style.into())
            });
            let page = Rect { x: 0.0, y: 0.0, width, height };
            let flow = spook_css::anchor::Flow { writing: node.style.writing, rtl: node.style.rtl };
            let around = Surroundings::new(page, flow);
            let align = [f32::from(u8::from(node.style.rtl)), 0.0];
            let containing = (around.window(), flow.writing);
            let place = Rect { height: 0.0, ..page };
            let own = filling.as_ref().unwrap_or(node);
            let mut fragment = self.absolute(own, containing, place, align, &Hold::default());
            fragment.style = node.style.clone();
            let below = node.style.margin.bottom.resolve(width).unwrap_or(0.0);
            let bottom = fragment.rect.y + fragment.rect.height + below;
            return (fragment, bottom);
        }
        let float = node.style.float;
        let sizing = if float == Float::None { Sizing::Stretch } else { Sizing::ShrinkToFit };
        let mut space = Space::new(width, Some(height), sizing, true);
        space.rtl = node.style.rtl;
        let mut laid = self.block(node, space);
        laid.fragment.rect.x = match float {
            Float::Right => width - laid.margin.right - laid.fragment.rect.width,
            _ => laid.margin.left,
        };
        laid.fragment.rect.y = laid.margin.top;
        let bottom = laid.margin.top + laid.fragment.rect.height + laid.margin.bottom;
        laid.fragment.relate(relative_offset(&node.style, width, Some(height), node.style.rtl));
        (laid.fragment, bottom)
    }

    pub fn inline_block(&self, node: &BoxNode, available: f32, height: Option<f32>) -> LaidOut {
        self.block(node, Space::new(available, height, Sizing::ShrinkToFit, true))
    }

    /// Lays out a box that establishes a formatting context.
    pub fn block(&self, node: &BoxNode, space: Space) -> LaidOut {
        // Only what asks for the width of content leaves out percentages.
        let unwidened = self.unwidened.replace(false);
        let laid = self.block_in(node, space, None);
        self.unwidened.set(unwidened);
        laid
    }

    /// `outer` has the floats around the box. It is at the parent's content
    /// area horizontally, and at the top of this box vertically.
    fn block_in(&self, node: &BoxNode, space: Space, mut outer: Option<&mut Flow>) -> LaidOut {
        let trims = self.trims.take();
        let is_term = self.measuring.get() || self.stretch.get() != Stretch::None;
        if self.cutting.get()
            || is_term
            || outer.as_ref().is_some_and(|flow| flow.clamp.is_some() || flow.span.is_some())
        {
            return self.block_anew(node, space, trims, outer);
        }
        if let Some(index) = self.kept(node, &space, trims, outer.as_deref()) {
            let kept = &node.cache.laid.borrow()[index];
            self.follows.set(self.follows.get() || kept.rough.is_some());
            if let (Some(flow), Some(floats)) = (outer, &kept.floats) {
                flow.add(floats);
            }
            return kept.laid.clone();
        }
        let before = outer.as_mut().map(|flow| flow.watch());
        let follows = self.follows.replace(false);
        let laid = self.block_anew(node, space, trims, outer.as_deref_mut());
        let rough = self.follows.get().then_some(self.rough.get());
        self.follows.set(follows || rough.is_some());
        let asked = match outer.zip(before) {
            Some((flow, before)) => flow.finish(before),
            None => Some((f64::INFINITY, None)),
        };
        if let Some(floats) = asked {
            self.keep(node, &space, (trims, rough), floats, &laid);
        }
        laid
    }

    /// Which of the kept layouts of a box would be the same now.
    #[inline(never)]
    fn kept(&self, node: &BoxNode, space: &Space, trims: [bool; 5], flow: Option<&Flow>) -> Option<usize> {
        let (room, retries) = (self.room.get(), self.retries.get());
        let mut all = node.cache.laid.borrow_mut();
        let index = all.iter().position(|kept| {
            kept.space == *space
                && kept.rough.is_none_or(|rough| rough == self.rough.get())
                && (kept.room, kept.retries, kept.trims) == (room, retries, trims)
                && match flow {
                    Some(flow) => flow.is_same(kept.asked, kept.floats.as_deref()),
                    None => kept.floats.is_none(),
                }
        })?;
        if all.len() < MAX_KEPT {
            return Some(index);
        }
        // The next one takes the place of the first, which should not be one that
        // is asked for again and again.
        all[index..].rotate_left(1);
        Some(MAX_KEPT - 1)
    }

    #[inline(never)]
    fn keep(
        &self,
        node: &BoxNode,
        space: &Space,
        (trims, rough): ([bool; 5], Option<bool>),
        (asked, floats): (f64, Option<Box<Seen>>),
        laid: &LaidOut,
    ) {
        let mut kept = node.cache.laid.borrow_mut();
        if kept.len() == MAX_KEPT {
            let index = kept.iter().position(|kept| kept.rough == Some(true)).unwrap_or(0);
            kept.remove(index);
        }
        let (room, retries) = (self.room.get(), self.retries.get());
        // Most boxes never have a second one.
        kept.reserve_exact(1);
        kept.push(Kept { space: *space, room, retries, trims, rough, asked, floats, laid: laid.clone() });
    }

    /// Boxes in boxes are laid out by this in itself, and all that it has on the
    /// stack is there once for each. What does not have to be there while its
    /// content is laid out is up to functions that are done before or after that.
    #[inline(never)]
    fn block_anew(
        &self,
        node: &BoxNode,
        space: Space,
        trims: [bool; 5],
        outer: Option<&mut Flow>,
    ) -> LaidOut {
        if space.turned.is_none() && node.across().is_some() {
            return self.turned(node, space);
        }
        let sizes = self.sizes(node, &space);
        let mut own = Flow::default();
        let flow = outer.unwrap_or(&mut own);
        let mut entered = self.enter(node, &space, trims, &sizes, flow);
        let (style, width, basis) = (&node.style, sizes.width, entered.basis);
        let height = sizes.fixed_height.unwrap_or(sizes.min_height);
        let first_line = node.first_line.as_deref();
        let mut contents = match &node.content {
            _ if let Some(own) = columns_of(node) => {
                let limit = sizes.fixed_height.unwrap_or(sizes.max_height);
                self.columns(node, own, (width, basis), limit)
            }
            BoxContent::Inlines(items) if style.ellipsis && self.keeps_all(node, items, flow) => {
                let content = (&items[..], first_line);
                self.shortened(content, (width, basis), style, flow, &mut entered.short)
            }
            BoxContent::Inlines(items) => {
                self.ready.set(node.cache.ready.take().upgrade());
                self.inline((items, first_line), width, basis, style, flow)
            }
            BoxContent::Flex(items) => self.flex(items, style, width, sizes.item_height, sizes.limits),
            BoxContent::Grid(items) => self.grid(items, style, width, sizes.item_height, sizes.limits),
            BoxContent::Foreign(nodes) => self.strangers(nodes, [width, height]),
            BoxContent::Math(formula) => {
                let around = (space.width, space.height);
                self.formula(node, formula, (!sizes.is_formula).then_some(width), around)
            }
            BoxContent::Ruby(column) => self.ruby(style, column, width),
            BoxContent::Blocks(blocks) => {
                let open = [sizes.inset.top, sizes.inset.bottom].map(|inset| !space.isolated && inset == 0.0);
                let bottom = (open[1] && sizes.fixed_height.is_none()).then_some(&mut entered.bottom);
                self.stack(blocks, style, (width, basis), open, bottom, flow)
            }
            _ => self.table_contents(node, &space, width, height),
        };
        self.finish_block(node, &space, sizes, entered, &mut contents, flow)
    }

    /// Finds the size of a box, as far as that is known without its content.
    #[inline(never)]
    fn sizes(&self, node: &BoxNode, space: &Space) -> Sizes {
        let style = &node.style;
        let Space { width: containing_width, height: containing_height, sizing, .. } = *space;
        let own_basis = containing_height.filter(|_| !space.is_borrowed || style.height.has_percentage());
        let border = style.border_width;
        let inset = inset(style, containing_width);
        let mut margin = style.margin.map(|m| m.resolve(containing_width).unwrap_or(0.0));

        let horizontal = inset.left + inset.right;
        let given = space.available.unwrap_or(containing_width);
        let available = (given - margin.left - margin.right - horizontal).max(0.0);
        let is_formula = node.formula().is_some()
            && sizing == Sizing::ShrinkToFit
            && space.exact_width.is_none()
            && !style.containment(false).width
            && [&style.width, &style.min_width, &style.max_width].iter().all(|size| **size == Size::Auto);
        let width = match space.exact_width {
            Some(exact) => (exact - horizontal).max(self.least_width(node)),
            None if is_formula => 0.0,
            None => self.content_width(node, (containing_width, own_basis), available, sizing),
        };

        if sizing == Sizing::Stretch || space.align.is_some() {
            let room = given - width - horizontal - margin.left - margin.right;
            let spare = room.max(0.0);
            match (&style.margin.left, &style.margin.right) {
                (Size::Auto, Size::Auto) => (margin.left, margin.right) = (spare / 2.0, spare / 2.0),
                (Size::Auto, _) => margin.left = spare,
                (_, Size::Auto) => margin.right = spare,
                _ => {}
            }
            if let (Some(align), true) =
                (space.align, style.margin.left != Size::Auto && style.margin.right != Size::Auto)
            {
                margin.left += spare * align[0] + room.min(0.0) * align[1];
                margin.right += spare * (1.0 - align[0]);
            } else if space.rtl {
                // The margin at the end gives way.
                margin.left = given - width - horizontal - margin.right;
            }
        }

        let vertical = inset.top + inset.bottom;
        let specified = |size: &Size| match (size, own_basis) {
            (Size::Stretch, _) if space.is_borrowed => None,
            (Size::Stretch, Some(height)) => {
                Some(stretched(style, containing_width, height, &inset, space.open))
            }
            _ => content_size(size, own_basis, vertical, style),
        };
        let proportion = Proportion::new(style, node.replaced.as_ref(), &inset);
        let natural_height = match &node.replaced {
            Some(natural) => Some(natural.height_for(style, width, proportion)),
            None => proportion
                .filter(|_| !space.ignore_height)
                .map(|proportion| proportion.down(width))
                .or_else(|| {
                    // A slider that the page describes is as high as what is in it.
                    let is_filled = matches!(&node.content, BoxContent::Blocks(boxes) if !boxes.is_empty());
                    node.control.filter(|_| !is_filled).map(|[_, height]| height * style.scale)
                }),
        };
        // The height of the content may be a limit, which pictures know already.
        let is_picture = node.replaced.is_some();
        let limit = |size: &Size| {
            let own = specified(size).or(natural_height.filter(|_| is_picture && is_by_content(size)));
            own.filter(|_| !space.ignore_limits)
        };
        let min_height = limit(&style.min_height).unwrap_or(0.0);
        let max_height = limit(&style.max_height).unwrap_or(f32::INFINITY);
        let fixed_height = match space.exact_height {
            Some(exact) => Some((exact - vertical).max(0.0)),
            None => specified(&style.height)
                .filter(|_| !space.ignore_height)
                .or(natural_height)
                .map(|height| height.min(max_height).max(min_height)),
        };

        // Content still makes a box higher than its ratio says.
        let grows = proportion.is_some()
            && node.replaced.is_none()
            && space.exact_height.is_none()
            && specified(&style.height).is_none()
            && style.min_height == Size::Auto
            && !style.overflow_y.scrolls();
        let is_limited = |size: &Size| {
            !is_picture && !space.ignore_limits && space.exact_height.is_none() && is_by_content(size)
        };
        let grows = grows || is_limited(&style.min_height);
        let shrinks = is_limited(&style.max_height);
        let emptied = self.emptied_height(node, width, (min_height, max_height));
        let fixed_height = fixed_height.or(emptied);
        // What the legend of a fieldset takes besides the border is no longer there
        // for the content, and like a wider border for all that follows.
        let title = node.legend.as_deref();
        let title = title.map(|legend| self.title(node, legend, (width, fixed_height), &inset));
        let spill = title.as_ref().map_or(0.0, |title| title.spill);
        // Without its content, the legend is not there for the height of the box.
        let over = emptied.and(fixed_height).map_or(0.0, |height| (spill - height).max(0.0));
        let less = |height: f32| (height - spill).max(0.0);
        let inset = Edges { top: inset.top + spill, ..inset };
        let vertical = vertical + spill;
        let (fixed_height, natural_height) = (fixed_height.map(less), natural_height.map(less));
        let (min_height, max_height) = (less(min_height), less(max_height));
        // The same for contents that only take a definite height or limits.
        let (item_height, limits) = match fixed_height {
            Some(height) if grows => (None, (height, max_height)),
            Some(height) if shrinks => (None, (min_height, height)),
            Some(height) if space.is_loose => (None, (height, height)),
            _ => (fixed_height, (min_height, max_height)),
        };

        let mixed = match &style.height {
            Size::Interpolated(mix) => specified(&mix.1).map(less),
            _ => None,
        };
        Sizes {
            is_told: specified(&style.height).is_some(),
            has_ratio: proportion.is_some(),
            border,
            inset,
            margin,
            width,
            horizontal,
            vertical,
            is_formula,
            natural_height,
            fixed_height,
            min_height,
            max_height,
            item_height,
            limits,
            grows,
            shrinks,
            emptied,
            mixed,
            title,
            spill,
            over,
        }
    }

    /// Gets everything ready for the content of a box.
    #[inline(never)]
    fn enter(
        &self,
        node: &BoxNode,
        space: &Space,
        trims: [bool; 5],
        sizes: &Sizes,
        flow: &mut Flow,
    ) -> Entered {
        let style = &node.style;
        let Sizes { inset, margin, width, fixed_height, min_height, max_height, .. } = *sizes;
        let before = flow.enter(margin.left + inset.left, inset.top);
        let inside = match &style.clamp {
            Some(clamp) if space.isolated => {
                let limit = fixed_height.unwrap_or(max_height.max(min_height));
                flow.clamp = self.clamp(node, clamp, (width, fixed_height), limit);
                if let Some(clamp) = &mut flow.clamp {
                    clamp.trims = style.text_box_trim[1];
                }
                false
            }
            _ => {
                let limits = fixed_height.map_or([min_height, max_height], |height| [height; 2]);
                flow.enter_clamped(limits, inset.bottom, margin.bottom, style.text_box_trim[1])
            }
        };
        let is_open = self.is_open(node);
        let basis = if is_open { space.height } else { fixed_height.filter(|_| !space.is_loose) };
        self.borrows.set(is_open && (space.is_borrowed || !node.is_anonymous()));
        let room = self.room.get();
        if node.across().is_some() {
            // In there, these would be widths.
            self.room.set([f32::INFINITY; 2]);
        } else if !node.is_anonymous() {
            let most = max_height.max(min_height);
            let scrolls = style.overflow_y.scrolls();
            self.room.set([most, if scrolls { fixed_height.unwrap_or(most) } else { room[1] }]);
        }
        let own_trims = style.text_box_trim;
        let is_flow = matches!(node.content, BoxContent::Blocks(_) | BoxContent::Inlines(_));
        // A box that asks for it itself is only trimmed where it starts and ends,
        // unless each piece of it counts as a whole box.
        let at_breaks = |side: usize, inset: f32| {
            let clones = style.breaks.clones;
            is_flow && if own_trims[side] { clones } else { trims[3 + side] && !(clones && inset != 0.0) }
        };
        self.trims.set([
            own_trims[0] || (trims[0] && inset.top == 0.0),
            own_trims[1] || (trims[1] && inset.bottom == 0.0),
            trims[2] && !space.isolated && inset.bottom == 0.0 && fixed_height.is_none(),
            at_breaks(0, inset.top),
            at_breaks(1, inset.bottom),
        ]);
        Entered { before, inside, room, basis, bottom: MarginStrut::new(margin.bottom), short: None }
    }

    /// Lays out lines that only look shorter if they are too long, see
    /// [`Self::keeps_all`]. What shows of them goes to `short` then.
    #[inline(never)]
    fn shortened(
        &self,
        content: (&[InlineItem], Option<&FirstLine>),
        (width, basis): (f32, Option<f32>),
        style: &Rc<ComputedStyle>,
        flow: &mut Flow,
        short: &mut Option<Vec<Fragment>>,
    ) -> Contents {
        let (trims, borrows) = (self.trims.get(), self.borrows.get());
        let again = |flow: &mut Flow| {
            self.trims.set(trims);
            self.borrows.set(borrows);
            self.inline(content, width, basis, style, flow)
        };
        self.keeps_long_lines.set(true);
        let all = self.inline(content, width, basis, style, flow);
        let is_long = |f: &Fragment| f.rect.x < -0.01 || f.rect.x + f.rect.width > width + 0.01;
        match all.fragments.iter().any(is_long) {
            // Positioned boxes would be in there twice.
            true if all.fragments.iter().any(|f| f.children.summary().is_open) => again(flow),
            true => {
                *short = Some(again(&mut Flow::default()).fragments);
                all
            }
            false => all,
        }
    }

    /// Makes the fragment of a box whose content is laid out.
    #[inline(never)]
    fn finish_block(
        &self,
        node: &BoxNode,
        space: &Space,
        sizes: Sizes,
        entered: Entered,
        contents: &mut Contents,
        flow: &mut Flow,
    ) -> LaidOut {
        let style = &node.style;
        let Entered { before, inside, room, mut bottom, short, .. } = entered;
        let Sizes { border, inset, margin, width, horizontal, vertical, is_formula, .. } = sizes;
        let Sizes { natural_height, fixed_height, min_height, max_height, grows, shrinks, .. } = sizes;
        let Sizes { emptied, mixed, spill, over, is_told, has_ratio, title, .. } = sizes;
        self.room.set(room);
        self.trims.take();
        if space.isolated && style.clamp.is_none() {
            // Floats only count for the box that keeps them all inside.
            let all = Clear { left: true, right: true };
            contents.height = contents.height.max(flow.end(all, f32::NEG_INFINITY).unwrap_or(0.0));
        }
        flow.leave(before);
        if let Some(clamp) = flow.clamp.as_mut().filter(|_| inside) {
            clamp.leave();
        }
        if style.containment(false).layout {
            (contents.first_baseline, contents.last_baseline) = (None, None);
            contents.outside_tables = None;
        }
        let side = style.rtl.then_some(width + horizontal);
        if let Some(marker) = &node.marker
            && contents.first_baseline.is_none()
        {
            self.marker_line(marker, style, side, contents);
        }
        let mut height = fixed_height.unwrap_or_else(|| contents.height.min(max_height).max(min_height));
        if grows && emptied.is_none() {
            height = height.max(contents.height.min(max_height));
        } else if shrinks && emptied.is_none() {
            height = height.min(contents.height.max(min_height));
        }
        if let Size::Interpolated(mix) = &style.height
            && space.exact_height.is_none()
            && !space.ignore_height
            && let Some(fixed) = mixed
        {
            let natural = natural_height.unwrap_or(contents.height);
            height = (natural + (fixed - natural) * mix.2).min(max_height).max(min_height);
        }
        if matches!(node.content, BoxContent::Table(_)) {
            // Rows are never cut off, and there is no room for those that were removed.
            height = (height - contents.lowered).max(contents.height);
        }
        if height != contents.height {
            // The end of the last child is not that of the box then:
            // <https://drafts.csswg.org/css2/box.html#collapsing-margins>
            bottom = MarginStrut::new(margin.bottom);
        }
        let width = contents.width.filter(|_| is_formula).unwrap_or(width - contents.removed);
        let before_alignment = contents.first_baseline;
        // The thumb of a slider can be higher than the slider.
        if node.is_centered && (contents.height < height || node.control.is_some()) {
            // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
            let offset = (height - contents.height) / 2.0;
            move_down(contents, offset);
        }
        if !style.flex.align_content.is_normal() && node.is_plain() {
            let room = height - contents.height;
            move_down(contents, spare_before(style.flex.align_content, room));
        }

        for fragment in &mut contents.fragments {
            fragment.rect = fragment.rect.translate(inset.left, inset.top);
        }
        if let Some((_, [x, y])) = &mut contents.grid_lines {
            (*x, *y) = (*x + inset.left, *y + inset.top);
        }
        let is_upright = style.upright.is_none() && !style.writing.is_vertical();
        if style.clamp.is_some() && space.isolated && !flow.is_empty() && is_upright && !self.cutting.get() {
            clip_floats(&mut contents.fragments, inset.top + height, style);
        }
        let mut scrolling = self.scrolling(node, width + horizontal, &inset, &border, contents);
        if let Some(mut short) = short {
            let dy = contents.first_baseline.unwrap_or_default() - before_alignment.unwrap_or_default();
            for fragment in &mut short {
                fragment.rect = fragment.rect.translate(inset.left, inset.top + dy);
            }
            scrolling.get_or_insert_with(Default::default).abbreviated = Some(short.into());
        }
        let first_baseline = contents.first_baseline.map(|b| b + inset.top);
        let last_baseline = contents.last_baseline.map(|b| b + inset.top);
        if let Some(marker) = &node.marker {
            contents.fragments.push(self.marker(marker, first_baseline, side));
        }
        let breaking = self.cutting.get().then(|| Breaking {
            lines: {
                move_lines(&mut contents.lines, inset.top);
                std::mem::take(&mut contents.lines)
            },
            baselines: [first_baseline, last_baseline],
            stacks: node.is_plain(),
            groups: {
                contents.groups.move_down(inset.top);
                std::mem::take(&mut contents.groups)
            },
            // The height of a table is only the least it has.
            grows: matches!(node.content, BoxContent::Table(_))
                || !has_ratio && (space.ignore_height || space.is_loose || !is_told),
            given: space.exact_height.is_some(),
            limit: (space.exact_height.is_none() && max_height.is_finite())
                .then_some(max_height.max(min_height) + vertical),
            solid: style.overflow_x.is_user_scrollable()
                || style.overflow_y.is_user_scrollable()
                || style.clamp.is_some()
                || matches!(node.content, BoxContent::Turned(..) | BoxContent::Math(_) | BoxContent::Ruby(_))
                || style.containment(false).height,
            edges: [inset.top, inset.bottom],
            repeats: match &node.content {
                BoxContent::Table(_) => room_for_repeats(&contents.fragments),
                _ => None,
            },
            clones: style.breaks.clones
                && node.legend.is_none()
                && matches!(
                    node.content,
                    BoxContent::Blocks(_)
                        | BoxContent::Inlines(_)
                        | BoxContent::Flex(_)
                        | BoxContent::Grid(_)
                        | BoxContent::Table(_)
                )
                && !(style.table.collapse && matches!(node.content, BoxContent::Table(_))),
            columns: contents.columns.take().map(|mut strips| {
                strips.origin = [inset.left, inset.top];
                strips
            }),
            ..Breaking::default()
        });
        let size = [width + horizontal, height + vertical - over];
        let cut = title.map(|title| self.put_title(*title, style, size, contents));
        LaidOut {
            fragment: Fragment {
                node: node.node,
                style: style.clone(),
                rect: Rect { x: 0.0, y: 0.0, width: size[0], height: size[1] },
                border: Edges { top: border.top + spill, ..border },
                ends: [!node.is_piece; 2],
                cut,
                breaking: breaking.map(Box::new),
                scrolling,
                content: match node.replaced {
                    Some(_) => FragmentContent::Replaced {
                        area: Rect { x: inset.left, y: inset.top, width, height },
                        address: node.picture.clone(),
                    },
                    None => FragmentContent::Box,
                },
                children: crate::fragment::Fragments::with_grid(
                    std::mem::take(&mut contents.fragments),
                    contents.grid.take(),
                    contents.reading.take(),
                    contents.grid_lines.take(),
                ),
            },
            margin,
            bottom,
            natural: emptied.map_or(contents.height, |height| height - spill) + vertical,
            first_baseline,
            last_baseline,
            outside_tables: contents.outside_tables.map(|at| at.map(|b| b + inset.top)),
            formula: contents.formula,
        }
    }

    /// Whether what is too high for a box scrolls. That is always so for a
    /// `<textarea>`, whatever its `overflow` is.
    pub fn scrolls_down(&self, node: &BoxNode) -> bool {
        let is_area = |id| self.document.element(id).is_some_and(|e| e.is_html("textarea"));
        node.style.overflow_y.scrolls() || node.node.is_some_and(is_area)
    }

    /// Lays out the legend that a fieldset shows over its border. `width` and
    /// `height` are those of the content if there was no legend.
    /// <https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements>
    #[inline(never)]
    fn title(
        &self,
        node: &BoxNode,
        legend: &BoxNode,
        (width, height): (f32, Option<f32>),
        inset: &Edges<f32>,
    ) -> Box<Titled> {
        let style = &node.style;
        let space = legend_space(legend, style, (width, height));
        let LaidOut { mut fragment, margin, .. } = self.block(legend, space);
        let (tall, border) = (fragment.rect.height, style.border_width.top);
        // The middle of one is on the middle of the other. The one that reaches
        // further up is at the top.
        let lower = (tall - border) / 2.0;
        let above = (margin.top + lower).max(0.0);
        let y = above - lower;
        let end = (y + tall + margin.bottom).max(above + border);
        let start = (y - margin.top).min(above);
        (fragment.rect.x, fragment.rect.y) = (inset.left + margin.left, y);
        // The gap stays where it is if the legend moves away.
        let gap = Rect { y: start, height: end - start, ..fragment.rect };
        fragment.relate(relative_offset(&legend.style, width, height, style.rtl));
        let spill = (end - border).max(0.0);
        Box::new(Titled { fragment, above, spill, gap })
    }

    /// Adds the legend to the content of a fieldset of this size. Returns the box
    /// that the border and the background are for.
    #[inline(never)]
    fn put_title(
        &self,
        title: Titled,
        style: &Rc<ComputedStyle>,
        [width, height]: [f32; 2],
        contents: &mut Contents,
    ) -> Box<Cut> {
        let Titled { mut fragment, above, gap, .. } = title;
        let rect = Rect { x: 0.0, y: 0.0, width, height: (height - above).max(0.0) };
        let mut whole = Fragment::plain(style.clone(), rect);
        whole.border = style.border_width;
        let legend = OverBorder { node: fragment.node, gap: gap.translate(0.0, -above) };
        match &mut fragment.breaking {
            // Lines and rows know the others by their number.
            Some(breaking) => {
                breaking.is_title = true;
                contents.fragments.push(fragment);
            }
            None => contents.fragments.insert(0, fragment),
        }
        Box::new(Cut { whole: whole.into(), at: [0.0, -above], legend: Some(legend) })
    }

    /// Lays out what is in the `<foreignObject>` elements of an `<svg>`.
    #[inline(never)]
    fn strangers(&self, nodes: &[Rc<BoxNode>], size: [f32; 2]) -> Contents {
        let fragments = nodes.iter().filter_map(|node| {
            let ([width, height], [a, b, c, d, e, f]) = (self.foreign)(node.node?, size)?;
            let space = Space {
                exact_width: Some(width),
                exact_height: Some(height),
                ..Space::new(width, Some(height), Sizing::Stretch, true)
            };
            let mut fragment = self.block(node, space).fragment;
            let matrix = [[a, b, 0.0, 0.0], [c, d, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [e, f, 0.0, 1.0]];
            let transform = Rc::new(transform::TransformStyle {
                list: vec![transform::Transform::Matrix(Box::new(matrix))],
                origin: Some([LengthPercentage::ZERO; 3]),
                ..transform::TransformStyle::default()
            });
            let mut style = (*fragment.style).clone();
            style.transform = Some(transform.clone());
            // Vertical text gets this one back in the end.
            if let Some(upright) = &mut style.upright {
                Rc::make_mut(upright).transform = Some(transform);
            }
            fragment.style = style.into();
            Some(fragment)
        });
        Contents { fragments: fragments.collect(), ..Contents::default() }
    }

    /// An empty item still has a line for its marker.
    #[inline(never)]
    fn marker_line(
        &self,
        marker: &Marker,
        style: &ComputedStyle,
        side: Option<f32>,
        contents: &mut Contents,
    ) {
        let Extent { above, below, .. } = self.extent(style);
        let fragment = self.marker(marker, Some(above), side);
        contents.height = contents.height.max(fragment.rect.y + fragment.rect.height).max(above + below);
        contents.first_baseline = Some(above);
    }

    #[inline(never)]
    fn scrolling(
        &self,
        node: &BoxNode,
        width: f32,
        inset: &Edges<f32>,
        border: &Edges<f32>,
        contents: &Contents,
    ) -> Option<Box<Scrolling>> {
        let style = &node.style;
        if !style.overflow_x.scrolls() && !self.scrolls_down(node) {
            return None;
        }
        let end = match contents.tracks {
            Some([x, y]) if style.rtl => [border.left + x, inset.top + y + inset.bottom - border.bottom],
            Some([x, y]) => {
                [inset.left + x + inset.right - border.right, inset.top + y + inset.bottom - border.bottom]
            }
            None => [width / 2.0, inset.top + contents.height + inset.bottom - border.bottom],
        };
        Some(Scrolling { end, ..Scrolling::default() }.into())
    }

    /// Whether lines that are too long only look shorter. Their size and that of
    /// the boxes on them is still that of all the text, which can be scrolled to.
    #[inline(never)]
    fn keeps_all(&self, node: &BoxNode, items: &[InlineItem], flow: &Flow) -> bool {
        let style = &node.style;
        let element = node.node.and_then(|id| self.document.element(id));
        if element.is_some_and(|element| element.is_text_control()) {
            return true;
        }
        // Known gap: this is not so in other boxes, whose lines really are cut off.
        let is_plain = |item: &InlineItem| !matches!(item, InlineItem::Float(_) | InlineItem::OutOfFlow(_));
        style.overflow_x != Overflow::Visible
            && style.upright.is_none()
            && !style.writing.is_vertical()
            && flow.clamp.is_none()
            && flow.is_empty()
            && !self.cutting.get()
            && items.iter().all(is_plain)
    }

    /// Where to cut off the content of a box, if it has to be. `limit` is the
    /// height it can have.
    #[inline(never)]
    fn clamp(
        &self,
        node: &BoxNode,
        clamp: &LineClamp,
        basis: (f32, Option<f32>),
        limit: f32,
    ) -> Option<Clamp> {
        // Boxes in boxes would be laid out again and again.
        let depth = self.retries.get();
        let fits = clamp.fits || clamp.lines.is_none();
        if !fits || !limit.is_finite() || depth > 2 {
            return Clamp::new(clamp.lines, None, clamp.ellipsis.clone());
        }
        let mut flow = Flow::default();
        let mut counting = Clamp::count(limit);
        counting.trims = node.style.text_box_trim[1];
        flow.clamp = Some(counting);
        self.retries.set(depth + 1);
        match &node.content {
            BoxContent::Inlines(items) => {
                let content = (&items[..], node.first_line.as_deref());
                _ = self.inline(content, basis.0, basis.1, &node.style, &mut flow);
            }
            BoxContent::Blocks(blocks) => {
                self.stack(blocks, &node.style, basis, [false; 2], None, &mut flow);
            }
            _ => {}
        }
        self.retries.set(depth);
        Clamp::new(clamp.lines, flow.clamp?.fitting(), clamp.ellipsis.clone())
    }

    /// The height of the content of a box that is sized as if it were empty:
    /// <https://drafts.csswg.org/css-contain/#containment-size>
    #[inline(never)]
    fn emptied_height(&self, node: &BoxNode, width: f32, limits: (f32, f32)) -> Option<f32> {
        let style = &node.style;
        if node.replaced.is_some() || node.across().is_some() || !style.containment(false).height {
            return None;
        }
        let own = style.emptied_size(1);
        // The line of a `<select>` that opens is also there if nothing is on it.
        let element = node.node.and_then(|id| self.document.element(id));
        if own.is_none()
            && element.is_some_and(|e| e.is_html("select"))
            && matches!(node.content, BoxContent::Inlines(_))
        {
            return None;
        }
        let height = own.unwrap_or_else(|| match &node.content {
            BoxContent::Grid(_) => self.grid(&[], style, width, None, limits).height,
            _ => 0.0,
        });
        Some(height.min(limits.1).max(limits.0))
    }

    /// The width of a box's content area. `basis` is the size of the containing
    /// block, and `available` what is left of it for the content.
    pub fn content_width(
        &self,
        node: &BoxNode,
        basis: (f32, Option<f32>),
        available: f32,
        sizing: Sizing,
    ) -> f32 {
        let (inner, _) = self.inner_height(node, basis, false);
        self.content_width_in(node, basis, available, sizing, inner)
    }

    /// The same if the height of its content area is `inner`.
    pub fn content_width_in(
        &self,
        node: &BoxNode,
        basis: (f32, Option<f32>),
        available: f32,
        sizing: Sizing,
        inner: Option<f32>,
    ) -> f32 {
        let height = if node.replaced.is_some() { basis.1 } else { inner };
        self.within(height, false, || self.sized_width(node, basis, available, sizing))
    }

    fn sized_width(&self, node: &BoxNode, basis: (f32, Option<f32>), available: f32, sizing: Sizing) -> f32 {
        let style = &node.style;
        let inset = inset(style, basis.0);
        let is_filled = sizing == Sizing::Fill && style.width == Size::Auto;
        if let Some(natural) = node.replaced.as_ref().filter(|_| !is_filled) {
            return natural.used_width(style, (Some(basis.0), basis.1), &inset, Some(available));
        }
        if let BoxContent::Turned(inner, _) = &node.content {
            if node.across().is_some() {
                return self.turned_content(node, inner, basis, available, sizing);
            }
            if inner.node.is_some() {
                let sizing = if style.is_item || is_filled { sizing } else { Sizing::ShrinkToFit };
                let edges = crate::block::inset(&inner.style, basis.0);
                let horizontal = edges.left + edges.right;
                let height = self.basis.get();
                return self.content_width_in(inner, basis, available - horizontal, sizing, height)
                    + horizontal;
            }
        }
        if let BoxContent::Captioned(parts) = &node.content {
            let own = self.captioned_width(parts, basis, available);
            let stretches = is_filled || sizing == Sizing::Stretch && style.is_item;
            return if stretches { own.max(available) } else { own };
        }
        let specified = |size: &Size| match size {
            Size::MinContent => Some(self.intrinsic(node, Intrinsic::Min)),
            Size::MaxContent => Some(match &node.content {
                BoxContent::Inlines(items) if node.columns.is_some() => {
                    self.intrinsic_inline((items, None), style, Intrinsic::Max)
                }
                _ => self.intrinsic(node, Intrinsic::Max),
            }),
            Size::FitContent => Some(self.fit_content(node, available)),
            Size::FitContentLimit(limit) => {
                Some(self.fit_width(node, limit, basis.0, inset.left + inset.right))
            }
            Size::Stretch => Some(available),
            size => content_size(size, Some(basis.0), inset.left + inset.right, style),
        };
        let proportion = Proportion::new(style, None, &inset);
        let mut least = specified(&style.min_width).unwrap_or(0.0);
        let mut most = specified(&style.max_width).unwrap_or(f32::INFINITY);
        // The natural widths of a box with a ratio follow from its height too.
        let is_natural = is_by_content(&style.width);
        let mut own = match &style.width {
            Size::Interpolated(mix) => specified(&mix.0),
            width => specified(width),
        };
        let mut by_height = None;
        if proportion.is_some() && (own.is_none() || is_natural) {
            let transferred = transferred(style, proportion, (Some(basis.0), basis.1), &inset);
            by_height = transferred.width;
            own = own.filter(|_| by_height.is_none());
            if by_height.is_some() && style.min_width == Size::Auto && !style.overflow_x.scrolls() {
                least = self.intrinsic(node, Intrinsic::Min).min(most);
            }
            (least, most) = (least.max(transferred.min), most.min(transferred.max));
        }
        // How often `auto-fill` repeats is up to limits that may only be known now.
        let filled = match &node.content {
            BoxContent::Grid(items) if style.grid.columns.repeated.is_some() => {
                let across = [&style.min_width, &style.max_width].iter().any(|size| size.has_percentage());
                let down = [&style.min_height, &style.max_height].iter().any(|size| size.has_percentage());
                (across || down && proportion.is_some()).then_some(items)
            }
            _ => None,
        };
        if let (Some(items), Some(_)) = (filled, own) {
            let measure = |kind| self.grid_width_within(items, style, kind, (least, most));
            match &style.width {
                Size::MinContent => own = Some(measure(Intrinsic::Min)),
                Size::MaxContent => own = Some(measure(Intrinsic::Max)),
                Size::FitContent => own = Some(self.grid_fit_width(items, style, available, least, most)),
                _ => {}
            }
        }
        // Tables only stretch as items, and text controls also between insets.
        let control = || {
            node.control.is_some()
                || node.columns.is_some()
                || style.appearance
                    && node.node.and_then(|id| self.document.element(id)).is_some_and(|e| e.is_html("select"))
                || node.node.and_then(|id| self.document.element(id)).is_some_and(|e| {
                    let is_input = e.is_html("input");
                    e.is_html("button") || is_input && matches!(e.input_type(), "button" | "submit" | "reset")
                })
        };
        // So do buttons: <https://html.spec.whatwg.org/multipage/rendering.html#button-layout>
        let is_wide =
            || !style.display.is_table() && (style.position.leaves_flow() || !node.is_button && !control());
        let width = own.or(by_height).unwrap_or_else(|| match sizing {
            Sizing::Fill => available,
            Sizing::Stretch if style.is_item || is_wide() => available,
            _ if let Some(items) = filled => self.grid_fit_width(items, style, available, least, most),
            _ => self.fit_content(node, available),
        });
        let width = match &style.width {
            Size::Interpolated(mix) => {
                specified(&mix.1).map_or(width, |fixed| width + (fixed - width) * mix.2)
            }
            _ => width,
        };
        width.min(most).max(least).max(self.least_width(node))
    }

    /// What a box never gets narrower than, whatever its style says.
    fn least_width(&self, node: &BoxNode) -> f32 {
        match &node.content {
            BoxContent::Table(_) => self.intrinsic(node, Intrinsic::Min),
            _ => 0.0,
        }
    }

    /// The margins that end up at the top of a box, those of its first children
    /// included: <https://drafts.csswg.org/css2/box.html#collapsing-margins>
    ///
    /// Knowing them before laying out the box gives its content its final
    /// place among the floats.
    fn margins(&self, node: &BoxNode, mut situation: Situation) -> Margins {
        if situation.floats == NO_FLOATS {
            situation.before = MarginStrut::default();
        }
        let Situation { width, height, before, mut floats, mut taken } = situation;
        // Blocks beside floats that take room may move below them.
        let mut is_plain = taken.is_none_or(|taken| taken == [0.0; 2]);
        if let Some((known, margins)) = node.cache.margins.get() {
            if known == situation {
                return margins;
            }
            // Otherwise each box around would ask everything in here again, as
            // floats are never as far from one as from the next.
            if is_plain && margins.is_plain && (known.width, known.height) == (width, height) {
                return Margins { floats, taken, ..margins };
            }
        }
        counts::count(Work::Margins);
        let style = &node.style;
        let margin = |size: &Size| MarginStrut::new(size.resolve(width).unwrap_or(0.0));
        let mut top = margin(&style.margin.top);
        let bottom = margin(&style.margin.bottom);
        let inset = inset(style, width);
        let isolated = establishes_context(node);
        let nothing = |size: &Size| content_size(size, height, 0.0, style).is_none_or(|size| size == 0.0);
        let mut through = !isolated
            && node.control.is_none()
            && node.marker.is_none()
            && inset.top + inset.bottom == 0.0
            && style.aspect_ratio.ratio.is_none()
            && nothing(&style.height)
            && nothing(&style.min_height);
        // The room that floats take is only followed through boxes as wide as what
        // they are in.
        let sides = [&style.margin.left, &style.margin.right].map(|m| m.resolve(width).unwrap_or(0.0));
        let is_flush = |inner: f32| inner == width && inset.left == 0.0 && sides == [0.0; 2];
        let known = |taken: Option<[f32; 2]>, inner| taken.filter(|t| *t == [0.0; 2] || is_flush(inner));
        match &node.content {
            BoxContent::Blocks(blocks) if !isolated && inset.top == 0.0 => {
                let available = (width - inset.left - inset.right).max(0.0);
                let inner = self.content_width(node, (width, height), available, Sizing::Stretch);
                let inner_height = if node.is_anonymous() {
                    height
                } else {
                    content_size(&style.height, height, 0.0, style)
                };
                let own = top;
                let mut is_separated = false;
                taken = known(taken, inner);
                for block in blocks.iter().filter(|b| !b.style.position.leaves_flow()) {
                    if block.style.float != Float::None {
                        is_plain = false;
                        // How tall it is remains to be seen.
                        floats[usize::from(block.style.float == Float::Right)] = f32::INFINITY;
                        taken = taken.and_then(|taken| self.take(block, taken, (inner, inner_height)));
                        continue;
                    }
                    // Moving below a float separates the margins.
                    let before = before.join(top);
                    let inside = Situation { width: inner, height: inner_height, before, floats, taken };
                    let mut margins = self.margins(block, inside);
                    is_plain &= margins.is_plain && block.style.clear == Clear::default();
                    if style.margin_trim[0] {
                        (margins.top, margins.bottom) = Default::default();
                    }
                    let clear = block.style.clear;
                    let place = before.join(margins.top).resolve();
                    if (clear.left && floats[0] > place) || (clear.right && floats[1] > place) {
                        (through, is_separated) = (false, true);
                        break;
                    }
                    // So does moving there for lack of room.
                    if let Some(taken) = taken.filter(|taken| *taken != [0.0; 2])
                        && establishes_context(block)
                        && !block.style.breaks.spans
                        && !self.fits_beside(block, style, taken, (inner, inner_height))
                    {
                        (through, is_separated) = (false, true);
                        break;
                    }
                    top = top.join(margins.top);
                    if !margins.through {
                        (through, is_separated) = (false, true);
                        break;
                    }
                    top = top.join(margins.bottom);
                    (floats, taken) = (margins.floats, margins.taken);
                }
                taken = known(taken, inner);
                if style.margin_trim[1] && !is_separated {
                    // They touch the bottom as well.
                    top = own;
                }
            }
            BoxContent::Blocks(_) => {}
            BoxContent::Inlines(items) => {
                through = through && !makes_line(items);
                let mut inner = None;
                for item in items {
                    let InlineItem::Float(float) = item else { continue };
                    is_plain &= !through;
                    floats[usize::from(float.style.float == Float::Right)] = f32::INFINITY;
                    // Only what is empty has others start right after it.
                    taken = taken.filter(|_| through).and_then(|taken| {
                        let inner = *inner.get_or_insert_with(|| {
                            let available = (width - inset.left - inset.right).max(0.0);
                            self.content_width(node, (width, height), available, Sizing::Stretch)
                        });
                        let height = height.filter(|_| node.is_anonymous());
                        known(self.take(float, known(Some(taken), inner)?, (inner, height)), inner)
                    });
                }
            }
            _ => through = false,
        }
        let margins = Margins { top, bottom, through, floats, taken, is_plain };
        node.cache.margins.set(Some((situation, margins)));
        margins
    }

    /// [`Situation::taken`] after a float, if there is no doubt about where that
    /// goes and that it has a height.
    fn take(&self, node: &BoxNode, taken: [f32; 2], (width, height): (f32, Option<f32>)) -> Option<[f32; 2]> {
        let before = taken[0] + taken[1];
        if before > 0.0 && before >= width {
            // It goes below the others.
            return Some(taken);
        }
        let style = &node.style;
        let is_plain = matches!(
            node.content,
            BoxContent::Blocks(_) | BoxContent::Inlines(_) | BoxContent::Flex(_) | BoxContent::Grid(_)
        );
        let margin = style.margin.map(|m| m.resolve(width).unwrap_or(0.0));
        if !is_plain
            || style.clear != Clear::default()
            || style.max_height != Size::Auto
            || margin.top.min(margin.bottom) < 0.0
        {
            return None;
        }
        let inset = inset(style, width);
        let (horizontal, vertical) = (inset.left + inset.right, inset.top + inset.bottom);
        let around = margin.left + margin.right + horizontal;
        let available = (width - around).max(0.0);
        let own = self.content_width(node, (width, height), available, Sizing::ShrinkToFit);
        let is_tall = |size: &Size| content_size(size, None, vertical, style).is_some_and(|size| size > 0.0);
        let has_height = vertical > 0.0
            || is_tall(&style.min_height)
            || is_tall(&style.height)
            || style.height == Size::Auto
                && match (&node.replaced, &node.content) {
                    (Some(natural), _) => {
                        let proportion = Proportion::new(style, Some(natural), &inset);
                        natural.height_for(style, own, proportion) > 0.0
                    }
                    (None, BoxContent::Inlines(items)) => {
                        let is_flat = matches!(
                            style.line_height,
                            LineHeight::Number(height) | LineHeight::Px(height) if height <= 0.0
                        );
                        !is_flat && style.font_size > 0.0 && makes_line(items)
                    }
                    _ => false,
                };
        let size = (own + around).max(0.0);
        if !has_height || before > 0.0 && before + size > width {
            return None;
        }
        let mut taken = taken;
        taken[usize::from(style.float == Float::Right)] += size;
        Some(taken)
    }

    /// Whether [`Self::beside_floats`] leaves a block beside floats that take this
    /// much room, and start where it does.
    fn fits_beside(
        &self,
        block: &BoxNode,
        parent: &ComputedStyle,
        taken: [f32; 2],
        (width, height): (f32, Option<f32>),
    ) -> bool {
        let needs = self.needs(block, &block_space(block, parent, (width, height), true));
        let left = if taken[0] > 0.0 { taken[0] } else { f32::NEG_INFINITY };
        let right = if taken[1] > 0.0 { width - taken[1] } else { f32::INFINITY };
        room_beside([left, right], needs.width, width).is_ok_and(|edges| needs.fits(edges, width, parent.rtl))
    }

    /// Stacks blocks, collapsing margins between them. `open` is whether the
    /// parent has nothing between its margins and those at the start and end.
    /// The former are already part of the parent's then. Those at the end
    /// join `outer_bottom` if the parent lets them out. `margin-trim` drops them:
    /// <https://drafts.csswg.org/css-box-4/#margin-trim>
    pub fn stack(
        &self,
        blocks: &[Rc<BoxNode>],
        parent: &ComputedStyle,
        (width, height): (f32, Option<f32>),
        open: [bool; 2],
        outer_bottom: Option<&mut MarginStrut>,
        flow: &mut Flow,
    ) -> Contents {
        let is_borrowed = self.borrows.take();
        let trims = self.trims.take();
        // Text is trimmed in the first and last box that can have some.
        let own_trim = parent.text_box_trim != [false; 2];
        let is_edge = |block: &Rc<BoxNode>| is_in_flow(block) && (own_trim || !is_empty_line(block));
        let trimmed = [
            trims[0].then(|| blocks.iter().position(is_edge)).flatten(),
            trims[1].then(|| blocks.iter().rposition(is_edge)).flatten(),
        ];
        let drops = [parent.margin_trim[0], parent.margin_trim[1] || trims[2]];
        // The last block whose margins do not touch each other.
        let solid = drops[1].then(|| {
            let situation = Situation::new((width, height), MarginStrut::default(), NO_FLOATS);
            blocks.iter().rposition(|block| is_in_flow(block) && !self.margins(block, situation).through)
        });
        let mut is_first = true;
        let mut contents = Contents { fragments: Vec::with_capacity(blocks.len()), ..Contents::default() };
        let mut y = 0.0;
        let mut pending = MarginStrut::default();
        // Whether nothing so far separates `pending` from the parent's top.
        let mut at_top = open[0];
        // Whether `pending` has the margins of an empty box that was moved below
        // floats, which never leave the parent:
        // <https://drafts.csswg.org/css2/box.html#collapsing-margins>
        let mut is_cleared = false;
        // The last block that shows anything, if that matters.
        let last = flow.clamp.as_ref().and_then(|_| blocks.iter().rposition(|block| shows(block)));
        let after = flow.clamp.as_ref().is_some_and(|clamp| clamp.more);
        for (index, block) in blocks.iter().enumerate() {
            let style = &block.style;
            if flow.is_done() && !style.position.leaves_flow() {
                let place = Rect { x: 0.0, y: y + pending.resolve(), width, height: 0.0 };
                hold_escaped(block, place, parent.rtl, &mut contents.fragments);
                continue;
            }
            let progress = flow.clamp.as_mut().map_or(0, |clamp| {
                clamp.more = after || last.is_some_and(|last| last > index);
                clamp.progress()
            });
            let here = if at_top { y } else { y + pending.resolve() };
            if style.position.leaves_flow() {
                hold_place(block, parent, (here, width), flow, &mut contents.fragments);
                continue;
            }
            if style.float != Float::None {
                contents.fragments.push(self.float(block, here, (width, height), parent, flow));
                continue;
            }
            let before = if at_top { MarginStrut::default() } else { pending };
            let mut margins = self.margins(block, Situation::new((width, height), before, flow.ends(y)));
            let drops_top =
                (drops[0] && is_first) || solid.is_some_and(|solid| solid.is_none_or(|solid| index > solid));
            let drops_bottom = solid == Some(Some(index));
            if drops_top {
                margins.top = MarginStrut::default();
                if margins.through {
                    margins.bottom = MarginStrut::default();
                }
            }
            is_first &= margins.through;
            pending = pending.join(margins.top);
            let mut top = if at_top { y } else { y + pending.resolve() };
            if let Some(end) = flow.end(style.clear, top) {
                // Its margin starts above it, and can grow with those that follow.
                (top, y, pending) = (end, end - margins.top.resolve(), margins.top);
                (at_top, is_cleared) = (false, true);
            }
            let across = flow.span.filter(|_| style.breaks.spans);
            if across.is_some() {
                // The floats before it are in the columns above it.
                let above = style.margin.top.resolve(width).unwrap_or(0.0);
                if let Some(end) = flow.end(Clear { left: true, right: true }, top - above) {
                    (top, at_top) = (end + above, false);
                }
            }
            let mut laid;
            let [first, last_line] = trimmed.map(|which| which == Some(index));
            self.trims.set([first, last_line, drops_bottom, trims[3], trims[4]]);
            if let Some(span) = across {
                laid = self.block(block, block_space(block, parent, (span, height), true));
                laid.fragment.rect.x = laid.margin.left;
                if let Some(breaking) = &mut laid.fragment.breaking {
                    let kept = |margin, is_dropped| if is_dropped { 0.0 } else { margin };
                    breaking.spans =
                        Some([kept(laid.margin.top, drops_top), kept(laid.margin.bottom, drops_bottom)]);
                }
            } else if establishes_context(block) {
                let mut space = block_space(block, parent, (width, height), true);
                (space.is_borrowed, space.open) = (is_borrowed, open);
                laid = self.beside_floats(block, space, &mut top, flow);
            } else {
                let before = flow.enter(0.0, top);
                let mut space = block_space(block, parent, (width, height), false);
                (space.is_borrowed, space.open) = (is_borrowed, open);
                // Nothing in what contains fixed boxes goes across:
                // <https://drafts.csswg.org/css-multicol/#column-span>
                let span = flow.span;
                flow.span = span.filter(|_| !style.contains_fixed());
                laid = self.block_in(block, space, Some(flow));
                flow.span = span;
                flow.leave(before);
                laid.fragment.rect.x = laid.margin.left;
            }
            laid.fragment.rect.y = top;
            if across.is_some() {
                // Its margins only collapse with those of others that go across.
                (at_top, is_cleared) = (false, false);
                contents.first_baseline = contents.first_baseline.or(laid.first_baseline.map(|b| b + top));
                contents.last_baseline = laid.last_baseline.map(|b| b + top).or(contents.last_baseline);
                contents.outside_tables = None;
                y = top + laid.fragment.rect.height + laid.margin.bottom;
                pending = MarginStrut::default();
                flow.block(y, progress);
            } else if margins.through {
                pending = pending.join(margins.bottom);
                flow.empty(if at_top { y } else { y + pending.resolve() });
            } else {
                (at_top, is_cleared) = (false, false);
                let scrolls = self.scrolls_down(block);
                let clamped = |at: f32| clamp_baseline(at, laid.fragment.rect.height, scrolls) + top;
                contents.first_baseline = contents.first_baseline.or(laid.first_baseline.map(clamped));
                let is_table = matches!(block.content, BoxContent::Table(_) | BoxContent::Captioned(_));
                let own = if is_table { None } else { laid.outside_tables.unwrap_or(laid.last_baseline) };
                let known = contents.outside_tables.unwrap_or(contents.last_baseline);
                let outside = own.map(clamped).or(known);
                contents.last_baseline = laid.last_baseline.map(clamped).or(contents.last_baseline);
                contents.outside_tables = (outside != contents.last_baseline).then_some(outside);
                y = top + laid.fragment.rect.height;
                pending = if drops_bottom { MarginStrut::default() } else { laid.bottom };
                flow.block(y, progress);
            }
            let height = height.filter(|_| !is_borrowed);
            laid.fragment.relate(relative_offset(style, width, height, parent.rtl));
            contents.fragments.push(laid.fragment);
        }
        match outer_bottom {
            // Everything was empty: the margins all pass through the parent.
            _ if at_top => {}
            Some(bottom) if !is_cleared => *bottom = bottom.join(pending),
            _ => y += pending.resolve(),
        }
        contents.height = y.max(0.0);
        if self.cutting.get() {
            crate::breaks::count_beside(&mut contents.fragments);
        }
        contents
    }

    /// How much room a block needs that no float may overlap.
    fn needs(&self, block: &BoxNode, space: &Space) -> Needs {
        let Space { width, height, .. } = *space;
        let style = &block.style;
        let margin = [&style.margin.left, &style.margin.right].map(|m| m.resolve(width).unwrap_or(0.0));
        let inset = inset(style, width);
        let horizontal = inset.left + inset.right;
        let stretches = match style.width {
            Size::Auto => block.replaced.is_none() || space.sizing == Sizing::Fill,
            Size::Stretch => block.replaced.is_none(),
            _ => false,
        };
        let is_limited = [&style.width, &style.min_width, &style.max_width].contains(&&Size::Stretch);
        let room = match stretches || is_limited {
            // What fills the room fits as long as it has that much without any,
            // which is what negative margins add.
            true => (-margin[0] - margin[1] - horizontal).max(0.0),
            false => width,
        };
        let mut needed = self.content_width(block, (width, height), room, space.sizing);
        if stretches && needed + horizontal < 1.0 {
            // No room at all is only enough for what is empty.
            let least = self.within_box(block, (width, height), || self.intrinsic(block, Intrinsic::Min));
            needed = needed.max(least.min(1.0));
        }
        Needs { width: needed + horizontal, margin, stretches: stretches || is_limited }
    }

    /// Lays out a block that no float may overlap, and moves it down if there
    /// is no room next to them.
    fn beside_floats(&self, block: &BoxNode, space: Space, top: &mut f32, flow: &Flow) -> LaidOut {
        if flow.ends(*top).iter().all(|end| *end <= 0.0) {
            let mut laid = self.block(block, space);
            laid.fragment.rect.x = laid.margin.left;
            return laid;
        }
        self.between_floats(block, space, top, flow)
    }

    /// The same if there are any.
    #[inline(never)]
    fn between_floats(&self, block: &BoxNode, mut space: Space, top: &mut f32, flow: &Flow) -> LaidOut {
        let Space { width, rtl, align, .. } = space;
        let style = &block.style;
        let needs = self.needs(block, &space);
        let Needs { width: needed, margin, stretches } = needs;
        // The floats further down only matter once the height is known. Trying
        // again is limited, as every box inside may want to do the same.
        let depth = self.retries.get();
        let mut tries = if depth < 2 { 3 } else { 1 };
        let mut known: Option<LaidOut> = None;
        loop {
            let tall = known.as_ref().map_or(0.0, |laid| laid.fragment.rect.height);
            let (y, edges) = flow.fit(*top, [needed, tall], width);
            let [left, right] = edges.unwrap_or([0.0, width]);
            // Margins may lie under a float.
            let start = left.max(margin[0]);
            let end = right.min(width - margin[1]);
            if !needs.fits([left, right], width, rtl)
                && edges.is_some()
                && let Some(next) = flow.next(y).filter(|next| *next > y)
            {
                *top = next;
                continue;
            }
            let available = edges.map(|_| end - start + margin[0] + margin[1]);
            if let Some(mut laid) =
                known.take_if(|_| tries == 0 || !stretches && edges.is_some() || space.available == available)
            {
                *top = y;
                laid.fragment.rect.x = match (&style.margin.left, &style.margin.right) {
                    _ if edges.is_none() => laid.margin.left,
                    (Size::Auto, _) => left + laid.margin.left,
                    _ if align.is_some() => start + laid.margin.left - margin[0],
                    (_, right) if rtl && *right != Size::Auto => end - laid.fragment.rect.width,
                    _ => start,
                };
                return laid;
            }
            space.available = available;
            tries -= 1;
            self.retries.set(depth + 1);
            known = Some(self.block(block, space));
            self.retries.set(depth);
        }
    }

    /// Lays out a float and finds a place for it at or below `y`.
    pub fn float(
        &self,
        node: &BoxNode,
        y: f32,
        (width, height): (f32, Option<f32>),
        parent: &ComputedStyle,
        flow: &mut Flow,
    ) -> Fragment {
        let LaidOut { mut fragment, margin, .. } =
            self.block(node, Space::new(width, height, Sizing::ShrinkToFit, true));
        let size = [
            margin.left + fragment.rect.width + margin.right,
            margin.top + fragment.rect.height + margin.bottom,
        ];
        let y = flow.end(node.style.clear, y).unwrap_or(y);
        let on_left = node.style.float == Float::Left;
        let [x, y] = if node.is_letter {
            flow.place_letter(y, size, width, on_left)
        } else {
            let outline = Outline::new(self.draw, parent.writing, &fragment, margin, width).map(Rc::new);
            flow.place(y, size, width, on_left, outline)
        };
        (fragment.rect.x, fragment.rect.y) = (x + margin.left, y + margin.top);
        fragment.relate(relative_offset(&node.style, width, height, parent.rtl));
        fragment
    }

    /// Hangs a list marker next to the first line: to the left of the item, or
    /// starting at `side`.
    fn marker(&self, marker: &Marker, line: Option<f32>, side: Option<f32>) -> Fragment {
        let Marker { style, content } = marker;
        // Wide enough for anything, and still exact.
        let room =
            if style.rtl { self.intrinsic_inline((content, None), style, Intrinsic::Max) } else { 1e6 };
        let contents = self.inline((content, None), room, None, style, &mut Flow::default());
        let width = contents.fragments.iter().map(|f| f.rect.x + f.rect.width).fold(0.0, f32::max);
        let baseline = contents.last_baseline.unwrap_or(contents.height);
        Fragment {
            node: None,
            style: style.clone(),
            rect: Rect {
                x: side.unwrap_or(-width),
                y: line.map_or(0.0, |line| line - baseline),
                width,
                height: contents.height,
            },
            border: Edges::default(),
            ends: [true; 2],
            cut: None,
            breaking: None,
            scrolling: None,
            content: FragmentContent::Box,
            children: contents.fragments.into(),
        }
    }

    /// <https://drafts.csswg.org/css-sizing/#fit-content-size>
    pub fn fit_content(&self, node: &BoxNode, available: f32) -> f32 {
        let style = &node.style;
        if let Some(natural) = &node.replaced
            && natural.width.is_none()
            && natural.height.is_none()
            && style.width == Size::Auto
        {
            self.relied.set(self.relied.get() || asks_for_height(style));
            return natural.used_width(style, (None, self.basis.get()), &inset(style, 0.0), Some(available));
        }
        let widest = self.intrinsic(node, Intrinsic::Max);
        if widest <= available { widest } else { self.intrinsic(node, Intrinsic::Min).max(available) }
    }

    /// The argument replaces the available margin-box width. Percentages in
    /// both the argument and the margins still refer to the containing block.
    pub fn fit_width(&self, node: &BoxNode, limit: &LengthPercentage, basis: f32, inset: f32) -> f32 {
        let margin = &node.style.margin;
        let left = margin.left.resolve(basis).unwrap_or(0.0);
        let right = margin.right.resolve(basis).unwrap_or(0.0);
        self.fit_content(node, limit.resolve(basis).max(0.0) - left - right - inset)
    }

    /// The natural width of a box's content.
    pub fn intrinsic(&self, node: &BoxNode, intrinsic: Intrinsic) -> f32 {
        if intrinsic == Intrinsic::Max
            && self.unwidened.get()
            && let BoxContent::Table(table) = &node.content
            && !node.style.containment(false).width
        {
            // The table itself is still as wide as it likes in the room it gets, so
            // this is not what it remembers.
            return self.within(None, false, || self.table_intrinsic(table, intrinsic, &node.style, true));
        }
        let cached = &node.cache.intrinsic[intrinsic as usize];
        let height = self.basis.get().filter(|_| !node.turns_too_often());
        let fits = |known: &Known| known.height.is_none_or(|own| own == height);
        if let Some(known) = cached.iter().filter_map(Cell::get).find(fits) {
            self.relied.set(self.relied.get() || known.height.is_some());
            return known.width;
        }
        counts::count(Work::Width);
        let relied = self.relied.replace(false);
        // What is measured stays known.
        let (rough, follows) = (self.rough.replace(false), self.follows.get());
        let style = &node.style;
        let is_open =
            style.float == Float::None && !style.position.leaves_flow() && !is_atomic(style.display);
        let holds = style.is_item || style.display == Display::Cell;
        let unwidened = self.unwidened.get();
        self.unwidened.set(holds || unwidened && is_open);
        let widest = |boxes: &[Rc<BoxNode>]| {
            boxes
                .iter()
                .filter(|b| !b.style.position.leaves_flow())
                .map(|b| self.outer_intrinsic(b, intrinsic))
                .fold(0.0, f32::max)
        };
        let is_turned = node.across().is_some();
        let emptied = node.replaced.is_none() && !is_turned && node.style.containment(false).width;
        let alone = |measure: &dyn Fn() -> f32| self.within(None, false, measure);
        let width = match (&node.content, node.replaced) {
            _ if emptied => node.style.emptied_size(0).unwrap_or_else(|| match &node.content {
                BoxContent::Grid(_) => self.grid_width(&[], &node.style, intrinsic, None),
                _ => 0.0,
            }),
            _ if let Some([width, _]) = node.control => width * node.style.scale,
            _ if let Some(columns) = node.columns => {
                columns as f32 * self.shaper.unit(&node.style.font(), FontUnit::Zero)
            }
            (_, Some(natural)) => {
                self.relied.set(asks_for_height(&node.style));
                natural.used_width(&node.style, (None, height), &inset(&node.style, 0.0), None)
            }
            (BoxContent::Inlines(items), _) => {
                let content = (&items[..], node.first_line.as_deref());
                self.measure_inline(content, &node.style, intrinsic, &node.cache.ready)
            }
            (BoxContent::Blocks(blocks), _) => match intrinsic {
                Intrinsic::Min if self.glues_pictures(&node.style) => {
                    // Lines beside blocks are in anonymous ones, but still the cell's.
                    let own = |block: &Rc<BoxNode>| match &block.content {
                        BoxContent::Inlines(items) if block.is_anonymous() && block.node.is_none() => {
                            let content = (&items[..], block.first_line.as_deref());
                            self.intrinsic_inline_in(content, &block.style, intrinsic, true)
                        }
                        _ => self.outer_intrinsic(block, intrinsic),
                    };
                    let shown = blocks.iter().filter(|block| !block.style.position.leaves_flow());
                    shown.map(own).fold(0.0, f32::max)
                }
                Intrinsic::Min => widest(blocks),
                Intrinsic::Max => self.widest_with_floats(blocks),
            },
            (BoxContent::Table(table), _) => {
                alone(&|| self.table_intrinsic(table, intrinsic, &node.style, node.style.is_item))
            }
            (BoxContent::Captioned(parts), _) => alone(&|| self.captioned_intrinsic(parts, intrinsic)),
            (BoxContent::Turned(inner, _), _) => match is_turned {
                true => {
                    self.relied.set(!node.turns_too_often());
                    alone(&|| self.turned_width(node, inner, height))
                }
                false => self.turned_length(inner, intrinsic),
            },
            (BoxContent::Parts(_) | BoxContent::Foreign(_), _) => 0.0,
            (BoxContent::Ruby(column), _) => alone(&|| self.ruby_width(column)),
            (BoxContent::Math(formula), _) => alone(&|| self.formula_width(node, formula, intrinsic)),
            (BoxContent::Grid(items), _) => {
                // How long the lines of turned items can be is up to the rows.
                let turns = items.iter().any(|item| {
                    item.across().is_some() && !item.style.position.leaves_flow() && !item.turns_too_often()
                });
                self.relied.set(turns);
                let known = height.filter(|_| turns);
                alone(&|| self.grid_width(items, &node.style, intrinsic, known))
            }
            (BoxContent::Flex(items), _) => {
                let shown: Vec<_>;
                let items: &[Rc<BoxNode>] = if items.iter().any(|item| is_collapsed(item)) {
                    shown = items.iter().filter(|item| !is_collapsed(item)).cloned().collect();
                    &shown
                } else {
                    items
                };
                let flex = &node.style.flex;
                let wraps = node.style.line_wrap() != FlexWrap::NoWrap;
                if flex.column && wraps && intrinsic == Intrinsic::Max {
                    let widest = widest(items);
                    self.relied.set(true);
                    alone(&|| self.wrapped_width(items, &node.style, height, widest))
                } else if flex.column || (intrinsic == Intrinsic::Min && wraps) {
                    widest(items)
                } else {
                    let items = || items.iter().filter(|item| !item.style.position.leaves_flow());
                    let gaps = flex.column_gap.resolve(0.0) * items().count().saturating_sub(1) as f32;
                    let sizes = items().map(|item| self.flex_contribution(item, &node.style, intrinsic));
                    if wraps && flex.balance && flex.line_count > 1 {
                        let sizes: Vec<_> = sizes.map(|size| size.max(0.0)).collect();
                        let gap = flex.column_gap.resolve(0.0);
                        let counts = balanced(&sizes, gap, f32::INFINITY, flex.line_count as usize);
                        let mut sizes = sizes.into_iter();
                        let length = |count: usize| {
                            let own: f32 = sizes.by_ref().take(count).sum();
                            own + gap * count.saturating_sub(1) as f32
                        };
                        counts.into_iter().map(length).fold(0.0, f32::max)
                    } else {
                        let sum: f32 = sizes.sum();
                        // Negative margins do not make lines narrower than an item.
                        let least = if wraps { self.intrinsic(node, Intrinsic::Min) } else { 0.0 };
                        (sum + gaps).max(least)
                    }
                }
            }
        };
        let width = match node.style.display {
            Display::Cell if !emptied => width.max(self.least_for_ratios(&node.content)),
            _ => width,
        };
        // Columns and what is between them are there without any content too.
        let stands_in = emptied && node.style.emptied_size(0).is_some();
        let width = match columns_of(node).filter(|_| !stands_in) {
            Some(own) => self.columns_intrinsic(own, &node.style, width, intrinsic),
            None => width,
        };
        let width = match node.legend.as_deref().filter(|_| !emptied) {
            Some(legend) => width.max(self.outer_intrinsic(legend, intrinsic)),
            None => width,
        };
        cached[usize::from(height.is_some())]
            .set(Some(Known { width, height: self.relied.get().then_some(height) }));
        self.relied.set(relied || self.relied.get());
        self.rough.set(rough);
        self.follows.set(follows);
        self.unwidened.set(unwidened);
        width
    }

    /// What a cell asks for because of pictures right in it that only have a
    /// ratio. Those would leave the column without any width otherwise.
    #[inline(never)]
    fn least_for_ratios(&self, content: &BoxContent) -> f32 {
        let least = |node: &BoxNode| {
            let Some(natural) = &node.replaced else {
                // Lines beside blocks are in boxes of their own.
                return if node.is_anonymous() { self.least_for_ratios(&node.content) } else { 0.0 };
            };
            let is_bare = natural.width.is_none() && natural.height.is_none();
            if !is_bare || node.style.width != Size::Auto || node.style.position.leaves_flow() {
                return 0.0;
            }
            let mut style = ComputedStyle::clone(&node.style);
            style.is_item = true;
            let edges = inset(&style, 0.0);
            let margin =
                [&style.margin.left, &style.margin.right].map(|side| side.resolve(0.0).unwrap_or(0.0));
            let around = edges.left + edges.right + margin[0] + margin[1];
            natural.used_width(&style, (None, self.basis.get()), &edges, None) + around
        };
        match content {
            BoxContent::Inlines(items) => items.iter().fold(0.0, |most, item| match item {
                InlineItem::Atomic(node) | InlineItem::Float(node) => most.max(least(node)),
                _ => most,
            }),
            BoxContent::Blocks(blocks) => blocks.iter().fold(0.0, |most, block| most.max(least(block))),
            _ => 0.0,
        }
    }

    /// Measures something while percentages refer to `height`. `depends` is
    /// whether that comes from the height that is known now.
    pub fn within<T>(&self, height: Option<f32>, depends: bool, measure: impl FnOnce() -> T) -> T {
        let (basis, relied) = (self.basis.replace(height), self.relied.replace(false));
        let result = measure();
        self.basis.set(basis);
        self.relied.set(relied || depends && self.relied.get());
        result
    }

    /// Measures a box that is in one of size `around`.
    pub fn within_box<T>(
        &self,
        node: &BoxNode,
        around: (f32, Option<f32>),
        measure: impl FnOnce() -> T,
    ) -> T {
        let height =
            if node.replaced.is_some() { around.1 } else { self.inner_height(node, around, false).0 };
        self.within(height, false, measure)
    }

    /// Whether percentages in a box refer to the height around it, as they do in
    /// anonymous ones.
    fn is_open(&self, node: &BoxNode) -> bool {
        let style = &node.style;
        // <https://quirks.spec.whatwg.org/#the-percentage-height-calculation-quirk>
        let is_skipped = self.quirks
            && node.replaced.is_none()
            && !style.is_item
            && !style.position.leaves_flow()
            && style.height == Size::Auto
            && style.aspect_ratio.ratio.is_none()
            && matches!(
                style.display,
                Display::Block | Display::ListItem | Display::FlowRoot | Display::InlineBlock
            );
        is_skipped || node.is_anonymous()
    }

    /// The height of a box's content area if it is known before the content is
    /// laid out, and whether that depends on what is around it. `fills` is
    /// whether the box gets all of that if it has no height of its own.
    pub fn inner_height(
        &self,
        node: &BoxNode,
        (width, height): (f32, Option<f32>),
        fills: bool,
    ) -> (Option<f32>, bool) {
        let style = &node.style;
        if self.is_open(node) {
            return (height, true);
        }
        let fills = fills && style.height == Size::Auto;
        if style.height == Size::Auto && !fills {
            return (None, false);
        }
        let inset = inset(style, width);
        let specified = |size: &Size| match (size, height) {
            (Size::Stretch, Some(height)) => Some(stretched(style, width, height, &inset, [false; 2])),
            _ => content_size(size, height, inset.top + inset.bottom, style),
        };
        let own = if fills { specified(&Size::Stretch) } else { specified(&style.height) };
        let own = own.map(|own| {
            own.min(specified(&style.max_height).unwrap_or(f32::INFINITY))
                .max(specified(&style.min_height).unwrap_or(0.0))
        });
        (own, fills || asks_for_height(style))
    }

    /// The natural width of blocks if no float has to move below another.
    fn widest_with_floats(&self, blocks: &[Rc<BoxNode>]) -> f32 {
        let (mut widest, mut floats) = (0.0f32, 0.0);
        for block in blocks.iter().filter(|b| !b.style.position.leaves_flow()) {
            if block.style.clear != Clear::default() {
                floats = 0.0;
            }
            let own = self.outer_intrinsic(block, Intrinsic::Max);
            if block.style.float != Float::None {
                floats += own;
                widest = widest.max(floats);
            } else {
                let beside = if establishes_context(block) { floats } else { 0.0 };
                widest = widest.max(own + beside);
                floats = 0.0;
            }
        }
        widest
    }

    /// [`Self::intrinsic`] including margins, borders and padding.
    pub fn outer_intrinsic(&self, node: &BoxNode, intrinsic: Intrinsic) -> f32 {
        self.contribution(node, intrinsic, false)
    }

    /// The same for one that may fill the height around it.
    pub fn contribution(&self, node: &BoxNode, intrinsic: Intrinsic, fills: bool) -> f32 {
        let around = self.basis.get();
        let (inner, depends) = match node.replaced {
            Some(_) => (around, true),
            None => self.inner_height(node, (0.0, around), fills),
        };
        let depends = depends || asks_for_height(&node.style);
        self.within(inner, depends, || self.contribution_in(node, intrinsic, (around, fills)))
    }

    fn contribution_in(
        &self,
        node: &BoxNode,
        intrinsic: Intrinsic,
        (around, fills): (Option<f32>, bool),
    ) -> f32 {
        let style = &node.style;
        // Pictures and controls do not keep a box from getting narrow if they
        // follow its width:
        // https://drafts.csswg.org/css-sizing/#min-content-zero
        let basis = (intrinsic == Intrinsic::Min && node.is_compressible() && !style.writing.is_vertical())
            .then_some(0.0);
        let squeezed = |size: &Size, horizontal| {
            let basis = basis.filter(|_| size.has_percentage())?;
            content_size(size, Some(basis), horizontal, style)
        };
        self.outer_width(node, intrinsic, |horizontal| match &style.width {
            size if let Some(width) = squeezed(size, horizontal) => width,
            _ if let Some(most) = squeezed(&style.max_width, horizontal) => {
                self.intrinsic(node, intrinsic).min(most)
            }
            Size::Fixed(length) if !length.has_percentage() => {
                content_size(&style.width, None, horizontal, style).unwrap_or(0.0)
            }
            // Pictures get as narrow as they have to, unless this is what they
            // see as their height:
            // <https://drafts.csswg.org/css-sizing-3/#compressible-replaced-elements>
            Size::Fixed(length)
                if node.is_compressible()
                    && intrinsic == Intrinsic::Min
                    && style.writing.is_vertical() == style.upright.is_some() =>
            {
                length.resolve(0.0).max(0.0)
            }
            size => {
                let own = match size {
                    Size::MinContent => self.intrinsic(node, Intrinsic::Min),
                    Size::MaxContent => self.intrinsic(node, Intrinsic::Max),
                    Size::FitContentLimit(limit) if !limit.has_percentage() => {
                        self.fit_width(node, limit, 0.0, horizontal)
                    }
                    _ => self.intrinsic(node, intrinsic),
                };
                let inset = inset(style, 0.0);
                let is_picture = node.replaced.is_some();
                let is_filled = fills && style.height == Size::Auto && around.is_some();
                let proportion = Proportion::new(style, node.replaced.as_ref(), &inset);
                if proportion.is_none() || is_picture && !is_filled {
                    return own;
                }
                // <https://drafts.csswg.org/css-flexbox/#definite-sizes>
                let transferred = if is_filled {
                    let mut filled = ComputedStyle::clone(style);
                    filled.height = Size::Stretch;
                    transferred(&filled, proportion, (None, around), &inset)
                } else {
                    transferred(style, proportion, (None, around), &inset)
                };
                self.relied.set(self.relied.get() || is_filled || asks_for_height(style));
                let grows = !is_picture && style.min_width == Size::Auto && !style.overflow_x.scrolls();
                let least = if grows { self.intrinsic(node, Intrinsic::Min) } else { 0.0 };
                transferred
                    .width
                    .map_or(own, |width| width.max(least))
                    .min(transferred.max)
                    .max(transferred.min)
            }
        })
    }

    /// Adds margins, borders and padding to the content width that `content`
    /// returns. Percentages count as nothing, as there is no width to take them
    /// of yet.
    pub fn outer_width(&self, node: &BoxNode, intrinsic: Intrinsic, content: impl Fn(f32) -> f32) -> f32 {
        let style = &node.style;
        let padding = style.padding.map(|p| p.resolve_size(0.0));
        let margin = style.margin.map(|m| m.resolve(0.0).unwrap_or(0.0));
        let inset = style.border_width.left + style.border_width.right + padding.left + padding.right;
        let specified = |size: &Size, cyclic| match size {
            Size::MinContent => Some(self.intrinsic(node, Intrinsic::Min)),
            Size::MaxContent => Some(self.intrinsic(node, Intrinsic::Max)),
            Size::FitContent => Some(self.intrinsic(node, intrinsic)),
            // A cyclic minimum starts at zero and a maximum at infinity.
            // Clamping those to the intrinsic range selects its endpoints.
            Size::FitContentLimit(limit) if limit.has_percentage() => Some(self.intrinsic(node, cyclic)),
            Size::FitContentLimit(limit) => Some(self.fit_width(node, limit, 0.0, inset)),
            size => content_size(size, None, inset, style),
        };
        let width = content(inset)
            .min(specified(&style.max_width, Intrinsic::Max).unwrap_or(f32::INFINITY))
            .max(specified(&style.min_width, Intrinsic::Min).unwrap_or(0.0))
            .max(self.least_width(node));
        width + inset + margin.left + margin.right
    }
}

/// Whether a height is that of the content.
pub fn is_by_content(size: &Size) -> bool {
    matches!(size, Size::MinContent | Size::MaxContent | Size::FitContent | Size::FitContentLimit(_))
}

/// Whether the height of a box is about the one around it.
pub fn asks_for_height(style: &ComputedStyle) -> bool {
    [&style.height, &style.min_height, &style.max_height]
        .iter()
        .any(|size| **size == Size::Stretch || size.has_percentage())
}

fn is_in_flow(block: &BoxNode) -> bool {
    !block.style.position.leaves_flow() && block.style.float == Float::None
}

/// Whether a block is only there for the boxes of empty elements in it.
fn is_empty_line(block: &BoxNode) -> bool {
    let is_aside = |item: &InlineItem| matches!(item, InlineItem::OutOfFlow(_) | InlineItem::Float(_));
    block.is_anonymous()
        && matches!(&block.content, BoxContent::Inlines(items)
            if !makes_line(items) && !items.iter().any(is_aside))
}

/// Whether a block takes part in deciding where clamped content ends.
fn shows(block: &BoxNode) -> bool {
    let nothing = match &block.content {
        BoxContent::Blocks(blocks) => {
            blocks.iter().all(|block| is_empty_line(block)) && block.legend.is_none()
        }
        _ => is_empty_line(block),
    };
    is_in_flow(block)
        && (!nothing
            || block.control.is_some()
            || block.replaced.is_some()
            || block.style.height != Size::Auto)
}

/// How much of the room in a block is above its content:
/// <https://drafts.csswg.org/css-align/#distribution-block>
pub fn spare_before(how: Alignment, room: f32) -> f32 {
    if room < 0.0 && how.safe != Some(false) {
        return 0.0;
    }
    match how.item(Direction::default(), room) {
        Align::Center => room / 2.0,
        Align::End => room,
        _ => 0.0,
    }
}

fn move_down(contents: &mut Contents, offset: f32) {
    contents.fragments.iter_mut().for_each(|fragment| fragment.shift([0.0, offset]));
    move_lines(&mut contents.lines, offset);
    contents.groups.move_down(offset);
    if let Some((_, [_, y])) = &mut contents.grid_lines {
        *y += offset;
    }
    let outside = contents.outside_tables.as_mut();
    for baseline in [&mut contents.first_baseline, &mut contents.last_baseline].into_iter().chain(outside) {
        *baseline = baseline.map(|baseline| baseline + offset);
    }
}

/// Border plus padding.
pub fn inset(style: &ComputedStyle, basis: f32) -> Edges<f32> {
    let border = &style.border_width;
    let padding = style.padding.map(|p| p.resolve(basis).max(0.0));
    Edges {
        top: border.top + padding.top,
        right: border.right + padding.right,
        bottom: border.bottom + padding.bottom,
        left: border.left + padding.left,
    }
}

/// Whether a box keeps its children's margins inside it:
/// <https://drafts.csswg.org/css-display/#block-formatting-context>
fn establishes_context(node: &BoxNode) -> bool {
    let style = &node.style;
    !matches!(style.display, Display::Block | Display::ListItem | Display::Inline)
        || style.overflow_x.scrolls()
        || style.overflow_y.scrolls()
        || node.replaced.is_some()
        || style.contains_fixed() && (style.containment(false).layout || style.containment(false).paint)
        || style.clamp.is_some()
        || style.container_type.has_size()
        || !style.flex.align_content.is_normal()
        || style.breaks.spans
        || columns_of(node).is_some()
        || matches!(node.content, BoxContent::Flex(_) | BoxContent::Grid(_) | BoxContent::Turned(..))
}

/// Resolves a size property to a content-box size. `None` if it is `auto`, or a
/// percentage of something unknown.
pub fn content_size(size: &Size, basis: Option<f32>, inset: f32, style: &ComputedStyle) -> Option<f32> {
    let size = match (size, basis) {
        // As much as the content counts for nothing where it is not asked for.
        (Size::AutoAtLeast(least), _) => *least,
        (Size::Fixed(length), None) if length.has_percentage() => return None,
        (Size::Fixed(length), _) => length.resolve(basis.unwrap_or(0.0)),
        _ => return None,
    };
    Some(if style.border_box { (size - inset).max(0.0) } else { size.max(0.0) })
}

/// Leaves a placeholder at `y` for a box that leaves the flow, in blocks that are
/// this wide. In here it has no place on the stack while other blocks are laid out.
#[inline(never)]
fn hold_place(
    block: &Rc<BoxNode>,
    parent: &ComputedStyle,
    (y, width): (f32, f32),
    flow: &Flow,
    fragments: &mut Vec<Fragment>,
) {
    let style = &block.style;
    let mut place = Rect { x: 0.0, y, width, height: 0.0 };
    if style.was_inline {
        // It goes where an empty line would start.
        let (left, right) = flow.free(y, 0.0, width);
        let part = match parent.text_align {
            TextAlign::Center | TextAlign::BlocksCenter => 0.5,
            TextAlign::Right | TextAlign::BlocksRight => 1.0,
            TextAlign::Left | TextAlign::BlocksLeft => 0.0,
            TextAlign::End => f32::from(!parent.rtl),
            TextAlign::Start | TextAlign::Justify | TextAlign::JustifyAll => f32::from(parent.rtl),
        };
        place.x = left + (right - left).max(0.0) * part;
        place.width = 0.0;
    }
    let align = match style.was_inline {
        true => [f32::from(parent.rtl), 0.0],
        false => static_part(block, parent, parent.rtl),
    };
    fragments.push(placeholder(block, place, align));
}

/// The same for what has to be somewhere of a block that does not show.
#[inline(never)]
fn hold_escaped(block: &Rc<BoxNode>, place: Rect, rtl: bool, fragments: &mut Vec<Fragment>) {
    let mut escaped = Escaped::default();
    escaped.look(block, Held::default());
    let align = [f32::from(rtl), 0.0];
    fragments.extend(escaped.found.iter().map(|node| placeholder(node, place, align)));
}
