//! <https://dom.spec.whatwg.org/#interface-attr>
//!
//! Elements hold their attributes as plain data. Only one that a script asks
//! for as an object becomes a node, and it stays the same one from then on.

use super::mutation;
use crate::html::trusted_types::{self, Given};
use crate::webidl::Member::{ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, interface, world_of};
use spook_dom::{Attribute, Document, Namespace, NodeData, NodeId};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Value, Vm};
use std::rc::Rc;

pub const ATTR: Interface = interface("Attr").extends("Node").members(&[
    Get("namespaceURI", |cx| {
        let attribute = this(cx)?;
        cx.nullable(attribute.namespace.as_deref())
    }),
    Get("prefix", |cx| {
        let attribute = this(cx)?;
        cx.nullable(attribute.prefix())
    }),
    Get("localName", |cx| {
        let attribute = this(cx)?;
        cx.new_string(attribute.local_name())
    }),
    Get("name", |cx| {
        let attribute = this(cx)?;
        cx.new_string(&attribute.name)
    }),
    Attr(
        "value",
        |cx| {
            let node = cx.this_node()?;
            let value = value(cx, node).unwrap_or_default();
            cx.new_string(&value)
        },
        |cx| {
            let node = cx.this_node()?;
            let value = trusted_types::given(cx, cx.arg(0))?;
            set_value(cx, node, value)?;
            Ok(Value::Undefined)
        },
    ),
    Get("ownerElement", |cx| {
        let node = cx.this_node()?;
        let owner = owner(cx, node);
        cx.wrap_opt(owner)
    }),
    Get("specified", |_| Ok(Value::TRUE)),
]);

pub const NAMED_NODE_MAP: Interface = interface("NamedNodeMap").class(|| Rc::new(Map)).members(&[
    Get("length", |cx| Ok((element_attributes(cx)?.len() as f64).into())),
    Method("item", 1, |cx| {
        let index = cx.ulong(0)? as usize;
        let element = map_element(cx)?;
        let attribute = element_attributes(cx)?.into_iter().nth(index);
        attribute.map_or(Ok(Value::Null), |a| node_for(cx, element, &a))
    }),
    Method("getNamedItem", 1, |cx| {
        let (element, name) = (map_element(cx)?, cx.string(0)?);
        get(cx, element, &name)
    }),
    Method("getNamedItemNS", 2, |cx| {
        let (element, namespace, local) = (map_element(cx)?, cx.nullable_string(0)?, cx.string(1)?);
        get_ns(cx, element, namespace, &local)
    }),
    Method("setNamedItem", 1, |cx| {
        let element = map_element(cx)?;
        set(cx, element)
    }),
    Method("setNamedItemNS", 1, |cx| {
        let element = map_element(cx)?;
        set(cx, element)
    }),
    Method("removeNamedItem", 1, |cx| {
        let (element, name) = (map_element(cx)?, cx.string(0)?);
        let node = get(cx, element, &name)?;
        remove(cx, element, node)
    }),
    Method("removeNamedItemNS", 2, |cx| {
        let (element, namespace, local) = (map_element(cx)?, cx.nullable_string(0)?, cx.string(1)?);
        let node = get_ns(cx, element, namespace, &local)?;
        remove(cx, element, node)
    }),
    ArrayLike,
]);

fn this(cx: &mut Cx) -> JsResult<Attribute> {
    let node = cx.this_node()?;
    Ok(attribute_of(cx, node))
}

fn attribute_of(cx: &Cx, node: NodeId) -> Attribute {
    match cx.world.document.borrow().data(node) {
        Some(NodeData::Attribute { attribute, .. }) => attribute.clone(),
        _ => Attribute::default(),
    }
}

pub fn owner(cx: &Cx, node: NodeId) -> Option<NodeId> {
    match cx.world.document.borrow().data(node) {
        Some(NodeData::Attribute { owner, .. }) => *owner,
        _ => None,
    }
}

/// The value of an attribute node, or `None` for other nodes.
pub fn value(cx: &Cx, node: NodeId) -> Option<String> {
    let document = cx.world.document.borrow();
    let Some(NodeData::Attribute { owner, attribute }) = document.data(node) else { return None };
    match owner {
        Some(owner) => {
            mutation::attribute(cx, *owner, attribute.namespace.as_deref(), attribute.local_name())
        }
        None => Some(attribute.value.clone()),
    }
}

