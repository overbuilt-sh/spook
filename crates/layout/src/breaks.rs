//! Where content is cut in pieces: <https://drafts.csswg.org/css-break/>
//!
//! A plan moves down whatever must not be cut, so that everything can then be
//! cut at the same places.
//!
//! Known gaps: padding and borders are cut, and headers of tables do not
//! repeat.

use crate::block::Layout;
use crate::columns::{Filled, Strips};
use crate::fragment::FragmentContent;
use crate::{Fragment, Rect};
use spook_css::{Clear, ComputedStyle, Display, Float, Overflow, Size};
use std::ops::Range;

/// More columns than this are not told apart.
const MAX_COLUMNS: usize = 1000;
/// Differences that only come from rounding.
pub const SLACK: f32 = 0.02;

/// What decides where a box can be cut. Only boxes in columns have this.
#[derive(Clone, Debug, Default)]
pub struct Breaking {
    /// The lines in the box, or the rows of its columns, if it has any.
    pub lines: Vec<LineSpan>,
    /// Whether those are rows, any of which can stand alone.
    pub has_rows: bool,
    /// Whether the children come one after the other.
    pub stacks: bool,
    /// Whether the height follows from the content.
    pub grows: bool,
    /// Whether this is never cut.
    pub solid: bool,
    /// Whether every piece has borders and padding of its own.
    pub clones: bool,
    /// The border and padding above and below the content.
    pub edges: [f32; 2],
    /// The margins above and below, if this goes across all columns.
    pub spans: Option<[f32; 2]>,
    /// How far to move the pieces from where they would be.
    pub moved: [f32; 2],
    /// Content in columns, until there is a place for them.
    pub columns: Option<Box<Strips>>,
}

/// Lines side by side, or what else stays together, relative to the box they
/// are in.
#[derive(Clone, Debug)]
pub struct LineSpan {
    pub children: Range<usize>,
    pub top: f32,
    pub bottom: f32,
}

/// How tall the columns are that a strip is cut into, row by row. The last row
/// goes on without end.
#[derive(Clone, Debug)]
pub struct Cuts {
    /// Where each row starts in the strip, and how tall its columns are.
    rows: Vec<[f32; 2]>,
    /// How many columns each of the others has.
    pub per_row: usize,
}

impl Cuts {
    pub fn new(height: f32, per_row: usize) -> Self {
        Self { rows: vec![[0.0, height]], per_row }
    }

    pub fn push(&mut self, height: f32) {
        let [top, last] = self.rows[self.rows.len() - 1];
        self.rows.push([top + last * self.per_row as f32, height]);
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// How tall the columns of a row are.
    pub fn height(&self, row: usize) -> f32 {
        self.rows[row.min(self.rows.len() - 1)][1]
    }

    /// The same up to a row, which gets another height.
    pub fn with_last(&self, row: usize, height: f32) -> Self {
        let mut rows = self.rows[..=row].to_vec();
        rows[row][1] = height;
        Self { rows, per_row: self.per_row }
    }

    /// Where the column starts and ends that has what starts at `y`.
    fn column(&self, y: f32) -> [f32; 2] {
        let y = y + SLACK;
        let row = self.rows.partition_point(|[top, _]| *top <= y).max(1) - 1;
        let [top, height] = self.rows[row];
        let start = top + ((y - top) / height).floor() * height;
        [start, start + height]
    }

    /// Where the row starts that is the last of these.
    pub fn last_row(&self) -> f32 {
        self.rows[self.rows.len() - 1][0]
    }

    /// Where the columns start that something this tall needs.
    pub fn starts(&self, tall: f32) -> Vec<f32> {
        let mut starts = vec![0.0];
        while starts.len() < MAX_COLUMNS {
            let [_, end] = self.column(starts[starts.len() - 1]);
            if end >= tall - SLACK {
                break;
            }
            starts.push(end);
        }
        starts
    }

    fn tallest(&self) -> f32 {
        self.rows.iter().map(|[_, height]| *height).fold(0.0, f32::max)
    }
}

/// How the content of a box moves so that it can be cut.
#[derive(Default)]
pub struct Plan {
    /// How far each child moves, and what happens inside of it.
    moves: Vec<(f32, Option<Plan>)>,
    pub growth: f32,
    /// What is in the box, if its columns have found their place.
    filled: Option<Filled>,
}

/// Makes plans for columns of given heights.
pub struct Planner<'a> {
    pub layout: &'a Layout<'a>,
    pub cuts: Cuts,
    /// How much of each column boxes that are cut keep for their borders and
    /// padding.
    clones: [f32; 2],
    /// The smallest height that would keep something in an earlier column that
    /// did not fit now, less the current one.
    pub shortage: f32,
    /// The tallest part that has to stay together.
    pub tallest: f32,
    /// How far down anything goes.
    pub bottom: f32,
    /// Whether anything went to another column because it had to.
    pub is_forced: bool,
    /// How many columns this is in.
    pub depth: u32,
}

