//! <https://dom.spec.whatwg.org/>

pub mod abort;
pub mod attr;
pub mod character_data;
pub mod collection;
pub mod document;
pub mod element;
pub mod events;
pub mod exception;
pub mod mutation;
pub mod names;
pub mod node;
pub mod observer;
pub mod parent_node;
pub mod range;
pub mod shadow;
pub mod text;
pub mod token_list;
pub mod traversal;
pub mod ui_events;

use spook_dom::{Namespace, NodeData, is_custom_element_name};

/// The interface of a node's object.
pub fn interface_name(data: &NodeData) -> &'static str {
    match data {
        NodeData::Document(kind) if kind.xml => "XMLDocument",
        NodeData::Document(_) => "Document",
        NodeData::Doctype { .. } => "DocumentType",
        NodeData::Text(_) => "Text",
        NodeData::CData(_) => "CDATASection",
        NodeData::Comment(_) => "Comment",
        NodeData::ProcessingInstruction { .. } => "ProcessingInstruction",
        NodeData::Fragment => "DocumentFragment",
        NodeData::ShadowRoot { .. } => "ShadowRoot",
        NodeData::Attribute { .. } => "Attr",
        NodeData::Element(element) => match element.namespace {
            Namespace::Html if is_custom_element_name(&element.name) => "HTMLElement",
            Namespace::Html => crate::html::elements::interface_name(&element.name),
            Namespace::Svg if element.name == "svg" => "SVGSVGElement",
            Namespace::Svg if element.name == "script" => "SVGScriptElement",
            Namespace::Svg if is_svg_graphics(&element.name) => "SVGGraphicsElement",
            Namespace::Svg => "SVGElement",
            Namespace::MathMl => "MathMLElement",
            _ => "Element",
        },
    }
}

fn is_svg_graphics(name: &str) -> bool {
    matches!(
        name,
        "a" | "circle"
            | "defs"
            | "ellipse"
            | "foreignObject"
            | "g"
            | "image"
            | "line"
            | "path"
            | "polygon"
            | "polyline"
            | "rect"
            | "switch"
            | "text"
            | "use"
    )
}
