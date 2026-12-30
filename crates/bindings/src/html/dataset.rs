//! <https://html.spec.whatwg.org/multipage/dom.html#domstringmap>

use crate::dom::collection::Owner;
use crate::dom::mutation;
use crate::webidl::{Cx, Interface, interface, world_of};
use spook_dom::NodeId;
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use std::rc::Rc;

pub const DOM_STRING_MAP: Interface = interface("DOMStringMap").class(|| Rc::new(Map));

pub fn dataset(cx: &mut Cx) -> JsResult {
    cx.cached("dataset", |cx| {
        let owner = Owner(cx.this);
        cx.create("DOMStringMap", owner)
    })
}

/// `fooBar` for `data-foo-bar`.
fn name_of(attribute: &str) -> Option<String> {
    let rest = attribute.strip_prefix("data-").filter(|r| !r.contains(|c: char| c.is_ascii_uppercase()))?;
    let mut name = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '-' && next.is_ascii_lowercase() => {
                name.push(next.to_ascii_uppercase());
                chars.next();
            }
            _ => name.push(c),
        }
    }
    Some(name)
}

fn attribute_for(name: &str) -> String {
    let mut attribute = "data-".to_owned();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            attribute.push('-');
        }
        attribute.push(c.to_ascii_lowercase());
    }
    attribute
}

struct Map;

/// The element of a map, and the text of a key.
fn open(vm: &mut Vm, object: ObjectId) -> Option<(Cx<'_>, NodeId)> {
    let world = world_of(vm)?;
    let cx = Cx::new(vm, &world);
    let node = cx.node_of(cx.state_of::<Owner>(object.into())?.0)?;
    Some((cx, node))
}

impl HostClass for Map {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        if vm.is_symbol(key) {
            return Ok(None);
        }
        let name = vm.key_name(key).to_string();
        let Some((cx, node)) = open(vm, object) else { return Ok(None) };
        if name.contains('-') && name_of(&attribute_for(&name)).as_deref() != Some(&name) {
            return Ok(None);
        }
        let value = mutation::attr(&cx, node, &attribute_for(&name));
        Ok(value.map(|v| (cx.vm.new_string(&v), Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        if vm.is_symbol(key) {
            return Ok(None);
        }
        let name = vm.key_name(key).to_string();
        let Some((mut cx, node)) = open(vm, object) else { return Ok(None) };
        let bytes = name.as_bytes();
        if bytes.windows(2).any(|pair| pair[0] == b'-' && pair[1].is_ascii_lowercase()) {
            return cx.throw("SyntaxError", "The name has a hyphen before a letter");
        }
        let attribute = attribute_for(&name);
        if !crate::dom::names::is_attribute_name(&attribute) {
            return cx.throw("InvalidCharacterError", "The name is not valid");
        }
        let value = cx.text(value)?;
        super::custom_elements::property_change(&mut cx, |cx| {
            mutation::set_attr(cx, node, &attribute, &value)
        });
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        if self.get(vm, object, key)?.is_none() {
            return Ok(None);
        }
        let name = vm.key_name(key).to_string();
        if let Some((mut cx, node)) = open(vm, object) {
            super::custom_elements::property_change(&mut cx, |cx| {
                mutation::remove_attr(cx, node, &attribute_for(&name))
            });
        }
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, node)) = open(vm, object) else { return Ok(Vec::new()) };
        let names: Vec<String> = {
            let document = cx.world.document.borrow();
            let element = document.element(node);
            element.into_iter().flat_map(|e| &e.attributes).filter_map(|a| name_of(&a.name)).collect()
        };
        Ok(names.iter().map(|name| cx.vm.key(name)).collect())
    }
}
