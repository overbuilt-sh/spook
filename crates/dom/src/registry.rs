//! Which custom elements a node knows. Only pages that use registries for some
//! of their elements have anything here.

use crate::document::Definition;
use crate::{Document, Element, Namespace, NodeId};
use std::collections::HashMap;

/// The custom element registry of an element, a shadow root or a document:
/// <https://dom.spec.whatwg.org/#element-custom-element-registry>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Registry {
    /// That of the window that shows the document. Other documents have none.
    #[default]
    Global,
    /// None, although there may be a window. If that is `kept`, it stays so in
    /// another document or a copy.
    None { kept: bool },
    /// One that a script made, by its number.
    Scoped(u32),
}

#[derive(Debug, Default)]
pub(crate) struct Registries {
    /// Those that do not just have that of the window.
    nodes: HashMap<NodeId, Registry>,
    definitions: HashMap<u32, HashMap<String, Definition>>,
}

impl Registries {
    pub(crate) fn forget(&mut self, id: NodeId) {
        if !self.nodes.is_empty() {
            self.nodes.remove(&id);
        }
    }

    pub(crate) fn definition(&self, number: u32, name: &str) -> Option<&Definition> {
        self.definitions.get(&number)?.get(name)
    }
}

impl Document {
    pub fn has_registries(&self) -> bool {
        !self.registries.nodes.is_empty()
    }

    pub fn registry(&self, id: NodeId) -> Registry {
        match self.has_registries() {
            true => self.registries.nodes.get(&id).copied().unwrap_or_default(),
            false => Registry::Global,
        }
    }

    pub fn set_registry(&mut self, id: NodeId, registry: Registry) {
        if registry == Registry::Global {
            self.registries.forget(id);
        } else if self.contains(id) {
            self.registries.nodes.insert(id, registry);
        }
    }

    /// What an element gets that a parser makes in a parent.
    pub fn parsed_registry(&self, parent: NodeId, element: &Element) -> Registry {
        if element.namespace == Namespace::Html && element.attr("customelementregistry").is_some() {
            return Registry::None { kept: true };
        }
        match self.registry(parent) {
            Registry::None { .. } => Registry::None { kept: false },
            registry => registry,
        }
    }

    /// Lets the parser know of an element in a registry that a script made.
    pub fn register_scoped(&mut self, number: u32, name: &str, disable_shadow: bool) {
        let definition = Definition { local: name.to_owned(), disable_shadow };
        self.registries.definitions.entry(number).or_default().insert(name.to_owned(), definition);
    }

    /// Forgets the elements of registries that nothing uses anymore.
    pub fn retain_registries(&mut self, is_used: impl Fn(u32) -> bool) {
        self.registries.definitions.retain(|number, _| is_used(*number));
    }
}
