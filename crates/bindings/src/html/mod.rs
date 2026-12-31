//! <https://html.spec.whatwg.org/multipage/>

pub mod access_keys;
pub mod activation;
pub mod assist;
pub mod autofocus;
pub mod broadcast;
pub mod canvas;
pub mod capture;
pub mod choices;
pub mod clipboard;
pub mod console;
pub mod cookies;
pub mod cross_origin;
pub mod custom_elements;
pub mod data_transfer;
pub mod dataset;
pub mod elements;
pub mod encoding;
pub mod entries;
pub mod error;
pub mod event_source;
mod factories;
pub mod feed;
pub mod files;
pub mod filled;
pub mod focus;
pub mod form_data;
pub mod forms;
pub mod gamepad;
pub mod geolocation;
pub mod handlers;
pub mod hints;
pub mod history;
pub mod idle;
mod import_map;
pub mod input;
pub mod loads;
pub mod location;
pub mod locks;
pub mod markup;
pub mod media;
pub mod messaging;
pub mod navigable;
pub mod navigation;
pub mod navigator;
pub mod notifications;
pub mod origin;
pub mod overlays;
pub mod parsing;
pub mod permission_status;
pub mod permissions;
pub mod pickers;
pub mod plugins;
pub mod pointer_lock;
pub mod policy;
pub mod reflect;
pub mod refresh;
pub mod rendering;
pub mod reporting;
pub mod reveal;
pub mod sanitizer;
pub mod scheduler;
pub mod script;
pub mod selectedcontent;
pub mod session;
pub mod speculation;
pub mod storage;
pub mod storage_access;
pub mod storage_manager;
pub mod structured_clone;
pub mod tabs;
pub mod timers;
pub mod trusted_types;
pub mod user_activation;
pub mod websocket;
pub mod websocket_stream;

use crate::dom::shadow;
use crate::embedder::{ReferrerPolicy, credentials};
use crate::webidl::Cx;
use spook_dom::{Element, Namespace, NodeData, NodeId};

/// The name of an HTML element, or an empty string for other nodes.
pub fn html_name(cx: &Cx, node: NodeId) -> String {
    let document = cx.world.document.borrow();
    let element = document.element(node).filter(|e| e.namespace == spook_dom::Namespace::Html);
    element.map(|e| e.name.clone()).unwrap_or_default()
}

/// The same, but SVG has scripts and style sheets too.
fn shared_name(cx: &Cx, node: NodeId) -> String {
    let document = cx.world.document.borrow();
    let is_shared = |element: &&Element| match element.namespace {
        Namespace::Html => true,
        Namespace::Svg => matches!(element.name.as_str(), "script" | "style"),
        _ => false,
    };
    document.element(node).filter(is_shared).map(|element| element.name.clone()).unwrap_or_default()
}

fn is_image(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(loads::is_image)
}

fn is_use(cx: &Cx, node: NodeId) -> bool {
    cx.world.document.borrow().element(node).is_some_and(|e| e.namespace == Namespace::Svg && e.name == "use")
}

/// Whether a node is in the document that a window shows.
pub fn is_shown(cx: &Cx, node: NodeId) -> bool {
    let is_connected = cx.world.document.borrow().is_connected(node);
    is_connected && cx.world.window_for(node).is_some()
}

/// Whether an element is of a kind for which nothing below does anything. Pages
/// have thousands of these and change them all the time. Leaving one out here
/// only costs time.
fn is_plain(element: &Element) -> bool {
    let name = element.name.as_str();
    match element.namespace {
        Namespace::Html => {
            matches!(
                name,
                "a" | "article"
                    | "b"
                    | "button"
                    | "code"
                    | "div"
                    | "em"
                    | "footer"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "header"
                    | "i"
                    | "label"
                    | "li"
                    | "main"
                    | "nav"
                    | "ol"
                    | "option"
                    | "p"
                    | "pre"
                    | "section"
                    | "small"
                    | "span"
                    | "strong"
                    | "table"
                    | "tbody"
                    | "td"
                    | "th"
                    | "thead"
                    | "tr"
                    | "ul"
            ) || name == "input" && element.input_type() != "image"
        }
        Namespace::Svg => matches!(name, "circle" | "g" | "line" | "path" | "rect" | "text" | "tspan"),
        _ => false,
    }
}

