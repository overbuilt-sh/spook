//! The custom properties that a page has registered:
//! <https://drafts.css-houdini.org/css-properties-values-api/>

use super::Viewport;
use super::custom_map::Tokens;
use crate::hash::FastMap;
use crate::values::registered::Registration;
use crate::values::typed::Measure;
use crate::values::{Length, viewport_length};
use std::rc::Rc;

/// All of them, for a window of some size. Pages without any have none of this.
#[derive(Debug, Default, PartialEq)]
pub struct Registry {
    all: FastMap<Rc<str>, (Rc<Registration>, Option<Tokens>)>,
    has_local: bool,
}

impl Registry {
    /// The last one with a name counts.
    pub fn new(all: impl Iterator<Item = Rc<Registration>>, viewport: Viewport) -> Self {
        let length = |length: &Length| viewport_length(length, [viewport.width, viewport.height]);
        // Nothing around the root element has a color scheme.
        let measure = &Measure { length: &length, sides: Default::default() };
        let mut found = Self::default();
        for registration in all {
            let initial = registration.initial.as_deref();
            let initial = initial.and_then(|tokens| registration.syntax.compute(tokens, measure));
            found.all.insert(registration.name.clone(), (registration, initial.map(Into::into)));
        }
        found.has_local = found.all.values().any(|(registration, _)| !registration.inherits);
        found
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Whether any of them is not inherited.
    pub fn has_local(&self) -> bool {
        self.has_local
    }

    pub fn get(&self, name: &str) -> Option<&Registration> {
        self.all.get(name).map(|(registration, _)| &**registration)
    }

    /// The names of those that have more than text in them.
    pub fn typed(&self) -> impl Iterator<Item = &Rc<str>> {
        self.all.values().filter(|(own, _)| own.is_typed()).map(|(own, _)| &own.name)
    }

    pub fn initial(&self, name: &str) -> Option<&Tokens> {
        self.all.get(name)?.1.as_ref()
    }

    pub fn initial_values(&self) -> impl Iterator<Item = (&Rc<str>, &Tokens)> {
        self.all.iter().filter_map(|(name, (_, initial))| Some((name, initial.as_ref()?)))
    }
}
