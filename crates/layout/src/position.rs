//! Positioned boxes: <https://drafts.csswg.org/css-position/>
//!
//! Layout leaves a placeholder where an absolutely positioned box would go by
//! itself. Once everything else has its place, a walk from the root replaces
//! the placeholders, so that every containing block is known when it is needed.
//!
//! `sticky` boxes stay in their place here. How far they move depends on the
//! scrolling, so that is up to those who draw.

use crate::align::{Ends, own_ends, part, turn_ends};
use crate::anchors::Frame;
use crate::block::{Intrinsic, Layout, Settling, Sizing, Space, content_size, inset, is_by_content};
use crate::boxes::BoxNode;
use crate::breaks::{MovedRow, moved_edge};
use crate::counts::{Work, count};
use crate::fragment::{Holder, OutOfFlow};
use crate::grid::{GridLines, keep_basis};
use crate::replaced::Proportion;
use crate::turn::turn;
use crate::{Fragment, FragmentContent, Fragments, Rect};
use spook_css::align::{Alignment, Place};
use spook_css::anchor::Flow;
use spook_css::grid::GridStyle;
use spook_css::{ComputedStyle, Display, Edges, Position, Size, WritingMode};
use spook_dom::NodeId;
use std::rc::Rc;

/// How far a relatively positioned box moves. `width` and `height` are those
/// of its containing block, and `rtl` whether its lines start on the right.
pub fn relative_offset(style: &ComputedStyle, width: f32, height: Option<f32>, rtl: bool) -> [f32; 2] {
    if style.position != Position::Relative {
        return [0.0; 2];
    }
    let Edges { top, right, bottom, left } = &style.inset;
    let across = |size: &Size| size.resolve(width);
    // A percentage of an unknown height counts as `auto`.
    let down = |size: &Size| {
        size.resolve(height.unwrap_or(0.0)).filter(|_| height.is_some() || !size.has_percentage())
    };
    let (left, right) = (across(left), across(right).map(|right| -right));
    let x = if rtl { right.or(left) } else { left.or(right) };
    let y = down(top).or(down(bottom).map(|bottom| -bottom));
    [x.unwrap_or(0.0), y.unwrap_or(0.0)]
}

/// Stands in for `node`, which goes inside `area` unless its style says more.
pub fn placeholder(node: &Rc<BoxNode>, area: Rect, align: [f32; 2]) -> Fragment {
    Fragment {
        node: None,
        style: node.style.clone(),
        rect: area,
        border: Edges::default(),
        ends: [true; 2],
        cut: None,
        breaking: None,
        scrolling: None,
        content: FragmentContent::OutOfFlow(OutOfFlow {
            node: node.clone(),
            align,
            safe: [None; 2],
            area: None,
        }),
        children: Fragments::default(),
    }
}

/// Lets a box that `placeholder` stands for start where `container` does along the
/// axes that are `safe`, if there is no room for it.
/// <https://drafts.csswg.org/css-align/#overflow-values>
pub fn keep_safe(placeholder: &mut Fragment, safe: [bool; 2], container: &ComputedStyle) {
    if let FragmentContent::OutOfFlow(out) = &mut placeholder.content {
        let starts = [f32::from(container.rtl), 0.0];
        out.safe = [0, 1].map(|axis| safe[axis].then_some(starts[axis]));
    }
}

/// A containing block. Rectangles are in page coordinates.
#[derive(Clone, Copy)]
pub struct Containing<'a> {
    /// The element that makes it, unless it is the window.
    pub node: Option<NodeId>,
    pub area: Rect,
    /// How text runs in it, on the page.
    pub flow: Flow,
    /// All that it scrolls to, if anything asked for that.
    pub reach: Rect,
    /// Whether lines in it start on the right, and blocks at the bottom.
    ends: [bool; 2],
    /// Whether it scrolls to what is after its end.
    pub scrolls: [bool; 2],
    writing: WritingMode,
    /// Whether all this is known yet.
    is_known: bool,
    /// How many others are around it, itself included. 0 if no box makes it.
    depth: u32,
    /// Whether breaks can still move its parts away from each other.
    is_split: bool,
    /// Set if it is a grid with lines that boxes deeper inside can ask for.
    grid: Option<&'a GridBox<'a>>,
}

/// The padding box of a grid, as the grid itself sees it.
struct GridBox<'a> {
    lines: &'a GridLines,
    /// Where its content starts.
    content: [f32; 2],
    size: [f32; 2],
    writing: WritingMode,
    /// How far down that is from the border, and where breaks moved the rows.
    top: f32,
    rows: &'a [MovedRow],
}

impl GridBox<'_> {
    /// The area that a box asks for. `whole` is the padding box for those who
    /// see it in `writing`.
    fn area(&self, style: &GridStyle, whole: Rect, writing: WritingMode) -> Rect {
        let [[left, right], [top, bottom]] = self.lines.area(style);
        let ([x, y], [width, height]) = (self.content, self.size);
        let moved = |at: f32, is_end: bool| moved_edge(self.rows, self.top + at, is_end) - self.top;
        let (top, bottom) = (top.map(|at| moved(at, false)), bottom.map(|at| moved(at, true)));
        let sides = Edges {
            top: top.map_or(0.0, |at| y + at),
            right: right.map_or(0.0, |at| width - x - at),
            bottom: bottom.map_or(0.0, |at| height - y - at),
            left: left.map_or(0.0, |at| x + at),
        };
        let Edges { top, right, bottom, left } = turn(sides, self.writing, writing);
        Rect {
            x: whole.x + left,
            y: whole.y + top,
            width: (whole.width - left - right).max(0.0),
            height: (whole.height - top - bottom).max(0.0),
        }
    }
}

