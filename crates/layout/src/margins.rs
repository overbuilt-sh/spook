//! The boxes in the margins of pages:
//! <https://drafts.csswg.org/css-page-3/#margin-boxes>
//!
//! Known gaps: counters only follow what the root element and the pages do, not
//! what is on them, and there are no running headers (`string-set`).

use crate::block::{Intrinsic, Layout, Sizing, Space, inset};
use crate::boxes::{self, BoxNode};
use crate::position::{self, Surroundings};
use crate::turn::upright;
use crate::{Boxes, Fragment, Input, LayoutTree, Rect, start};
use spook_css::align::{Alignment, Place};
use spook_css::anchor::Flow;
use spook_css::content::{CounterReset, GeneratedStyle};
use spook_css::page::MarginBox;
use spook_css::{ComputedStyle, Display, Edges, Float, LengthPercentage, Overflow, PageStyle, Position};
use spook_css::{Size, WritingMode};
use std::collections::HashMap;
use std::rc::Rc;

pub type Values = HashMap<Rc<str>, i32>;

/// The counters of a document while its pages go by.
pub struct PageCounters {
    /// Those that go on from page to page.
    values: Values,
    /// The same with those that are only for the current page.
    own: Values,
    pages: i32,
}

/// Applies what a style does to counters. How many pages there are is not for
/// style sheets to say.
fn change(values: &mut Values, style: &ComputedStyle, is_page: bool) {
    let GeneratedStyle { reset, increment, set, .. } = &*style.generated;
    let is_open = |name: &str| name != "pages";
    for CounterReset { name, value, .. } in reset.iter().flat_map(|list| list.iter()) {
        if is_open(name) {
            values.insert(name.clone(), value.unwrap_or(0));
        }
    }
    let changes = || increment.iter().flat_map(|list| list.iter());
    for (name, change) in changes().filter(|(name, _)| is_open(name)) {
        let value = values.entry(name.clone()).or_default();
        *value = value.saturating_add(*change);
    }
    if is_page && !changes().any(|(name, _)| &**name == "page") {
        let value = values.entry("page".into()).or_default();
        *value = value.saturating_add(1);
    }
    for (name, value) in set.iter().flat_map(|list| list.iter()).filter(|(name, _)| is_open(name)) {
        values.insert(name.clone(), *value);
    }
}

impl PageCounters {
    pub fn new(root: &ComputedStyle, pages: usize) -> Self {
        let mut values = Values::from([("page".into(), 0)]);
        change(&mut values, root, false);
        Self { own: values.clone(), values, pages: pages.try_into().unwrap_or(i32::MAX) }
    }

    /// Goes on to the next page.
    pub fn turn_to(&mut self, page: &ComputedStyle) {
        self.own.clone_from(&self.values);
        change(&mut self.own, page, true);
        // What a page resets is a counter of its own, except for its number.
        let resets = page.generated.reset.iter().flat_map(|list| list.iter());
        let resets: Vec<&Rc<str>> = resets.map(|reset| &reset.name).collect();
        for (name, value) in &self.own {
            if &**name == "page" || !resets.contains(&name) {
                self.values.insert(name.clone(), *value);
            }
        }
    }

    fn inside(&self, style: &ComputedStyle) -> Values {
        let mut values = self.own.clone();
        change(&mut values, style, false);
        values.insert("pages".into(), self.pages);
        values
    }
}

/// A box in a margin, ready to be drawn.
pub struct InMargin {
    pub z_index: i32,
    /// From the corner of the paper.
    pub tree: LayoutTree,
}

/// Which side of the page a box is at.
#[derive(Clone, Copy, PartialEq)]
enum Third {
    First,
    Middle,
    Last,
}

/// Where the margins of a box are that face away from the middle of the page,
/// from left to right and from top to bottom, and which of the three boxes on
/// its side it is.
fn place_of(place: MarginBox) -> ([Third; 2], Third) {
    use MarginBox::*;
    use Third::*;
    match place {
        TopLeftCorner => ([First, First], Middle),
        TopLeft => ([Middle, First], First),
        TopCenter => ([Middle, First], Middle),
        TopRight => ([Middle, First], Last),
        TopRightCorner => ([Last, First], Middle),
        RightTop => ([Last, Middle], First),
        RightMiddle => ([Last, Middle], Middle),
        RightBottom => ([Last, Middle], Last),
        BottomRightCorner => ([Last, Last], Middle),
        BottomRight => ([Middle, Last], Last),
        BottomCenter => ([Middle, Last], Middle),
        BottomLeft => ([Middle, Last], First),
        BottomLeftCorner => ([First, Last], Middle),
        LeftBottom => ([First, Middle], Last),
        LeftMiddle => ([First, Middle], Middle),
        LeftTop => ([First, Middle], First),
    }
}

