//! Block formatting: <https://drafts.csswg.org/css2/visuren.html#block-formatting>

use crate::boxes::{BoxContent, BoxNode};
use crate::inline::font_request;
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Display, Edges, FlexWrap, Size, Viewport};
use spook_text::TextShaper;
use std::cell::{Cell, RefCell};

/// A set of adjoining margins. They collapse to the largest positive one plus
/// the most negative one.
#[derive(Clone, Copy, Debug, Default)]
pub struct MarginStrut {
    positive: f32,
    negative: f32,
}

impl MarginStrut {
    fn new(margin: f32) -> Self {
        Self { positive: margin.max(0.0), negative: margin.min(0.0) }
    }

    fn join(self, other: Self) -> Self {
        Self { positive: self.positive.max(other.positive), negative: self.negative.min(other.negative) }
    }

    fn resolve(self) -> f32 {
        self.positive + self.negative
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sizing {
    /// Fill the containing block.
    Stretch,
    /// Fit the content, as inline-blocks do.
    ShrinkToFit,
}

/// Which of a box's two natural widths: as narrow as it goes without anything
/// sticking out, or as wide as it gets without wrapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intrinsic {
    Min,
    Max,
}

/// What a box is given to be laid out in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    pub width: f32,
    /// `None` if it depends on the content.
    pub height: Option<f32>,
    pub sizing: Sizing,
    /// Whether the box establishes a new formatting context, which keeps its
    /// children's margins inside it.
    pub isolated: bool,
    /// Border box sizes that override the box's own properties.
    pub exact_width: Option<f32>,
    pub exact_height: Option<f32>,
    /// Take the height from the content, whatever `height` says.
    pub ignore_height: bool,
}

impl Space {
    pub fn new(width: f32, height: Option<f32>, sizing: Sizing, isolated: bool) -> Self {
        Self { width, height, sizing, isolated, exact_width: None, exact_height: None, ignore_height: false }
    }
}

/// The border box height a flex item took, and its first baseline.
#[derive(Clone, Copy)]
pub struct Measured {
    pub height: f32,
    pub baseline: Option<f32>,
}

/// Measurements of a box. Flex containers measure their items before they
/// place them, so without this the work would double with each nested one.
#[derive(Default)]
pub struct Cache {
    intrinsic: [Cell<Option<f32>>; 2],
    pub measured: RefCell<Vec<(Space, Measured)>>,
}

/// A laid out block whose position its parent has yet to decide.
pub struct LaidOut {
    pub fragment: Fragment,
    pub margin: Edges<f32>,
    /// `margin.top` joined with those of any children it collapses through to.
    top: MarginStrut,
    bottom: MarginStrut,
    /// Has no height or content, so its own margins collapse together.
    empty: bool,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

pub struct Layout<'a> {
    pub shaper: &'a dyn TextShaper,
}

/// Lays out one box's contents: fragments relative to its content box, plus
/// what its parent needs to know about them.
#[derive(Default)]
pub struct Contents {
    pub fragments: Vec<Fragment>,
    pub height: f32,
    pub first_baseline: Option<f32>,
    pub last_baseline: Option<f32>,
}

