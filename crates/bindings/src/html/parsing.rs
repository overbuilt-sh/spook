//! Turning markup into nodes and back:
//! <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html>

use super::policy;
use super::sanitizer;
use super::script::{self, AnyParser};
use super::trusted_types::{self, Kind};
use crate::dom::{document::new_document, mutation};
use crate::webidl::Member::{self, Attr, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Element, NodeData, NodeId};
use spook_html::Options;
use spook_html::sanitizer::Config;
use spook_js::{JsResult, Value};
use std::sync::Arc;

/// The document of the window that made a parser.
struct MadeBy(NodeId);

impl State for MadeBy {}

pub const DOM_PARSER: Interface = interface("DOMParser")
    .constructor(0, |cx| cx.construct(MadeBy(cx.window().document.get())))
    .members(&[Method("parseFromString", 2, |cx| {
        let (given, kind) = (trusted_types::given(cx, cx.arg(0))?, cx.string(1)?);
        let is_html = match kind.as_str() {
            "text/html" => true,
            "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => false,
            _ => return cx.type_error("There is no parser for this type"),
        };
        let from = cx.state::<MadeBy>()?.0;
        let sink = "DOMParser parseFromString";
        let text = trusted_types::check(cx, Some(from), Kind::Html, given, sink)?;
        let document = parse_for(cx, &text, &kind, is_html, from);
        cx.wrap(document)
    })]);

/// A document of its own that has the address of another one.
pub fn parse_for(cx: &mut Cx, text: &str, kind: &str, is_html: bool, from: NodeId) -> NodeId {
    let document = parse_document(cx, text, kind, is_html, false, from, None);
    let url = cx.world.info(from).url.borrow().clone();
    *cx.world.info(document).url.borrow_mut() = url;
    document
}

#[allow(clippy::too_many_arguments)]
fn parse_document(
    cx: &mut Cx,
    text: &str,
    kind: &str,
    is_html: bool,
    shadow_roots: bool,
    from: NodeId,
    sanitizer: Option<Config>,
) -> NodeId {
    let document = new_document(cx, !is_html, kind, Some(from));
    {
        let mut tree = cx.world.document.borrow_mut();
        if is_html {
            let options = Options { shadow_roots, scripting: false, sanitizer: sanitizer.map(Arc::new) };
            spook_html::parse_into_with(text, &mut tree, document, options);
        } else {
            let mut parser = spook_html::XmlParser::new(text, document);
            while parser.run(&mut tree) != spook_html::Step::Done {}
            if let Some(error) = parser.error {
                show_error(&mut tree, document, error);
            }
        }
    }
    settle(cx, document, document);
    document
}

/// Replaces what was read of a document that is not well-formed.
fn show_error(tree: &mut spook_dom::Document, document: NodeId, message: &str) {
    let children: Vec<NodeId> = tree.children(document).collect();
    children.into_iter().for_each(|n| tree.remove(n));
    let namespace = spook_dom::Namespace::from_uri("http://www.mozilla.org/newlayout/xml/parsererror.xml");
    let error = tree.create(NodeData::Element(Element {
        name: "parsererror".to_owned(),
        namespace,
        ..Element::default()
    }));
    let text = tree.create_text(message);
    tree.append(document, error);
    tree.append(error, text);
}

/// Gives nodes from a parser to their document, and keeps scripts from running.
fn settle(cx: &mut Cx, root: NodeId, owner: NodeId) {
    let mut tree = cx.world.document.borrow_mut();
    let mut roots = vec![root];
    while let Some(root) = roots.pop() {
        for node in tree.shadow_including_descendants(root) {
            tree.set_owner(node, owner);
            let content = tree.element(node).and_then(|e| e.extra.as_ref()?.content);
            roots.extend(content);
            if let Some(element) = tree.element_mut(node).filter(|e| e.name == "script") {
                let extra = element.extra_mut();
                extra.already_started = true;
                extra.parser_inserted = false;
            }
        }
    }
}

