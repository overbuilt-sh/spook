//! The document tree.
//!
//! Nodes live in an arena and are addressed by [`NodeId`], a slot index plus a
//! generation. A handle to a removed node goes stale instead of dangling or
//! silently pointing at whatever reused the slot.
//!
//! Reference: <https://dom.spec.whatwg.org/>

mod alive;
mod changes;
mod direction;
mod document;
mod flat;
pub mod forms;
mod language;
mod maps;
mod names;
mod node;
mod registry;
mod selects;

pub use alive::{Alive, DOCUMENTS};
pub use changes::Change;
pub use direction::first_strong;
pub use document::{Ancestors, Children, Descendants, Document, Interaction};
pub use flat::FlatChildren;
pub use node::{
    Animated, Attribute, CustomFormState, CustomStates, DocumentKind, Element, Extra, MediaState, Mode,
    Namespace, NodeData, NodeId, SelectionDirection, ShadowOptions, is_custom_element_name,
};
pub use registry::Registry;
pub use selects::Selects;
