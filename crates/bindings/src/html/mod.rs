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
pub mod error;
pub mod event_source;
mod factories;
pub mod feed;
pub mod files;
pub mod filled;
pub mod focus;
pub mod form_data;
pub mod forms;
pub mod geolocation;
pub mod handlers;
pub mod hints;
pub mod history;
pub mod idle;
pub mod input;
pub mod loads;
pub mod location;
pub mod locks;
pub mod markup;
pub mod media;
pub mod messaging;
pub mod navigable;
pub mod navigator;
pub mod notifications;
pub mod overlays;
pub mod parsing;
pub mod permission_status;
pub mod permissions;
pub mod plugins;
pub mod policy;
pub mod reflect;
pub mod refresh;
pub mod reporting;
pub mod script;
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

/// A node was inserted into a document.
pub fn connected(cx: &mut Cx, node: NodeId) {
    policy::connected(cx, node);
    sheet_instruction(cx, node);
    autofocus::connected(cx, node);
    match shared_name(cx, node).as_str() {
        "" | "input" if is_image(cx, node) => loads::image_changed(cx, node),
        "" if cx.world.document.borrow().element(node).is_some_and(loads::uses_document) => {
            loads::image_changed(cx, node)
        }
        "script" => script::prepare(cx, node),
        "link" => loads::link_changed(cx, node),
        "style" => loads::style_changed(cx, node),
        "img" => loads::image_connected(cx, node),
        "iframe" | "frame" => navigable::connected(cx, node),
        "dialog" => overlays::dialog::connected(cx, node),
        "details" => elements::details_connected(cx, node),
        "audio" => media::connected(cx, node),
        "video" => {
            loads::poster_changed(cx, node);
            media::connected(cx, node);
        }
        _ => {}
    }
}

/// HTML moving steps, run for a node that changes parent without being removed:
/// <https://html.spec.whatwg.org/multipage/dom.html#moving-steps>
pub fn moved(
    cx: &mut Cx,
    node: NodeId,
    old_parent: NodeId,
    new_parent: NodeId,
    old_next: Option<NodeId>,
    reference: Option<NodeId>,
) {
    loads::offers_moved(cx, old_parent, &[node], old_next);
    loads::offers_moved(cx, new_parent, &[node], reference);
    if matches!(html_name(cx, new_parent).as_str(), "audio" | "video") {
        media::children_changed(cx, new_parent);
    }
    // A parser-set form owner stays only while the form moves with the subtree.
    let reset: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        document
            .shadow_including_descendants(node)
            .into_iter()
            .filter(|n| {
                document
                    .element(*n)
                    .and_then(|e| e.extra.as_ref()?.form)
                    .is_some_and(|form| !document.is_inclusive_descendant(form, node))
            })
            .collect()
    };
    let mut document = cx.world.document.borrow_mut();
    for id in reset {
        if let Some(extra) = document.element_mut(id).and_then(|e| e.extra.as_deref_mut()) {
            extra.form = None;
        }
    }
    drop(document);
    let sheets: Vec<NodeId> = {
        let document = cx.world.document.borrow();
        if !document.is_connected(node) {
            Vec::new()
        } else {
            document
                .shadow_including_descendants(node)
                .into_iter()
                .filter(|n| matches!(shared_name(cx, *n).as_str(), "style" | "link"))
                .filter(|n| cx.world.window_for(*n).is_some())
                .collect()
        }
    };
    for sheet in sheets {
        cx.view_of(sheet).sheets_changed();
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
    sheet_instruction(cx, node);
    match shared_name(cx, node).as_str() {
        "link" | "style" => cx.view_of(node).sheets_changed(),
        "iframe" | "frame" => navigable::disconnected(cx, node),
        "dialog" => overlays::dialog::removed(cx, node),
        "audio" | "video" => media::disconnected(cx, node),
        _ => {}
    }
    overlays::popover::removed(cx, node);
}

