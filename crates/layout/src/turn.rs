//! Writing modes: <https://drafts.csswg.org/css-writing-modes/>
//!
//! Layout sees every box the way its text does: lines go from left to right,
//! and blocks from top to bottom. The styles in the box tree are turned to fit.
//! A box whose writing mode differs from the one around it holds another box
//! with its content, `BoxContent::Turned`. What comes out only becomes as it
//! is on the page at the very end.

use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, Space, content_size, inset, is_by_content};
use crate::boxes::{BoxContent, BoxNode, InlineItem, Item};
use crate::counts::{self, Work};
use crate::replaced::{Proportion, stretched};
use crate::{Cut, Fragment, FragmentContent, Origin, Rect, Segment};
use spook_css::text::TextIndent;
use spook_css::transform::TransformStyle;
use spook_css::writing::Combine;
use spook_css::{
    AspectRatio, ComputedStyle, Display, Edges, Float, LengthPercentage, LineHeight, Position, Size,
    TextAlign, WritingMode,
};
use spook_dom::NodeId;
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

/// Whether the first line for one is where the last is for the other.
fn turn_ends_block(from: WritingMode, to: WritingMode) -> bool {
    from.side(0) == to.side(2)
}

pub fn turn_size([width, height]: [f32; 2], from: WritingMode, to: WritingMode) -> [f32; 2] {
    if from.is_vertical() != to.is_vertical() { [height, width] } else { [width, height] }
}

/// Changes a style and the one it was turned from. Styles are large, so what
/// copies them stays out of functions that boxes in boxes need the stack for.
#[inline(never)]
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
#[inline(never)]
pub fn inner_style(style: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    let mut inner = ComputedStyle::clone(&style.turned(style.writing));
    inner.margin = Edges::all(Size::Fixed(LengthPercentage::ZERO));
    inner.padding = Edges::all(LengthPercentage::ZERO);
    inner.border_width = Edges::all(0.0);
    inner.inset = Edges::all(Size::Auto);
    // A grid has to know whether its areas are containing blocks.
    let is_area = inner.display.is_grid() && inner.contains_absolute();
    inner.position = if is_area { Position::Relative } else { Position::Static };
    inner.is_on_top = false;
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
#[inline(never)]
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
    outer.margin = style.margin.clone();
    outer.vertical_align = style.vertical_align.clone();
    outer.z_index = style.z_index;
    outer.into()
}