fn is_plain_node(cx: &Cx, node: NodeId) -> bool {
    match cx.world.document.borrow().data(node) {
        Some(NodeData::Element(element)) => is_plain(element),
        Some(NodeData::Text(_)) => true,
        _ => false,
    }
}

/// Whether anything may have to happen when a node comes into a document or
/// leaves it.
fn takes_part(cx: &Cx, node: NodeId) -> bool {
    match cx.world.document.borrow().data(node) {
        Some(NodeData::Element(element)) => {
            !is_plain(element)
                || element.extra.is_some()
                || element.attributes.iter().any(|a| matches!(a.name.as_str(), "autofocus" | "nonce"))
        }
        Some(NodeData::Text(_)) => false,
        _ => true,
    }
}

/// Nodes were inserted into a document.
pub fn all_connected(cx: &mut Cx, nodes: Vec<NodeId>) {
    // So the parser does not take them for its own.
    let window = nodes.first().and_then(|node| cx.world.window_for(*node));
    if let Some(window) = window.filter(|window| window.scripts.is_parsing()) {
        window.scripts.examined.borrow_mut().extend(&nodes);
    }
    for node in nodes {
        if takes_part(cx, node) {
            connected(cx, node);
        }
        selectedcontent::connected(cx, node);
    }
    rendering::look(cx);
}

/// A node was inserted into a document.
fn connected(cx: &mut Cx, node: NodeId) {
    policy::connected(cx, node);
    sheet_instruction(cx, node);
    autofocus::connected(cx, node);
    match shared_name(cx, node).as_str() {
        "" | "input" if is_image(cx, node) => loads::image_connected(cx, node),
        "" if cx.world.document.borrow().element(node).is_some_and(loads::uses_document) => {
            loads::image_changed(cx, node)
        }
        "script" => prepare_inserted_script(cx, node),
        "link" => loads::link_changed(cx, node),
        "style" => loads::style_changed(cx, node),
        "img" => loads::image_connected(cx, node),
        "iframe" | "frame" | "object" | "embed" => navigable::connected(cx, node),
        "body" | "frameset" => handlers::body_connected(cx, node),
        "dialog" => overlays::dialog::connected(cx, node),
        "details" => elements::details_connected(cx, node),
        name @ ("audio" | "video") => {
            if name == "video" {
                loads::poster_changed(cx, node);
            }
            media::tracks::children_changed(cx, node);
            media::connected(cx, node);
        }
        _ => {}
    }
}

/// Customized scripts can be inserted by their constructor or by the
/// parser. Parser-inserted scripts are prepared at their end tag.
fn prepare_inserted_script(cx: &mut Cx, node: NodeId) {
    let from_parser = cx
        .world
        .document
        .borrow()
        .element(node)
        .is_some_and(|element| element.extra.as_ref().is_some_and(|extra| extra.parser_inserted));
    if !from_parser {
        script::prepare(cx, node);
    }
}

/// A node is about to be removed from a document.
pub fn removing(cx: &mut Cx, node: NodeId) {
    focus::removing(cx, node);
}

/// An `<?xml-stylesheet?>` came or went.
fn sheet_instruction(cx: &Cx, node: NodeId) {
    let is_sheet = matches!(cx.world.document.borrow().data(node),
        Some(NodeData::ProcessingInstruction { target, .. }) if target == "xml-stylesheet");
    if is_sheet {
        cx.view_of(node).sheets_changed();
    }
}

pub fn disconnected(cx: &mut Cx, node: NodeId) {
    // Any element can have these.
    pointer_lock::removed(cx, node);
    overlays::fullscreen::removed(cx, node);
    if !takes_part(cx, node) {
        return;
    }
    sheet_instruction(cx, node);
    match shared_name(cx, node).as_str() {
        "link" | "style" => cx.view_of(node).sheets_changed(),
        "base" => loads::base_changed(cx, node),
        "iframe" | "frame" | "object" | "embed" => navigable::disconnected(cx, node),
        "dialog" => overlays::dialog::removed(cx, node),
        "script" => speculation::removed(cx, node),
        "audio" | "video" => media::disconnected(cx, node),
        _ => {}
    }
    overlays::popover::removed(cx, node);
}

