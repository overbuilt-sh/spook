//! Names as numbers. Style sheets only ever ask about so many of them, and
//! numbers are quick to compare.

use super::matching::matches_attribute;
use super::scope::ScopeRule;
use super::{
    AttributeMatch, AttributeSelector, Combinator, Compound, PseudoClass, Reach, Selector, SelectorList,
};
use crate::hash::{FastMap, FastSet};
use spook_dom::Element;
use std::borrow::Cow;
use std::rc::Rc;

/// Stands for an id, class, tag or attribute that some selector asks for.
pub type Name = u32;

/// A tag or attribute in lower case. Whether the case matters depends on the
/// element, so names that only differ in that have the same number.
fn lower(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|b| b.is_ascii_uppercase()) { name.to_ascii_lowercase().into() } else { name.into() }
}

#[derive(Default)]
struct Tables {
    ids: FastMap<Box<str>, Name>,
    classes: FastMap<Box<str>, Name>,
    tags: FastMap<Box<str>, Name>,
    attributes: FastMap<Box<str>, Name>,
}

/// All names in the selectors of a style engine.
#[derive(Default)]
pub struct Names {
    all: Tables,
    /// Those that came with the last style sheets.
    latest: Tables,
    count: Name,
    /// What selectors ask about the values of attributes.
    tests: FastMap<Name, Vec<AttributeSelector>>,
    /// Selectors of outer rules, which many inner ones share.
    seen: FastSet<*const SelectorList>,
}

impl Tables {
    /// The names of an element that are in here.
    fn of(&self, element: &Element) -> Vec<Name> {
        let mut names = Vec::new();
        if !self.tags.is_empty() {
            names.extend(self.tags.get(&*lower(&element.name)));
        }
        if !self.attributes.is_empty() || !self.ids.is_empty() {
            for attribute in &element.attributes {
                names.extend(self.attributes.get(&*lower(&attribute.name)));
                // Selectors only have the local name.
                if attribute.prefix().is_some() {
                    names.extend(self.attributes.get(&*lower(attribute.local_name())));
                }
                if attribute.name == "id" {
                    names.extend(self.ids.get(attribute.value.as_str()));
                }
            }
        }
        // Something may animate these, so attributes do not have them all.
        if !self.classes.is_empty() {
            names.extend(element.classes().filter_map(|class| self.classes.get(class)));
        }
        names
    }
}

impl Names {
    /// From here on, only names that are not known yet are new.
    pub fn settle(&mut self) {
        self.latest = Tables::default();
    }

    pub fn has_latest(&self) -> bool {
        let Tables { ids, classes, tags, attributes } = &self.latest;
        [ids, classes, tags, attributes].iter().any(|names| !names.is_empty())
    }

    fn number_one(&mut self, table: fn(&mut Tables) -> &mut FastMap<Box<str>, Name>, name: &str) -> Name {
        if let Some(known) = table(&mut self.all).get(name) {
            return *known;
        }
        self.count += 1;
        table(&mut self.all).insert(name.into(), self.count);
        table(&mut self.latest).insert(name.into(), self.count);
        self.count
    }

    fn attribute(&self, name: &str) -> Option<Name> {
        self.all.attributes.get(&*lower(name)).copied()
    }

    /// The number of an attribute, if selectors can tell two versions of an
    /// element apart by it.
    pub fn changed_attribute(&self, name: &str, old: &Element, new: &Element) -> Option<Name> {
        let prefixed = |element: &Element| {
            let attribute = element.attributes.iter().find(|attribute| attribute.name == name)?;
            attribute.prefix().and_then(|_| self.attribute(attribute.local_name()))
        };
        // These are too rare to find out what changed.
        if let Some(number) = prefixed(old).or_else(|| prefixed(new)) {
            return Some(number);
        }
        let number = self.attribute(name)?;
        let mut tests = self.tests.get(&number).into_iter().flatten();
        let is_other = old.attr(name).is_some() != new.attr(name).is_some()
            || tests.any(|test| matches_attribute(test, old) != matches_attribute(test, new));
        is_other.then_some(number)
    }

    pub fn id(&self, name: &str) -> Option<Name> {
        self.all.ids.get(name).copied()
    }

    pub fn class(&self, name: &str) -> Option<Name> {
        self.all.classes.get(name).copied()
    }

    /// Gives numbers to all names in a selector.
    pub fn number(&mut self, selector: &mut Selector) {
        self.compound(&mut selector.subject);
        selector.ancestry.iter_mut().for_each(|(_, compound)| self.compound(compound));
    }

    fn list(&mut self, list: &mut SelectorList) {
        list.0.iter_mut().for_each(|selector| self.number(selector));
    }

    /// These selectors are shared as well.
    pub fn scope(&mut self, scope: &ScopeRule) {
        scope.start.iter().chain(&scope.end).for_each(|list| self.list(&mut list.clone()));
    }

