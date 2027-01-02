//! Boxes that scroll, and those that stick: how far they can move, and what
//! moves with them.
//!
//! <https://drafts.csswg.org/css-overflow-3/#scrollable>,
//! <https://drafts.csswg.org/css-position-3/#stickypos-insets>
//!
//! Layout and the display list have everything in the place where it is without
//! any scrolling. Drawing, hit testing and geometry look up the shifts here, so
//! that scrolling needs none of the work before.

use crate::hiding::Hiding;
use crate::snaps::{Area, Snaps};
use crate::view::is_checking;
use spook_css::hash::FastMap;
use spook_css::scroll::Overscroll;
use spook_css::{
    ComputedStyle, Display, Edges, FlexWrap, LengthPercentage, Overflow, Position, Viewport, WritingMode,
};
use spook_dom::{Document, NodeId};
use spook_graphics::Shift;
use spook_layout::{Fragment, FragmentContent, LayoutTree, Rect, has_room};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

/// How far each box is scrolled. Those that are not shown stay in here.
pub type Offsets = FastMap<NodeId, [f32; 2]>;

#[derive(Clone, Copy)]
pub enum WheelTarget {
    Group(NodeId),
    Box(Option<NodeId>),
}

/// `[left, top, right, bottom]`
pub type Bounds = [f32; 4];

/// How many boxes in a row can be placed next to each other and still move
/// along.
pub const MAX_CHAIN: usize = 8;

const NOTHING: Bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];

pub fn join(a: Bounds, b: Bounds) -> Bounds {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

pub fn shifted([left, top, right, bottom]: Bounds, [x, y]: [f32; 2]) -> Bounds {
    [left + x, top + y, right + x, bottom + y]
}

pub fn bounds(rect: Rect) -> Bounds {
    [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height]
}

/// The last box around something that moves it, by its place in
/// [`Tree::movers`], and whether it stays when the page scrolls.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Link {
    pub mover: Option<u32>,
    pub is_pinned: bool,
}

/// What moves the content of a box, by how that is positioned.
#[derive(Clone, Copy, Debug)]
pub struct Links {
    flow: Link,
    absolute: Link,
    fixed: Link,
}

impl Default for Links {
    fn default() -> Self {
        let fixed = Link { mover: None, is_pinned: true };
        Self { flow: Link::default(), absolute: Link::default(), fixed }
    }
}

impl Links {
    /// What moves `fragment` itself.
    pub fn of(&self, tree: &Tree, fragment: &Fragment) -> Link {
        if fragment.style.is_on_top {
            // Only the window is around it.
            let links = Self::default();
            let is_fixed = fragment.style.position == Position::Fixed;
            let link = if is_fixed { links.fixed } else { links.absolute };
            return Link { mover: tree.single(fragment), ..link };
        }
        let link = match fragment.style.position {
            Position::Absolute => self.absolute,
            Position::Fixed => self.fixed,
            Position::Sticky => self.flow,
            _ => return self.flow,
        };
        Link { mover: tree.single(fragment).or(link.mover), ..link }
    }

    /// The same for what is inside of it. `own` is what moves it.
    pub fn inside(&self, tree: &Tree, fragment: &Fragment, own: Link) -> Self {
        let around = if fragment.style.is_on_top { Self::default() } else { *self };
        let mut links = Self { flow: own, ..around };
        if let Some(scroller) = tree.scroller(fragment) {
            links.flow.mover = Some(scroller);
        }
        links.held_by(fragment)
    }

    /// The same for one child, given what is `around` the box. The legend of a
    /// fieldset does not scroll with the others.
    pub fn of_child(self, around: Self, fragment: &Fragment, own: Link, child: &Fragment) -> Self {
        if !fragment.is_legend(child) {
            return self;
        }
        let around = if fragment.style.is_on_top { Self::default() } else { around };
        Self { flow: own, ..around }.held_by(fragment)
    }

    /// Whatever moves the content of a box also moves what is positioned in it.
    fn held_by(mut self, fragment: &Fragment) -> Self {
        if fragment.is_box() && fragment.style.contains_absolute() {
            self.absolute = self.flow;
            if fragment.style.contains_fixed() {
                self.fixed = self.flow;
            }
        }
        self
    }
}

/// The longest pause within a gesture, and before its momentum.
const PAUSE: Duration = Duration::from_millis(150);

/// Fingers that move on a trackpad, and the momentum after that.
#[derive(Clone)]
pub struct Gesture<T> {
    pub last: Instant,
    /// How far it went in all.
    path: [f32; 2],
    /// What each axis scrolls until the end, once that is known.
    pub targets: [Option<T>; 2],
}

impl<T> Gesture<T> {
    /// Starts a new one, unless one goes on.
    pub fn start(current: &mut Option<Self>, at: Instant) {
        if current.as_ref().is_none_or(|gesture| gesture.is_over(at)) {
            *current = Some(Self { last: at, path: [0.0; 2], targets: [None, None] });
        }
    }

    pub fn is_over(&self, at: Instant) -> bool {
        at.saturating_duration_since(self.last) >= PAUSE
    }

    /// How far a turn of the wheel scrolls, and the gesture that it is part of.
    pub fn turn(current: Option<Self>, mut by: [f32; 2], at: Instant) -> ([f32; 2], Option<Self>) {
        let Some(mut gesture) = current.filter(|gesture| !gesture.is_over(at)) else { return (by, None) };
        let path = [gesture.path[0] + by[0].abs(), gesture.path[1] + by[1].abs()];
        (gesture.last, gesture.path) = (at, path);
        // Fingers never move in a perfectly straight line.
        for axis in 0..2 {
            if path[axis] * 2.0 < path[1 - axis] {
                by[axis] = 0.0;
            }
        }
        (by, Some(gesture))
    }

    /// The same with other names for its targets, if all of them have one.
    pub fn map<U>(&self, name: impl Fn(&T) -> Option<U>) -> Option<Gesture<U>> {
        let mut targets = [None, None];
        for (new, old) in targets.iter_mut().zip(&self.targets) {
            if let Some(old) = old {
                *new = Some(name(old)?);
            }
        }
        Some(Gesture { last: self.last, path: self.path, targets })
    }
}

/// Something that moves what is in it.
pub struct Mover {
    group: Option<NodeId>,
    pub node: Option<NodeId>,
    pub around: Link,
    pub shift: Arc<Shift>,
    /// What transforms around it make of a shift.
    linear: [f32; 4],
    pub kind: Kind,
}

impl Mover {
    pub fn scroller(&self) -> Option<&Scroller> {
        match &self.kind {
            Kind::Scroller(scroller) => Some(scroller),
            Kind::Sticky(_) | Kind::Anchored(..) => None,
        }
    }
}

pub enum Kind {
    Scroller(Scroller),
    Sticky(Sticky),
    /// Next to an element, in some of the two axes. Layout already counted a
    /// part of the way.
    Anchored(NodeId, [bool; 2], [f32; 2]),
}

