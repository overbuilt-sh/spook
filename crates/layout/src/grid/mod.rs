//! Grids: <https://drafts.csswg.org/css-grid/>
//!
//! Known gap: masonry layout.

mod follows;
mod place;
mod subgrid;
mod tracks;

use crate::Rect;
use crate::align::own_ends;
use crate::block::{Contents, Intrinsic, Layout, Measured, Sizing, Space, content_size, inset};
use crate::boxes::{BoxContent, BoxNode};
use crate::breaks::{Groups, Row};
use crate::flex::{distribute, height_matters};
use crate::fragment::UsedGrid;
use crate::position::{placeholder, relative_offset};
use follows::Heights;
use place::{Explicit, Place, Placement, place};
use spook_css::align::{self, Alignment, Direction};
use spook_css::grid::{Breadth, GridLine, GridStyle, MAX_TRACKS, Names, Template, Track};
use spook_css::{Align, ComputedStyle, LengthPercentage, Position, Size};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;
pub use subgrid::Passed;
use subgrid::{COLUMNS, Given, ROWS, Rim, hand_down, names, outward};
use tracks::{Demand, Room, size_tracks};

/// Tracks with their positions, each a start and an end.
struct Lanes {
    tracks: Vec<[f32; 2]>,
    /// From the first line to the last.
    size: f32,
}

impl Lanes {
    fn new(
        sizes: &[f32],
        collapsed: &[bool],
        gap: f32,
        (how, rtl): (Alignment, bool),
        room: Option<f32>,
    ) -> Self {
        let count = collapsed.iter().filter(|c| !**c).count();
        let size = sizes.iter().sum::<f32>() + gap * count.saturating_sub(1) as f32;
        let spare = room.map_or(0.0, |room| room - size);
        let direction = Direction { rtl, ..Direction::default() };
        let (mut at, between) = distribute(how.content(direction, spare), spare, count);
        let mut tracks = Vec::with_capacity(sizes.len());
        let mut started = false;
        for (size, collapsed) in sizes.iter().zip(collapsed) {
            if !collapsed {
                at += if started { gap + between } else { 0.0 };
                started = true;
            }
            tracks.push([at, at + size]);
            at += size;
        }
        Self { tracks, size }
    }

    /// Those that a subgrid gets.
    fn given(given: &Given) -> Self {
        let size = given.tracks.last().map_or(0.0, |track| track[1]);
        Self { tracks: given.tracks.clone(), size }
    }

    fn span(&self, range: &Range<usize>) -> [f32; 2] {
        [self.tracks[range.start][0], self.tracks[range.end - 1][1]]
    }

    fn length(&self, range: &Range<usize>) -> f32 {
        let [start, end] = self.span(range);
        end - start
    }
}

/// How often `repeat(auto-fill)` fits. `least` is whether to fill the space
/// rather than stay inside it.
fn repetitions(template: &Template<LengthPercentage>, room: Option<f32>, gap: f32, least: bool) -> usize {
    let (Some(repeated), Some(room)) = (&template.repeated, room) else { return 1 };
    let size = |track: &Track<LengthPercentage>| {
        let fixed = |breadth: &Breadth<LengthPercentage>| match breadth {
            Breadth::Fixed(length) => Some(length.resolve(room)),
            _ => None,
        };
        let (min, max) = (fixed(&track.min), fixed(&track.max));
        max.map(|max| max.max(min.unwrap_or(0.0))).or(min).unwrap_or(0.0) + gap
    };
    let others = template.before.tracks.iter().chain(&template.after.tracks).map(size).sum::<f32>();
    let one = repeated.section.tracks.iter().map(size).sum::<f32>().max(1.0);
    let count = (room + gap - others) / one;
    let count = if least { (count - 0.001).ceil() } else { (count + 0.001).floor() };
    (count.max(1.0) as usize).min(MAX_TRACKS)
}

/// The sizing functions of all tracks, those outside the template included.
fn all_tracks(
    explicit: &Explicit,
    auto: &[Track<LengthPercentage>],
    before: usize,
    count: usize,
) -> Vec<Track<LengthPercentage>> {
    let implicit = |index: i32| match auto.len() {
        0 => Track::AUTO,
        n => auto[index.rem_euclid(n as i32) as usize].clone(),
    };
    let known = explicit.tracks.len() as i32;
    let track = |index: usize| match index as i32 - before as i32 {
        index if index < 0 => implicit(index),
        index if index < known => explicit.tracks[index as usize].clone(),
        index => implicit(index - known),
    };
    (0..count).map(track).collect()
}

/// Which tracks vanish because `auto-fit` made them and nothing uses them.
fn collapsed(explicit: &Explicit, before: usize, count: usize, places: &[Place], axis: usize) -> Vec<bool> {
    let range = explicit.collapsing.start + before..explicit.collapsing.end + before;
    let mut collapsed: Vec<bool> = (0..count).map(|index| range.contains(&index)).collect();
    if !range.is_empty() {
        for place in places {
            collapsed[place[axis].clone()].fill(false);
        }
    }
    collapsed
}

struct Item<'a> {
    index: usize,
    node: &'a Rc<BoxNode>,
    place: Place,
    align: Align,
    justify: Align,
    /// Whether the columns count from the right.
    rtl: bool,
    /// Whether it never starts before its area, down and across.
    safe: [bool; 2],
    /// Whether it shares the first or last baseline of its row.
    baseline: Option<Shared>,
    /// Whether it uses the rows and columns of this grid.
    is_subgrid: [bool; 2],
}

