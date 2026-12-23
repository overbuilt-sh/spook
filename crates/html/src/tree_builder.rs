//! <https://html.spec.whatwg.org/multipage/parsing.html#tree-construction>

use crate::{ContentModel, Token, Tokenizer};
use spook_dom::{Attribute, Document, NodeData, NodeId};

/// Elements nested deeper than this are added as siblings instead. It bounds
/// recursion in every later stage, whatever the page does.
pub const MAX_DEPTH: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq)]
enum InsertionMode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
    AfterBody,
}

/// Parses a complete HTML document. Never fails: every input has a tree.
pub fn parse(html: &str) -> Document {
    let html = html.replace("\r\n", "\n").replace('\r', "\n");
    let mut tokenizer = Tokenizer::new(html.strip_prefix('\u{feff}').unwrap_or(&html));
    let mut builder = TreeBuilder {
        document: Document::new(),
        open: Vec::new(),
        mode: InsertionMode::Initial,
        skip_newline: false,
    };
    loop {
        let token = tokenizer.next_token();
        if token == Token::Eof {
            break;
        }
        if let Some(model) = builder.process(token) {
            tokenizer.set_content_model(model);
        }
    }
    // html, head and body exist even in an empty document.
    builder.ensure_body();
    builder.document
}

struct TreeBuilder {
    document: Document,
    /// The stack of open elements.
    open: Vec<NodeId>,
    mode: InsertionMode,
    /// Set after `<pre>` and `<textarea>`, whose first newline is ignored.
    skip_newline: bool,
}

impl TreeBuilder {
    fn process(&mut self, token: Token) -> Option<ContentModel> {
        let skip_newline = std::mem::take(&mut self.skip_newline);
        match token {
            Token::Eof => {}
            Token::Doctype(name) => {
                if self.mode == InsertionMode::Initial {
                    let node = self.document.create(NodeData::Doctype(name));
                    self.document.append(self.document.root(), node);
                    self.mode = InsertionMode::BeforeHtml;
                }
            }
            Token::Comment(text) => {
                let node = self.document.create(NodeData::Comment(text));
                let parent = self.current();
                self.document.append(parent, node);
            }
            Token::Text(text) => {
                let text = if skip_newline { text.strip_prefix('\n').unwrap_or(&text) } else { &text };
                self.text(text);
            }
            Token::StartTag { name, attributes, self_closing } => {
                let model = self.start_tag(&name, attributes);
                // Only foreign elements can close themselves.
                if self_closing && self.open.iter().any(|n| self.name(*n) == "svg") {
                    if self.name(self.current()) == name {
                        self.open.pop();
                    }
                    return None;
                }
                return model;
            }
            Token::EndTag(name) => self.end_tag(&name),
        }
        None
    }

    fn current(&self) -> NodeId {
        self.open.last().copied().unwrap_or(self.document.root())
    }

    fn name(&self, id: NodeId) -> &str {
        self.document.element(id).map_or("", |e| e.name.as_str())
    }

    fn insert(&mut self, name: &str, attributes: Vec<Attribute>) -> NodeId {
        let node = self.document.create_element(name, attributes);
        if self.open.len() >= MAX_DEPTH {
            self.open.pop();
        }
        let parent = self.current();
        self.document.append(parent, node);
        self.open.push(node);
        node
    }

    fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if text.bytes().all(|b| b.is_ascii_whitespace()) {
            match self.mode {
                InsertionMode::Initial | InsertionMode::BeforeHtml | InsertionMode::BeforeHead => return,
                InsertionMode::InHead | InsertionMode::AfterHead | InsertionMode::InBody => {}
                InsertionMode::AfterBody => self.mode = InsertionMode::InBody,
            }
        } else if !(self.mode == InsertionMode::InHead && self.name(self.current()) != "head") {
            // Text belongs in the body, unless it is inside <title> or similar.
            self.ensure_body();
        }
        let parent = self.current();
        if let Some(last) = self.document.last_child(parent)
            && let Some(NodeData::Text(existing)) = self.document.data_mut(last)
        {
            existing.push_str(text);
            return;
        }
        let node = self.document.create_text(text);
        self.document.append(parent, node);
    }

    fn ensure_html(&mut self) {
        if matches!(self.mode, InsertionMode::Initial | InsertionMode::BeforeHtml) {
            self.insert("html", Vec::new());
            self.mode = InsertionMode::BeforeHead;
        }
    }

    fn ensure_head(&mut self) {
        self.ensure_html();
        if self.mode == InsertionMode::BeforeHead {
            self.insert("head", Vec::new());
            self.mode = InsertionMode::InHead;
        }
    }

    fn close_head(&mut self) {
        self.ensure_head();
        if self.mode == InsertionMode::InHead {
            self.open.truncate(1);
            self.mode = InsertionMode::AfterHead;
        }
    }

    fn ensure_body(&mut self) {
        self.close_head();
        if self.mode == InsertionMode::AfterHead {
            self.insert("body", Vec::new());
        }
        self.mode = InsertionMode::InBody;
    }

    fn start_tag(&mut self, name: &str, attributes: Vec<Attribute>) -> Option<ContentModel> {
        match name {
            "html" => {
                if matches!(self.mode, InsertionMode::Initial | InsertionMode::BeforeHtml) {
                    self.insert("html", attributes);
                    self.mode = InsertionMode::BeforeHead;
                } else if let Some(html) = self.open.first().copied() {
                    self.merge_attributes(html, attributes);
                }
                return None;
            }
            "head" => {
                self.ensure_html();
                if self.mode == InsertionMode::BeforeHead {
                    self.insert("head", attributes);
                    self.mode = InsertionMode::InHead;
                }
                return None;
            }
            "body" => {
                self.close_head();
                if self.mode == InsertionMode::AfterHead {
                    self.insert("body", attributes);
                    self.mode = InsertionMode::InBody;
                } else if let Some(body) = self.open.get(1).copied() {
                    self.merge_attributes(body, attributes);
                }
                return None;
            }
            "frameset" | "frame" => return None,
            "base" | "link" | "meta" | "title" | "style" | "script" | "noscript" | "template"
                if !matches!(self.mode, InsertionMode::InBody | InsertionMode::AfterBody) =>
            {
                if self.mode != InsertionMode::AfterHead {
                    self.ensure_head();
                }
            }
            _ => self.ensure_body(),
        }
        self.close_implied_by(name);
        self.insert(name, attributes);
        match name {
            "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "param"
            | "source" | "track" | "wbr" => {
                self.open.pop();
                None
            }
            "title" => Some(ContentModel::RcData(name.into())),
            "textarea" => {
                self.skip_newline = true;
                Some(ContentModel::RcData(name.into()))
            }
            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" => {
                Some(ContentModel::RawText(name.into()))
            }
            "plaintext" => Some(ContentModel::PlainText),
            "pre" | "listing" => {
                self.skip_newline = true;
                None
            }
            _ => None,
        }
    }

    /// Closes the elements that a start tag ends implicitly.
    fn close_implied_by(&mut self, name: &str) {
        if closes_paragraph(name) {
            self.close_in_scope(&["p"], BUTTON_SCOPE);
        }
        match name {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if is_heading(self.name(self.current())) => {
                self.open.pop();
            }
            "li" => self.close_in_scope(&["li"], LIST_ITEM_SCOPE),
            "dd" | "dt" => self.close_in_scope(&["dd", "dt"], SCOPE),
            "option" => self.close_in_scope(&["option"], &["select", "datalist"]),
            "a" | "button" => self.close_in_scope(&[name], SCOPE),
            "td" | "th" => self.close_in_scope(&["td", "th"], TABLE_SCOPE),
            "tr" => self.close_in_scope(&["tr"], TABLE_SCOPE),
            "tbody" | "thead" | "tfoot" => {
                self.close_in_scope(&["tbody", "thead", "tfoot"], TABLE_SCOPE);
            }
            _ => {}
        }
    }

    fn end_tag(&mut self, name: &str) {
        match name {
            "head" => {
                if matches!(self.mode, InsertionMode::BeforeHead | InsertionMode::InHead) {
                    self.close_head();
                }
            }
            "body" | "html" => {
                if self.mode == InsertionMode::InBody {
                    self.open.truncate(2);
                    self.mode = InsertionMode::AfterBody;
                }
            }
            "br" => {
                self.start_tag("br", Vec::new());
            }
            "p" => {
                if !self.in_scope(&["p"], BUTTON_SCOPE) {
                    self.start_tag("p", Vec::new());
                }
                self.close_in_scope(&["p"], BUTTON_SCOPE);
            }
            "li" => self.close_in_scope(&["li"], LIST_ITEM_SCOPE),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_in_scope(&["h1", "h2", "h3", "h4", "h5", "h6"], SCOPE);
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" => {
                self.close_in_scope(&[name], TABLE_SCOPE);
            }
            _ if is_special(name) => self.close_in_scope(&[name], SCOPE),
            _ => self.close_ordinary(name),
        }
    }

    /// "Any other end tag": closes the nearest match, unless a special element
    /// is in the way.
    fn close_ordinary(&mut self, name: &str) {
        for index in (0..self.open.len()).rev() {
            let open = self.name(self.open[index]);
            if open == name {
                self.open.truncate(index);
                return;
            }
            if is_special(open) {
                return;
            }
        }
    }

    fn position_in_scope(&self, names: &[&str], boundary: &[&str]) -> Option<usize> {
        // html, head and body are never closed this way.
        for index in (1..self.open.len()).rev() {
            let open = self.name(self.open[index]);
            if names.contains(&open) {
                return Some(index);
            }
            if boundary.contains(&open) {
                return None;
            }
        }
        None
    }

    fn in_scope(&self, names: &[&str], boundary: &[&str]) -> bool {
        self.position_in_scope(names, boundary).is_some()
    }

    fn close_in_scope(&mut self, names: &[&str], boundary: &[&str]) {
        if let Some(index) = self.position_in_scope(names, boundary) {
            self.open.truncate(index);
        }
    }

    fn merge_attributes(&mut self, id: NodeId, attributes: Vec<Attribute>) {
        if let Some(NodeData::Element(element)) = self.document.data_mut(id) {
            for attribute in attributes {
                if element.attr(&attribute.name).is_none() {
                    element.attributes.push(attribute);
                }
            }
        }
    }
}

const SCOPE: &[&str] = &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template"];
const BUTTON_SCOPE: &[&str] =
    &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "button"];
const LIST_ITEM_SCOPE: &[&str] =
    &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "ol", "ul"];
const TABLE_SCOPE: &[&str] = &["html", "table", "template"];

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn closes_paragraph(name: &str) -> bool {
    is_heading(name)
        || matches!(
            name,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "center"
                | "details"
                | "dialog"
                | "dir"
                | "div"
                | "dl"
                | "dd"
                | "dt"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "header"
                | "hgroup"
                | "hr"
                | "li"
                | "listing"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "plaintext"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "table"
                | "ul"
                | "xmp"
        )
}

fn is_special(name: &str) -> bool {
    closes_paragraph(name)
        || matches!(
            name,
            "applet"
                | "body"
                | "button"
                | "caption"
                | "head"
                | "html"
                | "iframe"
                | "marquee"
                | "object"
                | "script"
                | "select"
                | "style"
                | "tbody"
                | "td"
                | "template"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "title"
                | "tr"
        )
}