/// Moving changes ancestry and stylesheet order, but does not prepare a
/// script, unload a frame or clear focus.
pub fn moved(cx: &mut Cx, node: NodeId, old: NodeId, parent: NodeId) {
    if old != parent {
        media::tracks::removed(cx, node);
    }
    for id in [Some(old), (old != parent).then_some(parent)].into_iter().flatten() {
        if shared_name(cx, id) != "script" {
            children_changed(cx, id);
        }
    }
    if !cx.world.document.borrow().is_connected(node) {
        return;
    }
    let descendants = cx.world.document.borrow().shadow_including_descendants(node);
    for id in descendants {
        custom_elements::moved(cx, id);
        sheet_instruction(cx, id);
        if matches!(shared_name(cx, id).as_str(), "style" | "link") && cx.world.window_for(id).is_some() {
            cx.view_of(id).sheets_changed();
        }
    }
}

/// The children of a node changed, or the text of one.
pub fn children_changed(cx: &mut Cx, node: NodeId) {
    let name = if is_plain_node(cx, node) { String::new() } else { shared_name(cx, node) };
    match name.as_str() {
        "script" => {
            let is_parsing = {
                let mut document = cx.world.document.borrow_mut();
                let extra = document.element_mut(node).and_then(|element| element.extra.as_deref_mut());
                extra.filter(|extra| extra.parser_inserted && !extra.already_started).is_some_and(|extra| {
                    // It is no longer only what the parser read.
                    extra.trusted_text.get_or_insert_default();
                    true
                })
            };
            if !is_parsing && cx.world.document.borrow().is_connected(node) {
                script::prepare(cx, node);
            }
        }
        "style" => {
            cx.view_of(node).sheet_renewed(node);
            loads::style_changed(cx, node);
        }
        "textarea" => forms::default_changed(cx, node),
        "fieldset" => focus::eligibility_changed(cx),
        "audio" | "video" => {
            media::tracks::children_changed(cx, node);
            media::children_changed(cx, node);
        }
        _ => {}
    }
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    if matches!(name, "disabled" | "inert") && old.is_none() && new.is_some() {
        focus::eligibility_changed(cx);
    }
    if name == "multiple"
        && old.is_some() != new.is_some()
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node).filter(|e| e.is_email_input())
    {
        cx.world.input.forget_edits(node);
        if let Some(extra) = element.extra.as_deref_mut() {
            // Complete the previous edit before applying the new list mode.
            spook_dom::forms::email::finish(extra, old.is_some());
            if new.is_some() {
                spook_dom::forms::email::finish(extra, true);
            }
        }
    }
    if name == "type" && old != new && html_name(cx, node) == "input" {
        forms::type_changed(cx, node, old, new);
    }
    if matches!(name, "min" | "max" | "step" | "value")
        && old != new
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node)
        && element.is_html("input")
        && element.input_type() == "range"
    {
        forms::range_constraint_changed(element, name, old);
    }
    if name == "value" && html_name(cx, node) == "input" {
        if let Some(extra) =
            cx.world.document.borrow_mut().element_mut(node).and_then(|e| e.extra.as_deref_mut())
        {
            if extra.value_from_type {
                extra.value = None;
                extra.value_from_type = false;
            }
            if extra.value.is_none() && old != new {
                extra.date = None;
            }
        }
        forms::default_changed(cx, node);
    }
    if let Some(kind) = name.strip_prefix("on") {
        handlers::attribute_changed(cx, node, kind, new);
        return;
    }
    policy::attribute_changed(cx, node, name, new);
    if !is_plain_node(cx, node) {
        special_changed(cx, node, name, old, new);
    }
    reflect::attribute_changed(cx, node, name);
    rendering::attribute_changed(cx, node, name);
    if name == "popover" && !html_name(cx, node).is_empty() {
        overlays::popover::attribute_changed(cx, node, old, new);
    }
    if name == "slot" {
        let host = cx.world.document.borrow().parent(node);
        if let Some(host) = host {
            for slot in [old, new] {
                shadow::content_changed(cx, host, slot.unwrap_or(""));
            }
        }
    }
    if name == "name" && html_name(cx, node) == "slot" {
        shadow::slot_renamed(cx, node, old.unwrap_or(""), new.unwrap_or(""));
    }
}

