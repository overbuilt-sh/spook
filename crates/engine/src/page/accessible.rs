//! What screen readers get to know of a page: roles, names and states, once
//! something asks for them.

use super::{Page, Scripts};
use crate::controls;
use crate::laid::Laid;
use crate::timing::{Stage, measure};
use crate::view::View;
use spook_accessibility::{
    Host, Id, Node, Reader, Shown, Source, Spot, State, Steady, Tree, Update, source_of,
};
use spook_bindings::{
    Assist, Embedder, World, assist, default_of, editing_value, labeled_control, linked_elements, takes_focus,
};
use spook_dom::forms::date::DateEdit;
use spook_dom::{Document, Namespace, NodeId};
use spook_net::Url;
use std::rc::{Rc, Weak};

/// What the tree of a document was made from. While that is the same, only
/// scrolling and the selection can make a difference.
#[derive(Clone)]
pub struct ReadFrom {
    document: u64,
    /// What scripts said about elements without attributes.
    linked: Option<u64>,
    restyled: u64,
    laid: Weak<Laid>,
    focused: Option<NodeId>,
    url: Option<Url>,
    frames: Vec<NodeId>,
}

impl PartialEq for ReadFrom {
    fn eq(&self, other: &Self) -> bool {
        let all = |own: &Self| (own.document, own.linked, own.restyled, own.focused);
        all(self) == all(other)
            && self.laid.ptr_eq(&other.laid)
            && self.url == other.url
            && self.frames == other.frames
    }
}

struct Surroundings<'a> {
    view: &'a View,
    laid: &'a Laid,
    document: &'a Document,
    /// Pages without scripts have none.
    world: Option<&'a World>,
}

impl Host for Surroundings<'_> {
    fn takes_focus(&self, node: NodeId) -> bool {
        takes_focus(self.document, node)
            || self.laid.movers.of_node(node).is_some_and(|(_, region)| region.allows_user_scroll())
    }

    fn hides(&self, node: NodeId) -> bool {
        self.laid.movers.hides_any()
            && self.laid.find(self.document, node).is_some_and(|fragment| self.laid.movers.hides(fragment))
    }

    fn linked(&self, node: NodeId, attribute: &str) -> Option<Vec<NodeId>> {
        if let Some(world) = self.world {
            return linked_elements(world, node, attribute);
        }
        let names = self.document.element(node)?.attr(attribute)?.split_ascii_whitespace();
        let root = self.document.root_of(node);
        Some(names.filter_map(|name| self.document.element_by_id(root, name)).collect())
    }

    fn labeled(&self, label: NodeId) -> Option<NodeId> {
        labeled_control(self.document, label)
    }

    fn value(&self, node: NodeId) -> String {
        if let Some(date) = self.document.element(node).and_then(DateEdit::get) {
            return date.shown();
        }
        editing_value(self.document, node)
    }

    fn default_of(&self, node: NodeId, attribute: &str) -> Option<String> {
        default_of(self.world?, node, attribute)
    }

    fn address(&self) -> String {
        self.view.url.borrow().as_ref().map(ToString::to_string).unwrap_or_default()
    }

    fn document_in(&self, node: NodeId) -> Option<NodeId> {
        Some(self.view.child(node)?.root)
    }

    fn area(&self, node: NodeId) -> Option<[f32; 4]> {
        let [x, y, width, height] = self.view.area_on_window(self.document, node)?;
        let [left, top] = if node == self.view.root { [0.0; 2] } else { self.view.scroll.get() };
        Some([x + left, y + top, width, height])
    }

    fn lines(&self, node: NodeId) -> Vec<Shown> {
        let laid = self.view.laid();
        if self.document.text(node).is_some() {
            return self.view.read_lines(&laid, node);
        }
        let lines = || {
            let fragment = laid.find(self.document, node)?;
            let mut lines = controls::lines(self.document, fragment, &self.view.fonts)?;
            let [left, top, ..] = self.area(node)?;
            lines.iter_mut().for_each(|line| {
                line.area[0] += left;
                line.area[1] += top;
            });
            Some(lines)
        };
        lines().unwrap_or_default()
    }

    fn scroll(&self) -> [f32; 2] {
        self.view.scroll.get()
    }

    fn selection(&self) -> Option<[(NodeId, u32); 2]> {
        let focused = self.document.interaction().focused;
        let field =
            focused.and_then(|node| self.document.element(node)).filter(|field| field.is_text_control());
        if let (Some(node), Some(field)) = (focused, field) {
            if let Some(date) = DateEdit::get(field) {
                let (start, end) = date.selection(date.shown().len());
                return Some([(node, start as u32), (node, end as u32)]);
            }
            let (start, end) = field.extra.as_ref().map_or((0, 0), |extra| extra.selection);
            if field.is_html("input") && field.input_type() == "password" {
                // Each mask is one character even when the underlying
                // character occupies two UTF-16 units. Only pass counts on.
                let value = editing_value(self.document, node);
                return Some([start, end.max(start)].map(|offset| {
                    let mut units = 0;
                    let mut masks = 0;
                    for c in value.chars() {
                        if units >= offset {
                            break;
                        }
                        units += c.len_utf16() as u32;
                        masks += 1;
                    }
                    (node, masks)
                }));
            }
            return Some([(node, start), (node, end.max(start))]);
        }
        let (start, end) = self.view.selected_range()?;
        Some([start, end])
    }
}

