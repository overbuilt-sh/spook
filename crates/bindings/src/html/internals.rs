//! What custom elements say about themselves:
//! <https://html.spec.whatwg.org/multipage/custom-elements.html#the-elementinternals-interface>

use super::form_data::{Entries, Entry, FormData};
use super::{custom_elements, forms, validity};
use crate::dom::aria::ARIA;
use crate::dom::collection;
use crate::fetch::blob::Blob;
use crate::webidl::Member::{Get, Method, SetLike};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_dom::forms::{is_candidate, message};
use spook_js::{JsResult, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Internals {
    pub element: Value,
    value: RefCell<Option<Sent>>,
    /// What the message about a flaw goes next to.
    anchor: Cell<Option<NodeId>>,
}

/// What an element adds to its form.
#[derive(Clone)]
enum Sent {
    /// Under the name of the element.
    One(Entry),
    All(Entries),
}

impl State for Internals {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
        let value = self.value.borrow();
        let entries: Vec<&Entry> = match &*value {
            Some(Sent::One(entry)) => vec![entry],
            Some(Sent::All(entries)) => entries.iter().map(|(_, entry)| entry).collect(),
            None => Vec::new(),
        };
        for entry in entries {
            if let Entry::File(file) = entry {
                tracer.value(*file);
            }
        }
    }
}

fn internals_of(cx: &mut Cx, node: NodeId) -> Option<Rc<Internals>> {
    let object = cx.world.wrapper(node)?;
    let platform = cx.world.platform(cx.vm, object.into())?;
    let own = platform.cache.borrow().iter().find(|(name, _)| *name == "internals").map(|(_, v)| *v)?;
    cx.state_of::<Internals>(own)
}

pub fn anchor_of(cx: &mut Cx, node: NodeId) -> Option<NodeId> {
    let anchor = internals_of(cx, node)?.anchor.get()?;
    cx.world.document.borrow().is_connected(anchor).then_some(anchor)
}

/// What a custom element adds to its form.
pub fn entries_of(cx: &mut Cx, node: NodeId, name: &str) -> Entries {
    let value = internals_of(cx, node).and_then(|internals| internals.value.borrow().clone());
    match value {
        Some(Sent::One(entry)) if !name.is_empty() => vec![(name.to_owned(), entry)],
        Some(Sent::All(entries)) => entries,
        _ => Vec::new(),
    }
}

/// The element of these internals, if it takes part in forms.
fn control(cx: &mut Cx) -> JsResult<NodeId> {
    let element = cx.state::<Internals>()?.element;
    let node = cx.node_of(element);
    let is_control =
        |n: &NodeId| cx.world.document.borrow().element(*n).is_some_and(spook_dom::Element::is_in_forms);
    match node.filter(is_control) {
        Some(node) => Ok(node),
        None => cx.throw("NotSupportedError", "This element does not take part in forms"),
    }
}

