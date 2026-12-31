//! Columns: <https://drafts.csswg.org/css-multicol/>
//!
//! The content is laid out once, as one tall strip that is as wide as a column,
//! and then cut where a plan says. Finding the height that balances the columns
//! only takes more plans. The strips of columns inside columns wait until it is
//! known where those are, as that decides how tall they can be.
//!
//! Known gaps: boxes that go across all columns lose the opacity and the like of
//! what they are in, and `contain: size` ignores columns.

use crate::block::{Contents, Intrinsic, Layout, Settling};
use crate::boxes::{BoxContent, BoxNode};
use crate::breaks::{Breaking, Cuts, LineSpan, Planner, SLACK, apply, goes_on, hoist, is_placed, is_solid};
use crate::cut::Cutter;
use crate::floats::Flow;
use crate::position::Surroundings;
use crate::{Fragment, Rect};
use spook_css::columns::{ColumnFill, ColumnStyle};
use spook_css::{Clear, ComputedStyle, Display, Float, Overflow};
use std::rc::Rc;

/// More columns than this are not told apart.
pub const MAX_COLUMNS: usize = 1000;
/// How many heights are tried to balance columns, on their own and in others.
const MAX_TRIES: [u32; MAX_DEPTH as usize + 1] = [40, 10, 3, 1, 1];
/// Columns this deep in others are not cut.
const MAX_DEPTH: u32 = 4;
/// How many fragments columns can add to a page, or copy to find their place.
/// After that, content is no longer put in columns.
pub const MAX_FRAGMENTS: usize = 1_000_000;
/// Rows of columns in others can make each level many times as tall.
const MAX_HEIGHT: f32 = 33_554_432.0;
/// How often columns in others are filled, for one box and while measuring.
pub const MAX_FILLS: u32 = 500;
const MAX_MEASURES: u32 = 8;

/// Takes boxes that go across all columns out of a strip. What is before each of
/// them in the document ends up above it, and what is after it below.
struct Lift {
    /// Each box with where it starts and ends in the strip, margins included.
    out: Vec<(f32, f32, Fragment)>,
    /// How far each box around it reached before it.
    before: Vec<f32>,
    /// How far down anything goes so far.
    low: f32,
    /// Where the last of the boxes ends.
    end: f32,
    /// Whether each comes right after the one before it, in the same box.
    joined: Vec<bool>,
}

impl Lift {
    /// Goes through a box whose parent starts at `left` and `top`. Returns how
    /// much taller it got.
    fn lift(&mut self, fragment: &mut Fragment, [left, top]: [f32; 2]) -> f32 {
        let [left, top] = [left + fragment.rect.x, top + fragment.rect.y];
        let height = fragment.rect.height;
        if is_solid(fragment) || fragment.style.overflow_y != Overflow::Visible {
            self.low = self.low.max(top + height);
            return 0.0;
        }
        let is_fixed = fragment.breaking.as_ref().is_some_and(|breaking| !breaking.grows);
        let has_lines = fragment.breaking.as_ref().is_some_and(|breaking| !breaking.lines.is_empty());
        let first = self.out.len();
        // How far what is next moves, and how much of the height is left from
        // where.
        let mut shift = 0.0;
        let (mut from, mut rest) = (top, if is_fixed { height } else { f32::INFINITY });
        let (mut over, mut floors) = (Vec::new(), Vec::new());
        // How far down boxes go that are out of the flow, and whether the last
        // child went across.
        let (mut aside, mut is_joined) = (0.0f32, false);
        let breaking = &mut fragment.breaking;
        fragment.children.edit(|children| {
            let mut index = 0;
            while index < children.len() {
                let child = &mut children[index];
                if !is_placed(child) {
                    child.rect.y += shift;
                }
                let is_float = child.style.float != Float::None;
                if !goes_on(child) && !is_float || has_lines && !is_float {
                    if child.style.position.leaves_flow() && child.is_box() {
                        aside = aside.max(lowest(child, top));
                    }
                    index += 1;
                    continue;
                }
                let seen = self.out.len();
                if let Some([above, below]) = child.breaking.as_ref().and_then(|breaking| breaking.spans) {
                    let old = top + child.rect.y - above;
                    let start = old.max(self.low).max(self.end);
                    self.end = start + (above + child.rect.height + below).max(0.0);
                    self.before.push(old);
                    shift += start - old;
                    let mut child = children.remove(index);
                    breaking.iter_mut().for_each(|breaking| breaking.groups.removed(index));
                    child.rect.x += left;
                    self.out.push((start, self.end, child));
                    self.joined.push(std::mem::replace(&mut is_joined, true));
                } else {
                    is_joined = false;
                    if first < seen && top + child.rect.y < self.end - SLACK {
                        // It can still start above, as with a negative margin.
                        floors.push((index, self.end));
                    }
                    shift += self.lift(child, [left, top]);
                    index += 1;
                }
                for at in seen..self.out.len() {
                    let used = (self.before[at] - from).clamp(0.0, rest.max(0.0));
                    let (start, end, _) = &self.out[at];
                    let gap = start - from - used;
                    if gap > SLACK {
                        // The box does not go on until there.
                        over.push([*start, -gap]);
                    }
                    self.before[at] = from + used;
                    (from, rest) = (*end, rest - used);
                }
            }
        });
        if first < self.out.len() {
            fragment.set_height(if is_fixed { from + rest - top } else { height + shift });
        } else {
            // All of what is positioned in it is before the next box, too.
            self.low = self.low.max(aside);
        }
        if let Some(breaking) = &mut fragment.breaking {
            if let Some(line) = breaking.lines.last() {
                self.low = self.low.max(top + line.bottom);
            }
            breaking.floors.extend(floors);
            breaking.over.extend(over);
        }
        self.low = self.low.max(top + fragment.rect.height);
        fragment.rect.height - height
    }
}

