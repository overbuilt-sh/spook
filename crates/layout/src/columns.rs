//! Columns: <https://drafts.csswg.org/css-multicol/>, and cutting content in
//! pieces: <https://drafts.csswg.org/css-break/>
//!
//! The content is laid out once, as one tall strip that is as wide as a column.
//! A plan then moves down whatever must not be cut, and the strip is cut into
//! columns. Finding the height that balances them only takes more plans.
//!
//! Known gaps: columns inside columns are never cut, padding and borders are,
//! margins between boxes that go across all columns do not collapse, such boxes
//! lose the opacity and the like of what they are in, `contain: size` ignores
//! columns, headers of tables do not repeat, and `box-decoration-break: clone`.

use crate::block::{Contents, Intrinsic, Layout};
use crate::boxes::{BoxContent, BoxNode};
use crate::floats::Flow;
use crate::fragment::{Cut, FragmentContent};
use crate::position::Surroundings;
use crate::table::{Border, Segment};
use crate::{Fragment, Rect};
use spook_css::columns::{ColumnFill, ColumnStyle};
use spook_css::{BorderStyle, Clear, ComputedStyle, Display, Edges, Float, Size};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

/// More columns than this are not told apart.
const MAX_COLUMNS: usize = 1000;
/// How many heights are tried to balance columns.
const MAX_TRIES: u32 = 40;
/// Boxes are no longer cut once there are this many pieces.
const MAX_PIECES: usize = 200_000;
/// Differences that only come from rounding.
const SLACK: f32 = 0.02;

/// What decides where a box can be cut. Only boxes in columns have this.
#[derive(Clone, Debug, Default)]
pub struct Breaking {
    /// The lines in the box, if it has any.
    pub lines: Vec<LineSpan>,
    /// Whether the children come one after the other.
    pub stacks: bool,
    /// Whether the height follows from the content.
    pub grows: bool,
    /// Whether this is never cut.
    pub solid: bool,
    /// The border and padding below the content.
    pub below: f32,
    /// The margins above and below, if this goes across all columns.
    pub spans: Option<[f32; 2]>,
}

/// A line, relative to the box it is in.
#[derive(Clone, Debug)]
pub struct LineSpan {
    pub children: Range<usize>,
    pub top: f32,
    pub bottom: f32,
}

/// How the content of a box moves so that it can be cut.
#[derive(Default)]
struct Plan {
    /// How far each child moves, and what happens inside of it.
    moves: Vec<(f32, Option<Plan>)>,
    growth: f32,
}

