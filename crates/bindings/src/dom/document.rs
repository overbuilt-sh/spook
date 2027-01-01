//! <https://dom.spec.whatwg.org/#interface-document> and
//! <https://html.spec.whatwg.org/multipage/dom.html#the-document-object>

use super::collection::{self, Owner};
use super::{element, events, mutation, names, parent_node, range, traversal, xpath};
use crate::cssom::{fonts, sheets};
use crate::editing;
use crate::html::trusted_types::{self, Kind};
use crate::html::{cookies, custom_elements, focus, handlers, parsing, script};
use crate::webidl::Member::{self, Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use spook_dom::{Attribute, Document, DocumentKind, Element, Mode, Namespace, NodeData, NodeId};
use spook_js::{JsResult, Value};

pub const DOCUMENT_FRAGMENT: Interface = interface("DocumentFragment")
    .extends("Node")
    .constructor(0, super::character_data::construct_fragment)
    .mixins(&[parent_node::PARENT_NODE, parent_node::BY_ID])
    .unscopable(parent_node::PARENT_UNSCOPABLE);

pub const DOCUMENT_TYPE: Interface = interface("DocumentType")
    .extends("Node")
    .members(&[
        Get("name", |cx| doctype(cx, 0)),
        Get("publicId", |cx| doctype(cx, 1)),
        Get("systemId", |cx| doctype(cx, 2)),
    ])
    .mixins(&[parent_node::CHILD_NODE])
    .unscopable(parent_node::CHILD_UNSCOPABLE);

fn doctype(cx: &mut Cx, part: usize) -> JsResult {
    let node = cx.this_node()?;
    let text = match cx.world.document.borrow().data(node) {
        Some(NodeData::Doctype { name, public_id, system_id }) => [name, public_id, system_id][part].clone(),
        _ => String::new(),
    };
    cx.new_string(&text)
}

/// It only tells that addresses can name text to go to:
/// <https://wicg.github.io/scroll-to-text-fragment/#feature-detectability>
pub const FRAGMENT_DIRECTIVE: Interface = interface("FragmentDirective");

pub const DOM_IMPLEMENTATION: Interface = interface("DOMImplementation").members(&[
    Method("createDocumentType", 3, |cx| {
        let (name, public_id, system_id) = (cx.string(0)?, cx.string(1)?, cx.string(2)?);
        if name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '>')) {
            return cx.throw("InvalidCharacterError", "The name is not valid");
        }
        let owner = cx.state::<Owner>()?.0;
        let Some(document) = cx.node_of(owner) else { return cx.type_error("Illegal invocation") };
        let node = mutation::create_in(cx, document, NodeData::Doctype { name, public_id, system_id });
        cx.wrap(node)
    }),
    Method("createDocument", 2, |cx| {
        let (namespace, name) = (cx.nullable_string(0)?, cx.string_not_null(1)?);
        let doctype = cx.nullable_node(2)?;
        let origin = cx.state::<Owner>()?.0;
        let kind = match namespace.as_deref() {
            Some(Namespace::HTML) => "application/xhtml+xml",
            Some(Namespace::SVG) => "image/svg+xml",
            _ => "application/xml",
        };
        let document = new_document(cx, true, kind, cx.node_of(origin));
        if let Some(doctype) = doctype {
            mutation::pre_insert(cx, document, doctype, None)?;
        }
        if !name.is_empty() {
            let data = element_ns(cx, namespace, &name)?;
            let root = mutation::create_in(cx, document, NodeData::Element(data));
            mutation::pre_insert(cx, document, root, None)?;
        }
        cx.wrap(document)
    }),
    Method("createHTMLDocument", 0, |cx| {
        let title = if cx.has(0) { Some(cx.string(0)?) } else { None };
        let origin = cx.state::<Owner>()?.0;
        let document = new_document(cx, false, "text/html", cx.node_of(origin));
        let doctype =
            NodeData::Doctype { name: "html".to_owned(), public_id: String::new(), system_id: String::new() };
        let mut tree = cx.world.document.borrow_mut();
        let mut add = |parent: NodeId, data: NodeData| {
            let node = tree.create(data);
            tree.set_owner(node, document);
            tree.append(parent, node);
            node
        };
        let element = |name: &str| NodeData::Element(Element::new(name, Vec::new()));
        add(document, doctype);
        let html = add(document, element("html"));
        let head = add(html, element("head"));
        if let Some(title) = title {
            let node = add(head, element("title"));
            add(node, NodeData::Text(title));
        }
        add(html, element("body"));
        drop(tree);
        cx.wrap(document)
    }),
    Method("hasFeature", 0, |_| Ok(Value::TRUE)),
]);

