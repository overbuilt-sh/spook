//! XML documents, such as XHTML and SVG: <https://www.w3.org/TR/xml/> and
//! <https://www.w3.org/TR/xml-names/>
//!
//! External DTDs are not read, but the entities of HTML work in documents that
//! refer to one of the XHTML DTDs.

use crate::character_references;
use crate::tokenizer::normalize_newlines;
use crate::tree_builder::{MAX_DEPTH, Step};
use spook_dom::{Attribute, Document, DocumentKind, Element, Namespace, NodeData, NodeId};
use std::collections::HashMap;
use std::sync::Arc;

/// How much text entities may add in total.
const MAX_ENTITY_TEXT: usize = 1 << 20;
const MAX_ENTITY_DEPTH: usize = 16;

/// Public identifiers of DTDs that define the entities of HTML:
/// <https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-documents>
const XHTML_DTDS: [&str; 9] = [
    "-//W3C//DTD XHTML 1.0 Transitional//EN",
    "-//W3C//DTD XHTML 1.1//EN",
    "-//W3C//DTD XHTML 1.0 Strict//EN",
    "-//W3C//DTD XHTML 1.0 Frameset//EN",
    "-//W3C//DTD XHTML Basic 1.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
    "-//W3C//DTD MathML 2.0//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.0//EN",
];

/// What is wrong with a document.
type Outcome<T> = Result<T, &'static str>;
type Bindings = Vec<(String, Option<Arc<str>>)>;

struct Open {
    node: NodeId,
    /// The name as written.
    name: String,
    /// How many namespace declarations are in force outside of it.
    outer_bindings: usize,
}

/// An XML parser that can be stopped at each script.
pub struct XmlParser {
    input: String,
    mutations: crate::mutations::Mutations,
    position: usize,
    target: NodeId,
    open: Vec<Open>,
    bindings: Bindings,
    entities: HashMap<String, String>,
    entity_text: usize,
    knows_html_entities: bool,
    has_root: bool,
    /// A self-closing customized script has two stops at the same tag.
    script: Option<NodeId>,
    /// Why the document is not well-formed, once that is known.
    pub error: Option<&'static str>,
    done: bool,
}

/// Parses a complete XML document. What follows an error is left out.
pub fn parse_xml(xml: &str) -> Document {
    let mut document = Document::new();
    let mut parser = XmlParser::new(xml, document.root());
    while parser.run(&mut document) != Step::Done {}
    document
}

/// Parses markup in the scope of the given namespace declarations and returns
/// a fragment with the result:
/// <https://html.spec.whatwg.org/multipage/xhtml.html#xml-fragment-parsing-algorithm>
pub fn parse_xml_fragment(
    document: &mut Document,
    declarations: &[(String, String)],
    xml: &str,
) -> Result<NodeId, &'static str> {
    let target = document.create(NodeData::Fragment);
    let mut parser = XmlParser::new(xml, target);
    // The reserved prefixes always have their built-in meanings, even if a
    // script has changed a declaration on the context element.
    for (prefix, uri) in declarations {
        if !matches!(prefix.as_str(), "xml" | "xmlns") {
            parser.bindings.push((prefix.clone(), (!uri.is_empty()).then_some(uri.as_str().into())));
        }
    }
    while parser.run(document) != Step::Done {}
    match parser.error {
        Some(error) => {
            document.remove(target);
            Err(error)
        }
        None => Ok(target),
    }
}

impl XmlParser {
    /// Whether an element is among those that new nodes may go into.
    pub fn is_open(&self, node: NodeId) -> bool {
        self.open.iter().any(|open| open.node == node)
    }

    pub fn constructed(&mut self, token: NodeId, instance: NodeId) {
        if let Some(top) = self.open.last_mut().filter(|top| top.node == token) {
            top.node = instance;
        }
    }

    /// Parses into `target`, a document node or a fragment.
    pub fn new(xml: &str, target: NodeId) -> Self {
        Self {
            input: normalize_newlines(xml),
            mutations: crate::mutations::Mutations::default(),
            position: 0,
            target,
            open: Vec::new(),
            bindings: vec![
                ("xml".to_owned(), Some(Namespace::XML.into())),
                ("xmlns".to_owned(), Some(Namespace::XMLNS.into())),
            ],
            entities: HashMap::new(),
            entity_text: 0,
            knows_html_entities: false,
            has_root: false,
            script: None,
            error: None,
            done: false,
        }
    }

