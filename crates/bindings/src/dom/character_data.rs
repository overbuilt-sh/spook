//! <https://dom.spec.whatwg.org/#interface-characterdata>

use super::{mutation, parent_node, text};
use crate::cssom::sheets;
use crate::webidl::Member::{Attr, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_dom::{NodeData, NodeId};
use spook_js::{JsResult, Value};

fn data(cx: &mut Cx) -> JsResult<(NodeId, String)> {
    let node = cx.this_node()?;
    Ok((node, mutation::character_data(cx, node).unwrap_or_default()))
}

pub const CHARACTER_DATA: Interface = interface("CharacterData")
    .extends("Node")
    .members(&[
        Attr(
            "data",
            |cx| {
                let (_, data) = data(cx)?;
                cx.new_string(&data)
            },
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string_not_null(0)?);
                mutation::set_data(cx, node, &value)?;
                Ok(Value::Undefined)
            },
        ),
        Get("length", |cx| Ok(f64::from(text::length(&data(cx)?.1)).into())),
        Method("substringData", 2, |cx| {
            let ((_, data), offset, count) = (data(cx)?, cx.ulong(0)?, cx.ulong(1)?);
            if offset > text::length(&data) {
                return cx.throw("IndexSizeError", "The offset is larger than the length of the text");
            }
            cx.new_string(&text::slice(&data, offset, count))
        }),
        Method("appendData", 1, |cx| {
            let ((node, data), more) = (data(cx)?, cx.string(0)?);
            replace(cx, node, text::length(&data), 0, &more)
        }),
        Method("insertData", 2, |cx| {
            let (node, offset, more) = (cx.this_node()?, cx.ulong(0)?, cx.string(1)?);
            replace(cx, node, offset, 0, &more)
        }),
        Method("deleteData", 2, |cx| {
            let (node, offset, count) = (cx.this_node()?, cx.ulong(0)?, cx.ulong(1)?);
            replace(cx, node, offset, count, "")
        }),
        Method("replaceData", 3, |cx| {
            let (node, offset, count, new) = (cx.this_node()?, cx.ulong(0)?, cx.ulong(1)?, cx.string(2)?);
            replace(cx, node, offset, count, &new)
        }),
    ])
    .mixins(&[parent_node::CHILD_NODE, parent_node::SIBLINGS])
    .unscopable(parent_node::CHILD_UNSCOPABLE);

fn replace(cx: &mut Cx, node: NodeId, offset: u32, count: u32, data: &str) -> JsResult {
    mutation::replace_data(cx, node, offset, count, data)?;
    Ok(Value::Undefined)
}

/// The document that nodes made by constructors belong to.
fn construct(cx: &mut Cx, data: NodeData) -> JsResult {
    let document = cx.window().document.get();
    let node = mutation::create_in(cx, document, data);
    let prototype = cx.new_prototype(cx.constructed_interface())?;
    let (world, id) = (cx.world.clone(), cx.constructed_interface());
    Ok(world.wrap_as(cx.vm, node, id, Some(prototype)))
}

pub fn construct_fragment(cx: &mut Cx) -> JsResult {
    construct(cx, NodeData::Fragment)
}

pub const TEXT: Interface = interface("Text")
    .extends("CharacterData")
    .constructor(0, |cx| {
        let data = cx.string_or(0, "")?;
        construct(cx, NodeData::Text(data))
    })
    .members(&[
        Method("splitText", 1, |cx| {
            let (node, offset) = (cx.this_node()?, cx.ulong(0)?);
            let new = split(cx, node, offset)?;
            cx.wrap(new)
        }),
        Get("wholeText", |cx| {
            let node = cx.this_node()?;
            let whole: String = {
                let document = cx.world.document.borrow();
                let mut first = node;
                while let Some(before) =
                    document.previous_sibling(first).filter(|n| document.text(*n).is_some())
                {
                    first = before;
                }
                std::iter::successors(Some(first), |n| document.next_sibling(*n))
                    .map_while(|n| document.text(n))
                    .collect()
            };
            cx.new_string(&whole)
        }),
        Get("assignedSlot", |cx| {
            let node = cx.this_node()?;
            let slot = super::shadow::assigned_slot(cx, node, true);
            cx.wrap_opt(slot)
        }),
    ]);

pub const CDATA_SECTION: Interface = interface("CDATASection").extends("Text");

pub const COMMENT: Interface = interface("Comment").extends("CharacterData").constructor(0, |cx| {
    let data = cx.string_or(0, "")?;
    construct(cx, NodeData::Comment(data))
});

pub const PROCESSING_INSTRUCTION: Interface =
    interface("ProcessingInstruction").extends("CharacterData").members(&[
        Get("target", |cx| {
            let node = cx.this_node()?;
            let target = match cx.world.document.borrow().data(node) {
                Some(NodeData::ProcessingInstruction { target, .. }) => target.clone(),
                _ => String::new(),
            };
            cx.new_string(&target)
        }),
        // https://drafts.csswg.org/cssom/#the-linkstyle-interface
        Get("sheet", sheets::of_element),
    ]);

/// <https://dom.spec.whatwg.org/#concept-text-split>
pub fn split(cx: &mut Cx, node: NodeId, offset: u32) -> JsResult<NodeId> {
    let data = mutation::character_data(cx, node).unwrap_or_default();
    let length = text::length(&data);
    if offset > length {
        return cx.throw("IndexSizeError", "The offset is larger than the length of the text");
    }
    let rest = text::slice(&data, offset, length - offset);
    let is_cdata = matches!(cx.world.document.borrow().data(node), Some(NodeData::CData(_)));
    let new =
        mutation::create_in(cx, node, if is_cdata { NodeData::CData(rest) } else { NodeData::Text(rest) });
    let (parent, next) = {
        let document = cx.world.document.borrow();
        (document.parent(node), document.next_sibling(node))
    };
    if let Some(parent) = parent {
        mutation::insert(cx, parent, new, next, true);
        super::range::split(&cx.world, node, offset, new);
    }
    mutation::replace_data(cx, node, offset, length - offset, "")?;
    Ok(new)
}
