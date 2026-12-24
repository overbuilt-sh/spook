//! The custom properties of an element, on top of those of its parent.

use super::registered::{Definition, Registry};
use crate::hash::FastMap;
use crate::syntax::Token;
use std::rc::Rc;

pub type Tokens = Rc<[Token]>;

/// Pages set hundreds of properties at the top and few further inside. So
/// elements only hold what differs, and elements that set nothing share all
/// with their parent.
#[derive(Clone, Default)]
pub struct CustomProperties(Option<Rc<Layer>>);

struct Layer {
    /// `None` for what is not set here but further out.
    own: FastMap<Rc<str>, Option<Tokens>>,
    outer: CustomProperties,
    /// What is known about some of them, which is the same in all layers.
    registry: Option<Rc<Registry>>,
}

impl CustomProperties {
    /// The properties around the outermost element.
    pub fn initial(registry: Rc<Registry>) -> Self {
        if registry.is_empty() {
            return Self::default();
        }
        let own = registry.initials().clone();
        Self(Some(Layer { own, outer: Self::default(), registry: Some(registry) }.into()))
    }

    pub fn registry(&self) -> Option<&Rc<Registry>> {
        self.0.as_ref()?.registry.as_ref()
    }

    pub fn definition(&self, name: &str) -> Option<&Rc<Definition>> {
        self.registry()?.get(name)
    }

    pub fn get(&self, name: &str) -> Option<&Tokens> {
        let mut next = self.0.as_deref();
        while let Some(layer) = next {
            if let Some(tokens) = layer.own.get(name) {
                return tokens.as_ref();
            }
            next = layer.outer.0.as_deref();
        }
        None
    }

    /// The same with some that differ.
    pub fn with(&self, mut own: FastMap<Rc<str>, Option<Tokens>>) -> Self {
        own.retain(|name, tokens| self.get(name) != tokens.as_ref());
        if own.is_empty() {
            return self.clone();
        }
        // Every layer is at least twice as large as the one on top of it, so
        // that there are never many.
        let registry = self.registry().cloned();
        let mut outer = self.clone();
        while let Some(layer) = outer.0.clone().filter(|layer| layer.own.len() < own.len() * 2) {
            for (name, tokens) in &layer.own {
                own.entry(name.clone()).or_insert_with(|| tokens.clone());
            }
            outer = layer.outer.clone();
        }
        Self(Some(Layer { own, outer, registry }.into()))
    }

    /// Everything that is set.
    pub fn all(&self) -> FastMap<&str, &Tokens> {
        let mut layers = Vec::new();
        let mut next = self.0.as_deref();
        while let Some(layer) = next {
            layers.push(layer);
            next = layer.outer.0.as_deref();
        }
        let mut all = FastMap::default();
        for (name, tokens) in layers.into_iter().rev().flat_map(|layer| &layer.own) {
            match tokens {
                Some(tokens) => all.insert(&**name, tokens),
                None => all.remove(&**name),
            };
        }
        all
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.address() == other.address()
    }

    /// Stands for these properties as long as they exist.
    pub fn address(&self) -> *const () {
        self.0.as_ref().map_or(std::ptr::null(), |layer| Rc::as_ptr(layer).cast())
    }
}

impl PartialEq for CustomProperties {
    fn eq(&self, other: &Self) -> bool {
        let (mut one, mut two) = (self, other);
        // Those that come from the same rules have the same layers. Others may
        // be taken for different when they are not, which only costs time.
        while !one.is_same(two) {
            match (&one.0, &two.0) {
                (Some(a), Some(b)) if a.has_same(b) => (one, two) = (&a.outer, &b.outer),
                _ => return false,
            }
        }
        true
    }
}

impl Layer {
    fn has_same(&self, other: &Self) -> bool {
        let is_same = |a: &Option<Tokens>, b: &Option<Tokens>| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        self.registry.as_ref().map(Rc::as_ptr) == other.registry.as_ref().map(Rc::as_ptr)
            && self.own.len() == other.own.len()
            && self.own.iter().all(|(name, own)| other.own.get(name).is_some_and(|b| is_same(own, b)))
    }
}

impl std::fmt::Debug for CustomProperties {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_map().entries(self.all()).finish()
    }
}
