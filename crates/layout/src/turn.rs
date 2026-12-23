//! Writing modes: <https://drafts.csswg.org/css-writing-modes/>
//!
//! Layout sees every box the way its text does: lines go from left to right,
//! and blocks from top to bottom. The styles in the box tree are turned to fit.
//! A box whose writing mode differs from the one around it holds another box
//! with its content, `BoxContent::Turned`. What comes out only becomes as it
//! is on the page at the very end.
//!
//! Known gap: `shape-outside` in vertical text.

use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, Space, content_size, inset};
use crate::boxes::{BoxContent, BoxNode};
use crate::replaced::Proportion;
use crate::{Cut, Fragment, FragmentContent, Rect, Segment};
use spook_css::{
    AspectRatio, ComputedStyle, Display, Edges, Float, LengthPercentage, Position, Size, WritingMode,
};
use std::rc::Rc;

impl Rect {
    /// The same rectangle as another writing mode sees it, in a box of this
    /// size as the first one sees it.
    pub(crate) fn turned(self, [width, height]: [f32; 2], from: WritingMode, to: WritingMode) -> Self {
        if from == to {
            return self;
        }
        let sides = Edges {
            top: self.y,
            right: width - self.x - self.width,
            bottom: height - self.y - self.height,
            left: self.x,
        };
        let sides = turn(sides, from, to);
        let is_across = from.is_vertical() != to.is_vertical();
        let (width, height) = if is_across { (self.height, self.width) } else { (self.width, self.height) };
        Self { x: sides.left, y: sides.top, width, height }
    }
}

/// Sides of a box as another writing mode sees them.
pub fn turn<T: Copy>(sides: Edges<T>, from: WritingMode, to: WritingMode) -> Edges<T> {
    let Edges { top, right, bottom, left } = sides;
    let sides = [top, right, bottom, left];
    let seen = |side: u8| {
        let same = (0..4u8).find(|own| from.side(*own) == to.side(side));
        sides[usize::from(same.unwrap_or(side))]
    };
    Edges { top: seen(0), right: seen(1), bottom: seen(2), left: seen(3) }
}

fn turn_size([width, height]: [f32; 2], from: WritingMode, to: WritingMode) -> [f32; 2] {
    if from.is_vertical() != to.is_vertical() { [height, width] } else { [width, height] }
}

/// Changes a style and the one it was turned from.
pub fn change(style: &Rc<ComputedStyle>, change: impl Fn(&mut ComputedStyle)) -> Rc<ComputedStyle> {
    let mut style = ComputedStyle::clone(style);
    change(&mut style);
    if let Some(upright) = &mut style.upright {
        change(Rc::make_mut(upright));
    }
    style.into()
}

/// The style for the content of a box that is turned. Everything about the box
/// itself is left to the one around it.
pub fn inner_style(style: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    let mut inner = ComputedStyle::clone(&style.turned(style.writing));
    inner.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
    inner.padding = Edges::all(LengthPercentage::ZERO);
    inner.border_width = Edges::all(0.0);
    inner.inset = Edges::all(Size::Auto);
    inner.position = Position::Static;
    inner.float = Float::None;
    for size in [&mut inner.width, &mut inner.height, &mut inner.min_width, &mut inner.min_height] {
        *size = Size::Auto;
    }
    (inner.max_width, inner.max_height) = (Size::Auto, Size::Auto);
    inner.aspect_ratio = AspectRatio::AUTO;
    inner.is_item = false;
    inner.into()
}

/// The style of the box around a table that is turned, which keeps its own
/// margins, borders and sizes.
pub fn outer_style(style: &ComputedStyle) -> Rc<ComputedStyle> {
    let mut outer = ComputedStyle::inheriting(style);
    outer.display = match style.display {
        Display::InlineTable => Display::InlineBlock,
        _ => Display::FlowRoot,
    };
    (outer.position, outer.inset) = (style.position, style.inset.clone());
    (outer.float, outer.clear) = (style.float, style.clear);
    (outer.is_item, outer.was_inline) = (style.is_item, style.was_inline);
    (outer.flex, outer.grid) = (style.flex.clone(), style.grid.clone());
    outer.vertical_align = style.vertical_align.clone();
    outer.z_index = style.z_index;
    outer.into()
}

