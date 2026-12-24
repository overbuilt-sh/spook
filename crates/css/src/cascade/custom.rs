//! Custom properties: <https://drafts.csswg.org/css-variables/>

pub use super::custom_map::{CustomProperties, Tokens};
use super::functions::{Facts, MAX_DEPTH, Properties, has_references, is_own, note, substitute};
use super::presentation::with_units;
use crate::hash::FastMap;
use crate::syntax::Cursor;
use crate::values::{Declaration, Unparsed, Value, parse_property, scheme, wide_keyword};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Works out the custom properties of an element. `declarations` must be in
/// ascending order of precedence.
pub fn compute(declarations: &[&Declaration], parent: &CustomProperties, facts: Facts) -> CustomProperties {
    let mut specified: FastMap<Rc<str>, &Value> = FastMap::default();
    for declaration in declarations {
        if let Value::Custom(name, value) = &declaration.value {
            specified.insert(name.clone(), value);
        }
    }
    if specified.is_empty() {
        return parent.clone();
    }
    // Properties keep what counts siblings for where they are used.
    let facts = Facts { place: None, ..facts };
    let mut resolver =
        Resolver { specified: &specified, parent, facts, done: FastMap::default(), path: Vec::new() };
    let mut all: FastMap<_, _> =
        specified.keys().map(|name| (name.clone(), resolver.property(name))).collect();
    for (name, done) in &resolver.done {
        let note = note(name);
        if done.has_attributes || parent.get(&note).is_some() {
            all.insert(note.into(), done.has_attributes.then(|| Rc::new([]) as Tokens));
        }
    }
    parent.with(all)
}

struct Resolver<'a> {
    specified: &'a FastMap<Rc<str>, &'a Value>,
    parent: &'a CustomProperties,
    facts: Facts<'a>,
    done: FastMap<Rc<str>, Done>,
    /// The properties being worked out, each because of the one before. Those
    /// that are part of a cycle have the first one here that they lead to.
    path: Vec<(Rc<str>, Option<usize>)>,
}

#[derive(Clone)]
struct Done {
    tokens: Option<Tokens>,
    /// What it led to while that was being worked out.
    cycle: Option<Rc<str>>,
    /// Whether any of it is from an attribute.
    has_attributes: bool,
}

impl Resolver<'_> {
    /// Notes that the property being worked out leads to one that is, too.
    fn close_cycle(&mut self, name: &str) {
        let Some(start) = self.path.iter().position(|(other, _)| **other == *name) else { return };
        for (_, first) in &mut self.path[start..] {
            *first = Some(first.map_or(start, |first| first.min(start)));
        }
    }

    /// Whatever leads to a property of a cycle that is not closed yet is part
    /// of that cycle.
    fn join_cycle(&mut self, done: &Done) {
        let mut next = done.cycle.clone();
        while let Some(name) = next {
            next = match self.done.get(&name) {
                Some(done) => done.cycle.clone().filter(|outer| *outer != name),
                None => return self.close_cycle(&name),
            };
        }
    }

    fn property(&mut self, name: &str) -> Option<Tokens> {
        if let Some(done) = self.done.get(name).cloned() {
            self.join_cycle(&done);
            return done.tokens;
        }
        let Some((name, value)) = self.specified.get_key_value(name) else {
            return self.parent.get(name).cloned();
        };
        if self.path.iter().any(|(other, _)| other == name) {
            self.close_cycle(name);
            return None;
        }
        let inherited = || self.parent.get(name).cloned();
        let mut cycle = None;
        let mut has_attributes = false;
        let tokens = match *value {
            Value::Tokens(tokens) if !has_references(tokens) => Some(tokens.clone()),
            Value::Tokens(tokens) if self.path.len() < MAX_DEPTH => {
                self.path.push((name.clone(), None));
                let result = substitute(tokens, self);
                let first = self.path.last().and_then(|(_, first)| *first);
                cycle = first.map(|first| self.path[first].0.clone());
                self.path.pop();
                let result = result.filter(|_| cycle.is_none());
                has_attributes = result.as_ref().is_some_and(|(_, has)| *has);
                let tokens = result.map(|(tokens, _)| tokens);
                match tokens.as_ref().and_then(|t| wide_keyword(Cursor::new(t))) {
                    None => tokens.map(Into::into),
                    Some(Value::Initial) => None,
                    Some(_) => inherited(),
                }
            }
            Value::Inherit | Value::Unset | Value::Revert | Value::RevertLayer | Value::RevertRule => {
                inherited()
            }
            _ => None,
        };
        self.done.insert(name.clone(), Done { tokens: tokens.clone(), cycle, has_attributes });
        tokens
    }
}