/// What a box says about its length in one direction. All lengths include
/// borders and padding.
#[derive(Clone, Copy)]
struct Axis {
    length: Option<f32>,
    least: f32,
    most: f32,
    /// `None` for `auto`.
    margins: [Option<f32>; 2],
}

impl Axis {
    fn new(style: &ComputedStyle, is_down: bool, around: [f32; 2]) -> Self {
        let room = around[usize::from(is_down)];
        let edges = inset(style, around[0]);
        let (sizes, inset, margins) = if is_down {
            let sizes = [&style.height, &style.min_height, &style.max_height];
            (sizes, edges.top + edges.bottom, [&style.margin.top, &style.margin.bottom])
        } else {
            let sizes = [&style.width, &style.min_width, &style.max_width];
            (sizes, edges.left + edges.right, [&style.margin.left, &style.margin.right])
        };
        let whole = |size: f32| if style.border_box { size.max(inset) } else { size.max(0.0) + inset };
        let [length, least, most] = sizes.map(|size| size.resolve(room).map(whole));
        let least = least.unwrap_or(inset);
        let most = most.unwrap_or(f32::INFINITY).max(least);
        // Unlike those of boxes on a page, vertical margins are not about the width.
        Self { length, least, most, margins: margins.map(|margin| margin.resolve(room)) }
    }

    fn margin(&self) -> f32 {
        self.margins.iter().flatten().sum()
    }

    /// Where a box starts that can take up all the room in this direction, and
    /// how long it is: <https://drafts.csswg.org/css-page-3/#fixed-dimension>
    fn fill(&self, room: f32, outside: Third) -> [f32; 2] {
        let own = self.length.unwrap_or(f32::NAN);
        let length = if own.is_nan() { room - self.margin() } else { own };
        let used = length.clamp(self.least, self.most);
        let spare = room - used;
        let start = match self.margins {
            [None, None] => spare / 2.0,
            [None, Some(after)] => spare - after,
            [Some(before), None] => before,
            // Too many are given, so the margin on the outside gives way.
            [Some(_), Some(after)] if outside == Third::First => spare - after,
            [Some(before), Some(_)] => before,
        };
        [start, used]
    }
}

/// What a box on a side of the page needs, margins included.
#[derive(Clone, Copy)]
struct Wants {
    least: f32,
    most: f32,
    fixed: Option<f32>,
}

impl Wants {
    fn twice(self) -> Self {
        let Self { least, most, fixed } = self;
        Self { least: 2.0 * least, most: 2.0 * most, fixed: fixed.map(|fixed| 2.0 * fixed) }
    }
}

/// How much of the room the first of two boxes gets:
/// <https://drafts.csswg.org/css-page-3/#margin-dimension>
fn share(room: f32, first: Wants, second: Wants) -> f32 {
    match (first.fixed, second.fixed) {
        (Some(first), _) => return first,
        (None, Some(second)) => return (room - second).max(0.0),
        _ => {}
    }
    let (base, parts) = if first.most + second.most <= room {
        ([first.most, second.most], [first.most, second.most])
    } else if first.least + second.least <= room {
        ([first.least, second.least], [first.most - first.least, second.most - second.least])
    } else {
        ([first.least, second.least], [first.least, second.least])
    };
    let sum = parts[0] + parts[1];
    let part = if sum > 0.0 { parts[0] / sum } else { 0.5 };
    base[0] + (room - base[0] - base[1]) * part
}

/// How long the three boxes on a side get.
fn share_all(room: f32, wants: [Option<Wants>; 3]) -> [f32; 3] {
    let [first, middle, last] = wants;
    let or_nothing =
        |wants: Option<Wants>| wants.unwrap_or(Wants { least: 0.0, most: 0.0, fixed: Some(0.0) });
    let Some(middle) = middle else {
        let [first, last] = [first, last].map(or_nothing);
        return [share(room, first, last), 0.0, share(room, last, first)];
    };
    // The middle one stays in the middle, so both others have the same room.
    let sides = [first, last].map(|side| share(room, middle, or_nothing(side).twice()));
    let own = sides[0].min(sides[1]);
    let rest = ((room - own) / 2.0).max(0.0);
    let [first, last] = [first, last].map(|side| or_nothing(side).fixed.unwrap_or(rest));
    [first, own, last]
}