/// What applies to a fragment because of those around it.
#[derive(Clone, Copy)]
pub struct Surroundings<'a> {
    /// For `position: absolute` and `fixed`.
    absolute: Containing<'a>,
    fixed: Containing<'a>,
    /// For what is on top of the page.
    window: Containing<'a>,
    /// How the boxes here see the page.
    writing: WritingMode,
    /// The whole page, if it is known where that is.
    page: Option<Rect>,
    /// How many containing blocks there are around this.
    depth: u32,
}

impl<'a> Surroundings<'a> {
    pub fn new(window: Rect, flow: Flow) -> Self {
        let writing = flow.writing;
        let block = Containing {
            node: None,
            area: window,
            flow,
            reach: window,
            ends: [flow.rtl, false],
            scrolls: [false; 2],
            writing,
            is_known: true,
            depth: 0,
            is_split: false,
            grid: None,
        };
        Self { absolute: block, fixed: block, window: block, writing, page: Some(window), depth: 0 }
    }

    /// For the root, which goes into the window.
    pub fn window(&self) -> &Containing<'a> {
        &self.window
    }

    /// For content whose place on the page is not known yet. What is not
    /// positioned in one of its own boxes stays a placeholder.
    pub fn unknown(writing: WritingMode) -> Self {
        let mut around = Self::new(Rect::default(), Flow { writing, rtl: false });
        around.page = None;
        for containing in [&mut around.absolute, &mut around.fixed, &mut around.window] {
            containing.is_known = false;
        }
        around
    }

    /// The same for a strip that is cut into columns later. Boxes in it can be
    /// next to others in it.
    pub fn strip(area: Rect, writing: WritingMode) -> Self {
        Self { page: Some(area), ..Self::unknown(writing) }
    }

    /// For content that is yet to be cut into pages, the first of which is
    /// `page`. Fixed boxes stay placeholders, as they are on all pages.
    pub fn first_page(page: Rect, flow: Flow) -> Self {
        let mut around = Self::new(page, flow);
        around.fixed.is_known = false;
        around
    }

    /// Notes how far the page goes for boxes that are not in any other.
    pub fn reach(&mut self, page: Rect) {
        for containing in [&mut self.absolute, &mut self.fixed, &mut self.window] {
            containing.reach = page;
        }
    }

    pub fn frame(&self) -> Option<Frame> {
        self.page.map(|page| Frame { page, writing: self.writing })
    }

    /// Makes a box the containing block. `is_same` is whether its own writing
    /// mode is the one here.
    fn contain(&mut self, (area, reach): (Rect, Rect), fragment: &Fragment, is_same: bool) {
        let style = &fragment.style;
        let (ends, writing) = match is_same {
            true => ([style.rtl, false], self.writing),
            false => (own_ends(style, self.writing), style.writing),
        };
        let scrolls = [style.overflow_x.scrolls(), style.overflow_y.scrolls()];
        let flow = Flow { writing: style.writing, rtl: style.rtl };
        let node = fragment.node;
        self.depth += 1;
        self.absolute = Containing {
            node,
            area,
            flow,
            reach,
            ends,
            scrolls,
            writing,
            is_known: true,
            depth: self.depth,
            is_split: false,
            grid: None,
        };
        if style.contains_fixed() {
            self.fixed = Containing { scrolls: [false; 2], ..self.absolute };
        }
    }

    /// The same as another writing mode sees it, from the corner of a box.
    #[inline(never)]
    fn turned(self, corner: Rect, writing: WritingMode) -> Self {
        let from = self.writing;
        let is_across = from.is_vertical() != writing.is_vertical();
        let turned = |mut containing: Containing<'a>| {
            for area in [&mut containing.area, &mut containing.reach] {
                let own = area.translate(-corner.x, -corner.y);
                *area = own.turned([corner.width, corner.height], from, writing);
            }
            containing.ends = turn_ends(containing.ends, from, writing);
            if is_across {
                containing.scrolls.reverse();
            }
            containing
        };
        let page = self.frame().map(|frame| frame.turned(corner, writing).page);
        Self {
            absolute: turned(self.absolute),
            fixed: turned(self.fixed),
            window: turned(self.window),
            writing,
            page,
            depth: self.depth,
        }
    }
}

/// What the end of a page depends on. Rectangles are in page coordinates.
#[derive(Clone, Copy)]
pub struct Reach {
    /// How far down content can show, in the containing block for
    /// `position: absolute` and in the flow.
    absolute: f32,
    flow: f32,
    fixed_to_window: bool,
    /// Whether this stays put when the page scrolls.
    pinned: bool,
    /// Between what the window can scroll, from left to right. Only for boxes that
    /// are placed relative to it.
    window: [f32; 2],
}

impl Reach {
    /// For a window of this width, which starts at its left side or at the right.
    pub fn of_window(width: f32, from_right: bool) -> Self {
        let window = if from_right { [f32::NEG_INFINITY, width] } else { [0.0, f32::INFINITY] };
        Self { window, ..Self::default() }
    }
}

const ANYWHERE: [f32; 2] = [f32::NEG_INFINITY, f32::INFINITY];