impl Properties for Resolver<'_> {
    fn get(&mut self, name: &str) -> Option<Tokens> {
        if let Some(name) = name.strip_prefix("attr(")
            && let Some(done) = self.done.get(name)
        {
            return done.has_attributes.then(|| Rc::new([]) as Tokens);
        }
        self.property(name)
    }

    fn inherited(&self, name: &str) -> Option<Tokens> {
        self.parent.get(name).cloned()
    }

    fn facts(&self) -> Facts<'_> {
        self.facts
    }
}

/// An element whose custom properties are known.
pub struct Known<'a> {
    pub custom: &'a CustomProperties,
    pub parent: Option<&'a CustomProperties>,
    pub facts: Facts<'a>,
}

impl Properties for Known<'_> {
    fn get(&mut self, name: &str) -> Option<Tokens> {
        self.custom.get(name).cloned()
    }

    fn inherited(&self, name: &str) -> Option<Tokens> {
        self.parent?.get(name).cloned()
    }

    fn facts(&self) -> Facts<'_> {
        self.facts
    }
}

type Parsed = (Rc<Unparsed>, CustomProperties, Rc<[Declaration]>);

/// Parses declarations again once their `var()`s and the scheme are known. Elements that
/// share custom properties and rules share the result.
#[derive(Default)]
pub struct Substitutions {
    parsed: RefCell<FastMap<(*const Unparsed, *const (), bool), Parsed>>,
}

/// More results than this are not worth their memory.
const MAX_PARSED: usize = 50_000;

impl Substitutions {
    /// Lets go of old results if there are many.
    pub fn trim(&mut self) {
        if self.parsed.get_mut().len() > MAX_PARSED {
            self.parsed.get_mut().clear();
        }
    }

    pub fn resolve<'a>(
        &self,
        declaration: &'a Declaration,
        known: &Known,
        dark: bool,
    ) -> Cow<'a, Declaration> {
        let Value::Unparsed(unparsed) = &declaration.value else { return Cow::Borrowed(declaration) };
        let custom = known.custom;
        // Keeping both alive in the map keeps their addresses from being reused.
        let key = (Rc::as_ptr(unparsed), custom.address(), dark);
        let find = |longhands: &[Declaration]| {
            let value = longhands.iter().rev().find(|d| d.property == declaration.property);
            // Invalid at computed-value time is the same as `unset`.
            let logical = declaration.logical || value.is_some_and(|d| d.logical);
            let value = value.map_or(Value::Unset, |d| d.value.clone());
            Cow::Owned(Declaration { value, logical, ..*declaration })
        };
        if let Some((.., longhands)) = self.parsed.borrow().get(&key) {
            return find(longhands);
        }
        let is_shared = Cell::new(!is_own(&unparsed.tokens));
        let place = || {
            is_shared.set(false);
            known.facts.place.map_or([1; 2], |place| place())
        };
        let mut longhands = Vec::new();
        let facts = Facts { place: Some(&place), ..known.facts };
        let result = substitute(&unparsed.tokens, &mut Known { facts, ..*known });
        if let Some((tokens, _)) = result {
            let tokens = match scheme::has_two_sides(&unparsed.property, &tokens) {
                true => scheme::one_side(&tokens, dark),
                false => tokens,
            };
            let tokens = if unparsed.is_plain { with_units(tokens) } else { tokens };
            parse_property(&unparsed.property, Cursor::new(&tokens), false, &mut longhands);
        }
        let found = find(&longhands);
        if is_shared.get() {
            self.parsed.borrow_mut().insert(key, (unparsed.clone(), custom.clone(), longhands.into()));
        }
        found
    }
}