/// Which baseline items share, as an index.
#[derive(Clone, Copy, PartialEq)]
enum Shared {
    First,
    Last,
}

/// Everything about a grid that does not depend on its size.
struct Grid<'a> {
    items: Vec<Item<'a>>,
    rows: Explicit,
    columns: Explicit,
    placement: Placement,
}

fn lines(style: &GridStyle) -> [&[GridLine; 2]; 2] {
    [&style.row, &style.column]
}

impl<'a> Grid<'a> {
    /// `given` has the tracks that this gets if it is a subgrid.
    fn new(
        nodes: &'a [Rc<BoxNode>],
        style: &ComputedStyle,
        repeats: [usize; 2],
        given: [Option<&Given>; 2],
    ) -> Self {
        let grid = &style.grid;
        let explicit = |axis: usize| {
            let template = if axis == ROWS { &grid.rows } else { &grid.columns };
            match given[axis].zip(template.subgrid.as_deref()) {
                Some((given, own)) => Explicit::given(given, own, &grid.areas, axis == ROWS),
                None => Explicit::new(template, repeats[axis], &grid.areas, axis == ROWS),
            }
        };
        let (rows, columns) = (explicit(ROWS), explicit(COLUMNS));
        let inside = || nodes.iter().enumerate().filter(|(_, node)| !node.style.position.leaves_flow());
        let usual = |node: &BoxNode| [ROWS, COLUMNS].map(|axis| names(node, axis).map_or(1, |n| n.tracks()));
        let wanted: Vec<_> = inside().map(|(_, node)| (lines(&node.style.grid), usual(node))).collect();
        let mut placement = place(&wanted, [&rows, &columns], grid.by_column, grid.dense);
        for axis in [ROWS, COLUMNS] {
            if let Some(given) = given[axis] {
                let count = given.tracks.len();
                subgrid::clamp(&mut placement.places, axis, placement.before[axis], count);
                (placement.before[axis], placement.count[axis]) = (0, count);
            }
        }
        let items = inside().zip(std::mem::take(&mut placement.places)).map(|((index, node), place)| {
            let own = &node.style.flex;
            // Pictures do not stretch unless they are told to, or have no size.
            let has_ratio = follows::has_ratio(node);
            let natural =
                node.replaced.map(|natural| [natural.height, natural.width].map(|side| side.is_some()));
            let [tall, wide] = natural.unwrap_or_default();
            let used = |align, natural| if align == Align::Normal && natural { Align::Start } else { align };
            let (align, justify) = (style.flex.align_of(own), style.flex.justify_of(own));
            let ends = own_ends(&node.style, style.writing);
            let down = Direction { item_rtl: ends[1], ..Direction::default() };
            let direction = Direction { rtl: style.rtl, item_rtl: ends[0], reversed: false };
            let is_subgrid = [ROWS, COLUMNS].map(|axis| names(node, axis).is_some());
            Item {
                index,
                node,
                place,
                // A subgrid fills its area.
                align: match is_subgrid[ROWS] {
                    true => Align::Stretch,
                    false => used(align.item(down, 0.0), has_ratio || tall),
                },
                justify: match is_subgrid[COLUMNS] {
                    true => Align::Stretch,
                    false => {
                        used(justify.item(direction, 0.0), wide || (has_ratio && node.replaced.is_some()))
                    }
                },
                baseline: match align.place {
                    _ if is_subgrid[ROWS] => None,
                    align::Place::Baseline => Some(Shared::First),
                    align::Place::LastBaseline => Some(Shared::Last),
                    _ => None,
                },
                is_subgrid,
                safe: [align, justify].map(|how| how.safe == Some(true)),
                rtl: style.rtl,
            }
        });
        Self { items: items.collect(), rows, columns, placement }
    }

    fn collapsed(&self, axis: usize) -> Vec<bool> {
        let explicit = if axis == 0 { &self.rows } else { &self.columns };
        let places: Vec<Place> = self.items.iter().map(|item| item.place.clone()).collect();
        collapsed(explicit, self.placement.before[axis], self.placement.count[axis], &places, axis)
    }
}

/// Whether an item's automatic least size is that of its content:
/// <https://drafts.csswg.org/css-grid/#min-size-auto>
fn needs_content(tracks: &[Track<LengthPercentage>], span: &Range<usize>) -> bool {
    let spanned = &tracks[span.clone()];
    let flexible = |track: &Track<_>| matches!(track.max, Breadth::Fraction(_));
    spanned.iter().any(|track| track.min == Breadth::Auto)
        && (spanned.len() == 1 || !spanned.iter().any(flexible))
}

/// The most that tracks of a fixed size have to offer.
fn fixed_limit(tracks: &[Track<LengthPercentage>], span: &Range<usize>, room: Option<f32>) -> f32 {
    let size = |track: &Track<LengthPercentage>| match &track.max {
        Breadth::Fixed(length) if room.is_some() || !length.has_percentage() => {
            length.resolve(room.unwrap_or(0.0))
        }
        _ => f32::INFINITY,
    };
    tracks[span.clone()].iter().map(size).sum()
}