/// How much of a margin is left next to that of another box that goes across.
fn collapsed(last: f32, next: f32) -> f32 {
    last.max(next).max(0.0) + last.min(next).min(0.0) - last
}

/// Content that is yet to be cut into columns.
#[derive(Clone, Debug)]
pub struct Strips {
    parts: Vec<Strip>,
    /// Of the box with the columns.
    style: Rc<ComputedStyle>,
    columns: Columns,
    width: f32,
    height: Option<f32>,
    /// How high the box can get.
    limit: f32,
    /// How high the content is if there is no end to the room for it.
    pub natural: f32,
    /// Where the content starts in the box.
    pub origin: [f32; 2],
}

#[derive(Clone, Debug)]
enum Strip {
    Flow(Fragment),
    /// A box that goes across all columns.
    Across {
        fragment: Fragment,
        margins: [f32; 2],
        height: f32,
        /// Whether its margin joins that of the box above, which is right before
        /// it in the same box.
        joined: bool,
    },
}

impl Strip {
    fn fragment(&self) -> &Fragment {
        match self {
            Strip::Flow(fragment) | Strip::Across { fragment, .. } => fragment,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Strip::Flow(strip) => strip.rect.height,
            Strip::Across { margins: [above, below], height, .. } => above + height + below,
        }
    }

    /// How many fragments there are in this.
    fn size(&self) -> usize {
        match self {
            Strip::Flow(fragment) | Strip::Across { fragment, .. } => size(fragment),
        }
    }
}

pub fn size(fragment: &Fragment) -> usize {
    let strips = fragment.breaking.as_ref().and_then(|breaking| breaking.columns.as_ref());
    let waiting: usize = strips.map_or(0, |strips| strips.parts.iter().map(Strip::size).sum());
    1 + waiting + fragment.children.iter().map(size).sum::<usize>()
}

impl Strips {
    fn height(&self) -> f32 {
        self.parts.iter().map(Strip::height).sum()
    }

    /// All of the content below each other, as if there were no columns.
    fn in_one_piece(self) -> Filled {
        let mut filled = Filled::default();
        for part in self.parts {
            let height = part.height();
            let (mut fragment, above) = match part {
                Strip::Flow(strip) => (strip, 0.0),
                Strip::Across { fragment, margins, .. } => (fragment, margins[0]),
            };
            fragment.rect.y = filled.height + above;
            filled.height += height;
            filled.children.push(fragment);
        }
        filled
    }

    /// What comes first.
    pub fn first(&self) -> Option<&Fragment> {
        self.parts.first().map(Strip::fragment)
    }

    /// What comes last.
    pub fn last(&self) -> Option<&Fragment> {
        self.parts.last().map(Strip::fragment)
    }
}

/// Columns in their place.
#[derive(Default)]
pub struct Filled {
    children: Vec<Fragment>,
    rows: Vec<LineSpan>,
    first_baseline: Option<f32>,
    last_baseline: Option<f32>,
    pub height: f32,
}

