//! HTML and XML parsing: bytes of markup in, a [`Document`](spook_dom::Document)
//! out.
//!
//! Reference: <https://html.spec.whatwg.org/multipage/parsing.html>

mod character_references;
mod encoding;
mod foreign;
mod tokenizer;
mod tree_builder;
mod xml;

pub use encoding::decode;
pub use tokenizer::{ContentModel, Token, Tokenizer};
pub use tree_builder::{Options, Parser, Step, parse, parse_fragment, parse_into};
pub use xml::{XmlParser, is_name_char, is_name_start, parse_xml, parse_xml_fragment};
