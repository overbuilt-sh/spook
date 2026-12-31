//! Writing nodes back as markup:
//! <https://html.spec.whatwg.org/multipage/parsing.html#serialising-html-fragments> and
//! <https://w3c.github.io/DOM-Parsing/#xml-serialization>

use crate::xml::{is_xml_char, is_xml_name, valid_binding};
use spook_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId, ShadowOptions};
use std::collections::HashSet;
use std::fmt::Write;

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Whether the text inside of an element is written as it is.
fn is_raw(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && matches!(
            element.name.as_str(),
            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext"
        )
}

fn escape(text: &str, in_attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

enum Work {
    Node(NodeId),
    Text(String),
}

/// Says something about a node.
type Asks<'a> = &'a dyn Fn(NodeId) -> bool;

/// Decides whether a shadow root is written.
type Shows<'a> = Asks<'a>;

/// A node as HTML, with everything in it. `marks` tells which have another
/// custom element registry than what is around them, and `scripted` for which
/// scripts run, so that all in a `<noscript>` is only text.
pub fn serialize(document: &Document, node: NodeId, shows: Shows, marks: Asks, scripted: Asks) -> String {
    write_html(document, vec![Work::Node(node)], shows, marks, scripted)
}

pub fn serialize_children(
    document: &Document,
    node: NodeId,
    shows: Shows,
    marks: Asks,
    scripted: Asks,
) -> String {
    let is_void = document.element(node).is_some_and(|e| e.namespace == Namespace::Html && is_void(&e.name));
    if is_void {
        return String::new();
    }
    let mut work = children(document, node, shows, marks);
    work.reverse();
    write_html(document, work, shows, marks, scripted)
}

/// What is inside of an element, in order. Templates have their content in a
/// fragment.
fn children(document: &Document, node: NodeId, shows: Shows, marks: Asks) -> Vec<Work> {
    let mut found = Vec::new();
    if let Some(root) = document.shadow_root(node).filter(|root| shows(*root))
        && let Some(NodeData::ShadowRoot { options, .. }) = document.data(root)
    {
        found.push(Work::Text(shadow_tag(options, marks(root))));
        found.extend(children(document, root, shows, marks));
        found.push(Work::Text("</template>".to_owned()));
    }
    let content = document.element(node).and_then(|e| e.extra.as_ref()?.content);
    found.extend(document.children(content.unwrap_or(node)).map(Work::Node));
    found
}

fn shadow_tag(options: &ShadowOptions, is_marked: bool) -> String {
    let mut tag = format!("<template shadowrootmode=\"{}\"", if options.open { "open" } else { "closed" });
    for (is_set, name, value) in [
        (options.delegates_focus, "delegatesfocus", ""),
        (options.serializable, "serializable", ""),
        (options.manual_slots, "slotassignment", "manual"),
        (options.clonable, "clonable", ""),
        (is_marked, "customelementregistry", ""),
    ] {
        if is_set {
            _ = write!(tag, " shadowroot{name}=\"{value}\"");
        }
    }
    tag.push('>');
    tag
}

/// Works through a stack, as trees can be deep.
fn write_html(document: &Document, mut work: Vec<Work>, shows: Shows, marks: Asks, scripted: Asks) -> String {
    let is_raw = |node: NodeId| {
        document.element(node).is_some_and(|e| is_raw(e) || e.is_html("noscript") && scripted(node))
    };
    let mut out = String::new();
    while let Some(next) = work.pop() {
        let node = match next {
            Work::Node(node) => node,
            Work::Text(text) => {
                out.push_str(&text);
                continue;
            }
        };
        let Some(data) = document.data(node) else { continue };
        match data {
            NodeData::Element(element) => {
                let name = match element.namespace {
                    Namespace::Html | Namespace::Svg | Namespace::MathMl => element.name.clone(),
                    _ => element.qualified_name(),
                };
                _ = write!(out, "<{name}");
                if element.namespace == Namespace::Html
                    && let Some(is) = element.is_value()
                    && element.attr("is").is_none()
                {
                    out.push_str(" is=\"");
                    escape(is, true, &mut out);
                    out.push('"');
                }
                if marks(node) {
                    out.push_str(" customelementregistry=\"\"");
                }
                for attribute in &element.attributes {
                    _ = write!(out, " {}=\"", attribute_name(attribute));
                    escape(&attribute.value, true, &mut out);
                    out.push('"');
                }
                out.push('>');
                if element.namespace == Namespace::Html && is_void(&name) {
                    continue;
                }
                work.push(Work::Text(format!("</{name}>")));
                work.extend(children(document, node, shows, marks).into_iter().rev());
            }
            NodeData::Text(text) | NodeData::CData(text) => {
                if document.parent(node).is_some_and(is_raw) {
                    out.push_str(text);
                } else {
                    escape(text, false, &mut out);
                }
            }
            NodeData::Comment(text) => _ = write!(out, "<!--{text}-->"),
            NodeData::ProcessingInstruction { target, data } => _ = write!(out, "<?{target} {data}?>"),
            NodeData::Doctype { name, .. } => _ = write!(out, "<!DOCTYPE {name}>"),
            _ => work.extend(children(document, node, shows, marks).into_iter().rev()),
        }
    }
    out
}

fn attribute_name(attribute: &Attribute) -> String {
    let local = attribute.local_name();
    match attribute.namespace.as_deref() {
        Some(Namespace::XML) => format!("xml:{local}"),
        Some(Namespace::XMLNS) if local != "xmlns" => format!("xmlns:{local}"),
        Some(Namespace::XLINK) => format!("xlink:{local}"),
        _ => attribute.name.clone(),
    }
}

fn escape_xml(text: &str, in_attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            '\t' if in_attribute => out.push_str("&#9;"),
            '\n' if in_attribute => out.push_str("&#10;"),
            // A literal CR would become a line feed on the way back in.
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

/// XML markup getters require well-formed output. XMLSerializer also accepts
/// nodes that cannot be represented in well-formed XML.
fn well_formed(data: &NodeData) -> bool {
    let name = |s: &str| !s.contains(':') && is_xml_name(s);
    let text = |s: &str| s.chars().all(is_xml_char);
    match data {
        NodeData::Element(element) => {
            let mut names = HashSet::new();
            let uri = element.namespace.uri().unwrap_or("");
            name(&element.name)
                && element.prefix.as_deref().is_none_or(name)
                && uri != Namespace::XMLNS
                && text(uri)
                && element.attributes.iter().all(|attr| {
                    let ns = attr.namespace.as_deref();
                    let local = attr.local_name();
                    let prefix = attr.prefix();
                    name(local)
                        && prefix.is_none_or(name)
                        && names.insert((ns, local))
                        && text(&attr.value)
                        && match ns {
                            None => local != "xmlns",
                            Some(Namespace::XMLNS) => {
                                valid_binding(prefix.map_or("", |_| local), &attr.value)
                            }
                            Some(uri) => text(uri),
                        }
                })
        }
        NodeData::Text(data) => text(data),
        NodeData::CData(data) => text(data) && !data.contains("]]>"),
        NodeData::Comment(data) => text(data) && !data.contains("--") && !data.ends_with('-'),
        NodeData::ProcessingInstruction { target, data } => {
            name(target) && !target.eq_ignore_ascii_case("xml") && text(data) && !data.contains("?>")
        }
        _ => true,
    }
}

/// A node as XML, with everything in it.
pub fn serialize_xml(document: &Document, node: NodeId) -> String {
    write_xml(document, node, false, false).expect("Only well-formedness checks can fail")
}

/// One child of an XML fragment. When pasted back into a context with a
/// default namespace, even a top-level unnamespaced element needs `xmlns=""`.
pub fn serialize_xml_fragment(
    document: &Document,
    node: NodeId,
    default_in_scope: bool,
) -> Result<String, &'static str> {
    write_xml(document, node, true, default_in_scope)
}

fn write_xml(
    document: &Document,
    node: NodeId,
    require_well_formed: bool,
    default_in_scope: bool,
) -> Result<String, &'static str> {
    enum Work {
        Node(NodeId),
        Close(String, usize),
    }
    let mut out = String::new();
    let mut scope = vec![("xml".to_owned(), Namespace::XML.to_owned())];
    if !default_in_scope {
        scope.push((String::new(), String::new()));
    }
    let mut generated = 0;
    let mut work = vec![Work::Node(node)];
    while let Some(next) = work.pop() {
        let node = match next {
            Work::Node(node) => node,
            Work::Close(name, depth) => {
                scope.truncate(depth);
                _ = write!(out, "</{name}>");
                continue;
            }
        };
        let Some(data) = document.data(node) else { continue };
        if require_well_formed && !well_formed(data) {
            return Err("A node cannot be serialized as well-formed XML");
        }
        match data {
            NodeData::Element(element) => {
                let depth = scope.len();
                let name = open_xml(element, &mut scope, &mut generated, &mut out);
                let content = element.extra.as_ref().and_then(|e| e.content).unwrap_or(node);
                if document.first_child(content).is_some() {
                    out.push('>');
                    work.push(Work::Close(name, depth));
                    let children: Vec<NodeId> = document.children(content).collect();
                    work.extend(children.into_iter().rev().map(Work::Node));
                    continue;
                }
                scope.truncate(depth);
                match element.namespace {
                    Namespace::Html if is_void(&element.name) => out.push_str(" />"),
                    Namespace::Html => _ = write!(out, "></{name}>"),
                    _ => out.push_str("/>"),
                }
            }
            NodeData::Text(text) => escape_xml(text, false, &mut out),
            NodeData::CData(text) => _ = write!(out, "<![CDATA[{text}]]>"),
            NodeData::Comment(text) => _ = write!(out, "<!--{text}-->"),
            NodeData::ProcessingInstruction { target, data } => _ = write!(out, "<?{target} {data}?>"),
            NodeData::Doctype { name, public_id, system_id } => {
                _ = write!(out, "<!DOCTYPE {name}");
                if !public_id.is_empty() {
                    _ = write!(out, " PUBLIC \"{public_id}\"");
                } else if !system_id.is_empty() {
                    out.push_str(" SYSTEM");
                }
                if !system_id.is_empty() {
                    _ = write!(out, " \"{system_id}\"");
                }
                out.push('>');
            }
            NodeData::Attribute { .. } => {}
            _ => {
                let children: Vec<NodeId> = document.children(node).collect();
                work.extend(children.into_iter().rev().map(Work::Node));
            }
        }
    }
    Ok(out)
}

