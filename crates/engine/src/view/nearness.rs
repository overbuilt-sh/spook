//! Finds out which elements with `content-visibility: auto` matter to the user:
//! <https://drafts.csswg.org/css-contain/#relevant-to-the-user>

use super::{Laid, NodeId, Rect, Selection, View, content_size};
use spook_css::{ComputedStyle, Display, Position, StyleMap};
use spook_dom::Document;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What the answer depends on: the layout, how often anything scrolled, the
/// focus and the selection.
pub(super) type Look = (u64, u64, Option<NodeId>, Option<Selection>);

/// How often to look again, as others move once one has its real size.
const MAX_ROUNDS: usize = 8;

/// Whether a box is less than one screen away from an area as large as a
/// screen.
fn is_close(rect: Rect, area: Rect) -> bool {
    rect.x <= area.x + 2.0 * area.width
        && rect.x + rect.width >= area.x - area.width
        && rect.y <= area.y + 2.0 * area.height
        && rect.y + rect.height >= area.y - area.height
}

/// Whether an element can keep its content to itself at all.
fn is_eligible(document: &Document, node: NodeId, style: &ComputedStyle) -> bool {
    style.containment(false).paint
        || style.display == Display::Inline
            && document.element(node).is_some_and(|element| element.name == "svg" || element.name == "img")
}

impl View {
    /// Has the boxes that came close get their real size, and those that are
    /// far away again the size of an empty one.
    pub(super) fn look_near(&self) {
        for round in 0..MAX_ROUNDS {
            self.update_styles();
            let autos = self.styles.borrow().autos();
            if autos.is_empty() || self.styled_viewport().paper.is_some() {
                return;
            }
            let laid = self.laid();
            let focused = self.document.borrow().interaction().focused;
            let look = (laid.number, self.scrolls.get(), focused, self.selection());
            if self.looked_near.replace(Some(look)) == Some(look) {
                return;
            }
            let found = self.nearness_of(&laid, &autos, focused);
            // Only the first look can send any away, so that this ends.
            if !self.styles.borrow_mut().set_near(found, round == 0) {
                return;
            }
            self.container_changes.set(self.container_changes.get() + 1);
        }
    }

    fn nearness_of(&self, laid: &Laid, autos: &[NodeId], focused: Option<NodeId>) -> Vec<(NodeId, bool)> {
        let document = &*self.document.borrow();
        let styles = self.styles.borrow();
        let styles = styles.map();
        let selection = self.selection();
        let ends = selection.map(|(start, end)| [start.0, end.0]);
        // What has the focus, part of the selection or something on top of the
        // page in it matters wherever it is.
        let held: HashSet<NodeId> = focused
            .into_iter()
            .chain(ends.into_iter().flatten())
            .chain(document.top_layer().iter().copied())
            .flat_map(|node| document.flat_ancestors(node))
            .collect();
        let is_selected = |node: NodeId| {
            ends.is_some_and(|[start, end]| {
                document.root_of(start) == document.root_of(node)
                    && document.root_of(end) == document.root_of(node)
                    && document.compare(start, node) == Ordering::Less
                    && document.compare(node, end) == Ordering::Less
            })
        };
        let scroll = self.scroll.get();
        let viewport = self.current_viewport();
        let window = Rect { x: 0.0, y: 0.0, width: viewport.width.into(), height: viewport.height.into() };
        let mut ports: HashMap<NodeId, Option<Rect>> = HashMap::new();
        let mut found = Vec::new();
        for (node, place) in laid.first_places(document, autos) {
            let Some(style) = styles.get(&node).filter(|style| is_eligible(document, node, style)) else {
                continue;
            };
            let is_hidden = |around| {
                styles
                    .get(&around)
                    .is_some_and(|style: &Rc<ComputedStyle>| style.is_far() || style.skips_content())
            };
            // Nothing is known about what is in one that does not count.
            if document.flat_ancestors(node).skip(1).any(is_hidden) {
                continue;
            }
            let is_near = held.contains(&node) || is_selected(node) || {
                let rect = laid.on_window(&place, scroll);
                is_close(rect, window)
                    && scrollers_around(document, styles, laid, (node, style)).into_iter().all(|around| {
                        let port = ports.entry(around).or_insert_with(|| {
                            let place = laid.place(document, around)?;
                            Some(laid.on_window(&place, scroll))
                        });
                        port.is_none_or(|port| is_close(rect, port))
                    })
            };
            found.push((node, is_near));
        }
        found
    }

    /// Has the boxes that ask for it remember how large their content is.
    pub(super) fn remember_sizes(&self) {
        self.update_styles();
        let nodes = self.styles.borrow().rememberers();
        if nodes.is_empty() || self.styled_viewport().paper.is_some() {
            return;
        }
        let laid = self.laid();
        if self.sized.replace(laid.number) == laid.number {
            return;
        }
        let document = self.document.borrow();
        let mut styles = self.styles.borrow_mut();
        let size_of = |node: NodeId| {
            let style = styles.map().get(&node)?;
            if style.is_far() || style.skips_content() || style.skips_picture() {
                return None;
            }
            let pieces = laid.places(&document, node);
            let mut size = content_size(pieces.first()?, style);
            // In columns, the pieces of a box are parts of one.
            let along = usize::from(!style.writing.is_vertical());
            size[along] += pieces[1..].iter().map(|piece| content_size(piece, style)[along]).sum::<f32>();
            Some((node, size))
        };
        let sizes = nodes.into_iter().filter_map(size_of).collect();
        styles.remember(sizes);
    }
}

/// The elements whose scrolling moves a box, other than the page.
fn scrollers_around(
    document: &Document,
    styles: &StyleMap,
    laid: &Laid,
    (node, style): (NodeId, &Rc<ComputedStyle>),
) -> Vec<NodeId> {
    let mut position = style.position;
    let mut scrollers = Vec::new();
    for around in document.flat_ancestors(node).skip(1) {
        let Some(style) = styles.get(&around) else { continue };
        if style.display == Display::Contents
            || position == Position::Absolute && !style.contains_absolute()
            || position == Position::Fixed && !style.contains_fixed()
        {
            continue;
        }
        position = style.position;
        if laid.movers.of_node(around).is_some() {
            scrollers.push(around);
        }
    }
    scrollers
}
