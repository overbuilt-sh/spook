//! `document.name` for elements:
//! <https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem>
//!
//! Old pages send their forms like this. The standard lets such names win over
//! everything that documents have themselves, but nearly nobody means that, and
//! every `document.body` would have to look for elements first. So here they
//! only answer for what is not there otherwise.

use super::collection::{context, is_inherited, live};
use crate::webidl::Cx;
use spook_dom::{Element, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};

pub struct Named;

/// Whether an element answers to its `name`.
fn has_name(element: &Element) -> bool {
    ["embed", "form", "iframe", "img", "object"].iter().any(|name| element.is_html(name))
}

/// Whether an element answers to its `id`.
fn has_id(element: &Element) -> bool {
    let is_named = || element.attr("name").is_some_and(|name| !name.is_empty());
    element.is_html("object") || (element.is_html("img") && is_named())
}

fn answers(element: &Element, name: &str) -> bool {
    (element.attr("name") == Some(name) && has_name(element))
        || (element.attr("id") == Some(name) && has_id(element))
}

fn value(cx: &mut Cx, root: NodeId, name: String) -> JsResult<Option<Value>> {
    let (found, is_frame) = {
        let Ok(document) = cx.world.document.try_borrow() else { return Ok(None) };
        let mut found = document.elements_named(root, &name);
        found.retain(|node| document.element(*node).is_some_and(|element| answers(element, &name)));
        let is_frame =
            found.first().and_then(|node| document.element(*node)).is_some_and(|e| e.is_html("iframe"));
        (found, is_frame)
    };
    let value = match found[..] {
        [] => return Ok(None),
        [one] => {
            let element = cx.wrap(one)?;
            if is_frame {
                let document = std::mem::replace(&mut cx.this, element);
                let window = crate::html::navigable::content_window(cx);
                cx.this = document;
                window?
            } else {
                element
            }
        }
        _ => live(cx, "HTMLCollection", root, false, move |document, node| {
            document.element(node).is_some_and(|element| answers(element, &name))
        })?,
    };
    Ok(Some(value))
}

impl HostClass for Named {
    fn only_missing(&self) -> bool {
        true
    }

    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        if vm.is_symbol(key) {
            return Ok(None);
        }
        let name = vm.key_name(key).to_string();
        let Some(mut cx) = context(vm, object).filter(|_| !name.is_empty()) else { return Ok(None) };
        let Some(root) = cx.node_of(object.into()) else { return Ok(None) };
        let Some(value) = value(&mut cx, root, name)? else { return Ok(None) };
        if is_inherited(cx.vm, object, key) {
            return Ok(None);
        }
        Ok(Some((value, Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0))))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(cx) = context(vm, object) else { return Ok(Vec::new()) };
        let Some(root) = cx.node_of(object.into()) else { return Ok(Vec::new()) };
        let names: Vec<String> = {
            let document = cx.world.document.borrow();
            let elements = document.descendants(root).filter_map(|node| document.element(node));
            let names = elements.flat_map(|element| {
                let id = element.attr("id").filter(|_| has_id(element));
                [id, element.attr("name").filter(|_| has_name(element))]
            });
            names.flatten().filter(|name| !name.is_empty()).map(str::to_owned).collect()
        };
        let mut keys = Vec::new();
        for name in names {
            let key = cx.vm.key(&name);
            if !keys.contains(&key) && !is_inherited(cx.vm, object, key) {
                keys.push(key);
            }
        }
        Ok(keys)
    }
}
