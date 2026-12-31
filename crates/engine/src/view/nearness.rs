//! Finds out which elements with `content-visibility: auto` matter to the user:
//! <https://drafts.csswg.org/css-contain/#relevant-to-the-user>

use super::{Laid, NodeId, Rect, Selection, View, content_size};
use spook_bindings::Embedder;
use spook_css::{ComputedStyle, Display, Position, StyleMap};
use spook_dom::Document;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// What the answer depends on: the layout, how often anything scrolled, the
/// focus, the selection and what something is on its way to.
pub(super) type Look = (u64, u64, Option<NodeId>, Option<Selection>, Option<NodeId>);

/// How often to look again, as others move once one has its real size.
const MAX_ROUNDS: usize = 8;

/// How many screens away boxes start to count, and how many those that do have
/// to be away to stop. With one distance for both, a box at the edge could go
/// back and forth between its two sizes with every bit of scrolling.
const COMES: f64 = 1.0;
const LEAVES: f64 = 1.5;

/// Whether a box is at most so many screens away from an area as large as a
/// screen.
fn is_close(rect: Rect, area: Rect, screens: f64) -> bool {
    let (width, height) = (screens * area.width, screens * area.height);
    rect.x <= area.x + area.width + width
        && rect.x + rect.width >= area.x - width
        && rect.y <= area.y + area.height + height
        && rect.y + rect.height >= area.y - height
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
        // The first of several that come at once can push the others away as it
        // gets its size. These go right back, but do not come a second time, so
        // that this ends. Those that got smaller stay, as they would only push
        // the others away again. For each that came, this is how large it was.
        let (mut came, mut left) = (HashMap::new(), HashSet::new());
        for round in 0..MAX_ROUNDS {
            self.update_styles();
            let autos = self.styles.borrow().autos();
            if autos.is_empty() || self.styled_viewport().paper.is_some() {
                return;
            }
            let laid = self.laid();
            let focused = self.document.borrow().interaction().focused;
            let look = (laid.number, self.scrolls.get(), focused, self.selection(), self.sought.get());
            if self.looked_near.replace(Some(look)) == Some(look) {
                return;
            }
            let mut found = Vec::new();
            for (node, is_near, area) in self.nearness_of(&laid, &autos, focused) {
                let was_far = || self.styles.borrow().map().get(&node).is_some_and(|style| style.is_far());
                match is_near {
                    true if left.contains(&node) => continue,
                    true if was_far() => _ = came.insert(node, area),
                    false if round > 0 => {
                        if came.get(&node).is_none_or(|before| area < *before) {
                            continue;
                        }
                        left.insert(node);
                    }
                    _ => {}
                }
                found.push((node, is_near));
            }
            if !self.styles.borrow_mut().set_near(found) {
                return;
            }
            self.container_changes.set(self.container_changes.get() + 1);
        }
    }

    /// The focus and the selection count at once, and not from the next frame on.
    pub(super) fn look_at_held(&self) {
        let now = (self.document.borrow().interaction().focused, self.selection());
        let known =
            self.looked_near.get().map_or((None, None), |(_, _, focused, selection, _)| (focused, selection));
        if now == known {
            return;
        }
        self.look_near();
        if self.styles.borrow().has_near_changes() {
            self.wake_for_frame();
        }
    }

    /// Has what is around a node get its real size before something scrolls
    /// there. Without that, the node can be outside of what its box shows and
    /// of how far the page scrolls. Returns whether anything changed.
    pub(super) fn bring_near(&self, node: NodeId) -> bool {
        self.update_styles();
        let autos = self.styles.borrow().autos();
        if autos.is_empty() || self.styled_viewport().paper.is_some() {
            return false;
        }
        let found: Vec<_> = {
            let document = self.document.borrow();
            let styles = self.styles.borrow();
            let is_eligible = |node: &NodeId| {
                styles.map().get(node).is_some_and(|style| is_eligible(&document, *node, style))
            };
            let around = document.flat_ancestors(node).filter(|node| autos.contains(node));
            around.filter(is_eligible).map(|node| (node, true)).collect()
        };
        if found.is_empty() {
            return false;
        }
        self.sought.set(Some(node));
        let has_changed = self.styles.borrow_mut().set_near(found);
        if has_changed {
            self.container_changes.set(self.container_changes.get() + 1);
        }
        has_changed
    }

    /// Once everything is where it should go, only the distance counts again.
    pub(super) fn stop_seeking(&self) {
        if self.sought.get().is_some() && self.glides.borrow().is_empty() {
            self.sought.set(None);
            // It may not be seen after all.
            self.wake_for_frame();
        }
    }

    /// Which boxes are near, and how large each is.
    fn nearness_of(
        &self,
        laid: &Laid,
        autos: &[NodeId],
        focused: Option<NodeId>,
    ) -> Vec<(NodeId, bool, f64)> {
        let document = &*self.document.borrow();
        let styles = self.styles.borrow();
        let styles = styles.map();
        let selection = self.selection();
        let ends = selection.map(|(start, end)| [start.0, end.0]);
        // What has the focus, part of the selection, something on top of the
        // page or what is scrolled to in it matters wherever it is.
        let held: HashSet<NodeId> = focused
            .into_iter()
            .chain(self.sought.get())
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
            let rect = laid.on_window(&place, scroll);
            let is_near = held.contains(&node) || is_selected(node) || {
                let screens = if style.is_far() { COMES } else { LEAVES };
                is_close(rect, window, screens)
                    && scrollers_around(document, styles, laid, (node, style)).into_iter().all(|around| {
                        let port = ports.entry(around).or_insert_with(|| {
                            let place = laid.place(document, around)?;
                            Some(laid.on_window(&place, scroll))
                        });
                        port.is_none_or(|port| is_close(rect, port, screens))
                    })
            };
            found.push((node, is_near, rect.width * rect.height));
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
