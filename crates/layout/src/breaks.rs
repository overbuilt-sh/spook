//! Where content is cut in pieces: <https://drafts.csswg.org/css-break/>
//!
//! A plan moves down whatever must not be cut, so that everything can then be
//! cut at the same places.
//!
//! Known gap: padding and borders are cut.

use crate::block::Layout;
use crate::columns::{Filled, Strips};
use crate::counts::{self, Work};
use crate::fragment::FragmentContent;
use crate::{Fragment, Rect};
use spook_css::columns::Break;
use spook_css::page::PageFacts;
use spook_css::{Clear, ComputedStyle, Display, Float, Overflow, Position, Size};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::rc::Rc;

/// More columns than this are not told apart.
const MAX_COLUMNS: usize = 1000;
/// Differences that only come from rounding.
pub const SLACK: f32 = 0.02;

/// What decides where a box can be cut. Only boxes in columns have this.
#[derive(Clone, Debug, Default)]
pub struct Breaking {
    /// The lines in the box, or the rows of its columns, if it has any.
    pub lines: Vec<LineSpan>,
    /// How many lines the parts of the same text before and after this one have,
    /// if blocks split an inline box around them. Each such block counts as one.
    pub beside: [usize; 2],
    /// Baselines from the top border when the box stays in one piece.
    pub baselines: [Option<f32>; 2],
    /// Whether those are rows, any of which can stand alone.
    pub has_rows: bool,
    /// Whether the children come one after the other.
    pub stacks: bool,
    /// What is side by side, for flex containers and grids.
    pub groups: Groups,
    /// Whether the height follows from the content.
    pub grows: bool,
    /// Whether the container decided on the height, as for what is stretched.
    pub given: bool,
    /// How high `max-height` lets it get.
    pub limit: Option<f32>,
    /// Whether this is never cut.
    pub solid: bool,
    /// Whether this is the legend over the border of a fieldset.
    pub is_title: bool,
    /// Whether every piece has borders and padding of its own.
    pub clones: bool,
    /// The border and padding above and below the content.
    pub edges: [f32; 2],
    /// How much room the header and the footer of a table take, with the gaps to
    /// what is next to them.
    pub repeats: Option<[f32; 2]>,
    /// The margins above and below, if this goes across all columns.
    pub spans: Option<[f32; 2]>,
    /// How far to move the pieces from where they would be.
    pub moved: [f32; 2],
    /// Whether this is positioned and only just got its place.
    pub is_fresh: bool,
    /// Where this goes past the end of a column, and how far, because of
    /// something in it that cannot be cut.
    pub over: Vec<[f32; 2]>,
    /// Where the rows of a table end in the strip before breaks that are forced.
    pub ended: Vec<f32>,
    /// Where breaks moved the rows of a grid, from the top border.
    pub rows: Vec<MovedRow>,
    /// Children in another column than their place tells, and a place in that.
    pub floors: Vec<(usize, f32)>,
    /// Where in the strip this makes room for floats.
    pub skip: Option<[f32; 2]>,
    /// Content in columns, until there is a place for them.
    pub columns: Option<Box<Strips>>,
}

/// How children go next to each other.
#[derive(Clone, Debug, Default)]
pub enum Groups {
    #[default]
    Unknown,
    Rows(Vec<Row>),
    /// Children one after the other, in lanes that do not depend on each other.
    Lanes(Vec<Vec<usize>>),
    /// Children that can be in several lanes at once, with those.
    Spans(Vec<(usize, Range<usize>)>),
}

/// How far a lane is filled.
#[derive(Clone, Copy)]
struct Lane {
    /// Where the last child ends without breaks and with them, margin included.
    old: f32,
    new: f32,
    /// Where its box starts and ends.
    top: f32,
    bottom: f32,
    last: usize,
    /// How many breaks were forced in it.
    forced: usize,
}

/// Where a row starts and ends without breaks, and where it does with them.
pub type MovedRow = [[f32; 2]; 2];

/// Where something at `y` goes that starts with the row below it, or ends with
/// the one above it.
pub fn moved_edge(rows: &[MovedRow], y: f32, is_end: bool) -> f32 {
    let is_before = |[old, _]: &MovedRow| if is_end { old[0] < y - SLACK } else { old[0] <= y + SLACK };
    match rows.partition_point(is_before).checked_sub(1).map(|at| rows[at]) {
        None => y,
        Some([old, new]) if y >= old[1] - SLACK => new[1] + y - old[1],
        Some([old, new]) => new[0] + y - old[0],
    }
}

/// Takes note of a height that the container of a box decided on.
pub fn stretch(fragment: &mut Fragment, height: f32) {
    fragment.set_height(height);
    if let Some(breaking) = &mut fragment.breaking {
        breaking.given = true;
    }
}

/// Children that start in the same row, relative to the box they are in.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub children: Vec<usize>,
    pub top: f32,
    pub bottom: f32,
    /// Whether children can go on in the rows after this.
    pub is_spanned: bool,
}

impl Row {
    /// Where the first of the children starts.
    fn start(&self, children: &[Fragment]) -> f32 {
        let tops = self.children.iter().map(|index| children[*index].rect.y);
        tops.fold(f32::INFINITY, f32::min).max(self.top)
    }
}

impl Groups {
    /// A child is no longer there.
    pub fn removed(&mut self, gone: usize) {
        let lanes: Vec<&mut Vec<usize>> = match self {
            Groups::Unknown => return,
            Groups::Rows(rows) => rows.iter_mut().map(|row| &mut row.children).collect(),
            Groups::Lanes(lanes) => lanes.iter_mut().collect(),
            Groups::Spans(spans) => {
                spans.retain(|(index, _)| *index != gone);
                spans.iter_mut().for_each(|(index, _)| *index -= usize::from(*index > gone));
                return;
            }
        };
        for children in lanes {
            children.retain(|index| *index != gone);
            children.iter_mut().for_each(|index| *index -= usize::from(*index > gone));
        }
    }

    /// Which row or lane each child is in.
    pub fn owners(&self) -> HashMap<usize, usize> {
        let of = |(at, children): (usize, &Vec<usize>)| {
            children.iter().map(|child| (*child, at)).collect::<Vec<_>>()
        };
        match self {
            Groups::Unknown => HashMap::new(),
            Groups::Rows(rows) => rows.iter().map(|row| &row.children).enumerate().flat_map(of).collect(),
            Groups::Lanes(lanes) => lanes.iter().enumerate().flat_map(of).collect(),
            Groups::Spans(spans) => spans.iter().enumerate().map(|(at, (child, _))| (*child, at)).collect(),
        }
    }

    /// Those of a piece, given which child of the whole box each of its own is
    /// from.
    pub fn in_piece(&self, owners: &HashMap<usize, usize>, from: &[usize], children: &[Fragment]) -> Self {
        let mut parts: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, from) in from.iter().enumerate() {
            if let Some(owner) = owners.get(from) {
                parts.entry(*owner).or_default().push(index);
            }
        }
        let top = |index: &usize| children[*index].rect.y;
        match self {
            Groups::Unknown => Groups::Unknown,
            Groups::Rows(rows) => {
                let row = |(at, own): (usize, Vec<usize>)| Row {
                    top: own.iter().map(top).fold(f32::INFINITY, f32::min),
                    bottom: own.iter().map(|i| top(i) + children[*i].rect.height).fold(0.0, f32::max),
                    is_spanned: rows[at].is_spanned,
                    children: own,
                };
                Groups::Rows(parts.into_iter().map(row).collect())
            }
            Groups::Lanes(_) => {
                let lane = |mut own: Vec<usize>| {
                    own.sort_by(|a, b| top(a).total_cmp(&top(b)));
                    own
                };
                Groups::Lanes(parts.into_values().map(lane).collect())
            }
            Groups::Spans(spans) => {
                let own = |(at, own): (usize, Vec<usize>)| {
                    own.into_iter().map(move |index| (index, spans[at].1.clone()))
                };
                Groups::Spans(parts.into_iter().flat_map(own).collect())
            }
        }
    }

    pub fn move_down(&mut self, by: f32) {
        let Groups::Rows(rows) = self else { return };
        for row in rows {
            (row.top, row.bottom) = (row.top + by, row.bottom + by);
        }
    }
}

/// Moves lines along with what is in them.
pub fn move_lines(lines: &mut [LineSpan], by: f32) {
    for line in lines {
        (line.top, line.bottom) = (line.top + by, line.bottom + by);
    }
}

/// Lines side by side, or what else stays together, relative to the box they
/// are in.
#[derive(Clone, Debug)]
pub struct LineSpan {
    pub children: Range<usize>,
    pub top: f32,
    pub bottom: f32,
    /// From the line's top, so it follows the line through column breaks.
    pub ascent: Option<f32>,
    /// How much goes away above the text if a column starts with this line, and
    /// below it if one ends with it and more lines follow.
    pub trims: [f32; 2],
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

    /// Which column something at `y` is in, if every row has just one.
    fn index(&self, y: f32) -> usize {
        let y = y + SLACK;
        let row = self.rows.partition_point(|[top, _]| *top <= y).max(1) - 1;
        let [top, height] = self.rows[row];
        row + ((y - top) / height) as usize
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
    /// Where columns end that something too tall goes past, and how far. What
    /// follows starts at the top of the next one.
    over: Vec<[f32; 2]>,
    /// Where the rows of a table end before breaks that are forced.
    ended: Vec<f32>,
    /// Where the rows of a grid are.
    rows: Vec<MovedRow>,
    /// Children in another column than their place tells, and a place in that.
    floors: Vec<(usize, f32)>,
    /// Where the box makes room for floats that are above it, but in the columns
    /// after the one where it starts.
    skip: Option<[f32; 2]>,
    /// What is in the box, if its columns have found their place.
    filled: Option<Filled>,
}

/// Room that boxes keep for their borders and padding in every piece, and where
/// there are floats that they go around.
#[derive(Clone, Debug, Default)]
pub struct Clones(Vec<Kept>, Vec<[f32; 2]>);

#[derive(Clone, Copy, Debug)]
struct Kept {
    edges: [f32; 2],
    /// Where the box ends. There is no other piece after that.
    until: f32,
}

impl Clones {
    pub fn push(&mut self, edges: [f32; 2], until: f32) {
        self.0.push(Kept { edges, until });
    }

    pub fn pop(&mut self) {
        self.0.pop();
    }

    /// Leaves out what is between these, from where a column starts.
    pub fn skip(&mut self, range: [f32; 2]) {
        self.1.push(range);
    }

    pub fn end_skip(&mut self) {
        self.1.pop();
    }

    /// Does something without the last of these.
    pub fn without_last<T>(of: &mut T, clones: fn(&mut T) -> &mut Self, act: impl FnOnce(&mut T)) {
        let last = clones(of).0.pop();
        act(of);
        clones(of).0.extend(last);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty() && self.1.is_empty()
    }

    /// How much is kept above and below a break. Above can be more than a whole
    /// column.
    pub fn at(&self, y: f32) -> [f32; 2] {
        let around = self.0.iter().filter(|clone| clone.until > y + SLACK);
        let edges =
            around.fold([0.0; 2], |[above, below], clone| [above + clone.edges[0], below + clone.edges[1]]);
        let skipped = self.1.iter().filter(|[from, to]| *from <= y + SLACK && *to > y + SLACK);
        let skipped = skipped.map(|[_, to]| to - y).fold(0.0, f32::max);
        [edges[0] + skipped, edges[1]]
    }
}

/// The parts of a table that are in every piece of it:
/// <https://drafts.csswg.org/css-tables-3/#repeated-headers>
#[derive(Clone, Copy)]
pub struct Repeats {
    /// Which children they are.
    pub header: Option<usize>,
    pub footer: Option<usize>,
    /// How much room they need.
    pub edges: [f32; 2],
}

impl Repeats {
    /// `room` is how tall the column or the page is where the table starts.
    pub fn new(fragment: &Fragment, on_pages: bool, room: f32) -> Option<Self> {
        let edges = fragment.breaking.as_ref()?.repeats?;
        let is_avoided = if on_pages { Break::is_avoided_on_pages } else { Break::is_avoided_in_columns };
        let is = |child: &Fragment, display: Display| {
            child.style.display == display
                && is_avoided(child.style.breaks.inside)
                && child.rect.height * 4.0 <= room + SLACK
        };
        let children = &fragment.children;
        let header = children.iter().position(|child| is(child, Display::HeaderGroup));
        let footer = children.iter().rposition(|child| is(child, Display::FooterGroup));
        let has_body = children
            .iter()
            .enumerate()
            .any(|(index, child)| is_section(child) && ![header, footer].contains(&Some(index)));
        let kept = |part: Option<usize>, edge: f32| if part.is_some() { edge } else { 0.0 };
        let edges = [kept(header, edges[0]), kept(footer, edges[1])];
        (has_body && (header.is_some() || footer.is_some())).then_some(Self { header, footer, edges })
    }
}

/// Whether this is a header, a footer or other rows of a table.
pub fn is_section(fragment: &Fragment) -> bool {
    !is_aside(fragment) && fragment.style.display.is_row_group()
}

/// How much room the header and the footer among the sections of a table take.
pub fn room_for_repeats(sections: &[Fragment]) -> Option<[f32; 2]> {
    let order: Vec<&Fragment> = sections.iter().filter(|child| is_section(child)).collect();
    let [first, .., last] = order[..] else { return None };
    let is_header = first.style.display == Display::HeaderGroup;
    let is_footer = last.style.display == Display::FooterGroup;
    let end = |section: &Fragment| section.rect.y + section.rect.height;
    let above = if is_header { order[1].rect.y - first.rect.y } else { 0.0 };
    let below = if is_footer { end(last) - end(order[order.len() - 2]) } else { 0.0 };
    (is_header || is_footer).then_some([above, below])
}

/// What is known about pages that differ from others.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pages {
    /// Whether the first page is on the left.
    pub starts_left: bool,
    /// The pages where another name starts.
    pub names: BTreeMap<usize, Option<Rc<str>>>,
    /// Pages that are only there so that the next one is on the right side.
    pub blanks: BTreeSet<usize>,
}