pub const INTERNALS: Interface = interface("ElementInternals").mixins(&[ARIA]).members(&[
    Get("shadowRoot", |cx| {
        let element = cx.state::<Internals>()?.element;
        let root = cx.node_of(element).and_then(|n| {
            let document = cx.world.document.borrow();
            document.shadow_root(n)
        });
        cx.wrap_opt(root)
    }),
    Method("setFormValue", 1, |cx| {
        control(cx)?;
        let value = cx.arg(0);
        let sent = if matches!(value, Value::Null | Value::Undefined) {
            None
        } else if let Some(data) = cx.state_of::<FormData>(value) {
            Some(Sent::All(data.0.borrow().clone()))
        } else if cx.state_of::<Blob>(value).is_some_and(|blob| blob.name.is_some()) {
            Some(Sent::One(Entry::File(value)))
        } else {
            Some(Sent::One(Entry::Text(cx.string(0)?)))
        };
        cx.state::<Internals>()?.value.replace(sent);
        Ok(Value::Undefined)
    }),
    Get("form", |cx| {
        let node = control(cx)?;
        let form = forms::owner(&cx.world.document.borrow(), node);
        cx.wrap_opt(form)
    }),
    Method("setValidity", 0, |cx| {
        let node = control(cx)?;
        let flaws = validity::read_flags(cx, 0)?;
        let text = cx.string_or(1, "")?;
        if !flaws.is_empty() && text.is_empty() {
            return cx.type_error("Something that is wrong needs a message");
        }
        let anchor = if cx.has(2) { Some(cx.node(2)?) } else { None };
        if let Some(anchor) = anchor {
            let (is_html, is_inside) = {
                let document = cx.world.document.borrow();
                let is_html = |e: &spook_dom::Element| e.namespace == spook_dom::Namespace::Html;
                (
                    document.element(anchor).is_some_and(is_html),
                    document.is_shadow_including_ancestor(node, anchor),
                )
            };
            if !is_html {
                return cx.type_error("The place for the message is not an HTML element");
            }
            if !is_inside && anchor != node {
                return cx.throw("NotFoundError", "The place for the message is outside of the element");
            }
        }
        cx.state::<Internals>()?.anchor.set(anchor);
        let text = if flaws.is_empty() { String::new() } else { text };
        validity::complain(cx, node, flaws, text);
        Ok(Value::Undefined)
    }),
    Get("willValidate", |cx| {
        let node = control(cx)?;
        Ok(is_candidate(&cx.world.document.borrow(), node).into())
    }),
    Get("validity", |cx| {
        control(cx)?;
        let element = cx.state::<Internals>()?.element;
        validity::state_of(cx, element)
    }),
    Get("validationMessage", |cx| {
        let node = control(cx)?;
        let message = message(&cx.world.document.borrow(), node);
        cx.new_string(&message)
    }),
    Method("checkValidity", 0, |cx| {
        let node = control(cx)?;
        validity::check_one(cx, node, false)
    }),
    Method("reportValidity", 0, |cx| {
        let node = control(cx)?;
        validity::check_one(cx, node, true)
    }),
    Get("labels", |cx| {
        let node = control(cx)?;
        cx.cached("labels", |cx| forms::labels_of(cx, node))
    }),
    Get("states", |cx| {
        let element = cx.state::<Internals>()?.element;
        cx.cached("states", |cx| cx.create("CustomStateSet", collection::Owner(element)))
    }),
]);

fn states(cx: &mut Cx) -> JsResult<(Option<NodeId>, Vec<String>)> {
    let element = cx.state::<collection::Owner>()?.0;
    let node = cx.node_of(element);
    let document = cx.world.document.borrow();
    let extra = node.and_then(|node| document.element(node)?.extra.as_deref());
    Ok((node, extra.map(|extra| extra.states.clone()).unwrap_or_default()))
}

fn change_states(cx: &mut Cx, change: impl FnOnce(&mut Vec<String>)) -> JsResult<bool> {
    let (node, before) = states(cx)?;
    let mut new = before.clone();
    change(&mut new);
    if new == before {
        return Ok(false);
    }
    let mut document = cx.world.document.borrow_mut();
    if let Some(element) = node.and_then(|node| document.element_mut(node)) {
        element.extra_mut().states = new;
    }
    Ok(true)
}

pub const STATES: Interface = interface("CustomStateSet").members(&[
    Get("size", |cx| Ok((states(cx)?.1.len() as f64).into())),
    Method("has", 1, |cx| {
        let name = cx.string(0)?;
        Ok(states(cx)?.1.contains(&name).into())
    }),
    Method("add", 1, |cx| {
        let name = cx.string(0)?;
        change_states(cx, |all| {
            if !all.contains(&name) {
                all.push(name);
            }
        })?;
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let name = cx.string(0)?;
        Ok(change_states(cx, |all| all.retain(|known| *known != name))?.into())
    }),
    Method("clear", 0, |cx| {
        change_states(cx, Vec::clear)?;
        Ok(Value::Undefined)
    }),
    SetLike(|cx| {
        let names = states(cx)?.1;
        Ok(names.iter().map(|name| cx.vm.new_string(name)).map(|name| (name, name)).collect())
    }),
]);

/// `element.attachInternals()`
pub fn attach(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if !custom_elements::is_defined(cx, node) || custom_elements::disables(cx, node, "internals") {
        return cx.throw("NotSupportedError", "This element cannot have internals");
    }
    let platform = cx.platform();
    if platform.is_some_and(|p| p.cache.borrow().iter().any(|(name, _)| *name == "internals")) {
        return cx.throw("NotSupportedError", "The internals are attached already");
    }
    cx.cached("internals", |cx| {
        let internals = Internals { element: cx.this, value: RefCell::default(), anchor: Cell::default() };
        cx.create("ElementInternals", internals)
    })
}