/// Prefixes in scope, innermost last. The empty prefix denotes the default
/// namespace and an empty URI clears it.
type Binding = (String, String);

fn lookup<'a>(scope: &'a [Binding], prefix: &str) -> Option<&'a str> {
    scope.iter().rev().find(|(p, _)| p == prefix).map(|(_, uri)| uri.as_str())
}

/// Prefer the node's prefix, then the nearest declaration still in force.
fn preferred(scope: &[Binding], uri: &str, own: Option<&str>) -> Option<String> {
    if let Some(prefix) = own.filter(|p| lookup(scope, p) == Some(uri)) {
        return Some(prefix.to_owned());
    }
    scope
        .iter()
        .rev()
        .find_map(|(p, u)| (!p.is_empty() && u == uri && lookup(scope, p) == Some(uri)).then(|| p.clone()))
}

fn generate(scope: &[Binding], generated: &mut usize) -> String {
    loop {
        *generated += 1;
        let prefix = format!("ns{generated}");
        if lookup(scope, &prefix).is_none() {
            return prefix;
        }
    }
}

fn declare(scope: &mut Vec<Binding>, prefix: &str, uri: &str, out: &mut String) {
    out.push_str(" xmlns");
    if !prefix.is_empty() {
        _ = write!(out, ":{prefix}");
    }
    out.push_str("=\"");
    escape_xml(uri, true, out);
    out.push('"');
    scope.push((prefix.to_owned(), uri.to_owned()));
}