/// The children of a box so far.
#[derive(Clone, Copy)]
struct Before {
    top: f32,
    bottom: f32,
}

/// Whether a box is neither part of the flow nor a float.
fn is_aside(fragment: &Fragment) -> bool {
    matches!(fragment.content, FragmentContent::OutOfFlow(_) | FragmentContent::Lines(_))
        || fragment.style.position.leaves_flow()
        // The marker of a list item.
        || (fragment.breaking.is_none()
            && fragment.node.is_none()
            && matches!(fragment.content, FragmentContent::Box))
}

pub fn is_solid(fragment: &Fragment) -> bool {
    let style = &fragment.style;
    !fragment.is_box()
        || (style.display == Display::Inline && !style.is_item)
        || (fragment.breaking.is_none() && matches!(fragment.content, FragmentContent::Box))
        || fragment.breaking.as_ref().is_some_and(|breaking| breaking.solid)
}

/// The children that decide what goes before or after a box.
fn in_flow(fragment: &Fragment) -> impl DoubleEndedIterator<Item = &Fragment> {
    let has_lines = fragment.breaking.as_ref().is_some_and(|breaking| !breaking.lines.is_empty());
    let children = if has_lines || is_solid(fragment) { &[] } else { &*fragment.children };
    children.iter().filter(|child| !is_aside(child) && child.style.float == Float::None)
}

fn is_forced_before(mut fragment: &Fragment) -> bool {
    loop {
        if fragment.style.breaks.before.is_forced() {
            return true;
        }
        let Some(first) = in_flow(fragment).next() else { return false };
        fragment = first;
    }
}

fn is_forced_after(mut fragment: &Fragment) -> bool {
    loop {
        if fragment.style.breaks.after.is_forced() {
            return true;
        }
        let Some(last) = in_flow(fragment).next_back() else { return false };
        fragment = last;
    }
}

fn is_avoided_between(first: &Fragment, second: &Fragment) -> bool {
    first.style.breaks.after.is_avoided() || second.style.breaks.before.is_avoided()
}

impl<'a> Planner<'a> {
    pub fn new(layout: &'a Layout<'a>, cuts: Cuts, depth: u32) -> Self {
        let shortage = f32::INFINITY;
        Self { layout, cuts, clones: [0.0; 2], shortage, tallest: 0.0, bottom: 0.0, is_forced: false, depth }
    }

    /// Where content has to end that starts at `y`.
    pub fn end(&self, y: f32) -> f32 {
        self.cuts.column(y)[1] - self.clones[1]
    }

    /// Where content can start in the column after that.
    pub fn next(&self, y: f32) -> f32 {
        self.cuts.column(y)[1] + self.clones[0]
    }

    pub fn is_start(&self, y: f32) -> bool {
        y - self.cuts.column(y)[0] - self.clones[0] <= SLACK
    }

    /// The next place with room for something this tall. Rows after the first
    /// one can have taller columns.
    fn fitting(&self, y: f32, need: f32) -> f32 {
        let mut y = self.next(y);
        let last = self.cuts.last_row();
        let most = self.end(last) - last - self.clones[0];
        while need <= most + SLACK && y < last - SLACK && y + need > self.end(y) + SLACK {
            y = self.next(y);
        }
        y
    }