impl Layout<'_> {
    /// Lays out a box whose content is turned.
    #[inline(never)]
    pub fn turned(&self, node: &BoxNode, space: Space) -> LaidOut {
        let BoxContent::Turned(inner, _) = &node.content else { return self.block(node, space) };
        let own = content_size(&node.style.width, Some(space.width), 0.0, &node.style);
        let mut given = self.turned_space(node, inner, space);
        let is_filled = self.fills(node, space.sizing);
        given.turned =
            Some([space.exact_width.is_some() || own.is_some() || is_filled, space.exact_height.is_some()]);
        self.block(node, given)
    }

    /// Lays out the content of such a box, now that its size is known.
    #[inline(never)]
    pub fn turned_contents(
        &self,
        node: &BoxNode,
        inner: &BoxNode,
        space: &Space,
        width: f32,
        height: f32,
    ) -> Contents {
        let writing = inner.style.writing;
        let [is_wide, is_high] = space.turned.unwrap_or_default();
        let across = is_wide.then_some(width);
        // Cuts go through the lines in there, so there are none.
        let was_cutting = self.cutting.replace(false);
        let mut fragments = match inner.node {
            None => self.block(inner, inner_space(height, across)).fragment.children,
            // A table is a box of its own in there.
            Some(_) => {
                let margin = inner.style.margin.map(|m| m.resolve(height).unwrap_or(0.0));
                let mut given = table_space(height, across);
                given.exact_width = is_high.then_some((height - margin.left - margin.right).max(0.0));
                given.exact_height = across.map(|across| (across - margin.top - margin.bottom).max(0.0));
                let mut laid = self.block(inner, given);
                laid.fragment.shift([laid.margin.left, laid.margin.top]);
                vec![laid.fragment]
            }
        };
        self.cutting.set(was_cutting);
        // The box around adds its own border and padding, but not as these see
        // them.
        let BoxContent::Turned(_, around) = node.content else { return Contents::default() };
        let edges = inset(&node.style, space.width);
        let seen = turn(edges, around, writing);
        let shift = [seen.left - edges.left, seen.top - edges.top];
        fragments.iter_mut().for_each(|fragment| fragment.shift(shift));
        Contents { fragments, height, ..Contents::default() }
    }

    /// The width of the content of such a box. `available` is what is left for
    /// it.
    #[inline(never)]
    pub fn turned_content(
        &self,
        node: &BoxNode,
        inner: &BoxNode,
        basis: (f32, Option<f32>),
        available: f32,
        sizing: Sizing,
    ) -> f32 {
        let style = &node.style;
        let edges = inset(style, basis.0);
        let mut space = Space::new(basis.0, basis.1, sizing, true);
        space.available = Some(available + edges.left + edges.right);
        let width = self.turned_space(node, inner, space).exact_width.unwrap_or(0.0);
        (width - edges.left - edges.right).max(0.0)
    }

    /// Whether a box that is turned fills the width it is given. Blocks do not,
    /// as that is not how long their lines are.
    fn fills(&self, node: &BoxNode, sizing: Sizing) -> bool {
        let style = &node.style;
        sizing == Sizing::Stretch
            && style.width == Size::Auto
            && (style.is_item || style.position.leaves_flow())
    }

    /// Gives a box that is turned its size, as far as `space` leaves it open.
    /// Its height is how long its lines are, so that comes first.
    #[inline(never)]
    pub fn turned_space(&self, node: &BoxNode, inner: &BoxNode, mut space: Space) -> Space {
        let style = &node.style;
        let edges = inset(style, space.width);
        let (horizontal, vertical) = (edges.left + edges.right, edges.top + edges.bottom);
        let margin = style.margin.map(|m| m.resolve(space.width).unwrap_or(0.0));
        let proportion = Proportion::new(style, None, &edges);
        let across = |size: &Size| match size {
            Size::Stretch => {
                let given = space.available.unwrap_or(space.width);
                Some((given - margin.left - margin.right - horizontal).max(0.0))
            }
            size => content_size(size, Some(space.width), horizontal, style),
        };
        // Lines are not longer than what fits on the screen.
        let screen = self.window[usize::from(inner.style.writing.is_vertical())].min(self.room.get());
        let room = space.height.unwrap_or(screen);
        let most = content_size(&style.max_height, space.height, vertical, style);
        let room = (room - margin.top - margin.bottom - vertical).max(0.0).min(most.unwrap_or(f32::INFINITY));
        let basis = Some(space.height.unwrap_or(screen));
        let down = |size: &Size| match size {
            Size::MinContent => Some(self.intrinsic(inner, Intrinsic::Min)),
            Size::MaxContent => Some(self.intrinsic(inner, Intrinsic::Max)),
            Size::FitContent => Some(self.fit_content(inner, room)),
            Size::Stretch => space.height.map(|_| room),
            size => content_size(size, basis, vertical, style),
        };
        let width = match space.exact_width {
            Some(exact) => Some((exact - horizontal).max(0.0)),
            None if self.fills(node, space.sizing) => across(&Size::Stretch),
            None => across(&style.width),
        };
        let height = match space.exact_height {
            Some(exact) => (exact - vertical).max(0.0),
            None => {
                let own = down(&style.height).filter(|_| !space.ignore_height);
                let by_ratio = proportion.zip(width).filter(|_| own.is_none());
                let least = match (&style.min_height, by_ratio) {
                    (Size::Auto, Some(_)) if !style.overflow_y.scrolls() => {
                        self.intrinsic(inner, Intrinsic::Min)
                    }
                    (size, _) => down(size).unwrap_or(0.0),
                };
                own.or(by_ratio.map(|(proportion, width)| proportion.down(width)))
                    .unwrap_or_else(|| self.fit_content(inner, room))
                    .min(down(&style.max_height).unwrap_or(f32::INFINITY))
                    .max(least)
            }
        };
        let width = width.unwrap_or_else(|| match proportion {
            Some(proportion) => {
                let grows = style.min_width == Size::Auto && !style.overflow_x.scrolls();
                let least = if grows { self.turned_extent(inner, height) } else { 0.0 };
                proportion.across(height).max(least)
            }
            None => self.turned_extent(inner, height),
        });
        if space.exact_width.is_none() {
            let width = width
                .min(across(&style.max_width).unwrap_or(f32::INFINITY))
                .max(across(&style.min_width).unwrap_or(0.0));
            space.exact_width = Some(width + horizontal);
        }
        space.exact_height = Some(height + vertical);
        space
    }

    /// How wide the content of a box is that is turned.
    pub fn turned_width(&self, node: &BoxNode, inner: &BoxNode) -> f32 {
        let edges = inset(&node.style, 0.0);
        let vertical = edges.top + edges.bottom;
        let height = content_size(&node.style.height, None, vertical, &node.style);
        let mut space = Space::new(0.0, height.map(|height| height + vertical), Sizing::ShrinkToFit, true);
        space.exact_height = space.height;
        let height = self.turned_space(node, inner, space).exact_height.unwrap_or(0.0) - vertical;
        self.turned_extent(inner, height)
    }

    /// How much room the content takes up across its lines.
    fn turned_extent(&self, inner: &BoxNode, height: f32) -> f32 {
        if inner.node.is_none() {
            return self.measure(inner, inner_space(height, None)).height;
        }
        let margin = inner.style.margin.map(|m| m.resolve(height).unwrap_or(0.0));
        self.measure(inner, table_space(height, None)).height + margin.top + margin.bottom
    }
}