pub fn set_value(cx: &mut Cx, node: NodeId, value: Given) -> JsResult<()> {
    let value = match owner(cx, node) {
        Some(owner) => {
            let attribute = attribute_of(cx, node);
            let (space, name) = (attribute.namespace.as_deref(), attribute.local_name());
            trusted_types::attribute(cx, owner, space, name, value)?
        }
        None => value.text,
    };
    let attached = {
        let mut document = cx.world.document.borrow_mut();
        let Some(NodeData::Attribute { owner, attribute }) = document.data_mut(node) else { return Ok(()) };
        attribute.value = value;
        owner.map(|owner| (owner, attribute.clone()))
    };
    if let Some((owner, attribute)) = attached {
        mutation::set_attribute(cx, owner, attribute);
    }
    Ok(())
}

fn is_same(document: &spook_dom::Document, node: NodeId, namespace: Option<&str>, local: &str) -> bool {
    matches!(document.data(node), Some(NodeData::Attribute { attribute, .. })
        if attribute.namespace.as_deref() == namespace && attribute.local_name() == local)
}

fn known(cx: &Cx, element: NodeId, namespace: Option<&str>, local: &str) -> Option<NodeId> {
    let document = cx.world.document.borrow();
    let nodes = &document.element(element)?.extra.as_ref()?.attribute_nodes;
    nodes.iter().copied().find(|n| is_same(&document, *n, namespace, local))
}

/// The node for an attribute that an element has.
pub fn node_for(cx: &mut Cx, element: NodeId, attribute: &Attribute) -> JsResult {
    let node = known_or_new(cx, element, attribute);
    cx.wrap(node)
}

fn known_or_new(cx: &mut Cx, element: NodeId, attribute: &Attribute) -> NodeId {
    match known(cx, element, attribute.namespace.as_deref(), attribute.local_name()) {
        Some(node) => node,
        None => {
            let data = NodeData::Attribute { owner: Some(element), attribute: attribute.clone() };
            let node = mutation::create_in(cx, element, data);
            if let Some(element) = cx.world.document.borrow_mut().element_mut(element) {
                element.extra_mut().attribute_nodes.push(node);
            }
            node
        }
    }
}

/// Notes which realm an element and its attributes are from, before a document of
/// another one takes them.
pub fn leave_home(cx: &mut Cx, node: NodeId) {
    cx.world.leave_home(node);
    let attributes = cx.world.document.borrow().element(node).map(|element| element.attributes.clone());
    for attribute in attributes.into_iter().flatten() {
        let attribute = known_or_new(cx, node, &attribute);
        cx.world.leave_home(attribute);
    }
}

/// Lets go of the node for an attribute that is about to be removed.
pub fn release(cx: &mut Cx, element: NodeId, namespace: Option<&str>, local: &str) {
    let Some(node) = known(cx, element, namespace, local) else { return };
    let last = value(cx, node).unwrap_or_default();
    let mut document = cx.world.document.borrow_mut();
    if let Some(NodeData::Attribute { owner, attribute }) = document.data_mut(node) {
        *owner = None;
        attribute.value = last;
    }
    if let Some(element) = document.element_mut(element) {
        element.extra_mut().attribute_nodes.retain(|n| *n != node);
    }
}

/// An element's attribute by its qualified name.
pub fn find(cx: &Cx, element: NodeId, name: &str) -> Option<Attribute> {
    find_in(&cx.world.document.borrow(), element, name).cloned()
}

/// The same without a copy.
pub fn find_in<'a>(document: &'a Document, element: NodeId, name: &str) -> Option<&'a Attribute> {
    let target = document.element(element)?;
    let is_upper = name.bytes().any(|byte| byte.is_ascii_uppercase());
    let is_html = || target.namespace == Namespace::Html && !document.kind(element).xml;
    if is_upper && is_html() {
        let lower = name.to_ascii_lowercase();
        return target.attributes.iter().find(|a| a.name == lower);
    }
    target.attributes.iter().find(|a| a.name == name)
}

pub fn get(cx: &mut Cx, element: NodeId, name: &str) -> JsResult {
    find(cx, element, name).map_or(Ok(Value::Null), |a| node_for(cx, element, &a))
}

pub fn get_ns(cx: &mut Cx, element: NodeId, namespace: Option<String>, local: &str) -> JsResult {
    let namespace = namespace.filter(|n| !n.is_empty());
    let found = {
        let document = cx.world.document.borrow();
        let attributes = document.element(element).map(|e| e.attributes.as_slice()).unwrap_or_default();
        attributes
            .iter()
            .find(|a| a.namespace.as_deref() == namespace.as_deref() && a.local_name() == local)
            .cloned()
    };
    found.map_or(Ok(Value::Null), |a| node_for(cx, element, &a))
}