impl Pages {
    /// What selectors ask about a page.
    pub fn facts(&self, index: usize) -> PageFacts<'_> {
        let name = self.names.range(..=index).next_back().and_then(|(_, name)| name.as_deref());
        PageFacts { index, name, is_blank: self.blanks.contains(&index), starts_left: self.starts_left }
    }
}

/// Which breaks matter.
#[derive(Clone, Copy)]
struct Rules {
    is_forced: fn(Break) -> bool,
    is_avoided: fn(Break) -> bool,
}

impl Rules {
    const COLUMNS: Self = Self { is_forced: Break::is_column, is_avoided: Break::is_avoided_in_columns };
    const PAGES: Self = Self { is_forced: Break::is_page, is_avoided: Break::is_avoided_on_pages };

    fn is_forced_between(self, first: &Fragment, second: &Fragment) -> bool {
        after_any(first, self.is_forced) || before_any(second, self.is_forced)
    }

    fn is_avoided_between(self, first: &Fragment, second: &Fragment) -> bool {
        (after_any(first, self.is_avoided) || before_any(second, self.is_avoided))
            && !self.is_forced_between(first, second)
    }
}

/// Makes plans for columns of given heights.
pub struct Planner<'a> {
    pub layout: &'a Layout<'a>,
    pub cuts: Cuts,
    /// How much of each column boxes that are cut keep for their borders and
    /// padding.
    clones: Clones,
    /// The smallest height that would keep something in an earlier column that
    /// did not fit now, less the current one.
    pub shortage: f32,
    /// The tallest part that has to stay together.
    pub tallest: f32,
    /// How far down anything goes.
    pub bottom: f32,
    /// How often anything went to another column because it had to.
    pub forced: usize,
    /// How many columns this is in.
    pub depth: u32,
    /// Set if these are pages and not columns.
    pub pages: Option<Pages>,
    /// Whether `text-box-trim` counts where columns start and where they end.
    pub trims: [bool; 2],
    rules: Rules,
    /// How much room what follows the next box needs, if it should not go to
    /// another column than the end of that box.
    follower: f32,
    /// Where the current box is without any breaks.
    origin: f32,
    /// The floats in the same formatting context so far.
    floats: Vec<FloatEnd>,
    /// Where the rows of the current table end before breaks that are forced.
    ended: Vec<f32>,
    /// Where the column starts that what is next cannot be above of.
    floor: f32,
    /// Whether the next box is at the end of a column, see `hangs`.
    is_hanging: bool,
}

/// Where a float ends, margins included.
struct FloatEnd {
    old: f32,
    new: f32,
    /// Where it would start, if it went to another column.
    left: Option<f32>,
    /// Where it starts.
    top: f32,
    side: Float,
}

/// A float that went to another column.
struct MovedFloat {
    /// Where it would start, and where it starts and ends now.
    left: f32,
    top: f32,
    bottom: f32,
}

/// How much of what starts at a place has to stay together.
#[derive(Clone, Copy)]
struct Need {
    height: f32,
    /// The same with all of the last part, which would be better.
    wanted: f32,
    /// The same if a column ends in the last part, which can be cut then.
    kept: f32,
}

impl Need {
    fn new(height: f32) -> Self {
        Self { height, wanted: height, kept: height }
    }

    /// Adds what comes next, `gap` below the start. It has to begin there, even
    /// if it can be cut anywhere.
    fn with(gap: f32, lead: f32, height: f32) -> Self {
        let needed = gap + lead.max(4.0 * SLACK);
        Self { height: needed, wanted: needed.max(gap + height), kept: needed }
    }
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
        || fragment.breaking.as_ref().is_some_and(|breaking| breaking.is_title)
        // The marker of a list item.
        || (fragment.breaking.is_none()
            && fragment.node.is_none()
            && matches!(fragment.content, FragmentContent::Box))
        || is_empty_line(fragment)
}

/// Whether a box only gives a place to the ends of inline boxes, with nothing in
/// them. Such a line does not exist, so there is no break next to it either:
/// <https://drafts.csswg.org/css-inline-3/#invisible-line-boxes>
fn is_empty_line(fragment: &Fragment) -> bool {
    let is_end = |child: &Fragment| {
        let style = &child.style;
        matches!(child.content, FragmentContent::Box)
            && style.display == Display::Inline
            && !style.is_item
            && !style.position.leaves_flow()
            && style.float == Float::None
    };
    fragment.node.is_none()
        && fragment.rect.height <= SLACK
        && !fragment.children.is_empty()
        && fragment.breaking.as_ref().is_some_and(|own| own.lines.iter().all(|line| line.ascent.is_none()))
        && fragment.children.iter().all(is_end)
}

/// The margin above a box in one of this width, with those that collapse with it.
fn margin_above(mut fragment: &Fragment, mut width: f32) -> f32 {
    let mut margin = 0.0_f32;
    loop {
        margin = margin.max(fragment.style.margin.top.resolve(width).unwrap_or(0.0));
        width = fragment.rect.width;
        let stacks = fragment.breaking.as_ref().is_some_and(|breaking| breaking.stacks);
        let is_in_flow = |child: &&Fragment| !is_aside(child) && child.style.float == Float::None;
        // Margins that do not collapse are above the box in there instead.
        match fragment.children.iter().find(is_in_flow) {
            Some(first) if stacks && first.is_box() && first.rect.y.abs() <= SLACK => fragment = first,
            _ => return margin,
        }
    }
}

pub fn is_solid(fragment: &Fragment) -> bool {
    let style = &fragment.style;
    !fragment.is_box()
        || (style.display == Display::Inline && !style.is_item)
        || (fragment.breaking.is_none() && matches!(fragment.content, FragmentContent::Box))
        || fragment.breaking.as_ref().is_some_and(|breaking| breaking.solid)
}

/// Whether the room below the children of a box, which end at `end`, is only the
/// margin of one of them. Lanes of a given size can leave more.
fn is_margin_below(fragment: &Fragment, end: f32, room: f32) -> bool {
    let is_last = |child: &&Fragment| (child.rect.y + child.rect.height - end).abs() <= SLACK;
    let margin = |child: &Fragment| child.style.margin.bottom.resolve(fragment.rect.width).unwrap_or(0.0);
    let last = fragment.children.iter().filter(|child| goes_on(child)).filter(is_last);
    last.map(margin).fold(0.0, f32::max) >= room - SLACK
}

/// How much has to follow the last child, if `follower` has to follow the box.
/// Borders and padding are never cut off from what they are right below.
fn tail(fragment: &Fragment, end: f32, follower: f32) -> f32 {
    let edge = fragment.breaking.as_ref().map_or(0.0, |breaking| breaking.edges[1]);
    let rest = fragment.rect.height - end;
    let is_edge = rest > SLACK && rest <= edge + SLACK;
    if follower > 0.0 || is_edge { rest.max(0.0) + follower } else { 0.0 }
}

/// Whether a child is in the flow.
pub(super) fn goes_on(child: &Fragment) -> bool {
    !is_aside(child) && child.style.float == Float::None
}

/// Whether a child can only start where floats before it end.
fn goes_below(child: &Fragment) -> bool {
    child.style.clear != Clear::default() || keeps_floats(child)
}

/// Whether floats in a box do not reach out of it, nor others into it.
fn keeps_floats(fragment: &Fragment) -> bool {
    let style = &fragment.style;
    style.float != Float::None
        || style.position.leaves_flow()
        || style.is_item
        || !matches!(style.display, Display::Block | Display::Inline | Display::ListItem)
        || style.overflow_y != Overflow::Visible
        || style.columns.as_deref().is_some_and(|columns| columns.count.is_some() || columns.width.is_some())
}

/// The children that decide what goes before or after a box.
fn in_flow(fragment: &Fragment) -> impl DoubleEndedIterator<Item = &Fragment> {
    let has_lines = fragment.breaking.as_ref().is_some_and(|breaking| !breaking.lines.is_empty());
    let children = if has_lines || is_solid(fragment) { &[] } else { &*fragment.children };
    // Columns of tables are only behind the rows.
    let is_column = |child: &&Fragment| matches!(child.style.display, Display::Column | Display::ColumnGroup);
    children.iter().filter(move |child| goes_on(child) && !is_column(child))
}

/// Whether there is anything that decides how high a box gets.
fn has_content(fragment: &Fragment) -> bool {
    !fragment.children.is_empty()
        || fragment.breaking.as_ref().is_some_and(|breaking| breaking.columns.is_some())
}

/// Whether this holds for what a box or the first ones in it say about the
/// place before it: <https://drafts.csswg.org/css-break/#break-propagation>
fn before_any(mut fragment: &Fragment, is: fn(Break) -> bool) -> bool {
    loop {
        if is(fragment.style.breaks.before) {
            return true;
        }
        let groups = fragment.breaking.as_deref().map(|breaking| &breaking.groups);
        let before = |index: &usize| before_any(&fragment.children[*index], is);
        if fragment.style.display == Display::Row {
            return in_flow(fragment).any(|cell| before_any(cell, is));
        }
        match groups {
            Some(Groups::Rows(rows)) => {
                return rows.first().is_some_and(|row| row.children.iter().any(before));
            }
            Some(Groups::Lanes(lanes)) => return lanes.iter().filter_map(|lane| lane.first()).any(before),
            _ => {}
        }
        let Some(first) = in_flow(fragment).next() else { return false };
        fragment = first;
    }
}

/// The same for the place after a box.
fn after_any(mut fragment: &Fragment, is: fn(Break) -> bool) -> bool {
    loop {
        if is(fragment.style.breaks.after) {
            return true;
        }
        let groups = fragment.breaking.as_deref().map(|breaking| &breaking.groups);
        let after = |index: &usize| after_any(&fragment.children[*index], is);
        if fragment.style.display == Display::Row {
            return in_flow(fragment).any(|cell| after_any(cell, is));
        }
        match groups {
            Some(Groups::Rows(rows)) => {
                return rows.last().is_some_and(|row| row.children.iter().any(after));
            }
            Some(Groups::Lanes(lanes)) => return lanes.iter().filter_map(|lane| lane.last()).any(after),
            _ => {}
        }
        let Some(last) = in_flow(fragment).next_back() else { return false };
        fragment = last;
    }
}

/// The name of the page that a box starts on, or ends on:
/// <https://drafts.csswg.org/css-page-3/#using-named-pages>
pub fn page_name(mut fragment: &Fragment, at_end: bool) -> &Option<Rc<str>> {
    while let Some(breaking) = &fragment.breaking {
        let mut children = in_flow(fragment);
        let child = match &breaking.columns {
            Some(strips) => {
                if at_end {
                    strips.last()
                } else {
                    strips.first()
                }
            }
            None if !breaking.stacks => None,
            None => {
                if at_end {
                    children.next_back()
                } else {
                    children.next()
                }
            }
        };
        let Some(child) = child else { break };
        fragment = child;
    }
    &fragment.style.page
}

