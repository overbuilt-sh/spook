//! Turning markup into nodes and back:
//! <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html>

use super::custom_elements::registry::{self, is_boundary};
use super::elements;
use super::history;
use super::policy;
use super::sanitizer;
use super::script::{self, AnyParser};
use super::selectedcontent;
use super::trusted_types::{self, Kind};
use crate::dom::{document::new_document, mutation, node::locate_namespace};
use crate::embedder;
use crate::webidl::Member::{self, Attr, Method, Static};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Element, Mode, Namespace, NodeData, NodeId};
use spook_html::Options;
use spook_html::sanitizer::Config;
use spook_js::{JsResult, Value};
use std::rc::Rc;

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
        // DOMParser creates a Document even when its parsing mode is XML.
        let interface = cx.world.interface_id("Document");
        Ok(cx.world.clone().wrap_as(cx.vm, document, interface, None))
    })]);

/// A document of its own that has the address of another one.
pub fn parse_for(cx: &mut Cx, text: &str, kind: &str, is_html: bool, from: NodeId) -> NodeId {
    let document = parse_document(cx, text, kind, is_html, false, from, None).0;
    let url = cx.world.info(from).url.borrow().clone();
    *cx.world.info(document).url.borrow_mut() = url;
    document
}

/// The same without a document if XML is not well-formed, for those who are not
/// told what is wrong.
pub fn parse_well_formed(cx: &mut Cx, text: &str, kind: &str, is_html: bool, from: NodeId) -> Option<NodeId> {
    let (document, is_well_formed) = parse_document(cx, text, kind, is_html, false, from, None);
    is_well_formed.then_some(document)
}

/// Returns whether it is well-formed, too.
fn parse_document(
    cx: &mut Cx,
    text: &str,
    kind: &str,
    is_html: bool,
    shadow_roots: bool,
    from: NodeId,
    allowed: Option<&Config>,
) -> (NodeId, bool) {
    let document = new_document(cx, !is_html, kind, Some(from));
    let mut is_well_formed = true;
    {
        let mut tree = cx.world.document.borrow_mut();
        if is_html {
            let mut parser =
                spook_html::Parser::new(text, document, Options { shadow_roots, scripting: false });
            while parser.run(&mut tree) != spook_html::Step::Done {}
            if let Some(allowed) = allowed {
                spook_html::sanitizer::sanitize(&mut tree, document, allowed);
            }
        } else {
            let mut parser = spook_html::XmlParser::new(text, document);
            while parser.run(&mut tree) != spook_html::Step::Done {}
            if let Some(error) = parser.error {
                is_well_formed = false;
                show_error(&mut tree, document, error);
            }
        }
    }
    settle(cx, document, document);
    elements::details_parsed(cx, document);
    selectedcontent::parsed(cx, document, true);
    (document, is_well_formed)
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
    let mut roots = vec![(root, owner)];
    while let Some((root, owner)) = roots.pop() {
        for node in tree.shadow_including_descendants(root) {
            tree.set_owner(node, owner);
            if let Some(content) = tree.element(node).and_then(|e| e.extra.as_ref()?.content) {
                roots.push((content, tree.template_owner(owner)));
            }
            // Saying that something changes costs more than all of this, and next
            // to nothing does.
            let changes = |e: &Element| e.name == "script" || e.extra.is_some();
            if !tree.element(node).is_some_and(changes) {
                continue;
            }
            let Some(element) = tree.element_mut(node) else { continue };
            if element.name == "script" {
                element.extra_mut().already_started = true;
            }
            if let Some(extra) = element.extra.as_deref_mut() {
                extra.parser_inserted = false;
            }
        }
    }
}

/// Parses markup as it would be inside of an element:
/// <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-parsing-algorithm-steps>
pub fn parse_fragment(cx: &mut Cx, context: NodeId, markup: &str, shadow_roots: bool) -> JsResult<NodeId> {
    parse_within(cx, context, context, markup, shadow_roots, None)
}