/// The same with the least and greatest lengths of each.
fn lengths(room: f32, mut wants: [Option<Wants>; 3], limits: [[f32; 2]; 3]) -> [f32; 3] {
    let mut found = share_all(room, wants);
    for bound in [1, 0] {
        let is_out = |index: usize| match bound {
            1 => found[index] > limits[index][1] + 0.001,
            _ => found[index] < limits[index][0] - 0.001,
        };
        let out: Vec<usize> = (0..3).filter(|index| wants[*index].is_some() && is_out(*index)).collect();
        if out.is_empty() {
            continue;
        }
        for index in out {
            if let Some(wants) = &mut wants[index] {
                wants.fixed = Some(limits[index][bound]);
            }
        }
        found = share_all(room, wants);
    }
    found
}

/// What applies to these boxes, and nothing else.
fn plain_style(style: &ComputedStyle) -> ComputedStyle {
    let initial = ComputedStyle::default();
    let mut own = style.clone();
    own.display = Display::FlowRoot;
    (own.position, own.float, own.clear) = (Position::Static, Float::None, initial.clear);
    (own.columns, own.transform, own.shape, own.clamp) = (None, None, None, None);
    (own.breaks, own.inset, own.z_index) = (initial.breaks, initial.inset, None);
    own.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
    // Their content goes where that of a cell in a table would go.
    let place = match style.vertical_align.in_cell() {
        Some(part) if part >= 1.0 => Place::End,
        Some(part) if part > 0.0 => Place::Center,
        _ => Place::Start,
    };
    own.flex.align_content = Alignment { place, safe: Some(true), legacy: false };
    own
}

struct Candidate {
    /// Which of the areas around the page it is in.
    sides: [Third; 2],
    order: Third,
    z_index: i32,
    axes: [Axis; 2],
    /// The room for it and its neighbours.
    around: Rect,
    node: BoxNode,
    has_vertical: bool,
}

