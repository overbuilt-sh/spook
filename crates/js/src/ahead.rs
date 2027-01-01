//! Parsing scripts in another thread before their turn to run comes.

use crate::stack::StackLimit;
use crate::syntax::ast::{Ast, LooseAst};
use crate::syntax::{Goal, ParseOptions, parse};
use std::sync::Arc;

/// What the parser may use of the stack, which is 2 MiB for most threads.
const STACK: usize = 1 << 20;

/// A classic script that was parsed.
pub struct ParsedScript {
    text: Arc<str>,
    tree: LooseAst,
}

impl ParsedScript {
    /// Parses a script in any thread. Gives nothing if it has an error or is
    /// nested too deeply: whoever runs it finds out again, and throws.
    pub fn new(text: Arc<str>) -> Option<Self> {
        let ast = parse(&text, ParseOptions::new(Goal::Script, StackLimit::new(STACK))).ok()?;
        Some(Self { text, tree: ast.into() })
    }

    pub(crate) fn take(self) -> (Arc<str>, Ast) {
        (self.text, self.tree.into())
    }
}