/// A document that no window shows. It acts for the one it came from, but has
/// no address.
pub fn new_document(cx: &mut Cx, xml: bool, content_type: &str, from: Option<NodeId>) -> NodeId {
    let document = {
        let mut tree = cx.world.document.borrow_mut();
        let document =
            tree.create(NodeData::Document(DocumentKind { mode: Mode::NoQuirks, xml, design: false }));
        tree.set_owner(document, document);
        document
    };
    let info = cx.world.info(document);
    if let Some(from) = from {
        *info.creator.borrow_mut() = Some(cx.world.info(from).client());
        *info.policies.borrow_mut() = cx.world.info(from).policies();
    }
    content_type.clone_into(&mut info.content_type.borrow_mut());
    info.ready.set(script::ReadyState::Complete);
    document
}

pub const XML_DOCUMENT: Interface = interface("XMLDocument").extends("Document");

/// Windows of one site stay apart unless they are of one origin, so this only
/// checks what it is given:
/// <https://html.spec.whatwg.org/multipage/browsers.html#dom-document-domain>
fn domain_of(window: &Window) -> Option<String> {
    match &window.origin {
        url::Origin::Tuple(_, host, _) => Some(host.to_string()),
        url::Origin::Opaque(_) => None,
    }
}

fn set_domain(cx: &mut Cx) -> JsResult {
    let (node, domain) = (cx.this_node()?, cx.string(0)?);
    let window = cx.world.window_for(node).filter(|window| window.sandbox.is_open());
    let host = window.and_then(|window| domain_of(&window));
    let is_part = host.is_some_and(|host| {
        let is_name = host.parse::<std::net::Ipv4Addr>().is_err() && domain.contains('.');
        host == domain || (is_name && host.strip_suffix(&domain).is_some_and(|rest| rest.ends_with('.')))
    });
    if is_part { Ok(Value::Undefined) } else { cx.throw("SecurityError", "This is not a domain of the page") }
}

/// The root element, if it is an `<html>`.
fn html_element(document: &Document, node: NodeId) -> Option<NodeId> {
    root_element(document, node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("html")))
}

pub fn root_element(document: &Document, node: NodeId) -> Option<NodeId> {
    document.children(node).find(|n| document.element(*n).is_some())
}

/// The element of a document that scrolls the viewport.
pub fn scrolling_element(document: &Document, node: NodeId) -> Option<NodeId> {
    if document.kind(node).mode == Mode::Quirks { body(document, node) } else { root_element(document, node) }
}

fn child_named(document: &Document, node: NodeId, names: &[&str]) -> Option<NodeId> {
    let html = html_element(document, node)?;
    document
        .children(html)
        .find(|n| document.element(*n).is_some_and(|e| names.iter().any(|name| e.is_html(name))))
}

pub fn body(document: &Document, node: NodeId) -> Option<NodeId> {
    child_named(document, node, &["body", "frameset"])
}

/// Where a document has its colors, which is not in a `<frameset>`.
fn colored(cx: &mut Cx) -> JsResult<Option<NodeId>> {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    Ok(body(&document, node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("body"))))
}

/// <https://html.spec.whatwg.org/multipage/obsolete.html#dom-document-fgcolor>
fn color(cx: &mut Cx, attribute: &str) -> JsResult {
    let color = colored(cx)?.and_then(|body| mutation::attr(cx, body, attribute));
    cx.new_string(color.as_deref().unwrap_or(""))
}

