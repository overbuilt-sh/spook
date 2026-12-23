//! Spook's WebAssembly engine: <https://webassembly.github.io/spec/core/>
//!
//! [`Module::new`] decodes, validates and compiles. A [`Store`] has
//! everything that exists while modules run.

mod code;
mod compile;
mod decode;
mod exec;
pub mod limits;
mod module;
mod numeric;
mod reader;
mod store;
mod types;

pub use exec::{AtomicKind, AtomicWait, Outcome, Suspension, Trap};
pub use module::{Export, Import, Kind, Module};
pub use reader::CompileError;
pub use store::*;
pub use types::*;