/// Parses markup as it would be inside of an element:
/// <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-parsing-algorithm-steps>
pub fn parse_fragment(cx: &mut Cx, context: NodeId, markup: &str, shadow_roots: bool) -> JsResult<NodeId> {
    let is_xml = cx.world.document.borrow().kind(context).xml;
    if is_xml {
        let owner = cx.world.document.borrow().owner(context);
        let declarations = declarations(cx, context);
        let fragment = {
            let result =
                spook_html::parse_xml_fragment(&mut cx.world.document.borrow_mut(), &declarations, markup);
            match result {
                Ok(fragment) => fragment,
                Err(error) => return cx.throw("SyntaxError", error),
            }
        };
        settle(cx, fragment, owner);
        if cx.world.info(owner).policies().has_csp() {
            let nodes = cx.world.document.borrow().shadow_including_descendants(fragment);
            nodes.into_iter().for_each(|node| policy::check_attributes(cx, node));
        }
        return Ok(fragment);
    }
    let scripting = cx.world.window_for(context).is_some_and(|w| w.scripts_run());
    parse_fragment_with(cx, context, markup, shadow_roots, scripting, None)
}

fn parse_fragment_with(
    cx: &mut Cx,
    context: NodeId,
    markup: &str,
    shadow_roots: bool,
    scripting: bool,
    sanitizer: Option<Config>,
) -> JsResult<NodeId> {
    let (element, owner) = {
        let document = cx.world.document.borrow();
        let element = document.element(context).cloned().unwrap_or_else(|| Element::new("body", Vec::new()));
        (element, document.owner(context))
    };
    let options = Options { shadow_roots, scripting, sanitizer: sanitizer.map(Arc::new) };
    let fragment = spook_html::parse_fragment(&mut cx.world.document.borrow_mut(), &element, markup, options);
    settle(cx, fragment, owner);
    if cx.world.info(owner).policies().has_csp() {
        let nodes = cx.world.document.borrow().shadow_including_descendants(fragment);
        nodes.into_iter().for_each(|node| policy::check_attributes(cx, node));
    }
    Ok(fragment)
}

/// The namespaces that are declared around an element.
fn declarations(cx: &Cx, node: NodeId) -> Vec<(String, String)> {
    let document = cx.world.document.borrow();
    let mut around: Vec<NodeId> = std::iter::once(node).chain(document.ancestors(node)).collect();
    around.reverse();
    let mut found = Vec::new();
    for element in around.into_iter().filter_map(|n| document.element(n)) {
        let prefix = element.prefix.as_deref().unwrap_or("").to_owned();
        found.push((prefix, element.namespace.uri().unwrap_or("").to_owned()));
        for attribute in &element.attributes {
            if attribute.name == "xmlns" {
                found.push((String::new(), attribute.value.clone()));
            } else if attribute.prefix() == Some("xmlns") {
                found.push((attribute.local_name().to_owned(), attribute.value.clone()));
            }
        }
    }
    found
}

/// The node that `innerHTML` of an element is about.
fn inside(cx: &Cx, node: NodeId) -> NodeId {
    let document = cx.world.document.borrow();
    document.element(node).and_then(|e| e.extra.as_ref()?.content).unwrap_or(node)
}