/// A whole block already knows its baselines. For a piece of a block, use
/// the lines or in-flow children that actually made it into this column.
fn piece_baseline(piece: &Fragment, last: bool) -> Option<f32> {
    let breaking = piece.breaking.as_ref()?;
    if piece.style.containment(false).layout {
        return None;
    }
    let original = breaking.baselines[usize::from(last)];
    let at = if !breaking.stacks || breaking.has_rows || (!piece.is_split() && original.is_some()) {
        original
    } else if !breaking.lines.is_empty() {
        let mut lines = breaking.lines.iter().filter_map(|line| Some(line.top + line.ascent?));
        if last { lines.next_back() } else { lines.next() }
    } else {
        let mut blocks = piece
            .children
            .iter()
            .filter(|child| goes_on(child))
            .filter_map(|child| piece_baseline(child, last));
        if last { blocks.next_back() } else { blocks.next() }
    };
    at.map(|b| piece.rect.y + b)
}

impl Filled {
    /// The highest first and lowest last baseline across columns and spanners.
    /// <https://drafts.csswg.org/css-align/#baseline-export>
    fn include_baselines(&mut self, piece: &Fragment, top: f32) {
        if let Some(at) = piece_baseline(piece, false) {
            self.first_baseline = Some(self.first_baseline.unwrap_or(f32::INFINITY).min(top + at));
        }
        if let Some(at) = piece_baseline(piece, true) {
            self.last_baseline = Some(self.last_baseline.unwrap_or(f32::NEG_INFINITY).max(top + at));
        }
    }

    /// Adds the columns to the other children of their box.
    pub fn put(self, [x, y]: [f32; 2], children: &mut Vec<Fragment>, rows: &mut Vec<LineSpan>) {
        let first = children.len();
        rows.extend(self.rows.into_iter().map(|row| LineSpan {
            children: row.children.start + first..row.children.end + first,
            top: row.top + y,
            bottom: row.bottom + y,
            ascent: None,
            trims: [0.0; 2],
        }));
        children.extend(self.children.into_iter().map(|mut child| {
            child.shift([x, y]);
            child
        }));
    }
}

/// The columns of a box.
#[derive(Clone, Debug)]
struct Columns {
    count: usize,
    width: f32,
    gap: f32,
}

impl Columns {
    /// <https://drafts.csswg.org/css-multicol/#pseudo-algorithm>
    fn new(columns: &ColumnStyle, style: &ComputedStyle, width: f32) -> Self {
        let gap = column_gap(style, width);
        let most = MAX_COLUMNS as f32;
        // If both are infinite, there is no such number.
        let fitting =
            |own: f32| (((width + gap) / (own.max(1.0) + gap)).floor().clamp(1.0, most) as usize).max(1);
        let given = columns.count.map(|count| (count as usize).min(MAX_COLUMNS));
        let count = match (columns.width, given) {
            (Some(own), Some(given)) => fitting(own).min(given),
            (Some(own), None) => fitting(own),
            (None, given) => given.unwrap_or(1),
        };
        let width = ((width + gap) / count as f32 - gap).max(0.0);
        Self { count, width, gap }
    }

    /// Where a column starts in a box this wide.
    fn start(&self, index: usize, width: f32, rtl: bool) -> f32 {
        let x = index as f32 * (self.width + self.gap);
        if rtl { width - self.width - x } else { x }
    }
}

fn column_gap(style: &ComputedStyle, width: f32) -> f32 {
    if style.flex.normal_gap[1] { style.font_size } else { style.flex.column_gap.resolve(width).max(0.0) }
}

/// The columns of a box, if it has any.
pub fn columns_of(node: &BoxNode) -> Option<&ColumnStyle> {
    node.style.columns.as_deref().filter(|columns| columns.makes_columns() && node.is_plain())
}

/// The room that a box with columns has, from the top of its content.
struct Room<'a, 'b> {
    /// What plans the columns that the box is in, and where it starts there.
    outer: Option<(&'b mut Planner<'a>, f32)>,
    /// The height of each row and the gap after it, if columns wrap.
    rows: Option<[f32; 2]>,
    /// Where the current row starts.
    start: f32,
}

impl Room<'_, '_> {
    /// How much room there is until the end of the row.
    fn rest(&self, y: f32) -> f32 {
        let own = self.rows.map_or(f32::INFINITY, |[height, _]| self.start + height - y);
        own.min(self.outer.as_ref().map_or(f32::INFINITY, |(planner, top)| planner.end(top + y) - top - y))
    }

    fn is_start(&self, y: f32) -> bool {
        (self.rows.is_none() || y <= self.start + SLACK)
            && self.outer.as_ref().is_none_or(|(planner, top)| planner.is_start(top + y))
    }

