//! Grid areas as containing blocks of positioned boxes:
//! <https://drafts.csswg.org/css-grid/#abspos>

use super::{Explicit, Lanes, lines};
use crate::align::own_ends;
use crate::boxes::BoxNode;
use crate::position::{keep_safe, placeholder};
use crate::{Fragment, FragmentContent, Rect};
use spook_css::align::Direction;
use spook_css::grid::GridStyle;
use spook_css::{Align, ComputedStyle, Edges, Position};
use std::rc::Rc;

/// Where the lines of a grid are, for the positioned boxes in it.
#[derive(Debug)]
pub struct GridLines {
    /// Of the rows and of the columns.
    pub(super) explicit: [Explicit; 2],
    /// `None` for the direction that `grid-lanes` stacks its items in, which
    /// has no lines.
    pub(super) lanes: [Option<Rc<Lanes>>; 2],
    /// Tracks before the explicit grid.
    pub(super) before: [usize; 2],
    pub(super) width: f32,
    /// Whether the columns count from the right.
    pub(super) rtl: bool,
}

impl GridLines {
    /// The area that a box asks for, across and down, each as start and end
    /// from the corner of the grid's content. `None` is the edge of its padding.
    pub fn area(&self, style: &GridStyle) -> [[Option<f32>; 2]; 2] {
        let wanted = lines(style);
        let [down, across] = [0, 1].map(|axis| {
            let Some(lanes) = &self.lanes[axis] else { return [None; 2] };
            let [start, end] = self.explicit[axis].bounds(wanted[axis]).map(|line| {
                // Lines that do not exist count as `auto`.
                let line = usize::try_from(line? + self.before[axis] as i32).ok()?;
                (line <= lanes.count).then_some(line)
            });
            let start =
                start.map(|line| if line < lanes.count { lanes.track(line)[0] } else { lanes.last() });
            let end = end.map(|line| match line {
                0 if lanes.count == 0 => 0.0,
                0 => lanes.track(0)[0],
                line => lanes.end(line),
            });
            [start, end]
        });
        let mirror = |edge: Option<f32>| edge.map(|x| self.width - x);
        let across = if self.rtl { [mirror(across[1]), mirror(across[0])] } else { across };
        [across, down]
    }
}

/// Remembers the width of the area that a box is in if percentages refer to
/// it. The box around the area cannot tell.
pub fn keep_basis(fragment: &mut Fragment, style: &ComputedStyle, width: f32) {
    let (Edges { top, right, bottom, left }, padding) = (&style.margin, &style.padding);
    let is_relative = [top, right, bottom, left].iter().any(|margin| margin.has_percentage())
        || [&padding.top, &padding.right, &padding.bottom, &padding.left]
            .iter()
            .any(|padding| padding.has_percentage());
    if is_relative {
        fragment.scrolling.get_or_insert_default().basis = Some(width);
    }
}

/// Stands in for the boxes that leave the flow of a grid. `lines` is set if it
/// is the containing block of those that are `absolute`.
pub(super) fn placeholders<'a>(
    nodes: &'a [Rc<BoxNode>],
    style: &'a ComputedStyle,
    whole: Rect,
    lines: Option<&'a GridLines>,
) -> impl Iterator<Item = (usize, Fragment)> + 'a {
    let outside = nodes.iter().enumerate().filter(|(_, node)| node.style.position.leaves_flow());
    outside.map(move |(index, node)| {
        let own = &node.style.flex;
        let factor = |align: Align| match align {
            Align::Center => 0.5,
            Align::End => 1.0,
            _ => 0.0,
        };
        let ends = own_ends(&node.style, style.writing);
        let down = Direction { item_rtl: ends[1], ..Direction::default() };
        let direction = Direction { rtl: style.rtl, item_rtl: ends[0], reversed: false };
        let (justify, align) = (style.flex.justify_of(own), style.flex.align_of(own));
        let across = factor(justify.item(direction, 0.0));
        let down = factor(align.item(down, 0.0));
        let safe = [justify, align].map(|how| how.safe == Some(true));
        let align = [if style.rtl { 1.0 - across } else { across }, down];
        let mut fragment = placeholder(node, whole, align);
        keep_safe(&mut fragment, safe, style);
        let contains = match node.style.position {
            Position::Fixed => style.contains_fixed(),
            _ => style.contains_absolute(),
        };
        if contains
            && let Some(lines) = lines
            && let FragmentContent::OutOfFlow(out) = &mut fragment.content
        {
            out.area = Some(Box::new(lines.area(&node.style.grid)));
        }
        (index, fragment)
    })
}