impl Default for Reach {
    fn default() -> Self {
        Self {
            absolute: f32::INFINITY,
            flow: f32::INFINITY,
            fixed_to_window: true,
            pinned: false,
            window: ANYWHERE,
        }
    }
}

/// All that a box scrolls to, before anything moves what is in it. This leaves
/// out what is positioned.
fn reach(fragment: &Fragment, area: Rect, [x, y]: [f32; 2]) -> Rect {
    let (width, style) = (fragment.rect.width, &fragment.style);
    let padding = style.padding.map(|side| side.resolve_size(width));
    let mut all = [area.x, area.y, area.x + area.width, area.y + area.height];
    for child in &fragment.children {
        if child.style.position.leaves_flow()
            || matches!(child.content, FragmentContent::OutOfFlow(_))
            || fragment.is_legend(child)
        {
            continue;
        }
        let rect = child.rect.translate(x, y);
        let margin = match child.is_box() {
            true => child.style.margin.map(|side| side.resolve(width).unwrap_or(0.0)),
            false => Edges::all(0.0),
        };
        let [right, down] = relative_offset(&child.style, width, None, style.rtl);
        all[0] = all[0].min(rect.x - right - margin.left - padding.left);
        all[1] = all[1].min(rect.y - down - margin.top - padding.top);
        all[2] = all[2].max(rect.x + rect.width - right + margin.right + padding.right);
        all[3] = all[3].max(rect.y + rect.height - down + margin.bottom + padding.bottom);
    }
    // Nobody can scroll to what is before the start.
    let is_flex = matches!(style.display, Display::Flex | Display::InlineFlex);
    let is_reversed = is_flex && style.flex.reverse;
    let ends = [style.rtl != (is_reversed && !style.flex.column), is_reversed && style.flex.column];
    let [left, right] = if ends[0] { [all[0], area.x + area.width] } else { [area.x, all[2]] };
    let [top, bottom] = if ends[1] { [all[1], area.y + area.height] } else { [area.y, all[3]] };
    Rect { x: left, y: top, width: right - left, height: bottom - top }
}

/// Whether anything in a fragment, whose parent is at `x`, can be between two
/// places. Without that nobody can scroll there, as to what pages hide far to the
/// left: <https://drafts.csswg.org/css-overflow-3/#unreachable-scrollable-overflow-region>
fn is_between(fragment: &Fragment, x: f32, [from, to]: [f32; 2]) -> bool {
    let is_there = |left: f32, right: f32| right > from && left < to;
    if fragment.transform().is_some() {
        return true;
    }
    let left = x + fragment.rect.x;
    if is_there(left, left + fragment.rect.width) {
        return true;
    }
    if fragment.clip().is_some_and(|clip| !is_there(x + clip.rect.x, x + clip.rect.x + clip.rect.width)) {
        return false;
    }
    let inside = fragment.children.summary();
    if inside.is_simple {
        return is_there(left + inside.reach[0], left + inside.reach[2]);
    }
    fragment.children.iter().any(|child| is_between(child, left, [from, to]))
}

/// How far down the page anything in a fragment goes, whose parent is at `x`,
/// `y`.
pub fn end(fragment: &Fragment, x: f32, y: f32, mut around: Reach) -> f32 {
    let style = &fragment.style;
    if style.is_on_top {
        around = Reach::default();
    }
    match style.position {
        Position::Fixed => around.pinned |= around.fixed_to_window,
        Position::Absolute if around.window != ANYWHERE && !is_between(fragment, x, around.window) => {
            return 0.0;
        }
        Position::Absolute => around.flow = around.absolute,
        _ => {}
    }
    let rect = fragment.rect.translate(x, y);
    let is_nothing = around.pinned || fragment.is_empty_place();
    let mut end = if is_nothing { 0.0 } else { (rect.y + rect.height).min(around.flow) };
    if fragment.children.is_empty() && style.transform.is_none() {
        return end;
    }
    if let Some(clip) = fragment.clip() {
        around.flow = around.flow.min(y + clip.rect.y + clip.rect.height);
    }
    if matches!(fragment.content, FragmentContent::Box | FragmentContent::Track(_)) {
        if style.contains_absolute() {
            around.absolute = around.flow;
            around.window = ANYWHERE;
        }
        if style.contains_fixed() {
            around.fixed_to_window = false;
        }
    }
    if !fragment.children.summary().is_simple {
        for child in &fragment.children {
            end = end.max(self::end(child, rect.x, rect.y, around));
        }
    } else if !around.pinned {
        end = end.max((rect.y + fragment.children.summary().reach[3]).min(around.flow));
    }
    if let Some([_, b, _, d, _, f]) = fragment.transform()
        && end > 0.0
    {
        // The lowest corner of what was found so far.
        let height = (end - rect.y).max(0.0);
        end = rect.y + f + (b * rect.width).max(0.0) + (d * height).max(0.0);
    }
    end
}

