//! Layout: a styled document in, positioned fragments out.
//!
//! References: <https://drafts.csswg.org/css2/visudet.html>,
//! <https://drafts.csswg.org/css-flexbox/>,
//! <https://drafts.csswg.org/css-inline/>, <https://drafts.csswg.org/css-text/>
//!
//! Known gaps: hyphenation without soft hyphens, and `line-break` other than `anywhere`.

mod align;
mod anchors;
mod block;
mod boxes;
mod breaks;
mod clamp;
mod columns;
mod controls;
mod counts;
mod cut;
mod flex;
mod flex_lines;
mod floats;
mod fragment;
mod gaps;
mod generated;
mod grid;
mod inline;
pub mod margins;
mod math;
pub mod outlines;
pub mod pages;
mod position;
mod quotes;
mod replaced;
mod reuse;
pub mod route;
mod ruby;
mod shapes;
mod space;
mod table;
pub mod track;
mod turn;

pub use anchors::{Known, Remembered, Scrolls, has_room};
pub use controls::{ControlText, control_text, shown_offset, value_offset};
pub use fragment::{
    Anchored, Clip, Cut, Emphasis, Fragment, FragmentContent, Fragments, Origin, OverBorder, Painted, Rect,
    Summary, TextLine, TextLines,
};
pub use generated::{Part, Spoken, spoken};
pub use inline::{highlight_lines, transform::push as push_transformed};
pub use position::relative_offset;
pub use replaced::{Natural, svg_size};
pub use reuse::{Boxes, Pending};
use spook_text::bidi;
pub use spook_text::bidi::{is_mixed, letter_levels, visual_order};
pub use table::Segment;

use spook_css::anchor::Flow;
use spook_css::image::Image;
use spook_css::{CounterStyles, Overflow, StyleMap, Viewport, WritingMode};
use spook_css::{LengthPercentage, Size};
use spook_dom::{Document, Mode, NodeId};
use spook_text::TextShaper;
use std::cell::Cell;
use std::rc::Rc;

/// Which picture something shows.
#[derive(Clone, Copy, Debug)]
pub enum Picture<'a> {
    /// The one that an element is there for.
    Element(NodeId),
    /// One from a style sheet.
    Address(&'a str),
    /// The same, but not turned the way that the camera says.
    Unturned(&'a str),
    /// The same if what is in it tells the page something, so that its site has
    /// to allow that. Also says whether it turns:
    /// <https://drafts.csswg.org/css-shapes/#valdef-shape-outside-image>
    Shared(&'a str, bool),
    /// A document with elements that others refer to, and whether an attribute
    /// says so, where queries are in the encoding of the document.
    Document(&'a str, bool),
}

impl<'a> Picture<'a> {
    /// One from a style sheet, which may turn the way that the camera says.
    pub fn of_style(address: &'a str, turns: bool) -> Self {
        if turns { Self::Address(address) } else { Self::Unturned(address) }
    }
}

/// The natural size of a picture, if it has loaded.
pub type Pictures<'a> = &'a dyn Fn(Picture) -> Option<Natural>;

pub struct LayoutTree {
    /// The root element's fragment, or `None` if it generates no box.
    pub root: Option<Fragment>,
    /// Height of the whole page, at least the viewport's.
    pub height: f32,
    /// What the window does with content that is too wide or too high.
    pub overflow: [Overflow; 2],
    /// Whether some boxes are inside of an `<svg>`.
    pub has_foreign: bool,
    /// The elements that others move along with.
    pub anchors: Vec<NodeId>,
}

/// Where the boxes in a `<foreignObject>` go: their size, and the way to the
/// corner of the `<svg>` around them, whose size it gets. `None` if they do not
/// show.
pub type Foreign<'a> = &'a dyn Fn(NodeId, [f32; 2]) -> Option<([f32; 2], [f32; 6])>;

/// How opaque each pixel of an area is.
pub struct Opacity {
    pub width: usize,
    pub alphas: Vec<u8>,
}

/// A picture that text flows around.
pub struct FlowPicture<'a> {
    pub image: &'a Image<LengthPercentage>,
    /// The size of the area to draw.
    pub size: [f32; 2],
    /// Where the picture goes in it.
    pub place: Rect,
    /// Whether it fills all of that place.
    pub fills: bool,
}

/// Draws a picture, if it has loaded.
pub type Drawing<'a> = &'a dyn Fn(&FlowPicture) -> Option<Rc<Opacity>>;

/// What layout asks others for.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    pub shaper: &'a dyn TextShaper,
    pub pictures: Pictures<'a>,
    pub foreign: Foreign<'a>,
    pub draw: Drawing<'a>,
}

/// What to lay out, and with what.
#[derive(Clone, Copy)]
pub struct Input<'a> {
    pub document: &'a Document,
    /// The document node, or a `<foreignObject>`, whose own box fills the
    /// viewport then.
    pub root: NodeId,
    pub styles: &'a StyleMap,
    pub counter_styles: &'a CounterStyles,
    pub viewport: Viewport,
    pub sources: Sources<'a>,
    /// `None` if nobody can scroll.
    pub scrolls: Option<Scrolls<'a>>,
}

/// Lays out a document once.
pub fn layout(input: &Input) -> LayoutTree {
    layout_again(input, &mut Boxes::default(), &Pending { all: true, ..Pending::default() })
}

impl LayoutTree {
    /// Whether any box goes along a path.
    pub fn has_routes(&self) -> bool {
        let is_on_one = |root: &Fragment| root.style.route().is_some() || root.children.summary().has_routes;
        self.root.as_ref().is_some_and(is_on_one)
    }