impl Grid<'_> {
    /// What scripts can know about the tracks.
    fn used(&self, style: &ComputedStyle, lanes: [&Lanes; 2], is_subgrid: [bool; 2]) -> UsedGrid {
        let names = |axis: usize| {
            let (explicit, template) = match axis {
                ROWS => (&self.rows, &style.grid.rows),
                _ => (&self.columns, &style.grid.columns),
            };
            match template.subgrid.as_deref().filter(|_| is_subgrid[axis]) {
                // Those from around it are not its own.
                Some(own) => own.expand(lanes[axis].tracks.len() + 1),
                None if explicit.lines.iter().all(Vec::is_empty) => Vec::new(),
                None => {
                    let before = std::iter::repeat_n(Names::new(), self.placement.before[axis]);
                    before.chain(explicit.lines.iter().cloned()).collect()
                }
            }
        };
        let sizes = lanes.map(|lanes| lanes.tracks.iter().map(|[start, end]| end - start).collect());
        UsedGrid { sizes, names: [names(ROWS), names(COLUMNS)], is_subgrid }
    }
}

/// A grid whose columns have their sizes.
struct Prepared<'a> {
    grid: Grid<'a>,
    columns: Lanes,
    /// The space that each item gets while its height is up to its content.
    spaces: Vec<Space>,
    /// The columns that items get which are subgrids of them.
    given: Vec<Option<Given>>,
    contents: Vec<Inside<'a>>,
}

/// What an item asks of the rows.
enum Inside<'a> {
    Box(Measured),
    /// What is in a subgrid does so itself.
    Subgrid(Box<Prepared<'a>>, Rim),
}

/// Something that rows have to have room for.
struct Part<'a> {
    node: &'a BoxNode,
    span: Range<usize>,
    measured: Measured,
    /// What is above and below it: its margins, and the rims of subgrids.
    around: [f32; 2],
    baseline: Option<Shared>,
    /// The width of its area.
    basis: f32,
    /// Whether this is only the rim of a subgrid, which is there in any case.
    is_rim: bool,
}

impl Part<'_> {
    /// How far a baseline is from the top or bottom of the area.
    fn baseline(&self, which: Shared) -> f32 {
        let Measured { height, baseline, last_baseline, .. } = self.measured;
        match which {
            Shared::First => self.around[0] + baseline.unwrap_or(height),
            Shared::Last => self.around[1] + last_baseline.map_or(0.0, |baseline| height - baseline),
        }
    }

    /// How far it is pushed to meet the baseline that it shares.
    fn shim(&self, shared: &[[f32; 2]]) -> f32 {
        self.baseline.map_or(0.0, |which| {
            let row = shared.get(self.row(which)).copied().unwrap_or_default();
            (row[which as usize] - self.baseline(which)).max(0.0)
        })
    }

    /// The row whose baseline it shares.
    fn row(&self, which: Shared) -> usize {
        if which == Shared::First { self.span.start } else { self.span.end - 1 }
    }
}

/// Something that columns have to have room for.
struct Column<'a> {
    node: &'a BoxNode,
    span: Range<usize>,
    /// How wide its content gets by its ratio in rows of a known height.
    by_height: Option<f32>,
    /// The rims of subgrids around it.
    around: f32,
    is_rim: bool,
}

/// The rows and columns of a subgrid without any sizes.
fn unsized_tracks(outer: &Grid, item: &Item, style: &ComputedStyle) -> Passed {
    [ROWS, COLUMNS].map(|axis| {
        let explicit = if axis == ROWS { &outer.rows } else { &outer.columns };
        let rim = Rim { ends: [0.0; 2], between: 0.0 };
        let mirrored = axis == COLUMNS && item.node.style.rtl != style.rtl;
        item.is_subgrid[axis].then(|| {
            let inner = (&*item.node.style, axis, rim, 0.0);
            hand_down(explicit, outer.placement.before[axis], &item.place[axis], None, None, inner, mirrored)
        })
    })
}

fn inner_nodes(node: &BoxNode) -> &[Rc<BoxNode>] {
    if let BoxContent::Grid(nodes) = &node.content { nodes } else { &[] }
}

/// Everything in a grid that its columns depend on.
fn column_parts<'a>(
    grid: &Grid<'a>,
    style: &ComputedStyle,
    gap: f32,
    heights: Heights,
    least: &dyn Fn(&BoxNode) -> f32,
) -> Vec<Column<'a>> {
    let mut parts = Vec::with_capacity(grid.items.len());
    for item in &grid.items {
        let (node, span) = (&**item.node, item.place[COLUMNS].clone());
        if !item.is_subgrid[COLUMNS] {
            let height =
                Some(item).filter(|item| item.follows_height()).and_then(|_| heights(&item.place[ROWS]));
            let by_height = height.and_then(|height| item.width_by_height(None, height, least));
            parts.push(Column { node, span, by_height, around: 0.0, is_rim: false });
            continue;
        }
        let given = unsized_tracks(grid, item, style);
        let inner = Grid::new(inner_nodes(node), &node.style, [1; 2], given.each_ref().map(Option::as_ref));
        let rim = Rim::new(&node.style, COLUMNS, (gap, 0.0, node.style.rtl));
        let own_gap = gap + 2.0 * rim.between;
        let inner_heights = |inner: &Range<usize>| {
            let own = &item.place[ROWS];
            let taken: f32 =
                Rim::new(&node.style, ROWS, (0.0, 0.0, false)).around(inner, own.len()).iter().sum();
            let height = heights(&outward(inner, own, false)).filter(|_| item.is_subgrid[ROWS])?;
            Some((height - taken).max(0.0))
        };
        for part in column_parts(&inner, &node.style, own_gap, &inner_heights, least) {
            let around = part.around + rim.around(&part.span, span.len()).iter().sum::<f32>();
            let span = outward(&part.span, &span, node.style.rtl != style.rtl);
            parts.push(Column { span, around, ..part });
        }
        parts.push(Column { node, span, by_height: None, around: rim.ends.iter().sum(), is_rim: true });
    }
    parts
}