fn set_color(cx: &mut Cx, attribute: &str) -> JsResult {
    let color = if matches!(cx.arg(0), Value::Null) { String::new() } else { cx.string(0)? };
    if let Some(body) = colored(cx)? {
        mutation::set_attr(cx, body, attribute, &color);
    }
    Ok(Value::Undefined)
}

fn head(document: &Document, node: NodeId) -> Option<NodeId> {
    child_named(document, node, &["head"])
}

/// A live collection of elements below the document.
fn elements(cx: &mut Cx, name: &'static str, filter: fn(&Element) -> bool) -> JsResult {
    cx.cached(name, |cx| {
        let node = cx.this_node()?;
        collection::live(cx, "HTMLCollection", node, false, move |document, n| {
            document.element(n).is_some_and(filter)
        })
    })
}

pub const DOCUMENT: Interface = interface("Document")
    .aliases(&["HTMLDocument"])
    .extends("Node")
    .class(|| std::rc::Rc::new(super::document_names::Named))
    .constructor(0, |cx| {
        let from = cx.window().document.get();
        let document = new_document(cx, true, "application/xml", Some(from));
        let id = cx.constructed_interface();
        let (prototype, world) = (cx.new_prototype(id)?, cx.world.clone());
        Ok(world.wrap_as(cx.vm, document, id, Some(prototype)))
    })
    .members(&[
        Get("implementation", |cx| {
            cx.cached("implementation", |cx| {
                let owner = Owner(cx.this);
                cx.create("DOMImplementation", owner)
            })
        }),
        Get("permissionsPolicy", crate::html::permissions::of_document),
        Get("fragmentDirective", |cx| {
            cx.cached("fragmentDirective", |cx| cx.create("FragmentDirective", ()))
        }),
        Get("URL", address),
        Get("documentURI", address),
        Get("compatMode", |cx| {
            let node = cx.this_node()?;
            let quirks = cx.world.document.borrow().kind(node).mode == Mode::Quirks;
            cx.new_string(if quirks { "BackCompat" } else { "CSS1Compat" })
        }),
        Get("characterSet", character_set),
        Get("charset", character_set),
        Get("inputEncoding", character_set),
        Get("contentType", |cx| {
            let node = cx.this_node()?;
            let kind = cx.world.info(node).content_type.borrow().clone();
            cx.new_string(&kind)
        }),
        Get("doctype", |cx| {
            let node = cx.this_node()?;
            let found = {
                let document = cx.world.document.borrow();
                document.children(node).find(|n| matches!(document.data(*n), Some(NodeData::Doctype { .. })))
            };
            cx.wrap_opt(found)
        }),
        Get("documentElement", |cx| {
            let node = cx.this_node()?;
            let root = root_element(&cx.world.document.borrow(), node);
            cx.wrap_opt(root)
        }),
        Get("rootElement", crate::svg::queries::root_element),
        Get("scrollingElement", |cx| {
            let node = cx.this_node()?;
            let found = scrolling_element(&cx.world.document.borrow(), node);
            cx.wrap_opt(found)
        }),
        Method("getElementsByTagName", 1, element::by_tag_name),
        Method("getElementsByTagNameNS", 2, element::by_tag_name_ns),
        Method("getElementsByClassName", 1, element::by_class_name),
        Method("getElementsByName", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            collection::live(cx, "NodeList", node, false, move |document, n| {
                document
                    .element(n)
                    .is_some_and(|e| e.namespace == Namespace::Html && e.attr("name") == Some(&name))
            })
        }),
        Method("createElement", 1, |cx| {
            let (document, name) = (cx.this_node()?, cx.string(0)?);
            if !names::is_element_name(&name) {
                return cx.throw("InvalidCharacterError", &format!("'{name}' is not a valid element name"));
            }
            let kind = cx.world.document.borrow().kind(document);
            let name = if kind.xml { name } else { name.to_ascii_lowercase() };
            let is_xhtml = *cx.world.info(document).content_type.borrow() == "application/xhtml+xml";
            let namespace = if !kind.xml || is_xhtml { Namespace::Html } else { Namespace::None };
            let data = Element { name, namespace, ..Element::default() };
            let options = cx.arg(1).as_object();
            custom_elements::create(cx, document, data, options)
        }),
        Method("createElementNS", 2, |cx| {
            let (document, namespace, name) = (cx.this_node()?, cx.nullable_string(0)?, cx.string(1)?);
            let data = element_ns(cx, namespace, &name)?;
            let options = cx.arg(2).as_object();
            custom_elements::create(cx, document, data, options)
        }),
        Method("createDocumentFragment", 0, |cx| {
            let document = cx.this_node()?;
            let node = mutation::create_in(cx, document, NodeData::Fragment);
            cx.wrap(node)
        }),
        Method("createTextNode", 1, |cx| {
            let (document, text) = (cx.this_node()?, cx.string(0)?);
            let node = mutation::create_in(cx, document, NodeData::Text(text));
            cx.wrap(node)
        }),
        Method("createCDATASection", 1, |cx| {
            let (document, text) = (cx.this_node()?, cx.string(0)?);
            if !cx.world.document.borrow().kind(document).xml {
                return cx.throw("NotSupportedError", "HTML documents have no CDATA sections");
            }
            if text.contains("]]>") {
                return cx.throw("InvalidCharacterError", "The text contains ']]>'");
            }
            let node = mutation::create_in(cx, document, NodeData::CData(text));
            cx.wrap(node)
        }),
        Method("createComment", 1, |cx| {
            let (document, text) = (cx.this_node()?, cx.string(0)?);
            let node = mutation::create_in(cx, document, NodeData::Comment(text));
            cx.wrap(node)
        }),
        Method("createProcessingInstruction", 2, |cx| {
            let (document, target, data) = (cx.this_node()?, cx.string(0)?, cx.string(1)?);
            if !spook_html::is_xml_name(&target) || data.contains("?>") {
                return cx.throw("InvalidCharacterError", "The target or data is not valid");
            }
            let node = mutation::create_in(cx, document, NodeData::ProcessingInstruction { target, data });
            cx.wrap(node)
        }),
        Method("importNode", 1, |cx| {
            let (document, node) = (cx.this_node()?, cx.node(0)?);
            if matches!(
                cx.world.document.borrow().data(node),
                Some(NodeData::Document(_) | NodeData::ShadowRoot { .. })
            ) {
                return cx.throw("NotSupportedError", "This node cannot be imported");
            }
            let (deep, registry) = match cx.arg(1) {
                Value::Object(options) => {
                    let options = Some(options);
                    if cx.member(options, "customElementRegistry")?.is_some_and(|value| value == Value::Null)
                    {
                        return cx.type_error("The customElementRegistry is null");
                    }
                    let registry = custom_elements::registry::given(cx, options, document)?;
                    (!cx.member_bool(options, "selfOnly")?, registry)
                }
                other => (cx.vm.to_boolean(other), None),
            };
            let registry = registry.unwrap_or_else(|| cx.world.document.borrow().registry(document));
            let copy = mutation::import(cx, node, document, deep, registry);
            cx.wrap_opt(copy)
        }),
        Method("adoptNode", 1, |cx| {
            let (document, node) = (cx.this_node()?, cx.node(0)?);
            let kind = super::node::node_type(cx.world.document.borrow().data(node));
            if kind == 9 {
                return cx.throw("NotSupportedError", "Documents cannot be adopted");
            }
            if matches!(cx.world.document.borrow().data(node), Some(NodeData::ShadowRoot { .. })) {
                return cx.throw("HierarchyRequestError", "Shadow roots cannot be adopted");
            }
            mutation::adopt(cx, node, document);
            Ok(cx.arg(0))
        }),
        Method("createAttribute", 1, |cx| {
            let (document, name) = (cx.this_node()?, cx.string(0)?);
            if !names::is_attribute_name(&name) {
                return cx.throw("InvalidCharacterError", &format!("'{name}' is not a valid attribute name"));
            }
            let is_xml = cx.world.document.borrow().kind(document).xml;
            let name = if is_xml { name } else { name.to_ascii_lowercase() };
            let data = NodeData::Attribute { owner: None, attribute: Attribute::new(name, "") };
            let node = mutation::create_in(cx, document, data);
            cx.wrap(node)
        }),
        Method("createAttributeNS", 2, |cx| {
            let (document, namespace, name) = (cx.this_node()?, cx.nullable_string(0)?, cx.string(1)?);
            let (namespace, ..) = names::extract(cx, namespace, &name, false)?;
            let attribute =
                Attribute { name, value: String::new(), namespace: namespace.map(|n| n.as_str().into()) };
            let node = mutation::create_in(cx, document, NodeData::Attribute { owner: None, attribute });
            cx.wrap(node)
        }),
        Method("createEvent", 1, events::create_event),
        Method("createRange", 0, |cx| {
            let document = cx.this_node()?;
            range::create(cx, (document, 0), (document, 0))
        }),
        Method("createNodeIterator", 1, traversal::create_node_iterator),
        Method("createTreeWalker", 1, traversal::create_tree_walker),
        Method("createExpression", 1, xpath::create_expression),
        Method("createNSResolver", 1, xpath::create_resolver),
        Method("evaluate", 2, xpath::evaluate),
        // HTML
        Member::Unforgeable(&Attr(
            "location",
            |cx| {
                let node = cx.this_node()?;
                cx.world
                    .window_for(node)
                    .map_or(Ok(Value::Null), |window| crate::html::location::object(cx, &window))
            },
            |cx| {
                let (node, address) = (cx.this_node()?, cx.string(0)?);
                match cx.world.window_for(node) {
                    Some(window) => crate::html::location::go(cx, &window, &address, false),
                    None => Ok(Value::Undefined),
                }
            },
        )),
        Attr(
            "domain",
            |cx| {
                let node = cx.this_node()?;
                let window = cx.world.window_for(node).unwrap_or_else(|| cx.window());
                cx.new_string(&domain_of(&window).unwrap_or_default())
            },
            set_domain,
        ),
        Get("referrer", |cx| {
            let node = cx.this_node()?;
            let referrer = cx.world.info(node).referrer.borrow().clone();
            cx.new_string(&referrer)
        }),
        cookies::COOKIE,
        Get("lastModified", |cx| {
            let node = cx.this_node()?;
            // It is now if nobody said when.
            let time = cx.world.info(node).last_modified.borrow().clone();
            let time = time.and_then(|time| cx.vm.parse_date(&time));
            let [year, month, day, hours, minutes, seconds, _] = cx.vm.local_date(time);
            let month = month + 1.0;
            cx.new_string(&format!("{month:02}/{day:02}/{year:04} {hours:02}:{minutes:02}:{seconds:02}"))
        }),
        Get("readyState", |cx| {
            let node = cx.this_node()?;
            let state = cx.world.info(node).ready.get();
            cx.new_string(state.name())
        }),
        Attr("title", title, set_title),
        Attr(
            "dir",
            |cx| {
                let node = cx.this_node()?;
                let root = html_element(&cx.world.document.borrow(), node);
                let dir =
                    root.and_then(|root| mutation::attr(cx, root, "dir")).map(|d| d.to_ascii_lowercase());
                cx.new_string(dir.as_deref().filter(|d| matches!(*d, "ltr" | "rtl" | "auto")).unwrap_or(""))
            },
            |cx| {
                let (node, dir) = (cx.this_node()?, cx.string(0)?);
                let root = html_element(&cx.world.document.borrow(), node);
                if let Some(root) = root {
                    mutation::set_attr(cx, root, "dir", &dir);
                }
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "body",
            |cx| {
                let node = cx.this_node()?;
                let body = body(&cx.world.document.borrow(), node);
                cx.wrap_opt(body)
            },
            |cx| {
                let (node, new) = (cx.this_node()?, cx.nullable_node(0)?);
                let (old, root, is_body) = {
                    let document = cx.world.document.borrow();
                    let is_body = new.is_some_and(|n| {
                        document.element(n).is_some_and(|e| e.is_html("body") || e.is_html("frameset"))
                    });
                    (body(&document, node), root_element(&document, node), is_body)
                };
                match (new.filter(|_| is_body), old, root) {
                    (Some(new), Some(old), _) if new == old => {}
                    (Some(new), Some(old), Some(root)) => mutation::replace(cx, root, new, old)?,
                    (Some(new), None, Some(root)) => mutation::pre_insert(cx, root, new, None)?,
                    _ => return cx.throw("HierarchyRequestError", "The body cannot be this"),
                }
                Ok(Value::Undefined)
            },
        ),
        Get("head", |cx| {
            let node = cx.this_node()?;
            let head = head(&cx.world.document.borrow(), node);
            cx.wrap_opt(head)
        }),
        Get("all", |cx| {
            cx.cached("all", |cx| {
                let node = cx.this_node()?;
                let all = collection::live(cx, "HTMLAllCollection", node, false, collection::is_element)?;
                all.as_object().into_iter().for_each(|all| cx.vm.make_undetectable(all));
                Ok(all)
            })
        }),
        Get("fonts", fonts::of_document),
        Get("timeline", crate::animations::timeline::of_document),
        Method("getAnimations", 0, crate::animations::all_in_tree),
        Get("styleSheets", sheets::sheet_list),
        Attr("adoptedStyleSheets", sheets::adopted, sheets::set_adopted),
        Get("customElementRegistry", custom_elements::registry::of_node),
        Get("images", |cx| elements(cx, "images", |e| e.is_html("img"))),
        Get("embeds", |cx| elements(cx, "embeds", |e| e.is_html("embed"))),
        Get("plugins", |cx| elements(cx, "embeds", |e| e.is_html("embed"))),
        Get("links", |cx| {
            elements(cx, "links", |e| (e.is_html("a") || e.is_html("area")) && e.attr("href").is_some())
        }),
        Get("forms", |cx| elements(cx, "forms", |e| e.is_html("form"))),
        Get("scripts", |cx| elements(cx, "scripts", |e| e.is_html("script"))),
        Get("anchors", |cx| elements(cx, "anchors", |e| e.is_html("a") && e.attr("name").is_some())),
        Get("applets", |cx| elements(cx, "applets", |_| false)),
        Attr("fgColor", |cx| color(cx, "text"), |cx| set_color(cx, "text")),
        Attr("linkColor", |cx| color(cx, "link"), |cx| set_color(cx, "link")),
        Attr("vlinkColor", |cx| color(cx, "vlink"), |cx| set_color(cx, "vlink")),
        Attr("alinkColor", |cx| color(cx, "alink"), |cx| set_color(cx, "alink")),
        Attr("bgColor", |cx| color(cx, "bgcolor"), |cx| set_color(cx, "bgcolor")),
        Method("clear", 0, |_| Ok(Value::Undefined)),
        Method("captureEvents", 0, |_| Ok(Value::Undefined)),
        Method("releaseEvents", 0, |_| Ok(Value::Undefined)),
        Get("currentScript", |cx| {
            let document = cx.this_node()?;
            let window = cx.world.window_for(document);
            cx.wrap_opt(window.and_then(|window| window.scripts.current.get()))
        }),
        Get("defaultView", |cx| {
            let node = cx.this_node()?;
            Ok(cx.world.window_for(node).map_or(Value::Null, |w| w.this.into()))
        }),
        Attr(
            "designMode",
            |cx| {
                let node = cx.this_node()?;
                let is_design = cx.world.document.borrow().is_design(node);
                cx.new_string(if is_design { "on" } else { "off" })
            },
            |cx| {
                let (node, word) = (cx.this_node()?, cx.string(0)?);
                let is_on = word.eq_ignore_ascii_case("on");
                if is_on || word.eq_ignore_ascii_case("off") {
                    cx.world.document.borrow_mut().set_design(node, is_on);
                }
                Ok(Value::Undefined)
            },
        ),
        Get("hidden", |cx| Ok(is_hidden(cx)?.into())),
        Get("visibilityState", |cx| {
            let is_hidden = is_hidden(cx)?;
            cx.new_string(if is_hidden { "hidden" } else { "visible" })
        }),
        Method("hasFocus", 0, |cx| {
            let node = cx.this_node()?;
            let own = cx.world.window_for(node);
            Ok((cx.world.embedder.has_focus() && own.is_some_and(|own| focus::is_in(&cx.world, &own))).into())
        }),
        Get("activeElement", |cx| {
            let node = cx.this_node()?;
            let focused = focus::active_in(cx, node);
            cx.wrap_opt(focused)
        }),
        Method("getSelection", 0, |cx| {
            let node = cx.this_node()?;
            if cx.world.window_for(node).is_none() {
                return Ok(Value::Null);
            }
            cx.cached("selection", |cx| range::new_selection(cx, node))
        }),
        parsing::PARSE_HTML,
        parsing::PARSE_UNSAFE,
        Method("open", 0, parsing::document_open),
        Method("close", 0, parsing::document_close),
        Method("write", 0, |cx| parsing::document_write(cx, false)),
        Method("writeln", 0, |cx| parsing::document_write(cx, true)),
        Method("execCommand", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            let value = if !cx.has(2) {
                String::new()
            } else if command.eq_ignore_ascii_case("insertHTML") {
                trusted_types::argument(cx, Some(node), Kind::Html, 2, "Document execCommand")?
            } else {
                cx.string(2)?
            };
            ensure_html(cx, node)?;
            Ok(editing::execute(cx, node, &command, &value).into())
        }),
        Method("queryCommandEnabled", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            ensure_html(cx, node)?;
            Ok(editing::enabled(cx, node, &command).into())
        }),
        Method("queryCommandIndeterm", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            ensure_html(cx, node)?;
            Ok(editing::is_mixed(cx, node, &command).into())
        }),
        Method("queryCommandState", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            ensure_html(cx, node)?;
            Ok(editing::state(cx, node, &command).into())
        }),
        Method("queryCommandSupported", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            ensure_html(cx, node)?;
            Ok(editing::supported(&command).into())
        }),
        Method("queryCommandValue", 1, |cx| {
            let (node, command) = (cx.this_node()?, cx.string(0)?);
            ensure_html(cx, node)?;
            let value = editing::value(cx, node, &command);
            cx.new_string(&value)
        }),
        Method("elementFromPoint", 2, crate::cssom::view::element_from_point),
        Method("elementsFromPoint", 2, crate::cssom::view::elements_from_point),
        Method("caretPositionFromPoint", 2, crate::cssom::caret::position_from_point),
        Method("caretRangeFromPoint", 0, crate::cssom::caret::range_from_point),
        // Setting these does nothing, even in strict mode.
        Attr("fullscreenElement", crate::html::overlays::fullscreen::element, |_| Ok(Value::Undefined)),
        Attr(
            "fullscreenEnabled",
            |cx| {
                let document = cx.this_node()?;
                Ok(crate::html::overlays::fullscreen::enabled(cx, document).into())
            },
            |_| Ok(Value::Undefined),
        ),
        Attr(
            "fullscreen",
            |cx| {
                let document = cx.this_node()?;
                Ok(cx.world.document.borrow().fullscreen_element(document).is_some().into())
            },
            |_| Ok(Value::Undefined),
        ),
        crate::webidl::Member::Async("exitFullscreen", 0, crate::html::overlays::fullscreen::exit),
        Handler("onfullscreenchange"),
        Handler("onfullscreenerror"),
        Get("pointerLockElement", crate::html::pointer_lock::element),
        Method("exitPointerLock", 0, crate::html::pointer_lock::exit),
        Handler("onpointerlockchange"),
        Handler("onpointerlockerror"),
        Handler("onreadystatechange"),
        Handler("onvisibilitychange"),
    ])
    .mixins(&[
        parent_node::PARENT_NODE,
        parent_node::BY_ID,
        handlers::GLOBAL_HANDLERS,
        crate::html::storage_access::MEMBERS,
        crate::animations::transition::MEMBERS,
    ])
    .unscopable(&["append", "fullscreen", "prepend", "replaceChildren"]);

