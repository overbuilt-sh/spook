//! What screen readers get to know of a page: roles, names and states, once
//! something asks for them.

use super::{Page, Scripts};
use crate::timing::{Stage, measure};
use crate::view::View;
use spook_accessibility::{Host, Id, Node, Reader, Source, Steady, Tree, Update};
use spook_bindings::{
    Assist, Embedder, World, assist, control_value, default_of, labeled_control, linked_elements, takes_focus,
};
use spook_dom::{Document, Namespace, NodeId};
use std::rc::Rc;

struct Surroundings<'a> {
    view: &'a View,
    document: &'a Document,
    /// Pages without scripts have none.
    world: Option<&'a World>,
}

impl Host for Surroundings<'_> {
    fn takes_focus(&self, node: NodeId) -> bool {
        takes_focus(self.document, node)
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
        control_value(self.document, node)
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
        self.view.area_on_window(self.document, node)
    }
}

impl View {
    /// Calls `run` with what tells roles and names in this document.
    fn with_reader<T>(&self, world: Option<&World>, run: impl FnOnce(&Reader) -> T) -> T {
        // Everything has to be up to date before it is borrowed.
        self.laid();
        let document = &*self.document.borrow();
        self.with_styled(|styles, counter_styles| {
            let host = Surroundings { view: self, document, world };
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
        let focus = self.document.borrow().interaction().focused;
        let update = self.with_reader(world, |reader| self.accessible.borrow_mut().read(reader, focus));
        updates.push(update);
        for child in self.children() {
            child.read_accessible(world, updates);
        }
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