impl Layout<'_> {
    /// Lays out a box whose content is turned.
    #[inline(never)]
    pub fn turned(&self, node: &BoxNode, space: Space) -> LaidOut {
        let Some(inner) = node.across() else { return self.block(node, space) };
        let own = content_size(&node.style.width, Some(space.width), 0.0, &node.style);
        let mut given = self.turned_space(node, inner, space);
        let is_filled = self.fills(node, space.sizing);
        given.turned =
            Some([space.exact_width.is_some() || own.is_some() || is_filled, space.exact_height.is_some()]);
        let mut laid = self.block(node, given);
        if node.is_combined {
            // What is too wide for one letter is squeezed.
            let wide = self.intrinsic(inner, Intrinsic::Max);
            let size = laid.fragment.rect.width;
            if wide > size {
                laid.fragment.style = change(&laid.fragment.style, |style| {
                    style.transform = Some(TransformStyle::squeezed(size / wide, inner.style.rtl).into());
                });
            }
        }
        laid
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
        let BoxContent::Turned(_, around) = node.content else { return Contents::default() };
        counts::count(Work::Turn);
        let edges = inset(&node.style, space.width);
        let writing = inner.style.writing;
        let [is_wide, is_high] = space.turned.unwrap_or_default();
        let across = is_wide.then_some(width);
        // Cuts go through the lines in there, so there are none.
        let was_cutting = self.cutting.replace(false);
        let mut contents = Contents { height, ..Contents::default() };
        let mut fragments = match inner.node {
            _ if node.across().is_none() => {
                let vertical = edges.top + edges.bottom;
                let is_definite = space.exact_height.is_some()
                    || content_size(&node.style.height, space.height, vertical, &node.style).is_some();
                let mut given = inner_space(width, is_definite.then_some(height));
                (given.isolated, given.exact_width) = (true, Some(width));
                let laid = self.block(inner, given);
                contents.grid = laid.fragment.children.used_grid();
                contents.reading = laid.fragment.children.reading_items();
                contents.grid_lines = laid.fragment.children.grid_lines();
                contents.height = laid.fragment.rect.height;
                // Blocks can follow each other the other way.
                let is_reversed = turn_ends_block(around, writing);
                let from = |line: f32| if is_reversed { contents.height - line } else { line };
                contents.first_baseline = laid.first_baseline.map(from);
                contents.last_baseline = laid.last_baseline.map(from);
                match inner.node {
                    None => laid.fragment.children.into_vec(),
                    Some(_) => vec![laid.fragment],
                }
            }
            None => {
                let children = self.block(inner, inner_space(height, across)).fragment.children;
                contents.grid = children.used_grid();
                contents.reading = children.reading_items();
                contents.grid_lines = children.grid_lines();
                children.into_vec()
            }
            // A table is a box of its own in there.
            Some(_) => {
                let mut given = table_space(height, across);
                given.exact_width = is_high.then_some(height);
                given.exact_height = across;
                vec![self.block(inner, given).fragment]
            }
        };
        self.cutting.set(was_cutting);
        // The box around adds its own border and padding, but not as these see
        // them.
        let seen = turn(edges, around, writing);
        let shift = [seen.left - edges.left, seen.top - edges.top];
        fragments.iter_mut().for_each(|fragment| fragment.shift(shift));
        if let Some((_, [x, y])) = &mut contents.grid_lines {
            (*x, *y) = (*x + shift[0], *y + shift[1]);
        }
        contents.fragments = fragments;
        contents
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
        let margins = [&style.margin.left, &style.margin.right].map(|m| m.resolve(basis.0).unwrap_or(0.0));
        space.available = Some(available + edges.left + edges.right + margins[0] + margins[1]);
        let width = self.turned_space(node, inner, space).exact_width.unwrap_or(0.0);
        (width - edges.left - edges.right).max(0.0)
    }

    /// Whether a box that is turned fills the width it is given. Blocks do not,
    /// as that is not how long their lines are.
    fn fills(&self, node: &BoxNode, sizing: Sizing) -> bool {
        let style = &node.style;
        style.width == Size::Auto
            && match sizing {
                Sizing::Fill => true,
                Sizing::Stretch => style.is_item || style.position.leaves_flow(),
                Sizing::ShrinkToFit => false,
            }
    }

    /// How high a box is that is turned and has more of those inside. That is
    /// known without its content, which would be laid out for this height and
    /// then for the final one, and so would all that are in there.
    #[inline(never)]
    pub fn turned_height(&self, node: &BoxNode, space: Space) -> Option<f32> {
        let inner = node.across().filter(|_| node.turns() > 1 && node.legend.is_none())?;
        let edges = inset(&node.style, space.width);
        let height = self.turned_space(node, inner, space).exact_height?;
        Some(height.max(edges.top + edges.bottom))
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
        let width = match space.exact_width {
            Some(exact) => Some((exact - horizontal).max(0.0)),
            None if self.fills(node, space.sizing) => across(&Size::Stretch),
            None => across(&style.width),
        };
        // This is what percentages across the lines are of.
        let length = |intrinsic| self.within(width, false, || self.turned_length(inner, intrinsic));
        // Lines are not longer than what fits on the screen, and in the box around
        // or else in what scrolls.
        let window = self.window[usize::from(inner.style.writing.is_vertical())];
        let [parent, scroller] = self.room.get();
        let screen = window.min(if parent.is_finite() { parent } else { scroller });
        let is_placed = style.is_item || style.position.leaves_flow();
        let room = space.height.map_or(screen, |height| if is_placed { height } else { height.min(window) });
        let most = content_size(&style.max_height, space.height, vertical, style);
        let room = (room - margin.top - margin.bottom - vertical).max(0.0).min(most.unwrap_or(f32::INFINITY));
        let basis = Some(space.height.unwrap_or(screen));
        let fitting = || {
            let longest = length(Intrinsic::Max);
            if longest <= room { longest } else { length(Intrinsic::Min).max(room) }
        };
        let down = |size: &Size| match size {
            Size::MinContent => Some(length(Intrinsic::Min)),
            Size::MaxContent => Some(length(Intrinsic::Max)),
            Size::FitContent => Some(fitting()),
            Size::Stretch => {
                space.height.map(|height| stretched(style, space.width, height, &edges, space.open))
            }
            size => content_size(size, basis, vertical, style),
        };
        let height = match space.exact_height {
            Some(exact) => (exact - vertical).max(0.0),
            None => {
                // The natural heights of a box with a ratio follow from its width.
                let natural = proportion.zip(width).map(|(proportion, width)| proportion.down(width));
                let is_natural = |size: &Size| natural.is_some() && is_by_content(size);
                let own = match &style.height {
                    size if space.ignore_height || is_natural(size) => None,
                    size => down(size),
                };
                let by_ratio = natural.filter(|_| own.is_none());
                let least = match (&style.min_height, by_ratio) {
                    (Size::Auto, Some(_)) if !style.overflow_y.scrolls() => length(Intrinsic::Min),
                    (size, _) if is_natural(size) => natural.unwrap_or(0.0),
                    (size, _) => down(size).unwrap_or(0.0),
                };
                own.or(by_ratio)
                    .unwrap_or_else(fitting)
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

    /// How wide the content of a box is that is turned. `known` is the height of
    /// that content, if something else decides it.
    pub fn turned_width(&self, node: &BoxNode, inner: &BoxNode, known: Option<f32>) -> f32 {
        let edges = inset(&node.style, 0.0);
        let vertical = edges.top + edges.bottom;
        let height = known.or(content_size(&node.style.height, None, vertical, &node.style));
        let mut space = Space::new(0.0, height.map(|height| height + vertical), Sizing::ShrinkToFit, true);
        space.exact_height = space.height;
        let height = self.turned_space(node, inner, space).exact_height.unwrap_or(0.0) - vertical;
        self.turned_extent(inner, height)
    }

    /// How long the lines in there naturally are.
    pub fn turned_length(&self, inner: &BoxNode, intrinsic: Intrinsic) -> f32 {
        let room = self.room.replace([f32::INFINITY; 2]);
        let length = match inner.node {
            None => self.intrinsic(inner, intrinsic),
            Some(_) => self.outer_intrinsic(inner, intrinsic),
        };
        self.room.set(room);
        length
    }

    /// How high a turned box is at least, without its margins, if its height is
    /// up to its lines.
    pub fn turned_least(&self, node: &BoxNode, inner: &BoxNode, basis: f32) -> f32 {
        let style = &node.style;
        let edges = inset(style, basis);
        let vertical = edges.top + edges.bottom;
        let limit = |size: &Size| content_size(size, None, vertical, style);
        self.within(None, false, || self.turned_length(inner, Intrinsic::Min))
            .min(limit(&style.max_height).unwrap_or(f32::INFINITY))
            .max(limit(&style.min_height).unwrap_or(0.0))
            + vertical
    }

    /// How much of `room` such a box takes, with its margins, if it does not
    /// have to fill that.
    pub fn turned_fit(&self, node: &BoxNode, inner: &BoxNode, room: f32) -> f32 {
        let edges = inset(&node.style, 0.0);
        let margins = [&node.style.margin.top, &node.style.margin.bottom];
        let margins: f32 = margins.iter().filter_map(|margin| margin.resolve(0.0)).sum();
        let around = edges.top + edges.bottom + margins;
        let length = |kind| self.within(None, false, || self.turned_length(inner, kind));
        let longest = length(Intrinsic::Max) + around;
        if longest <= room { longest } else { room.max(length(Intrinsic::Min) + around) }
    }

    /// How much room the content takes up across its lines.
    pub fn turned_extent(&self, inner: &BoxNode, height: f32) -> f32 {
        let is_table = inner.node.is_some();
        let space = if is_table { table_space(height, None) } else { inner_space(height, None) };
        let room = self.room.replace([f32::INFINITY; 2]);
        let height = self.measure(inner, space).height;
        self.room.set(room);
        height
    }
}

/// Text of which some is written across vertical lines, in the place of one
/// letter: <https://drafts.csswg.org/css-writing-modes/#text-combine>
pub fn combined(
    text: &str,
    (node, source): (NodeId, Option<NodeId>),
    style: &Rc<ComputedStyle>,
    around: WritingMode,
) -> Vec<Item> {
    let is_digit = |c: char| c.is_ascii_digit();
    let mut parts = Vec::new();
    match style.text.combines {
        Combine::Digits(most) => {
            let mut rest = text;
            while let Some(first) = rest.chars().next() {
                let starts = is_digit(first);
                let end = rest.find(|c| is_digit(c) != starts).unwrap_or(rest.len());
                parts.push((&rest[..end], starts && end <= usize::from(most)));
                rest = &rest[end..];
            }
        }
        _ => parts.push((text, !text.bytes().all(|b| b.is_ascii_whitespace()))),
    }
    let mut plain = ComputedStyle::clone(style);
    plain.text.combines = Combine::None;
    let plain = Rc::new(plain);
    let mut at = 0;
    let item = |(text, is_one): (&str, bool)| {
        let origin = source.map(|node| Origin { node, at: at as u32 });
        at += text.len();
        let text = text.to_owned();
        Item::Inline(match is_one {
            true => InlineItem::Atomic(letter((text, origin), node, &plain, around).into()),
            false => InlineItem::Text { text, node: Some(node), style: plain.clone(), origin },
        })
    };
    parts.into_iter().filter(|(text, _)| !text.is_empty()).map(item).collect()
}

/// A box the size of one letter with horizontal text.
fn letter(
    (text, origin): (String, Option<Origin>),
    node: NodeId,
    parent: &ComputedStyle,
    around: WritingMode,
) -> BoxNode {
    let mut style = ComputedStyle::inheriting(parent);
    style.unicode_bidi = parent.unicode_bidi;
    let size = style.font_size;
    style.display = Display::InlineBlock;
    style.writing = WritingMode::HorizontalTb;
    style.line_height = LineHeight::Px(size);
    style.text.letter_spacing = LengthPercentage::ZERO;
    style.text_indent = TextIndent::default();
    style.text_align = TextAlign::Center;
    style.text.align_last = None;
    style.white_space.wraps = false;
    let length = Size::Fixed(LengthPercentage::Px(size));
    (style.width, style.height) = (length.clone(), length);
    let style = Rc::new(style);
    let inner = inner_style(&style);
    let content = InlineItem::Text { text, node: Some(node), style: inner.clone(), origin };
    let inner = BoxNode::new(None, inner, BoxContent::Inlines(vec![content]));
    let mut node = BoxNode::new(None, style.turned(around), BoxContent::Turned(inner.into(), around));
    node.is_combined = true;
    node
}

/// What the content of a turned box is given.
pub fn inner_space(height: f32, width: Option<f32>) -> Space {
    let mut space = Space::new(height, width, Sizing::Stretch, true);
    space.exact_width = Some(height);
    space.exact_height = width;
    space
}

/// The same for a table, which has borders and a size of its own.
fn table_space(height: f32, width: Option<f32>) -> Space {
    Space::new(height, width, Sizing::ShrinkToFit, true)
}

/// Makes a fragment and all in it as they are on the page. `size` is that of
/// the box around it, as `writing` sees it.
pub fn upright(fragment: &mut Fragment, writing: WritingMode, size: [f32; 2]) {
    let page = WritingMode::HorizontalTb;
    if writing == page && !fragment.is_turned() && !fragment.children.summary().has_turned {
        // Changing it would copy what the boxes keep for the next layout.
        return;
    }
    let own = [fragment.rect.width, fragment.rect.height];
    let inside = fragment.style.writing;
    let inner = turn_size(own, writing, inside);
    if !fragment.children.is_empty() {
        fragment.children.edit(|children| {
            children.iter_mut().for_each(|child| upright(child, inside, inner));
        });
    }
    match &mut fragment.content {
        FragmentContent::Replaced { area, .. } => *area = area.turned(own, writing, page),
        FragmentContent::Track(cells) => {
            *cells = cells.iter().map(|cell| cell.turned(inner, inside, page)).collect();
        }
        FragmentContent::Lines(segments) => {
            let [x, y] = [fragment.rect.x, fragment.rect.y];
            let turned = segments.iter().map(|segment| Segment {
                rect: segment.rect.translate(x, y).turned(size, writing, page),
                horizontal: segment.horizontal != writing.is_vertical(),
                border: segment.border,
            });
            *segments = turned.collect();
            fragment.rect = Rect::default();
            return;
        }
        _ => {}
    }
    if let Some(Cut { whole, at: [x, y], legend }) = fragment.cut.as_deref_mut() {
        let all = [whole.rect.width, whole.rect.height];
        let piece = Rect { x: *x, y: *y, width: own[0], height: own[1] }.turned(all, writing, page);
        [*x, *y] = [piece.x, piece.y];
        if let Some(legend) = legend {
            legend.gap = legend.gap.turned(all, writing, page);
        }
        upright(Rc::make_mut(whole), writing, all);
    }
    if let Some(scrolling) = &mut fragment.scrolling {
        let [x, y] = scrolling.end;
        let end = Rect { x, y, width: 0.0, height: 0.0 }.turned(own, writing, page);
        scrolling.end = [end.x, end.y];
        if let Some((column, _)) = &mut scrolling.column {
            *column = column.turned(own, writing, page);
        }
    }
    fragment.rect = fragment.rect.turned(size, writing, page);
    fragment.border = turn(fragment.border, writing, page);
    if let Some(upright) = &fragment.style.upright {
        fragment.style = upright.clone();
    }
}
