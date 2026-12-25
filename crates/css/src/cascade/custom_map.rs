//! The custom properties of an element, on top of those of its parent.

use super::registry::Registry;
use crate::hash::FastMap;
use crate::syntax::Token;
use crate::values::registered::Registration;
use std::rc::Rc;

pub type Tokens = Rc<[Token]>;

/// Some properties with what they are here. `None` if they have no value.
pub type Values = FastMap<Rc<str>, Option<Tokens>>;

/// Pages set hundreds of properties at the top and few further inside. So
/// elements only hold what differs, and elements that set nothing share all
/// with their parent. Below everything are the initial values of registered
/// properties, if a page has any.
#[derive(Clone, Default)]
pub struct CustomProperties(Option<Rc<Layer>>);

struct Layer {
    /// `None` for what is not set here but further out.
    own: Values,
    outer: CustomProperties,
    /// Whether these are only for the element itself. Such a layer is always on
    /// top, and has those registered properties that do not inherit.
    is_local: bool,
    /// Whether there are notes about attributes here or further out.
    has_notes: bool,
    registry: Option<Rc<Registry>>,
}

/// What notes start with. No page can set such a property.
const NOTE: &str = "attr(";

/// The custom property that notes that the value of another is from an
/// attribute.
pub fn note(name: &str) -> String {
    format!("{NOTE}{name}")
}

/// The name of the property that this is a note about, or its own.
fn subject(name: &str) -> &str {
    name.strip_prefix(NOTE).unwrap_or(name)
}

impl CustomProperties {
    /// Those of the element around a root element.
    pub fn initial(registry: Rc<Registry>) -> Self {
        let own = registry.initial_values().map(|(name, value)| (name.clone(), Some(value.clone())));
        let own = own.collect();
        Self::layer(own, Self::default(), false, Some(registry))
    }

    fn layer(own: Values, outer: Self, is_local: bool, registry: Option<Rc<Registry>>) -> Self {
        let has_notes = outer.has_notes() || own.keys().any(|name| name.starts_with(NOTE));
        Self(Some(Layer { own, outer, is_local, has_notes, registry }.into()))
    }

    fn has_notes(&self) -> bool {
        self.0.as_ref().is_some_and(|layer| layer.has_notes)
    }

    /// Whether the value of a property is from an attribute.
    pub fn is_from_attribute(&self, name: &str) -> bool {
        self.has_notes() && self.get(&note(name)).is_some()
    }

    pub fn registry(&self) -> Option<&Rc<Registry>> {
        self.0.as_ref()?.registry.as_ref()
    }

    /// What the page says about a property.
    pub fn registered(&self, name: &str) -> Option<&Registration> {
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

    /// What children have if nothing sets theirs.
    pub fn inherited(&self) -> Self {
        match &self.0 {
            Some(layer) if layer.is_local => layer.outer.clone(),
            _ => self.clone(),
        }
    }

    /// The same with some that differ.
    pub fn with(&self, mut own: Values) -> Self {
        let Some(registry) = self.registry().filter(|registry| registry.has_local()) else {
            return self.with_inherited(own);
        };
        let mut local = match &self.0 {
            Some(layer) if layer.is_local => layer.own.clone(),
            _ => Values::default(),
        };
        own.retain(|name, tokens| {
            let is_local = registry.get(subject(name)).is_some_and(|registered| !registered.inherits);
            if is_local {
                local.insert(name.clone(), tokens.take());
            }
            !is_local
        });
        let outer = self.inherited().with_inherited(own);
        local.retain(|name, tokens| outer.get(name) != tokens.as_ref());
        if local.is_empty() {
            return outer;
        }
        let registry = Some(registry.clone());
        Self::layer(local, outer, true, registry)
    }

    /// Nothing here may be only for the element itself.
    fn with_inherited(&self, mut own: Values) -> Self {
        own.retain(|name, tokens| self.get(name) != tokens.as_ref());
        if own.is_empty() {
            return self.clone();
        }
        // Every layer is at least twice as large as the one on top of it, so
        // that there are never many.
        let mut outer = self.clone();
        while let Some(layer) = outer.0.clone().filter(|layer| layer.own.len() < own.len() * 2) {
            for (name, tokens) in &layer.own {
                own.entry(name.clone()).or_insert_with(|| tokens.clone());
            }
            outer = layer.outer.clone();
        }
        Self::layer(own, outer, false, self.registry().cloned())
    }

    fn layers(&self) -> impl Iterator<Item = &Rc<Layer>> {
        std::iter::successors(self.0.as_ref(), |layer| layer.outer.0.as_ref())
    }

    /// Everything that is set.
    pub fn all(&self) -> FastMap<&str, &Tokens> {
        let layers: Vec<&Rc<Layer>> = self.layers().collect();
        let mut all = FastMap::default();
        for (name, tokens) in layers.into_iter().rev().flat_map(|layer| &layer.own) {
            // Pages did not set these.
            if name.contains('(') {
                continue;
            }
            match tokens {
                Some(tokens) => all.insert(&**name, tokens),
                None => all.remove(&**name),
            };
        }
        all
    }

    /// The names of registered properties that are not the same in both, or of
    /// `any` ones. Those that a page has registered in another way since are
    /// not among them.
    pub fn changes(&self, other: &Self, any: bool) -> Vec<Rc<str>> {
        if self.is_same(other) {
            return Vec::new();
        }
        let (own, others) = match (self.registry(), other.registry()) {
            (None, None) if any => return self.differences(other),
            (Some(a), Some(b)) if any && (Rc::ptr_eq(a, b) || a == b) => return self.differences(other),
            (Some(a), Some(b)) => (a, b),
            _ => return Vec::new(),
        };
        let is_same = |name: &str| {
            let of = |registry: &Registry| registry.get(name).map(|registration| registration.syntax.clone());
            Rc::ptr_eq(own, others) || of(own) == of(others)
        };
        let changes = own.typed().filter(|name| self.get(name) != other.get(name) && is_same(name));
        let mut names: Vec<_> = changes.cloned().collect();
        names.sort_unstable();
        names
    }

    /// The names of what is not the same in both, in order. This only looks at
    /// what they do not share.
    fn differences(&self, other: &Self) -> Vec<Rc<str>> {
        let mut names: Vec<Rc<str>> = Vec::new();
        for (own, other) in [(self, other), (other, self)] {
            let is_shared = |layer: &Rc<Layer>| other.layers().any(|known| Rc::ptr_eq(known, layer));
            for layer in own.layers().take_while(|layer| !is_shared(layer)) {
                names.extend(layer.own.keys().filter(|name| !name.contains('(')).cloned());
            }
        }
        names.sort_unstable();
        names.dedup();
        names.retain(|name| self.get(name) != other.get(name));
        names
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
        let has_same_registry = || match (&self.registry, &other.registry) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || a == b,
            (None, None) => true,
            _ => false,
        };
        self.is_local == other.is_local
            && has_same_registry()
            && self.own.len() == other.own.len()
            && self.own.iter().all(|(name, own)| other.own.get(name).is_some_and(|b| is_same(own, b)))
    }
}

impl std::fmt::Debug for CustomProperties {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_map().entries(self.all()).finish()
    }
}
