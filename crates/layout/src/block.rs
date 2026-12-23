//! Block formatting: <https://drafts.csswg.org/css2/visuren.html#block-formatting>

use crate::boxes::{BoxContent, BoxNode};
use crate::inline::font_request;
use crate::{Fragment, FragmentContent, Rect};
use spook_css::{ComputedStyle, Edges, Size, Viewport};
use spook_text::TextShaper;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sizing {
    /// Fill the containing block.
    Stretch,
    /// Fit the content, as inline-blocks do.
    ShrinkToFit,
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
        let mut laid = self.block(node, viewport.width, Some(viewport.height), Sizing::Stretch, true);
        laid.fragment.rect.x = laid.margin.left;
        laid.fragment.rect.y = laid.margin.top;
        let bottom = laid.margin.top + laid.fragment.rect.height + laid.margin.bottom;
        (laid.fragment, bottom)
    }

    pub fn inline_block(&self, node: &BoxNode, available: f32) -> LaidOut {
        self.block(node, available, None, Sizing::ShrinkToFit, true)
    }

    /// `isolated` boxes establish a new formatting context, which keeps their
    /// children's margins inside them.
    fn block(
        &self,
        node: &BoxNode,
        containing_width: f32,
        containing_height: Option<f32>,
        sizing: Sizing,
        isolated: bool,
    ) -> LaidOut {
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
        let specified = |size: Size| content_size(size, Some(containing_width), horizontal, style);
        // A picture's missing side follows from the other and its proportions.
        let natural_width = node.replaced.map(|(width, height)| {
            match content_size(style.height, containing_height, inset.top + inset.bottom, style) {
                Some(fixed) if height > 0.0 => fixed * width / height,
                _ => width,
            }
        });
        let width = specified(style.width).or(natural_width).unwrap_or_else(|| match sizing {
            Sizing::Stretch => available,
            Sizing::ShrinkToFit => self.max_content(node).min(available),
        });
        let width = width
            .min(specified(style.max_width).unwrap_or(f32::INFINITY))
            .max(specified(style.min_width).unwrap_or(0.0));

        if sizing == Sizing::Stretch {
            let spare = (containing_width - width - horizontal - margin.left - margin.right).max(0.0);
            match (style.margin.left, style.margin.right) {
                (Size::Auto, Size::Auto) => (margin.left, margin.right) = (spare / 2.0, spare / 2.0),
                (Size::Auto, _) => margin.left = spare,
                (_, Size::Auto) => margin.right = spare,
                _ => {}
            }
        }

        let vertical = inset.top + inset.bottom;
        let specified = |size: Size| content_size(size, containing_height, vertical, style);
        let natural_height = node
            .replaced
            .map(|(natural, height)| if natural > 0.0 { height * width / natural } else { height });
        let fixed_height = specified(style.height).or(natural_height);

        let mut top = MarginStrut::new(margin.top);
        let mut bottom = MarginStrut::new(margin.bottom);
        let mut contents = match &node.content {
            BoxContent::Inlines(items) => self.inline(items, width, style),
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
        let height = fixed_height
            .unwrap_or(contents.height)
            .min(specified(style.max_height).unwrap_or(f32::INFINITY))
            .max(specified(style.min_height).unwrap_or(0.0));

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
            let mut laid = self.block(block, width, height, Sizing::Stretch, false);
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
            content: FragmentContent::Text { shaped, metrics },
            children: Vec::new(),
        }
    }

    /// The width a box's content takes if nothing wraps.
    pub fn max_content(&self, node: &BoxNode) -> f32 {
        if let Some((width, _)) = node.replaced {
            return width;
        }
        match &node.content {
            BoxContent::Inlines(items) => self.max_content_inline(items),
            BoxContent::Blocks(blocks) => {
                blocks.iter().map(|b| self.outer_max_content(b)).fold(0.0, f32::max)
            }
        }
    }

    /// [`Self::max_content`] including margins, borders and padding.
    /// Percentages count as nothing, as there is no width to take them of yet.
    pub fn outer_max_content(&self, node: &BoxNode) -> f32 {
        let style = &node.style;
        let padding = style.padding.map(|p| p.resolve(0.0));
        let margin = style.margin.map(|m| m.resolve(0.0).unwrap_or(0.0));
        let inset = style.border_width.left + style.border_width.right + padding.left + padding.right;
        let specified = |size: Size| content_size(size, None, inset, style);
        let width = specified(style.width)
            .unwrap_or_else(|| self.max_content(node))
            .min(specified(style.max_width).unwrap_or(f32::INFINITY))
            .max(specified(style.min_width).unwrap_or(0.0));
        width + inset + margin.left + margin.right
    }
}

/// Resolves a size property to a content-box size. `None` if it is `auto`, or a
/// percentage of something unknown.
fn content_size(size: Size, basis: Option<f32>, inset: f32, style: &ComputedStyle) -> Option<f32> {
    let Size::Fixed(length) = size else { return None };
    let size = match (length, basis) {
        (spook_css::LengthPercentage::Percent(_), None) => return None,
        _ => length.resolve(basis.unwrap_or(0.0)),
    };
    Some(if style.border_box { (size - inset).max(0.0) } else { size.max(0.0) })
}
