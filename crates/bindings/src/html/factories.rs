//! Functions that make elements: `Image`, `Option` and `Audio`.
//! <https://webidl.spec.whatwg.org/#LegacyFactoryFunction>

use crate::dom::mutation;
use crate::webidl::Cx;
use spook_dom::{Element, NodeData, NodeId};
use spook_js::{JsResult, Value};

/// Makes an element of the window's document, with the prototype of a subclass.
fn element(cx: &mut Cx, name: &str) -> JsResult<(NodeId, Value)> {
    let interface = cx.constructed_interface();
    let prototype = cx.new_prototype(interface)?;
    let document = cx.window().document.get();
    let node = mutation::create_in(cx, document, NodeData::Element(Element::new(name, Vec::new())));
    Ok((node, cx.world.clone().wrap_as(cx.vm, node, interface, Some(prototype))))
}

/// `new Image(width, height)`
pub fn image(cx: &mut Cx) -> JsResult {
    let mut size = [None; 2];
    for (index, side) in size.iter_mut().enumerate() {
        if cx.has(index) {
            *side = Some(cx.ulong(index)?);
        }
    }
    let (node, image) = element(cx, "img")?;
    for (name, side) in ["width", "height"].into_iter().zip(size) {
        if let Some(side) = side {
            mutation::set_attr(cx, node, name, &side.to_string());
        }
    }
    Ok(image)
}

/// `new Option(text, value, defaultSelected, selected)`
pub fn option(cx: &mut Cx) -> JsResult {
    let text = cx.string_or(0, "")?;
    let value = if cx.has(1) { Some(cx.string(1)?) } else { None };
    let (is_default, is_selected) = (cx.bool(2), cx.bool(3));
    let (node, option) = element(cx, "option")?;
    if !text.is_empty() {
        mutation::set_text_content(cx, node, &text);
    }
    if let Some(value) = value {
        mutation::set_attr(cx, node, "value", &value);
    }
    if is_default {
        mutation::set_attr(cx, node, "selected", "");
    }
    // The fourth argument sets the initial state without making it dirty.
    if is_selected != is_default
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node)
    {
        element.extra_mut().checked = Some(is_selected);
    }
    Ok(option)
}

/// `new Audio(address)`
pub fn audio(cx: &mut Cx) -> JsResult {
    let address = if cx.has(0) { Some(cx.string(0)?) } else { None };
    let (node, audio) = element(cx, "audio")?;
    mutation::set_attr(cx, node, "preload", "auto");
    if let Some(address) = address {
        mutation::set_attr(cx, node, "src", &address);
    }
    Ok(audio)
}