    /// How much fits in a column at most.
    pub fn most(&self) -> f32 {
        (self.cuts.tallest() - self.clones[0] - self.clones[1]).max(1.0)
    }

    /// Where the column after a box starts.
    fn after(&self, Before { top, bottom }: Before) -> f32 {
        self.next(top.max(bottom - 3.0 * SLACK))
    }

    /// How much at the top of a box cannot be cut off from the rest.
    pub fn lead(&self, fragment: &Fragment) -> f32 {
        let height = fragment.rect.height;
        let avoids = fragment.style.breaks.inside.is_avoided() && height <= self.most() + SLACK;
        if is_solid(fragment) || avoids {
            return height;
        }
        let Some(breaking) = &fragment.breaking else {
            return fragment.children.iter().map(|cell| cell.rect.y + self.lead(cell)).fold(0.0, f32::max);
        };
        if let Some(strips) = &breaking.columns {
            return breaking.edges[0] + strips.first().map_or(0.0, |first| self.lead(first));
        }
        if !breaking.lines.is_empty() {
            if breaking.has_rows {
                return breaking.lines[0].top;
            }
            let count = breaking.lines.len();
            let [orphans, widows] = together(&fragment.style);
            let first = if orphans + widows <= count { orphans } else { count };
            return breaking.lines[first - 1].bottom;
        }
        let first = fragment.children.iter().position(|child| !is_aside(child));
        let Some(first) = first else { return 0.0 };
        let lead = |index: usize| fragment.children[index].rect.y + self.need(&fragment.children, index);
        if breaking.stacks {
            return lead(first);
        }
        let row = fragment.children[first].rect.y + SLACK;
        let children = fragment.children.iter().enumerate();
        children
            .filter(|(_, child)| !is_aside(child) && child.rect.y <= row)
            .map(|(index, _)| lead(index))
            .fold(0.0, f32::max)
    }

    /// The same, with what follows a child and should stay with it.
    fn need(&self, children: &[Fragment], index: usize) -> f32 {
        let mut last = &children[index];
        let own = self.lead(last);
        let mut need = own;
        for next in children[index + 1..].iter().filter(|c| !is_aside(c) && c.style.float == Float::None) {
            if !is_avoided_between(last, next) {
                break;
            }
            need = next.rect.y - children[index].rect.y + self.lead(next);
            if need > self.most() + SLACK {
                return own;
            }
            last = next;
        }
        need
    }

    /// Finds the place of a child that would start at `y`.
    fn place(&mut self, children: &[Fragment], index: usize, mut y: f32, before: Option<Before>) -> f32 {
        let child = &children[index];
        let Some(before) = before else {
            self.tallest = self.tallest.max(self.lead(child));
            return y;
        };
        if y > before.bottom + SLACK && y > self.after(before) - SLACK {
            // Margins and gaps end with the column.
            y = self.after(before);
        }
        let need = self.need(children, index);
        self.tallest = self.tallest.max(need);
        let end = self.end(y);
        if y + need > end + SLACK && !self.is_start(y) {
            self.shortage = self.shortage.min(y + need - end);
            return self.fitting(y, need);
        }
        y
    }

    /// Plans what happens to the content of a box that starts at `top`.
    pub fn plan(&mut self, fragment: &Fragment, top: f32) -> Plan {
        let breaking = fragment.breaking.as_ref();
        let clones = self.clones;
        let clone = breaking.filter(|breaking| breaking.clones);
        if let Some(Breaking { edges: [above, below], .. }) = clone.map(|breaking| &**breaking) {
            self.clones = [clones[0] + above, clones[1] + below];
        }
        let bottom = self.bottom;
        let mut plan = self.inner_plan(fragment, top);
        if clone.is_some_and(|breaking| !breaking.grows) && !fragment.style.border_box {
            plan.growth = self.spread(fragment, top);
        }
        self.clones = clones;
        if fragment.style.overflow_y != Overflow::Visible {
            self.bottom = bottom;
        }
        self.bottom = self.bottom.max(top + fragment.rect.height + plan.growth);
        plan
    }

