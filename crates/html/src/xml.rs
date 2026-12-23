//! XML documents, such as XHTML and SVG: <https://www.w3.org/TR/xml/>
//!
//! Markup errors do not stop the parser, unlike in the spec. Namespaces are
//! not kept: elements go by their local name.

use crate::tree_builder::MAX_DEPTH;
use crate::{Token, Tokenizer};
use spook_dom::{Document, NodeData, NodeId};

/// Parses a complete XML document. Never fails: every input has a tree.
pub fn parse_xml(xml: &str) -> Document {
    let xml = xml.replace("\r\n", "\n").replace('\r', "\n");
    let mut tokenizer = Tokenizer::xml(xml.strip_prefix('\u{feff}').unwrap_or(&xml));
    let mut document = Document::new();
    let mut open: Vec<NodeId> = Vec::new();
    loop {
        let parent = open.last().copied().unwrap_or(document.root());
        let node = match tokenizer.next_token() {
            Token::Eof => return document,
            Token::Doctype(name) => document.create(NodeData::Doctype(name)),
            Token::Comment(text) => document.create(NodeData::Comment(text)),
            // Text outside the root element has nowhere to go.
            Token::Text(_) if open.is_empty() => continue,
            Token::Text(text) => {
                if let Some(last) = document.last_child(parent)
                    && let Some(NodeData::Text(existing)) = document.data_mut(last)
                {
                    existing.push_str(&text);
                    continue;
                }
                document.create_text(&text)
            }
            Token::StartTag { name, attributes, self_closing } => {
                let node = document.create_element(local_name(&name), attributes);
                if !self_closing && open.len() < MAX_DEPTH {
                    open.push(node);
                }
                node
            }
            Token::EndTag(name) => {
                let matches = |n: &NodeId| document.element(*n).is_some_and(|e| e.name == local_name(&name));
                if let Some(at) = open.iter().rposition(matches) {
                    open.truncate(at);
                }
                continue;
            }
        };
        document.append(parent, node);
    }
}

fn local_name(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}