impl Plan {
    /// Takes note of what goes past the end of a column.
    fn go_past(&mut self, end: f32, by: f32) {
        match self.over.iter_mut().find(|[other, _]| (other - end).abs() < SLACK) {
            Some([_, most]) => *most = most.max(by),
            None => self.over.push([end, by]),
        }
    }
}

impl<'a> Planner<'a> {
    pub fn new(layout: &'a Layout<'a>, cuts: Cuts, depth: u32) -> Self {
        let shortage = f32::INFINITY;
        Self {
            layout,
            cuts,
            clones: Clones::default(),
            shortage,
            tallest: 0.0,
            bottom: 0.0,
            forced: 0,
            depth,
            pages: None,
            trims: [true; 2],
            rules: Rules::COLUMNS,
            follower: 0.0,
            origin: 0.0,
            floats: Vec::new(),
            ended: Vec::new(),
            floor: 0.0,
            is_hanging: false,
        }
    }

    /// The same for pages, each of which is a row.
    pub fn for_pages(layout: &'a Layout<'a>, cuts: Cuts, pages: Pages) -> Self {
        Self { pages: Some(pages), trims: [false; 2], rules: Rules::PAGES, ..Self::new(layout, cuts, 0) }
    }

    /// Whether something else than a break value puts these on different pages.
    fn changes_name(&self, first: &Fragment, second: &Fragment) -> bool {
        self.pages.is_some() && page_name(first, true) != page_name(second, false)
    }

    /// Goes to the next column, or the next page on the right side, because
    /// that is what is asked for between these.
    fn turn_over(&mut self, before: Before, first: &[&Fragment], second: &[&Fragment]) -> f32 {
        let is_asked =
            |first: &&Fragment| second.iter().any(|next| self.rules.is_forced_between(first, next));
        // Without anything on this page yet, it can as well get another name.
        let is_new = self.is_start(before.bottom) && !first.iter().any(is_asked);
        let y = if is_new { before.bottom } else { self.after(before) };
        self.forced += 1;
        let mut index = self.index(y);
        let Some(pages) = &mut self.pages else { return y };
        let starts_left = pages.starts_left;
        let side = |found: &dyn Fn(fn(Break) -> bool) -> bool| {
            let is_left = found(|at| at == Break::Left) || starts_left && found(|at| at == Break::Recto);
            let is_left = is_left || !starts_left && found(|at| at == Break::Verso);
            let is_right = found(|at| at == Break::Right) || !starts_left && found(|at| at == Break::Recto);
            let is_right = is_right || starts_left && found(|at| at == Break::Verso);
            (is_left || is_right).then_some(is_left)
        };
        // The last one in the document counts.
        let side = side(&|is| second.iter().any(|next| before_any(next, is)))
            .or_else(|| side(&|is| first.iter().any(|last| after_any(last, is))));
        let is_blank = side.is_some_and(|is_left| is_left != pages.facts(index).is_left());
        if is_blank {
            pages.blanks.insert(index);
            index += 1;
        }
        if let ([first], [second]) = (first, second) {
            let name = page_name(second, false);
            if page_name(first, true) != name {
                pages.names.insert(index, name.clone());
            }
        }
        let y = if is_blank { self.next(y) } else { y };
        // That page is there even if nothing on it has a height.
        self.bottom = self.bottom.max(y + 4.0 * SLACK);
        y
    }

    /// Where the column starts and ends that has what starts at `y`, which can
    /// be above it.
    fn column(&self, y: f32) -> [f32; 2] {
        self.cuts.column(y.max(self.floor))
    }

    /// Which column that is.
    fn index(&self, y: f32) -> usize {
        self.cuts.index(y.max(self.floor))
    }

    /// Takes note of a child that starts above the column that it is in, as
    /// negative margins can do.
    fn keep_in_column(&mut self, child: usize, y: f32, plan: &mut Plan) {
        if y < self.floor - SLACK {
            plan.floors.push((child, self.floor));
            self.bottom = self.bottom.max(self.floor + 4.0 * SLACK);
        }
    }

    /// Where content has to end that starts at `y`.
    pub fn end(&self, y: f32) -> f32 {
        let end = self.column(y)[1];
        end - self.clones.at(end)[1]
    }

    /// Where content can start in the column after that.
    pub fn next(&self, y: f32) -> f32 {
        let end = self.column(y)[1];
        end + self.clones.at(end)[0]
    }

    pub fn is_start(&self, y: f32) -> bool {
        let start = self.column(y)[0];
        y - start - self.clones.at(start)[0] <= SLACK
    }

    /// The next place with room for something this tall. Rows after the first
    /// one can have taller columns.
    fn fitting(&self, y: f32, need: f32) -> f32 {
        let mut y = self.next(y);
        let last = self.cuts.last_row();
        let most = self.end(last) - last - self.clones.at(last)[0];
        while need <= most + SLACK && y < last - SLACK && y + need > self.end(y) + SLACK {
            y = self.next(y);
        }
        y
    }

    /// How much fits in a column at most.
    pub fn most(&self) -> f32 {
        let [above, below] = self.clones.at(0.0);
        (self.cuts.tallest() - above - below).max(1.0)
    }

    /// Where the column after a box starts.
    fn after(&self, Before { top, bottom }: Before) -> f32 {
        self.next(top.max(bottom - 3.0 * SLACK))
    }

    /// How much at the top of a box cannot be cut off from the rest.
    pub fn lead(&self, fragment: &Fragment) -> f32 {
        let height = fragment.rect.height;
        let lead = self.inner_lead(fragment);
        // Content below the end of a box does not decide where that goes.
        let breaking = fragment.breaking.as_ref();
        let is_fixed = breaking.is_some_and(|breaking| !breaking.grows && breaking.lines.is_empty());
        if is_fixed { lead.min(height) } else { lead }
    }

    /// The same if lines do not have to stay together.
    fn least(&self, fragment: &Fragment) -> f32 {
        let is_avoided = (self.rules.is_avoided)(fragment.style.breaks.inside);
        let Some(breaking) = fragment.breaking.as_ref().filter(|_| !is_avoided && !is_solid(fragment)) else {
            return self.lead(fragment);
        };
        if let Some(line) = breaking.lines.first() {
            return line.bottom - self.trims(&breaking.lines, 0)[1];
        }
        match in_flow(fragment).next() {
            Some(first) if breaking.stacks => first.rect.y + self.least(first),
            _ => self.lead(fragment),
        }
    }

    /// Whether something can rather start at `y`, right after what it should
    /// not be cut off from, if at least this much of it fits there. Orphans and
    /// widows matter less than that.
    fn stays(&self, y: f32, before: Before, least: f32) -> bool {
        self.index(y) == self.index(before.bottom - 3.0 * SLACK) && y + least <= self.end(y) + SLACK
    }

    /// Where the first break is that is forced in a box, if there is any on the
    /// first page or in the first column.
    fn first_part(&self, fragment: &Fragment) -> Option<f32> {
        let mut last: Option<&Fragment> = None;
        for child in in_flow(fragment) {
            if last.is_some_and(|last| self.rules.is_forced_between(last, child)) {
                return Some(child.rect.y);
            }
            if child.rect.y > self.most() {
                return None;
            }
            if let Some(part) = self.first_part(child) {
                return Some(child.rect.y + part);
            }
            last = Some(child);
        }
        None
    }

    fn inner_lead(&self, fragment: &Fragment) -> f32 {
        let height = fragment.rect.height;
        if is_solid(fragment) {
            return height;
        }
        if (self.rules.is_avoided)(fragment.style.breaks.inside) {
            // Nothing has to stay together with what is after a forced break.
            let height = self.first_part(fragment).map_or(height, |part| part.min(height));
            // If it is too tall, it should at least start at the top.
            return if height <= self.most() + SLACK { height } else { self.most() };
        }
        let Some(breaking) = &fragment.breaking else {
            // Rows of a table come one after the other, and cells do not.
            let children = &fragment.children;
            let order: Vec<usize> = (0..children.len()).filter(|at| !is_aside(&children[*at])).collect();
            let Some(first) = order.first().filter(|_| fragment.style.display != Display::Row) else {
                let leads = order.iter().map(|at| children[*at].rect.y + self.lead(&children[*at]));
                return leads.fold(0.0, f32::max);
            };
            return children[*first].rect.y + self.need(children, &order, 0.0, 0.0).height;
        };
        if let Some(strips) = &breaking.columns {
            return breaking.edges[0] + strips.first().map_or(0.0, |first| self.lead(first));
        }
        if Self::has_gap(fragment) {
            return breaking.edges[0];
        }
        if !breaking.lines.is_empty() {
            if breaking.has_rows {
                return breaking.lines[0].top;
            }
            let count = breaking.lines.len();
            let [orphans, widows] = together(fragment);
            let first = if orphans + widows <= count { orphans } else { count };
            let bottom = |at: usize| breaking.lines[at].bottom - self.trims(&breaking.lines, at)[1];
            let last = bottom(first - 1);
            // Nothing keeps lines together that do not fit in any column.
            let last = if last > self.most() + SLACK { bottom(0) } else { last };
            return if first == count { last + tail(fragment, last, 0.0) } else { last };
        }
        let first = fragment.children.iter().position(|child| !is_aside(child));
        let [above, below] = breaking.edges;
        let Some(first) = first else {
            return if height <= above + below + SLACK { height } else { above };
        };
        let children = &fragment.children;
        if breaking.stacks {
            // Floats can go to another column alone, and so can what is below.
            let has_float = children[first].style.float != Float::None;
            let mut order = (first..children.len()).skip_while(|index| !goes_on(&children[*index]));
            let next = order.next().filter(|next| !has_float || !goes_below(&children[*next]));
            let Some(first) = next else { return above };
            let order: Vec<usize> = [first].into_iter().chain(order).collect();
            let last = in_flow(fragment).next_back().map_or(0.0, |last| last.rect.y + last.rect.height);
            // It is not known yet where that will be.
            let need = self.need(children, &order, tail(fragment, last, 0.0), 0.0);
            return children[first].rect.y + need.height;
        }
        if let Groups::Rows(rows) = &breaking.groups
            && !rows.is_empty()
        {
            let last = rows.iter().map(|row| row.bottom).fold(0.0, f32::max);
            let follower = tail(fragment, last, 0.0);
            return rows[0].start(children) + self.row_need(children, rows, follower).height;
        }
        let lead = |index: usize| children[index].rect.y + self.lead(&children[index]);
        let row = fragment.children[first].rect.y + SLACK;
        let children = fragment.children.iter().enumerate();
        children
            .filter(|(_, child)| !is_aside(child) && child.rect.y <= row)
            .map(|(index, _)| lead(index))
            .fold(0.0, f32::max)
    }