    /// The first difference between two of them, for finding bugs.
    pub fn difference(&self, other: &Self) -> Option<String> {
        fn compare(a: &Fragment, b: &Fragment) -> Option<String> {
            let what = |f: &Fragment| {
                format!(
                    "{:?} {:?} {:?} {:?} {:?} {:?}",
                    f.node, f.rect, f.border, f.ends, f.scrolling, f.content
                )
            };
            let (one, two) = (what(a), what(b));
            let [first, second] = [a, b].map(|fragment| fragment.children.len());
            // The innermost says the most.
            let inside = a.children.iter().zip(&b.children).filter(|_| first == second);
            if let Some(found) = inside.into_iter().find_map(|(a, b)| compare(a, b)) {
                return Some(format!("{found}\n  in {one}\n not {two}"));
            }
            if one != two || first != second {
                return Some(format!("{one} ({first}), not {two} ({second})"));
            }
            (a.style != b.style && !a.style.is_equal(&b.style)).then(|| format!("another style: {one}"))
        }
        let inside = match (&self.root, &other.root) {
            (Some(one), Some(two)) => compare(one, two),
            (one, two) => (one.is_some() != two.is_some()).then(|| "no boxes".to_owned()),
        };
        let what = |tree: &Self| (tree.height, tree.overflow, tree.has_foreign);
        let is_same = what(self) == what(other);
        inside.or((!is_same).then(|| format!("another page: {:?}, not {:?}", what(self), what(other))))
    }
}

/// An SVG document without a size fills the window.
fn fill_window(root: &mut boxes::BoxNode, viewport: Viewport) {
    if let Some(natural) = &mut root.replaced
        && (natural.ratio.is_none() || natural.width.is_none() && natural.height.is_none())
    {
        natural.width.get_or_insert(viewport.width);
        natural.height.get_or_insert(viewport.height);
        natural.ratio = None;
    }
}

fn start<'a>(root: &boxes::BoxNode, window: [f32; 2], input: &Input<'a>) -> block::Layout<'a> {
    let Sources { shaper, foreign, draw, .. } = input.sources;
    let mode = input.document.kind(input.root).mode;
    block::Layout {
        document: input.document,
        styles: input.styles,
        anchors: Default::default(),
        scrolls: input.scrolls,
        shaper,
        foreign,
        draw,
        window,
        room: Cell::new([f32::INFINITY; 2]),
        retries: Default::default(),
        rough: Default::default(),
        follows: Default::default(),
        unwidened: Default::default(),
        cutting: Default::default(),
        settling: Default::default(),
        added: Default::default(),
        fills: Default::default(),
        placed: Default::default(),
        reached: Cell::new(u32::MAX),
        root_font_size: root.style.font_size,
        stretch: Default::default(),
        shares_glyphs: Default::default(),
        measuring: Default::default(),
        trims: Default::default(),
        keeps_long_lines: Default::default(),
        basis: Default::default(),
        relied: Default::default(),
        quirks: mode == Mode::Quirks,
        skips_textless: mode != Mode::NoQuirks,
        borrows: Default::default(),
        readied: Default::default(),
        ready: Default::default(),
        ready_words: Default::default(),
    }
}

/// Lays out a document, given what is known from the last time.
pub fn layout_again(input: &Input, boxes: &mut Boxes, pending: &Pending) -> LayoutTree {
    let Input { document, root: node, styles, counter_styles, viewport, sources, .. } = *input;
    let pictures = sources.pictures;
    boxes.begin(document, styles, pending, pictures, [viewport.width, viewport.height]);
    let built = boxes::build(document, node, styles, counter_styles, pictures, boxes);
    let Some((mut root, has_vertical, has_foreign, overflow)) = built else {
        let overflow = [Overflow::Auto; 2];
        return LayoutTree {
            root: None,
            height: viewport.height,
            overflow,
            has_foreign: false,
            anchors: Vec::new(),
        };
    };
    if boxes::is_foreign(document, node) {
        let style = Rc::make_mut(&mut root.style);
        style.width = Size::Fixed(LengthPercentage::Px(viewport.width));
        style.height = Size::Fixed(LengthPercentage::Px(viewport.height));
        // It holds boxes that are fixed.
        style.transform = Some(Default::default());
    }
    fill_window(&mut root, viewport);
    let writing = root.style.writing;
    let flow = Flow { writing, rtl: root.style.rtl };
    let window = [viewport.width, viewport.height];
    let layout = start(&root, window, input);
    let page = Rect { x: 0.0, y: 0.0, width: viewport.width, height: viewport.height };
    let page = page.turned(window, WritingMode::HorizontalTb, writing);
    let (mut root, bottom) = layout.root(&root, [page.width, page.height]);
    boxes.shares_glyphs |= layout.shares_glyphs.get();
    layout.settle_all(&mut root, position::Surroundings::new(page, flow));
    if has_vertical {
        turn::upright(&mut root, writing, [page.width, page.height]);
    }
    route::note(&mut root, window, document);
    space::note(&mut root);
    let bottom = if writing.is_vertical() { 0.0 } else { bottom };
    let reach = match writing.is_vertical() {
        true => position::Reach::default(),
        false => position::Reach::of_window(viewport.width, flow.rtl),
    };
    let end = position::end(&root, 0.0, 0.0, reach);
    let height = bottom.max(end).max(viewport.height);
    let anchors = layout.anchors.used.take();
    LayoutTree { root: Some(root), height, overflow, has_foreign, anchors }
}