impl Layout<'_> {
    /// Replaces the placeholders in `fragment`, whose parent is at `x`, `y`.
    pub fn settle(&self, fragment: &mut Fragment, x: f32, y: f32, around: Surroundings) {
        self.settle_in(fragment, [x, y], around, &[]);
    }

    /// The same for all that is in a strip of columns, which starts at the origin.
    pub fn settle_strip(&self, strip: &mut Fragment, around: Surroundings) {
        // The lines of the box with the columns are right in the strip.
        let mut found = Vec::new();
        Self::find_split(&strip.children, [0.0; 2], strip.style.rtl, &mut found);
        strip.children.edit(|children| {
            children.iter_mut().for_each(|child| self.settle_in(child, [0.0; 2], around, &found));
        });
    }

    /// The same in a block with the inline boxes of `split`.
    fn settle_in(
        &self,
        fragment: &mut Fragment,
        [x, y]: [f32; 2],
        mut around: Surroundings,
        mut split: &[Split],
    ) {
        if let FragmentContent::OutOfFlow(OutOfFlow { node, align, safe, area }) = &fragment.content {
            let is_fixed = node.style.position == Position::Fixed;
            let is_on_top = node.style.is_on_top;
            let mut containing = match is_fixed {
                _ if is_on_top => around.window,
                true => around.fixed,
                false => around.absolute,
            };
            let is_placed = node.style.anchor.as_ref().is_some_and(|anchor| anchor.is_placed());
            // Anchors can be anywhere.
            let depth = if is_placed { 0 } else { containing.depth };
            self.reached.set(self.reached.get().min(depth));
            if !containing.is_known {
                let style = &node.style;
                let insets = [&style.inset.top, &style.inset.bottom];
                let is_relative = [&style.height, &style.min_height, &style.max_height]
                    .iter()
                    .any(|size| size.has_percentage() || **size == Size::Stretch);
                let is_last = self.settling.get() == Settling::Late;
                if is_last && align[1] != 0.0 && insets == [&Size::Auto; 2] && !is_relative {
                    // It is in the column where it starts, which depends on how
                    // high it is.
                    let place = fragment.rect.translate(x, y);
                    let block = Containing { area: place, ..containing };
                    let laid = self.absolute_safely(node, (&block, around.writing), place, (*align, *safe));
                    let margin = style.margin.top.resolve(place.width).unwrap_or(0.0);
                    (fragment.rect.y, fragment.rect.height) = (laid.rect.y - margin - y, 0.0);
                    if let FragmentContent::OutOfFlow(out) = &mut fragment.content {
                        out.align[1] = 0.0;
                    }
                }
                return;
            }
            // Rows of grids move at breaks, and what is aligned to the end of a
            // box moves with that.
            let can_move =
                containing.grid.is_some() || containing.is_split || area.is_some() || align[1] != 0.0;
            if can_move && self.settling.get() == Settling::Early {
                return;
            }
            let mut place = fragment.rect.translate(x, y);
            let (mut align, mut safe) = (*align, *safe);
            if is_on_top {
                // Where it would be in the page does not count:
                // <https://drafts.csswg.org/css-position-4/#top-styling>
                let starts = containing.ends.map(f32::from);
                let own = containing.alignment(&node.style, around.writing);
                align = [0, 1].map(|axis| own[axis].part().unwrap_or(starts[axis]));
                safe = [0, 1].map(|axis| (own[axis].how.safe == Some(true)).then_some(starts[axis]));
                place = containing.area;
            } else if let Some([across, down]) = area.as_deref() {
                let edges = |origin: f32, [start, end]: [Option<f32>; 2], from: f32, length: f32| {
                    let start = start.map_or(from, |at| origin + at);
                    let end = end.map_or(from + length, |at| origin + at);
                    (start, (end - start).max(0.0))
                };
                let area = &mut containing.area;
                (area.x, area.width) = edges(place.x, *across, area.x, area.width);
                (area.y, area.height) = edges(place.y, *down, area.y, area.height);
                place = *area;
            } else if let Some(grid) = containing.grid {
                containing.area = grid.area(&node.style.grid, containing.area, around.writing);
            }
            let is_in_area = containing.grid.is_some() || area.is_some() && !is_on_top;
            let mut laid = match around.frame() {
                Some(frame) if is_placed => {
                    let Some(laid) = self.anchored(node, (&containing, frame), place, align) else { return };
                    laid
                }
                None if is_placed => return self.anchors.wait(),
                _ => self.absolute_safely(node, (&containing, around.writing), place, (align, safe)),
            };
            if is_in_area {
                keep_basis(&mut laid, &node.style, containing.area.width);
            }
            laid.shift([-x, -y]);
            if let Some(breaking) = &mut laid.breaking {
                breaking.is_fresh = true;
            }
            *fragment = laid;
            self.placed.set(self.placed.get() + 1);
            count(Work::Place);
        }
        // Nothing around what is on top holds the fixed boxes in it.
        if fragment.is_box() && fragment.style.is_on_top {
            around.fixed = around.window;
        }
        let rect = fragment.rect.translate(x, y);
        let (is_free, writing) = (split.is_empty(), around.writing);
        let mut is_part = false;
        let mut whole = None;
        let mut can_spread = false;
        if fragment.is_box()
            && let Some(own) = split.iter().position(|own| fragment.node == Some(own.node))
        {
            // Those in this one come after it. Its `::before` has the same node.
            can_spread = !split[own].is_crossed;
            (whole, split) = (Some(split[own].area()), &split[own + 1..]);
            is_part = true;
        }
        // The room that a fieldset makes for its legend is like a border to all
        // but the legend.
        let mut beside = fragment.cut.as_deref().filter(|cut| cut.legend.is_some()).map(|cut| {
            let mut beside = around;
            if fragment.style.contains_absolute() {
                let area = inside_of(fragment.rect, cut.whole.border).translate(x, y);
                beside.contain((area, area), fragment, fragment.style.writing == around.writing);
            }
            beside
        });
        if fragment.is_box() && fragment.style.contains_absolute() {
            let area = whole.unwrap_or_else(|| padding_box(fragment).translate(x, y));
            let is_asked = self.anchors.is_known() && fragment.scrolling.is_some();
            let reach = if is_asked { reach(fragment, area, [rect.x, rect.y]) } else { area };
            around.contain((area, reach), fragment, fragment.style.writing == around.writing);
            around.absolute.is_split = can_spread;
            if fragment.style.contains_fixed() {
                around.fixed.is_split = can_spread;
            }
        }
        let area = around.absolute.area;
        let mut corner = [rect.x, rect.y];
        if fragment.style.writing != around.writing && !fragment.children.is_empty() {
            around = around.turned(rect, fragment.style.writing);
            beside = beside.map(|beside| beside.turned(rect, fragment.style.writing));
            corner = [0.0; 2];
        }
        if fragment.children.summary().is_open {
            let contains = fragment.is_box() && fragment.style.contains_absolute();
            // Most layouts share nearly all with the one before. Placeholders of which
            // nothing outside of here knows are replaced by the same boxes then.
            let can_stay = contains
                && is_free
                && fragment.cut.is_none()
                && fragment.breaking.is_none()
                && !self.anchors.is_known()
                && !self.cutting.get()
                && self.settling.get() == Settling::All;
            let holder = can_stay.then(|| Holder {
                style: fragment.style.clone(),
                rect,
                area,
                ends: fragment.ends,
                writing,
                window: self.window,
                room: self.room.get(),
                retries: self.retries.get(),
            });
            if let Some((settled, count)) =
                holder.as_ref().and_then(|holder| fragment.children.settled(holder))
            {
                fragment.children = settled;
                self.placed.set(self.placed.get() + count);
                return;
            }
            let before = holder.map(|holder| (holder, fragment.children.clone()));
            let (reached, placed) = (self.reached.replace(u32::MAX), self.placed.get());
            let depth = around.depth;
            let lines = fragment.children.grid_lines().filter(|_| contains);
            let own = lines.as_ref().map(|(lines, [x, y])| {
                let Rect { x: left, y: top, width, height } = around.absolute.area;
                GridBox {
                    lines,
                    content: [corner[0] + x - left, corner[1] + y - top],
                    size: [width, height],
                    writing: fragment.style.writing,
                    top: *y,
                    rows: fragment.breaking.as_ref().map_or(&[][..], |breaking| &breaking.rows[..]),
                }
            });
            let mut around = around;
            if own.is_some() {
                around.absolute.grid = own.as_ref();
                if fragment.style.contains_fixed() {
                    around.fixed.grid = own.as_ref();
                }
            }
            let mut found = Vec::new();
            is_part = is_part || Self::is_split(fragment);
            if !is_part {
                Self::find_split(&fragment.children, corner, fragment.style.rtl, &mut found);
            }
            let split = if is_part { split } else { &found };
            let legend = fragment.legend().and_then(|legend| legend.node);
            fragment.children.edit(|children| {
                for child in children {
                    let is_legend = legend.is_some() && child.node == legend;
                    let around = beside.filter(|_| is_legend).unwrap_or(around);
                    self.settle_in(child, corner, around, split);
                }
            });
            if !contains || self.reached.get() < depth {
                self.reached.set(self.reached.get().min(reached));
                return;
            }
            self.reached.set(reached);
            if let Some((holder, before)) = before {
                before.keep_settled(holder, fragment.children.clone(), self.placed.get() - placed);
            }
        }
    }

    /// The same as [`Self::absolute`] for a box without an anchor. Where it has no
    /// insets and does not fit into the room around its place, `safe` counts instead
    /// of `align`: <https://drafts.csswg.org/css-position-3/#resolving-insets>
    fn absolute_safely(
        &self,
        node: &BoxNode,
        (containing, writing): (&Containing, WritingMode),
        place: Rect,
        (align, safe): ([f32; 2], [Option<f32>; 2]),
    ) -> Fragment {
        let mut laid = self.absolute(node, (containing, writing), place, align, &Hold::default());
        if safe == [None; 2] {
            return laid;
        }
        let Edges { top, right, bottom, left } = &node.style.inset;
        let margin = node.style.margin.map(|m| m.resolve(containing.area.width).unwrap_or(0.0));
        let is_free = [[left, right], [top, bottom]].map(|insets| insets == [&Size::Auto; 2]);
        let (area, rect) = (containing.area, laid.rect);
        let axes = [
            (
                [area.x, area.width],
                [place.x, place.width],
                [rect.x - margin.left, margin.right + rect.x + rect.width],
            ),
            (
                [area.y, area.height],
                [place.y, place.height],
                [rect.y - margin.top, margin.bottom + rect.y + rect.height],
            ),
        ];
        laid.shift([0, 1].map(|axis| {
            let (around, place, [from, to]) = axes[axis];
            let room = room(around, place, align[axis]);
            match safe[axis] {
                Some(start) if is_free[axis] && to - from > room[1] - room[0] + 1.0 / 64.0 => {
                    let by = [0, 1].map(|end| room[end] - [from, to][end]);
                    by[0] + (by[1] - by[0]) * start
                }
                _ => 0.0,
            }
        }));
        laid
    }

    /// Lays out an absolutely positioned box and places its border box, in the
    /// same coordinates as `containing` and `place`:
    /// <https://drafts.csswg.org/css-position/#abspos-layout>
    pub fn absolute(
        &self,
        node: &BoxNode,
        (containing_block, writing): (&Containing, WritingMode),
        place: Rect,
        align: [f32; 2],
        hold: &Hold,
    ) -> Fragment {
        let style = &node.style;
        let Containing { area: containing, ends, .. } = *containing_block;
        let Rect { width, height, .. } = containing;
        let Edges { top, right, bottom, left } = &style.inset;
        let (left, right) = (left.resolve(width), right.resolve(width));
        let (top, bottom) = (top.resolve(height), bottom.resolve(height));
        let margin = style.margin.map(|m| m.resolve(width).unwrap_or(0.0));
        let inset = inset(style, width);
        let (horizontal, vertical) = (inset.left + inset.right, inset.top + inset.bottom);

        // Without either, the box can reach from its own place to the edge.
        let taken = |[start, end]: [Option<f32>; 2], [at, length]: [f32; 2], room: f32, align: f32| {
            match (start, end) {
                (None, None) => match align {
                    0.0 => at,
                    1.0 => room - at - length,
                    _ => {
                        // As far as it goes to both sides.
                        let middle = at + length / 2.0;
                        (room - 2.0 * middle.min(room - middle)).max(0.0)
                    }
                },
                _ => start.unwrap_or(0.0) + end.unwrap_or(0.0),
            }
        };
        let above = taken([top, bottom], [place.y - containing.y, place.height], height, align[1]);
        let taken = taken([left, right], [place.x - containing.x, place.width], width, align[0]);
        let given = width - taken - margin.left - margin.right - horizontal;
        let [across, down] = containing_block.alignment(style, writing);
        let is_usual = |place: Place| matches!(place, Place::Auto | Place::Normal);
        let is_held = |axis: usize| hold.parts[axis].is_some() || hold.is_centered[axis];
        let sizing = match across.how.place {
            _ if left.is_none() || right.is_none() => Sizing::ShrinkToFit,
            place if is_usual(place) && is_held(0) => Sizing::ShrinkToFit,
            Place::Auto | Place::Normal => Sizing::Stretch,
            Place::Stretch => Sizing::Fill,
            _ => Sizing::ShrinkToFit,
        };
        let without = |ends: f32| (height - ends - margin.top - margin.bottom - vertical).max(0.0);
        let size = |size: &Size| match size {
            Size::Stretch => Some(without(above)),
            size => content_size(size, Some(height), vertical, style),
        };
        let clamp = |content: f32| {
            let content = content.min(size(&style.max_height).unwrap_or(f32::INFINITY));
            content.max(size(&style.min_height).unwrap_or(0.0))
        };
        let proportion = Proportion::new(style, node.replaced.as_ref(), &inset);
        let is_told = down.how.place == Place::Stretch;
        let stretches = match down.how.place {
            place if is_usual(place) && is_held(1) => false,
            Place::Auto | Place::Normal => node.replaced.is_none() && !style.display.is_table(),
            _ => is_told,
        };
        let has_stretched_limit =
            !style.display.is_table() && [&style.min_height, &style.max_height].contains(&&Size::Stretch);
        let mut filled = match (top, bottom, &style.height) {
            (.., Size::Stretch) => size(&Size::Stretch).map(clamp),
            (Some(_), Some(_), Size::Auto) if stretches => size(&Size::Stretch).map(clamp),
            // Only here is it known what is left between the insets.
            (.., own) if has_stretched_limit => size(own).map(clamp),
            _ => None,
        };
        // Lines that go down have as much room as there is between the insets.
        let by_basis = |size: &Size| matches!(size, Size::Fixed(size) if size.has_percentage());
        let room = match style.height == Size::Auto && node.across().is_some() {
            true if !by_basis(&style.min_height) && !by_basis(&style.max_height) => {
                without(top.unwrap_or(0.0) + bottom.unwrap_or(0.0)) + vertical
            }
            _ => height,
        };
        let basis = (width, Some(room));
        let inner = filled.or_else(|| self.inner_height(node, basis, false).0);
        let mut content = self.content_width_in(node, basis, given.max(0.0), sizing, inner);
        if let Some(proportion) = proportion
            && let Some(height) = filled
        {
            if style.width == Size::Auto && sizing == Sizing::ShrinkToFit {
                let across = |size: &Size| content_size(size, Some(width), horizontal, style);
                let least = across(&style.min_width).unwrap_or_else(|| match style.overflow_x.scrolls() {
                    true => 0.0,
                    false => self.within(inner, false, || self.intrinsic(node, Intrinsic::Min)),
                });
                let most = across(&style.max_width).unwrap_or(f32::INFINITY);
                content = proportion.across(height).min(most).max(least);
            } else if style.height == Size::Auto && !is_told {
                // The width is known, so the ratio decides.
                filled = None;
            }
        }
        let mut space = Space::new(width, Some(room), Sizing::ShrinkToFit, true);
        space.exact_width = Some(content + horizontal);
        if has_stretched_limit && filled.is_none() && proportion.is_none() && node.replaced.is_none() {
            let free = Space { ignore_height: true, ignore_limits: true, ..space };
            filled = Some(clamp(self.measure(node, free).height - vertical));
        }
        if let Some(filled) = &mut filled
            && [&style.min_height, &style.max_height].into_iter().any(is_by_content)
        {
            let natural = self.measure(node, Space { ignore_height: true, ..space }).natural - vertical;
            if is_by_content(&style.max_height) {
                *filled = filled.min(natural);
            }
            if is_by_content(&style.min_height) {
                *filled = filled.max(natural);
            }
        }
        space.exact_height = filled.map(|filled| filled + vertical);
        let mut fragment = self.block(node, space).fragment;

        // Without anything else an area decides where a box goes in it.
        let held = |axis: usize, aligned: &Aligned| {
            let is_usual = is_usual(aligned.how.place);
            let part = hold.parts[axis].filter(|_| is_usual);
            let is_centered = aligned.how.place == Place::AnchorCenter || is_usual && hold.is_centered[axis];
            let center = hold.centers.filter(|_| is_centered).map(|centers| centers[axis]);
            let is_unsafe = aligned.how.safe == Some(false) || part.is_some_and(|(_, is_unsafe)| is_unsafe);
            (part.map(|(part, _)| part).or_else(|| aligned.part()), is_unsafe, center)
        };
        let limits = |axis: usize| {
            let limits = hold.limits.unwrap_or(containing);
            if axis == 0 { [limits.x, limits.x + limits.width] } else { [limits.y, limits.y + limits.height] }
        };
        let (part, is_unsafe, center) = held(0, &across);
        let x = Line {
            start: left,
            end: right,
            containing: [containing.x, width],
            place: [place.x, place.width],
            align: align[0],
            size: fragment.rect.width,
            margins: [&style.margin.left, &style.margin.right],
            basis: width,
            keep_start: true,
            reverse: ends[0],
            part,
            is_unsafe,
            center,
            limits: limits(0),
            scrolls: containing_block.scrolls[0],
        };
        let (part, is_unsafe, center) = held(1, &down);
        let y = Line {
            start: top,
            end: bottom,
            containing: [containing.y, height],
            place: [place.y, place.height],
            align: align[1],
            size: fragment.rect.height,
            margins: [&style.margin.top, &style.margin.bottom],
            basis: width,
            keep_start: false,
            reverse: ends[1],
            part,
            is_unsafe,
            center,
            limits: limits(1),
            scrolls: containing_block.scrolls[1],
        };
        (fragment.rect.x, fragment.rect.y) = (x.position(), y.position());
        fragment
    }
}