pub const ELEMENT_MARKUP: &[Member] = &[
    Attr(
        "innerHTML",
        |cx| {
            let node = cx.this_node()?;
            let html = serialize_children(cx, node)?;
            cx.new_string(&html)
        },
        |cx| {
            let node = cx.this_node()?;
            let markup = trusted_types::argument_or_empty(cx, Some(node), Kind::Html, "Element innerHTML")?;
            let fragment = parse_fragment(cx, node, &markup, false)?;
            let target = inside(cx, node);
            mutation::replace_all(cx, target, Some(fragment));
            Ok(Value::Undefined)
        },
    ),
    Attr(
        "outerHTML",
        |cx| {
            let node = cx.this_node()?;
            let html = serialize_node(cx, node)?;
            cx.new_string(&html)
        },
        |cx| {
            let node = cx.this_node()?;
            let markup = trusted_types::argument_or_empty(cx, Some(node), Kind::Html, "Element outerHTML")?;
            let parent = cx.world.document.borrow().parent(node);
            let Some(parent) = parent else { return Ok(Value::Undefined) };
            if matches!(cx.world.document.borrow().data(parent), Some(NodeData::Document(_))) {
                return cx.throw("NoModificationAllowedError", "The root element cannot be replaced");
            }
            let fragment = parse_fragment(cx, parent, &markup, false)?;
            mutation::replace(cx, parent, fragment, node)?;
            Ok(Value::Undefined)
        },
    ),
    Method("insertAdjacentHTML", 2, |cx| {
        let (node, place) = (cx.this_node()?, cx.string(0)?.to_ascii_lowercase());
        let sink = "Element insertAdjacentHTML";
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 1, sink)?;
        let (parent, first, next) = {
            let document = cx.world.document.borrow();
            (document.parent(node), document.first_child(node), document.next_sibling(node))
        };
        let outside = matches!(place.as_str(), "beforebegin" | "afterend");
        if outside {
            let is_document = parent
                .is_none_or(|p| matches!(cx.world.document.borrow().data(p), Some(NodeData::Document(_))));
            if is_document {
                return cx.throw("NoModificationAllowedError", "The element has no parent");
            }
        }
        let (target, before) = match place.as_str() {
            "beforebegin" => (parent.unwrap_or(node), Some(node)),
            "afterbegin" => (node, first),
            "beforeend" => (node, None),
            "afterend" => (parent.unwrap_or(node), next),
            _ => return cx.throw("SyntaxError", "There is no such position"),
        };
        let fragment = parse_fragment(cx, target, &markup, false)?;
        mutation::pre_insert(cx, target, fragment, before)?;
        Ok(Value::Undefined)
    }),
    Method("setHTML", 1, |cx| {
        let node = cx.this_node()?;
        if is_script(&cx.world.document.borrow(), node) {
            return Ok(Value::Undefined);
        }
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "Element setHTML")?;
        let config = sanitizer::for_options(cx, 1, true)?.unwrap_or_else(Config::default_config);
        let scripting = cx.world.window_for(node).is_some_and(|w| w.scripts_run());
        let fragment = parse_fragment_with(cx, node, &markup, true, scripting, Some(config))?;
        prepare_fragment(cx, fragment)?;
        let target = inside(cx, node);
        mutation::replace_all(cx, target, Some(fragment));
        Ok(Value::Undefined)
    }),
    Method("setHTMLUnsafe", 1, |cx| {
        let node = cx.this_node()?;
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "Element setHTMLUnsafe")?;
        let config = sanitizer::for_options(cx, 1, false)?;
        let scripting = cx.world.window_for(node).is_some_and(|w| w.scripts_run());
        let fragment = parse_fragment_with(cx, node, &markup, true, scripting, config)?;
        prepare_fragment(cx, fragment)?;
        let target = inside(cx, node);
        mutation::replace_all(cx, target, Some(fragment));
        Ok(Value::Undefined)
    }),
    Method("getHTML", 0, get_html),
];

pub const SHADOW_MARKUP: &[Member] = &[
    Attr(
        "innerHTML",
        |cx| {
            let node = cx.this_node()?;
            let html = serialize_children(cx, node)?;
            cx.new_string(&html)
        },
        |cx| {
            let node = cx.this_node()?;
            let markup =
                trusted_types::argument_or_empty(cx, Some(node), Kind::Html, "ShadowRoot innerHTML")?;
            set_shadow(cx, node, &markup, false)
        },
    ),
    Method("setHTML", 1, |cx| {
        let node = cx.this_node()?;
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "ShadowRoot setHTML")?;
        let config = sanitizer::for_options(cx, 1, true)?.unwrap_or_else(Config::default_config);
        set_shadow_with(cx, node, &markup, Some(config))
    }),
    Method("setHTMLUnsafe", 1, |cx| {
        let node = cx.this_node()?;
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "ShadowRoot setHTMLUnsafe")?;
        let config = sanitizer::for_options(cx, 1, false)?;
        set_shadow_with(cx, node, &markup, config)
    }),
    Method("getHTML", 0, get_html),
];

fn set_shadow(cx: &mut Cx, root: NodeId, markup: &str, shadow_roots: bool) -> JsResult {
    let host = crate::dom::shadow::host_of(&cx.world.document.borrow(), root).unwrap_or(root);
    let fragment = parse_fragment(cx, host, markup, shadow_roots)?;
    mutation::replace_all(cx, root, Some(fragment));
    Ok(Value::Undefined)
}