    /// Whether there is room above the first child or line that a break can be
    /// in, as alignment and floats leave it:
    /// <https://drafts.csswg.org/css-break/#possible-breaks>
    fn has_gap(fragment: &Fragment) -> bool {
        let Some(breaking) = &fragment.breaking else { return false };
        let above = breaking.edges[0] + SLACK;
        if let Some(line) = breaking.lines.first() {
            return !breaking.has_rows && line.top > above;
        }
        let start = |child: &Fragment| {
            child.rect.y - child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0)
        };
        let children = || fragment.children.iter().filter(|child| !is_aside(child));
        match &breaking.groups {
            Groups::Rows(rows) => rows.first().is_some_and(|row| row.top > above),
            Groups::Lanes(_) | Groups::Spans(_) => {
                children().next().is_some() && children().all(|child| start(child) > above)
            }
            // Margins can be those of what is deeper inside.
            Groups::Unknown => {
                breaking.stacks
                    && !fragment.style.flex.align_content.is_normal()
                    && in_flow(fragment).next().is_some_and(|child| start(child) > above)
            }
        }
    }

    /// Whether a box can only stay together with what follows it if all of it
    /// goes along.
    fn is_whole(&self, fragment: &Fragment) -> bool {
        is_solid(fragment) || !has_content(fragment) || self.lead(fragment) >= fragment.rect.height - SLACK
    }

    /// Whether a box can be cut before the last part of it, so that only that has
    /// to go along with what follows. What starts below `end` does not count, as
    /// it is beside what follows and not above.
    fn can_split(&self, fragment: &Fragment, end: f32) -> bool {
        let end = end.min(fragment.rect.height) - SLACK;
        let display = fragment.style.display;
        let is_avoided = (self.rules.is_avoided)(fragment.style.breaks.inside);
        if is_avoided || is_solid(fragment) || display == Display::Row || display.is_grid_lanes() {
            return false;
        }
        let children = &fragment.children;
        let order: Vec<usize> = match fragment.breaking.as_deref() {
            Some(breaking) if breaking.columns.is_some() || breaking.has_rows => return false,
            Some(Breaking { lines, .. }) if !lines.is_empty() => {
                let [orphans, widows] = together(fragment);
                return orphans + widows <= lines.len() && lines[lines.len() - widows].top < end;
            }
            Some(Breaking { groups: Groups::Rows(rows), .. }) => {
                return rows.windows(2).any(|pair| {
                    let [first, second] = [&pair[0], &pair[1]].map(|row| &row.children);
                    let mut first = first.iter().map(|index| &children[*index]);
                    let mut second = second.iter().map(|index| &children[*index]);
                    pair[1].top < end
                        && !first.any(|child| after_any(child, self.rules.is_avoided))
                        && !second.any(|child| before_any(child, self.rules.is_avoided))
                });
            }
            Some(Breaking { groups: Groups::Lanes(lanes), .. }) => match &lanes[..] {
                [lane] => lane.clone(),
                _ => return false,
            },
            Some(Breaking { groups: Groups::Spans(_), .. }) => return false,
            _ => (0..children.len()).collect(),
        };
        let is_column =
            |child: &Fragment| matches!(child.style.display, Display::Column | Display::ColumnGroup);
        let own = order.iter().map(|index| &children[*index]);
        let own = own.filter(|child| goes_on(child) && !is_column(child) && child.rect.y < end);
        let own: Vec<&Fragment> = own.collect();
        (0..own.len()).rev().any(|at| {
            self.can_split(own[at], end - own[at].rect.y)
                || at > 0 && !self.rules.is_avoided_between(own[at - 1], own[at])
        })
    }

    /// How much at the top of a child cannot be cut off from the rest, with what
    /// follows it and should stay with it. `follower` is what follows the last
    /// one, and `room` how much there is until the column ends.
    fn need(&self, children: &[Fragment], order: &[usize], follower: f32, room: f32) -> Need {
        let start = children[order[0]].rect.y;
        let mut last = &children[order[0]];
        let own = Need::new(self.lead(last));
        let mut need = own;
        let mut is_end = true;
        for next in order[1..].iter().map(|index| &children[*index]).filter(|child| goes_on(child)) {
            if self.changes_name(last, next) || !self.rules.is_avoided_between(last, next) {
                is_end = false;
                break;
            }
            if self.can_split(last, f32::INFINITY) {
                // The end of it goes along with what follows.
                is_end = false;
                break;
            }
            need = Need::with(next.rect.y - start, self.lead(next), next.rect.height);
            if need.height > self.most() + SLACK {
                return own;
            }
            last = next;
        }
        let end = last.rect.y + last.rect.height - start;
        // The end of an empty box that is just high can go along without the
        // rest, but only if the column ends in it.
        let is_cut = !is_solid(last) && !has_content(last) && self.lead(last) < last.rect.height - SLACK;
        let is_whole = self.is_whole(last) && !(is_cut && end > room + SLACK);
        if is_end && follower > 0.0 && is_whole {
            let kept = if is_cut { need.height } else { end + follower };
            need = Need { kept, ..Need::new(end + follower) };
        }
        if need.height > self.most() + SLACK { own } else { need }
    }

    /// How much room what follows a child needs, if it has to be close.
    fn follower_of(&self, children: &[Fragment], order: &[usize], follower: f32) -> f32 {
        let child = &children[order[0]];
        let end = child.rect.y + child.rect.height;
        let Some(next) = order[1..].iter().position(|index| goes_on(&children[*index])) else {
            return follower;
        };
        let rest = &order[1 + next..];
        let next = &children[rest[0]];
        if self.changes_name(child, next) || !self.rules.is_avoided_between(child, next) {
            return 0.0;
        }
        let need = self.need(children, rest, follower, f32::INFINITY).height.max(4.0 * SLACK);
        (next.rect.y - end + need).max(0.0)
    }

    /// Finds the place of a child that would start at `y`.
    fn place(
        &mut self,
        children: &[Fragment],
        order: &[usize],
        (y, before): (f32, Option<Before>),
        follower: f32,
    ) -> f32 {
        let mut need = self.need(children, order, follower, self.end(y) - y);
        if before.is_none() {
            // It stays at the start, but the column should have room for more.
            self.tallest = self.tallest.max(need.kept);
            need = Need::new(self.lead(&children[order[0]]));
        }
        self.fitted(need, y, before)
    }

    /// Finds the place of what needs this much room and would start at `y`.
    fn fitted(&mut self, need: Need, mut y: f32, before: Option<Before>) -> f32 {
        let Need { height, wanted, kept } = need;
        self.tallest = self.tallest.max(kept);
        let Some(before) = before else { return y };
        if y > before.bottom + SLACK && y > self.after(before) - SLACK {
            // Margins and gaps end with the column.
            y = self.after(before);
        }
        let start = self.column(y)[0];
        if start > before.bottom - SLACK && start > self.floor + SLACK {
            // It is the first in its column, below what is kept there.
            y = y.max(start + self.clones.at(start)[0]);
        }
        let end = self.end(y);
        if y + height > end + SLACK && !self.is_start(y) {
            self.shortage = self.shortage.min(y + wanted - end);
            return self.fitting(y, height);
        }
        y
    }

    /// How much of a child goes past the end of its column and cannot be cut.
    fn over(&self, child: &Fragment, y: f32, inner: &Option<Plan>, plan: &mut Plan) -> f32 {
        if let Some(inner) = inner {
            inner.over.iter().for_each(|[end, by]| plan.go_past(*end, *by));
            return 0.0;
        }
        if self.pages.is_some() {
            // It goes on where the next page starts.
            return 0.0;
        }
        let end = self.column(y)[1];
        let over = (y + child.rect.height - end).max(0.0);
        if over > SLACK {
            plan.go_past(end, over);
        }
        over
    }

    /// How a box of a given height gets shorter by what goes past the ends of
    /// its columns.
    fn shorten(&self, fragment: &Fragment, top: f32, plan: &mut Plan) -> f32 {
        let known = fragment.breaking.iter().flat_map(|breaking| &breaking.over);
        let whole = fragment.rect.height + known.map(|[_, by]| by).sum::<f32>();
        self.shorten_from(whole, top, plan) - fragment.rect.height
    }

    /// The same for a box that would be this high if nothing went past.
    fn shorten_from(&self, mut height: f32, top: f32, plan: &mut Plan) -> f32 {
        plan.over.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for [end, by] in &mut plan.over {
            *by = by.min(top + height - *end).max(0.0);
            height -= *by;
        }
        plan.over.retain(|[_, by]| *by > SLACK);
        height
    }

    /// Plans what happens to the content of a box that starts at `top`.
    pub fn plan(&mut self, fragment: &Fragment, top: f32) -> Plan {
        let breaking = fragment.breaking.as_ref();
        let clone = breaking.filter(|breaking| breaking.clones);
        let edges = clone.map_or([0.0; 2], |breaking| breaking.edges);
        if clone.is_some() {
            self.clones.push(edges, f32::INFINITY);
        }
        let is_fixed = breaking.is_some_and(|breaking| !breaking.grows) || !has_content(fragment);
        let mut growth = None;
        if is_fixed && !self.clones.is_empty() {
            let is_whole = clone.is_some() && fragment.style.border_box;
            let more = if is_whole { 0.0 } else { self.spread(fragment, top, edges) };
            growth = Some(more);
            if clone.is_some() {
                self.clones.pop();
                self.clones.push(edges, top + fragment.rect.height + more);
            }
        }
        let bottom = self.bottom;
        // Nothing in it goes to an earlier column.
        let floor = self.floor;
        let hangs = std::mem::take(&mut self.is_hanging);
        let start = if hangs { top - 3.0 * SLACK } else { top };
        self.floor = floor.max(self.column(start)[0]);
        let outer = keeps_floats(fragment).then(|| std::mem::take(&mut self.floats));
        let mut plan = self.inner_plan(fragment, top);
        self.floor = floor;
        if let Some(outer) = outer {
            self.floats = outer;
        }
        plan.growth = growth.map_or(plan.growth, |growth| growth + plan.growth);
        if clone.is_some() {
            self.clones.pop();
        }
        if fragment.style.overflow_y != Overflow::Visible {
            self.bottom = bottom;
        }
        self.bottom = self.bottom.max(top + fragment.rect.height + plan.growth);
        plan
    }

    /// Whether a box without a height that starts at `y` is still at the end of the
    /// column before, as its content starts above it.
    fn hangs(&self, fragment: &Fragment, y: f32) -> bool {
        fragment.rect.height <= SLACK
            && self.floor < y - SLACK
            && self.is_start(y)
            && in_flow(fragment).next().is_some_and(|first| first.rect.y < -SLACK)
    }

    /// How much taller a box of a given height gets by repeating its borders
    /// and padding.
    fn spread(&self, fragment: &Fragment, top: f32, [above, below]: [f32; 2]) -> f32 {
        let mut rest = fragment.rect.height - above - below;
        let mut y = top + above;
        for _ in 0..MAX_COLUMNS {
            counts::count(Work::Piece);
            let room = self.end(y) - y;
            if rest <= room + SLACK || room <= 0.0 {
                break;
            }
            rest -= room;
            y = self.next(y);
        }
        y + rest + below - top - fragment.rect.height
    }

    fn inner_plan(&mut self, fragment: &Fragment, top: f32) -> Plan {
        let mut plan = Plan::default();
        let breaking = fragment.breaking.as_deref();
        let follower = std::mem::take(&mut self.follower);
        let (old, new) = match breaking {
            Some(breaking) if let Some(strips) = &breaking.columns => {
                if !self.layout.can_fill(self.depth + 1) {
                    // The columns get their content later, and stay in one piece.
                    return plan;
                }
                let above = breaking.edges[0];
                let filled = self.layout.fill_strips(strips, Some((self, top + above)));
                let ends = (above + strips.natural, above + filled.height);
                plan.filled = Some(filled);
                ends
            }
            Some(breaking) if !breaking.lines.is_empty() => {
                self.lines(fragment, &breaking.lines, (top, follower), &mut plan)
            }
            Some(breaking) if breaking.stacks => {
                let order: Vec<usize> = (0..fragment.children.len()).collect();
                self.stack(fragment, &order, (top, follower), &mut plan)
            }
            Some(Breaking { groups: Groups::Rows(rows), .. }) => {
                self.grid(fragment, rows, (top, follower), &mut plan)
            }
            Some(Breaking { groups: Groups::Lanes(lanes), .. }) => {
                let children = fragment.children.iter().enumerate();
                let aside = children.filter(|(_, child)| is_aside(child)).map(|(index, _)| index).collect();
                let mut reach = (0.0f32, 0.0f32);
                // Lanes go on next to each other, so their breaks do not add up.
                let before = self.forced;
                let mut forced = before;
                let floor = self.floor;
                for lane in lanes.iter().chain([&aside]) {
                    self.forced = before;
                    self.floor = floor;
                    let own = self.stack(fragment, lane, (top, follower), &mut plan);
                    forced = forced.max(self.forced);
                    reach = (reach.0.max(own.0), reach.1.max(own.1));
                }
                self.forced = forced;
                reach
            }
            Some(Breaking { groups: Groups::Spans(spans), .. }) => {
                self.lanes(fragment, spans, top, &mut plan)
            }
            _ => self.rows(fragment, (top, follower), &mut plan),
        };
        let height = fragment.rect.height;
        let floats: &[FloatEnd] = if keeps_floats(fragment) { &self.floats } else { &[] };
        let (old, new) = floats.iter().fold((old, new), |(old, new), float| {
            (old.max(float.old - self.origin), new.max(float.new - top))
        });
        if fragment.children.is_empty() && plan.filled.is_none() {
            let end = self.end(top);
            if top + height > end + SLACK {
                self.shortage = self.shortage.min(top + height - end);
            }
        }
        if breaking.is_none_or(|breaking| breaking.grows) {
            let below = breaking.map_or(0.0, |breaking| breaking.edges[1]);
            let is_free = fragment.style.min_height == Size::Auto;
            let room = height - below;
            let is_given = breaking.is_some_and(|breaking| breaking.given)
                && plan.over.is_empty()
                && (old - room).abs() > SLACK;
            plan.growth = if is_given && old > room {
                // It was not high enough before either.
                0.0
            } else if is_free && !is_given {
                new - old
            } else {
                (new - room.max(old)).max(0.0)
            };
            // A margin below the last child ends with the column.
            let gap = room - old;
            let stacks = fragment.node.is_some()
                && plan.filled.is_none()
                && fragment.style.display != Display::Cell
                && (breaking.is_some_and(|breaking| breaking.stacks && breaking.lines.is_empty())
                    || fragment.style.display.is_grid_lanes() && is_margin_below(fragment, old, gap));
            if is_free && !is_given && stacks && old > 0.0 && gap > SLACK && plan.over.is_empty() {
                let bottom = top + new;
                let rest = (self.end(bottom - 3.0 * SLACK) - bottom).max(0.0);
                plan.growth -= (gap - rest).max(0.0);
            }
            // What is left empty at the end of a column counts as well.
            let past: f32 = plan.over.iter().map(|[_, by]| by).sum();
            if let Some(limit) = breaking.and_then(|breaking| breaking.limit)
                && height + plan.growth + past > limit + SLACK
            {
                plan.growth = self.shorten_from(limit, top, &mut plan) - height;
            }
        } else {
            plan.growth = self.shorten(fragment, top, &mut plan);
        }
        plan
    }

    /// The same for a child that is out of the flow. If that is relative to this
    /// box, it goes across the borders that are repeated.
    fn beside(&mut self, fragment: &Fragment, child: &Fragment, y: f32) -> Option<Plan> {
        if !is_across(fragment, child) {
            return self.inside(child, y);
        }
        let mut plan = None;
        Clones::without_last(self, |planner| &mut planner.clones, |planner| plan = planner.inside(child, y));
        plan
    }

    /// Plans for a child, if it can be cut.
    fn inside(&mut self, child: &Fragment, y: f32) -> Option<Plan> {
        if is_solid(child) {
            self.follower = 0.0;
            return None;
        }
        self.origin += child.rect.y;
        // What is positioned can be anywhere.
        let floor = self.floor;
        if child.style.position.leaves_flow() {
            self.floor = 0.0;
        }
        let plan = self.plan(child, y);
        self.floor = floor;
        self.origin -= child.rect.y;
        Some(plan)
    }

    /// Where a child has to start because of the floats that it is right below
    /// of without any breaks, if there are some.
    fn below_floats(&self, child: &Fragment, y: f32) -> Option<f32> {
        let above = || self.floats.iter().filter(|float| (float.old - self.origin - y).abs() < 0.5);
        let clear = child.style.clear;
        let clears = |float: &FloatEnd| if float.side == Float::Left { clear.left } else { clear.right };
        // If they all went to another column, there is room where they were.
        let left = above().map(|float| float.left.filter(|_| !clears(float)));
        let left = left.reduce(|a, b| Some(a?.min(b?))).flatten();
        let fits = |start: &f32| start + child.rect.height <= self.end(*start) + SLACK;
        let is_whole = child.style.float == Float::None;
        left.filter(|start| is_whole && fits(start)).or(above().map(|float| float.new).reduce(f32::max))
    }

    /// Where a child starts that has to be in more columns than the one where
    /// there is room because floats left it, and what it leaves out.
    fn around_floats(&self, child: &Fragment) -> Option<(f32, [f32; 2])> {
        if child.style.float != Float::None || is_solid(child) {
            return None;
        }
        let floats = self.moved_floats(child.rect.y, child.style.clear)?;
        let found = self.before_floats(&floats, self.lead(child))?;
        (found.0 + child.rect.height > self.end(found.0) + SLACK).then_some(found)
    }

    /// Where a child can start that is right below floats which went to another
    /// column, if at least this much of it fits where they were. The rest has to
    /// leave out where they are now.
    fn before_floats(&self, floats: &[MovedFloat], need: f32) -> Option<(f32, [f32; 2])> {
        let start = floats.iter().map(|float| float.left).reduce(f32::min)?;
        let from = floats.iter().map(|float| float.top).fold(f32::INFINITY, f32::min);
        let to = floats.iter().map(|float| float.bottom).fold(0.0, f32::max);
        let [column, _] = self.column(from);
        let is_later = from - column <= SLACK && self.index(from) > self.index(start);
        (is_later && start + need <= self.end(start) + SLACK).then_some((start, [column, to]))
    }

    /// The floats that end where something is without breaks, unless one of them
    /// is still above it.
    fn moved_floats(&self, y: f32, clear: Clear) -> Option<Vec<MovedFloat>> {
        let above = self.floats.iter().filter(|float| (float.old - self.origin - y).abs() < 0.5);
        let moved = above.map(|float| {
            let clears = if float.side == Float::Left { clear.left } else { clear.right };
            let left = float.left.filter(|_| !clears)?;
            Some(MovedFloat { left, top: float.top, bottom: float.new })
        });
        moved.collect()
    }

    /// How much of a line goes away where a column starts and ends. Layout has
    /// trimmed the end of the last one already, if it is.
    fn trims(&self, lines: &[LineSpan], index: usize) -> [f32; 2] {
        let [above, below] = lines[index].trims;
        let counts = [self.trims[0], self.trims[1] && index + 1 < lines.len()];
        [if counts[0] { above } else { 0.0 }, if counts[1] { below } else { 0.0 }]
    }

    /// Where the content of a box ended, and where it does now.
    fn lines(
        &mut self,
        fragment: &Fragment,
        lines: &[LineSpan],
        (top, follower): (f32, f32),
        plan: &mut Plan,
    ) -> (f32, f32) {
        let count = lines.len();
        let last = &lines[count - 1];
        let follower = tail(fragment, last.bottom, follower);
        let follower = if last.bottom - last.top + follower > self.most() { 0.0 } else { follower };
        let has_rows = fragment.breaking.as_ref().is_some_and(|breaking| breaking.has_rows);
        let [orphans, widows] = if has_rows { [1, 1] } else { together(fragment) };
        // What is before the box is not in the columns after the first.
        let later = if has_rows { 1 } else { lines_together(&fragment.style)[0] };
        if orphans + widows <= count {
            // Columns should be high enough for these, if they can.
            let group = lines[orphans - 1].bottom - self.trims(lines, orphans - 1)[1] - lines[0].top;
            if group <= self.most() + SLACK {
                self.tallest = self.tallest.max(group);
            }
        }
        let mut shifts = Vec::with_capacity(count);
        let (mut shift, mut first, mut index) = (0.0, 0, 0);
        // How far the first line in the current column starts above that.
        let mut lift = 0.0;
        let mut lifted = Vec::new();
        let mut skip = None;
        if Self::has_gap(fragment) {
            // The first line does not have to be in the column where the box
            // starts.
            let old = top + lines[0].top;
            let last = orphans.min(count) - 1;
            let need = lines[last].bottom - self.trims(lines, last)[1] - lines[0].top;
            let (y, range) = self.beside_leading_floats(fragment, lines, need, top);
            (shift, skip) = (y - old, range);
            skip.into_iter().for_each(|range| self.clones.skip(range));
            if need <= self.most() + SLACK && y + need > self.end(y) + SLACK && !self.is_start(y) {
                self.shortage = self.shortage.min(y + need - self.end(y));
                shift = self.fitting(y, need) - old;
            }
        } else {
            // Layout has trimmed what the first column starts with.
            let y = top + lines[0].top;
            let edge = fragment.breaking.as_ref().map_or(0.0, |breaking| breaking.edges[0]);
            if lines[0].top >= edge - SLACK && self.index(y) > 0 && self.is_start(y) {
                lift = self.trims(lines, 0)[0];
                shift = -lift;
            }
        }
        while index < count {
            let line = &lines[index];
            if self.pages.is_some() && index > first {
                let before = top + lines[index - 1].bottom + shift;
                if before > self.end(top + lines[first].top + shift) + SLACK {
                    // What follows a line that is taller than a page starts
                    // right below it.
                    first = index;
                    let y = top + line.top + shift;
                    if y + line.bottom - line.top > self.end(y) + SLACK && !self.is_start(y) {
                        shift = self.fitting(y, line.bottom - line.top) - top - line.top;
                    }
                }
            }
            let start = top + lines[first].top + shift + lift;
            let end = self.end(start);
            let [above, below] = self.trims(lines, index);
            let above = if index == 0 { lift } else { above };
            self.tallest = self.tallest.max(line.bottom - line.top - above - below);
            let mut bottom = top + line.bottom + shift - below;
            if index + 1 == count {
                bottom += follower;
            }
            if bottom <= end + SLACK || index == first {
                shifts.push(shift);
                index += 1;
                continue;
            }
            self.shortage = self.shortage.min(bottom - end);
            let at = index.min(count.saturating_sub(widows));
            if at >= first + if first == 0 { orphans } else { later } {
                index = at;
                shifts.truncate(at);
            }
            first = index;
            let [above, below] = self.trims(lines, index);
            let need = lines[index].bottom - lines[index].top - above - below;
            let y = self.fitting(start, need);
            (lift, shift) = (above, y - above - top - lines[index].top);
            if lift > 0.0 {
                // It is in the column that it starts above of.
                lifted.push((index, y));
            }
        }
        if skip.is_some() {
            self.clones.end_skip();
        }
        let end = self.column(top + lines[first].top + shift + lift)[1];
        let over = (top + lines[count - 1].bottom + shift - end).max(0.0);
        let over = if self.pages.is_some() { 0.0 } else { over };
        if over > SLACK {
            plan.go_past(end, over);
        }
        plan.moves.resize_with(fragment.children.len(), Default::default);
        let mut is_line = vec![false; fragment.children.len()];
        for (line, shift) in lines.iter().zip(&shifts) {
            for child in line.children.clone() {
                plan.moves[child].0 = *shift;
                is_line[child] = true;
            }
        }
        for (line, y) in lifted {
            plan.floors.extend(lines[line].children.clone().map(|child| (child, y)));
        }
        let mut reach = (lines[count - 1].bottom, lines[count - 1].bottom + shift - over);
        for (index, child) in fragment.children.iter().enumerate().filter(|(index, _)| !is_line[*index]) {
            let above = lines.partition_point(|line| line.bottom <= child.rect.y + SLACK);
            // Floats above the first line do not depend on that.
            let is_first = above == 0 && child.rect.y < lines[0].top - SLACK;
            let dy = if is_placed(child) || is_first { 0.0 } else { shifts[above.min(count - 1)] };
            let mut y = top + child.rect.y + dy;
            if child.style.float != Float::None {
                let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                // It follows the floats that it is below of to where they went.
                if let Some(start) = self.below_floats(child, child.rect.y - margin) {
                    y = y.max(start + margin);
                }
                y = self.below_earlier_floats(y, margin);
            }
            let before = (above > 0).then_some(Before { top, bottom: y });
            let is_forced = !is_aside(child) && (self.rules.is_forced)(child.style.breaks.before);
            let y = if is_forced && y > top + SLACK && !self.is_start(y) {
                self.forced += 1;
                self.next(y) + child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0).max(0.0)
            } else if is_aside(child) {
                y
            } else if child.style.float != Float::None {
                self.float(fragment, child, y)
            } else {
                self.place(&fragment.children, &[index], (y, before), 0.0)
            };
            let inner = self.inside(child, y);
            self.reach(fragment, child, y - top, &inner, 0.0, &mut reach);
            if child.style.float != Float::None {
                let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
                self.note_float(fragment, child, (y, y + child.rect.height + growth), None);
            }
            plan.moves[index] = (y - top - child.rect.y, inner);
        }
        reach
    }

    /// Where a float goes that would start at `y`, this far below its margin.
    /// None starts above an earlier one:
    /// <https://drafts.csswg.org/css2/#float-position>
    fn below_earlier_floats(&self, y: f32, margin: f32) -> f32 {
        self.floats.iter().map(|float| float.top + margin).fold(y, f32::max)
    }

    /// Where the first line goes if floats right above it go to another column,
    /// and what the rest leaves out. `need` is how much has to fit.
    fn beside_leading_floats(
        &mut self,
        fragment: &Fragment,
        lines: &[LineSpan],
        need: f32,
        top: f32,
    ) -> (f32, Option<[f32; 2]>) {
        let line = &lines[0];
        let mut floats = self.moved_floats(line.top, Clear::default());
        let mut y = top + line.top;
        for child in fragment.children.iter().filter(|child| child.style.float != Float::None) {
            let [above, below] = [&child.style.margin.top, &child.style.margin.bottom]
                .map(|margin| margin.resolve(fragment.rect.width).unwrap_or(0.0));
            if (child.rect.y + child.rect.height + below - line.top).abs() > 0.5 {
                continue;
            }
            let old = top + child.rect.y;
            let new = self.float(fragment, child, old);
            let bottom = new + child.rect.height + below;
            if new <= old + SLACK {
                floats = None;
            } else {
                y = y.max(bottom);
                let own = MovedFloat { left: old - above, top: new - above, bottom };
                floats = floats.map(|floats| floats.into_iter().chain([own]).collect());
            }
        }
        let height = lines[lines.len() - 1].bottom - line.top;
        match floats.and_then(|floats| self.before_floats(&floats, need)) {
            Some((start, _)) if start + height <= self.end(start) + SLACK => (start, None),
            Some((start, range)) => (start, Some(range)),
            None => (y, None),
        }
    }

    fn note_float(
        &mut self,
        parent: &Fragment,
        float: &Fragment,
        (top, bottom): (f32, f32),
        left: Option<f32>,
    ) {
        let above = float.style.margin.top.resolve(parent.rect.width).unwrap_or(0.0);
        let below = float.style.margin.bottom.resolve(parent.rect.width).unwrap_or(0.0);
        let old = self.origin + float.rect.y + float.rect.height + below;
        self.floats.push(FloatEnd {
            old,
            new: bottom + below,
            left,
            top: top - above,
            side: float.style.float,
        });
    }

    /// Takes note of where a child ends, if that can make its parent higher.
    fn reach(
        &self,
        parent: &Fragment,
        child: &Fragment,
        y: f32,
        inner: &Option<Plan>,
        over: f32,
        reach: &mut (f32, f32),
    ) {
        let bottom = child.rect.y + child.rect.height;
        if !is_aside(child) && bottom <= parent.rect.height + SLACK {
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            *reach = (reach.0.max(bottom), reach.1.max(y + child.rect.height + growth - over));
        }
    }

    /// Finds the place of a float that would start at `y`. Its margins have to
    /// fit as well, and stay with it.
    fn float(&mut self, parent: &Fragment, float: &Fragment, y: f32) -> f32 {
        let margin = &float.style.margin;
        let [above, below] =
            [&margin.top, &margin.bottom].map(|m| m.resolve(parent.rect.width).unwrap_or(0.0));
        let lead = self.lead(float);
        let whole = above + float.rect.height + below;
        let bottom = y + float.rect.height;
        let end = self.end(y) + SLACK;
        // Even if it can be cut, that is not worth it for a margin.
        let is_close = bottom <= end && bottom + below > end;
        let need = if lead >= float.rect.height - SLACK || is_close { whole } else { above + lead };
        let need = Need::new(if need > self.most() + SLACK { above + lead } else { need });
        let y = y - above;
        self.fitted(need, y, Some(Before { top: y, bottom: y })) + above
    }

    /// Children one after the other, in this order.
    fn stack(
        &mut self,
        fragment: &Fragment,
        order: &[usize],
        (top, follower): (f32, f32),
        plan: &mut Plan,
    ) -> (f32, f32) {
        let children = &fragment.children;
        plan.moves.resize_with(children.len(), Default::default);
        let end = order.iter().rev().map(|index| &children[*index]).find(|child| goes_on(child));
        let follower = tail(fragment, end.map_or(0.0, |end| end.rect.y + end.rect.height), follower);
        let mut shift = 0.0;
        let mut before: Option<Before> = None;
        let mut last: Option<&Fragment> = None;
        // Where the last child ends that is not a float.
        let mut end: Option<f32> = None;
        let mut reach = (0.0f32, 0.0f32);
        for (at, index) in order.iter().copied().enumerate() {
            let child = &children[index];
            if is_aside(child) {
                let dy = if is_placed(child) { 0.0 } else { shift };
                let inner = self.beside(fragment, child, top + child.rect.y + dy);
                plan.moves[index] = (dy, inner);
                continue;
            }
            let is_float = child.style.float != Float::None;
            if let Some(end) = end {
                self.floor = self.floor.max(self.column(end - 3.0 * SLACK)[0]);
            }
            let mut y = top + child.rect.y + shift;
            let (mut chained, mut skip) = (None, None);
            if is_float || goes_below(child) {
                let above = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                let above = if is_float { above } else { 0.0 };
                if let Some((start, range)) = self.around_floats(child) {
                    (y, skip) = (start, Some(range));
                    before = before.map(|before| Before { bottom: before.bottom.max(y), ..before });
                } else if let Some(start) = self.below_floats(child, child.rect.y - above) {
                    y = if start < y { start + above } else { y.max(start + above) };
                    // Unlike margins, this does not end with the column.
                    before = before.map(|before| Before { bottom: before.bottom.max(y - above), ..before });
                }
                if is_float {
                    let end = child.rect.y - above + self.origin;
                    let floats = self.floats.iter().filter(|float| (float.old - end).abs() < 0.5);
                    chained = floats.filter_map(|float| float.left).reduce(f32::min);
                    y = self.below_earlier_floats(y, above);
                }
            }
            if before.is_none() && !is_float && self.floats.is_empty() {
                // Margins end with the column.
                let breaking = fragment.breaking.as_ref();
                let edge = top + breaking.map_or(0.0, |breaking| breaking.edges[0]);
                let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                // What alignment leaves free above content does not.
                let is_margin = y - margin <= edge + SLACK
                    || breaking.is_some_and(|breaking| breaking.stacks)
                        && fragment.style.display != Display::Cell
                        && fragment.style.flex.align_content.is_normal();
                if is_margin && y > edge + SLACK && y > self.next(edge) - SLACK {
                    y = self.next(edge);
                }
            }
            let start = y;
            let stacks = fragment.breaking.as_ref().is_none_or(|breaking| breaking.stacks);
            if before.is_none() && !is_float && Self::has_gap(fragment) {
                let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                before = Some(Before { top, bottom: y - margin });
            }
            let is_forced_float = is_float && (self.rules.is_forced)(child.style.breaks.before);
            let forcing = last.filter(|last| {
                is_forced_float
                    || !is_float
                        && (self.rules.is_forced_between(last, child)
                            || stacks && self.changes_name(last, child))
            });
            let is_empty = child.children.is_empty() && child.rect.height <= SLACK && !is_solid(child);
            if let Some(before) = before
                && forcing.is_none()
                && stacks
                && is_empty
                && y > before.bottom + SLACK
                && y > self.after(before) - SLACK
            {
                // The margin around it ends with the column, and goes on for what
                // is next.
                let end = self.column(before.top.max(before.bottom - 3.0 * SLACK))[1] - 3.0 * SLACK;
                plan.moves[index] = (end - top - child.rect.y, None);
                if child.rect.y <= fragment.rect.height + SLACK {
                    reach = (reach.0.max(child.rect.y), reach.1.max(end - top));
                }
                last = Some(child);
                continue;
            }
            if let (Some(before), Some(last)) = (before, forcing) {
                // A negative margin still takes from what collapses with it.
                let own = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                let margin = margin_above(child, fragment.rect.width) + own.min(0.0);
                let start = self.turn_over(before, &[last], &[child]);
                self.floor = self.floor.max(self.column(start)[0]);
                let margin = if self.pages.is_some() { margin.max(0.0) } else { margin };
                y = start + margin;
                self.tallest = self.tallest.max(margin + self.lead(child));
            } else {
                if before.is_none() && !is_float {
                    // It cannot be cut off from the start of the box.
                    let gap = if self.index(y) == self.index(top) { y - top } else { 0.0 };
                    self.tallest = self.tallest.max(gap + self.lead(child));
                }
                if let Some(before) = before.filter(|_| !stacks) {
                    // Gaps end with the column, but margins of items do not.
                    let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                    if y - margin > before.bottom + SLACK && y - margin > self.after(before) - SLACK {
                        y = self.after(before) + margin;
                    }
                }
                let before =
                    before.map(|before| if stacks { before } else { Before { bottom: y, ..before } });
                y = match is_float {
                    true => self.float(fragment, child, y),
                    false => {
                        let new = self.place(children, &order[at..], (y, before), follower);
                        let stays = new > y + SLACK
                            && before.zip(last).is_some_and(|(before, last)| {
                                self.rules.is_avoided_between(last, child)
                                    && self.stays(y, before, self.least(child))
                            });
                        if stays { y } else { new }
                    }
                };
            }
            self.follower = if is_float { 0.0 } else { self.follower_of(children, &order[at..], follower) };
            self.keep_in_column(index, y, plan);
            self.is_hanging = self.hangs(child, y);
            if self.is_hanging {
                plan.floors.push((index, y - 3.0 * SLACK));
            }
            if let Some(before) = before
                && forcing.is_none()
                && is_solid(child)
                && child.rect.height <= SLACK
                && (y - before.bottom).abs() <= SLACK
                && self.is_start(y)
            {
                // It fits at the end of the last column.
                plan.floors.push((index, before.top.max(before.bottom - 3.0 * SLACK)));
            }
            skip.into_iter().for_each(|range| self.clones.skip(range));
            let mut inner = self.inside(child, y);
            if skip.is_some() {
                self.clones.end_skip();
                inner.iter_mut().for_each(|plan| plan.skip = skip);
            }
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            let over = self.over(child, y, &inner, plan);
            self.reach(fragment, child, y - top, &inner, over, &mut reach);
            let moved = y - top - child.rect.y;
            plan.moves[index] = (moved, inner);
            if is_float {
                // If only the one above went to another column, so did this.
                let left = (y > start + SLACK).then_some(start).or(chained);
                self.note_float(fragment, child, (y, y + child.rect.height + growth - over), left);
                if before.is_none() {
                    let next =
                        order[at + 1..].iter().map(|index| &children[*index]).find(|next| goes_on(next));
                    let is_apart =
                        next.is_some_and(|next| goes_below(next) && next.rect.y > child.rect.y + SLACK);
                    let bottom = y + child.rect.height + growth - over;
                    before = is_apart.then_some(Before { top: y, bottom });
                }
                continue;
            }
            shift = moved + growth - over;
            before = Some(Before { top: y, bottom: y + child.rect.height + growth - over });
            end = before.map(|before| before.bottom);
            last = Some(child);
        }
        reach
    }

    /// Rows of children, each of which stays together if it can.
    fn grid(
        &mut self,
        fragment: &Fragment,
        rows: &[Row],
        (top, follower): (f32, f32),
        plan: &mut Plan,
    ) -> (f32, f32) {
        let children = &fragment.children;
        let end_of_all = rows.iter().map(|row| row.bottom).fold(0.0, f32::max);
        let follower = tail(fragment, end_of_all, follower);
        plan.moves.resize_with(children.len(), Default::default);
        let mut ends = Ends::default();
        let mut last: Option<&Row> = None;
        let mut start_of_last = top;
        let mut shift = 0.0;
        for (at, row) in rows.iter().enumerate() {
            shift = ends.pass(row.top).unwrap_or(shift);
            let mut y = top + row.top + shift;
            if let Some(last) = last {
                let bottom = ends.before.map_or(y, |new| top + new);
                // It ends in the column that it is in, even right at the end of
                // that.
                let before = Before { top: start_of_last.max(bottom - 3.0 * SLACK).min(bottom), bottom };
                let [first, second] =
                    [last, row].map(|row| row.children.iter().map(|index| &children[*index]));
                let is_forced = second.clone().any(|child| before_any(child, self.rules.is_forced))
                    || first.clone().any(|child| after_any(child, self.rules.is_forced));
                if is_forced {
                    let [first, second] = [first, second].map(|row| row.collect::<Vec<_>>());
                    y = self.turn_over(before, &first, &second);
                } else {
                    if y > before.bottom + SLACK && y > self.after(before) - SLACK {
                        // Gaps end with the column, but margins do not.
                        y = self.after(before);
                    }
                    let start = row.start(children) - row.top;
                    let need = self.row_need(children, &rows[at..], follower);
                    let new =
                        self.fitted(need, y + start, Some(Before { bottom: y + start, ..before })) - start;
                    let least = || second.clone().map(|child| self.least(child)).fold(0.0, f32::max);
                    let is_avoided = || {
                        first.clone().any(|child| after_any(child, self.rules.is_avoided))
                            || second.clone().any(|child| before_any(child, self.rules.is_avoided))
                    };
                    let stays = new > y + SLACK && is_avoided() && self.stays(y + start, before, least());
                    y = if stays { y } else { new };
                }
            } else {
                let need = self.row_need(children, rows, follower);
                self.tallest = self.tallest.max(need.height);
                if Self::has_gap(fragment) {
                    let start = row.start(children) - row.top;
                    y = self.fitted(need, y + start, Some(Before { top, bottom: y + start })) - start;
                }
            }
            start_of_last = y;
            let floor = self.floor;
            self.floor = floor.max(self.column(y)[0]);
            let mut end = y + row.bottom - row.top;
            let mut lowest = f32::NEG_INFINITY;
            // Where the last one ends without margins, and whether one reaches
            // the end of the row.
            let (mut filled, mut has_margin) = (y, false);
            let past = plan.over.len();
            let before = self.forced;
            let mut forced = before;
            for index in row.children.iter().copied() {
                let child = &children[index];
                let mut own = y + child.rect.y - row.top;
                if child.rect.y > row.start(children) + SLACK {
                    own = self.fitted(Need::new(self.lead(child)), own, Some(Before { top: y, bottom: own }));
                }
                self.forced = before;
                let is_last = at + 1 == rows.len() && child.rect.y + child.rect.height >= end_of_all - SLACK;
                self.follower = if is_last { follower } else { 0.0 };
                self.keep_in_column(index, own, plan);
                let inner = self.inside(child, own);
                forced = forced.max(self.forced);
                let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
                let old = child.rect.y + child.rect.height;
                let over = self.over(child, own, &inner, plan);
                let new = own + child.rect.height + growth - over;
                let below = child.style.margin.bottom.resolve(fragment.rect.width).unwrap_or(0.0);
                if old > row.bottom + SLACK && row.is_spanned {
                    ends.add(old, new - top);
                } else if growth > 0.0 || own > y + child.rect.y - row.top + SLACK {
                    end = end.max(new + below);
                }
                if old <= row.bottom + SLACK || !row.is_spanned {
                    filled = filled.max(new);
                    has_margin |= below > 0.0 && old + below >= row.bottom - SLACK;
                }
                lowest = lowest.max(new + below);
                plan.moves[index] = (own - top - child.rect.y, inner);
            }
            if plan.over.len() > past {
                end = lowest;
            }
            if has_margin && end > filled + SLACK {
                // Margins below end with the column.
                end = end.min(self.end((filled - 3.0 * SLACK).max(y))).max(filled);
            }
            self.forced = forced;
            self.floor = floor;
            plan.rows.push([[row.top, row.bottom], [y - top, end - top]]);
            ends.add(row.bottom, end - top);
            last = Some(row);
        }
        for (index, child) in children.iter().enumerate().filter(|(_, child)| is_aside(child)) {
            plan.moves[index] = (0.0, self.beside(fragment, child, top + child.rect.y));
        }
        ends.align(children, &mut plan.moves);
        (end_of_all, ends.pass(f32::INFINITY).map_or(end_of_all, |_| ends.lowest))
    }

    /// How much at the top of a row has to stay together. `follower` is what
    /// follows the last one.
    fn row_need(&self, children: &[Fragment], rows: &[Row], follower: f32) -> Need {
        let lead = |row: &Row| {
            let start = row.start(children);
            let first = row.children.iter().map(|index| &children[*index]);
            let first = first.filter(|child| child.rect.y <= start + SLACK);
            first.map(|child| self.lead(child)).fold(0.0, f32::max)
        };
        let own = Need::new(lead(&rows[0]));
        let mut need = own;
        let mut last = 0;
        for (at, pair) in rows.windows(2).enumerate() {
            let between = |is: fn(Break) -> bool| {
                pair[0].children.iter().any(|index| after_any(&children[*index], is))
                    || pair[1].children.iter().any(|index| before_any(&children[*index], is))
            };
            if !between(self.rules.is_avoided) || between(self.rules.is_forced) {
                break;
            }
            let start = pair[1].start(children);
            need = Need::with(start - rows[0].start(children), lead(&pair[1]), pair[1].bottom - start);
            if need.height > self.most() + SLACK {
                return own;
            }
            last = at + 1;
        }
        let row = &rows[last];
        let is_whole = || row.children.iter().all(|index| self.is_whole(&children[*index]));
        if last + 1 == rows.len() && follower > 0.0 && is_whole() {
            need = Need::new(row.bottom - rows[0].start(children) + follower);
        }
        if need.height > self.most() + SLACK { own } else { need }
    }

    /// Children in lanes that only depend on each other where something is in
    /// several of them.
    fn lanes(
        &mut self,
        fragment: &Fragment,
        spans: &[(usize, Range<usize>)],
        top: f32,
        plan: &mut Plan,
    ) -> (f32, f32) {
        let children = &fragment.children;
        plan.moves.resize_with(children.len(), Default::default);
        for (index, child) in children.iter().enumerate().filter(|(_, child)| is_aside(child)) {
            plan.moves[index] = (0.0, self.beside(fragment, child, top + child.rect.y));
        }
        let mut order: Vec<&(usize, Range<usize>)> = spans.iter().collect();
        order.sort_by(|(a, _), (b, _)| children[*a].rect.y.total_cmp(&children[*b].rect.y));
        let count = spans.iter().map(|(_, lanes)| lanes.end).max().unwrap_or(0);
        let mut lanes: Vec<Option<Lane>> = vec![None; count];
        let base = self.forced;
        let mut most = 0;
        let mut reach = (0.0, 0.0);
        for (index, range) in order {
            let child = &children[*index];
            let [above, below] = [&child.style.margin.top, &child.style.margin.bottom]
                .map(|margin| margin.resolve(fragment.rect.width).unwrap_or(0.0));
            let mut y = top + child.rect.y;
            let mut before: Option<Before> = None;
            let (mut old, mut new, mut forced) = (f32::NEG_INFINITY, f32::NEG_INFINITY, 0);
            let mut forcing = Vec::new();
            for lane in lanes[range.clone()].iter().flatten() {
                (old, new, forced) = (old.max(lane.old), new.max(lane.new), forced.max(lane.forced));
                if before.is_none_or(|before| before.bottom < lane.bottom) {
                    before = Some(Before { top: lane.top, bottom: lane.bottom });
                }
                let last = &children[lane.last];
                if self.rules.is_forced_between(last, child) {
                    forcing.push(last);
                }
            }
            self.forced = base + forced;
            // It ends in the column that it is in, even right at the end of that.
            let before =
                before.map(|before| Before { top: before.top.max(before.bottom - 3.0 * SLACK), ..before });
            y = match before {
                Some(before) if !forcing.is_empty() => {
                    // A forced break drops the gutter but keeps the item's start margin.
                    let margin = above.max(0.0);
                    self.tallest = self.tallest.max(margin + self.lead(child));
                    self.turn_over(before, &forcing, &[child]) + margin
                }
                Some(_) => self.place(children, &[*index], (y + new - old, before), 0.0),
                None => self.place(children, &[*index], (y, None), 0.0),
            };
            self.follower = 0.0;
            let inner = self.inside(child, y);
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            let over = self.over(child, y, &inner, plan);
            self.reach(fragment, child, y - top, &inner, over, &mut reach);
            let bottom = y + child.rect.height + growth - over;
            let lane = Lane {
                old: top + child.rect.y + child.rect.height + below,
                new: bottom + below,
                top: y,
                bottom,
                last: *index,
                forced: self.forced - base,
            };
            most = most.max(lane.forced);
            lanes[range.clone()].fill(Some(lane));
            plan.moves[*index] = (y - top - child.rect.y, inner);
        }
        self.forced = base + most;
        reach
    }

    /// Children that can be side by side, as in tables and grids.
    fn rows(&mut self, fragment: &Fragment, (top, follower): (f32, f32), plan: &mut Plan) -> (f32, f32) {
        let children = &fragment.children;
        plan.moves.resize_with(children.len(), Default::default);
        let mut order: Vec<usize> = (0..children.len()).collect();
        order.sort_by(|a, b| children[*a].rect.y.total_cmp(&children[*b].rect.y));
        // Only cells and lanes are side by side.
        let display = fragment.style.display;
        let stacks = display != Display::Row && !display.is_grid_lanes();
        let end = order.iter().rev().map(|index| &children[*index]).find(|child| goes_on(child));
        let end = end.map_or(0.0, |end| end.rect.y + end.rect.height);
        let follower = if stacks { tail(fragment, end, follower) } else { 0.0 };
        let mut ends = Ends::default();
        let mut shift = 0.0;
        let mut last: Option<&Fragment> = None;
        let mut reach = (0.0, 0.0);
        let [start, end] = self.column(top);
        let repeats = Repeats::new(fragment, self.pages.is_some(), end - start);
        let mut keeps = false;
        let mut start_of_last = top;
        let ended = display.is_table().then(|| std::mem::take(&mut self.ended));
        for (at, index) in order.iter().copied().enumerate() {
            let child = &children[index];
            let rest = if stacks { &order[at..] } else { &order[at..=at] };
            if is_aside(child) {
                let inner = self.inside(child, top + child.rect.y);
                plan.moves[index] = (if is_placed(child) { 0.0 } else { shift }, inner);
                continue;
            }
            if let Some(repeats) =
                repeats.filter(|repeats| is_section(child) && repeats.header != Some(index))
            {
                let [above, below] = repeats.edges;
                let is_footer = repeats.footer == Some(index);
                if keeps && is_footer {
                    self.clones.pop();
                }
                if !keeps || is_footer {
                    self.clones.push([above, if is_footer { 0.0 } else { below }], f32::INFINITY);
                    keeps = true;
                }
            }
            shift = ends.pass(child.rect.y).unwrap_or(shift);
            // It ends in the column that it is in, even right at the end of that.
            let before = ends.before.map(|new| top + new);
            let before = before.map(|end| Before { top: start_of_last.max(end - 3.0 * SLACK), bottom: end });
            let mut y = top + child.rect.y + shift;
            let forcing = last.filter(|last| self.rules.is_forced_between(last, child));
            y = match (before, forcing) {
                (Some(before), Some(last)) => {
                    self.ended.push(before.bottom);
                    let next = self.turn_over(before, &[last], &[child]);
                    if fragment.style.display.is_grid_lanes() {
                        // A forced break drops the gutter but keeps the item's start margin.
                        let margin = child.style.margin.top.resolve(fragment.rect.width).unwrap_or(0.0);
                        self.tallest = self.tallest.max(margin.max(0.0) + self.lead(child));
                        next + margin.max(0.0)
                    } else {
                        next
                    }
                }
                (before, _) => self.place(children, rest, (y, before), follower),
            };
            last = Some(child);
            start_of_last = y;
            self.follower = self.follower_of(children, rest, follower);
            let inner = self.inside(child, y);
            let growth = inner.as_ref().map_or(0.0, |plan| plan.growth);
            let over = self.over(child, y, &inner, plan);
            ends.add(child.rect.y + child.rect.height, y - top + child.rect.height + growth - over);
            self.reach(fragment, child, y - top, &inner, over, &mut reach);
            plan.moves[index] = (y - top - child.rect.y, inner);
        }
        if keeps {
            self.clones.pop();
        }
        if let Some(outer) = ended {
            plan.ended = std::mem::replace(&mut self.ended, outer);
        }
        ends.align(children, &mut plan.moves);
        reach
    }
}