impl View {
    /// Calls `run` with what tells roles and names in this document.
    fn with_reader<T>(&self, world: Option<&World>, run: impl FnOnce(&Reader) -> T) -> T {
        // Everything has to be up to date before it is borrowed.
        let laid = self.laid();
        let document = &*self.document.borrow();
        self.with_styled(|styles, counter_styles| {
            let host = Surroundings { view: self, laid: &laid, document, world };
            run(&Reader::new(Source { document, root: self.root, styles, counter_styles, host: &host }))
        })
    }

    /// Where an element is in the window of its document.
    fn area_on_window(&self, document: &Document, node: NodeId) -> Option<[f32; 4]> {
        let laid = self.laid();
        if node == self.root {
            let viewport = self.current_viewport();
            return Some([0.0, 0.0, viewport.width, viewport.height]);
        }
        let mut boxes: Vec<_> = laid.places(document, node);
        let boxes = boxes.drain(..).map(|place| laid.on_window(&place, self.scroll.get()));
        let mut edges: Option<[f64; 4]> = None;
        let is_svg = || document.element(node).is_some_and(|element| element.namespace == Namespace::Svg);
        let drawn = (boxes.len() == 0 && is_svg()).then(|| self.svg_box(node)).flatten();
        for area in boxes.chain(drawn) {
            let own = [area.x, area.y, area.x + area.width, area.y + area.height];
            edges = Some(edges.map_or(own, |[left, top, right, bottom]| {
                [left.min(own[0]), top.min(own[1]), right.max(own[2]), bottom.max(own[3])]
            }));
        }
        edges
            .map(|[left, top, right, bottom]| [left, top, right - left, bottom - top].map(|side| side as f32))
    }

    /// What changed in this document and those inside of it since the last time.
    fn read_accessible(self: &Rc<Self>, world: Option<&World>, updates: &mut Vec<Update>) {
        let laid = self.laid();
        let focus = self.document.borrow().interaction().focused;
        let from = ReadFrom {
            document: self.document.borrow().version(),
            linked: world.map(|world| world.linked.version.get()),
            restyled: self.restyled.get(),
            laid: Rc::downgrade(&laid),
            focused: focus,
            url: self.url.borrow().clone(),
            frames: self.children().iter().map(|child| child.root).collect(),
        };
        let is_same = self.read_from.replace(Some(from.clone())) == Some(from);
        let mut tree = self.accessible.borrow_mut();
        let update = self.with_reader(world, |reader| {
            if is_same && !tree.is_empty() {
                tree.look_again(reader, &|node| self.can_move(&laid, node))
            } else {
                tree.read(reader, focus)
            }
        });
        drop(tree);
        updates.push(update);
        for child in self.children() {
            child.read_accessible(world, updates);
        }
    }

    /// Whether scrolling can move something within the document.
    fn can_move(&self, laid: &Laid, node: NodeId) -> bool {
        let document = &*self.document.borrow();
        let text = document.text(node).and_then(|_| document.flat_parent(node));
        let element = text.unwrap_or(node);
        let places = laid.places(document, element);
        // Parts of drawings have no places of their own.
        places.is_empty()
            || places.iter().any(|place| place.link.is_pinned || place.link.mover.is_some())
            || laid.movers.scrolls(element)
    }

    fn accessible_node(&self, id: Id) -> Option<(Node, Option<Id>)> {
        let find = |tree: &Tree| Some((tree.get(id)?.clone(), tree.parent(id).map(|parent| parent.id)));
        let own = find(&self.accessible.borrow());
        own.or_else(|| self.children().iter().find_map(|child| child.accessible_node(id)))
    }
}

