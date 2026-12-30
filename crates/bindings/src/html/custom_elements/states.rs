//! <https://html.spec.whatwg.org/multipage/custom-elements.html#customstateset>

use super::Internals;
use crate::webidl::Member::{Get, Method, OrderedSet};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{CustomStates, Document, NodeId};
use spook_js::{JsResult, JsString, Tracer, Value};
use std::cell::Cell;
use std::sync::Arc;

struct States {
    owner: Value,
    node: NodeId,
    next: Cell<usize>,
}

impl State for States {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
    }
}

pub(super) fn get(cx: &mut Cx) -> JsResult {
    cx.cached("states", |cx| {
        let owner = cx.state::<Internals>()?.owner;
        let node = super::internals_target(cx)?;
        cx.create("CustomStateSet", States { owner, node, next: Cell::new(0) })
    })
}

impl States {
    fn names<'a>(&self, tree: &'a Document) -> Option<&'a CustomStates> {
        tree.element(self.node)?.extra.as_ref()?.custom_states.as_deref()
    }

    fn has(&self, tree: &Document, name: &[u16]) -> bool {
        self.names(tree).is_some_and(|names| names.contains_key(name))
    }

    fn change(&self, cx: &Cx, name: Vec<u16>, add: bool) -> bool {
        let mut tree = cx.world.document.borrow_mut();
        // An idempotent operation must not invalidate layout or advance an
        // iterator. Perform DOMString conversions before borrowing the tree.
        if self.has(&tree, &name) == add {
            return false;
        }
        let Some(element) = tree.element_mut(self.node) else { return false };
        let states = &mut element.extra_mut().custom_states;
        let names = Arc::make_mut(states.get_or_insert_default());
        if add {
            let order = self.next.get();
            names.insert(name.into_boxed_slice(), order);
            self.next.set(order + 1);
        } else {
            names.shift_remove(name.as_slice());
            if names.is_empty() {
                *states = None;
            }
        }
        true
    }
}

pub const CUSTOM_STATE_SET: Interface = interface("CustomStateSet").members(&[
    Get("size", |cx| {
        let states = cx.state::<States>()?;
        Ok(states.names(&cx.world.document.borrow()).map_or(0, CustomStates::len).into())
    }),
    Method("has", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?.to_units();
        let states = cx.state::<States>()?;
        Ok(states.has(&cx.world.document.borrow(), &name).into())
    }),
    Method("add", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?.to_units();
        cx.state::<States>()?.change(cx, name, true);
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?.to_units();
        Ok(cx.state::<States>()?.change(cx, name, false).into())
    }),
    Method("clear", 0, |cx| {
        let states = cx.state::<States>()?;
        let mut tree = cx.world.document.borrow_mut();
        if states.names(&tree).is_some()
            && let Some(element) = tree.element_mut(states.node)
        {
            element.extra_mut().custom_states = None;
        }
        Ok(Value::Undefined)
    }),
    OrderedSet(|cx, at| {
        let states = cx.state::<States>()?;
        let tree = cx.world.document.borrow();
        let Some(names) = states.names(&tree) else { return Ok(None) };
        let index = names.partition_point(|_, order| *order < *at);
        let Some((name, order)) = names.get_index(index) else { return Ok(None) };
        *at = order + 1;
        let value = cx.vm.new_js_string(JsString::from_units(name));
        Ok(Some((value, value)))
    }),
]);