/// The same for what goes into a `holder`, which is a shadow root if it is not
/// the context itself. The custom elements are those that this knows. What is
/// not `allowed` is gone before anything else sees it.
fn parse_within(
    cx: &mut Cx,
    context: NodeId,
    holder: NodeId,
    markup: &str,
    shadow_roots: bool,
    allowed: Option<&Config>,
) -> JsResult<NodeId> {
    let (element, owner, is_xml) = {
        let document = cx.world.document.borrow();
        let element = document.element(context).cloned().unwrap_or_else(|| Element::new("body", Vec::new()));
        (element, document.owner(context), document.kind(context).xml)
    };
    let target = if element.is_html("template") {
        cx.world.document.borrow_mut().template_owner(owner)
    } else {
        owner
    };
    // Only `setHTML` and `setHTMLUnsafe` take shadow roots, and they always read HTML.
    let fragment = if is_xml && !shadow_roots {
        let declarations = declarations(cx, context);
        let mut tree = cx.world.document.borrow_mut();
        let outer = tree.set_current(target);
        let result = spook_html::parse_xml_fragment(&mut tree, &declarations, markup);
        tree.set_current(outer);
        drop(tree);
        match result {
            Ok(fragment) => fragment,
            Err(error) => return cx.throw("SyntaxError", error),
        }
    } else {
        let options = Options {
            shadow_roots,
            // None do in what templates have.
            scripting: !element.is_html("template") && scripts_run(cx, context),
        };
        let mut tree = cx.world.document.borrow_mut();
        let outer = tree.set_current(target);
        let fragment = spook_html::parse_fragment(&mut tree, &element, markup, options);
        if let Some(allowed) = allowed {
            spook_html::sanitizer::sanitize(&mut tree, fragment, allowed);
        }
        tree.set_current(outer);
        fragment
    };
    settle(cx, fragment, target);
    selectedcontent::parsed(cx, fragment, false);
    if cx.world.info(owner).policies().has_csp() {
        let nodes = cx.world.document.borrow().shadow_including_descendants(fragment);
        nodes.into_iter().for_each(|node| policy::check_attributes(cx, node));
    }
    if !element.is_html("template") {
        registry::parsed(cx, holder, fragment);
    }
    // Connected insertions already enqueue upgrades. Markup parsed into an
    // ordinary detached element also uses its document's registry.
    if !element.is_html("template") {
        super::custom_elements::parsed_fragment(cx, context, fragment);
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
        for attribute in &element.attributes {
            if attribute.namespace.as_deref() != Some(Namespace::XMLNS) {
                continue;
            }
            if attribute.name == "xmlns" {
                found.push((String::new(), attribute.value.clone()));
            } else if attribute.prefix() == Some("xmlns") {
                found.push((attribute.local_name().to_owned(), attribute.value.clone()));
            }
        }
        // As in lookupNamespaceURI, the element's own non-null namespace
        // wins over an attribute for the same prefix. The parser looks back
        // from the last binding, and a null namespace adds no binding.
        if let Some(uri) = element.namespace.uri() {
            let prefix = element.prefix.as_deref().unwrap_or("");
            found.push((prefix.to_owned(), uri.to_owned()));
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
    // What this keeps is harmless, so that it takes any text.
    Method("setHTML", 1, |cx| {
        let (node, markup) = (cx.this_node()?, cx.string(0)?);
        let allowed = sanitizer::for_options(cx, 1, true)?;
        let is_script =
            |e: &Element| e.name == "script" && matches!(e.namespace, Namespace::Html | Namespace::Svg);
        if cx.world.document.borrow().element(node).is_some_and(is_script) {
            return Ok(Value::Undefined);
        }
        let fragment = parse_within(cx, node, node, &markup, true, allowed.as_ref())?;
        let target = inside(cx, node);
        mutation::replace_all(cx, target, Some(fragment));
        Ok(Value::Undefined)
    }),
    Method("setHTMLUnsafe", 1, |cx| {
        let node = cx.this_node()?;
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "Element setHTMLUnsafe")?;
        let allowed = sanitizer::for_options(cx, 1, false)?;
        let fragment = parse_within(cx, node, node, &markup, true, allowed.as_ref())?;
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
            set_shadow(cx, node, &markup, false, None)
        },
    ),
    Method("setHTML", 1, |cx| {
        let (node, markup) = (cx.this_node()?, cx.string(0)?);
        let allowed = sanitizer::for_options(cx, 1, true)?;
        set_shadow(cx, node, &markup, true, allowed.as_ref())
    }),
    Method("setHTMLUnsafe", 1, |cx| {
        let node = cx.this_node()?;
        let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, "ShadowRoot setHTMLUnsafe")?;
        let allowed = sanitizer::for_options(cx, 1, false)?;
        set_shadow(cx, node, &markup, true, allowed.as_ref())
    }),
    Method("getHTML", 0, get_html),
];

fn set_shadow(
    cx: &mut Cx,
    root: NodeId,
    markup: &str,
    shadow_roots: bool,
    allowed: Option<&Config>,
) -> JsResult {
    let host = crate::dom::shadow::host_of(&cx.world.document.borrow(), root).unwrap_or(root);
    let fragment = parse_within(cx, host, root, markup, shadow_roots, allowed)?;
    mutation::replace_all(cx, root, Some(fragment));
    Ok(Value::Undefined)
}

/// Whether scripts run in the document of a node.
fn scripts_run(cx: &Cx, node: NodeId) -> bool {
    cx.world.window_for(node).is_some_and(|window| window.scripts_run())
}

