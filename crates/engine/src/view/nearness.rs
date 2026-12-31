//! Finds out which elements with `content-visibility: auto` matter to the user:
//! <https://drafts.csswg.org/css-contain/#relevant-to-the-user>

use super::{Laid, NodeId, Rect, Selection, View, content_size};
use crate::geometry::Placed;
use crate::laid::all_around;
use crate::scroll::Link;
use spook_bindings::Embedder;
use spook_css::{ComputedStyle, Display, Position, StyleMap, Styles};
use spook_dom::Document;
use std::cell::RefCell;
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
            if !self.styles.borrow().has_autos() || self.styled_viewport().paper.is_some() {
                return;
            }
            let laid = self.laid();
            let focused = self.document.borrow().interaction().focused;
            let look = (laid.number, self.scrolls.get(), focused, self.selection(), self.sought.get());
            if self.looked_near.replace(Some(look)) == Some(look) {
                return;
            }
            let mut found = Vec::new();
            for (node, is_near, area) in self.nearness_of(&laid, focused) {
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
        if !self.styles.borrow().has_autos() || self.styled_viewport().paper.is_some() {
            return false;
        }
        let found: Vec<_> = {
            let document = self.document.borrow();
            let styles = self.styles.borrow();
            let is_eligible = |node: &NodeId| {
                styles.map().get(node).is_some_and(|style| is_eligible(&document, *node, style))
            };
            let around = document.flat_ancestors(node).filter(|node| styles.is_auto(*node));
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

    /// Which boxes are near or stopped to be, and how large each is. Boxes where
    /// that is as it was are left out.
    fn nearness_of(&self, laid: &Laid, focused: Option<NodeId>) -> Vec<(NodeId, bool, f64)> {
        let document = &*self.document.borrow();
        let styles = &*self.styles.borrow();
        let version = styles.autos_version();
        let known = laid.nearby.borrow().clone().filter(|nearby| nearby.version == version);
        let nearby = known.unwrap_or_else(|| {
            let nearby = Rc::new(Nearby::new(document, styles, laid));
            *laid.nearby.borrow_mut() = Some(nearby.clone());
            nearby
        });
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
        let mut selected = nearby.selected.borrow_mut();
        if selected.as_ref().is_none_or(|(of, _)| *of != ends) {
            *selected = Some((ends, ends.map_or_else(HashSet::new, |ends| between(document, styles, ends))));
        }
        let selected = selected.as_ref().map(|(_, nodes)| nodes);
        let scroll = self.scroll.get();
        let viewport = self.current_viewport();
        let window = Rect { x: 0.0, y: 0.0, width: viewport.width.into(), height: viewport.height.into() };
        let mut found = Vec::new();
        for group in &nearby.groups {
            // All of these move by the same, and scroll in the same boxes.
            let [x, y] = laid.movers.on_window(group.link, scroll).map(f64::from);
            let ports: Vec<_> = group.ports.iter().map(|place| laid.on_window(place, scroll)).collect();
            for item in &group.boxes {
                let rect = Rect { x: item.rect.x + x, y: item.rect.y + y, ..item.rect };
                let is_near = held.contains(&item.node)
                    || selected.is_some_and(|nodes| nodes.contains(&item.node))
                    || {
                        let screens = if item.is_far { COMES } else { LEAVES };
                        is_close(rect, window, screens)
                            && ports.iter().all(|port| is_close(rect, *port, screens))
                    };
                if item.known != Some(is_near) {
                    found.push((item.node, is_near, rect.width * rect.height));
                }
            }
        }
        found
    }

    /// Has the boxes that ask for it remember how large their content is.
    pub(super) fn remember_sizes(&self) {
        self.update_styles();
        if !self.styles.borrow().has_rememberers() || self.styled_viewport().paper.is_some() {
            return;
        }
        let laid = self.laid();
        if self.sized.replace(laid.number) == laid.number {
            return;
        }
        let document = self.document.borrow();
        let mut styles = self.styles.borrow_mut();
        let nodes = styles.rememberers();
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

/// The elements with `content-visibility: auto` between two others in a tree,
/// without those around the first.
fn between(document: &Document, styles: &Styles, [start, end]: [NodeId; 2]) -> HashSet<NodeId> {
    // Those in different trees are not in any order.
    if document.compare(start, end) != Ordering::Less {
        return HashSet::new();
    }
    let after = std::iter::successors(document.next_in_tree(start), |node| document.next_in_tree(*node));
    after.take_while(|node| *node != end).filter(|node| styles.is_auto(*node)).collect()
}

/// A box that only counts while it is near.
struct Nearing {
    node: NodeId,
    /// Before anything scrolls.
    rect: Rect,
    is_far: bool,
    /// Whether it was near when somebody looked the last time.
    known: Option<bool>,
}

/// Boxes that the same things move.
struct Group {
    link: Link,
    /// The boxes around these that scroll, other than the page.
    ports: Rc<[Placed]>,
    boxes: Vec<Nearing>,
}

/// The ends of a selection, and what is in it.
type Selected = (Option<[NodeId; 2]>, HashSet<NodeId>);

/// All that is the same about such boxes until there is another layout, so that
/// scrolling does not have to find what is around each of thousands.
pub struct Nearby {
    version: u64,
    groups: Vec<Group>,
    /// The elements with these boxes, and all around them.
    around: HashSet<NodeId>,
    /// Those that were selected the last time, and between what.
    selected: RefCell<Option<Selected>>,
}

impl Nearby {
    fn new(document: &Document, styles: &Styles, laid: &Laid) -> Self {
        let (autos, version) = (styles.autos(), styles.autos_version());
        let map = styles.map();
        // Thousands of rows in a list have the same boxes around them.
        let mut known: HashMap<_, Option<Rc<[NodeId]>>> = HashMap::new();
        let mut ports: HashMap<Rc<[NodeId]>, Rc<[Placed]>> = HashMap::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut places: HashMap<_, usize> = HashMap::new();
        for (node, place) in laid.first_places(document, &autos) {
            let Some(style) = map.get(&node).filter(|style| is_eligible(document, node, style)) else {
                continue;
            };
            #[cfg(test)]
            tests::LOOKED_AROUND.set(tests::LOOKED_AROUND.get() + 1);
            let parent = document.flat_ancestors(node).nth(1);
            let find = || {
                #[cfg(test)]
                tests::CLIMBED.set(tests::CLIMBED.get() + 1);
                scrollers_around(document, map, laid, (node, style)).map(Rc::from)
            };
            let position = [Position::Absolute, Position::Fixed].map(|position| style.position == position);
            // Nothing is known about what is in one that does not count.
            let Some(scrollers) = known.entry((parent, position)).or_insert_with(find).clone() else {
                continue;
            };
            let Link { mover, is_pinned } = place.link;
            let at = *places.entry((mover, is_pinned, scrollers.clone())).or_insert_with(|| {
                let find = |around: &NodeId| laid.place(document, *around);
                let ports = ports
                    .entry(scrollers.clone())
                    .or_insert_with(|| scrollers.iter().filter_map(find).collect())
                    .clone();
                groups.push(Group { link: place.link, ports, boxes: Vec::new() });
                groups.len() - 1
            });
            let (rect, is_far) = (place.rect, style.is_far());
            groups[at].boxes.push(Nearing { node, rect, is_far, known: styles.nearness_of(node) });
        }
        let around = all_around(document, &autos);
        Self { version, groups, around, selected: RefCell::default() }
    }

    /// Whether any of these is another place once this element is turned.
    pub fn is_moved_by(&self, node: NodeId) -> bool {
        self.around.contains(&node)
    }
}

/// The elements whose scrolling moves a box, other than the page. None if it is
/// in one whose content does not count.
fn scrollers_around(
    document: &Document,
    styles: &StyleMap,
    laid: &Laid,
    (node, style): (NodeId, &Rc<ComputedStyle>),
) -> Option<Vec<NodeId>> {
    let mut position = style.position;
    let mut scrollers = Vec::new();
    for around in document.flat_ancestors(node).skip(1) {
        let Some(style) = styles.get(&around) else { continue };
        if style.is_far() || style.skips_content() {
            return None;
        }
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
    Some(scrollers)
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use std::cell::Cell;

    thread_local! {
        /// For how many boxes it was found out what is around them.
        pub static LOOKED_AROUND: Cell<usize> = const { Cell::new(0) };
        /// How often all ancestors of a box were looked at for that.
        pub static CLIMBED: Cell<usize> = const { Cell::new(0) };
    }

    #[test]
    fn scrolling_does_not_look_around_each_box_again() {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(
            "<!doctype html><style>
            body { margin: 0 } main { height: 200px; overflow: auto }
            p { margin: 0; height: 100px; content-visibility: auto }
            i { display: block; margin: 9px; width: 9px; height: 9px; background: red }
            </style><i id=turns></i><main id=list></main><section id=rest></section><script>
                const row = '<p>row</p>'.repeat(1500);
                list.innerHTML = rest.innerHTML = row;
                const far = [];
                document.addEventListener('contentvisibilityautostatechange', e =>
                    far.push([...e.target.parentNode.children].indexOf(e.target) + '' + e.skipped), true);
            </script>",
            None,
        );
        let show = |page: &mut Page| {
            for _ in 0..3 {
                page.wait();
                page.scene(1.0);
            }
        };
        show(&mut page);
        page.evaluate("scrollTo(0, 1); list.scrollTop = 1; 0").unwrap();
        // The first times that something turns, the page is still laid out. It
        // stays inside of the page, as that could scroll further otherwise.
        for by in 1..4 {
            page.evaluate(&format!("turns.style.transform = 'rotate({by}deg)'; 0")).unwrap();
            show(&mut page);
        }
        LOOKED_AROUND.set(0);
        CLIMBED.set(0);
        // Neither of these brings another box close, or has one leave.
        for step in 2..8 {
            let turn = format!("turns.style.transform = 'rotate({step}deg)'");
            page.evaluate(&format!("scrollTo(0, {step}); list.scrollTop = {step}; {turn}; 0")).unwrap();
            page.wait();
            page.scene(1.0);
        }
        assert_eq!(LOOKED_AROUND.get(), 0, "of 3,000 boxes for six scrolled frames");
        // Those that come and go have it laid out again, and are still found.
        page.evaluate("far.length = 0; list.scrollTop = 50000; 0").unwrap();
        show(&mut page);
        assert_eq!(page.evaluate("far.includes('500false') && far.includes('0true')").unwrap(), "true");
        page.evaluate("far.length = 0; scrollTo(0, 100000); 0").unwrap();
        show(&mut page);
        assert_eq!(page.evaluate("far.includes('998false') && far.includes('500true')").unwrap(), "true");
        page.evaluate("far.length = 0; scrollTo(0, 0); 0").unwrap();
        show(&mut page);
        // Each time, the rows of a list share what is around them.
        let (looked, climbed) = (LOOKED_AROUND.get(), CLIMBED.get());
        assert!(looked >= 3000 && climbed * 1500 <= looked, "{climbed} climbs for {looked} boxes");
    }

    #[test]
    fn selected_boxes_count_between_the_ends() {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(
            "<!doctype html><style>p { height: 100px; content-visibility: auto }</style><script>
                document.write('<p>row</p>'.repeat(40));
                const all = [...document.querySelectorAll('p')], far = new Set(all.keys());
                document.addEventListener('contentvisibilityautostatechange', e =>
                    far[e.skipped ? 'add' : 'delete'](all.indexOf(e.target)), true);
                const select = (from, to) =>
                    getSelection().setBaseAndExtent(all[from].firstChild, 1, all[to].firstChild, 2);
            </script>",
            None,
        );
        let near = |page: &mut Page, script: &str| {
            page.evaluate(script).unwrap();
            for _ in 0..3 {
                page.wait();
                page.scene(1.0);
            }
            page.evaluate("[...all.keys()].filter(i => i > 15 && !far.has(i)).join()").unwrap()
        };
        assert_eq!(near(&mut page, "0"), "");
        assert_eq!(near(&mut page, "select(20, 23); 0"), "20,21,22,23");
        assert_eq!(near(&mut page, "select(22, 24); 0"), "22,23,24");
        assert_eq!(near(&mut page, "getSelection().removeAllRanges(); 0"), "");
    }
}