    /// Report slot changes and, when requested, mutation records at each stop.
    pub fn run_for_scripts(&mut self, document: &mut Document, watching: bool) -> (Step, crate::Changes) {
        self.mutations.start(watching);
        let step = self.run(document);
        (step, self.mutations.take())
    }

    pub fn run(&mut self, document: &mut Document) -> Step {
        if let Some(script) = self.script.take() {
            return Step::Script(script);
        }
        if self.position == 0
            && let Some(NodeData::Document(kind)) = document.data_mut(self.target)
        {
            *kind = DocumentKind { xml: true, ..DocumentKind::default() };
        }
        while !self.done {
            match self.item(document) {
                Ok(Some(step)) => return step,
                Ok(None) => {}
                Err(error) => {
                    self.error = Some(error);
                    self.done = true;
                }
            }
        }
        Step::Done
    }

    fn rest(&self) -> &str {
        &self.input[self.position..]
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.position).copied()
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        if found {
            self.position += text.len();
        }
        found
    }

    fn take_until(&mut self, end: &str) -> Outcome<String> {
        let found = self.rest().find(end).ok_or("Something is not closed")?;
        let text = xml_text(&self.rest()[..found])?;
        self.position += found + end.len();
        Ok(text)
    }

    fn skip_space(&mut self) -> bool {
        let rest = self.rest();
        let length = rest.len() - rest.trim_start_matches(is_space).len();
        self.position += length;
        length > 0
    }

    fn name(&mut self) -> Outcome<String> {
        let rest = self.rest();
        let end = rest.find(|c: char| !is_name_char(c)).unwrap_or(rest.len());
        if !rest.starts_with(is_name_start) {
            return Err("A name is missing or not valid");
        }
        let name = rest[..end].to_owned();
        self.position += end;
        Ok(name)
    }

    fn quoted(&mut self) -> Outcome<String> {
        match self.peek() {
            Some(b'"') if self.eat("\"") => self.take_until("\""),
            Some(b'\'') if self.eat("'") => self.take_until("'"),
            _ => Err("A value is not quoted"),
        }
    }

    /// Reads one piece of markup or text, stopping when script needs to run.
    fn item(&mut self, document: &mut Document) -> Outcome<Option<Step>> {
        let is_document = matches!(document.data(self.target), Some(NodeData::Document(_)));
        let at_start = is_document && self.position == 0;
        if at_start {
            self.eat("\u{feff}");
        }
        let at_top = self.open.is_empty();
        let parent = self.open.last().map_or(self.target, |open| open.node);
        // All children of an XHTML template belong to its content fragment.
        let parent = document.element(parent).and_then(|e| e.extra.as_ref()?.content).unwrap_or(parent);
        if self.position == self.input.len() {
            self.done = true;
            if !at_top {
                return Err("An element is not closed");
            }
            return if is_document && !self.has_root { Err("There is no root element") } else { Ok(None) };
        }
        if at_start && self.rest().starts_with("<?xml") && self.rest()[5..].starts_with(is_space) {
            self.take_until("?>")?;
            return Ok(None);
        }
        if self.eat("<!--") {
            let text = self.take_until("--")?;
            if !self.eat(">") {
                return Err("A comment contains two dashes");
            }
            self.add(document, parent, NodeData::Comment(text));
        } else if self.eat("<![CDATA[") {
            if at_top && is_document {
                return Err("There is text outside of the root element");
            }
            let text = self.take_until("]]>")?;
            self.add(document, parent, NodeData::CData(text));
        } else if self.eat("<?") {
            let target = self.name()?;
            if target.eq_ignore_ascii_case("xml") {
                return Err("An XML declaration is not at the start");
            }
            if target.contains(':') {
                return Err("A processing instruction target contains a colon");
            }
            let spaced = self.skip_space();
            let data = self.take_until("?>")?;
            if !spaced && !data.is_empty() {
                return Err("The name of a processing instruction is not valid");
            }
            self.add(document, parent, NodeData::ProcessingInstruction { target, data });
        } else if self.eat("<!DOCTYPE") {
            if !is_document || self.has_root {
                return Err("The document type is in the wrong place");
            }
            self.doctype(document)?;
        } else if self.eat("</") {
            let name = self.name()?;
            self.skip_space();
            if !self.eat(">") {
                return Err("An end tag is not closed");
            }
            let open = self.open.pop_if(|open| open.name == name).ok_or("An end tag has no start tag")?;
            self.bindings.truncate(open.outer_bindings);
            return Ok(is_script(document, open.node).then_some(Step::Script(open.node)));
        } else if self.eat("<") {
            if at_top && is_document && self.has_root {
                return Err("There is more than one root element");
            }
            return self.start_tag(document, parent);
        } else {
            let end = self.rest().find('<').unwrap_or(self.rest().len());
            let raw = xml_text(&self.rest()[..end])?;
            if raw.contains("]]>") {
                return Err("Text contains ]]>");
            }
            self.position += end;
            if at_top && is_document {
                if !raw.trim_matches(is_space).is_empty() {
                    return Err("There is text outside of the root element");
                }
                return Ok(None);
            }
            self.text(document, parent, &raw)?;
        }
        Ok(None)
    }

    fn add(&mut self, document: &mut Document, parent: NodeId, data: NodeData) -> NodeId {
        let node = document.create(data);
        document.set_owner(node, document.owner(parent));
        self.mutations.insert(document, parent, node, None);
        node
    }

    /// Adds text with its references replaced. Entities may contain elements.
    fn text(&mut self, document: &mut Document, parent: NodeId, raw: &str) -> Outcome<()> {
        let mut out = String::new();
        let mut rest = raw;
        while let Some(at) = rest.find('&') {
            out.push_str(&rest[..at]);
            let (name, after) = rest[at + 1..].split_once(';').ok_or("A reference is not closed")?;
            let markup = self.entities.get(name).filter(|text| text.contains('<')).cloned();
            match markup {
                Some(markup) => {
                    self.entity_text += markup.len();
                    if self.entity_text > MAX_ENTITY_TEXT {
                        return Err("Entities are too large");
                    }
                    // Read the entity's text and what is left as if it was written here.
                    if !out.is_empty() {
                        self.append_text(document, parent, &out);
                    }
                    self.position -= after.len();
                    self.input.insert_str(self.position, &markup);
                    return Ok(());
                }
                None => self.reference(name, &mut out, 0)?,
            }
            rest = after;
        }
        out.push_str(rest);
        self.append_text(document, parent, &out);
        Ok(())
    }

    fn append_text(&mut self, document: &mut Document, parent: NodeId, text: &str) {
        if let Some(last) = document.last_child(parent)
            && matches!(document.data(last), Some(NodeData::Text(_)))
            && let Some(NodeData::Text(existing)) = document.data_mut(last)
        {
            self.mutations.append_text(last, existing.len());
            existing.push_str(text);
        } else if !text.is_empty() {
            self.add(document, parent, NodeData::Text(text.to_owned()));
        }
    }

    fn reference(&mut self, name: &str, out: &mut String, depth: usize) -> Outcome<()> {
        if let Some(number) = name.strip_prefix('#') {
            let (digits, radix) = number.strip_prefix('x').map_or((number, 10), |digits| (digits, 16));
            if digits.starts_with('+') {
                return Err("A character reference contains a sign");
            }
            let code = u32::from_str_radix(digits, radix).ok().and_then(char::from_u32);
            out.push(code.filter(|&c| is_xml_char(c)).ok_or("A character is not valid")?);
            return Ok(());
        }
        let predefined = match name {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            _ => "",
        };
        if !predefined.is_empty() {
            out.push_str(predefined);
        } else if let Some(text) = self.entities.get(name).cloned() {
            self.entity_text += text.len();
            if depth > MAX_ENTITY_DEPTH || self.entity_text > MAX_ENTITY_TEXT {
                return Err("Entities are too large");
            }
            self.expand(&text, out, depth + 1)?;
        } else if self.knows_html_entities
            && let Some(text) = character_references::named(&format!("{name};"))
        {
            out.push_str(text);
        } else {
            return Err("An entity is not defined");
        }
        Ok(())
    }

    fn expand(&mut self, text: &str, out: &mut String, depth: usize) -> Outcome<()> {
        let mut rest = text;
        while let Some(at) = rest.find('&') {
            out.push_str(&rest[..at]);
            let (name, after) = rest[at + 1..].split_once(';').ok_or("A reference is not closed")?;
            self.reference(name, out, depth)?;
            rest = after;
        }
        out.push_str(rest);
        Ok(())
    }

    fn doctype(&mut self, document: &mut Document) -> Outcome<()> {
        if !self.skip_space() {
            return Err("The document type has no name");
        }
        let name = self.name()?;
        self.skip_space();
        let (mut public_id, mut system_id) = (String::new(), String::new());
        if self.eat("PUBLIC") {
            self.skip_space();
            public_id = self.quoted()?;
            self.skip_space();
            system_id = self.quoted()?;
        } else if self.eat("SYSTEM") {
            self.skip_space();
            system_id = self.quoted()?;
        }
        self.knows_html_entities = XHTML_DTDS.contains(&public_id.as_str());
        self.skip_space();
        if self.eat("[") {
            self.declarations()?;
            self.skip_space();
        }
        if !self.eat(">") {
            return Err("The document type is not closed");
        }
        self.add(document, self.target, NodeData::Doctype { name, public_id, system_id });
        Ok(())
    }

    /// The DTD in the document itself. Only entities matter to us.
    fn declarations(&mut self) -> Outcome<()> {
        loop {
            self.skip_space();
            if self.eat("]") {
                return Ok(());
            } else if self.eat("<!--") {
                self.take_until("-->")?;
            } else if self.eat("<?") {
                self.take_until("?>")?;
            } else if self.eat("%") {
                self.take_until(";")?;
            } else if self.eat("<!ENTITY") {
                self.skip_space();
                let is_parameter = self.eat("%");
                self.skip_space();
                let name = self.name()?;
                self.skip_space();
                if matches!(self.peek(), Some(b'"' | b'\'')) {
                    let raw = self.quoted()?;
                    // Character references count right away, others when used.
                    let mut text = String::new();
                    let mut rest = raw.as_str();
                    while let Some(at) = rest.find("&#") {
                        text.push_str(&rest[..at]);
                        let (name, after) =
                            rest[at + 1..].split_once(';').ok_or("A reference is not closed")?;
                        self.reference(name, &mut text, 0)?;
                        rest = after;
                    }
                    text.push_str(rest);
                    if !is_parameter {
                        self.entities.entry(name).or_insert(text);
                    }
                }
                self.end_of_declaration()?;
            } else if self.eat("<!") {
                self.end_of_declaration()?;
            } else {
                return Err("A declaration is not valid");
            }
        }
    }

    fn end_of_declaration(&mut self) -> Outcome<()> {
        loop {
            match self.peek() {
                Some(b'"' | b'\'') => _ = self.quoted()?,
                Some(b'>') => {
                    self.position += 1;
                    return Ok(());
                }
                Some(_) => {
                    let next = self.rest().chars().next().filter(|&c| is_xml_char(c));
                    self.position += next.ok_or("A character is not valid")?.len_utf8();
                }
                None => return Err("A declaration is not closed"),
            }
        }
    }

    fn start_tag(&mut self, document: &mut Document, parent: NodeId) -> Outcome<Option<Step>> {
        let name = self.name()?;
        let mut raw: Vec<(String, String)> = Vec::new();
        let is_closed = loop {
            let spaced = self.skip_space();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if !spaced {
                return Err("A start tag is not valid");
            }
            let name = self.name()?;
            self.skip_space();
            if !self.eat("=") {
                return Err("An attribute has no value");
            }
            self.skip_space();
            let value = self.quoted()?;
            if value.contains('<') {
                return Err("An attribute contains <");
            }
            if raw.iter().any(|(other, _)| *other == name) {
                return Err("An attribute is there twice");
            }
            // Written whitespace becomes spaces, references to it stay.
            let value = value.replace(['\n', '\t'], " ");
            let mut text = String::new();
            self.expand(&value, &mut text, 0)?;
            raw.push((name, text));
        };
        let outer_bindings = self.bindings.len();
        for (name, value) in &raw {
            let prefix = if name == "xmlns" {
                ""
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                prefix
            } else {
                continue;
            };
            if !valid_binding(prefix, value) {
                return Err("A namespace declaration is not valid");
            }
            self.bindings.push((prefix.to_owned(), (!value.is_empty()).then_some(value.as_str().into())));
        }
        let mut attributes: Vec<Attribute> = Vec::new();
        for (name, value) in raw {
            let namespace = match split_name(&name)? {
                (None, "xmlns") => Some(Namespace::XMLNS.into()),
                (None, _) => None,
                (Some(prefix), _) => self.lookup(prefix)?,
            };
            let attribute = Attribute { name, value, namespace };
            if attribute.namespace.is_some()
                && attributes
                    .iter()
                    .any(|a| a.namespace == attribute.namespace && a.local_name() == attribute.local_name())
            {
                return Err("An attribute is there twice");
            }
            attributes.push(attribute);
        }
        let (prefix, local) = split_name(&name)?;
        if prefix == Some("xmlns") {
            return Err("An element cannot use the xmlns prefix");
        }
        let namespace = self.lookup(prefix.unwrap_or(""))?;
        let mut element = Element {
            namespace: Namespace::from_uri(namespace.as_deref().unwrap_or("")),
            prefix: prefix.map(Into::into),
            ..Element::new(local, attributes)
        };
        if element.is_html("template") {
            let content = document.create(NodeData::Fragment);
            document.set_owner(content, document.owner(parent));
            element.extra_mut().content = Some(content);
        }
        if matches!(local, "script" | "link" | "style") {
            element.extra_mut().parser_inserted =
                matches!(document.data(self.target), Some(NodeData::Document(_)));
        }
        let owner = document.owner(parent);
        let construct = document.has_definition(owner, &element)
            && matches!(document.data(self.target), Some(NodeData::Document(_)))
            && !self
                .open
                .iter()
                .any(|open| document.element(open.node).is_some_and(|e| e.is_html("template")));
        let node = document.create(NodeData::Element(element));
        document.set_owner(node, owner);
        if !construct {
            self.mutations.insert(document, parent, node, None);
        }
        let step = construct.then_some(Step::Construct { node, parent, before: None, form: None });
        self.has_root = true;
        if is_closed {
            self.bindings.truncate(outer_bindings);
            if is_script(document, node) {
                if !construct {
                    return Ok(Some(Step::Script(node)));
                }
                self.script = Some(node);
            }
            return Ok(step);
        }
        if self.open.len() >= MAX_DEPTH {
            return Err("Elements are nested too deeply");
        }
        self.open.push(Open { node, name, outer_bindings });
        Ok(step)
    }

    fn lookup(&self, prefix: &str) -> Outcome<Option<Arc<str>>> {
        let found = self.bindings.iter().rev().find(|(known, _)| known == prefix);
        match found {
            Some((_, uri)) if prefix == "xmlns" || valid_binding(prefix, uri.as_deref().unwrap_or("")) => {
                Ok(uri.clone())
            }
            None if prefix.is_empty() => Ok(None),
            _ => Err("A prefix has no valid declaration"),
        }
    }
}