/// From where to where a box without insets can be in its containing block if it
/// lines up with a part of its place. All are a start and a length, but the result.
fn room([start, length]: [f32; 2], [at, size]: [f32; 2], align: f32) -> [f32; 2] {
    let (end, last) = (start + length, at + size);
    if align <= 0.0 {
        return [at, end.max(at)];
    }
    if align >= 1.0 {
        return [start.min(last), last];
    }
    let middle = at + size * align;
    let half = (middle - start).min(end - middle).max(0.0);
    [middle - half, middle + half]
}

/// What an anchor says about where a box goes, from left to right and from top
/// to bottom.
#[derive(Clone, Copy, Default)]
pub struct Hold {
    /// How much of the free room goes before the box if its style does not
    /// say so, and whether it stays there even if it ends up outside.
    pub parts: [Option<(f32, bool)>; 2],
    /// Whether it goes to the middle of the anchor instead.
    pub is_centered: [bool; 2],
    pub centers: Option<[f32; 2]>,
    /// The containing block without an area.
    pub limits: Option<Rect>,
}

/// How an absolutely positioned box is aligned in one axis.
struct Aligned {
    how: Alignment,
    ends: Ends,
}

impl Aligned {
    fn part(&self) -> Option<f32> {
        part(self.how, self.ends)
    }
}

