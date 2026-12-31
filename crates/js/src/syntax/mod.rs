//! Source text to a syntax tree with resolved scopes.

pub mod ast;
pub mod lexer;
pub mod names;
mod parser;
mod resolve;
pub mod scope;

pub use parser::{Goal, ParseOptions, parse, parse_again, parse_function, parse_maker};
pub use resolve::{OUTSIDE, lives_elsewhere, resolve};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
    /// Byte offset into the source.
    pub offset: u32,
}

impl SyntaxError {
    pub fn new(message: impl Into<String>, offset: u32) -> Self {
        Self { message: message.into(), offset }
    }
}