pub struct Scroller {
    /// The padding box. This and other places are as if nothing had a transform.
    pub port: Rect,
    padding: Edges<f32>,
    /// The least and greatest offsets, across and down.
    pub range: [[f32; 2]; 2],
    /// By how much its content is larger than the port, also where that is only
    /// cut off.
    pub beyond: [f32; 2],
    pub overflow: [Overflow; 2],
    pub overscroll: [Overscroll; 2],
    pub snaps: Option<Snaps>,
    /// Whether `content-visibility` skips what is in it.
    is_empty: bool,
}

impl Scroller {
    /// A gesture starting against a contained edge belongs to this box
    /// even before it moves. A reversal can then scroll it back.
    fn accepts(&self, axis: usize, from: f32, by: f32, latch: bool) -> bool {
        let [min, max] = self.range[axis];
        self.overflow[axis].is_user_scrollable()
            && ((from + by).clamp(min, max) != from || (latch && self.overscroll[axis] != Overscroll::Auto))
    }

    pub fn allows_user_scroll(&self) -> bool {
        (0..2).any(|axis| {
            let [min, max] = self.range[axis];
            max > min && self.overflow[axis].is_user_scrollable()
        })
    }
}

pub struct Sticky {
    rect: Rect,
    margin: Edges<f32>,
    /// What it never leaves. Set if that is all that a box scrolls.
    inside: Rect,
    fills: Option<u32>,
    /// First mover inside the table grid. Earlier movers shift the grid too.
    table_start: Option<u32>,
    /// How far from the edges it wants to be at least.
    insets: Edges<Option<f32>>,
    /// Where it wants to be: what scrolls without its padding.
    port: Rect,
    /// Whether the right edge matters more if there is no room for both.
    rtl: bool,
}

/// What holds a sticky box along one axis, as places on the page.
pub struct Hold {
    /// The box itself where layout put it.
    pub edges: [f32; 2],
    /// How far these can go.
    pub inside: [f32; 2],
    /// What they do not go past while they can, before anything is scrolled.
    pub lines: [Option<f32>; 2],
}

