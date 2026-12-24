//! Members that several kinds of nodes share:
//! <https://dom.spec.whatwg.org/#mixins>

use super::{collection, mutation};
use crate::webidl::Cx;
use crate::webidl::Member::{self, Get, Method};
use spook_css::{SelectorList, SelectorTree, parse_selector_list};
use spook_dom::{Document, NodeData, NodeId};
use spook_js::{JsResult, Value};

pub const PARENT_UNSCOPABLE: &[&str] = &["append", "prepend", "replaceChildren"];
pub const CHILD_UNSCOPABLE: &[&str] = &["after", "before", "remove", "replaceWith"];
pub const ELEMENT_UNSCOPABLE: &[&str] =
    &["after", "append", "before", "prepend", "remove", "replaceChildren", "replaceWith", "slot"];

fn elements(document: &Document, node: NodeId) -> impl Iterator<Item = NodeId> {
    document.children(node).filter(|n| document.element(*n).is_some())
}

/// <https://dom.spec.whatwg.org/#interface-parentnode>
pub const PARENT_NODE: &[Member] = &[
    Get("children", |cx| {
        cx.cached("children", |cx| {
            let node = cx.this_node()?;
            collection::live(cx, "HTMLCollection", node, true, collection::is_element)
        })
    }),
    Get("firstElementChild", |cx| {
        let node = cx.this_node()?;
        let child = elements(&cx.world.document.borrow(), node).next();
        cx.wrap_opt(child)
    }),
    Get("lastElementChild", |cx| {
        let node = cx.this_node()?;
        let child = {
            let document = cx.world.document.borrow();
            let last = document.last_child(node);
            last.and_then(
                |n| if document.element(n).is_some() { Some(n) } else { document.previous_element(n) },
            )
        };
        cx.wrap_opt(child)
    }),
    Get("childElementCount", |cx| {
        let node = cx.this_node()?;
        let count = elements(&cx.world.document.borrow(), node).count();
        Ok((count as f64).into())
    }),
    Method("prepend", 0, |cx| {
        let parent = cx.this_node()?;
        let node = nodes_argument(cx, parent)?;
        let first = cx.world.document.borrow().first_child(parent);
        mutation::pre_insert(cx, parent, node, first)?;
        Ok(Value::Undefined)
    }),
    Method("append", 0, |cx| {
        let parent = cx.this_node()?;
        let node = nodes_argument(cx, parent)?;
        mutation::pre_insert(cx, parent, node, None)?;
        Ok(Value::Undefined)
    }),
    Method("replaceChildren", 0, |cx| {
        let parent = cx.this_node()?;
        let node = nodes_argument(cx, parent)?;
        mutation::ensure_valid(cx, parent, node, None, None)?;
        mutation::replace_all(cx, parent, Some(node));
        Ok(Value::Undefined)
    }),
    /// <https://dom.spec.whatwg.org/#concept-node-move>
    Method("moveBefore", 2, |cx| {
        let (parent, node, child) = (cx.this_node()?, cx.node(0)?, cx.nullable_node(1)?);
        mutation::move_node(cx, parent, node, child)?;
        Ok(Value::Undefined)
    }),
    Method("querySelector", 1, |cx| {
        let node = cx.this_node()?;
        let list = selectors(cx)?;
        let found = {
            let document = cx.world.document.borrow();
            let tree = SelectorTree::scoped(&document, node);
            document.descendants(node).find(|n| list.matches(&tree, *n))
        };
        cx.wrap_opt(found)
    }),
    Method("querySelectorAll", 1, |cx| {
        let node = cx.this_node()?;
        let list = selectors(cx)?;
        let found = {
            let document = cx.world.document.borrow();
            let tree = SelectorTree::scoped(&document, node);
            document.descendants(node).filter(|n| list.matches(&tree, *n)).collect()
        };
        collection::list(cx, found)
    }),
];

/// The selectors in the first argument.
pub fn selectors(cx: &mut Cx) -> JsResult<SelectorList> {
    let text = cx.string(0)?;
    match parse_selector_list(&text) {
        Some(list) => Ok(list),
        None => cx.throw("SyntaxError", &format!("'{text}' is not a valid selector")),
    }
}