impl Containing<'_> {
    /// How a box in here is aligned, from left to right and from top to bottom
    /// for those who see it in `writing`.
    fn alignment(&self, style: &ComputedStyle, writing: WritingMode) -> [Aligned; 2] {
        let mut how = [style.flex.justify_self, style.flex.align_self];
        if self.writing.is_vertical() != writing.is_vertical() {
            how.reverse();
        }
        let item = own_ends(style, writing);
        let left = turn_ends([false; 2], self.writing, writing);
        let aligned = |axis: usize| Aligned {
            how: how[axis],
            ends: Ends { around: self.ends[axis], item: item[axis], left: left[axis] },
        };
        [aligned(0), aligned(1)]
    }
}

/// One axis of an absolutely positioned box. Pairs are a start and a length,
/// or a start and an end.
struct Line<'a> {
    start: Option<f32>,
    end: Option<f32>,
    containing: [f32; 2],
    place: [f32; 2],
    align: f32,
    size: f32,
    margins: [&'a Size; 2],
    /// What percentages in margins refer to.
    basis: f32,
    /// Whether a box that is too large for its margins stays at the start.
    keep_start: bool,
    /// Whether the start gives way if there is too much of everything.
    reverse: bool,
    /// How much of the free room goes before the box, if its style says so.
    part: Option<f32>,
    /// Whether it does so even if the box ends up outside.
    is_unsafe: bool,
    /// Where its middle goes if there is an anchor there.
    center: Option<f32>,
    /// What it stays in, as a start and an end.
    limits: [f32; 2],
    /// Whether the containing block scrolls to what is after its end.
    scrolls: bool,
}