    /// How much taller a box of a given height gets by repeating its borders
    /// and padding.
    fn spread(&self, fragment: &Fragment, top: f32) -> f32 {
        let [above, below] = fragment.breaking.as_ref().map_or([0.0; 2], |breaking| breaking.edges);
        let mut rest = fragment.rect.height - above - below;
        let mut y = top + above;
        while rest > self.end(y) - y + SLACK && self.end(y) > y {
            rest -= self.end(y) - y;
            y = self.next(y);
        }
        y + rest + below - top - fragment.rect.height
    }

    fn inner_plan(&mut self, fragment: &Fragment, top: f32) -> Plan {
        let mut plan = Plan::default();
        let breaking = fragment.breaking.as_ref();
        let (old, new) = match breaking {
            Some(breaking) if let Some(strips) = &breaking.columns => {
                let above = breaking.edges[0];
                let filled = self.layout.fill_strips(strips, Some((self, top + above)));
                let ends = (above + strips.natural, above + filled.height);
                plan.filled = Some(filled);
                ends
            }
            Some(breaking) if !breaking.lines.is_empty() => {
                self.lines(fragment, &breaking.lines, top, &mut plan)
            }
            Some(breaking) if breaking.stacks => self.stack(fragment, top, &mut plan),
            _ => self.rows(fragment, top, &mut plan),
        };
        let height = fragment.rect.height;
        if fragment.children.is_empty() && plan.filled.is_none() {
            let end = self.end(top);
            if top + height > end + SLACK {
                self.shortage = self.shortage.min(top + height - end);
            }
        }
        if breaking.is_none_or(|breaking| breaking.grows) {
            let below = breaking.map_or(0.0, |breaking| breaking.edges[1]);
            let is_free = fragment.style.min_height == Size::Auto;
            plan.growth = if is_free { new - old } else { (new - (height - below).max(old)).max(0.0) };
        }
        plan
    }

    /// Plans for a child, if it can be cut.
    fn inside(&mut self, child: &Fragment, y: f32) -> Option<Plan> {
        (!is_solid(child)).then(|| self.plan(child, y))
    }

    /// Where the content of a box ended, and where it does now.
    fn lines(&mut self, fragment: &Fragment, lines: &[LineSpan], top: f32, plan: &mut Plan) -> (f32, f32) {
        let count = lines.len();
        let has_rows = fragment.breaking.as_ref().is_some_and(|breaking| breaking.has_rows);
        let [orphans, widows] = if has_rows { [1, 1] } else { together(&fragment.style) };
        let mut shifts = Vec::with_capacity(count);
        let (mut shift, mut first, mut index) = (0.0, 0, 0);
        while index < count {
            let line = &lines[index];
            let start = top + lines[first].top + shift;
            let end = self.end(start);
            self.tallest = self.tallest.max(line.bottom - line.top);
            if top + line.bottom + shift <= end + SLACK || index == first {
                shifts.push(shift);
                index += 1;
                continue;
            }
            self.shortage = self.shortage.min(top + line.bottom + shift - end);
            let at = index.min(count.saturating_sub(widows));
            if at >= first + orphans {
                index = at;
                shifts.truncate(at);
            }
            first = index;
            let need = lines[index].bottom - lines[index].top;
            shift = self.fitting(start, need) - top - lines[index].top;
        }
        plan.moves.resize_with(fragment.children.len(), Default::default);
        let mut is_line = vec![false; fragment.children.len()];
        for (line, shift) in lines.iter().zip(&shifts) {
            for child in line.children.clone() {
                plan.moves[child].0 = *shift;
                is_line[child] = true;
            }
        }
        let mut reach = (lines[count - 1].bottom, lines[count - 1].bottom + shift);
        for (index, child) in fragment.children.iter().enumerate().filter(|(index, _)| !is_line[*index]) {
            let near = lines.partition_point(|line| line.bottom <= child.rect.y + SLACK).min(count - 1);
            let dy = if is_placed(child) { 0.0 } else { shifts[near] };
            let y = top + child.rect.y + dy;
            let before = (near > 0).then_some(Before { top, bottom: y });
            let y = if is_aside(child) { y } else { self.place(&fragment.children, index, y, before) };
            let inner = self.inside(child, y);
            self.reach(fragment, child, y - top, &inner, &mut reach);
            plan.moves[index] = (y - top - child.rect.y, inner);
        }
        reach
    }

