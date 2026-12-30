//! Writing nodes back as markup:
//! <https://html.spec.whatwg.org/multipage/parsing.html#serialising-html-fragments> and
//! <https://w3c.github.io/DOM-Parsing/#xml-serialization>

use spook_dom::{Attribute, Document, Element, Namespace, NodeData, NodeId, ShadowOptions};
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

/// Decides whether a shadow root is written.
type Shows<'a> = &'a dyn Fn(NodeId) -> bool;

/// A node as HTML, with everything in it.
pub fn serialize(document: &Document, node: NodeId, shows: Shows) -> String {
    write_html(document, vec![Work::Node(node)], shows)
}

pub fn serialize_children(document: &Document, node: NodeId, shows: Shows) -> String {
    let is_void = document.element(node).is_some_and(|e| e.namespace == Namespace::Html && is_void(&e.name));
    if is_void {
        return String::new();
    }
    let mut work = children(document, node, shows);
    work.reverse();
    write_html(document, work, shows)
}

/// What is inside of an element, in order. Templates have their content in a
/// fragment.
fn children(document: &Document, node: NodeId, shows: Shows) -> Vec<Work> {
    let mut found = Vec::new();
    if let Some(root) = document.shadow_root(node).filter(|root| shows(*root))
        && let Some(NodeData::ShadowRoot { options, .. }) = document.data(root)
    {
        found.push(Work::Text(shadow_tag(options)));
        found.extend(children(document, root, shows));
        found.push(Work::Text("</template>".to_owned()));
    }
    let content = document.element(node).and_then(|e| e.extra.as_ref()?.content);
    found.extend(document.children(content.unwrap_or(node)).map(Work::Node));
    found
}

fn shadow_tag(options: &ShadowOptions) -> String {
    let mut tag = format!("<template shadowrootmode=\"{}\"", if options.open { "open" } else { "closed" });
    for (is_set, name, value) in [
        (options.delegates_focus, "delegatesfocus", ""),
        (options.serializable, "serializable", ""),
        (options.manual_slots, "slotassignment", "manual"),
        (options.clonable, "clonable", ""),
    ] {
        if is_set {
            _ = write!(tag, " shadowroot{name}=\"{value}\"");
        }
    }
    tag.push('>');
    tag
}

/// Works through a stack, as trees can be deep.
fn write_html(document: &Document, mut work: Vec<Work>, shows: Shows) -> String {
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
                work.extend(children(document, node, shows).into_iter().rev());
            }
            NodeData::Text(text) | NodeData::CData(text) => {
                if document.parent(node).and_then(|p| document.element(p)).is_some_and(is_raw) {
                    out.push_str(text);
                } else {
                    escape(text, false, &mut out);
                }
            }
            NodeData::Comment(text) => _ = write!(out, "<!--{text}-->"),
            NodeData::ProcessingInstruction { target, data } => _ = write!(out, "<?{target} {data}>"),
            NodeData::Doctype { name, .. } => _ = write!(out, "<!DOCTYPE {name}>"),
            _ => work.extend(children(document, node, shows).into_iter().rev()),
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
            '\r' if in_attribute => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

/// The namespaces that prefixes stand for, the innermost last.
type Scope = Vec<(Option<String>, Option<String>)>;

fn lookup<'a>(scope: &'a Scope, prefix: Option<&str>) -> Option<&'a str> {
    scope.iter().rev().find(|(p, _)| p.as_deref() == prefix).and_then(|(_, uri)| uri.as_deref())
}

/// A node as XML, with everything in it.
pub fn serialize_xml(document: &Document, node: NodeId) -> String {
    enum Work {
        Node(NodeId),
        Close(String, usize),
    }
    let mut out = String::new();
    let mut scope: Scope = vec![(Some("xml".to_owned()), Some(Namespace::XML.to_owned()))];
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
        match data {
            NodeData::Element(element) => {
                let depth = scope.len();
                let name = open_xml(element, &mut scope, &mut out);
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
    out
}

/// Writes a start tag but for its end. Returns the name that was used.
fn open_xml(element: &Element, scope: &mut Scope, out: &mut String) -> String {
    let depth = scope.len();
    let uri = element.namespace.uri();
    for attribute in &element.attributes {
        if attribute.namespace.as_deref() == Some(Namespace::XMLNS) {
            let prefix = attribute.prefix().map(|_| attribute.local_name().to_owned());
            scope.push((prefix, Some(attribute.value.clone()).filter(|v| !v.is_empty())));
        }
    }
    let declared =
        |scope: &Scope, prefix: Option<&str>| scope[depth..].iter().any(|(p, _)| p.as_deref() == prefix);
    let mut declarations = String::new();
    let mut declare = |scope: &mut Scope, prefix: Option<&str>, uri: Option<&str>| {
        declarations.push_str(" xmlns");
        if let Some(prefix) = prefix {
            _ = write!(declarations, ":{prefix}");
        }
        declarations.push_str("=\"");
        escape_xml(uri.unwrap_or(""), true, &mut declarations);
        declarations.push('"');
        scope.push((prefix.map(str::to_owned), uri.map(str::to_owned)));
    };
    let mut drops_default = false;
    let prefix = element.prefix.as_deref();
    let name =
        if lookup(scope, prefix) == uri && (prefix.is_some() || uri.is_some() || !declared(scope, None)) {
            element.qualified_name()
        } else {
            match prefix {
                Some(prefix) if uri.is_some() && !declared(scope, Some(prefix)) => {
                    declare(scope, Some(prefix), uri);
                    element.qualified_name()
                }
                _ => {
                    // The declaration that is there would mean something else.
                    drops_default = declared(scope, None);
                    declare(scope, None, uri);
                    element.name.clone()
                }
            }
        };
    _ = write!(out, "<{name}{declarations}");
    let mut generated = 0;
    for attribute in &element.attributes {
        let is_default = attribute.name == "xmlns" && attribute.namespace.is_some();
        if is_default && drops_default {
            continue;
        }
        let name = match attribute.namespace.as_deref() {
            None | Some(Namespace::XMLNS | Namespace::XML) => attribute.name.clone(),
            Some(uri) => {
                let own =
                    attribute.prefix().filter(|p| lookup(scope, Some(p)) == Some(uri)).map(str::to_owned);
                let known = own.or_else(|| {
                    let named = scope.iter().rev().filter(|(p, u)| p.is_some() && u.as_deref() == Some(uri));
                    named.filter_map(|(p, _)| p.clone()).find(|p| lookup(scope, Some(p)) == Some(uri))
                });
                let prefix = known.unwrap_or_else(|| {
                    let free = attribute.prefix().filter(|p| lookup(scope, Some(p)).is_none());
                    let prefix = free.map_or_else(
                        || {
                            generated += 1;
                            format!("ns{generated}")
                        },
                        str::to_owned,
                    );
                    _ = write!(out, " xmlns:{prefix}=\"");
                    escape_xml(uri, true, out);
                    out.push('"');
                    scope.push((Some(prefix.clone()), Some(uri.to_owned())));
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