pub fn serialize_children(cx: &mut Cx, node: NodeId) -> JsResult<String> {
    let markup = {
        let document = cx.world.document.borrow();
        if !document.kind(node).xml {
            let marks = |n| is_boundary(cx, n);
            return Ok(spook_html::serialize_children(&document, node, &|_| false, &marks, &|n| {
                scripts_run(cx, n)
            }));
        }
        let context = crate::dom::shadow::host_of(&document, node).unwrap_or(node);
        let default = locate_namespace(&document, context, None).is_some();
        document
            .children(inside(cx, node))
            .map(|n| spook_html::serialize_xml_fragment(&document, n, default))
            .collect::<Result<String, _>>()
    };
    match markup {
        Ok(markup) => Ok(markup),
        Err(error) => cx.throw("InvalidStateError", error),
    }
}

fn serialize_node(cx: &mut Cx, node: NodeId) -> JsResult<String> {
    let markup = {
        let document = cx.world.document.borrow();
        if !document.kind(node).xml {
            let marks = |n| is_boundary(cx, n);
            return Ok(spook_html::serialize(&document, node, &|_| false, &marks, &|n| scripts_run(cx, n)));
        }
        let default = document.parent_element(node).and_then(|p| locate_namespace(&document, p, None));
        spook_html::serialize_xml_fragment(&document, node, default.is_some())
    };
    match markup {
        Ok(markup) => Ok(markup),
        Err(error) => cx.throw("InvalidStateError", error),
    }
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
        spook_html::serialize_children(&document, node, &shows, &|n| is_boundary(cx, n), &|n| {
            scripts_run(cx, n)
        })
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
    let text = cx.string(0)?;
    let allowed = sanitizer::for_options(cx, 1, true)?;
    let from = cx.window().document.get();
    let (document, _) = parse_document(cx, &text, "text/html", true, true, from, allowed.as_ref());
    cx.wrap(document)
});

/// `Document.parseHTMLUnsafe(markup, options)`
pub const PARSE_UNSAFE: Member = Static("parseHTMLUnsafe", 1, |cx| {
    let text = trusted_types::argument(cx, None, Kind::Html, 0, "Document parseHTMLUnsafe")?;
    let allowed = sanitizer::for_options(cx, 1, false)?;
    let from = cx.window().document.get();
    let (document, _) = parse_document(cx, &text, "text/html", true, true, from, allowed.as_ref());
    cx.wrap(document)
});

fn check_stream(cx: &mut Cx, node: NodeId) -> JsResult<()> {
    if cx.world.document.borrow().kind(node).xml {
        return cx.throw("InvalidStateError", "XML documents cannot be written to");
    }
    if cx.world.window_for(node).is_some_and(|w| w.scripts.constructing_element()) {
        return cx.throw("InvalidStateError", "The parser is constructing a custom element");
    }
    Ok(())
}

/// <https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-open-steps>
pub fn document_open(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    if cx.arg_count() > 2 {
        let Some(window) = cx.world.window_for(node) else {
            return cx.throw("InvalidAccessError", "The document has no window");
        };
        return cx.in_realm(window.realm, super::navigable::open);
    }
    check_stream(cx, node)?;
    if let Some(window) = cx.world.window_for(node) {
        let writer = cx.entry();
        if writer.origin != window.origin {
            return cx.throw("SecurityError", "The document has another origin");
        }
        if !window.scripts.is_nested() && !window.scripts.aborted.get() {
            open(cx, node, &writer);
        }
    } else {
        open_unseen(cx, node);
    }
    Ok(cx.this)
}

/// Takes the listeners from a document and all that is in it, and from its window.
fn forget_listeners(cx: &mut Cx, node: NodeId, window: Option<&crate::window::Window>) {
    let listening = cx.world.document.borrow().shadow_including_descendants(node);
    let nodes = listening.into_iter().filter_map(|n| cx.world.wrapper(n).map(Value::from));
    let window = window.map(|window| window.this.into());
    for target in nodes.chain(window).collect::<Vec<_>>() {
        cx.forget_listeners(target);
    }
}

/// The same for a document that no window shows, such as one that a script
/// made or that of a frame that is gone. No script in there ever runs.
fn open_unseen(cx: &mut Cx, node: NodeId) {
    let is_own = |window: &&Rc<crate::window::Window>| window.document.get() == node;
    let window = cx.world.windows.borrow().iter().flatten().find(is_own).cloned();
    forget_listeners(cx, node, window.as_deref());
    mutation::replace_all(cx, node, None);
    cx.world.document.borrow_mut().set_mode(node, Mode::NoQuirks);
    let info = cx.world.info(node);
    let parser = spook_html::Parser::open(node, Options { shadow_roots: true, scripting: false });
    *info.stream.borrow_mut() = Some(Box::new(parser));
    info.ready.set(script::ReadyState::Loading);
}