    /// Takes note of where a child ends, if that can make its parent higher.
    fn reach(
        &self,
        parent: &Fragment,
        child: &Fragment,
        y: f32,
        inner: &Option<Plan>,
        reach: &mut (f32, f32),
    ) {
        let bottom = child.rect.y + child.rect.height;
        if !is_aside(child) && bottom <= parent.rect.height + SLACK {
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            *reach = (reach.0.max(bottom), reach.1.max(y + child.rect.height + growth));
        }
    }

    /// Children one after the other.
    fn stack(&mut self, fragment: &Fragment, top: f32, plan: &mut Plan) -> (f32, f32) {
        let mut shift = 0.0;
        let mut before: Option<Before> = None;
        let mut last: Option<&Fragment> = None;
        let mut reach = (0.0, 0.0);
        // How far floats moved, for what goes below them.
        let mut floats: f32 = 0.0;
        for (index, child) in fragment.children.iter().enumerate() {
            if is_aside(child) {
                let dy = if is_placed(child) { 0.0 } else { shift };
                let inner = self.inside(child, top + child.rect.y + dy);
                plan.moves.push((dy, inner));
                continue;
            }
            let is_float = child.style.float != Float::None;
            if child.style.clear != Clear::default() {
                shift = floats.max(shift);
            }
            let mut y = top + child.rect.y + shift;
            let is_forced = last.is_some_and(|last| is_forced_after(last) || is_forced_before(child));
            if let Some(before) = before.filter(|_| is_forced && !is_float) {
                let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                y = self.after(before) + margin.max(0.0);
                self.is_forced = true;
            } else {
                y = self.place(&fragment.children, index, y, before);
            }
            let inner = self.inside(child, y);
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            self.reach(fragment, child, y - top, &inner, &mut reach);
            let moved = y - top - child.rect.y;
            plan.moves.push((moved, inner));
            if is_float {
                floats = floats.max(moved + growth);
                continue;
            }
            shift = moved + growth;
            before = Some(Before { top: y, bottom: y + child.rect.height + growth });
            last = Some(child);
        }
        reach
    }

    /// Children that can be side by side, as in tables and grids.
    fn rows(&mut self, fragment: &Fragment, top: f32, plan: &mut Plan) -> (f32, f32) {
        let children = &fragment.children;
        plan.moves.resize_with(children.len(), Default::default);
        let mut order: Vec<usize> = (0..children.len()).collect();
        order.sort_by(|a, b| children[*a].rect.y.total_cmp(&children[*b].rect.y));
        // Where children ended and do now, by where they ended.
        let mut ends: Vec<(f32, f32)> = Vec::new();
        let (mut passed, mut shift) = (0, 0.0);
        let mut before: Option<Before> = None;
        let mut last: Option<&Fragment> = None;
        let mut reach = (0.0, 0.0);
        for index in order {
            let child = &children[index];
            if is_aside(child) {
                let inner = self.inside(child, top + child.rect.y);
                plan.moves[index] = (if is_placed(child) { 0.0 } else { shift }, inner);
                continue;
            }
            let mut lowest = f32::NEG_INFINITY;
            while let Some((old, new)) = ends.get(passed).filter(|(old, _)| *old <= child.rect.y + SLACK) {
                lowest = lowest.max(new - old);
                before = before.max_by_bottom(Before { top: top + new, bottom: top + new });
                passed += 1;
            }
            if lowest > f32::NEG_INFINITY {
                shift = lowest;
            }
            let mut y = top + child.rect.y + shift;
            let is_forced = is_forced_before(child) || last.is_some_and(is_forced_after);
            y = match before {
                Some(before) if is_forced => self.after(before),
                before => self.place(children, index, y, before),
            };
            last = Some(child);
            let inner = self.inside(child, y);
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            let old = child.rect.y + child.rect.height;
            let at = ends[passed..].partition_point(|(other, _)| *other <= old) + passed;
            ends.insert(at, (old, y - top + child.rect.height + growth));
            self.reach(fragment, child, y - top, &inner, &mut reach);
            plan.moves[index] = (y - top - child.rect.y, inner);
        }
        // Those that end together still do.
        for (child, (dy, inner)) in children.iter().zip(&mut plan.moves) {
            let Some(inner) = inner.as_mut().filter(|_| !is_aside(child)) else { continue };
            if child.breaking.as_ref().is_some_and(|breaking| !breaking.grows) {
                continue;
            }
            let old = child.rect.y + child.rect.height;
            let from = ends.partition_point(|(other, _)| *other < old - SLACK);
            let same = ends[from..].iter().take_while(|(other, _)| *other <= old + SLACK);
            let lowest = same.map(|(_, new)| *new).fold(f32::NEG_INFINITY, f32::max);
            inner.growth = inner.growth.max(lowest - old - *dy);
        }
        reach
    }
}

