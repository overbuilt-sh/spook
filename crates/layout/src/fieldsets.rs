//! A `<fieldset>` with its `<legend>` in the border:
//! <https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements>

use crate::block::{Contents, Intrinsic, Layout, Sizing, Space};
use crate::boxes::BoxNode;
use crate::position::relative_offset;
use crate::turn::change;
use crate::{Fragment, FragmentContent, Rect};
use spook_css::align::Direction;
use spook_css::{Align, ComputedStyle, Display, Edges, Size};
use spook_dom::{Document, NodeId};
use std::rc::Rc;

pub struct Fieldset {
    pub legend: Rc<BoxNode>,
    /// Everything else.
    pub content: Rc<BoxNode>,
}

/// The border and the background of a box with a legend. They start further down
/// if that is higher than the border.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Has nothing in it, and is relative to the whole box.
    pub fragment: Fragment,
    /// Where there is no border.
    pub gap: Rect,
}

/// A legend that found its place, from the corner of the whole box.
pub struct Placed {
    fragment: Fragment,
    gap: Rect,
    /// Where the border starts.
    top: f32,
    /// How much room the border and the legend take up together.
    pub room: f32,
}

/// The legend that goes into the border, if this is a `<fieldset>` with one.
pub fn legend_of(document: &Document, styles: &spook_css::StyleMap, id: NodeId) -> Option<NodeId> {
    let is_shown = |style: &Rc<ComputedStyle>| {
        !matches!(style.display, Display::None | Display::Contents)
            && !style.position.leaves_flow()
            && style.float == spook_css::Float::None
    };
    document.children(id).find(|child| {
        document.element(*child).is_some_and(|e| e.is_html("legend"))
            && styles.get(child).is_some_and(is_shown)
    })
}

/// What a legend is as a block of its own.
pub fn legend_style(style: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
    let display = match style.display {
        Display::InlineFlex => Display::Flex,
        Display::InlineGrid => Display::Grid,
        Display::InlineTable => Display::Table,
        own @ (Display::Flex | Display::Grid | Display::Table | Display::ListItem) => own,
        _ => Display::FlowRoot,
    };
    change(style, |style| style.display = display)
}

/// The styles of the whole box, and of the one with all but the legend.
pub fn styles_of(style: &Rc<ComputedStyle>) -> [Rc<ComputedStyle>; 2] {
    let (outer, inner) = match style.display {
        Display::Flex => (Display::FlowRoot, Display::Flex),
        Display::InlineFlex => (Display::InlineBlock, Display::Flex),
        Display::Grid => (Display::FlowRoot, Display::Grid),
        Display::InlineGrid => (Display::InlineBlock, Display::Grid),
        Display::Block | Display::ListItem => (Display::FlowRoot, Display::FlowRoot),
        own => (own, Display::FlowRoot),
    };
    let mut content = ComputedStyle::inheriting(style);
    content.display = inner;
    (content.flex, content.grid) = (style.flex.clone(), style.grid.clone());
    content.columns.clone_from(&style.columns);
    let whole = change(style, |style| {
        style.display = outer;
        style.columns = None;
    });
    [whole, content.into()]
}

impl Layout<'_> {
    /// Finds the place of a legend. `inset` is the border and the padding, and
    /// `width` what is left between them.
    #[inline(never)]
    pub fn legend(
        &self,
        node: &BoxNode,
        parts: &Fieldset,
        inset: &Edges<f32>,
        width: f32,
    ) -> Option<Box<Placed>> {
        let (style, own) = (&node.style, &parts.legend.style);
        let border = style.border_width.top;
        let laid = self.block(&parts.legend, Space::new(width, None, Sizing::ShrinkToFit, true));
        let (mut fragment, margin) = (laid.fragment, laid.margin);
        let spare = width - fragment.rect.width - margin.left - margin.right;
        let before = match (&own.margin.left, &own.margin.right) {
            (Size::Auto, Size::Auto) => spare.max(0.0) / 2.0,
            (Size::Auto, _) => spare.max(0.0),
            (_, Size::Auto) => 0.0,
            _ => {
                let direction = Direction { rtl: style.rtl, item_rtl: own.rtl, reversed: false };
                let share = match own.flex.justify_self.item(direction, spare) {
                    Align::Center => 0.5,
                    Align::End => 1.0,
                    _ => 0.0,
                };
                spare * if style.rtl { 1.0 - share } else { share }
            }
        };
        let height = fragment.rect.height;
        let whole = margin.top + height + margin.bottom;
        // The middle of the one is on the middle of the other.
        let y = if height < border { (border - height) / 2.0 } else { margin.top };
        let top = if height < border { 0.0 } else { (y + (height - border) / 2.0).max(0.0) };
        fragment.shift([inset.left + margin.left + before, y]);
        let start = (y - margin.top).min(top);
        let end = (y + height + margin.bottom).max(top + border);
        let gap = Rect { y: start, height: end - start, ..fragment.rect };
        fragment.relate(relative_offset(own, width, None, style.rtl));
        Some(Placed { fragment, gap, top, room: whole.max(border) }.into())
    }

    /// Lays out all but the legend.
    #[inline(never)]
    pub fn beside_legend(
        &self,
        parts: &Fieldset,
        width: f32,
        height: Option<f32>,
        limits: (f32, f32),
    ) -> Contents {
        let lay_out = |height: Option<f32>| {
            let mut space = Space::new(width, height, Sizing::Stretch, true);
            (space.exact_width, space.exact_height) = (Some(width), height);
            self.block(&parts.content, space)
        };
        let mut laid = lay_out(height);
        let own = laid.fragment.rect.height;
        let used = own.min(limits.1).max(limits.0);
        if height.is_none() && used != own {
            laid = lay_out(Some(used));
        }
        Contents {
            height: laid.fragment.rect.height,
            first_baseline: laid.first_baseline,
            last_baseline: laid.last_baseline,
            fragments: vec![laid.fragment],
            ..Contents::default()
        }
    }

    pub fn fieldset_width(&self, parts: &Fieldset, intrinsic: Intrinsic) -> f32 {
        self.intrinsic(&parts.content, intrinsic).max(self.outer_intrinsic(&parts.legend, intrinsic))
    }
}

/// Puts the legend into the box, whose content is there already.
#[inline(never)]
pub fn framed(
    placed: Placed,
    style: &Rc<ComputedStyle>,
    [width, height]: [f32; 2],
    fragments: &mut Vec<Fragment>,
) -> FragmentContent {
    let Placed { fragment, gap, top, .. } = placed;
    fragments.insert(0, fragment);
    let area = Rect { x: 0.0, y: top, width, height: (height - top).max(0.0) };
    let mut frame = Fragment::plain(style.clone(), area);
    frame.border = style.border_width;
    FragmentContent::Framed(Frame { fragment: frame, gap }.into())
}