impl Line<'_> {
    /// Where the border box starts.
    fn position(&self) -> f32 {
        let [before, after] = self.margins.map(|m| m.resolve(self.basis));
        let [origin, length] = self.containing;
        let (first, last) = (before.unwrap_or(0.0), after.unwrap_or(0.0));
        match (self.start, self.end) {
            (Some(start), Some(end))
                if (self.part.is_some() || self.center.is_some()) && before.is_some() && after.is_some() =>
            {
                let outer = self.size + first + last;
                let spare = length - start - end - outer;
                let mut at = match self.center {
                    Some(center) => center - origin - outer / 2.0,
                    None => start + spare * self.part.unwrap_or(0.0),
                };
                if (spare < 0.0 || self.center.is_some()) && !self.is_unsafe {
                    // <https://drafts.csswg.org/css-align/#auto-safety-position>
                    let [mut least, mut most] = [start, length - end];
                    if spare < 0.0 {
                        // Safe and default alignment both cover the inset box
                        // as far as the original containing block allows.
                        at = at.max(most - outer).min(least);
                        least = least.min(self.limits[0] - origin);
                        most = most.max(self.limits[1] - origin);
                        if self.scrolls {
                            if self.reverse {
                                least = f32::NEG_INFINITY;
                            } else {
                                most = f32::INFINITY;
                            }
                        }
                    }
                    at = match self.reverse {
                        true => at.max(least).min(most - outer),
                        false => at.min(most - outer).max(least),
                    };
                }
                origin + at + first
            }
            (Some(start), Some(end)) => {
                let spare = length - start - end - self.size - first - last;
                let before = match (before, after) {
                    (None, None) if spare < 0.0 && self.keep_start => {
                        if self.reverse {
                            spare
                        } else {
                            0.0
                        }
                    }
                    (None, None) => spare / 2.0,
                    (None, Some(_)) => spare,
                    (Some(_), Some(_)) if self.reverse => first + spare,
                    (Some(before), _) => before,
                };
                origin + start + before
            }
            (Some(start), None) => origin + start + first,
            (None, Some(end)) => origin + length - end - last - self.size,
            (None, None) => {
                let [origin, length] = self.place;
                origin + (length - self.size - first - last) * self.align + first
            }
        }
    }
}