    /// Where the row after that starts.
    fn next(&mut self, y: f32) -> f32 {
        let outer = self.outer.as_ref();
        let after = |y: f32| outer.map_or(y, |(planner, top)| planner.next(top + y) - top);
        let Some([height, gap]) = self.rows else { return after(y) };
        // Boxes that go across can be taller than rows.
        let whole = (height + gap).max(1.0);
        let rows = ((y - self.start) / whole).floor().max(0.0) + 1.0;
        self.start += rows * whole;
        let fits = |(planner, top): &(&mut Planner, f32)| {
            let at = top + self.start;
            at + height <= planner.end(at) + SLACK || planner.is_start(at)
        };
        if !outer.is_none_or(fits) {
            self.start = after(self.start);
        }
        self.start
    }

    /// How tall rows get at most.
    fn most(&self) -> f32 {
        let own = self.rows.map_or(f32::INFINITY, |[height, _]| height);
        own.min(self.outer.as_ref().map_or(f32::INFINITY, |(planner, _)| planner.most()))
    }
}

impl Layout<'_> {
    /// Lays out the content of a box in columns. `limit` is how high it can get.
    #[inline(never)]
    pub fn columns(
        &self,
        node: &BoxNode,
        own: &ColumnStyle,
        (width, height): (f32, Option<f32>),
        limit: f32,
    ) -> Contents {
        let style = &node.style;
        let columns = Columns::new(own, style, width);
        let was_cutting = self.cutting.replace(true);
        let mut flow = Flow::default();
        flow.span = Some(width);
        // Each column starts and ends like the box:
        // <https://drafts.csswg.org/css-inline-3/#text-box-trim>
        let ([first, last, margins, ..], [above, below]) = (self.trims.get(), style.text_box_trim);
        self.trims.set([first, last, margins, above, below]);
        let strip = match &node.content {
            BoxContent::Inlines(items) => {
                let content = (&items[..], node.first_line.as_deref());
                self.inline(content, columns.width, height, style, &mut flow)
            }
            BoxContent::Blocks(blocks) => {
                self.stack(blocks, style, (columns.width, height), [false; 2], None, &mut flow)
            }
            _ => Contents::default(),
        };
        self.arrange(style, columns, (width, height), limit, strip, &mut flow, was_cutting)
    }

    /// Cuts what is laid out into columns. This is on its own so that boxes in
    /// boxes need less of the stack.
    #[inline(never)]
    #[expect(clippy::too_many_arguments, reason = "this is the end of the function above")]
    fn arrange(
        &self,
        style: &Rc<ComputedStyle>,
        columns: Columns,
        (width, height): (f32, Option<f32>),
        limit: f32,
        strip: Contents,
        flow: &mut Flow,
        was_cutting: bool,
    ) -> Contents {
        let mut contents = Contents {
            first_baseline: strip.first_baseline,
            last_baseline: strip.last_baseline,
            ..Contents::default()
        };
        let all = Clear { left: true, right: true };
        let tall = strip.height.max(flow.end(all, f32::NEG_INFINITY).unwrap_or(0.0));
        // The box itself clips and moves what is in all of its columns.
        let area = Rect { x: 0.0, y: 0.0, width: columns.width, height: tall };
        let breaking = Breaking { lines: strip.lines, stacks: true, grows: true, ..Breaking::default() };
        let mut strip = Fragment {
            children: strip.fragments.into(),
            breaking: Some(Box::new(breaking)),
            ..Fragment::plain(anonymous(style).into(), area)
        };
        let around = Surroundings::unknown(style.writing);
        let settling = self.settling.replace(Settling::Early);
        self.settle_strip(&mut strip, around);
        self.settling.set(settling);

        hoist(&mut strip, false, false);
        let mut lifted = Lift { out: Vec::new(), before: Vec::new(), low: 0.0, end: 0.0, joined: Vec::new() };
        lifted.lift(&mut strip, [0.0; 2]);
        // The strip itself has no end of its own.
        strip.breaking.iter_mut().for_each(|breaking| breaking.over.clear());
        let (spanners, joined) = (lifted.out, lifted.joined);
        let mut strips = Strips {
            parts: Vec::new(),
            style: style.clone(),
            columns,
            width,
            height,
            limit,
            natural: 0.0,
            origin: [0.0; 2],
        };
        let mut starts = vec![0.0];
        for (start, end, _) in &spanners {
            starts.extend([start.max(starts[starts.len() - 1]), *end]);
        }
        let mut parts = Vec::new();
        if !strip.children.is_empty() || tall > SLACK {
            if spanners.is_empty() {
                parts.push((0, strip));
            } else {
                // Headers of tables do not repeat between these.
                self.cut_strip(starts, false, strip, &mut parts);
            }
        }
        let mut parts = parts.into_iter().peekable();
        for (index, spanner) in spanners.into_iter().map(Some).chain([None]).enumerate() {
            let own_part = parts.next_if(|(at, _)| *at == 2 * index).map(|(_, part)| part);
            // What is behind the box that goes across.
            while parts.next_if(|(at, _)| *at <= 2 * index + 1).is_some() {}
            if let Some(mut part) =
                own_part.filter(|part| part.rect.height > SLACK || !part.children.is_empty())
            {
                part.rect.y = 0.0;
                part.cut = None;
                strips.parts.push(Strip::Flow(part));
            }
            if let Some((start, end, fragment)) = spanner {
                let margins = fragment.breaking.as_ref().and_then(|b| b.spans).unwrap_or_default();
                let height = (end - start - margins[0] - margins[1]).max(0.0);
                strips.parts.push(Strip::Across { fragment, margins, height, joined: joined[index] });
            }
        }
        self.cutting.set(was_cutting);
        self.fills.set(if was_cutting { MAX_MEASURES } else { MAX_FILLS });
        let filled = self.can_fill(0).then(|| self.fill_strips(&strips, None));
        if let Some(filled) = &filled {
            contents.first_baseline = filled.first_baseline;
            contents.last_baseline = filled.last_baseline;
        }
        if was_cutting {
            let height = filled.map_or_else(|| strips.height(), |filled| filled.height);
            contents.height = height.min(MAX_HEIGHT);
            strips.natural = contents.height;
            contents.columns = Some(Box::new(strips));
        } else {
            let filled = filled.unwrap_or_else(|| strips.in_one_piece());
            contents.height = filled.height.min(MAX_HEIGHT);
            filled.put([0.0; 2], &mut contents.fragments, &mut Vec::new());
            contents.fragments.iter_mut().for_each(|child| self.finish(child));
        }
        contents
    }

    /// Whether there can be more columns, which are in this many others.
    pub fn can_fill(&self, depth: u32) -> bool {
        self.added.get() < MAX_FRAGMENTS && depth <= MAX_DEPTH && (depth == 0 || self.fills.get() > 0)
    }

    /// Counts fragments that columns add to the page.
    fn add(&self, count: usize) {
        self.added.set(self.added.get().saturating_add(count));
    }

    fn cut_strip(
        &self,
        starts: Vec<f32>,
        repeats: bool,
        strip: Fragment,
        pieces: &mut Vec<(usize, Fragment)>,
    ) {
        let mut cutter = Cutter::new(starts, repeats, MAX_FRAGMENTS.saturating_sub(self.added.get()));
        cutter.cut(strip, 0.0, None, None, pieces);
        self.add(cutter.pieces);
    }

    /// Moves relatively positioned boxes, now that nothing is cut any more, and
    /// fills columns that were too deep in others.
    pub fn finish(&self, fragment: &mut Fragment) {
        if let Some(breaking) = &mut fragment.breaking {
            if let Some(strips) = breaking.columns.take() {
                self.fills.set(MAX_MEASURES);
                let origin = strips.origin;
                let filled =
                    if self.can_fill(0) { self.fill_strips(&strips, None) } else { strips.in_one_piece() };
                fragment.children.edit(|children| filled.put(origin, children, &mut breaking.lines));
            }
            let moved = std::mem::take(&mut breaking.moved);
            fragment.shift(moved);
        }
        fragment.children.edit(|children| children.iter_mut().for_each(|child| self.finish(child)));
    }

    /// Puts strips in columns. If the box is in columns itself, `outer` is what
    /// plans those, and where the content starts there.
    pub fn fill_strips(&self, strips: &Strips, outer: Option<(&mut Planner, f32)>) -> Filled {
        let mut filled = Filled::default();
        let style = &strips.style;
        let own = style.columns.as_deref().filter(|own| own.wraps());
        let gap = if style.flex.normal_gap[0] { style.font_size } else { style.flex.row_gap.resolve(0.0) };
        let rows = own.and_then(|own| own.height.or(strips.height)).map(|height| [height, gap]);
        let mut room = Room { outer, rows, start: 0.0 };
        let count = strips.parts.len();
        // The margin of the last box, if that went across.
        let mut last: Option<f32> = None;
        for (index, part) in strips.parts.iter().enumerate() {
            self.add(part.size());
            match part {
                Strip::Flow(strip) => {
                    last = None;
                    let is_last = index + 1 == count;
                    let ends = [index == 0, is_last];
                    self.fill_columns(strip.clone(), strips, ends, &mut room, &mut filled);
                }
                Strip::Across { fragment, margins: [above, below], height, joined } => {
                    let mut fragment = fragment.clone();
                    let last_margin = last.filter(|_| *joined);
                    let mut y = filled.height + last_margin.map_or(*above, |last| collapsed(last, *above));
                    last = Some(*below);
                    let mut height = *height;
                    let lead = match &room.outer {
                        Some((planner, _)) => planner.lead(&fragment),
                        None => height,
                    };
                    if lead > room.rest(y) + SLACK && !room.is_start(y) {
                        if let Some((planner, top)) = &mut room.outer {
                            planner.shortage = planner.shortage.min(*top + y + lead - planner.end(*top + y));
                        }
                        y = room.next(y);
                    }
                    if let Some((planner, top)) = &mut room.outer
                        && !is_solid(&fragment)
                    {
                        let plan = planner.plan(&fragment, *top + y);
                        height += plan.growth;
                        apply(&mut fragment, plan);
                    }
                    fragment.rect.y = y;
                    filled.height = y + height + below;
                    filled.include_baselines(&fragment, 0.0);
                    filled.children.push(fragment);
                }
            }
        }
        filled
    }

    /// Puts one strip in columns, below what is there already. `ends` is whether
    /// this is the first one and the last one in the box.
    fn fill_columns(
        &self,
        mut strip: Fragment,
        strips: &Strips,
        ends: [bool; 2],
        place: &mut Room,
        filled: &mut Filled,
    ) {
        let Strips { style, columns, width, height, limit, .. } = strips;
        let Some(own) = style.columns.as_deref() else { return };
        let is_last = ends[1];
        // The box itself does not start or end next to what goes across.
        let trims = [0, 1].map(|side| ends[side] || !style.text_box_trim[side]);
        let tall = strip.rect.height;
        let mut room = (height.unwrap_or(*limit).min(*limit) - filled.height).max(0.0);
        let least = (tall / MAX_COLUMNS as f32).max(1.0);
        let is_nested = place.rows.is_some() || (place.outer.is_some() && own.height.is_none());
        let fills = own.fill == ColumnFill::Auto
            && is_last
            && (height.is_some() || own.height.is_some() || is_nested);
        if place.rows.is_some() {
            room = f32::INFINITY;
        }
        // Without any height, all of it goes in the first column, up to a forced
        // break. In other columns, the room there will be a height.
        let is_open = own.fill == ColumnFill::Auto
            && is_last
            && place.outer.is_none()
            && !is_nested
            && !self.cutting.get()
            && own.height.is_none()
            && height.is_none();
        let fills = fills || is_open;
        let mut cuts = Cuts::new(own.height.unwrap_or(room).max(least), columns.count);
        // Where each row starts, and the one of the lattice it is in.
        let mut tops = vec![[filled.height, place.start]];
        // Whether there can be more rows, each as tall as the last.
        let mut repeats = false;
        let depth = place.outer.as_ref().map_or(0, |(planner, _)| planner.depth + 1);
        self.fills.set(self.fills.get().saturating_sub(1));
        if is_nested {
            let mut y = filled.height;
            if place.rest(y) < 1.0 && !place.is_start(y) {
                y = place.next(y);
                tops[0] = [y, place.start];
            }
            let mut is_first = true;
            loop {
                let row = place.rest(y);
                repeats = room.is_infinite() && row >= place.most() - SLACK;
                let own = row.min(room).max(least);
                match std::mem::take(&mut is_first) {
                    true => cuts = Cuts::new(own, columns.count),
                    false => cuts.push(own),
                }
                room -= row;
                if repeats || room <= SLACK || cuts.len() >= MAX_COLUMNS {
                    break;
                }
                y = place.next(y);
                tops.push([y, place.start]);
            }
        }
        let plan = |strip: &Fragment, cuts: &Cuts| {
            let mut planner = Planner::new(self, cuts.clone(), depth);
            planner.trims = trims;
            let plan = planner.plan(strip, 0.0);
            (planner, plan)
        };
        let (mut planner, mut first) = plan(&strip, &cuts);
        let reach = |planner: &Planner| planner.bottom.max(SLACK);
        let mut row = 0;
        if is_nested {
            let columns = cuts.starts(reach(&planner)).len();
            row = (columns - 1) / cuts.per_row;
            if !repeats {
                row = row.min(cuts.len() - 1);
            }
            while cuts.len() <= row {
                cuts.push(cuts.height(row));
                let [y, _] = tops[tops.len() - 1];
                tops.push([place.next(y), place.start]);
            }
            cuts = cuts.with_last(row, cuts.height(row));
            place.start = tops[row][1];
            if let Some((outer, _)) = &mut place.outer {
                if row > 0 {
                    outer.shortage = outer.shortage.min(planner.shortage);
                }
                outer.tallest = outer.tallest.max(planner.tallest);
            }
        }
        // All that the last row could take.
        let room_there = cuts.height(row);
        if !fills || is_open {
            let room = room_there;
            let height = balanced(&strip, &cuts, tall, room, &plan, (depth, is_open)).max(least);
            cuts = cuts.with_last(row, height);
            (planner, first) = plan(&strip, &cuts);
        }
        apply(&mut strip, first);
        let placed = self.placed.get();
        // What gets its place here can be cut like the rest.
        let (was_cutting, left) = (self.cutting.replace(true), self.fills.get());
        let around = Surroundings::unknown(style.writing);
        let settling = self.settling.replace(Settling::Late);
        self.settle_strip(&mut strip, around);
        self.settling.set(settling);
        self.cutting.set(was_cutting);
        self.fills.set(left);
        if self.placed.get() != placed {
            // Boxes in the columns of others have their place only now.
            hoist(&mut strip, false, false);
            let (again, second) = plan(&strip, &cuts);
            planner = again;
            apply(&mut strip, second);
        }
        let mut pieces = Vec::new();
        let starts = cuts.starts(reach(&planner).max(lowest(&strip, 0.0)));
        self.cut_strip(starts, true, strip, &mut pieces);

        let place_of = |index: usize| {
            let row = (index / columns.count).min(row);
            (row, index - row * columns.count)
        };
        let last_row = pieces.iter().map(|(index, _)| place_of(*index).0).max().unwrap_or(0);
        self.add(last_row + pieces.len());
        let mut pieces = pieces.into_iter().peekable();
        for row in 0..=last_row {
            let first = filled.children.len();
            let mut own_pieces = Vec::new();
            while let Some((index, piece)) = pieces.next_if(|(index, _)| place_of(*index).0 == row) {
                own_pieces.push((place_of(index).1, piece));
            }
            let top = tops.get(row).map_or(filled.height, |[y, _]| *y);
            let whole = cuts.height(row);
            let used = own_pieces.iter().map(|(_, piece)| lowest(piece, 0.0)).fold(0.0, f32::max);
            let row_height = match own.height {
                Some(_) if place.rows.is_some() && !is_last && row == last_row => used.min(whole),
                Some(height) => {
                    height - (top - tops[row][1]).max(0.0) * f32::from(u8::from(place.rows.is_some()))
                }
                None if row < last_row || (fills && height.is_some()) => whole,
                None => used.min(whole),
            };
            let most = own_pieces
                .iter()
                .filter(|(_, piece)| !piece.children.is_empty())
                .map(|(column, _)| *column)
                .max()
                .unwrap_or(0);
            if let Some(mut decorations) = crate::gaps::Decorations::new(style) {
                let rows = place.rows.map_or(0., |[_, gap]| gap);
                let edges = [row.checked_sub(1), (row < last_row).then_some(row)].map(|index| {
                    index
                        .map(|i| crate::gaps::Crossing::new(rows, &own.row_rule, i, last_row))
                        .unwrap_or_default()
                });
                let available = columns.count.saturating_sub(1).max(most);
                // The columns of a box that is as high as told go on to its end:
                // <https://drafts.csswg.org/css-multicol/#columns>
                let to_end = is_last && row == last_row && height.is_some() && own.height.is_none();
                let rule_height = if to_end { row_height.max(room_there) } else { row_height };
                let count = match own.rule.visibility {
                    "all" => available,
                    "around" => (most + 1).min(available),
                    _ => most,
                };
                let mut cuts = Vec::new();
                for column in 1..=count {
                    let x = columns.start(column, *width, style.rtl);
                    let half = columns.gap / 2.;
                    let center = if style.rtl { x + columns.width + half } else { x - half };
                    if own.row_rule.breaks == "intersection" {
                        cuts.push([center - half, center + half]);
                    }
                    decorations.between(
                        false,
                        (column - 1, count),
                        center,
                        [top, top + rule_height],
                        &mut [],
                        edges,
                    );
                }
                if row > 0 {
                    decorations.line(
                        true,
                        row - 1,
                        last_row,
                        (filled.height + top) / 2.,
                        [0., *width],
                        &mut cuts,
                    );
                }
                filled.children.extend(decorations.fragment());
            }
            for (column, piece) in own_pieces {
                let x = columns.start(column, *width, style.rtl);
                filled.include_baselines(&piece, top);
                let mut children = piece.children.into_vec();
                let count = children.len();
                if style.parts.as_ref().is_some_and(|p| p.column_marker.is_some())
                    && let Some(first) = children.first_mut()
                {
                    // Columns are flattened here. Retain their boundaries even
                    // when a single element is fragmented across several.
                    let rect = Rect {
                        x: -first.rect.x,
                        y: -piece.rect.y - first.rect.y,
                        width: columns.width,
                        height: row_height,
                    };
                    first.scrolling.get_or_insert_with(Default::default).column = Some((rect, count));
                }
                filled.children.extend(children.into_iter().map(|mut child| {
                    child.shift([x, top + piece.rect.y]);
                    child
                }));
            }
            let bottom = top + row_height;
            let children = first..filled.children.len();
            filled.rows.push(LineSpan { children, top, bottom, ascent: None, trims: [0.0; 2] });
            filled.height = bottom;
        }
    }

    /// The natural width of a box with columns whose content has this one.
    pub fn columns_intrinsic(
        &self,
        own: &ColumnStyle,
        style: &ComputedStyle,
        content: f32,
        intrinsic: Intrinsic,
    ) -> f32 {
        let count = own.count.map_or(1, |count| (count as usize).min(MAX_COLUMNS)) as f32;
        let gaps = (count - 1.0) * column_gap(style, 0.0);
        match (intrinsic, own.width) {
            (Intrinsic::Min, Some(width)) => content.min(width),
            (Intrinsic::Min, None) => content * count + gaps,
            (Intrinsic::Max, width) => content.max(width.unwrap_or(0.0)) * count + gaps,
        }
    }
}