/// Commands are for HTML documents only.
fn ensure_html(cx: &mut Cx, document: NodeId) -> JsResult<()> {
    if cx.world.document.borrow().kind(document).xml {
        return cx.throw("InvalidStateError", "Only HTML documents have commands");
    }
    Ok(())
}

fn is_hidden(cx: &mut Cx) -> JsResult<bool> {
    let node = cx.this_node()?;
    let window = cx.world.window_for(node);
    Ok(window.map_or_else(|| cx.world.embedder.is_hidden(), |window| window.is_hidden()))
}

fn address(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let url = cx.world.info(node).url.borrow().clone();
    cx.new_string(url.as_str())
}

fn character_set(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let encoding = cx.world.info(node).encoding.get();
    cx.new_string(encoding.name())
}

fn element_ns(cx: &mut Cx, namespace: Option<String>, name: &str) -> JsResult<Element> {
    let (namespace, prefix, local) = names::extract(cx, namespace, name, true)?;
    Ok(Element {
        name: local,
        namespace: Namespace::from_uri(namespace.as_deref().unwrap_or("")),
        prefix: prefix.map(|p| p.as_str().into()),
        ..Element::default()
    })
}

/// Whether an element makes its document an SVG image.
fn is_svg_root(root: &Element) -> bool {
    root.namespace == Namespace::Svg && root.name == "svg"
}