fn padding_box(fragment: &Fragment) -> Rect {
    inside_of(fragment.rect, fragment.border)
}

fn inside_of(rect: Rect, border: Edges<f32>) -> Rect {
    Rect {
        x: rect.x + border.left,
        y: rect.y + border.top,
        width: (rect.width - border.left - border.right).max(0.0),
        height: (rect.height - border.top - border.bottom).max(0.0),
    }
}

/// Whether something in a box goes across all columns.
fn has_spanner(fragment: &Fragment) -> bool {
    let Some(breaking) = &fragment.breaking else { return false };
    breaking.spans.is_some() || breaking.lines.is_empty() && fragment.children.iter().any(has_spanner)
}

/// An inline box in several pieces that contains absolutely positioned ones.
struct Split {
    node: NodeId,
    /// Whether the lines start on the right. The direction of the box itself
    /// doesn't matter: <https://github.com/w3c/csswg-drafts/issues/8284>
    rtl: bool,
    /// Its parts of the first and the last line that it is on.
    first: Rect,
    last: Rect,
    /// Whether something in between goes across all columns. Its parts are only
    /// together until that is taken out.
    is_crossed: bool,
}

impl Split {
    /// From where it starts to where it ends:
    /// <https://drafts.csswg.org/css-position/#def-cb>
    fn area(&self) -> Rect {
        let (from, to) = if self.rtl { (self.last, self.first) } else { (self.first, self.last) };
        Rect {
            x: from.x,
            y: self.first.y,
            width: (to.x + to.width - from.x).max(0.0),
            height: (self.last.y + self.last.height - self.first.y).max(0.0),
        }
    }
}

impl Layout<'_> {
    /// Whether an inline box around this one can go on after it: this is an
    /// inline box too, a block that splits one, or an anonymous block with a part
    /// of what is in the one around.
    fn is_split(fragment: &Fragment) -> bool {
        fragment.is_box()
            && match fragment.style.display {
                Display::Inline => true,
                Display::Block => fragment.node.is_none() || fragment.is_piece(),
                _ => false,
            }
    }

    /// Finds the inline boxes in a block that `Split` is about.
    fn find_split(fragments: &[Fragment], [x, y]: [f32; 2], rtl: bool, found: &mut Vec<Split>) {
        for fragment in fragments {
            if !found.is_empty() && has_spanner(fragment) {
                found.iter_mut().for_each(|split| split.is_crossed = true);
            }
            if !Self::is_split(fragment) {
                continue;
            }
            let style = &fragment.style;
            if let Some(node) = fragment.node
                && style.display == Display::Inline
                && fragment.ends != [true; 2]
                && style.contains_absolute()
            {
                let area = padding_box(fragment).translate(x, y);
                // Text in both directions can cut it on one line.
                let join = |other: &mut Rect| {
                    let is_same = other.y == area.y;
                    if is_same {
                        let end = (other.x + other.width).max(area.x + area.width);
                        other.x = other.x.min(area.x);
                        other.width = end - other.x;
                    }
                    is_same
                };
                match found.iter_mut().find(|other| other.node == node) {
                    Some(split) => {
                        join(&mut split.first);
                        if !join(&mut split.last) {
                            split.last = area;
                        }
                    }
                    None => found.push(Split { node, rtl, first: area, last: area, is_crossed: false }),
                }
            }
            Self::find_split(&fragment.children, [x + fragment.rect.x, y + fragment.rect.y], rtl, found);
        }
    }
}