impl Layout<'_> {
    /// Lays out the root box, returning it and the bottom of its margin box.
    pub fn root(&self, node: &BoxNode, viewport: Viewport) -> (Fragment, f32) {
        let mut laid =
            self.block(node, Space::new(viewport.width, Some(viewport.height), Sizing::Stretch, true));
        laid.fragment.rect.x = laid.margin.left;
        laid.fragment.rect.y = laid.margin.top;
        let bottom = laid.margin.top + laid.fragment.rect.height + laid.margin.bottom;
        (laid.fragment, bottom)
    }

    pub fn inline_block(&self, node: &BoxNode, available: f32) -> LaidOut {
        self.block(node, Space::new(available, None, Sizing::ShrinkToFit, true))
    }

    pub fn block(&self, node: &BoxNode, space: Space) -> LaidOut {
        let Space { width: containing_width, height: containing_height, sizing, isolated, .. } = space;
        let style = &node.style;
        let border = style.border_width;
        let padding = style.padding.map(|p| p.resolve(containing_width).max(0.0));
        let inset = Edges {
            top: border.top + padding.top,
            right: border.right + padding.right,
            bottom: border.bottom + padding.bottom,
            left: border.left + padding.left,
        };
        let mut margin = style.margin.map(|m| m.resolve(containing_width).unwrap_or(0.0));

        let horizontal = inset.left + inset.right;
        let available = (containing_width - margin.left - margin.right - horizontal).max(0.0);
        let specified = |size: &Size| content_size(size, Some(containing_width), horizontal, style);
        let natural_width = || {
            let (width, height) = node.replaced?;
            // A picture's missing side follows from the other and its proportions.
            Some(match content_size(&style.height, containing_height, inset.top + inset.bottom, style) {
                Some(fixed) if height > 0.0 => fixed * width / height,
                _ => width,
            })
        };
        let width = specified(&style.width).or_else(natural_width).unwrap_or_else(|| match sizing {
            Sizing::Stretch => available,
            Sizing::ShrinkToFit => self.fit_content(node, available),
        });
        let width = width
            .min(specified(&style.max_width).unwrap_or(f32::INFINITY))
            .max(specified(&style.min_width).unwrap_or(0.0));
        let width = space.exact_width.map_or(width, |exact| (exact - horizontal).max(0.0));

        if sizing == Sizing::Stretch {
            let spare = (containing_width - width - horizontal - margin.left - margin.right).max(0.0);
            match (&style.margin.left, &style.margin.right) {
                (Size::Auto, Size::Auto) => (margin.left, margin.right) = (spare / 2.0, spare / 2.0),
                (Size::Auto, _) => margin.left = spare,
                (_, Size::Auto) => margin.right = spare,
                _ => {}
            }
        }

        let vertical = inset.top + inset.bottom;
        let specified = |size: &Size| content_size(size, containing_height, vertical, style);
        let natural_height = node
            .replaced
            .map(|(natural, height)| if natural > 0.0 { height * width / natural } else { height });
        let min_height = specified(&style.min_height).unwrap_or(0.0);
        let max_height = specified(&style.max_height).unwrap_or(f32::INFINITY);
        let fixed_height = match space.exact_height {
            Some(exact) => Some((exact - vertical).max(0.0)),
            None => specified(&style.height)
                .filter(|_| !space.ignore_height)
                .or(natural_height)
                .map(|height| height.min(max_height).max(min_height)),
        };

        let mut top = MarginStrut::new(margin.top);
        let mut bottom = MarginStrut::new(margin.bottom);
        let mut contents = match &node.content {
            BoxContent::Inlines(items) => self.inline(items, width, style),
            BoxContent::Flex(items) => self.flex(items, style, width, fixed_height, (min_height, max_height)),
            BoxContent::Blocks(blocks) => {
                let open_top = !isolated && inset.top == 0.0;
                let open_bottom = !isolated && inset.bottom == 0.0 && fixed_height.is_none();
                self.stack(
                    blocks,
                    width,
                    fixed_height,
                    open_top.then_some(&mut top),
                    open_bottom.then_some(&mut bottom),
                )
            }
        };
        let height = fixed_height.unwrap_or_else(|| contents.height.min(max_height).max(min_height));

        for fragment in &mut contents.fragments {
            fragment.rect = fragment.rect.translate(inset.left, inset.top);
        }
        let first_baseline = contents.first_baseline.map(|b| b + inset.top);
        if let Some(marker) = &node.marker {
            contents.fragments.push(self.marker(marker, style, inset.left, first_baseline));
        }
        LaidOut {
            empty: !isolated && height == 0.0 && vertical == 0.0 && contents.first_baseline.is_none(),
            fragment: Fragment {
                node: node.node,
                style: style.clone(),
                rect: Rect { x: 0.0, y: 0.0, width: width + horizontal, height: height + vertical },
                border,
                ends: [true; 2],
                content: FragmentContent::Box,
                children: contents.fragments,
            },
            margin,
            top,
            bottom,
            first_baseline,
            last_baseline: contents.last_baseline.map(|b| b + inset.top),
        }
    }

    /// Stacks blocks, collapsing margins between them. Margins at either end
    /// join `outer_top` and `outer_bottom` if the parent lets them out.
    fn stack(
        &self,
        blocks: &[BoxNode],
        width: f32,
        height: Option<f32>,
        mut outer_top: Option<&mut MarginStrut>,
        outer_bottom: Option<&mut MarginStrut>,
    ) -> Contents {
        let mut contents = Contents::default();
        let mut y = 0.0;
        let mut pending = MarginStrut::default();
        // Whether anything so far separates `pending` from the parent's top.
        let mut at_top = true;
        for block in blocks {
            let isolated = establishes_context(&block.style);
            let mut laid = self.block(block, Space::new(width, height, Sizing::Stretch, isolated));
            pending = pending.join(laid.top);
            let offset = if at_top && outer_top.is_some() { 0.0 } else { pending.resolve() };
            laid.fragment.rect.x = laid.margin.left;
            laid.fragment.rect.y = y + offset;
            if laid.empty {
                pending = pending.join(laid.bottom);
            } else {
                if at_top && let Some(outer) = outer_top.take() {
                    *outer = outer.join(pending);
                }
                at_top = false;
                let top = y + offset;
                contents.first_baseline = contents.first_baseline.or(laid.first_baseline.map(|b| b + top));
                contents.last_baseline = laid.last_baseline.map(|b| b + top).or(contents.last_baseline);
                y = top + laid.fragment.rect.height;
                pending = laid.bottom;
            }
            contents.fragments.push(laid.fragment);
        }
        match (outer_top, outer_bottom) {
            // Everything was empty: the margins all pass through the parent.
            (Some(top), _) if at_top => *top = top.join(pending),
            (_, Some(bottom)) => *bottom = bottom.join(pending),
            _ => y += pending.resolve(),
        }
        contents.height = y.max(0.0);
        contents
    }

    /// Hangs a list marker to the left of the first line.
    fn marker(
        &self,
        text: &str,
        style: &std::rc::Rc<ComputedStyle>,
        inset: f32,
        baseline: Option<f32>,
    ) -> Fragment {
        let request = font_request(style);
        let metrics = self.shaper.metrics(&request);
        let shaped = self.shaper.shape(&request, text);
        let gap = style.font_size * 0.5;
        Fragment {
            node: None,
            style: style.clone(),
            rect: Rect {
                x: inset - shaped.width - gap,
                y: baseline.unwrap_or(metrics.ascent) - metrics.ascent,
                width: shaped.width,
                height: metrics.ascent + metrics.descent,
            },
            border: Edges::default(),
            ends: [true; 2],
            content: FragmentContent::Text { shaped, metrics },
            children: Vec::new(),
        }
    }

    /// <https://drafts.csswg.org/css-sizing/#fit-content-size>
    pub fn fit_content(&self, node: &BoxNode, available: f32) -> f32 {
        let widest = self.intrinsic(node, Intrinsic::Max);
        if widest <= available { widest } else { self.intrinsic(node, Intrinsic::Min).max(available) }
    }

    /// The natural width of a box's content.
    pub fn intrinsic(&self, node: &BoxNode, intrinsic: Intrinsic) -> f32 {
        let cached = &node.cache.intrinsic[intrinsic as usize];
        if let Some(width) = cached.get() {
            return width;
        }
        let widest =
            |boxes: &[BoxNode]| boxes.iter().map(|b| self.outer_intrinsic(b, intrinsic)).fold(0.0, f32::max);
        let width = match (&node.content, node.replaced) {
            (_, Some((width, height))) => match content_size(&node.style.height, None, 0.0, &node.style) {
                Some(fixed) if height > 0.0 => fixed * width / height,
                _ => width,
            },
            (BoxContent::Inlines(items), _) => self.intrinsic_inline(items, intrinsic),
            (BoxContent::Blocks(blocks), _) => widest(blocks),
            (BoxContent::Flex(items), _) => {
                let flex = &node.style.flex;
                if flex.column || (intrinsic == Intrinsic::Min && flex.wrap != FlexWrap::NoWrap) {
                    widest(items)
                } else {
                    let gaps = flex.column_gap.resolve(0.0) * items.len().saturating_sub(1) as f32;
                    items.iter().map(|item| self.flex_contribution(item, intrinsic)).sum::<f32>() + gaps
                }
            }
        };
        cached.set(Some(width));
        width
    }

    /// [`Self::intrinsic`] including margins, borders and padding.
    pub fn outer_intrinsic(&self, node: &BoxNode, intrinsic: Intrinsic) -> f32 {
        self.outer_width(node, |inset| {
            content_size(&node.style.width, None, inset, &node.style)
                .unwrap_or_else(|| self.intrinsic(node, intrinsic))
        })
    }

    /// Adds margins, borders and padding to the content width that `content`
    /// returns. Percentages count as nothing, as there is no width to take them
    /// of yet.
    pub fn outer_width(&self, node: &BoxNode, content: impl Fn(f32) -> f32) -> f32 {
        let style = &node.style;
        let padding = style.padding.map(|p| p.resolve(0.0));
        let margin = style.margin.map(|m| m.resolve(0.0).unwrap_or(0.0));
        let inset = style.border_width.left + style.border_width.right + padding.left + padding.right;
        let specified = |size: &Size| content_size(size, None, inset, style);
        let width = content(inset)
            .min(specified(&style.max_width).unwrap_or(f32::INFINITY))
            .max(specified(&style.min_width).unwrap_or(0.0));
        width + inset + margin.left + margin.right
    }
}

/// Whether a box keeps its children's margins inside it:
/// <https://drafts.csswg.org/css-display/#block-formatting-context>
fn establishes_context(style: &ComputedStyle) -> bool {
    !matches!(style.display, Display::Block | Display::ListItem | Display::Inline)
        || style.overflow_x.scrolls()
        || style.overflow_y.scrolls()
}

/// Resolves a size property to a content-box size. `None` if it is `auto`, or a
/// percentage of something unknown.
pub fn content_size(size: &Size, basis: Option<f32>, inset: f32, style: &ComputedStyle) -> Option<f32> {
    let Size::Fixed(length) = size else { return None };
    let size = match (length, basis) {
        (length, None) if length.has_percentage() => return None,
        _ => length.resolve(basis.unwrap_or(0.0)),
    };
    Some(if style.border_box { (size - inset).max(0.0) } else { size.max(0.0) })
}