/// The children of a node changed, or the text of one.
pub fn children_changed(cx: &mut Cx, node: NodeId) {
    match shared_name(cx, node).as_str() {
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
        "style" => loads::style_changed(cx, node),
        "audio" | "video" => media::children_changed(cx, node),
        _ => {}
    }
    shadow::content_changed(cx, node, None);
}

pub fn attribute_changed(cx: &mut Cx, node: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
    if let Some(kind) = name.strip_prefix("on") {
        handlers::attribute_changed(cx, node, kind, new);
        return;
    }
    policy::attribute_changed(cx, node, name, new);
    let element = shared_name(cx, node);
    match (element.as_str(), name) {
        ("script", "src" | "href") => {
            let connected = cx.world.document.borrow().is_connected(node);
            if connected && old.is_none() {
                script::prepare(cx, node);
            }
        }
        // Neither loads anything anew, so there is no event, which could do this again.
        ("link", "rel") if old == new => {}
        ("link", "media") if old == new || loads::is_stylesheet(cx, node) => {
            cx.view_of(node).sheets_changed()
        }
        ("link", "imagesrcset" | "imagesizes") if old != new && !loads::is_stylesheet(cx, node) => {
            loads::link_changed(cx, node)
        }
        ("link", "as" | "href" | "rel" | "media" | "disabled" | "type") => loads::link_changed(cx, node),
        ("style", "media") => cx.view_of(node).sheets_changed(),
        ("style", "type") => loads::style_changed(cx, node),
        ("", "href" | "crossorigin") if is_image(cx, node) => loads::image_changed(cx, node),
        ("", "href") if is_use(cx, node) => loads::image_changed(cx, node),
        ("input", "src" | "type") if is_image(cx, node) => loads::image_changed(cx, node),
        ("img", "src" | "srcset") => loads::image_changed(cx, node),
        ("img", "crossorigin") if old.map(credentials) != new.map(credentials) => {
            loads::image_changed(cx, node)
        }
        ("img", "referrerpolicy") => {
            let policy = |name: Option<&str>| name.and_then(ReferrerPolicy::from_name).unwrap_or_default();
            if policy(old) != policy(new) {
                loads::image_changed(cx, node);
            }
        }
        ("img", "sizes") if loads::has_choice(cx, node) => loads::image_changed(cx, node),
        ("source", "srcset" | "sizes" | "media" | "type") => {
            let picture = cx.world.document.borrow().parent(node);
            if let Some(picture) = picture {
                loads::offers_changed(cx, picture, node);
            }
        }
        ("audio" | "video", _) => {
            match name {
                "poster" if element == "video" => loads::poster_changed(cx, node),
                "loading" if element == "video" => loads::hurry(cx, node),
                _ => {}
            }
            media::attribute_changed(cx, node, name, new);
        }
        ("img" | "iframe", "loading") => loads::hurry(cx, node),
        ("iframe", "src" | "srcdoc") | ("frame", "src") => navigable::source_changed(cx, node, name),
        ("iframe" | "frame", "name") => {
            if let Some(navigable) = cx.world.navigable_in(node) {
                new.unwrap_or("").clone_into(&mut navigable.name.borrow_mut());
            }
        }
        ("canvas", "width" | "height") => canvas::resized(cx, node),
        ("details", "open") => elements::details_toggled(cx, node, old.is_some(), new.is_some()),
        ("details", "name") => elements::details_connected(cx, node),
        ("dialog", "open") => overlays::dialog::open_changed(cx, node, old.is_some(), new.is_some()),
        _ => {}
    }
    reflect::attribute_changed(cx, node, name);
    if name == "popover" && !element.is_empty() {
        overlays::popover::attribute_changed(cx, node, old, new);
    }
    if name == "slot" {
        let host = cx.world.document.borrow().parent(node);
        if let Some(host) = host {
            for slot in [old, new] {
                shadow::content_changed(cx, host, Some(slot.unwrap_or("")));
            }
        }
    }
}