/// Lays out the boxes in the margins of a page. `outer` is where the borders of
/// the page are on the paper.
pub fn layout_margins(
    input: &Input,
    page: &PageStyle,
    counters: &PageCounters,
    outer: Rect,
    paper: [f32; 2],
) -> Vec<InMargin> {
    let along = |place: Third, start: f32, length: f32, paper: f32| match place {
        Third::First => (0.0, start.max(0.0)),
        Third::Middle => (start, length),
        Third::Last => (start + length, (paper - start - length).max(0.0)),
    };
    let mut known = Boxes::default();
    let mut found: Vec<Candidate> = Vec::new();
    for (place, style) in &page.boxes {
        if style.generated.content.is_none() {
            continue;
        }
        let (sides, order) = place_of(*place);
        let (x, width) = along(sides[0], outer.x, outer.width, paper[0]);
        let (y, height) = along(sides[1], outer.y, outer.height, paper[1]);
        let axes = [false, true].map(|is_down| Axis::new(style, is_down, [width, height]));
        let own = Rc::new(plain_style(style));
        let values = counters.inside(style);
        let Some((node, has_vertical)) = boxes::build_margin(input, &own, values, &mut known) else {
            continue;
        };
        let around = Rect { x, y, width, height };
        let z_index = style.z_index.unwrap_or(0);
        found.push(Candidate { sides, order, z_index, axes, around, node, has_vertical });
    }
    let Some(first) = found.first() else { return Vec::new() };
    let layout = Layout { root_font_size: page.style.font_size, ..start(&first.node, paper, input) };

    // First across the side of the page that a box is at, then along it.
    let mut places = vec![[[0.0; 2]; 2]; found.len()];
    for (own, places) in found.iter().zip(&mut places) {
        for axis in 0..2 {
            if own.sides[axis] != Third::Middle {
                let room = [own.around.width, own.around.height][axis];
                places[axis] = own.axes[axis].fill(room, own.sides[axis]);
            }
        }
    }
    for axis in 0..2 {
        for side in [Third::First, Third::Last] {
            let is_here = |own: &Candidate| own.sides[axis] == Third::Middle && own.sides[1 - axis] == side;
            let at = |order| found.iter().position(|own| is_here(own) && own.order == order);
            let three = [Third::First, Third::Middle, Third::Last].map(at);
            let Some(index) = three.iter().flatten().next() else { continue };
            let room = [found[*index].around.width, found[*index].around.height][axis];
            let wants = three.map(|index| {
                let own = &found[index?];
                let Axis { length, least, .. } = own.axes[axis];
                let margin = own.axes[axis].margin();
                let [min, max] = if length.is_some() {
                    [0.0; 2]
                } else if axis == 0 {
                    let edges = inset(&own.node.style, own.around.width);
                    [Intrinsic::Min, Intrinsic::Max]
                        .map(|kind| layout.intrinsic(&own.node, kind) + edges.left + edges.right)
                } else {
                    let space = Space {
                        exact_width: Some(places[index?][0][1]),
                        ignore_height: true,
                        ..Space::new(own.around.width, None, Sizing::Stretch, true)
                    };
                    [layout.block(&own.node, space).natural; 2]
                };
                let [min, max] = [min, max].map(|length| length.max(least) + margin);
                Some(Wants { least: min, most: max, fixed: length.map(|length| length + margin) })
            });
            let limits = three.map(|index| {
                let axis = index.map(|index| found[index].axes[axis]);
                axis.map_or([0.0; 2], |axis| [axis.least, axis.most].map(|limit| limit + axis.margin()))
            });
            let lengths = lengths(room, wants, limits);
            for (order, index) in three.iter().enumerate() {
                let Some(index) = *index else { continue };
                let own = &found[index].axes[axis];
                let start = [0.0, (room - lengths[1]) / 2.0, room - lengths[2]][order];
                let length = (lengths[order] - own.margin()).max(own.least);
                places[index][axis] = [start + own.margins[0].unwrap_or(0.0), length];
            }
        }
    }

    let laid = found.iter().zip(&places).map(|(own, [[x, width], [y, height]])| {
        let Rect { x: left, y: top, width: room, height: depth } = own.around;
        let space = Space {
            exact_width: Some(*width),
            exact_height: Some(*height),
            ..Space::new(room, Some(depth), Sizing::Stretch, true)
        };
        let mut fragment = layout.block(&own.node, space).fragment;
        (fragment.rect.x, fragment.rect.y) = (left + x, top + y);
        layout.finish(&mut fragment);
        let whole = Rect { x: 0.0, y: 0.0, width: paper[0], height: paper[1] };
        let plain = Rc::new(ComputedStyle::default());
        let mut root = Fragment { children: vec![fragment].into(), ..Fragment::plain(plain, whole) };
        let page = WritingMode::HorizontalTb;
        layout.settle(&mut root, 0.0, 0.0, Surroundings::new(whole, Flow { writing: page, rtl: false }));
        if own.has_vertical {
            upright(&mut root, page, paper);
        }
        let end = position::end(&root, 0.0, 0.0, position::Reach::default());
        let tree = LayoutTree {
            root: Some(root),
            height: end.max(paper[1]),
            overflow: [Overflow::Hidden; 2],
            has_foreign: false,
            anchors: Vec::new(),
        };
        InMargin { z_index: own.z_index, tree }
    });
    let mut laid: Vec<InMargin> = laid.collect();
    laid.sort_by_key(|own| own.z_index);
    laid
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: [[f32; 2]; 3] = [[0.0, f32::INFINITY]; 3];

    fn auto(least: f32, most: f32) -> Option<Wants> {
        Some(Wants { least, most, fixed: None })
    }

    #[test]
    fn boxes_share_a_side() {
        // The numbers are those that the Web Platform Tests explain.
        assert_eq!(lengths(20.0, [auto(1.0, 1.0), None, auto(3.0, 3.0)], FREE), [5.0, 0.0, 15.0]);
        assert_eq!(lengths(20.0, [auto(3.0, 3.0), auto(2.0, 2.0), auto(2.0, 2.0)], FREE), [7.5, 5.0, 7.5]);
        assert_eq!(lengths(20.0, [auto(1.0, 9.0), auto(1.0, 17.0), auto(1.0, 3.0)], FREE), [5.25, 9.5, 5.25]);
        // One alone gets everything, unless it says otherwise.
        assert_eq!(lengths(20.0, [None, auto(1.0, 2.0), None], FREE), [0.0, 20.0, 0.0]);
        assert_eq!(lengths(20.0, [auto(1.0, 2.0), None, None], FREE), [20.0, 0.0, 0.0]);
        let limits = [[0.0, 4.0], [0.0; 2], [0.0, f32::INFINITY]];
        assert_eq!(lengths(20.0, [auto(1.0, 1.0), None, auto(1.0, 1.0)], limits), [4.0, 0.0, 16.0]);
    }

    #[test]
    fn margins_outside_give_way() {
        let axis = |length, margins| Axis { length, least: 0.0, most: f32::INFINITY, margins };
        let both = [Some(3.0), Some(3.0)];
        assert_eq!(axis(Some(25.0), both).fill(100.0, Third::First), [72.0, 25.0]);
        assert_eq!(axis(Some(25.0), both).fill(100.0, Third::Last), [3.0, 25.0]);
        assert_eq!(axis(None, both).fill(100.0, Third::First), [3.0, 94.0]);
        assert_eq!(axis(Some(20.0), [None, None]).fill(100.0, Third::First), [40.0, 20.0]);
    }
}