/// Writes a start tag but for its end. Returns the name to use for the end tag.
fn open_xml(element: &Element, scope: &mut Vec<Binding>, generated: &mut usize, out: &mut String) -> String {
    let depth = scope.len();
    let uri = element.namespace.uri().unwrap_or("");
    let inherited = lookup(scope, "") == Some(uri);
    let mut default = None;
    // A declaration at the end of the tag applies even to the first attribute.
    for attr in &element.attributes {
        if attr.namespace.as_deref() != Some(Namespace::XMLNS) {
            continue;
        }
        if attr.prefix().is_none() {
            default = valid_binding("", &attr.value).then_some(attr.value.as_str());
        } else if valid_binding(attr.local_name(), &attr.value) {
            scope.push((attr.local_name().to_owned(), attr.value.clone()));
        }
    }
    let prefix = if inherited {
        None
    } else if let Some(known) = preferred(scope, uri, element.prefix.as_deref()) {
        Some(known)
    } else {
        element.prefix.as_deref().map(|p| {
            if lookup(&scope[depth..], p).is_some() { generate(scope, generated) } else { p.to_owned() }
        })
    };
    let name = match &prefix {
        Some(p) => format!("{p}:{}", element.name),
        None => element.name.clone(),
    };
    _ = write!(out, "<{name}");
    let keep_default = match prefix {
        Some(p) => {
            if lookup(scope, &p) != Some(uri) {
                declare(scope, &p, uri, out);
            }
            default.filter(|v| lookup(scope, "") != Some(*v))
        }
        None if inherited => None,
        None if default == Some(uri) => default,
        None => {
            declare(scope, "", uri, out);
            None
        }
    };
    if let Some(uri) = keep_default {
        scope.push((String::new(), uri.to_owned()));
    }
    for attribute in &element.attributes {
        let name = match attribute.namespace.as_deref() {
            None if attribute.name == "xmlns" => continue,
            None => attribute.name.clone(),
            Some(Namespace::XMLNS) => {
                let local = attribute.local_name();
                if attribute.prefix().is_none() {
                    if keep_default.is_none() {
                        continue;
                    }
                } else if lookup(&scope[..depth], local) == Some(attribute.value.as_str())
                    || !valid_binding(local, &attribute.value)
                {
                    continue;
                }
                attribute.name.clone()
            }
            Some(uri) => {
                let prefix = preferred(scope, uri, attribute.prefix()).unwrap_or_else(|| {
                    let free = attribute.prefix().filter(|p| lookup(scope, p).is_none());
                    let prefix = free.map_or_else(|| generate(scope, generated), str::to_owned);
                    declare(scope, &prefix, uri, out);
                    prefix
                });
                format!("{prefix}:{}", attribute.local_name())
            }
        };
        _ = write!(out, " {name}=\"");
        escape_xml(&attribute.value, true, out);
        out.push('"');
    }
    name
}