    fn compound(&mut self, compound: &mut Compound) {
        compound.names = Some(self.own(compound));
        compound.pseudo_classes.iter_mut().for_each(|pseudo| self.pseudo(pseudo));
        match compound.reach.as_deref_mut() {
            Some(Reach::Slotted(list)) => self.list(list),
            Some(Reach::Part { state, .. }) => state.iter_mut().for_each(|pseudo| self.pseudo(pseudo)),
            Some(Reach::ViewTransition { .. }) | None => {}
        }
    }

    fn pseudo(&mut self, pseudo: &mut PseudoClass) {
        match pseudo {
            PseudoClass::Not(list)
            | PseudoClass::Is(list)
            | PseudoClass::Where(list)
            | PseudoClass::Host(Some(list))
            | PseudoClass::HostContext(list)
            | PseudoClass::Nth { of: Some(list), .. } => self.list(list),
            PseudoClass::Has(list) => {
                list.iter_mut().for_each(|relative| self.number(&mut Rc::make_mut(relative).1));
            }
            // These are shared, so they stay as they are and are compared as
            // text. Their names still have to be known.
            PseudoClass::Nesting(Some(list)) if self.seen.insert(Rc::as_ptr(list)) => {
                self.list(&mut SelectorList::clone(list));
            }
            _ => {}
        }
    }

    fn own(&mut self, compound: &Compound) -> Box<[Name]> {
        let mut names = Vec::new();
        names.extend(compound.ids.iter().map(|name| self.number_one(|t| &mut t.ids, name)));
        names.extend(compound.classes.iter().map(|name| self.number_one(|t| &mut t.classes, name)));
        for attribute in &compound.attributes {
            let name = self.number_one(|t| &mut t.attributes, &lower(&attribute.name));
            names.push(name);
            if attribute.operator != AttributeMatch::Exists {
                let tests = self.tests.entry(name).or_default();
                if !tests.contains(attribute) {
                    tests.push(attribute.clone());
                }
            }
        }
        names.extend(compound.tag.iter().map(|name| self.number_one(|t| &mut t.tags, &lower(name))));
        names.into()
    }

    /// The names that a compound asks for itself, the most selective first.
    pub fn asked(&self, compound: &Compound) -> Vec<Name> {
        if let Some(names) = &compound.names {
            return names.to_vec();
        }
        let all = &self.all;
        let ids = compound.ids.iter().filter_map(|name| all.ids.get(name.as_str()));
        let classes = compound.classes.iter().filter_map(|name| all.classes.get(name.as_str()));
        let attributes = compound.attributes.iter().filter_map(|a| all.attributes.get(&*lower(&a.name)));
        let tag = compound.tag.iter().filter_map(|name| all.tags.get(&*lower(name)));
        ids.chain(classes).chain(attributes).chain(tag).copied().collect()
    }

    /// A name that all elements which match a compound have.
    pub fn key(&self, compound: &Compound) -> Option<Name> {
        let mut next = Some(compound);
        while let Some(compound) = next {
            if let Some(name) = self.asked(compound).first() {
                return Some(*name);
            }
            next = compound.only_parent();
        }
        None
    }

    /// What has to be around an element for a selector to match it.
    pub fn around(&self, selector: &Selector) -> Filter {
        let mut filter = Filter::default();
        for (combinator, compound) in &selector.ancestry {
            // What is around a sibling is around the element too.
            if matches!(combinator, Combinator::Descendant | Combinator::Child) {
                self.asked(compound).iter().for_each(|name| filter.add(*name));
            }
        }
        filter
    }

    /// The names of an element that selectors ask for.
    pub fn of(&self, element: &Element) -> Box<[Name]> {
        self.all.of(element).into()
    }

    /// Those that came with the last style sheets.
    pub fn latest_of(&self, element: &Element) -> Vec<Name> {
        self.latest.of(element)
    }
}

/// Tells quickly that something is not in a set of names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Filter([u64; 4]);

impl Filter {
    pub fn add(&mut self, name: Name) {
        let hash = u64::from(name).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0[(hash >> 62) as usize] |= 1 << (hash >> 56 & 63);
    }

    pub fn join(mut self, other: Self) -> Self {
        self.0.iter_mut().zip(other.0).for_each(|(own, other)| *own |= other);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }

    /// Whether all that is in the other one may be in this one.
    pub fn may_contain(&self, other: &Self) -> bool {
        self.0.iter().zip(other.0).all(|(own, other)| other & !own == 0)
    }
}

impl<'a> FromIterator<&'a Name> for Filter {
    fn from_iter<T: IntoIterator<Item = &'a Name>>(names: T) -> Self {
        let mut filter = Self::default();
        names.into_iter().for_each(|name| filter.add(*name));
        filter
    }
}