/// Makes plans for columns of one height.
struct Planner {
    height: f32,
    /// The smallest height that would keep something in an earlier column that
    /// did not fit now, less the current one.
    shortage: f32,
    /// The tallest part that has to stay together.
    tallest: f32,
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

fn is_solid(fragment: &Fragment) -> bool {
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

impl Planner {
    fn new(height: f32) -> Self {
        Self { height, shortage: f32::INFINITY, tallest: 0.0 }
    }

    /// Where the column ends that has what starts at `y`.
    fn end(&self, y: f32) -> f32 {
        (((y + SLACK) / self.height).floor() + 1.0) * self.height
    }

    fn is_start(&self, y: f32) -> bool {
        (self.end(y) - self.height - y).abs() <= SLACK
    }

    /// Where the column after a box starts.
    fn after(&self, Before { top, bottom }: Before) -> f32 {
        self.end(top.max(bottom - 3.0 * SLACK))
    }

    /// How much at the top of a box cannot be cut off from the rest.
    fn lead(&self, fragment: &Fragment) -> f32 {
        let height = fragment.rect.height;
        let avoids = fragment.style.breaks.inside.is_avoided() && height <= self.height + SLACK;
        if is_solid(fragment) || avoids {
            return height;
        }
        let Some(breaking) = &fragment.breaking else {
            return fragment.children.iter().map(|cell| cell.rect.y + self.lead(cell)).fold(0.0, f32::max);
        };
        if !breaking.lines.is_empty() {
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
            if need > self.height + SLACK {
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
            return end;
        }
        y
    }

    /// Plans what happens to the content of a box that starts at `top`.
    fn plan(&mut self, fragment: &Fragment, top: f32) -> Plan {
        let mut plan = Plan::default();
        let breaking = fragment.breaking.as_ref();
        let (old, new) = match breaking {
            Some(breaking) if !breaking.lines.is_empty() => {
                self.lines(fragment, &breaking.lines, top, &mut plan)
            }
            Some(breaking) if breaking.stacks => self.stack(fragment, top, &mut plan),
            _ => self.rows(fragment, top, &mut plan),
        };
        let height = fragment.rect.height;
        if fragment.children.is_empty() {
            let end = self.end(top);
            if top + height > end + SLACK {
                self.shortage = self.shortage.min(top + height - end);
            }
        }
        if breaking.is_none_or(|breaking| breaking.grows) {
            let below = breaking.map_or(0.0, |breaking| breaking.below);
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
        let [orphans, widows] = together(&fragment.style);
        let mut shifts = Vec::with_capacity(count);
        let (mut shift, mut first, mut index) = (0.0, 0, 0);
        while index < count {
            let line = &lines[index];
            let end = self.end(top + lines[first].top + shift);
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
            shift = end - top - lines[index].top;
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

fn apply(fragment: &mut Fragment, plan: Plan) {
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
}

/// Cuts boxes in pieces.
struct Cutter {
    /// Where each piece starts.
    starts: Vec<f32>,
    pieces: usize,
}

impl Cutter {
    fn new(starts: Vec<f32>) -> Self {
        Self { starts, pieces: 0 }
    }

    /// For columns of one height, as many as something this tall needs.
    fn columns(height: f32, tall: f32) -> Self {
        let count = ((tall / height).ceil().max(1.0) as usize).min(MAX_COLUMNS);
        Self::new((0..count).map(|index| index as f32 * height).collect())
    }

    fn index(&self, y: f32) -> usize {
        self.starts.partition_point(|start| *start <= y + SLACK).saturating_sub(1)
    }

    /// The pieces of a box whose parent starts at `top`, each with its index
    /// and relative to where that starts. `line` is where its line does.
    fn cut(&mut self, mut fragment: Fragment, top: f32, line: Option<f32>, out: &mut Vec<(usize, Fragment)>) {
        let start = top + fragment.rect.y;
        let end = start + fragment.rect.height;
        let first = self.index(line.unwrap_or(start));
        if line.is_some() || is_solid(&fragment) || self.pieces > MAX_PIECES {
            fragment.rect.y = start - self.starts[first];
            out.push((first, fragment));
            return;
        }
        let last = self.index(end - 3.0 * SLACK).max(first);
        let mut parts: BTreeMap<usize, (Vec<Fragment>, Vec<LineSpan>)> = BTreeMap::new();
        let lines = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.lines));
        let mut lines = lines.unwrap_or_default().into_iter().peekable();
        let mut found = Vec::new();
        for (index, child) in std::mem::take(&mut fragment.children).into_iter().enumerate() {
            while lines.next_if(|line| line.children.end <= index).is_some() {}
            let line = lines.peek().filter(|line| line.children.contains(&index));
            self.cut(child, start, line.map(|line| start + line.top), &mut found);
            for (at, piece) in found.drain(..) {
                let (children, spans) = parts.entry(at.max(first)).or_default();
                let count = children.len();
                children.push(piece);
                let Some(line) = line else { continue };
                let from = self.starts[at];
                let (top, bottom) = (start + line.top - from, start + line.bottom - from);
                match spans.last_mut().filter(|span| (span.top - top).abs() < SLACK / 2.0) {
                    Some(span) => span.children.end = count + 1,
                    None => spans.push(LineSpan { children: count..count + 1, top, bottom }),
                }
            }
        }
        let is_whole = first == last && parts.keys().all(|at| *at == first);
        let cells = match &fragment.content {
            FragmentContent::Track(cells) => Some(cells.clone()),
            _ => None,
        };
        let most = parts.keys().next_back().map_or(last, |at| last.max(*at));
        let (whole, before) = match fragment.cut.take() {
            _ if is_whole => (None, 0.0),
            Some(Cut { whole, at: [_, above] }) => (Some(whole), above),
            None => {
                let mut whole = fragment.clone();
                (whole.rect.x, whole.rect.y, whole.node) = (0.0, 0.0, None);
                (Some(Rc::new(whole)), 0.0)
            }
        };
        self.pieces += most - first + 1;
        for index in first..=most {
            let from = self.starts[index];
            let (mut children, mut spans) = parts.remove(&index).unwrap_or_default();
            if index > last && children.is_empty() {
                continue;
            }
            let y = if index == first { start - from } else { 0.0 };
            let until = match self.starts.get(index + 1) {
                Some(next) if index < last => next - from,
                _ => end - from,
            };
            children.iter_mut().for_each(|child| child.rect.y -= y);
            for span in &mut spans {
                (span.top, span.bottom) = (span.top - y, span.bottom - y);
            }
            let above = (from + y - start).max(0.0);
            let mut piece = Fragment {
                rect: Rect {
                    y,
                    height: if index > last { 0.0 } else { (until - y).max(0.0) },
                    ..fragment.rect
                },
                children,
                cut: whole.clone().map(|whole| Cut { whole, at: [0.0, before + above] }),
                ..fragment.clone()
            };
            if index > first {
                piece.border.top = 0.0;
            }
            if index != last {
                piece.border.bottom = 0.0;
            }
            if let Some(cells) = &cells {
                let height = piece.rect.height;
                let shown = cells.iter().filter_map(|cell| {
                    let (top, bottom) =
                        ((cell.y - above).max(0.0), (cell.y + cell.height - above).min(height));
                    (bottom > top).then_some(Rect { y: top, height: bottom - top, ..*cell })
                });
                piece.content = FragmentContent::Track(shown.collect());
            }
            if let Some(breaking) = &mut piece.breaking {
                breaking.lines = spans;
            }
            out.push((index, piece));
        }
    }
}

/// Takes boxes that go across all columns out of the strip, each with where it
/// starts and ends there, margins included.
fn lift(fragment: &mut Fragment, top: f32, out: &mut Vec<(f32, f32, Fragment)>) {
    if is_solid(fragment) {
        return;
    }
    let top = top + fragment.rect.y;
    let mut index = 0;
    while index < fragment.children.len() {
        let child = &mut fragment.children[index];
        if let Some([above, below]) = child.breaking.as_ref().and_then(|breaking| breaking.spans) {
            let start = top + child.rect.y - above;
            let end = top + child.rect.y + child.rect.height + below;
            out.push((start, end.max(start), fragment.children.remove(index)));
            continue;
        }
        lift(child, top, out);
        index += 1;
    }
}

/// The columns of a box.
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
        let fitting = |own: f32| ((width + gap) / (own.max(1.0) + gap)).floor().clamp(1.0, most) as usize;
        let given = columns.count.map(|count| (count as usize).min(MAX_COLUMNS));
        let count = match (columns.width, given) {
            (Some(own), Some(given)) => fitting(own).min(given),
            (Some(own), None) => fitting(own),
            (None, given) => given.unwrap_or(1),
        };
        let width = ((width + gap) / count as f32 - gap).max(0.0);
        Self { count, width, gap }
    }
}

fn column_gap(style: &ComputedStyle, width: f32) -> f32 {
    if style.flex.normal_gap[1] { style.font_size } else { style.flex.column_gap.resolve(width).max(0.0) }
}

/// The columns of a box, if it has any.
pub fn columns_of(node: &BoxNode) -> Option<&ColumnStyle> {
    node.style.columns.as_deref().filter(|columns| columns.makes_columns() && node.is_plain())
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
        let strip = match &node.content {
            BoxContent::Inlines(items) => self.inline(items, columns.width, height, style, &mut flow),
            BoxContent::Blocks(blocks) => {
                self.stack(blocks, style, (columns.width, height), false, None, &mut flow)
            }
            _ => Contents::default(),
        };
        let mut contents = Contents {
            first_baseline: strip.first_baseline,
            last_baseline: strip.last_baseline,
            ..Contents::default()
        };
        let all = Clear { left: true, right: true };
        let tall = strip.height.max(flow.end(all).unwrap_or(0.0));
        let mut strip = Fragment {
            node: None,
            style: style.clone(),
            rect: Rect { x: 0.0, y: 0.0, width: columns.width, height: tall },
            border: Edges::default(),
            ends: [true; 2],
            content: FragmentContent::Box,
            children: strip.fragments,
            cut: None,
            breaking: Some(Box::new(Breaking {
                lines: strip.lines,
                stacks: true,
                grows: true,
                ..Breaking::default()
            })),
        };
        for child in &mut strip.children {
            self.settle(child, 0.0, 0.0, Surroundings::unknown(style.writing));
        }
        self.cutting.set(was_cutting);

        let mut spanners = Vec::new();
        lift(&mut strip, 0.0, &mut spanners);
        let mut starts = vec![0.0];
        for (start, end, _) in &spanners {
            starts.extend([start.max(starts[starts.len() - 1]), *end]);
        }
        let mut parts = Vec::new();
        let is_empty = strip.children.is_empty() && tall <= SLACK;
        if !is_empty {
            if spanners.is_empty() {
                parts.push((0, strip));
            } else {
                strip.breaking.iter_mut().for_each(|breaking| breaking.solid = false);
                Cutter::new(starts).cut(strip, 0.0, None, &mut parts);
            }
        }
        let mut parts = parts.into_iter().peekable();
        let count = spanners.len();
        for (index, spanner) in spanners.into_iter().map(Some).chain([None]).enumerate() {
            let own_part = parts.next_if(|(at, _)| *at == 2 * index).map(|(_, part)| part);
            // What is behind the box that goes across.
            while parts.next_if(|(at, _)| *at <= 2 * index + 1).is_some() {}
            if let Some(mut part) =
                own_part.filter(|part| part.rect.height > SLACK || !part.children.is_empty())
            {
                part.rect.y = 0.0;
                part.cut = None;
                let room = (height.unwrap_or(limit).min(limit) - contents.height).max(0.0);
                let is_last = index == count;
                self.fill_columns(
                    part,
                    &columns,
                    (own, style, width),
                    (height.is_some(), room, is_last),
                    &mut contents,
                );
            }
            if let Some((start, end, mut spanner)) = spanner {
                let [above, _] = spanner.breaking.as_ref().and_then(|b| b.spans).unwrap_or_default();
                spanner.rect.y = contents.height + above;
                contents.height += end - start;
                contents.fragments.push(spanner);
            }
        }
        contents
    }

    /// Puts a part of the strip in columns, below what is there already.
    fn fill_columns(
        &self,
        mut strip: Fragment,
        columns: &Columns,
        (own, style, width): (&ColumnStyle, &ComputedStyle, f32),
        (is_definite, room, is_last): (bool, f32, bool),
        contents: &mut Contents,
    ) {
        let tall = strip.rect.height;
        let room = own.height.unwrap_or(room);
        let least = (tall / MAX_COLUMNS as f32).max(1.0);
        let fills = own.fill == ColumnFill::Auto && is_last && (is_definite || own.height.is_some());
        let mut height = room.max(least);
        if !fills {
            height = balanced(&strip, columns.count, tall, room).max(least);
        }
        let plan = Planner::new(height).plan(&strip, 0.0);
        apply(&mut strip, plan);
        let mut pieces = Vec::new();
        Cutter::columns(height, strip.rect.height.max(lowest(&strip, 0.0))).cut(
            strip,
            0.0,
            None,
            &mut pieces,
        );
        let used = pieces.iter().map(|(_, piece)| piece.rect.height).fold(0.0, f32::max);
        let row_height = match own.height {
            Some(height) => height,
            None if fills => room,
            None => used,
        };
        let wraps = own.wraps() && pieces.len() > columns.count;
        let row_gap =
            if style.flex.normal_gap[0] { style.font_size } else { style.flex.row_gap.resolve(0.0) };
        let top = contents.height;
        let place = |index: usize| {
            let (row, column) =
                if wraps { (index / columns.count, index % columns.count) } else { (0, index) };
            let x = column as f32 * (columns.width + columns.gap);
            let x = if style.rtl { width - columns.width - x } else { x };
            (x, top + row as f32 * (row_height + row_gap), column)
        };
        let rule = &own.rule;
        let most = pieces.iter().map(|(index, _)| *index).max().unwrap_or(0);
        if rule.width > 0.0 && !matches!(rule.style, BorderStyle::None | BorderStyle::Hidden) {
            let border =
                Border { width: rule.width, style: rule.style, color: rule.color.unwrap_or(style.color) };
            let segments = (1..=most).filter_map(|index| {
                let (x, y, column) = place(index);
                let middle =
                    if style.rtl { x + columns.width + columns.gap / 2.0 } else { x - columns.gap / 2.0 };
                let rect = Rect { x: middle - rule.width / 2.0, y, width: rule.width, height: row_height };
                (column > 0).then_some(Segment { rect, horizontal: false, border })
            });
            let mut style = ComputedStyle::inheriting(style);
            style.display = Display::Block;
            contents.fragments.push(Fragment {
                node: None,
                style: style.into(),
                rect: Rect::default(),
                border: Edges::default(),
                ends: [true; 2],
                content: FragmentContent::Lines(segments.collect()),
                children: Vec::new(),
                cut: None,
                breaking: None,
            });
        }
        contents.height = place(most).1 + row_height;
        for (index, piece) in pieces {
            let (x, y, _) = place(index);
            contents.fragments.extend(piece.children.into_iter().map(|mut child| {
                child.shift([x, y + piece.rect.y]);
                child
            }));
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

/// How far down anything in the flow reaches, which can be below its parent.
fn lowest(fragment: &Fragment, top: f32) -> f32 {
    let top = top + fragment.rect.y;
    let own = top + fragment.rect.height;
    if is_solid(fragment) {
        return own;
    }
    fragment.children.iter().map(|child| lowest(child, top)).fold(own, f32::max)
}

/// The smallest height that fits the strip in this many columns, but not more
/// than there is room for.
fn balanced(strip: &Fragment, count: usize, tall: f32, room: f32) -> f32 {
    // As tall as all the content, only forced breaks matter.
    let whole = tall.max(1.0);
    let mut planner = Planner::new(whole);
    let plan = planner.plan(strip, 0.0);
    let forced = (((tall + plan.growth - SLACK) / whole).ceil()).max(1.0) as usize;
    let round = |height: f32| (height * 64.0).ceil() / 64.0;
    let mut height = round((tall / count as f32).max(planner.tallest.min(whole)));
    if forced > 1 {
        height = round(planner.tallest.min(whole)).max(1.0);
    }
    for tries in 0..MAX_TRIES {
        if height >= room {
            return room;
        }
        if height >= whole {
            break;
        }
        let mut planner = Planner::new(height);
        let plan = planner.plan(strip, 0.0);
        let end = tall + plan.growth;
        if end <= height * count as f32 + SLACK * 2.0 {
            return height;
        }
        let step = if planner.shortage.is_finite() { planner.shortage } else { 0.0 };
        // Not much is gained by being exact after that many steps.
        let least = if tries < MAX_TRIES / 2 { 1.0 / 64.0 } else { whole / MAX_TRIES as f32 };
        height = round(height + step.max(least));
    }
    whole.min(room)
}