/// <https://www.w3.org/TR/xml-names/#ns-decl>
pub(crate) fn valid_binding(prefix: &str, uri: &str) -> bool {
    prefix != "xmlns"
        && uri != Namespace::XMLNS
        && (prefix == "xml") == (uri == Namespace::XML)
        && (prefix.is_empty() || !uri.is_empty())
}

/// <https://www.w3.org/TR/xml/#NT-Char>
pub(crate) fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

fn xml_text(text: &str) -> Outcome<String> {
    if !text.chars().all(is_xml_char) {
        return Err("A character is not valid");
    }
    Ok(text.to_owned())
}

fn is_script(document: &Document, node: NodeId) -> bool {
    let is_parser_inserted = |e: &Element| e.extra.as_ref().is_some_and(|e| e.parser_inserted);
    document.element(node).is_some_and(|e| {
        e.name == "script" && matches!(e.namespace, Namespace::Html | Namespace::Svg) && is_parser_inserted(e)
    })
}

fn split_name(name: &str) -> Outcome<(Option<&str>, &str)> {
    match name.split_once(':') {
        None => Ok((None, name)),
        Some((prefix, local))
            if !prefix.is_empty() && !local.contains(':') && local.starts_with(is_name_start) =>
        {
            Ok((Some(prefix), local))
        }
        Some(_) => Err("A name has a colon in the wrong place"),
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// <https://www.w3.org/TR/xml/#NT-NameStartChar>
/// Whether text is a valid name: <https://www.w3.org/TR/xml/#NT-Name>
pub fn is_xml_name(text: &str) -> bool {
    text.starts_with(is_name_start) && text.chars().all(is_name_char)
}

pub fn is_name_start(c: char) -> bool {
    matches!(c, ':' | '_' | 'A'..='Z' | 'a'..='z' | '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}'
        | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}' | '\u{200d}' | '\u{2070}'..='\u{218f}'
        | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}' | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}'
        | '\u{10000}'..='\u{effff}')
}

/// <https://www.w3.org/TR/xml/#NT-NameChar>
pub fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}' | '\u{2040}')
}
