//! HTML and XML parsing: bytes of markup in, a [`Document`](spook_dom::Document)
//! out.
//!
//! Reference: <https://html.spec.whatwg.org/multipage/parsing.html>

mod character_references;
mod encoding;
mod foreign;
mod mutations;
pub mod sanitizer;
mod serialize;
mod tokenizer;
mod tree_builder;
pub mod webvtt;
mod xml;

pub use encoding::{Declared, declared, decode_xml, encoding};
pub use mutations::{Changes, Mutation};
pub use serialize::{serialize, serialize_children, serialize_xml, serialize_xml_fragment};
pub use tokenizer::{ContentModel, Token, Tokenizer};
pub use tree_builder::{Ahead, ChoiceChange, Options, Parser, Step, parse, parse_fragment, parse_into};
pub use webvtt::parse_cue_text;
pub use xml::{XmlParser, is_name_char, is_name_start, is_xml_name, parse_xml, parse_xml_fragment};