impl<'a> Prepared<'a> {
    /// Everything that the rows depend on. The first ones are those of the items
    /// that are not subgrids, in order.
    fn parts(&self) -> Vec<Part<'a>> {
        let mut parts = Vec::with_capacity(self.contents.len());
        for (index, inside) in self.contents.iter().enumerate() {
            let item = &self.grid.items[index];
            let node: &'a BoxNode = item.node;
            let (span, basis) = (item.place[ROWS].clone(), self.columns.length(&item.place[COLUMNS]));
            match inside {
                Inside::Box(measured) => {
                    let around = margins(node, basis);
                    let (measured, baseline) = (*measured, item.baseline);
                    parts.push(Part { node, span, measured, around, baseline, basis, is_rim: false });
                }
                Inside::Subgrid(inner, rim) => {
                    for mut part in inner.parts() {
                        let more = rim.around(&part.span, span.len());
                        part.around = [part.around[0] + more[0], part.around[1] + more[1]];
                        part.span = outward(&part.span, &span, false);
                        parts.push(part);
                    }
                    let measured = Measured::default();
                    parts.push(Part {
                        node,
                        span,
                        measured,
                        around: rim.ends,
                        baseline: None,
                        basis,
                        is_rim: true,
                    });
                }
            }
        }
        parts
    }
}

/// The margins above and below a box.
fn margins(node: &BoxNode, basis: f32) -> [f32; 2] {
    [&node.style.margin.top, &node.style.margin.bottom].map(|margin| margin.resolve(basis).unwrap_or(0.0))
}