/// Where children ended and where they do now, by where they ended.
#[derive(Default)]
struct Ends {
    all: Vec<(f32, f32)>,
    passed: usize,
    /// The lowest place where one of those that were passed ends now.
    before: Option<f32>,
    lowest: f32,
}

impl Ends {
    fn add(&mut self, old: f32, new: f32) {
        let at = self.all[self.passed..].partition_point(|(other, _)| *other <= old) + self.passed;
        self.all.insert(at, (old, new));
        self.lowest = self.lowest.max(new);
    }

    /// Goes on to what starts at `y`. Returns how far that moves, if anything
    /// ended before it.
    fn pass(&mut self, y: f32) -> Option<f32> {
        let mut shift: Option<f32> = None;
        while let Some((old, new)) = self.all.get(self.passed).filter(|(old, _)| *old <= y + SLACK) {
            shift = Some(shift.map_or(new - old, |shift| shift.max(new - old)));
            self.before = Some(self.before.map_or(*new, |before| before.max(*new)));
            self.passed += 1;
        }
        shift
    }

    /// Children that ended together still do.
    fn align(&self, children: &[Fragment], moves: &mut [(f32, Option<Plan>)]) {
        for (child, (dy, inner)) in children.iter().zip(moves) {
            let Some(inner) = inner.as_mut().filter(|_| !is_aside(child)) else { continue };
            if child.breaking.as_ref().is_some_and(|breaking| !breaking.grows) {
                continue;
            }
            let old = child.rect.y + child.rect.height;
            let from = self.all.partition_point(|(other, _)| *other < old - SLACK);
            let same = self.all[from..].iter().take_while(|(other, _)| *other <= old + SLACK);
            let lowest = same.map(|(_, new)| *new).fold(f32::NEG_INFINITY, f32::max);
            inner.growth = inner.growth.max(lowest - old - *dy);
        }
    }
}