/// Changes the stream of such a document, and parses what is there. Returns
/// whether it has one.
fn feed_unseen(cx: &mut Cx, node: NodeId, change: impl FnOnce(&mut spook_html::Parser)) -> bool {
    use spook_html::Step;
    let info = cx.world.info(node);
    {
        let mut stream = info.stream.borrow_mut();
        let Some(parser) = stream.as_mut() else { return false };
        change(parser);
    }
    loop {
        let (step, changes) = {
            let mut stream = info.stream.borrow_mut();
            let Some(parser) = stream.as_mut() else { break };
            let mut tree = cx.world.document.borrow_mut();
            let outer = tree.set_current(node);
            let result = parser.run_unseen(&mut tree, !cx.world.observers.is_empty());
            tree.set_current(outer);
            result
        };
        script::note_changes(cx, changes);
        match step {
            Step::Done | Step::Starved => break,
            Step::Moves(node) => mutation::leaving(cx, node),
            _ => {}
        }
    }
    settle(cx, node, node);
    true
}

/// Whether the stream created here is still the one document.write can use.
fn open(cx: &mut Cx, node: NodeId, writer: &Rc<crate::window::Window>) -> bool {
    let Some(window) = cx.world.window_for(node) else { return false };
    let active = || super::navigation::is_active(&window) && window.document.get() == node;
    if !active() || !super::navigation::is_active(writer) || window.is_unloading() {
        return false;
    }
    // Abort listeners see the old document. They can remove the frame, open
    // another stream, or add listeners which must be erased with the old ones.
    let previous = window.scripts.rewrites.get();
    // What it loads only ends with a navigation, which nobody wants anymore.
    let was_going = window.navigable.is_going();
    super::navigable::stop(cx, &window.navigable);
    if was_going && active() && window.scripts.rewrites.get() == previous {
        cx.in_realm(window.realm, |cx| {
            super::event_source::stop(cx);
            crate::fetch::streaming::stop(cx);
        });
    }
    if window.scripts.is_announced.get() {
        window.scripts.is_muted.set(true);
    }
    if !active() || !super::navigation::is_active(writer) || window.scripts.rewrites.get() != previous {
        return false;
    }
    // Replacing the subtree can remove a descendant writer. Retain its
    // document information rather than looking up a potentially gone realm.
    let source = cx.world.info(writer.document.get());
    let stream = previous.wrapping_add(1);
    window.scripts.rewrites.set(stream);
    // The parser that is there may only wait, for a script or for the network.
    window.scripts.abandon(&cx.world);
    window.view.look_ahead(None);
    forget_listeners(cx, node, Some(&window));
    mutation::replace_all(cx, node, None);
    cx.world.document.borrow_mut().set_mode(node, Mode::NoQuirks);
    if !active() || window.scripts.rewrites.get() != stream {
        return false;
    }
    // A URL-only replacement inherits classic state, but gets fresh Navigation
    // API state and identity even when the URL did not change.
    let mut url = source.url.borrow().clone();
    if writer.document.get() != node {
        url.set_fragment(None);
        *cx.world.info(node).base.borrow_mut() = None;
    }
    cx.in_realm(window.realm, |cx| {
        history::update(cx, url, &embedder::Kind::Replace, None, None, history::Change::Address);
    });
    if !active() || window.scripts.rewrites.get() != stream {
        return false;
    }
    let parser = spook_html::Parser::open(node, Options { shadow_roots: true, scripting: true });
    script::start(&cx.world, &window, AnyParser::Html(Box::new(parser)));
    window.scripts.opened.set(true);
    // Replacement markup does not come from the response at this address.
    window.scripts.can_restore_edits.set(false);
    window.navigable.is_initial.set(false);
    cx.world.info(node).ready.set(script::ReadyState::Loading);
    true
}

pub fn document_close(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    check_stream(cx, node)?;
    if let Some(window) = cx.world.window_for(node) {
        cx.in_realm(window.realm, script::close);
    } else if feed_unseen(cx, node, spook_html::Parser::close) {
        let info = cx.world.info(node);
        info.stream.take();
        info.ready.set(script::ReadyState::Complete);
        elements::details_parsed(cx, node);
        selectedcontent::parsed(cx, node, true);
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
    check_stream(cx, node)?;
    let Some(window) = cx.world.window_for(node) else {
        if cx.world.info(node).stream.borrow().is_none() {
            open_unseen(cx, node);
        }
        feed_unseen(cx, node, |parser| parser.write(&text));
        return Ok(Value::Undefined);
    };
    let writer = cx.entry();
    if writer.origin != window.origin {
        return cx.throw("SecurityError", "The document has another origin");
    }
    cx.in_realm(window.realm, |cx| {
        if !script::write(cx, &text)
            && !window.scripts.is_nested()
            && script::may_write(cx)
            && open(cx, node, &writer)
        {
            script::write(cx, &text);
        }
    });
    Ok(Value::Undefined)
}