/// Runs the constructors of custom elements that were parsed into a fragment,
/// before it is inserted.
fn prepare_fragment(cx: &mut Cx, fragment: NodeId) -> JsResult<()> {
    let nodes = cx.world.document.borrow().shadow_including_descendants(fragment);
    for node in nodes {
        super::custom_elements::created(cx, node);
    }
    Ok(())
}

fn set_shadow_with(cx: &mut Cx, root: NodeId, markup: &str, sanitizer: Option<Config>) -> JsResult {
    let host = crate::dom::shadow::host_of(&cx.world.document.borrow(), root).unwrap_or(root);
    let scripting = cx.world.window_for(host).is_some_and(|w| w.scripts_run());
    let fragment = parse_fragment_with(cx, host, markup, true, scripting, sanitizer)?;
    prepare_fragment(cx, fragment)?;
    mutation::replace_all(cx, root, Some(fragment));
    Ok(Value::Undefined)
}

fn is_script(document: &spook_dom::Document, node: NodeId) -> bool {
    document.element(node).is_some_and(|element| {
        matches!(element.namespace, spook_dom::Namespace::Html | spook_dom::Namespace::Svg)
            && element.name == "script"
    })
}

pub fn serialize_children(cx: &mut Cx, node: NodeId) -> JsResult<String> {
    let document = cx.world.document.borrow();
    if !document.kind(node).xml {
        return Ok(spook_html::serialize_children(&document, node, &|_| false));
    }
    Ok(document.children(node).map(|n| spook_html::serialize_xml(&document, n)).collect())
}

fn serialize_node(cx: &mut Cx, node: NodeId) -> JsResult<String> {
    let document = cx.world.document.borrow();
    Ok(if document.kind(node).xml {
        spook_html::serialize_xml(&document, node)
    } else {
        spook_html::serialize(&document, node, &|_| false)
    })
}

fn get_html(cx: &mut Cx) -> JsResult {
    let (node, dict) = (cx.this_node()?, cx.dict(0)?);
    let serializable = cx.member_bool(dict, "serializableShadowRoots")?;
    let roots = match cx.member(dict, "shadowRoots")? {
        Some(list) => cx.vm.values_of(list)?.into_iter().filter_map(|v| cx.node_of(v)).collect(),
        None => Vec::new(),
    };
    let html = {
        let document = cx.world.document.borrow();
        let shows = |root: NodeId| {
            roots.contains(&root)
                || (serializable
                    && matches!(document.data(root), Some(NodeData::ShadowRoot { options, .. }) if options.serializable))
        };
        spook_html::serialize_children(&document, node, &shows)
    };
    cx.new_string(&html)
}

/// `range.createContextualFragment(markup)`. Scripts in it do run.
pub fn contextual_fragment(cx: &mut Cx) -> JsResult {
    let range = crate::dom::range::this(cx)?;
    let sink = "Range createContextualFragment";
    let markup = trusted_types::argument(cx, Some(range.start.get().0), Kind::Html, 0, sink)?;
    let start = range.start.get().0;
    let context = {
        let document = cx.world.document.borrow();
        let element =
            if document.element(start).is_some() { Some(start) } else { document.parent_element(start) };
        element.filter(|n| document.kind(*n).xml || document.element(*n).is_some_and(|e| !e.is_html("html")))
    };
    let context = match context {
        Some(context) => context,
        None => mutation::create_in(cx, start, NodeData::Element(Element::new("body", Vec::new()))),
    };
    let fragment = parse_fragment(cx, context, &markup, false)?;
    let mut tree = cx.world.document.borrow_mut();
    for node in tree.shadow_including_descendants(fragment) {
        let text = tree.children(node).filter_map(|n| tree.text(n)).collect::<String>();
        if let Some(element) = tree.element_mut(node).filter(|e| e.name == "script") {
            let extra = element.extra_mut();
            extra.already_started = false;
            extra.trusted_text = Some(text.into());
        }
    }
    drop(tree);
    cx.wrap(fragment)
}