impl Page {
    /// The node that a script returns, if it returns one.
    fn find_node(&mut self, script: &str) -> Option<NodeId> {
        let Scripts { vm, world } = self.shown.scripts();
        let node = world.clone().task(vm, |cx| {
            let value = cx.vm.run_script(script, "console").ok()?;
            cx.node_of(value)
        });
        self.after_scripts();
        node
    }

    fn accessible_parts(&self) -> (Rc<View>, Option<Rc<World>>) {
        (self.shown.view.clone(), self.shown.scripts.as_ref().map(|scripts| scripts.world.clone()))
    }

    /// The same as [`Self::read_accessible`] for a document that is loaded anew
    /// for every change. The element with this `id` has the focus.
    pub fn read_steady(&mut self, steady: &mut Steady, focus: Option<&str>) -> Update {
        let (view, world) = self.accessible_parts();
        let focus = focus.and_then(|name| {
            let document = view.document.borrow();
            document.element_by_id(document.root(), name)
        });
        view.with_reader(world.as_deref(), |reader| steady.read(reader, focus))
    }

    /// What screen readers have to know about the page and the documents in it,
    /// each of them for itself: first everything, and later what changed.
    pub fn read_accessible(&mut self) -> Vec<Update> {
        let (view, world) = self.accessible_parts();
        let mut updates = Vec::new();
        view.read_accessible(world.as_deref(), &mut updates);
        updates
    }

    /// Forgets that, so that the next time has everything again.
    pub fn forget_accessible(&mut self) {
        let mut views = vec![self.accessible_parts().0];
        while let Some(view) = views.pop() {
            view.accessible.take();
            views.extend(view.children());
        }
    }

    /// Does something for the user with what [`Self::read_accessible`] told
    /// about.
    pub fn assist(&mut self, id: Id, what: &Assist) {
        let Scripts { vm, world } = self.shown.scripts();
        measure(Stage::Script, || assist(vm, world, id.node(), what));
        self.after_scripts();
    }

    /// Selects what is between two places, or puts the caret at one.
    pub fn select_accessible(&mut self, spots: [Spot; 2]) {
        let point = |spot: Spot| {
            let node = spot.id.node();
            let (view, _) = self.accessible_parts();
            let view = view.view_of(node);
            let (document, tree) = (view.document.borrow(), view.accessible.borrow());
            let known = tree.get(spot.id)?;
            if let Some(source) = document.text(node) {
                return Some((node, source_of(&known.name, source, spot.at)));
            }
            if document.element(node)?.is_text_control() {
                let field = document.element(node)?;
                let secret = field.is_html("input") && field.input_type() == "password";
                if secret != known.states.has(State::Protected) {
                    return None;
                }
                if secret {
                    let units = editing_value(&document, node)
                        .chars()
                        .take(spot.at as usize)
                        .map(|c| c.len_utf16() as u32)
                        .sum();
                    return Some((node, units));
                }
                let source = if DateEdit::get(field).is_some() {
                    known.value.clone()
                } else {
                    editing_value(&document, node)
                };
                return Some((node, source_of(&known.value, &source, spot.at)));
            }
            // Nothing is in it yet.
            if document.is_editing_host(node) {
                return Some((node, 0));
            }
            Some((document.parent(node)?, document.index_of(node)))
        };
        let [from, to] = spots.map(point);
        if let (Some(from), Some(to)) = (from, to) {
            self.assist(spots[0].id, &Assist::Select([from, to]));
        }
    }

    /// Scrolls until it is seen.
    pub fn reveal_accessible(&mut self, id: Id) {
        let node = id.node();
        let (view, _) = self.accessible_parts();
        let view = view.view_of(node);
        let element = {
            let document = view.document.borrow();
            let own = document.element(node).map(|_| node);
            own.or_else(|| document.flat_parent(node)).filter(|element| document.is_connected(*element))
        };
        if let Some(element) = element {
            view.reveal(element);
        }
    }

    /// The role and the name of the element that a script finds, which may not
    /// be among what [`Self::read_accessible`] tells. `None` if it is not part
    /// of the page.
    pub fn role_and_name(&mut self, script: &str) -> Option<(Id, &'static str, String)> {
        let node = self.find_node(script)?;
        let (view, world) = self.accessible_parts();
        let view = view.view_of(node);
        if !view.document.borrow().is_connected(node) {
            return None;
        }
        Some(view.with_reader(world.as_deref(), |reader| {
            (Id::of(node), reader.role(node).name(), reader.name(node))
        }))
    }

    /// Something that [`Self::read_accessible`] told about, and what it is in.
    pub fn accessible_node(&self, id: Id) -> Option<(Node, Option<Id>)> {
        self.accessible_parts().0.accessible_node(id)
    }
}
