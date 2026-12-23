//! HTML parsing: bytes of markup in, a [`Document`](spook_dom::Document) out.
//!
//! Reference: <https://html.spec.whatwg.org/multipage/parsing.html>
//!
//! Known gaps: the adoption agency algorithm, active formatting element
//! reconstruction, foster parenting, templates, foreign content (SVG/MathML)
//! and most of the named character reference table.

mod character_references;
mod encoding;
mod tokenizer;
mod tree_builder;

pub use encoding::decode;
pub use tokenizer::{ContentModel, Token, Tokenizer};
pub use tree_builder::parse;