pub const XML_SERIALIZER: Interface = interface("XMLSerializer")
    .constructor(0, |cx| cx.construct(()))
    .members(&[Method("serializeToString", 1, |cx| {
        let node = cx.node(0)?;
        let xml = spook_html::serialize_xml(&cx.world.document.borrow(), node);
        cx.new_string(&xml)
    })]);

/// `Document.parseHTML(markup, options)`
pub const PARSE_HTML: Member = Static("parseHTML", 1, |cx| {
    let text = trusted_types::argument(cx, None, Kind::Html, 0, "Document parseHTML")?;
    let config = sanitizer::for_options(cx, 1, true)?.unwrap_or_else(Config::default_config);
    let from = cx.window().document.get();
    let document = parse_document(cx, &text, "text/html", true, true, from, Some(config));
    cx.wrap(document)
});

/// `Document.parseHTMLUnsafe(markup)`
pub const PARSE_UNSAFE: Member = Static("parseHTMLUnsafe", 1, |cx| {
    let text = trusted_types::argument(cx, None, Kind::Html, 0, "Document parseHTMLUnsafe")?;
    let config = sanitizer::for_options(cx, 1, false)?;
    let from = cx.window().document.get();
    let document = parse_document(cx, &text, "text/html", true, true, from, config);
    cx.wrap(document)
});

/// <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-open-steps>
pub fn document_open(cx: &mut Cx) -> JsResult {
    if cx.arg_count() > 2 {
        return Ok(Value::Null);
    }
    let node = cx.this_node()?;
    if cx.world.document.borrow().kind(node).xml {
        return cx.throw("InvalidStateError", "XML documents cannot be written to");
    }
    if cx.world.window_for(node).is_some_and(|w| !w.scripts.is_parsing()) {
        open(cx, node);
    }
    Ok(cx.this)
}

fn open(cx: &mut Cx, node: NodeId) {
    let mut listening: Vec<NodeId> = vec![node];
    listening.extend(cx.world.document.borrow().descendants(node));
    let window = cx.world.window_for(node).map(|window| window.this.into());
    let nodes = listening.into_iter().filter_map(|n| cx.world.wrapper(n).map(Value::from));
    for target in nodes.chain(window).collect::<Vec<_>>() {
        cx.forget_listeners(target);
    }
    mutation::replace_all(cx, node, None);
    if let Some(window) = cx.world.window_for(node) {
        super::navigable::stop(cx, &window.navigable);
    }
    let parser =
        spook_html::Parser::open(node, Options { shadow_roots: true, scripting: true, ..Options::default() });
    if let Some(window) = cx.world.window_for(node) {
        script::start(&cx.world, &window, AnyParser::Html(Box::new(parser)));
        window.scripts.opened.set(true);
        window.navigable.is_initial.set(false);
    }
    cx.world.info(node).ready.set(script::ReadyState::Loading);
}

pub fn document_close(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx.world.document.borrow().kind(node).xml {
        return cx.throw("InvalidStateError", "XML documents cannot be written to");
    }
    if let Some(window) = cx.world.window_for(node) {
        cx.in_realm(window.realm, script::close);
    }
    Ok(Value::Undefined)
}

pub fn document_write(cx: &mut Cx, line: bool) -> JsResult {
    let node = cx.this_node()?;
    let (mut text, mut is_trusted) = (String::new(), true);
    for argument in cx.args() {
        let given = trusted_types::given(cx, argument)?;
        text.push_str(&given.text);
        is_trusted &= given.kind == Some(Kind::Html);
    }
    if !is_trusted {
        let sink = if line { "Document writeln" } else { "Document write" };
        text = trusted_types::check(cx, Some(node), Kind::Html, text.into(), sink)?;
    }
    if line {
        text.push('\n');
    }
    if cx.world.document.borrow().kind(node).xml {
        return cx.throw("InvalidStateError", "XML documents cannot be written to");
    }
    let Some(window) = cx.world.window_for(node) else { return Ok(Value::Undefined) };
    cx.in_realm(window.realm, |cx| {
        if !script::write(cx, &text) && !window.scripts.is_parsing() && script::may_write(cx) {
            open(cx, node);
            script::write(cx, &text);
        }
    });
    Ok(Value::Undefined)
}
