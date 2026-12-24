//! <https://dom.spec.whatwg.org/#traversal>

use crate::webidl::Member::{Attr, Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

pub const NODE_FILTER: Interface = interface("NodeFilter").members(&[
    Const("FILTER_ACCEPT", 1.0),
    Const("FILTER_REJECT", 2.0),
    Const("FILTER_SKIP", 3.0),
    Const("SHOW_ALL", 4_294_967_295.0),
    Const("SHOW_ELEMENT", 1.0),
    Const("SHOW_ATTRIBUTE", 2.0),
    Const("SHOW_TEXT", 4.0),
    Const("SHOW_CDATA_SECTION", 8.0),
    Const("SHOW_ENTITY_REFERENCE", 16.0),
    Const("SHOW_ENTITY", 32.0),
    Const("SHOW_PROCESSING_INSTRUCTION", 64.0),
    Const("SHOW_COMMENT", 128.0),
    Const("SHOW_DOCUMENT", 256.0),
    Const("SHOW_DOCUMENT_TYPE", 512.0),
    Const("SHOW_DOCUMENT_FRAGMENT", 1024.0),
    Const("SHOW_NOTATION", 2048.0),
]);

/// What walkers and iterators have in common.
pub struct Traversal {
    world: Rc<World>,
    root: NodeId,
    show: u32,
    filter: Value,
    active: Cell<bool>,
    current: Cell<NodeId>,
    /// Iterators only.
    before: Cell<bool>,
}

pub type NodeIterator = Traversal;

struct Walker(Traversal);
struct Iterator(Rc<Traversal>);

impl State for Walker {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }
}

impl State for Iterator {
    fn trace(&self, tracer: &mut Tracer) {
        self.0.trace(tracer);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Accept,
    Reject,
    Skip,
}

impl Traversal {
    fn new(cx: &mut Cx) -> JsResult<Self> {
        let root = cx.node(0)?;
        let show = if cx.has(1) { cx.ulong(1)? } else { u32::MAX };
        let filter = cx.arg(2);
        if !filter.is_nullish() && !filter.is_object() {
            return cx.type_error("The filter is not an object");
        }
        let filter = if filter.is_undefined() { Value::Null } else { filter };
        Ok(Self {
            world: cx.world.clone(),
            root,
            show,
            filter,
            active: Cell::new(false),
            current: Cell::new(root),
            before: Cell::new(true),
        })
    }

    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.filter);
        self.world.trace_tree(self.root, tracer);
        self.world.trace_tree(self.current.get(), tracer);
    }

    /// <https://dom.spec.whatwg.org/#concept-node-filter>
    fn verdict(&self, cx: &mut Cx, node: NodeId) -> JsResult<Verdict> {
        if self.active.get() {
            return cx.throw("InvalidStateError", "The filter is running already");
        }
        let kind = super::node::node_type(cx.world.document.borrow().data(node));
        if kind == 0 || self.show >> (kind - 1) & 1 == 0 {
            return Ok(Verdict::Skip);
        }
        if self.filter == Value::Null {
            return Ok(Verdict::Accept);
        }
        let argument = cx.wrap(node)?;
        self.active.set(true);
        let result = self.ask(cx, argument);
        self.active.set(false);
        Ok(match result? {
            1 => Verdict::Accept,
            2 => Verdict::Reject,
            _ => Verdict::Skip,
        })
    }

    fn ask(&self, cx: &mut Cx, node: Value) -> JsResult<u32> {
        let result = if cx.vm.is_function(self.filter) {
            cx.vm.call(self.filter, Value::Undefined, &[node])?
        } else {
            let key = cx.vm.key("acceptNode");
            let function = cx.vm.get_value(self.filter, key)?;
            if !cx.vm.is_function(function) {
                return cx.type_error("The filter has no acceptNode function");
            }
            cx.vm.call(function, self.filter, &[node])?
        };
        cx.vm.to_uint32(result)
    }
}

type Step = fn(&spook_dom::Document, NodeId) -> Option<NodeId>;
const FIRST: Step = |document, n| document.first_child(n);
const LAST: Step = |document, n| document.last_child(n);
const NEXT: Step = |document, n| document.next_sibling(n);
const PREVIOUS: Step = |document, n| document.previous_sibling(n);
const PARENT: Step = |document, n| document.parent(n);

fn step(cx: &Cx, step: Step, node: NodeId) -> Option<NodeId> {
    step(&cx.world.document.borrow(), node)
}