/// The element that holds the title: <https://html.spec.whatwg.org/multipage/dom.html#document.title>
pub fn title_element(document: &Document, node: NodeId) -> Option<NodeId> {
    let root = root_element(document, node)?;
    if document.element(root).is_some_and(is_svg_root) {
        let is_title = |e: &Element| e.namespace == Namespace::Svg && e.name == "title";
        return document.children(root).find(|n| document.element(*n).is_some_and(is_title));
    }
    document.title(node)
}

fn title(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let text: String = {
        let document = cx.world.document.borrow();
        let title = title_element(&document, node);
        title.map(|n| document.children(n).filter_map(|c| document.text(c)).collect()).unwrap_or_default()
    };
    cx.new_string(&text.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

fn set_title(cx: &mut Cx) -> JsResult {
    let (node, value) = (cx.this_node()?, cx.string(0)?);
    let (known, head, svg) = {
        let document = cx.world.document.borrow();
        let root = root_element(&document, node);
        let svg = root.filter(|r| document.element(*r).is_some_and(is_svg_root));
        let is_html = |r| document.element(r).is_some_and(|e| e.namespace == Namespace::Html);
        // Others have no place for it.
        if svg.is_none() && !root.is_some_and(is_html) {
            return Ok(Value::Undefined);
        }
        (title_element(&document, node), head(&document, node), svg)
    };
    let title = match (known, svg, head) {
        (Some(title), ..) => title,
        (None, Some(parent), _) | (None, None, Some(parent)) => {
            let namespace = if svg.is_some() { Namespace::Svg } else { Namespace::Html };
            let data = Element { name: "title".to_owned(), namespace, ..Element::default() };
            let title = mutation::create_in(cx, node, NodeData::Element(data));
            let before = svg.and_then(|_| cx.world.document.borrow().first_child(parent));
            mutation::insert(cx, parent, title, before, true);
            title
        }
        _ => return Ok(Value::Undefined),
    };
    mutation::set_text_content(cx, title, &value);
    Ok(Value::Undefined)
}