/// An attribute of an element that is not plain changed.
fn special_changed(cx: &mut Cx, node: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    let element = shared_name(cx, node);
    if (element.as_str(), name, new) == ("link", "disabled", None)
        && old.is_some()
        && let Some(element) = cx.world.document.borrow_mut().element_mut(node)
    {
        element.extra_mut().explicitly_enabled = true;
    }
    match (element.as_str(), name) {
        ("script", "src" | "href") => {
            let connected = cx.world.document.borrow().is_connected(node);
            // Those that did not run yet may do so with another address.
            if connected && new.is_some() && (old.is_none() || name == "src") {
                prepare_inserted_script(cx, node);
            }
        }
        // Neither loads anything anew, so there is no event, which could do this again.
        ("link", "rel") if old == new => {}
        ("link", "as" | "href" | "disabled" | "type") if old == new && loads::is_stylesheet(cx, node) => {}
        ("link", "media") if old == new || loads::is_stylesheet(cx, node) => {
            cx.view_of(node).sheets_changed()
        }
        ("link", "imagesrcset" | "imagesizes") if old != new && !loads::is_stylesheet(cx, node) => {
            loads::link_changed(cx, node)
        }
        ("link", "crossorigin") if old != new && hints::is_for_dictionary(cx, node) => {
            loads::link_changed(cx, node)
        }
        ("link", "as" | "href" | "rel" | "media" | "disabled" | "type") => loads::link_changed(cx, node),
        ("style", "media") => cx.view_of(node).sheets_changed(),
        ("style", "type") => loads::style_changed(cx, node),
        ("", "href" | "crossorigin") if is_image(cx, node) => loads::image_changed(cx, node),
        ("", "href") if is_use(cx, node) => loads::image_changed(cx, node),
        ("input", "src" | "type") if is_image(cx, node) => loads::image_changed(cx, node),
        ("img", "src" | "srcset") => loads::src_changed(cx, node),
        ("img", "crossorigin") if old.map(credentials) != new.map(credentials) => {
            loads::image_changed(cx, node)
        }
        ("img", "referrerpolicy") => {
            let policy = |name: Option<&str>| name.and_then(ReferrerPolicy::from_name).unwrap_or_default();
            if policy(old) != policy(new) {
                loads::image_changed(cx, node);
            }
        }
        ("img", "sizes") if loads::has_choice(cx, node) => loads::src_changed(cx, node),
        ("source", "srcset" | "sizes" | "media" | "type") => {
            let picture = cx.world.document.borrow().parent(node);
            if let Some(picture) = picture {
                loads::offers_changed(cx, picture, node);
            }
        }
        ("track", "src" | "default" | "kind" | "srclang") if old != new => {
            media::tracks::attribute_changed(cx, node, name)
        }
        ("audio" | "video", _) => {
            match name {
                "poster" if element == "video" => loads::poster_changed(cx, node),
                "loading" if element == "video" => loads::hurry(cx, node),
                "crossorigin" => media::tracks::cors_changed(cx, node, old, new),
                "controls" if old.is_some() != new.is_some() => media::controls::changed(&cx.world, node),
                _ => {}
            }
            media::attribute_changed(cx, node, name, new);
        }
        ("img" | "iframe", "loading") => loads::hurry(cx, node),
        ("iframe", "src" | "srcdoc") | ("frame", "src") => navigable::source_changed(cx, node, name),
        ("object", "data" | "type") | ("embed", "src" | "type") => navigable::object_changed(cx, node),
        ("canvas", "width" | "height") => canvas::resized(cx, node),
        ("details", "open") => elements::details_toggled(cx, node, old.is_some(), new.is_some()),
        ("details", "name") => elements::details_connected(cx, node),
        ("select", "size" | "multiple") => choices::attribute_changed(cx, node),
        ("dialog", "open") => overlays::dialog::open_changed(cx, node, old.is_some(), new.is_some()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_dom::Attribute;

    #[test]
    fn fields_are_plain_unless_they_load_something() {
        let input = |kind| is_plain(&Element::new("input", vec![Attribute::new("type", kind)]));
        assert!(input("checkbox") && input("text") && input("submit"));
        assert!(!input("image") && !input("IMAGE"));
        assert!(!is_plain(&Element::new("img", vec![])));
    }
}