fn found(cx: &mut Cx, walker: &Traversal, node: Option<NodeId>) -> JsResult {
    if let Some(node) = node {
        walker.current.set(node);
    }
    cx.wrap_opt(node)
}

pub const TREE_WALKER: Interface = interface("TreeWalker").members(&[
    Get("root", |cx| {
        let root = cx.state::<Walker>()?.0.root;
        cx.wrap(root)
    }),
    Get("whatToShow", |cx| Ok(f64::from(cx.state::<Walker>()?.0.show).into())),
    Get("filter", |cx| Ok(cx.state::<Walker>()?.0.filter)),
    Attr(
        "currentNode",
        |cx| {
            let current = cx.state::<Walker>()?.0.current.get();
            cx.wrap(current)
        },
        |cx| {
            let node = cx.node(0)?;
            cx.state::<Walker>()?.0.current.set(node);
            Ok(Value::Undefined)
        },
    ),
    Method("parentNode", 0, |cx| {
        let walker = &cx.state::<Walker>()?.0;
        let mut node = Some(walker.current.get()).filter(|n| *n != walker.root);
        while let Some(current) = node {
            node = step(cx, PARENT, current);
            if let Some(parent) = node {
                if walker.verdict(cx, parent)? == Verdict::Accept {
                    return found(cx, walker, node);
                }
                node = node.filter(|n| *n != walker.root);
            }
        }
        Ok(Value::Null)
    }),
    Method("firstChild", 0, |cx| children(cx, FIRST, NEXT)),
    Method("lastChild", 0, |cx| children(cx, LAST, PREVIOUS)),
    Method("nextSibling", 0, |cx| siblings(cx, FIRST, NEXT)),
    Method("previousSibling", 0, |cx| siblings(cx, LAST, PREVIOUS)),
    Method("previousNode", 0, |cx| {
        let walker = &cx.state::<Walker>()?.0;
        let mut node = walker.current.get();
        while node != walker.root {
            let mut sibling = step(cx, PREVIOUS, node);
            while let Some(previous) = sibling {
                node = previous;
                let mut verdict = walker.verdict(cx, node)?;
                while verdict != Verdict::Reject
                    && let Some(last) = step(cx, LAST, node)
                {
                    node = last;
                    verdict = walker.verdict(cx, node)?;
                }
                if verdict == Verdict::Accept {
                    return found(cx, walker, Some(node));
                }
                sibling = step(cx, PREVIOUS, node);
            }
            let Some(parent) = step(cx, PARENT, node).filter(|_| node != walker.root) else { break };
            node = parent;
            if walker.verdict(cx, node)? == Verdict::Accept {
                return found(cx, walker, Some(node));
            }
        }
        Ok(Value::Null)
    }),
    Method("nextNode", 0, |cx| {
        let walker = &cx.state::<Walker>()?.0;
        let mut node = walker.current.get();
        let mut verdict = Verdict::Accept;
        loop {
            while verdict != Verdict::Reject
                && let Some(child) = step(cx, FIRST, node)
            {
                node = child;
                verdict = walker.verdict(cx, node)?;
                if verdict == Verdict::Accept {
                    return found(cx, walker, Some(node));
                }
            }
            let mut around = Some(node);
            let next = loop {
                let Some(current) = around.filter(|n| *n != walker.root) else { return Ok(Value::Null) };
                if let Some(next) = step(cx, NEXT, current) {
                    break next;
                }
                around = step(cx, PARENT, current);
            };
            node = next;
            verdict = walker.verdict(cx, node)?;
            if verdict == Verdict::Accept {
                return found(cx, walker, Some(node));
            }
        }
    }),
]);

/// <https://dom.spec.whatwg.org/#concept-traverse-children>
fn children(cx: &mut Cx, first: Step, next: Step) -> JsResult {
    let walker = &cx.state::<Walker>()?.0;
    let mut node = step(cx, first, walker.current.get());
    while let Some(mut current) = node {
        match walker.verdict(cx, current)? {
            Verdict::Accept => return found(cx, walker, Some(current)),
            Verdict::Skip => {
                if let Some(child) = step(cx, first, current) {
                    node = Some(child);
                    continue;
                }
            }
            Verdict::Reject => {}
        }
        loop {
            if let Some(sibling) = step(cx, next, current) {
                node = Some(sibling);
                break;
            }
            match step(cx, PARENT, current) {
                Some(parent) if parent != walker.root && parent != walker.current.get() => current = parent,
                _ => return Ok(Value::Null),
            }
        }
    }
    Ok(Value::Null)
}