pub fn anonymous(style: &ComputedStyle) -> ComputedStyle {
    let mut own = ComputedStyle::inheriting(style);
    own.display = Display::Block;
    own.together = style.together;
    own
}

/// How far down anything reaches, which can be below its parent.
pub fn lowest(fragment: &Fragment, top: f32) -> f32 {
    let top = top + fragment.rect.y;
    let own = top + fragment.rect.height;
    if is_solid(fragment) || fragment.style.overflow_y != Overflow::Visible {
        return own;
    }
    fragment.children.iter().map(|child| lowest(child, top)).fold(own, f32::max)
}

/// The same, but also for what cannot be cut.
pub fn reach(fragment: &Fragment, top: f32) -> f32 {
    let top = top + fragment.rect.y;
    let own = top + fragment.rect.height;
    if fragment.style.overflow_y != Overflow::Visible {
        return own;
    }
    fragment.children.iter().map(|child| reach(child, top)).fold(own, f32::max)
}

/// The smallest height for the last row of columns that fits the strip, but not
/// more than there is room for. If it `fills` them, only forced breaks start new
/// ones.
fn balanced<'a>(
    strip: &Fragment,
    cuts: &Cuts,
    tall: f32,
    room: f32,
    plan: &dyn Fn(&Fragment, &Cuts) -> (Planner<'a>, crate::breaks::Plan),
    (depth, fills): (u32, bool),
) -> f32 {
    let count = if fills { 1.0 } else { cuts.per_row as f32 };
    let before = cuts.last_row();
    let with = |height: f32| cuts.with_last(cuts.len() - 1, height);
    let whole = lowest(strip, 0.0).max(tall).max(1.0);
    // As tall as all the content, only forced breaks matter.
    let (planner, _) = plan(strip, &with(whole));
    let is_forced = planner.forced > 0;
    // Breaks that are forced can make more columns, but not higher ones.
    let count = count.max((planner.forced + 1) as f32);
    // What percentages leave of a pixel would show as a faint line otherwise. All
    // columns together must not leave out more than what does not count below.
    let spare = 0.001f32.min(SLACK / count);
    let round = |height: f32| ((height - spare) * 64.0).ceil() / 64.0;
    let whole = if is_forced || before > 0.0 { whole } else { whole.max(planner.bottom) };
    let tallest = planner.tallest.min(whole);
    let even = if is_forced { (tall - before) / count } else { (planner.bottom - before) / count };
    let mut height = round(even.max(if before > 0.0 { 0.0 } else { tallest })).max(1.0 / 64.0);
    // The greatest height that is too small, and the smallest that is not.
    let (mut low, mut high) = (0.0, whole);
    let mut is_guess = false;
    for _ in 0..MAX_TRIES[depth as usize] {
        if height >= room.min(high) {
            break;
        }
        let (planner, _) = plan(strip, &with(height));
        if planner.bottom <= before + height * count + SLACK * 2.0 {
            high = height;
            if !is_guess {
                break;
            }
        } else {
            low = height;
        }
        let mut more = planner.shortage;
        if is_forced && depth == 0 && !fills {
            // What goes too far can be spread over all of the columns.
            more = more.min((planner.bottom - before - height * count) / count);
        }
        // All of it in one column is only right if nothing lower is.
        is_guess = !planner.shortage.is_finite() || high < whole || low + more >= high;
        let next = if is_guess { (low + high) / 2.0 } else { low + more.max(1.0 / 64.0) };
        height = round(next);
    }
    high.min(room)
}