/// Takes boxes that just got their place out of what stays in one piece, or was
/// cut already, so that they can be cut on their own. Returns those that have
/// to go further up.
///
/// Fixed boxes also leave relatively positioned ones that do not contain them,
/// as those move only after they are cut. `is_moved` is whether there are any
/// around this one.
pub fn hoist(fragment: &mut Fragment, is_whole: bool, is_moved: bool) -> Vec<Fragment> {
    let is_inline = fragment.style.display == Display::Inline && !fragment.style.is_item;
    if is_solid(fragment) && !is_inline && fragment.style.contains_absolute() {
        return Vec::new();
    }
    // What just got its place is cut on its own itself.
    let is_fresh = fragment.breaking.as_ref().is_some_and(|breaking| breaking.is_fresh);
    let is_whole = is_whole && !is_fresh || is_solid(fragment);
    let moved = fragment.breaking.as_ref().map_or([0.0; 2], |breaking| breaking.moved);
    let is_moved = !fragment.style.contains_fixed() && (is_moved || moved != [0.0; 2]);
    let leaves = |inner: &Fragment| is_moved && inner.style.position == Position::Fixed;
    let lines = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.lines));
    let mut lines = lines.unwrap_or_default();
    let mut groups = fragment.breaking.as_mut().map(|breaking| std::mem::take(&mut breaking.groups));
    let mut found = Vec::new();
    let mut index = 0;
    // Where those were that are taken out.
    let mut gone = Vec::new();
    fragment.children.edit(|children| {
        let mut is_in_line = vec![false; if lines.is_empty() { 0 } else { children.len() }];
        for line in &lines {
            counts::count(Work::Line);
            let Range { start, end } = line.children;
            is_in_line.iter_mut().take(end).skip(start).for_each(|is_in| *is_in = true);
        }
        while index < children.len() {
            let place = index + gone.len();
            let is_whole = is_whole || is_in_line.get(place) == Some(&true);
            let child = &mut children[index];
            for mut inner in hoist(child, is_whole, is_moved) {
                inner.rect = inner.rect.translate(child.rect.x, child.rect.y);
                found.push(inner);
            }
            if let Some(breaking) = child.breaking.as_mut().filter(|breaking| breaking.is_fresh) {
                breaking.is_fresh = false;
                if is_whole || leaves(child) {
                    found.push(children.remove(index));
                    groups.iter_mut().for_each(|groups| groups.removed(index));
                    gone.push(place);
                    continue;
                }
            }
            index += 1;
        }
    });
    if let Some(breaking) = &mut fragment.breaking {
        for line in lines.iter_mut().filter(|_| !gone.is_empty()) {
            let after = |index: usize| index - gone.partition_point(|gone| *gone < index);
            line.children = after(line.children.start)..after(line.children.end);
        }
        lines.retain(|line| !line.children.is_empty());
        breaking.lines = lines;
        breaking.groups = groups.unwrap_or_default();
    }
    if is_whole && moved != [0.0; 2] {
        // They are no longer in the box that they move with.
        let contains_fixed = fragment.style.contains_fixed();
        for inner in
            found.iter_mut().filter(|inner| contains_fixed || inner.style.position != Position::Fixed)
        {
            if let Some(breaking) = &mut inner.breaking {
                breaking.moved = [breaking.moved[0] + moved[0], breaking.moved[1] + moved[1]];
            }
        }
    }
    if !is_whole {
        let (rest, own) = found.into_iter().partition(leaves);
        found = rest;
        fragment.children.edit(|children| children.extend::<Vec<_>>(own));
    }
    for inner in found.iter_mut().filter(|inner| leaves(inner)) {
        let inset = &inner.style.inset;
        if inset.left == Size::Auto && inset.right == Size::Auto {
            inner.rect.x += moved[0];
        }
        if inset.top == Size::Auto && inset.bottom == Size::Auto {
            inner.rect.y += moved[1];
        }
    }
    found
}

