//! <https://dom.spec.whatwg.org/#interface-node>

use super::mutation;
use crate::webidl::Member::{Attr, Const, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{Attribute, Document, Namespace, NodeData, NodeId};
use spook_js::{JsResult, Value};
use std::cmp::Ordering;

pub const NODE: Interface = interface("Node").extends("EventTarget").members(&[
    Const("ELEMENT_NODE", 1.0),
    Const("ATTRIBUTE_NODE", 2.0),
    Const("TEXT_NODE", 3.0),
    Const("CDATA_SECTION_NODE", 4.0),
    Const("ENTITY_REFERENCE_NODE", 5.0),
    Const("ENTITY_NODE", 6.0),
    Const("PROCESSING_INSTRUCTION_NODE", 7.0),
    Const("COMMENT_NODE", 8.0),
    Const("DOCUMENT_NODE", 9.0),
    Const("DOCUMENT_TYPE_NODE", 10.0),
    Const("DOCUMENT_FRAGMENT_NODE", 11.0),
    Const("NOTATION_NODE", 12.0),
    Const("DOCUMENT_POSITION_DISCONNECTED", 1.0),
    Const("DOCUMENT_POSITION_PRECEDING", 2.0),
    Const("DOCUMENT_POSITION_FOLLOWING", 4.0),
    Const("DOCUMENT_POSITION_CONTAINS", 8.0),
    Const("DOCUMENT_POSITION_CONTAINED_BY", 16.0),
    Const("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32.0),
    Get("nodeType", |cx| {
        let node = cx.this_node()?;
        Ok(f64::from(node_type(cx.world.document.borrow().data(node))).into())
    }),
    Get("nodeName", |cx| {
        let node = cx.this_node()?;
        let name = node_name(&cx.world.document.borrow(), node);
        cx.new_string(&name)
    }),
    Get("baseURI", |cx| {
        let node = cx.this_node()?;
        let base = cx.world.base_url(node);
        cx.new_string(base.as_str())
    }),
    Get("isConnected", |cx| {
        let node = cx.this_node()?;
        Ok(cx.world.document.borrow().is_connected(node).into())
    }),
    Get("ownerDocument", |cx| {
        let node = cx.this_node()?;
        let owner = cx.world.document.borrow().owner(node);
        cx.wrap_opt(Some(owner).filter(|owner| *owner != node))
    }),
    Method("getRootNode", 0, |cx| {
        let node = cx.this_node()?;
        let options = cx.dict(0)?;
        let composed = cx.member_bool(options, "composed")?;
        let document = cx.world.document.borrow();
        let root = if composed { document.shadow_including_root(node) } else { document.root_of(node) };
        drop(document);
        cx.wrap(root)
    }),
    Get("parentNode", |cx| {
        let node = cx.this_node()?;
        let parent = cx.world.document.borrow().parent(node);
        cx.wrap_opt(parent)
    }),
    Get("parentElement", |cx| {
        let node = cx.this_node()?;
        let parent = cx.world.document.borrow().parent_element(node);
        cx.wrap_opt(parent)
    }),
    Method("hasChildNodes", 0, |cx| {
        let node = cx.this_node()?;
        Ok(cx.world.document.borrow().first_child(node).is_some().into())
    }),
    Get("childNodes", |cx| cx.cached("childNodes", super::collection::child_nodes)),
    Get("firstChild", |cx| {
        let node = cx.this_node()?;
        let child = cx.world.document.borrow().first_child(node);
        cx.wrap_opt(child)
    }),
    Get("lastChild", |cx| {
        let node = cx.this_node()?;
        let child = cx.world.document.borrow().last_child(node);
        cx.wrap_opt(child)
    }),
    Get("previousSibling", |cx| {
        let node = cx.this_node()?;
        let sibling = cx.world.document.borrow().previous_sibling(node);
        cx.wrap_opt(sibling)
    }),
    Get("nextSibling", |cx| {
        let node = cx.this_node()?;
        let sibling = cx.world.document.borrow().next_sibling(node);
        cx.wrap_opt(sibling)
    }),
    Attr("nodeValue", node_value, |cx| {
        let node = cx.this_node()?;
        let value = cx.nullable_string(0)?.unwrap_or_default();
        set_node_value(cx, node, &value)
    }),
    Attr("textContent", text_content, set_text_content),
    Method("normalize", 0, normalize),
    Method("cloneNode", 0, |cx| {
        let node = cx.this_node()?;
        if matches!(cx.world.document.borrow().data(node), Some(NodeData::ShadowRoot { .. })) {
            return cx.throw("NotSupportedError", "Shadow roots cannot be copied");
        }
        let deep = cx.bool(0);
        let copy = mutation::clone(cx, node, node, deep);
        cx.wrap_opt(copy)
    }),
    Method("isEqualNode", 1, |cx| {
        let (node, other) = (cx.this_node()?, cx.nullable_node(0)?);
        let document = cx.world.document.borrow();
        Ok(other.is_some_and(|other| is_equal(&document, node, other)).into())
    }),
    Method("isSameNode", 1, |cx| {
        let (node, other) = (cx.this_node()?, cx.nullable_node(0)?);
        Ok((other == Some(node)).into())
    }),
    Method("compareDocumentPosition", 1, |cx| {
        let (node, other) = (cx.this_node()?, cx.node(0)?);
        let document = cx.world.document.borrow();
        let around = |n: NodeId| match document.data(n) {
            Some(NodeData::Attribute { owner, .. }) => *owner,
            _ => Some(n),
        };
        let position = if node == other {
            0
        } else {
            match (around(other), around(node)) {
                (Some(a), Some(b)) if a == b && a != other && b != node => {
                    let place = |n| document.attached(a).position(|x| x == n);
                    32 + if place(other) < place(node) { 2 } else { 4 }
                }
                (Some(a), Some(b)) if document.root_of(a) == document.root_of(b) => {
                    if document.is_inclusive_descendant(b, a) && (a == other) {
                        8 + 2
                    } else if document.is_inclusive_descendant(a, b) && (b == node) {
                        16 + 4
                    } else if document.compare(a, b) == Ordering::Less {
                        2
                    } else {
                        4
                    }
                }
                _ => 1 + 32 + if other < node { 2 } else { 4 },
            }
        };
        Ok(f64::from(position).into())
    }),
    Method("contains", 1, |cx| {
        let (node, other) = (cx.this_node()?, cx.nullable_node(0)?);
        let document = cx.world.document.borrow();
        Ok(other.is_some_and(|other| document.is_inclusive_descendant(other, node)).into())
    }),
    Method("lookupPrefix", 1, |cx| {
        let node = cx.this_node()?;
        let namespace = cx.nullable_string(0)?.filter(|n| !n.is_empty());
        let prefix = namespace.and_then(|n| {
            let document = cx.world.document.borrow();
            locate_prefix(&document, namespace_scope(&document, node)?, &n)
        });
        cx.nullable(prefix.as_deref())
    }),
    Method("lookupNamespaceURI", 1, |cx| {
        let node = cx.this_node()?;
        let prefix = cx.nullable_string(0)?.filter(|p| !p.is_empty());
        let found = {
            let document = cx.world.document.borrow();
            namespace_scope(&document, node).and_then(|n| locate_namespace(&document, n, prefix.as_deref()))
        };
        cx.nullable(found.as_deref())
    }),
    Method("isDefaultNamespace", 1, |cx| {
        let node = cx.this_node()?;
        let wanted = cx.nullable_string(0)?.filter(|n| !n.is_empty());
        let document = cx.world.document.borrow();
        let found = namespace_scope(&document, node).and_then(|n| locate_namespace(&document, n, None));
        Ok((found == wanted).into())
    }),
    Method("insertBefore", 2, |cx| {
        let (parent, node, before) = (cx.this_node()?, cx.node(0)?, cx.nullable_node(1)?);
        mutation::pre_insert(cx, parent, node, before)?;
        Ok(cx.arg(0))
    }),
    Method("appendChild", 1, |cx| {
        let (parent, node) = (cx.this_node()?, cx.node(0)?);
        mutation::pre_insert(cx, parent, node, None)?;
        Ok(cx.arg(0))
    }),
    Method("replaceChild", 2, |cx| {
        let (parent, node, child) = (cx.this_node()?, cx.node(0)?, cx.node(1)?);
        mutation::replace(cx, parent, node, child)?;
        Ok(cx.arg(1))
    }),
    Method("removeChild", 1, |cx| {
        let (parent, child) = (cx.this_node()?, cx.node(0)?);
        if cx.world.document.borrow().parent(child) != Some(parent) {
            return cx.throw("NotFoundError", "The node to be removed is not a child of this node");
        }
        mutation::remove(cx, child, true);
        Ok(cx.arg(0))
    }),
]);

pub fn node_type(data: Option<&NodeData>) -> u8 {
    match data {
        Some(NodeData::Element(_)) => 1,
        Some(NodeData::Attribute { .. }) => 2,
        Some(NodeData::Text(_)) => 3,
        Some(NodeData::CData(_)) => 4,
        Some(NodeData::ProcessingInstruction { .. }) => 7,
        Some(NodeData::Comment(_)) => 8,
        Some(NodeData::Document(_)) => 9,
        Some(NodeData::Doctype { .. }) => 10,
        Some(NodeData::Fragment | NodeData::ShadowRoot { .. }) => 11,
        None => 0,
    }
}

/// An element's name as scripts see it: in capitals for HTML.
pub fn tag_name(document: &Document, node: NodeId) -> String {
    let Some(element) = document.element(node) else { return String::new() };
    let name = element.qualified_name();
    if element.namespace == Namespace::Html && !document.kind(node).xml {
        name.to_ascii_uppercase()
    } else {
        name
    }
}

pub fn node_name(document: &Document, node: NodeId) -> String {
    match document.data(node) {
        Some(NodeData::Element(_)) => tag_name(document, node),
        Some(NodeData::Attribute { attribute, .. }) => attribute.name.clone(),
        Some(NodeData::Text(_)) => "#text".to_owned(),
        Some(NodeData::CData(_)) => "#cdata-section".to_owned(),
        Some(NodeData::ProcessingInstruction { target, .. }) => target.clone(),
        Some(NodeData::Comment(_)) => "#comment".to_owned(),
        Some(NodeData::Document(_)) => "#document".to_owned(),
        Some(NodeData::Doctype { name, .. }) => name.clone(),
        Some(NodeData::Fragment | NodeData::ShadowRoot { .. }) => "#document-fragment".to_owned(),
        None => String::new(),
    }
}

fn node_value(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let value = super::attr::value(cx, node).or_else(|| mutation::character_data(cx, node));
    cx.nullable(value.as_deref())
}

fn set_node_value(cx: &mut Cx, node: NodeId, value: &str) -> JsResult {
    let is_attribute = matches!(cx.world.document.borrow().data(node), Some(NodeData::Attribute { .. }));
    if is_attribute {
        super::attr::set_value(cx, node, value.to_owned().into())?;
    } else {
        mutation::set_data(cx, node, value)?;
    }
    Ok(Value::Undefined)
}

pub fn text_content(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let is_container = matches!(
        cx.world.document.borrow().data(node),
        Some(NodeData::Element(_) | NodeData::Fragment | NodeData::ShadowRoot { .. })
    );
    if is_container {
        let text = cx.world.document.borrow().text_content(node);
        return cx.new_string(&text);
    }
    node_value(cx)
}

fn set_text_content(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let value = cx.nullable_string(0)?.unwrap_or_default();
    let kind = node_type(cx.world.document.borrow().data(node));
    match kind {
        1 | 11 => mutation::set_text_content(cx, node, &value),
        9 | 10 => {}
        _ => _ = set_node_value(cx, node, &value)?,
    }
    Ok(Value::Undefined)
}

/// <https://dom.spec.whatwg.org/#dom-node-normalize>
fn normalize(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let is_text = |cx: &Cx, n: NodeId| matches!(cx.world.document.borrow().data(n), Some(NodeData::Text(_)));
    let nodes: Vec<NodeId> = cx.world.document.borrow().descendants(root).collect();
    for node in nodes {
        if !is_text(cx, node) || cx.world.document.borrow().parent(node).is_none() {
            continue;
        }
        let own = mutation::character_data(cx, node).unwrap_or_default();
        if own.is_empty() {
            mutation::remove(cx, node, true);
            continue;
        }
        let mut length = super::text::length(&own);
        let mut following = Vec::new();
        let mut next = cx.world.document.borrow().next_sibling(node);
        while let Some(sibling) = next.filter(|n| is_text(cx, *n)) {
            following.push(sibling);
            next = cx.world.document.borrow().next_sibling(sibling);
        }
        let texts: Vec<String> =
            following.iter().map(|n| mutation::character_data(cx, *n).unwrap_or_default()).collect();
        if !following.is_empty() {
            mutation::replace_data(cx, node, length, 0, &texts.concat())?;
        }
        for (sibling, text) in following.into_iter().zip(texts) {
            // Removing an empty node leaves its boundary in the parent.
            // A later nonempty sibling can still move it into the merged text.
            if !text.is_empty() {
                super::range::merged(&cx.world, sibling, node, length);
                length += super::text::length(&text);
            }
            mutation::remove(cx, sibling, true);
        }
    }
    Ok(Value::Undefined)
}

/// <https://dom.spec.whatwg.org/#concept-node-equals>
pub fn is_equal(document: &Document, a: NodeId, b: NodeId) -> bool {
    let same = |a: NodeId, b: NodeId| match (document.data(a), document.data(b)) {
        (Some(NodeData::Element(x)), Some(NodeData::Element(y))) => {
            let has = |attribute: &Attribute| {
                y.attributes.iter().any(|other| {
                    other.namespace == attribute.namespace
                        && other.local_name() == attribute.local_name()
                        && other.value == attribute.value
                })
            };
            x.namespace == y.namespace
                && x.prefix == y.prefix
                && x.name == y.name
                && x.attributes.len() == y.attributes.len()
                && x.attributes.iter().all(has)
        }
        (Some(NodeData::Document(_)), Some(NodeData::Document(_)))
        | (
            Some(NodeData::Fragment | NodeData::ShadowRoot { .. }),
            Some(NodeData::Fragment | NodeData::ShadowRoot { .. }),
        ) => true,
        (Some(NodeData::Attribute { attribute: x, .. }), Some(NodeData::Attribute { attribute: y, .. })) => {
            x.namespace == y.namespace && x.local_name() == y.local_name() && x.value == y.value
        }
        (x, y) => x == y,
    };
    let mut work = vec![(a, b)];
    while let Some((a, b)) = work.pop() {
        let (mut left, mut right) = (document.children(a), document.children(b));
        if !same(a, b) {
            return false;
        }
        loop {
            match (left.next(), right.next()) {
                (Some(a), Some(b)) => work.push((a, b)),
                (None, None) => break,
                _ => return false,
            }
        }
    }
    true
}

/// The element whose declarations count for a node.
fn namespace_scope(document: &Document, node: NodeId) -> Option<NodeId> {
    match document.data(node)? {
        NodeData::Element(_) => Some(node),
        NodeData::Document(_) => document.children(node).find(|n| document.element(*n).is_some()),
        NodeData::Doctype { .. } | NodeData::Fragment => None,
        NodeData::Attribute { owner, .. } => *owner,
        _ => document.parent_element(node),
    }
}

/// <https://dom.spec.whatwg.org/#locate-a-namespace>
pub fn locate_namespace(document: &Document, from: NodeId, prefix: Option<&str>) -> Option<String> {
    match prefix {
        Some("xml") => return Some(Namespace::XML.to_owned()),
        Some("xmlns") => return Some(Namespace::XMLNS.to_owned()),
        _ => {}
    }
    let mut next = Some(from);
    while let Some(node) = next {
        let element = document.element(node)?;
        if element.namespace != Namespace::None && element.prefix.as_deref() == prefix {
            return element.namespace.uri().map(str::to_owned);
        }
        let declares = |a: &&Attribute| {
            a.namespace.as_deref() == Some(Namespace::XMLNS)
                && match prefix {
                    Some(prefix) => a.prefix() == Some("xmlns") && a.local_name() == prefix,
                    None => a.name == "xmlns",
                }
        };
        if let Some(found) = element.attributes.iter().find(declares) {
            return Some(found.value.clone()).filter(|v| !v.is_empty());
        }
        next = document.parent_element(node);
    }
    None
}

/// <https://dom.spec.whatwg.org/#locate-a-namespace-prefix>
fn locate_prefix(document: &Document, from: NodeId, namespace: &str) -> Option<String> {
    let mut next = Some(from);
    while let Some(node) = next {
        let element = document.element(node)?;
        if element.namespace.uri() == Some(namespace)
            && let Some(prefix) = &element.prefix
        {
            return Some(prefix.to_string());
        }
        let declares = |a: &&Attribute| a.prefix() == Some("xmlns") && a.value == namespace;
        if let Some(found) = element.attributes.iter().find(declares) {
            return Some(found.local_name().to_owned());
        }
        next = document.parent_element(node);
    }
    None
}