/// <https://dom.spec.whatwg.org/#concept-traverse-siblings>
fn siblings(cx: &mut Cx, first: Step, next: Step) -> JsResult {
    let walker = &cx.state::<Walker>()?.0;
    let mut node = walker.current.get();
    if node == walker.root {
        return Ok(Value::Null);
    }
    loop {
        let mut sibling = step(cx, next, node);
        while let Some(current) = sibling {
            node = current;
            let verdict = walker.verdict(cx, node)?;
            if verdict == Verdict::Accept {
                return found(cx, walker, Some(node));
            }
            sibling = step(cx, first, node).filter(|_| verdict != Verdict::Reject);
            if sibling.is_none() {
                sibling = step(cx, next, node);
            }
        }
        match step(cx, PARENT, node) {
            Some(parent) if parent != walker.root => node = parent,
            _ => return Ok(Value::Null),
        }
        if walker.verdict(cx, node)? == Verdict::Accept {
            return Ok(Value::Null);
        }
    }
}

pub const NODE_ITERATOR: Interface = interface("NodeIterator").members(&[
    Get("root", |cx| {
        let root = cx.state::<Iterator>()?.0.root;
        cx.wrap(root)
    }),
    Get("referenceNode", |cx| {
        let node = cx.state::<Iterator>()?.0.current.get();
        cx.wrap(node)
    }),
    Get("pointerBeforeReferenceNode", |cx| Ok(cx.state::<Iterator>()?.0.before.get().into())),
    Get("whatToShow", |cx| Ok(f64::from(cx.state::<Iterator>()?.0.show).into())),
    Get("filter", |cx| Ok(cx.state::<Iterator>()?.0.filter)),
    Method("nextNode", 0, |cx| go(cx, true)),
    Method("previousNode", 0, |cx| go(cx, false)),
    Method("detach", 0, |_| Ok(Value::Undefined)),
]);

/// <https://dom.spec.whatwg.org/#concept-nodeiterator-traverse>
fn go(cx: &mut Cx, forward: bool) -> JsResult {
    let iterator = cx.state::<Iterator>()?.0.clone();
    let (mut node, mut before) = (iterator.current.get(), iterator.before.get());
    loop {
        if before == forward {
            before = !forward;
        } else {
            let next = {
                let document = cx.world.document.borrow();
                if forward {
                    document
                        .next_in_tree(node)
                        .filter(|n| document.is_inclusive_descendant(*n, iterator.root))
                } else if node == iterator.root {
                    None
                } else {
                    previous_in_tree(&document, node)
                }
            };
            let Some(next) = next else { return Ok(Value::Null) };
            node = next;
        }
        if iterator.verdict(cx, node)? == Verdict::Accept {
            break;
        }
    }
    iterator.current.set(node);
    iterator.before.set(before);
    cx.wrap(node)
}

fn previous_in_tree(document: &spook_dom::Document, node: NodeId) -> Option<NodeId> {
    match document.previous_sibling(node) {
        Some(sibling) => std::iter::successors(Some(sibling), |n| document.last_child(*n)).last(),
        None => document.parent(node),
    }
}

/// Moves iterators away from a node that is about to go:
/// <https://dom.spec.whatwg.org/#nodeiterator-pre-removing-steps>
pub fn removing(cx: &mut Cx, node: NodeId) {
    if cx.world.iterators_over.borrow().is_empty() {
        return;
    }
    let iterators: Vec<Rc<Traversal>> =
        cx.world.iterators_over.borrow().iter().filter_map(std::rc::Weak::upgrade).collect();
    let document = cx.world.document.borrow();
    for iterator in iterators {
        if document.is_inclusive_descendant(iterator.root, node)
            || !document.is_inclusive_descendant(iterator.current.get(), node)
        {
            continue;
        }
        if iterator.before.get() {
            let next = document.next_outside(node);
            if let Some(next) = next.filter(|n| document.is_inclusive_descendant(*n, iterator.root)) {
                iterator.current.set(next);
                continue;
            }
            iterator.before.set(false);
        }
        if let Some(previous) = previous_in_tree(&document, node) {
            iterator.current.set(previous);
        }
    }
}

pub fn create_tree_walker(cx: &mut Cx) -> JsResult {
    let state = Walker(Traversal::new(cx)?);
    cx.create("TreeWalker", state)
}

pub fn create_node_iterator(cx: &mut Cx) -> JsResult {
    let state = Rc::new(Traversal::new(cx)?);
    cx.world.iterators_over.borrow_mut().push(Rc::downgrade(&state));
    cx.create("NodeIterator", Iterator(state))
}