impl Sticky {
    fn hold(&self, axis: usize) -> Hold {
        let Self { rect, margin, inside, insets, port, .. } = self;
        let ends = |rect: &Rect| match axis {
            0 => [rect.x, rect.x + rect.width],
            _ => [rect.y, rect.y + rect.height],
        };
        let (margins, insets) = match axis {
            0 => ([margin.left, margin.right], [insets.left, insets.right]),
            _ => ([margin.top, margin.bottom], [insets.top, insets.bottom]),
        };
        let ([start, end], [first, last]) = (ends(inside), ends(port));
        Hold {
            edges: ends(rect),
            inside: [start + margins[0], end - margins[1]],
            lines: [insets[0].map(|by| first + by), insets[1].map(|by| last - by)],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct MarkerArea {
    node: NodeId,
    column: Option<usize>,
    edges: [[f32; 2]; 2],
    snap: [Option<f32>; 2],
}

fn marker_areas(group: &Fragment, rect: Rect, port: Rect, range: [[f32; 2]; 2]) -> Vec<MarkerArea> {
    let mut result = Vec::new();
    let mut open = vec![(group, rect)];
    let padding = &group.style.scroll.padding;
    let inset = |side, size| padding.get(side).as_ref().map_or(0.0, |p| p.resolve(size));
    while let Some((parent, at)) = open.pop() {
        for child in &parent.children {
            let box_rect = child.rect.translate(at.x, at.y);
            let generated = &child.style.generated;
            let Some(node) = child.node.filter(|_| generated.marker_owner == group.node) else {
                open.push((child, box_rect));
                continue;
            };
            let scroll = &child.style.scroll;
            let margin = scroll.margin.map(|m| m.resolve(0.0));
            let [x, y, right, bottom] = bounds(box_rect.translate(-port.x, -port.y));
            let edges = [
                [
                    x - margin.left - inset(3, port.width),
                    right + margin.right + inset(1, port.width) - port.width,
                ],
                [
                    y - margin.top - inset(0, port.height),
                    bottom + margin.bottom + inset(2, port.height) - port.height,
                ],
            ];
            let snap = Area::new(Some(node), scroll, bounds(box_rect))
                .map_or([None; 2], |area| Snaps::marker(&group.style, port, range, area));
            result.push(MarkerArea { node, column: generated.marker_column, edges, snap });
        }
    }
    result
}

/// Everything that moves in a document, from the outside in.
#[derive(Default)]
pub struct Tree {
    groups: FastMap<NodeId, (u32, Vec<MarkerArea>)>,
    revealed: RwLock<FastMap<NodeId, MarkerArea>>,
    pub movers: Vec<Mover>,
    scrollers: FastMap<usize, u32>,
    /// What moves by itself, and not what is in it.
    single: FastMap<usize, u32>,
    /// What moves the boxes that others are placed next to.
    anchors: FastMap<NodeId, Option<Link>>,
    nodes: FastMap<NodeId, u32>,
    /// The size of the window and how far the page scrolls in it.
    window: [f32; 2],
    pub range: [[f32; 2]; 2],
    pub snaps: Option<Snaps>,
    /// The transforms of fragments that got another one since the layout, by
    /// where these are in memory.
    turned: RwLock<FastMap<usize, [f32; 6]>>,
    is_turned: AtomicBool,
    /// What moves boxes that are next to others, and how much room they have if
    /// they would go somewhere else without it.
    placed: Vec<(usize, Option<[f32; 4]>)>,
    /// Which of those do not show.
    hiding: Hiding,
    /// How far what is on top of the page reaches.
    top: Option<Bounds>,
    /// How often something was found that depends on where it is, or that others
    /// have to know of.
    notes: u32,
}

pub fn address(fragment: &Fragment) -> usize {
    std::ptr::from_ref(fragment).addr()
}

/// The parts of a document that a box can reach, by how they are positioned, from
/// the corner of the one around it.
struct Reach {
    flow: Bounds,
    absolute: Bounds,
    fixed: Bounds,
    /// Where scrolling should end, in the same order, on the page.
    snaps: [Vec<Area>; 3],
}

/// The containing block, and how transforms change directions.
#[derive(Clone, Copy)]
struct Around {
    content: Rect,
    /// Set if that is all that a box scrolls.
    fills: Option<u32>,
    /// The table grid and the first mover belonging to its contents.
    table: Option<(Rect, u32)>,
    linear: [f32; 4],
    rtl: bool,
    /// Whether this is on a line that is not there, see
    /// [`Fragment::is_empty_line`].
    hollow: bool,
    /// What positioned boxes scroll with, if that is all that contains them, and
    /// where it starts from the corner of the box around.
    port: Option<(Bounds, [bool; 2])>,
}

/// Leaves out what is wholly before the start of what scrolls, as nobody gets
/// there: <https://drafts.csswg.org/css-overflow-3/#unreachable-scrollable-overflow-region>
fn reachable(shown: Bounds, port: Option<(Bounds, [bool; 2])>) -> Bounds {
    let is_beyond = |([left, top, right, bottom], ends): (Bounds, [bool; 2])| {
        (if ends[0] { shown[0] >= right } else { shown[2] <= left })
            || (if ends[1] { shown[1] >= bottom } else { shown[3] <= top })
    };
    if port.is_some_and(is_beyond) { NOTHING } else { shown }
}

impl Tree {
    /// Whether what is in an element can scroll there.
    pub fn scrolls(&self, node: NodeId) -> bool {
        self.nodes.contains_key(&node)
    }

    /// The tree has to stay where it is in memory, except for the root.
    pub fn new(document: &Document, layout: &LayoutTree, viewport: Viewport) -> Self {
        let Viewport { width, height, .. } = viewport;
        let anchors = layout.anchors.iter().map(|node| (*node, None)).collect();
        let mut tree = Self { window: [width, height], anchors, ..Self::default() };
        let Some(root) = &layout.root else { return tree };
        let content = Rect { x: 0.0, y: 0.0, width, height: layout.height };
        let linear = [1.0, 0.0, 0.0, 1.0];
        let port = Some(([0.0, 0.0, width, height], [root.style.rtl, false]));
        let around = Around { content, fills: None, table: None, linear, rtl: false, hollow: false, port };
        let reach = tree.walk(document, root, [0.0; 2], Links::default(), around);
        let mut hiding = std::mem::take(&mut tree.hiding);
        hiding.follow(root, &tree);
        tree.hiding = hiding;
        let [flow, absolute, _] = reach.snaps;
        let [left, _, right, _] = join(join(reach.flow, reach.absolute), tree.top.unwrap_or(NOTHING));
        let across = if root.style.rtl { [left.min(0.0), 0.0] } else { [0.0, (right - width).max(0.0)] };
        tree.range = [whole(across), whole([0.0, (layout.height - height).max(0.0)])];
        let areas = flow.into_iter().chain(absolute).collect();
        tree.snaps = Snaps::new(&root.style, tree.port(None), tree.range, areas);
        for index in 0..tree.movers.len() {
            let Kind::Sticky(Sticky { fills: Some(fills), .. }) = tree.movers[index].kind else { continue };
            let range = tree.range_of(Some(fills));
            if let Kind::Sticky(sticky) = &mut tree.movers[index].kind {
                let inside = &mut sticky.inside;
                (inside.x, inside.y) = (inside.x + range[0][0], inside.y + range[1][0]);
                inside.width += range[0][1] - range[0][0];
                inside.height += range[1][1] - range[1][0];
            }
        }
        tree
    }

    /// The size of the window that this is for.
    pub fn window(&self) -> [f32; 2] {
        self.window
    }

    /// Whether a box is next to something in an element, which then may not move
    /// without another layout.
    pub fn holds_anchors(&self, document: &Document, node: NodeId) -> bool {
        self.anchors.keys().any(|anchor| document.flat_ancestors(*anchor).any(|around| around == node))
    }

    /// Gives a fragment another transform.
    pub fn turn(&self, address: usize, transform: [f32; 6]) {
        self.turned.write().unwrap_or_else(PoisonError::into_inner).insert(address, transform);
        self.is_turned.store(true, Ordering::Relaxed);
    }

    /// The transform that a fragment got since the layout.
    pub fn turned(&self, address: usize) -> Option<[f32; 6]> {
        self.turned.read().unwrap_or_else(PoisonError::into_inner).get(&address).copied()
    }

    /// The transform that a fragment has by now.
    pub fn transform(&self, fragment: &Fragment) -> Option<[f32; 6]> {
        let own = fragment.transform()?;
        if !self.is_turned.load(Ordering::Relaxed) {
            return Some(own);
        }
        self.turned(address(fragment)).or(Some(own))
    }

    fn walk(
        &mut self,
        document: &Document,
        fragment: &Fragment,
        [x, y]: [f32; 2],
        links: Links,
        mut around: Around,
    ) -> Reach {
        let style = &fragment.style;
        let rect = fragment.rect.translate(x, y);
        if style.position == Position::Sticky {
            let link = links.flow;
            let sticky = self.new_sticky(fragment, rect, link, around);
            self.single.insert(address(fragment), self.movers.len() as u32);
            self.add(fragment, link, around.linear, Kind::Sticky(sticky));
        }
        if let Some(anchored) = fragment.anchored()
            && let Some(anchor) = anchored.anchor
        {
            let link = links.of(self, fragment);
            self.single.insert(address(fragment), self.movers.len() as u32);
            let has_others = anchored.style.anchor.as_ref().is_some_and(|anchor| anchor.tries.is_some());
            self.placed.push((self.movers.len(), anchored.room.filter(|_| has_others)));
            self.add(fragment, link, around.linear, Kind::Anchored(anchor, anchored.axes, anchored.moved));
        }
        if style.is_on_top {
            around.linear = [1.0, 0.0, 0.0, 1.0];
        }
        self.notes += u32::from(self.hiding.watch(fragment, self.single(fragment)));
        let own = links.of(self, fragment);
        self.note_anchor(fragment, own);
        let transform = fragment.transform();
        if let Some([a, b, c, d, ..]) = transform {
            let [e, f, g, h] = around.linear;
            around.linear = [e * a + g * b, f * a + h * b, e * c + g * d, f * c + h * d];
        }
        let border = fragment.border;
        let port = Rect {
            x: rect.x + border.left,
            y: rect.y + border.top,
            width: (rect.width - border.left - border.right).max(0.0),
            height: (rect.height - border.top - border.bottom).max(0.0),
        };
        let is_block = matches!(fragment.content, FragmentContent::Box) && style.display != Display::Inline;
        let scroller = (is_block && is_scroller(document, fragment)).then(|| {
            let index = self.movers.len() as u32;
            self.scrollers.insert(address(fragment), index);
            let overflow = [style.overflow_x, style.overflow_y];
            let overscroll = style.scroll.overscroll;
            let padding = style.padding.map(|length| length.resolve_size(around.content.width));
            let range = [[0.0; 2]; 2];
            let is_empty = style.skips_content() && fragment.children.is_empty();
            let beyond = [0.0; 2];
            let scroller =
                Scroller { port, padding, range, beyond, overflow, overscroll, snaps: None, is_empty };
            self.add(fragment, own, around.linear, Kind::Scroller(scroller));
            index
        });
        // Blocks around lines that no element makes contain nothing.
        let is_anonymous = fragment.node.is_none() && style.display == Display::Block;
        if fragment.is_box() && style.display != Display::Inline && !is_anonymous {
            let padding = |length: &LengthPercentage| length.resolve_size(around.content.width);
            let Edges { top, right, bottom, left } = style.padding.map(padding);
            around.fills = scroller;
            around.rtl = style.rtl;
            around.content = Rect {
                x: port.x + left,
                y: port.y + top,
                width: (port.width - left - right).max(0.0),
                height: (port.height - top - bottom).max(0.0),
            };
            if style.display.is_table() || !style.display.is_table_part() {
                around.table = style.display.is_table().then_some((port, self.movers.len() as u32));
            }
        }

        // Nobody scrolls to such a line or the empty elements on it, only to
        // positioned boxes in those.
        around.hollow = fragment.is_empty_line() || (around.hollow && fragment.is_empty_inline());

        let inside = links.inside(self, fragment, own);
        let (mut content, mut legend) = (NOTHING, NOTHING);
        let mut reach = Reach { flow: NOTHING, absolute: NOTHING, fixed: NOTHING, snaps: Default::default() };
        let mut areas = Vec::new();
        let (absolute, fixed) = (style.contains_absolute(), style.contains_fixed());
        let is_box = fragment.is_box();
        let own_port = scroller.map(|_| (bounds(port.translate(-rect.x, -rect.y)), ends(style)));
        // Each box counts by itself, before it is joined with others.
        let port_around = around.port;
        let corner = [fragment.rect.x, fragment.rect.y];
        if is_box && absolute {
            around.port = own_port;
        } else if let Some((port, _)) = &mut around.port {
            *port = shifted(*port, corner.map(|v| -v));
        }
        let summary = fragment.children.summary();
        let is_simple =
            summary.is_simple && !summary.has_hollow && !around.hollow && fragment.legend().is_none();
        if is_simple {
            content = summary.reach;
            if !self.anchors.is_empty() {
                self.note_anchors(fragment, inside.flow);
            }
        }
        // What did not change since the last layout is as large as it was there.
        let can_know = !is_simple
            && scroller.is_none()
            && self.anchors.is_empty()
            && fragment.legend().is_none()
            && !fragment.children.is_empty();
        let case =
            u8::from(is_box && absolute) | u8::from(is_box && fixed) << 1 | u8::from(around.hollow) << 2;
        let known = can_know.then(|| fragment.children.reached(case)).flatten();
        if let Some(known) = known {
            [content, reach.absolute, reach.fixed] = known;
        }
        let notes = self.notes;
        let is_known = is_simple || known.is_some() && !is_checking();
        if !is_known {
            // All of it is found again below.
            [content, reach.absolute, reach.fixed] = [NOTHING; 3];
        }
        for child in fragment.children.iter().filter(|_| !is_known) {
            #[cfg(test)]
            tests::WALKED.set(tests::WALKED.get() + 1);
            let own_links = inside.of_child(links, fragment, own, child);
            let inner = self.walk(document, child, [rect.x, rect.y], own_links, around);
            if fragment.is_legend(child) {
                legend = inner.flow;
            } else {
                content = join(content, reachable(inner.flow, own_port));
            }
            let [flow, absolutes, fixeds] = inner.snaps;
            areas.extend(flow);
            if is_box && absolute { &mut areas } else { &mut reach.snaps[1] }.extend(absolutes);
            if is_box && fixed { &mut areas } else { &mut reach.snaps[2] }.extend(fixeds);
            for (inner, outer, stays) in [
                (inner.absolute, &mut reach.absolute, is_box && absolute),
                (inner.fixed, &mut reach.fixed, is_box && fixed),
            ] {
                let (target, inner) =
                    if stays { (&mut content, reachable(inner, own_port)) } else { (outer, inner) };
                *target = join(*target, inner);
            }
        }

        if can_know && !is_known {
            let found = [content, reach.absolute, reach.fixed];
            let is_alone = notes == self.notes && areas.is_empty() && reach.snaps.iter().all(Vec::is_empty);
            if let Some(known) = known {
                let is_same = format!("{known:?}") == format!("{found:?}");
                assert!(is_alone && is_same, "{:?} reaches {found:?}, not {known:?}", fragment.node);
            } else if is_alone {
                fragment.children.keep_reached(case, found);
            }
        }
        // From here on, this is from the corner of the box around.
        let inner = content;
        for bounds in [&mut content, &mut legend, &mut reach.absolute, &mut reach.fixed] {
            *bounds = shifted(*bounds, corner);
        }

        // Pieces of inline boxes only stand for the blocks in them.
        let is_nothing = around.hollow || fragment.is_piece() || fragment.is_empty_place();
        let mut shown = if is_nothing { NOTHING } else { bounds(fragment.rect) };
        if let Some(index) = scroller {
            let mut range = range(fragment, port, rect, shifted(inner, [rect.x, rect.y]));
            let beyond = range.map(|[least, most]| most - least);
            let scrolls = [style.overflow_x, style.overflow_y].map(Overflow::scrolls);
            if scrolls[0] != scrolls[1] {
                // A box can scroll in one direction only.
                range[usize::from(scrolls[0])] = [0.0; 2];
            }
            if style.generated.is_marker_group
                && let Some(host) = fragment.node
            {
                self.groups.insert(host, (index, marker_areas(fragment, rect, port, range)));
            }
            if let Kind::Scroller(scroller) = &mut self.movers[index as usize].kind {
                (scroller.range, scroller.beyond) = (range, beyond);
                scroller.snaps = Snaps::new(style, port, range, std::mem::take(&mut areas));
            }
        } else if let Some(clip) = fragment.clip() {
            let [left, top, right, bottom] = bounds(clip.rect);
            let seen =
                [content[0].max(left), content[1].max(top), content[2].min(right), content[3].min(bottom)];
            if seen[0] < seen[2] && seen[1] < seen[3] {
                shown = join(shown, seen);
            }
        } else if !style.is_layout_contained() {
            shown = join(shown, content);
        }
        if !style.is_layout_contained() {
            shown = join(shown, legend);
        }
        areas.extend(Area::new(fragment.node, &style.scroll, bounds(rect)));
        if let Some([a, b, c, d, e, f]) = transform {
            let turned = |bounds, corner| turned(bounds, corner, [a, b, c, d, e, f]);
            shown = turned(shown, corner);
            areas.iter_mut().for_each(|area| area.bounds = turned(area.bounds, [rect.x, rect.y]));
        }
        if style.is_on_top {
            self.notes += 1;
            if style.position == Position::Absolute {
                self.top = Some(join(self.top.unwrap_or(NOTHING), shifted(shown, [x, y])));
            }
            return Reach { flow: NOTHING, absolute: NOTHING, fixed: NOTHING, snaps: Default::default() };
        }
        let (target, kind) = match style.position {
            Position::Absolute => (&mut reach.absolute, 1),
            Position::Fixed => (&mut reach.fixed, 2),
            _ => (&mut reach.flow, 0),
        };
        self.notes += u32::from(kind == 1 && port_around.is_some());
        let shown = if kind == 1 { reachable(shown, port_around) } else { shown };
        *target = join(*target, shown);
        reach.snaps[kind].append(&mut areas);
        reach
    }

    fn note_anchor(&mut self, fragment: &Fragment, link: Link) {
        if let Some(known) = fragment.node.and_then(|node| self.anchors.get_mut(&node)) {
            known.get_or_insert(link);
        }
    }

    /// Notes the anchors among boxes that nothing in between moves.
    fn note_anchors(&mut self, fragment: &Fragment, link: Link) {
        for child in &fragment.children {
            self.note_anchor(child, link);
            self.note_anchors(child, link);
        }
    }

    fn add(&mut self, fragment: &Fragment, around: Link, linear: [f32; 4], kind: Kind) {
        self.notes += 1;
        let index = self.movers.len() as u32;
        let node = fragment.node.filter(|_| !fragment.style.generated.is_marker_group);
        if let (Some(node), Kind::Scroller(_)) = (node, &kind) {
            self.nodes.entry(node).or_insert(index);
        }
        let group = fragment.node.filter(|_| fragment.style.generated.is_marker_group);
        self.movers.push(Mover { node, group, around, shift: Arc::default(), linear, kind });
    }

    fn new_sticky(&self, fragment: &Fragment, rect: Rect, link: Link, around: Around) -> Sticky {
        let style = &fragment.style;
        let scroller = self.scroller_around(link.mover);
        let mut port = self.port(scroller);
        if let Some(Scroller { padding, .. }) = scroller.and_then(|index| self.scroller_at(index)) {
            (port.x, port.y) = (port.x + padding.left, port.y + padding.top);
            port.width = (port.width - padding.left - padding.right).max(0.0);
            port.height = (port.height - padding.top - padding.bottom).max(0.0);
        }
        let width = around.content.width;
        // Margins do not apply to internal table boxes (CSS 2 §8.3).
        let margin = if style.display.is_table_part() && style.display != Display::Caption {
            Edges::all(0.0)
        } else {
            style.margin.map(|margin| margin.resolve(width).unwrap_or(0.0))
        };
        let Edges { top, right, bottom, left } = &style.inset;
        let insets = Edges {
            top: top.resolve(port.height),
            right: right.resolve(port.width),
            bottom: bottom.resolve(port.height),
            left: left.resolve(port.width),
        };
        let (mut inside, mut fills) = (around.content, around.fills);
        let mut table_start = None;
        if let Some((table, first)) = around.table.filter(|_| style.display.is_table_part()) {
            (inside, fills) = (table, None);
            table_start = Some(first);
        }
        Sticky { rect, margin, inside, fills, table_start, insets, port, rtl: around.rtl }
    }

    /// The box that scrolls the content of a mover, itself included.
    pub fn scroller_around(&self, mut mover: Option<u32>) -> Option<u32> {
        while let Some(index) = mover {
            let Mover { kind, around, .. } = &self.movers[index as usize];
            if matches!(kind, Kind::Scroller(_)) {
                break;
            }
            mover = around.mover;
        }
        mover
    }

    /// Where a box shows its content, or the window for the page.
    pub fn port(&self, scroller: Option<u32>) -> Rect {
        match scroller.map(|index| &self.movers[index as usize].kind) {
            Some(Kind::Scroller(scroller)) => scroller.port,
            _ => Rect { x: 0.0, y: 0.0, width: self.window[0], height: self.window[1] },
        }
    }

    fn range_of(&self, scroller: Option<u32>) -> [[f32; 2]; 2] {
        match scroller.map(|index| &self.movers[index as usize].kind) {
            Some(Kind::Scroller(scroller)) => scroller.range,
            _ => self.range,
        }
    }

    pub fn scroller(&self, fragment: &Fragment) -> Option<u32> {
        self.scrollers.get(&address(fragment)).copied()
    }

    /// What moves a box itself, if it sticks or is next to another one.
    pub fn single(&self, fragment: &Fragment) -> Option<u32> {
        self.single.get(&address(fragment)).copied()
    }

    /// The box of an element if it scrolls.
    pub fn of_node(&self, node: NodeId) -> Option<(u32, &Scroller)> {
        let index = *self.nodes.get(&node)?;
        self.scroller_at(index).map(|scroller| (index, scroller))
    }

    pub fn scroller_at(&self, index: u32) -> Option<&Scroller> {
        self.movers.get(index as usize)?.scroller()
    }

    pub fn group(&self, host: NodeId) -> Option<(u32, &Scroller)> {
        let index = self.groups.get(&host)?.0;
        Some((index, self.scroller_at(index)?))
    }

    pub fn group_offsets(&self) -> Offsets {
        self.groups
            .iter()
            .map(|(&host, &(index, _))| (host, self.movers[index as usize].shift.get().map(|v| -v)))
            .collect()
    }

    /// The group is a sibling of its host. At a boundary start chaining
    /// outside the group, never through the originating slide or deck.
    pub fn group_wheel(
        &self,
        host: NodeId,
        axis: usize,
        by: f32,
        latch: bool,
        offsets: Option<&Offsets>,
    ) -> Result<WheelTarget, Overscroll> {
        let (index, scroller) = self.group(host).ok_or(Overscroll::Auto)?;
        let mover = &self.movers[index as usize];
        let from = offsets.and_then(|o| o.get(&host)).map_or_else(|| -mover.shift.get()[axis], |o| o[axis]);
        if scroller.accepts(axis, from, by, latch) {
            Ok(WheelTarget::Group(host))
        } else {
            Err(scroller.overscroll[axis])
        }
    }

    /// Preserve the group's own position across layout. A change of current
    /// marker can also occur without any change to computed styles or layout.
    pub fn reveal_markers(&self, styles: &spook_css::StyleMap, previous: &Tree) {
        for (&host, (index, markers)) in &self.groups {
            let mover = &self.movers[*index as usize];
            let Some(scroller) = mover.scroller() else { continue };
            let from = previous
                .groups
                .get(&host)
                .map_or([0.0; 2], |(old, _)| previous.movers[*old as usize].shift.get().map(|v| -v));
            let column = styles.get(&host).and_then(|s| s.parts.as_ref()?.marker_columns.1);
            let current = markers.iter().find(|m| match m.column {
                Some(i) => column == Some(i),
                None => styles.is_current_marker(m.node),
            });
            // A wheel turn can deliberately take the active marker offscreen.
            // Reveal again only for a new target or changed reveal geometry.
            let last = previous.revealed.read().unwrap_or_else(PoisonError::into_inner).get(&host).copied();
            {
                let mut revealed = self.revealed.write().unwrap_or_else(PoisonError::into_inner);
                if let Some(area) = current {
                    revealed.insert(host, *area);
                } else {
                    revealed.remove(&host);
                }
            }
            let to = current.filter(|m| Some(**m) != last).map_or(from, |m| {
                [0, 1].map(|axis| {
                    let [start, end] = m.edges[axis];
                    // Nearest edge, including oversized boxes covering the port.
                    m.snap[axis].unwrap_or_else(|| from[axis].clamp(start.min(end), start.max(end)))
                })
            });
            mover.shift.set(clamp(to, scroller.range).map(|v| -v));
        }
    }

    /// Puts everything where it belongs after something scrolled.
    pub fn place(&self, page: [f32; 2], offsets: &mut Offsets) {
        let shifts = self.shifts(page, offsets);
        self.hiding.settle(&shifts);
        for (mover, shift) in self.movers.iter().zip(shifts) {
            mover.shift.set(shift);
        }
    }

    /// Whether neither a box nor anything in it shows for now, because of where
    /// it is.
    pub fn hides(&self, fragment: &Fragment) -> bool {
        self.hiding.hides(fragment)
    }

    /// Whether that holds for any box.
    pub fn hides_any(&self) -> bool {
        self.hiding.hides_any()
    }

    /// Where everything belongs, in the order of [`Self::movers`].
    pub fn shifts(&self, page: [f32; 2], offsets: &mut Offsets) -> Vec<[f32; 2]> {
        self.shifts_with_groups(page, offsets, None)
    }

    pub fn shifts_with_groups(
        &self,
        page: [f32; 2],
        offsets: &mut Offsets,
        groups: Option<&Offsets>,
    ) -> Vec<[f32; 2]> {
        let mut shifts = Vec::with_capacity(self.movers.len());
        for mover in &self.movers {
            let shift = match &mover.kind {
                Kind::Scroller(_) if mover.node.is_none() => groups
                    .and_then(|offsets| offsets.get(&mover.group?))
                    .map_or_else(|| mover.shift.get(), |at| at.map(|v| -v)),
                // It gets back to where it was once its content shows.
                Kind::Scroller(Scroller { is_empty: true, .. }) => [0.0; 2],
                Kind::Scroller(scroller) => {
                    let offset = mover.node.and_then(|node| offsets.get_mut(&node));
                    offset.map_or([0.0; 2], |offset| {
                        *offset = clamp(*offset, scroller.range);
                        offset.map(|along| -along)
                    })
                }
                Kind::Sticky(sticky) => self.stuck(sticky, mover.around, page, &shifts),
                // This depends on others that may come later.
                Kind::Anchored(..) => [0.0; 2],
            };
            shifts.push(shift);
        }
        for _ in 0..if self.anchors.is_empty() { 0 } else { MAX_CHAIN } {
            let mut is_same = true;
            for (index, mover) in self.movers.iter().enumerate() {
                let shift = match &mover.kind {
                    Kind::Scroller(_) => continue,
                    Kind::Sticky(sticky) => self.stuck(sticky, mover.around, page, &shifts),
                    Kind::Anchored(anchor, axes, moved) => {
                        self.along((*anchor, *axes, *moved), mover, page, &shifts)
                    }
                };
                is_same &= shifts[index] == shift;
                shifts[index] = shift;
            }
            if is_same {
                break;
            }
        }
        shifts
    }

    /// Whether boxes are placed next to others.
    pub fn has_placed(&self) -> bool {
        !self.placed.is_empty() || !self.hiding.is_empty()
    }

    /// Whether one of those has moved, and whether one does not fit any more or
    /// shows when it should not.
    pub fn have_moved(&self, page: [f32; 2], offsets: &mut Offsets) -> [bool; 2] {
        let shifts = self.shifts(page, offsets);
        let has_moved = self.placed.iter().any(|(mover, _)| shifts[*mover] != [0.0; 2]);
        let mut rooms = self.placed.iter().filter_map(|(mover, room)| Some(((*room)?, shifts[*mover])));
        let is_other = rooms.any(|(room, shift)| !has_room(room, shift)) || self.hiding.is_outdated(&shifts);
        [has_moved, is_other]
    }

    /// Whether something moves across and down when the page scrolls, by itself
    /// or because it stays next to something that does.
    pub fn follows_page(&self, link: Link) -> [bool; 2] {
        let mut link = link;
        let mut follows = [true; 2];
        for _ in 0..=MAX_CHAIN {
            if !link.is_pinned {
                return follows;
            }
            let mut around =
                std::iter::successors(link.mover, |index| self.movers[*index as usize].around.mover);
            let anchor = around.find_map(|index| match &self.movers[index as usize].kind {
                Kind::Anchored(anchor, axes, _) => Some((*anchor, *axes)),
                _ => None,
            });
            let Some((anchor, axes)) = anchor else { break };
            let Some(Some(next)) = self.anchors.get(&anchor) else { break };
            (0..2).for_each(|axis| follows[axis] &= axes[axis]);
            link = *next;
        }
        [false; 2]
    }

    /// How far a box moves to stay next to its anchor.
    fn along(
        &self,
        (anchor, axes, moved): (NodeId, [bool; 2], [f32; 2]),
        own: &Mover,
        page: [f32; 2],
        shifts: &[[f32; 2]],
    ) -> [f32; 2] {
        let Some(Some(anchor)) = self.anchors.get(&anchor) else { return [0.0; 2] };
        let on_window = |link: Link| {
            let [x, y] = self.total(link, false, |index| shifts[index as usize]);
            if link.is_pinned { [x, y] } else { [x - page[0], y - page[1]] }
        };
        let (anchor, around) = (on_window(*anchor), on_window(own.around));
        let [x, y] = [anchor[0] - around[0], anchor[1] - around[1]];
        // Its own way is one that transforms still change.
        let [a, b, c, d] = own.linear;
        let area = a * d - b * c;
        let way = if area == 0.0 { [x, y] } else { [(d * x - c * y) / area, (a * y - b * x) / area] };
        [0, 1].map(|axis| if axes[axis] { way[axis] - moved[axis] } else { 0.0 })
    }

    /// The innermost box from `mover` outwards that the user can still scroll
    /// that way, or what the last one says about boxes around it.
    /// <https://drafts.csswg.org/css-overscroll-1/#scroll-chaining-and-boundary-default-actions>
    pub fn find_scroller(
        &self,
        mut mover: Option<u32>,
        axis: usize,
        by: f32,
        latch: bool,
        offset: impl Fn(NodeId) -> [f32; 2],
    ) -> Result<NodeId, Overscroll> {
        while let Some(index) = self.scroller_around(mover) {
            let Mover { node, around, kind, .. } = &self.movers[index as usize];
            if let (Some(node), Kind::Scroller(scroller)) = (node, kind) {
                if scroller.accepts(axis, offset(*node)[axis], by, latch) {
                    return Ok(*node);
                }
                if scroller.overscroll[axis] != Overscroll::Auto {
                    return Err(scroller.overscroll[axis]);
                }
            }
            mover = around.mover;
        }
        Err(Overscroll::Auto)
    }

    /// `shifts` has at least those of everything around it.
    fn stuck(&self, sticky: &Sticky, link: Link, page: [f32; 2], shifts: &[[f32; 2]]) -> [f32; 2] {
        let scroller = self.scroller_around(link.mover);
        let scrolled = match scroller {
            Some(index) => shifts[index as usize].map(|along| -along),
            None if link.is_pinned => [0.0; 2],
            None => page,
        };
        // Others around it may have moved it already.
        let mut moved = [0.0; 2];
        let mut within_table = [0.0; 2];
        let mut next = link.mover;
        while next != scroller
            && let Some(index) = next
        {
            let by = shifts[index as usize];
            moved = [moved[0] + by[0], moved[1] + by[1]];
            if sticky.table_start.is_some_and(|first| index >= first) {
                within_table = moved;
            }
            next = self.movers[index as usize].around.mover;
        }
        let Sticky { rect, margin, inside, insets, port, .. } = sticky;
        // Rows, row groups and cells share the table's containing block.
        // Account for movement already supplied by enclosing tracks when
        // limiting the extra shift. Movement of the table itself cancels out.
        let inside = inside.translate(-within_table[0], -within_table[1]);
        let axis =
            |start: f32, size: f32, area: [f32; 2], view: [f32; 2], margins: [f32; 2], wanted, rtl: bool| {
                let [before, after]: [Option<f32>; 2] = wanted;
                let least = (area[0] - (start - margins[0])).min(0.0);
                let most = (area[1] - (start + size + margins[1])).max(0.0);
                let mut by = 0.0f32;
                if let Some(after) = after {
                    by = (view[1] - after - start - size).min(0.0).max(least);
                }
                if let Some(before) = before {
                    by = by.max((view[0] + before - start).min(most));
                }
                if let Some(after) = after.filter(|_| rtl) {
                    by = by.min((view[1] - after - start - size).max(least));
                }
                by
            };
        let view = |axis: usize, start: f32, size: f32| {
            let start = start + scrolled[axis] - moved[axis];
            [start, start + size]
        };
        [
            axis(
                rect.x,
                rect.width,
                [inside.x, inside.x + inside.width],
                view(0, port.x, port.width),
                [margin.left, margin.right],
                [insets.left, insets.right],
                sticky.rtl,
            ),
            axis(
                rect.y,
                rect.height,
                [inside.y, inside.y + inside.height],
                view(1, port.y, port.height),
                [margin.top, margin.bottom],
                [insets.top, insets.bottom],
                false,
            ),
        ]
    }

    /// The sticky boxes from `mover` outwards, up to what scrolls them, along
    /// one axis.
    pub fn sticky_around(&self, mover: Option<u32>, axis: usize) -> impl Iterator<Item = Hold> {
        let around = |index: &u32| self.movers[*index as usize].around.mover;
        std::iter::successors(mover, around)
            .map(|index| &self.movers[index as usize].kind)
            .take_while(|kind| !matches!(kind, Kind::Scroller(_)))
            .filter_map(move |kind| match kind {
                Kind::Sticky(sticky) => Some(sticky.hold(axis)),
                _ => None,
            })
    }

    /// The way from where layout put something to where it is in the window.
    /// `page` is how far the page has scrolled.
    pub fn on_window(&self, link: Link, page: [f32; 2]) -> [f32; 2] {
        let [x, y] = self.moved(link, false);
        if link.is_pinned { [x, y] } else { [x - page[0], y - page[1]] }
    }

    /// Sticky offsets affecting a target (including a descendant of a sticky
    /// box) that belong to this scrollport, never the next one outside it.
    pub fn stuck_by(&self, mut next: Option<u32>, shifts: Option<&[[f32; 2]]>) -> [f32; 2] {
        let mut total = [0.0; 2];
        while let Some(index) = next {
            let mover = &self.movers[index as usize];
            match &mover.kind {
                Kind::Scroller(_) => break,
                Kind::Sticky(_) => {
                    let [a, b, c, d] = mover.linear;
                    let [x, y] = shifts.map_or_else(|| mover.shift.get(), |all| all[index as usize]);
                    total[0] += a * x + c * y;
                    total[1] += b * x + d * y;
                }
                Kind::Anchored(..) => {}
            }
            next = mover.around.mover;
        }
        total
    }

    /// How far something is from where layout put it, without the page's own
    /// scrolling. `only_sticky` leaves out all scrolling but for what boxes do
    /// to stick to something or to stay next to it.
    pub fn moved(&self, link: Link, only_sticky: bool) -> [f32; 2] {
        self.total(link, only_sticky, |index| self.movers[index as usize].shift.get())
    }

    fn total(&self, link: Link, only_sticky: bool, shift: impl Fn(u32) -> [f32; 2]) -> [f32; 2] {
        let (mut total, mut next) = ([0.0; 2], link.mover);
        while let Some(index) = next {
            let Mover { around, linear: [a, b, c, d], kind, .. } = &self.movers[index as usize];
            if !only_sticky || matches!(kind, Kind::Sticky(_) | Kind::Anchored(..)) {
                let [x, y] = shift(index);
                total = [total[0] + a * x + c * y, total[1] + b * x + d * y];
            }
            next = around.mover;
        }
        total
    }
}

pub fn clamp(offset: [f32; 2], range: [[f32; 2]; 2]) -> [f32; 2] {
    [0, 1].map(|axis| {
        let [least, most] = range[axis];
        offset[axis].max(least).min(most)
    })
}

/// Less than half a pixel is only rounding.
fn whole([least, most]: [f32; 2]) -> [f32; 2] {
    [if least > -0.5 { 0.0 } else { least }, if most < 0.5 { 0.0 } else { most }]
}

/// Text controls also allow script scrolling when clipped by the UA style.
fn is_scroller(document: &Document, fragment: &Fragment) -> bool {
    let style = &fragment.style;
    let scrolls = style.overflow_x.scrolls() || style.overflow_y.scrolls();
    let is_text = |node| document.element(node).is_some_and(|element| element.is_text_control());
    !style.display.is_table() && fragment.node.is_some_and(|node| scrolls || is_text(node))
}

/// Whether scrolling starts at the right, and at the bottom.
pub fn ends(style: &ComputedStyle) -> [bool; 2] {
    let is_flex = matches!(style.display, Display::Flex | Display::InlineFlex);
    let is_reversed = is_flex && style.flex.reverse;
    let is_wrapped = is_flex && style.line_wrap() == FlexWrap::WrapReverse;
    let (row, column) = (!style.flex.column, style.flex.column);
    let along_lines = style.rtl != (is_reversed && row || is_wrapped && column);
    let across_lines = is_reversed && column || is_wrapped && row;
    match style.writing {
        WritingMode::HorizontalTb => [along_lines, across_lines],
        WritingMode::VerticalRl | WritingMode::SidewaysRl => [!across_lines, along_lines],
        WritingMode::VerticalLr => [across_lines, along_lines],
        WritingMode::SidewaysLr => [across_lines, !along_lines],
    }
}

/// What is around a box after its transform, which is relative to `corner`.
fn turned([left, top, right, bottom]: Bounds, corner: [f32; 2], [a, b, c, d, e, f]: [f32; 6]) -> Bounds {
    let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
    corners.into_iter().fold(NOTHING, |all, [x, y]| {
        let (x, y) = (x - corner[0], y - corner[1]);
        let (x, y) = (a * x + c * y + e + corner[0], b * x + d * y + f + corner[1]);
        join(all, [x, y, x, y])
    })
}

/// How far a box scrolls to show all of `content`:
/// <https://drafts.csswg.org/css-overflow-3/#scrollable-overflow-region>
fn range(fragment: &Fragment, port: Rect, rect: Rect, mut content: Bounds) -> [[f32; 2]; 2] {
    let style = &fragment.style;
    let padding = style.padding.map(|length| length.resolve_size(rect.width));
    let is_vertical = style.writing.is_vertical();
    let has_items = matches!(style.display, Display::Flex | Display::InlineFlex) || style.display.is_grid();
    // Where the boxes in the flow end, without transforms and with them.
    let mut lowest = [f32::NEG_INFINITY; 2];
    for child in &fragment.children {
        let style = &child.style;
        let is_text = matches!(child.content, FragmentContent::Text { .. });
        if is_text || style.position.leaves_flow() || fragment.is_legend(child) || child.is_empty_place() {
            continue;
        }
        // There is still a margin and the padding after what is in the flow.
        let margin = style.margin.map(|margin| margin.resolve(port.width).unwrap_or(0.0));
        // It leaves its room where it was before it moved.
        let height = (style.position == Position::Relative)
            .then(|| (!fragment.style.height.is_automatic()).then(|| fragment.content_area()[3]));
        let [right, down] = height.map_or([0.0; 2], |height| {
            spook_layout::relative_offset(style, fragment.content_area()[2], height, fragment.style.rtl)
        });
        let place = child.rect.translate(rect.x - right, rect.y - down);
        let [mut left, mut top, mut right, mut bottom] = bounds(place);
        lowest[0] = lowest[0].max(bottom);
        // Transformed boxes are only where they went, but take no padding along.
        if let Some(transform) = child.transform() {
            let moved = turned(bounds(place), [place.x, place.y], transform);
            (left, top) = (left.max(moved[0]), top.max(moved[1]));
            (right, bottom) = (right.min(moved[2]), bottom.min(moved[3]));
        }
        lowest[1] = lowest[1].max(bottom);
        // Where blocks end is known already, as their margins can collapse.
        if !is_vertical || has_items {
            content[0] = content[0].min(left - margin.left - padding.left);
            content[2] = content[2].max(right + margin.right + padding.right);
        }
        if is_vertical || has_items {
            content[1] = content[1].min(top - margin.top - padding.top);
            content[3] = content[3].max(bottom + margin.bottom + padding.bottom);
        }
    }
    if let Some(scrolling) = &fragment.scrolling {
        let [x, mut y] = [rect.x + scrolling.end[0], rect.y + scrolling.end[1]];
        if !is_vertical && !has_items && lowest[1] < lowest[0] {
            y -= lowest[0] - lowest[1];
        }
        content = join(content, [x, y, x, y]);
    }
    let [from_right, from_bottom] = ends(style);
    let [_, _, port_right, port_bottom] = bounds(port);
    let along = |from_end: bool, before: f32, after: f32| {
        whole(if from_end { [before.min(0.0), 0.0] } else { [0.0, after.max(0.0)] })
    };
    [
        along(from_right, content[0] - port.x, content[2] - port_right),
        along(from_bottom, content[1] - port.y, content[3] - port_bottom),
    ]
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use std::cell::Cell;

    thread_local! {
        /// How many boxes were looked at to see how far they reach.
        pub static WALKED: Cell<usize> = const { Cell::new(0) };
    }

    const ROWS: &str = "<!doctype html><style>
        body { margin: 0 } .row { position: relative; height: 20px; overflow: hidden }
        .row i { position: absolute; left: 10px; top: 5px } .wide { overflow: visible }
        .row b { display: block; transform: translate(30px, 2px) }
        #last { position: absolute; top: 3000px; left: 1200px; width: 10px; height: 10px }
        </style><div id=all></div><div id=last></div><script>
        all.innerHTML = '<div class=row><i>x</i><b>y</b></div>'.repeat(200);
        rows = all.children; size = () => [document.scrollingElement.scrollWidth, document.scrollingElement.scrollHeight].join();
        </script>";

    #[test]
    fn only_what_changed_is_measured_again() {
        let mut page = Page::new(800.0, 600.0);
        page.load_html(ROWS, None);
        page.wait();
        assert_eq!(page.evaluate("size()").unwrap(), "1210,4000");
        WALKED.set(0);
        assert_eq!(page.evaluate("rows[50].firstChild.textContent = 'other'; size()").unwrap(), "1210,4000");
        // The rows themselves are there, but not what is in them.
        let looked = WALKED.get();
        let most = if crate::view::is_checking() { usize::MAX } else { 230 };
        assert!((1..most).contains(&looked), "{looked}");
    }

    #[test]
    fn what_moved_as_a_whole_reaches_elsewhere() {
        let steps = [
            "0",
            "rows[3].className += ' wide'; rows[3].firstChild.style.left = '5000px'",
            "rows[0].style.marginTop = '33.3px'",
            "all.style.paddingLeft = '77.7px'",
            "rows[3].firstChild.style.top = '9000px'",
            "all.style.position = 'relative'; rows[3].style.position = 'static'",
            "all.style.top = '100px'",
            "rows[3].firstChild.style.left = '-9000px'",
            "rows[3].firstChild.style.left = '7000px'; all.style.left = '-7500px'",
            "all.style.left = ''; all.style.overflow = 'auto'; all.style.height = '100px'",
            "all.style.overflow = ''",
            "rows[3].lastChild.style.transform = 'scale(400)'",
            "rows[0].remove()",
            "all.style.transform = 'rotate(10deg)'",
            "last.remove()",
            "rows[2].className = 'row'",
        ];
        let mut page = Page::new(800.0, 600.0);
        page.load_html(ROWS, None);
        page.wait();
        for count in 1..=steps.len() {
            let now = page.evaluate(&format!("{}; size()", steps[count - 1])).unwrap();
            let mut fresh = Page::new(800.0, 600.0);
            fresh.load_html(ROWS, None);
            fresh.wait();
            assert_eq!(
                now,
                fresh.evaluate(&format!("{}; size()", steps[..count].join(";"))).unwrap(),
                "{count}"
            );
        }
    }
}
