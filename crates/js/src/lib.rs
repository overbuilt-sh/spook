//! A JavaScript engine: parser, bytecode compiler, interpreter, garbage
//! collector and standard library, written from the ECMAScript specification.
//!
//! It knows nothing about documents. A host makes a [`Vm`], adds its own
//! functions and objects to the global object, runs scripts and modules, and
//! drives the job queue.
//!
//! ```
//! use spook_js::{Limits, NoHooks, Value, Vm};
//!
//! let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
//! let global = vm.global();
//! vm.define_function(global, "double", 1, |vm, call| {
//!     let n = vm.to_number(call.arg(vm, 0))?;
//!     Ok(Value::Number(n * 2.0))
//! });
//! let result = vm.run_script("double(20) + 2", "example.js").unwrap();
//! assert_eq!(result, Value::Number(42.0));
//! for error in vm.run_jobs() {
//!     eprintln!("{}", vm.describe_exception(error));
//! }
//! ```
//!
//! Follows ES2025 and most of what was accepted since, and ECMA-402 (`Intl`)
//! as far as it is done: see `builtins/intl`. Not supported yet: `Temporal`,
//! decorators, deferred and source phase imports, tail call elimination,
//! sharing memory between threads, and `caller` and `arguments` of functions,
//! which are always null.

// Operations like ToNumber keep the names of the specification.
#![allow(clippy::wrong_self_convention)]

mod builtins;
mod compiler;
mod hash;
mod heap;
mod host;
mod intl;
mod numeric;
mod regexp;
mod stack;
mod string;
mod syntax;
mod temporal;
mod value;
mod vm;

pub use heap::{Atom, Flags, ObjectId, PropertyKey, SharedBytes};
pub use host::{CodeFrom, CodeGuard, Hooks, HostClass, HostData, ModuleSource, NoHooks, Tracer};
pub use string::{JsString, StringBuilder};
pub use value::Value;
pub use vm::{Call, Error, JsResult, Limits, ModuleId, NativeFunction, Persistent, Shape, Vm};
