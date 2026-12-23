//! Layout: a styled document in, positioned fragments out.
//!
//! References: <https://drafts.csswg.org/css2/visudet.html>,
//! <https://drafts.csswg.org/css-flexbox/>,
//! <https://drafts.csswg.org/css-inline/>, <https://drafts.csswg.org/css-text/>
//!
//! Known gaps: floats, positioning, grid, table layout, scrolling inside boxes,
//! `vertical-align` and justified text.

mod block;
mod boxes;
mod flex;
mod fragment;
mod inline;

pub use fragment::{Clip, Fragment, FragmentContent, Rect};

use spook_css::{StyleMap, Viewport};
use spook_dom::Document;
use spook_text::TextShaper;

pub struct LayoutTree {
    /// The root element's fragment, or `None` if it generates no box.
    pub root: Option<Fragment>,
    /// Height of the whole page, at least the viewport's.
    pub height: f32,
}

pub fn layout(
    document: &Document,
    styles: &StyleMap,
    viewport: Viewport,
    shaper: &dyn TextShaper,
) -> LayoutTree {
    let root = boxes::build(document, styles).map(|root| block::Layout { shaper }.root(&root, viewport));
    let height = root.as_ref().map_or(0.0, |(_, bottom)| *bottom).max(viewport.height);
    LayoutTree { root: root.map(|(fragment, _)| fragment), height }
}