/// Whether a box has a place of its own, which does not depend on the flow.
pub fn is_placed(fragment: &Fragment) -> bool {
    let inset = &fragment.style.inset;
    fragment.breaking.as_ref().is_some_and(|breaking| breaking.is_title)
        || fragment.style.position.leaves_flow()
            && !matches!(fragment.content, FragmentContent::OutOfFlow(_))
            && (inset.top != Size::Auto || inset.bottom != Size::Auto)
}

fn lines_together(style: &ComputedStyle) -> [usize; 2] {
    [style.together.orphans, style.together.widows].map(|lines| lines.clamp(1, 1 << 20) as usize)
}

/// How many lines of a box have to stay together at its start and at its end.
/// Those next to it in the same block count too:
/// <https://drafts.csswg.org/css-break/#widows-orphans>
fn together(fragment: &Fragment) -> [usize; 2] {
    let beside = fragment.breaking.as_ref().map_or([0; 2], |breaking| breaking.beside);
    let own = lines_together(&fragment.style);
    [0, 1].map(|at| own[at].saturating_sub(beside[at]).max(1))
}

/// Counts the lines around each part of a text that blocks in an inline box
/// split.
pub fn count_beside(fragments: &mut [Fragment]) {
    let lines = |fragment: &Fragment| match &fragment.breaking {
        _ if fragment.is_piece() => 1,
        Some(breaking) => breaking.lines.len(),
        None => 0,
    };
    let is_part = |fragment: &Fragment| fragment.node.is_none() || fragment.is_piece();
    let mut start = 0;
    while start < fragments.len() {
        let rest = &fragments[start..];
        let goes_on = |fragment: &Fragment| is_aside(fragment) || is_part(fragment);
        let end = start + rest.iter().position(|fragment| !goes_on(fragment)).unwrap_or(rest.len());
        let run = &mut fragments[start..end];
        let mut after: usize = run.iter().filter(|part| !is_aside(part)).map(lines).sum();
        let mut before = 0;
        for part in run.iter_mut().filter(|part| !is_aside(part)) {
            let own = lines(part);
            after -= own;
            if let Some(breaking) = &mut part.breaking {
                breaking.beside = [before, after];
            }
            before += own;
        }
        start = end + 1;
    }
}