impl Layout<'_> {
    /// Places the items of a grid, sizes its columns and finds out how high
    /// the items are at the width that they get.
    fn prepare<'a>(
        &self,
        nodes: &'a [Rc<BoxNode>],
        style: &ComputedStyle,
        width: f32,
        (row_repeats, row_gap): (usize, f32),
        given: [Option<&Given>; 2],
        heights: Heights,
    ) -> Prepared<'a> {
        let flex = &style.flex;
        let gap = flex.column_gap.resolve(width);
        let repeats = [row_repeats, repetitions(&style.grid.columns, Some(width), gap, false)];
        let grid = Grid::new(nodes, style, repeats, given);
        let columns = match given[COLUMNS] {
            Some(given) => Lanes::given(given),
            None => {
                let hidden = grid.collapsed(COLUMNS);
                let sizes = self.column_sizes(&grid, style, Room::Exactly(width), gap, &hidden, heights);
                Lanes::new(&sizes, &hidden, gap, (flex.justify_content, style.rtl), Some(width))
            }
        };
        let gap = if given[COLUMNS].is_some() && flex.normal_gap[COLUMNS] { None } else { Some(gap) };
        let (mut spaces, mut contents, mut passed) = (Vec::new(), Vec::new(), Vec::new());
        for item in &grid.items {
            let (node, span) = (&**item.node, &item.place[COLUMNS]);
            let basis = columns.length(span);
            let space = self.item_space(item, basis, heights(&item.place[ROWS]));
            let columns = item.is_subgrid[COLUMNS].then(|| {
                // Gaps that a subgrid took over can differ.
                let gap = gap.unwrap_or_else(|| {
                    let next = columns.tracks.get(span.start + 1).filter(|_| span.len() > 1);
                    next.map_or(0.0, |next| next[0] - columns.tracks[span.start][1])
                });
                let rim = Rim::new(&node.style, COLUMNS, (gap, basis, style.rtl));
                let (before, lanes) = (grid.placement.before[COLUMNS], Some(columns.tracks.as_slice()));
                let inner = (&*node.style, COLUMNS, rim, basis);
                hand_down(&grid.columns, before, span, lanes, None, inner, node.style.rtl != style.rtl)
            });
            contents.push(if item.is_subgrid[ROWS] {
                let rim = Rim::new(&node.style, ROWS, (row_gap, basis, false));
                let own = inset(&node.style, basis);
                let inner_width = (space.exact_width.unwrap_or(basis) - own.left - own.right).max(0.0);
                let [rows, _] = unsized_tracks(&grid, item, style);
                let given = [rows.as_ref(), columns.as_ref()];
                let own = (1, row_gap + 2.0 * rim.between);
                let inner_heights = |inner: &Range<usize>| {
                    let taken: f32 = rim.around(inner, item.place[ROWS].len()).iter().sum();
                    Some((heights(&outward(inner, &item.place[ROWS], false))? - taken).max(0.0))
                };
                let inner =
                    self.prepare(inner_nodes(node), &node.style, inner_width, own, given, &inner_heights);
                Inside::Subgrid(inner.into(), rim)
            } else {
                self.passed.set(columns.clone().map(|columns| [None, Some(columns)].into()));
                Inside::Box(self.measure(node, space))
            });
            spaces.push(space);
            passed.push(columns);
        }
        Prepared { grid, columns, spaces, given: passed, contents }
    }

    /// Lays out a grid container's items. `limits` are the least and greatest
    /// height of its content box, for when `height` is up to the content.
    /// `passed` has the tracks that it gets if it is a subgrid.
    pub fn grid(
        &self,
        nodes: &[Rc<BoxNode>],
        style: &ComputedStyle,
        width: f32,
        height: Option<f32>,
        limits: (f32, f32),
        passed: Option<&Passed>,
    ) -> Contents {
        let flex = &style.flex;
        let given = passed.map_or([None; 2], |passed| passed.each_ref().map(Option::as_ref));
        let row_gap = flex.row_gap.resolve(height.unwrap_or(0.0));
        let most = Some(limits.1).filter(|most| most.is_finite());
        let least = Some(limits.0).filter(|least| *least > 0.0);
        let fills = height.is_none() && most.is_none();
        let row_repeats = repetitions(&style.grid.rows, height.or(most).or(least), row_gap, fills);
        let prepare =
            |heights: Heights| self.prepare(nodes, style, width, (row_repeats, row_gap), given, heights);
        // Columns can follow from the height of rows, which follow from them. So
        // some are looked at twice, but not in each of many grids in each other.
        let depth = self.retries.get();
        let known = |rows: &Range<usize>| self.known_height(style, height, given[ROWS], rows);
        let mut prepared = prepare(&known);
        let follows = |item: &Item| item.follows_height() && known(&item.place[ROWS]).is_none();
        let is_late = depth < 2 && given[COLUMNS].is_none() && prepared.has(&follows);
        if is_late {
            self.retries.set(depth + 1);
            let (rows, ..) = self.rows(&prepared, style, height, limits, given[ROWS]);
            prepared = prepare(&|span| Some(rows.length(span)));
        }
        let (rows, used_height, shared) = self.rows(&prepared, style, height, limits, given[ROWS]);
        let Prepared { grid, columns, spaces, .. } = &prepared;
        let Placement { before, .. } = grid.placement;

        let end = |lanes: &Lanes| lanes.tracks.last().map_or(0.0, |track| track[1]);
        let across = if style.rtl { width - end(columns) } else { end(columns) };
        let tracks = Some([across, end(&rows)]);
        let used = Rc::new(grid.used(style, [&rows, columns], given.map(|given| given.is_some())));
        let mut contents = Contents { height: used_height, tracks, grid: Some(used), ..Contents::default() };
        let mut fragments = Vec::with_capacity(nodes.len());
        let mut groups: BTreeMap<usize, Row> = BTreeMap::new();
        let first_row = grid.items.iter().map(|item| item.place[ROWS].start).min();
        let last_row = grid.items.iter().map(|item| item.place[ROWS].end).max();
        let mut first: Option<(bool, f32)> = None;
        let mut last: Option<(bool, f32)> = None;
        for (index, item) in grid.items.iter().enumerate() {
            let ([left, right], [top, bottom]) = (columns.span(&item.place[1]), rows.span(&item.place[0]));
            let x = if style.rtl { width - right } else { left };
            let area = Rect { x, y: top, width: right - left, height: bottom - top };
            let rows_for = |rim: Rim| {
                let inner = (&*item.node.style, ROWS, rim, area.width);
                let (lanes, shared) = (Some(rows.tracks.as_slice()), Some(shared.as_slice()));
                hand_down(&grid.rows, before[ROWS], &item.place[ROWS], lanes, shared, inner, false)
            };
            let (inner_rows, shim) = match &prepared.contents[index] {
                Inside::Subgrid(_, rim) => (Some(rows_for(*rim)), 0.0),
                Inside::Box(measured) => {
                    let part = Part {
                        node: item.node,
                        span: item.place[ROWS].clone(),
                        measured: *measured,
                        around: margins(item.node, area.width),
                        baseline: item.baseline,
                        basis: area.width,
                        is_rim: false,
                    };
                    (None, part.shim(&shared))
                }
            };
            let inner: Passed = [inner_rows, prepared.given[index].clone()];
            let passed = item.is_subgrid.contains(&true).then(|| Rc::new(inner));
            let laid = self.grid_item(item, spaces[index], area, shim, passed);
            if self.cutting.get() {
                let start = item.place[0].start;
                let [_, end] = rows.span(&(start..start + 1));
                let row = || Row { children: Vec::new(), top, bottom: end, is_spanned: true };
                groups.entry(start).or_insert_with(row).children.push(item.index);
            }
            if Some(item.place[0].start) == first_row {
                // The first row decides, and in it those aligned by baseline.
                let aligned = item.baseline == Some(Shared::First);
                let at = laid.first_baseline.map(|b| b + laid.fragment.rect.y);
                let at = at.unwrap_or(laid.fragment.rect.y + laid.fragment.rect.height);
                if first.is_none_or(|(known, _)| aligned && !known) {
                    first = Some((aligned, at));
                }
            }
            if Some(item.place[ROWS].end) == last_row {
                let aligned = item.baseline == Some(Shared::Last);
                let rect = &laid.fragment.rect;
                let at = rect.y + laid.last_baseline.unwrap_or(rect.height);
                if last.is_none_or(|(known, _)| aligned && !known) {
                    last = Some((aligned, at));
                }
            }
            let mut fragment = laid.fragment;
            let (margin, padding) = (&item.node.style.margin, &item.node.style.padding);
            if [&margin.top, &margin.right, &margin.bottom, &margin.left].iter().any(|m| m.has_percentage())
                || [&padding.top, &padding.right, &padding.bottom, &padding.left]
                    .iter()
                    .any(|p| p.has_percentage())
            {
                fragment.scrolling.get_or_insert_default().basis = Some(area.width);
            }
            fragment.relate(relative_offset(&item.node.style, area.width, Some(area.height), style.rtl));
            if item.node.style.position == Position::Sticky {
                let Rect { x, y, .. } = fragment.rect;
                fragment.scrolling.get_or_insert_default().area = Some(area.translate(-x, -y));
            }
            fragments.push((item.index, fragment));
        }
        self.retries.set(depth);
        contents.first_baseline = first.map(|(_, baseline)| baseline);
        contents.last_baseline = last.map(|(_, baseline)| baseline);

        let whole = Rect { x: 0.0, y: 0.0, width, height: used_height };
        for (index, node) in nodes.iter().enumerate().filter(|(_, node)| node.style.position.leaves_flow()) {
            let own = &node.style.flex;
            let factor = |align: Align| match align {
                Align::Center => 0.5,
                Align::End => 1.0,
                _ => 0.0,
            };
            let ends = own_ends(&node.style, style.writing);
            let down = Direction { item_rtl: ends[1], ..Direction::default() };
            let direction = Direction { rtl: style.rtl, item_rtl: ends[0], reversed: false };
            let across = factor(flex.justify_of(own).item(direction, 0.0));
            let down = factor(flex.align_of(own).item(down, 0.0));
            let align = [if style.rtl { 1.0 - across } else { across }, down];
            let mut fragment = placeholder(node, whole, align);
            let [row, column] = lines(&node.style.grid);
            let edges = |explicit: &Explicit, lanes: &Lanes, wanted: &[GridLine; 2], axis: usize| {
                explicit.bounds(wanted).map(|line| {
                    // Lines that do not exist count as `auto`.
                    let line = usize::try_from(line? + before[axis] as i32).ok()?;
                    (line <= lanes.tracks.len()).then_some(line)
                })
            };
            let rows = (edges(&grid.rows, &rows, row, 0), &rows);
            let columns = (edges(&grid.columns, columns, column, 1), columns);
            let contains = match node.style.position {
                Position::Fixed => style.contains_fixed(),
                _ => style.contains_absolute(),
            };
            if contains
                && (rows.0, columns.0) != ([None; 2], [None; 2])
                && let crate::FragmentContent::OutOfFlow(out) = &mut fragment.content
            {
                let at = |([start, end], lanes): ([Option<usize>; 2], &Lanes)| {
                    let start = start.map(|line| match lanes.tracks.get(line) {
                        Some(track) => track[0],
                        None => lanes.tracks.last().map_or(0.0, |track| track[1]),
                    });
                    let end = end.map(|line| match line {
                        0 => lanes.tracks.first().map_or(0.0, |track| track[0]),
                        line => lanes.tracks[line - 1][1],
                    });
                    [start, end]
                };
                let [mut left, mut right] = at(columns);
                if style.rtl {
                    let mirror = |edge: Option<f32>| edge.map(|x| width - x);
                    (left, right) = (mirror(right), mirror(left));
                }
                out.area = Some([[left, right], at(rows)]);
            }
            fragments.push((index, fragment));
        }
        // Painting follows the order of the items.
        fragments.sort_by_key(|(index, _)| *index);
        contents.fragments = fragments.into_iter().map(|(_, fragment)| fragment).collect();
        contents.groups = Groups::Rows(groups.into_values().collect());
        contents
    }

    /// The rows of a grid, its height, and how far the baselines that items share
    /// are from the top and bottom of each row.
    fn rows(
        &self,
        prepared: &Prepared,
        style: &ComputedStyle,
        height: Option<f32>,
        limits: (f32, f32),
        given: Option<&Given>,
    ) -> (Lanes, f32, Vec<[f32; 2]>) {
        let (grid, flex) = (&prepared.grid, &style.flex);
        let Placement { before, count, .. } = grid.placement;

        // Rows follow from how high the items are at the width they got.
        let tracks = all_tracks(&grid.rows, &style.grid.auto_rows, before[0], count[0]);
        let parts = prepared.parts();
        // Items that share a baseline are pushed to meet the one that is furthest
        // from the top or bottom.
        let mut shared = vec![[0.0f32; 2]; count[0]];
        match given {
            Some(given) => shared.clone_from(&given.baselines),
            None => {
                for part in &parts {
                    if let Some(which) = part.baseline {
                        let furthest = &mut shared[part.row(which)][which as usize];
                        *furthest = furthest.max(part.baseline(which));
                    }
                }
            }
        }
        let shims: Vec<f32> = parts.iter().map(|part| part.shim(&shared)).collect();
        let spans: Vec<Range<usize>> = parts.iter().map(|part| part.span.clone()).collect();
        let hidden = grid.collapsed(0);
        let rows_in = |room: Room| {
            let known = if let Room::Exactly(size) = room { Some(size) } else { None };
            let demand = |index: usize, demand: Demand| {
                let part = &parts[index];
                let node = part.node;
                let around = part.around[0] + part.around[1] + shims[index];
                let content = part.measured.height + around;
                if demand != Demand::Least || part.is_rim {
                    return content;
                }
                let style = &node.style;
                let auto = |size: &Size| *size == Size::Auto || size.has_percentage();
                if !auto(&style.height) || node.replaced.is_some() {
                    return content;
                }
                let inset = inset(style, part.basis);
                let vertical = inset.top + inset.bottom;
                if let Some(min) = content_size(&style.min_height, None, vertical, style) {
                    return min + vertical + around;
                }
                if style.overflow_y.scrolls() || !needs_content(&tracks, &spans[index]) {
                    return vertical + around;
                }
                content.min(fixed_limit(&tracks, &spans[index], known).max(vertical + around))
            };
            let gap = flex.row_gap.resolve(known.unwrap_or(0.0));
            let stretch = flex.align_content.stretches();
            (size_tracks(&tracks, &hidden, room, gap, stretch, &spans, &demand), gap)
        };
        let total = |(sizes, gap): &(Vec<f32>, f32)| {
            sizes.iter().sum::<f32>() + gap * hidden.iter().filter(|h| !**h).count().saturating_sub(1) as f32
        };
        let (rows, used_height) = if let Some(given) = given {
            let rows = Lanes::given(given);
            let used = height.unwrap_or(rows.size);
            (rows, used)
        } else {
            let mut rows = rows_in(height.map_or(Room::Open, Room::Exactly));
            let used_height = height.unwrap_or_else(|| {
                let natural = total(&rows);
                let used = natural.min(limits.1).max(limits.0);
                // Flexible and relative rows can only settle now.
                let relative = |track: &Track<LengthPercentage>| {
                    [&track.min, &track.max]
                        .iter()
                        .any(|b| matches!(b, Breadth::Fixed(l) if l.has_percentage()))
                };
                let is_flexible = |track: &Track<_>| matches!(track.max, Breadth::Fraction(_));
                if used < natural && tracks.iter().any(is_flexible) {
                    rows = rows_in(Room::Exactly(used));
                } else if used > natural || tracks.iter().any(relative) || flex.row_gap.has_percentage() {
                    rows = rows_in(Room::Exactly(used.max(natural)));
                }
                used
            });
            let (sizes, row_gap) = rows;
            let how = (flex.align_content, false);
            (Lanes::new(&sizes, &hidden, row_gap, how, Some(used_height)), used_height)
        };
        (rows, used_height, shared)
    }

    /// The natural width of a grid.
    pub fn grid_width(&self, nodes: &[Rc<BoxNode>], style: &ComputedStyle, intrinsic: Intrinsic) -> f32 {
        let gap = style.flex.column_gap.resolve(0.0);
        let fixed = |size: &Size| content_size(size, None, 0.0, style);
        let (most, least) = (fixed(&style.max_width), fixed(&style.min_width));
        let repeats = repetitions(&style.grid.columns, most.or(least), gap, most.is_none());
        let grid = Grid::new(nodes, style, [1, repeats], [None; 2]);
        let hidden = grid.collapsed(1);
        let room = if intrinsic == Intrinsic::Min { Room::Min } else { Room::Max };
        let height = content_size(&style.height, None, 0.0, style);
        let known = |rows: &Range<usize>| self.known_height(style, height, None, rows);
        let sizes = self.column_sizes(&grid, style, room, gap, &hidden, &known);
        Lanes::new(&sizes, &hidden, gap, (Alignment::START, false), None).size
    }

    fn column_sizes(
        &self,
        grid: &Grid,
        style: &ComputedStyle,
        room: Room,
        gap: f32,
        hidden: &[bool],
        heights: Heights,
    ) -> Vec<f32> {
        let Placement { before, count, .. } = grid.placement;
        let tracks = all_tracks(&grid.columns, &style.grid.auto_columns, before[1], count[1]);
        let least = |node: &BoxNode| self.intrinsic(node, Intrinsic::Min);
        let parts = column_parts(grid, style, gap, heights, &least);
        let spans: Vec<Range<usize>> = parts.iter().map(|part| part.span.clone()).collect();
        let known = if let Room::Exactly(size) = room { Some(size) } else { None };
        let demand = |index: usize, demand: Demand| {
            let Column { node, around, by_height, is_rim, .. } = parts[index];
            if is_rim {
                return around;
            }
            if let Some(width) = by_height {
                let size = self.outer_width(node, Intrinsic::Min, |_| width);
                if demand != Demand::Least || node.replaced.is_some() {
                    return around + size;
                }
                let nothing = self.outer_width(node, Intrinsic::Min, |_| 0.0);
                if node.style.overflow_x.scrolls() || !needs_content(&tracks, &spans[index]) {
                    return around + nothing;
                }
                return around + size.min((fixed_limit(&tracks, &spans[index], known) - around).max(nothing));
            }
            around
                + match demand {
                    Demand::Min => self.outer_intrinsic(node, Intrinsic::Min),
                    Demand::Max => self.outer_intrinsic(node, Intrinsic::Max),
                    Demand::Least => {
                        let style = &node.style;
                        let auto = |size: &Size| *size == Size::Auto || size.has_percentage();
                        if !auto(&style.width) || !auto(&style.min_width) || node.replaced.is_some() {
                            let set = !auto(&style.width) || node.replaced.is_some();
                            return self.outer_width(node, Intrinsic::Min, |inset| match set {
                                true => content_size(&style.width, None, inset, style)
                                    .unwrap_or_else(|| self.intrinsic(node, Intrinsic::Min)),
                                false => 0.0,
                            });
                        }
                        let nothing = self.outer_width(node, Intrinsic::Min, |_| 0.0);
                        if style.overflow_x.scrolls() || !needs_content(&tracks, &spans[index]) {
                            return nothing;
                        }
                        let content = self.outer_intrinsic(node, Intrinsic::Min);
                        content.min((fixed_limit(&tracks, &spans[index], known) - around).max(nothing))
                    }
                }
        };
        let stretch = style.flex.justify_content.stretches();
        size_tracks(&tracks, hidden, room, gap, stretch, &spans, &demand)
    }

    /// The width of an item in an area of this width, while its height is up
    /// to its content. The height of the area only matters to those with a ratio.
    fn item_space(&self, item: &Item, width: f32, height: Option<f32>) -> Space {
        let style = &item.node.style;
        let inset = inset(style, width);
        let margins = [&style.margin.left, &style.margin.right];
        let taken: f32 = margins.iter().filter_map(|m| m.resolve(width)).sum();
        let horizontal = inset.left + inset.right;
        let stretch = matches!(item.justify, Align::Stretch | Align::Normal)
            && margins.iter().all(|margin| **margin != Size::Auto);
        let sizing = if stretch { Sizing::Stretch } else { Sizing::ShrinkToFit };
        let available = (width - taken - horizontal).max(0.0);
        // Being told to stretch goes before a ratio.
        let content = match item.justify == Align::Stretch && stretch && style.width == Size::Auto {
            // Neither sizes nor limits count for a subgrid.
            _ if item.is_subgrid[COLUMNS] => available,
            true => available
                .min(content_size(&style.max_width, Some(width), horizontal, style).unwrap_or(f32::INFINITY))
                .max(content_size(&style.min_width, Some(width), horizontal, style).unwrap_or(0.0)),
            false => {
                let height = height.filter(|_| follows::has_ratio(item.node));
                let least = |node: &BoxNode| self.intrinsic(node, Intrinsic::Min);
                let by_height = height
                    .filter(|_| item.follows_height())
                    .and_then(|height| item.width_by_height(Some(width), height, &least));
                by_height.unwrap_or_else(|| self.content_width(item.node, (width, height), available, sizing))
            }
        };
        let mut space = Space::new(width, None, Sizing::ShrinkToFit, true);
        space.exact_width = Some(content + horizontal);
        space
    }

    /// Lays out an item for good and puts it in its area.
    fn grid_item(
        &self,
        item: &Item,
        mut space: Space,
        area: Rect,
        shim: f32,
        passed: Option<Rc<Passed>>,
    ) -> crate::block::LaidOut {
        let style = &item.node.style;
        let inset = inset(style, area.width);
        let vertical = inset.top + inset.bottom;
        let margin = &style.margin;
        let sides = [&margin.left, &margin.right, &margin.top, &margin.bottom];
        let [left, right, top, bottom] = sides.map(|m| m.resolve(area.width));
        let mut stretched = None;
        if matches!(item.align, Align::Stretch | Align::Normal)
            && matches!(style.height, Size::Auto | Size::Stretch)
            && top.is_some()
            && bottom.is_some()
        {
            let room = area.height - top.unwrap_or(0.0) - bottom.unwrap_or(0.0) - vertical;
            let limit = |size: &Size| match size {
                Size::Stretch => Some(room),
                size => content_size(size, Some(area.height), vertical, style),
            };
            let height = room
                .min(limit(&style.max_height).unwrap_or(f32::INFINITY))
                .max(limit(&style.min_height).unwrap_or(0.0));
            stretched = Some(height + vertical);
        }
        if item.is_subgrid[ROWS] {
            let room = area.height - top.unwrap_or(0.0) - bottom.unwrap_or(0.0);
            stretched = Some(room.max(vertical));
        }
        if follows::has_ratio(item.node) {
            space.exact_width = self.item_space(item, area.width, Some(area.height)).exact_width;
        }
        let relative = [&style.height, &style.min_height, &style.max_height];
        if item.is_subgrid[ROWS]
            || (item.node.replaced.is_some() && stretched.is_some())
            || height_matters(item.node)
            || relative.iter().any(|size| size.has_percentage() || **size == Size::Stretch)
        {
            space.height = Some(area.height);
            space.exact_height = stretched;
        }
        self.passed.set(passed);
        let mut laid = self.block(item.node, space);
        if let Some(height) = stretched {
            laid.fragment.rect.height = height;
        }
        let rect = &mut laid.fragment.rect;
        let position = |[before, after]: [Option<f32>; 2], align: Align, room: f32, start: Option<Align>| {
            let spare = room - before.unwrap_or(0.0) - after.unwrap_or(0.0);
            let align = start.filter(|_| spare < 0.0).unwrap_or(align);
            match (before, after) {
                (None, None) => spare.max(0.0) / 2.0,
                (None, _) => spare.max(0.0),
                (Some(before), None) => before,
                (Some(before), Some(_)) => match align {
                    Align::Center => before + spare / 2.0,
                    Align::End => before + spare,
                    _ => before,
                },
            }
        };
        let justify = match item.justify {
            Align::Center => Align::Center,
            Align::End if item.rtl => Align::Start,
            _ if item.rtl => Align::End,
            justify => justify,
        };
        let down = item.safe[0].then_some(Align::Start);
        let start = item.safe[1].then_some(if item.rtl { Align::End } else { Align::Start });
        rect.x = area.x + position([left, right], justify, area.width - rect.width, start);
        let shim = if item.baseline == Some(Shared::Last) { -shim } else { shim };
        rect.y = area.y + shim + position([top, bottom], item.align, area.height - rect.height, down);
        laid
    }
}