trait Lowest {
    fn max_by_bottom(self, other: Before) -> Self;
}

impl Lowest for Option<Before> {
    fn max_by_bottom(self, other: Before) -> Self {
        self.filter(|before| before.bottom >= other.bottom).or(Some(other))
    }
}

/// Whether a box has a place of its own, which does not depend on the flow.
fn is_placed(fragment: &Fragment) -> bool {
    let inset = &fragment.style.inset;
    fragment.style.position.leaves_flow()
        && !matches!(fragment.content, FragmentContent::OutOfFlow(_))
        && (inset.top != Size::Auto || inset.bottom != Size::Auto)
}

fn together(style: &ComputedStyle) -> [usize; 2] {
    [style.together.orphans, style.together.widows].map(|lines| lines.clamp(1, 1 << 20) as usize)
}

/// Moves everything to where the plan says.
pub fn apply(fragment: &mut Fragment, plan: Plan) {
    let growth = plan.growth;
    fragment.rect.height = (fragment.rect.height + growth).max(0.0);
    if let Some(breaking) = &mut fragment.breaking {
        for line in &mut breaking.lines {
            let dy = plan.moves.get(line.children.start).map_or(0.0, |(dy, _)| *dy);
            (line.top, line.bottom) = (line.top + dy, line.bottom + dy);
        }
    }
    if let FragmentContent::Track(cells) = &mut fragment.content {
        let ends = |y: f32| {
            let rows = fragment.children.iter().zip(&plan.moves);
            let above = rows.filter(|(row, _)| row.rect.y + row.rect.height <= y + SLACK);
            above.map(|(_, (dy, inner))| dy + inner.as_ref().map_or(0.0, |p| p.growth)).fold(0.0, f32::max)
        };
        let moved = cells.iter().map(|cell| {
            let (top, bottom) = (cell.y, cell.y + cell.height);
            let top = top + if top > SLACK { ends(top) } else { 0.0 };
            let bottom =
                bottom + if bottom + growth >= fragment.rect.height - SLACK { growth } else { ends(bottom) };
            Rect { y: top, height: (bottom - top).max(0.0), ..*cell }
        });
        // Few tables have rows that move, and many have a lot of cells.
        if growth != 0.0 || plan.moves.iter().any(|(dy, _)| *dy != 0.0) {
            *cells = moved.collect();
        }
    }
    for (child, (dy, inner)) in fragment.children.iter_mut().zip(plan.moves) {
        child.rect.y += dy;
        if let Some(inner) = inner {
            apply(child, inner);
        }
    }
    if let (Some(filled), Some(breaking)) = (plan.filled, &mut fragment.breaking) {
        let origin = breaking.columns.take().map_or([0.0; 2], |strips| strips.origin);
        breaking.has_rows = true;
        filled.put(origin, &mut fragment.children, &mut breaking.lines);
    }
}