/// Whether a child is positioned relative to a box that repeats its borders.
pub fn is_across(fragment: &Fragment, child: &Fragment) -> bool {
    fragment.breaking.as_ref().is_some_and(|breaking| breaking.clones)
        && fragment.style.contains_absolute()
        && child.style.position == Position::Absolute
}

/// Moves the collapsed borders of a table along with its rows. Those between
/// rows that are in different columns now are cut in half.
fn move_borders(table: &mut Fragment, moves: &[(f32, Option<Plan>)]) {
    let is_lines = |child: &Fragment| matches!(child.content, FragmentContent::Lines(_));
    let Some(at) = table.children.iter().position(is_lines) else { return };
    // Where each row starts and ends, and where it will.
    let mut rows: Vec<[[f32; 2]; 2]> = Vec::new();
    for (section, (dy, inner)) in table.children.iter().zip(moves).filter(|(child, _)| is_section(child)) {
        for (index, row) in section.children.iter().enumerate().filter(|(_, row)| !is_aside(row)) {
            let own = inner.as_ref().and_then(|plan| plan.moves.get(index));
            let (moved, growth) = own.map_or((0.0, 0.0), |(moved, inner)| {
                (*moved, inner.as_ref().map_or(0.0, |plan| plan.growth))
            });
            let top = section.rect.y + row.rect.y;
            let new = top + dy + moved;
            rows.push([[top, top + row.rect.height], [new, new + row.rect.height + growth]]);
        }
    }
    if rows.iter().all(|[old, new]| old == new) {
        return;
    }
    rows.sort_by(|[a, _], [b, _]| a[0].total_cmp(&b[0]));
    table.children.edit(|children| {
        let child = &mut children[at];
        let base = child.rect.y;
        let FragmentContent::Lines(segments) = &mut child.content else { return };
        let mut moved = Vec::with_capacity(segments.len());
        for segment in segments.iter() {
            let (start, end) = (base + segment.rect.y, base + segment.rect.y + segment.rect.height);
            let mut add = |from: f32, to: f32| {
                let mut part = segment.clone();
                (part.rect.y, part.rect.height) = (from - base, to - from);
                if part.horizontal {
                    part.border.width = part.rect.height;
                }
                moved.push(part);
            };
            if segment.horizontal {
                let center = (start + end) / 2.0;
                let above = rows.partition_point(|[old, _]| old[1] <= center + SLACK);
                let above = above.checked_sub(1).map(|index| rows[index][1][1]);
                let below = rows.get(rows.partition_point(|[old, _]| old[0] < center - SLACK));
                let below = below.map(|[_, new]| new[0]);
                match (above, below) {
                    (Some(above), Some(below)) if (above - below).abs() > SLACK => {
                        add(above + start - center, above);
                        add(below, below + end - center);
                    }
                    (Some(new), _) | (_, Some(new)) => add(new + start - center, new + end - center),
                    _ => add(start, end),
                }
                continue;
            }
            // The part next to each row goes along with that.
            let first = rows.partition_point(|[old, _]| old[1] <= start + SLACK);
            let last = rows.partition_point(|[old, _]| old[0] < end - SLACK);
            let mut part: Option<[f32; 2]> = None;
            for (index, [old, new]) in rows.iter().enumerate().take(last).skip(first) {
                let from = match start - old[0] {
                    // It only reaches into the end of this one.
                    inside if inside > SLACK => new[1] + start - old[1],
                    outside if index == first => new[0] + outside,
                    _ => new[0],
                };
                let to = match end - old[1] {
                    inside if inside < -SLACK => new[0] + end - old[0],
                    outside if index + 1 == last => new[1] + outside,
                    _ => new[1],
                };
                match &mut part {
                    Some([_, bottom]) if (from - *bottom).abs() <= SLACK => *bottom = to,
                    _ => {
                        if let Some([from, to]) = part.replace([from, to]) {
                            add(from, to);
                        }
                    }
                }
            }
            let [from, to] = part.unwrap_or([start, end]);
            add(from, to);
        }
        *segments = moved.into();
    });
}

/// Moves everything to where the plan says.
pub fn apply(fragment: &mut Fragment, plan: Plan) {
    let growth = plan.growth;
    fragment.set_height((fragment.rect.height + growth).max(0.0));
    if let Some(breaking) = &mut fragment.breaking {
        breaking.over = plan.over;
        breaking.ended = plan.ended;
        breaking.floors = plan.floors;
        breaking.skip = plan.skip.or(breaking.skip);
        for [_, [top, bottom]] in &mut breaking.rows {
            (*top, *bottom) = (moved_edge(&plan.rows, *top, false), moved_edge(&plan.rows, *bottom, true));
        }
        if breaking.rows.is_empty() && plan.rows.iter().any(|[old, new]| old != new) {
            breaking.rows = plan.rows.clone();
        }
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
    if fragment.style.display.is_table() {
        move_borders(fragment, &plan.moves);
    }
    let edge = fragment.breaking.as_ref().map_or(0.0, |breaking| breaking.edges[1]);
    let end = fragment.rect.height - growth - edge;
    fragment.children.edit(|children| {
        for (child, (dy, inner)) in children.iter_mut().zip(plan.moves) {
            let Rect { y: top, height, .. } = child.rect;
            if let FragmentContent::OutOfFlow(out) = &mut child.content {
                match &mut out.area {
                    Some(area) => {
                        for (at, is_end) in area[1].iter_mut().zip([false, true]) {
                            *at = at.map(|at| moved_edge(&plan.rows, top + at, is_end) - top);
                        }
                    }
                    // It goes to the end of the box.
                    None if out.align[1] != 0.0 && height > 0.0 && top + height >= end - SLACK => {
                        child.rect.height = (height + growth).max(0.0);
                    }
                    None => {}
                }
            }
            child.rect.y += dy;
            if let Some(inner) = inner {
                apply(child, inner);
            }
        }
    });
    if let (Some(filled), Some(breaking)) = (plan.filled, &mut fragment.breaking) {
        let origin = breaking.columns.take().map_or([0.0; 2], |strips| strips.origin);
        breaking.has_rows = true;
        fragment.children.edit(|children| filled.put(origin, children, &mut breaking.lines));
    }
}