/// What the content of a turned box is given.
pub fn inner_space(height: f32, width: Option<f32>) -> Space {
    let mut space = Space::new(height, width, Sizing::Stretch, true);
    space.exact_width = Some(height);
    space.exact_height = width;
    space
}

/// The same for a table, which has margins, borders and a size of its own.
fn table_space(height: f32, width: Option<f32>) -> Space {
    Space::new(height, width, Sizing::ShrinkToFit, true)
}

/// Makes a fragment and all in it as they are on the page. `size` is that of
/// the box around it, as `writing` sees it.
pub fn upright(fragment: &mut Fragment, writing: WritingMode, size: [f32; 2]) {
    let page = WritingMode::HorizontalTb;
    let own = [fragment.rect.width, fragment.rect.height];
    let inside = fragment.style.writing;
    let inner = turn_size(own, writing, inside);
    for child in &mut fragment.children {
        upright(child, inside, inner);
    }
    match &mut fragment.content {
        FragmentContent::Replaced { area, .. } => *area = area.turned(own, writing, page),
        FragmentContent::Track(cells) => {
            *cells = cells.iter().map(|cell| cell.turned(inner, inside, page)).collect();
        }
        FragmentContent::Lines(segments) => {
            // These are relative to the table.
            let turned = segments.iter().map(|segment| Segment {
                rect: segment.rect.turned(size, writing, page),
                horizontal: segment.horizontal != writing.is_vertical(),
                border: segment.border,
            });
            *segments = turned.collect();
            fragment.rect = Rect::default();
            return;
        }
        _ => {}
    }
    if let Some(Cut { whole, at: [x, y] }) = &mut fragment.cut {
        let all = [whole.rect.width, whole.rect.height];
        let piece = Rect { x: *x, y: *y, width: own[0], height: own[1] }.turned(all, writing, page);
        [*x, *y] = [piece.x, piece.y];
        upright(Rc::make_mut(whole), writing, all);
    }
    fragment.rect = fragment.rect.turned(size, writing, page);
    fragment.border = turn(fragment.border, writing, page);
    if let Some(upright) = &fragment.style.upright {
        fragment.style = upright.clone();
    }
}