/// <https://dom.spec.whatwg.org/#converting-nodes-into-a-node>
fn nodes_argument(cx: &mut Cx, like: NodeId) -> JsResult<NodeId> {
    let mut nodes = Vec::new();
    for argument in cx.args() {
        nodes.push(match cx.node_of(argument) {
            Some(node) => node,
            None => {
                let text = cx.text(argument)?;
                mutation::create_in(cx, like, NodeData::Text(text))
            }
        });
    }
    if let [one] = nodes[..] {
        return Ok(one);
    }
    let fragment = mutation::create_in(cx, like, NodeData::Fragment);
    for node in nodes {
        mutation::pre_insert(cx, fragment, node, None)?;
    }
    Ok(fragment)
}

/// The nodes among the arguments.
fn given(cx: &Cx) -> Vec<NodeId> {
    cx.args().into_iter().filter_map(|v| cx.node_of(v)).collect()
}

/// <https://dom.spec.whatwg.org/#interface-childnode>
pub const CHILD_NODE: &[Member] = &[
    Method("before", 0, |cx| {
        let node = cx.this_node()?;
        let Some(parent) = cx.world.document.borrow().parent(node) else { return Ok(Value::Undefined) };
        let given = given(cx);
        let previous = {
            let document = cx.world.document.borrow();
            std::iter::successors(document.previous_sibling(node), |n| document.previous_sibling(*n))
                .find(|n| !given.contains(n))
        };
        let new = nodes_argument(cx, node)?;
        let before = {
            let document = cx.world.document.borrow();
            previous.map_or_else(|| document.first_child(parent), |previous| document.next_sibling(previous))
        };
        mutation::pre_insert(cx, parent, new, before)?;
        Ok(Value::Undefined)
    }),
    Method("after", 0, |cx| {
        let node = cx.this_node()?;
        let Some(parent) = cx.world.document.borrow().parent(node) else { return Ok(Value::Undefined) };
        let next = next_not_given(cx, node);
        let new = nodes_argument(cx, node)?;
        mutation::pre_insert(cx, parent, new, next)?;
        Ok(Value::Undefined)
    }),
    Method("replaceWith", 0, |cx| {
        let node = cx.this_node()?;
        let Some(parent) = cx.world.document.borrow().parent(node) else { return Ok(Value::Undefined) };
        let next = next_not_given(cx, node);
        let new = nodes_argument(cx, node)?;
        if cx.world.document.borrow().parent(node) == Some(parent) {
            mutation::replace(cx, parent, new, node)?;
        } else {
            mutation::pre_insert(cx, parent, new, next)?;
        }
        Ok(Value::Undefined)
    }),
    Method("remove", 0, |cx| {
        let node = cx.this_node()?;
        mutation::remove(cx, node, true);
        Ok(Value::Undefined)
    }),
];

fn next_not_given(cx: &Cx, node: NodeId) -> Option<NodeId> {
    let given = given(cx);
    let document = cx.world.document.borrow();
    std::iter::successors(document.next_sibling(node), |n| document.next_sibling(*n))
        .find(|n| !given.contains(n))
}

/// <https://dom.spec.whatwg.org/#interface-nondocumenttypechildnode>
pub const SIBLINGS: &[Member] = &[
    Get("previousElementSibling", |cx| {
        let node = cx.this_node()?;
        let sibling = cx.world.document.borrow().previous_element(node);
        cx.wrap_opt(sibling)
    }),
    Get("nextElementSibling", |cx| {
        let node = cx.this_node()?;
        let sibling = cx.world.document.borrow().next_element(node);
        cx.wrap_opt(sibling)
    }),
];

/// <https://dom.spec.whatwg.org/#interface-nonelementparentnode>
pub const BY_ID: &[Member] = &[Method("getElementById", 1, |cx| {
    let (node, id) = (cx.this_node()?, cx.string(0)?);
    let found = cx.world.document.borrow().element_by_id(node, &id).filter(|_| !id.is_empty());
    cx.wrap_opt(found)
})];