/// <https://dom.spec.whatwg.org/#concept-element-attributes-set>
pub fn set(cx: &mut Cx, element: NodeId) -> JsResult {
    let node = cx.node(0)?;
    if !matches!(cx.world.document.borrow().data(node), Some(NodeData::Attribute { .. })) {
        return cx.type_error("The argument is not an Attr");
    }
    let mut attribute = attribute_of(cx, node);
    let given = value(cx, node).unwrap_or_default().into();
    let (space, name) = (attribute.namespace.as_deref(), attribute.local_name());
    // The default policy may run here, and do anything.
    let value = trusted_types::attribute(cx, element, space, name, given)?;
    let owner = owner(cx, node);
    if owner.is_some_and(|owner| owner != element) {
        return cx.throw("InUseAttributeError", "The attribute belongs to another element");
    }
    let namespace = attribute.namespace.as_deref();
    let old = get_ns(cx, element, namespace.map(str::to_owned), attribute.local_name())?;
    if cx.node_of(old) == Some(node) {
        return Ok(old);
    }
    release(cx, element, namespace, attribute.local_name());
    attribute.value = value;
    if let Some(NodeData::Attribute { owner, attribute: known }) =
        cx.world.document.borrow_mut().data_mut(node)
    {
        *owner = Some(element);
        known.value.clone_from(&attribute.value);
    }
    if let Some(target) = cx.world.document.borrow_mut().element_mut(element) {
        target.extra_mut().attribute_nodes.push(node);
        // Replacing takes the new name, prefix included.
        if let Some(known) = target
            .attributes
            .iter_mut()
            .find(|a| a.namespace == attribute.namespace && a.local_name() == attribute.local_name())
        {
            known.name.clone_from(&attribute.name);
        }
    }
    mutation::adopt(cx, node, element);
    mutation::set_attribute(cx, element, attribute);
    Ok(old)
}

pub fn remove(cx: &mut Cx, element: NodeId, value: Value) -> JsResult {
    let node = cx.node_of(value).filter(|node| owner(cx, *node) == Some(element));
    let data = node.and_then(|node| cx.world.document.borrow().data(node).cloned());
    let Some(NodeData::Attribute { attribute, .. }) = data else {
        return cx.throw("NotFoundError", "The element does not have this attribute");
    };
    mutation::remove_attribute(cx, element, attribute.namespace.as_deref(), attribute.local_name());
    Ok(value)
}

// `element.attributes`

pub fn map(cx: &mut Cx) -> JsResult {
    let element = cx.this;
    cx.create("NamedNodeMap", super::collection::Owner(element))
}

fn map_element(cx: &mut Cx) -> JsResult<NodeId> {
    let owner = cx.state::<super::collection::Owner>()?.0;
    match cx.node_of(owner) {
        Some(node) => Ok(node),
        None => cx.type_error("Illegal invocation"),
    }
}

fn element_attributes(cx: &mut Cx) -> JsResult<Vec<Attribute>> {
    let element = map_element(cx)?;
    let document = cx.world.document.borrow();
    Ok(document.element(element).map(|e| e.attributes.clone()).unwrap_or_default())
}

struct Map;

impl HostClass for Map {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        let element = map_element(&mut cx)?;
        let flags = Flags::CONFIGURABLE;
        if let PropertyKey::Index(index) = key {
            let attribute = element_attributes(&mut cx)?.into_iter().nth(index as usize);
            let node = attribute.map(|a| node_for(&mut cx, element, &a)).transpose()?;
            return Ok(node.map(|node| (node, flags.with(Flags::ENUMERABLE, true))));
        }
        if cx.vm.is_symbol(key) || super::collection::is_inherited(cx.vm, object, key) {
            return Ok(None);
        }
        let name = cx.vm.key_name(key).to_string();
        Ok(Some(get(&mut cx, element, &name)?).filter(|v| *v != Value::Null).map(|v| (v, flags)))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(world) = world_of(vm) else { return Ok(Vec::new()) };
        let mut cx = Cx::new(vm, &world);
        cx.this = object.into();
        let attributes = element_attributes(&mut cx)?;
        let mut keys: Vec<PropertyKey> = (0..attributes.len() as u32).map(PropertyKey::Index).collect();
        for attribute in attributes {
            let key = cx.vm.key(&attribute.name);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        Ok(keys)
    }
}
