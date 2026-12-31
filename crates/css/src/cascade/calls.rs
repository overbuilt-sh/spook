//! What calls of functions that a page defines come to:
//! <https://drafts.csswg.org/css-mixins-1/#evaluating-custom-functions>

use super::custom_map::Tokens;
use super::functions::{Facts, MAX_DEPTH, Properties, has_references, substitute};
use crate::hash::FastMap;
use crate::selectors::work;
use crate::syntax::container::Numeric;
use crate::syntax::function::{Function, Parameter, RESULT};
use crate::syntax::{ContainerQueries, Cursor, Token};
use crate::values::registered::Syntax;
use crate::values::{Value, wide_keyword};
use spook_dom::NodeId;
use std::rc::Rc;

/// The most calls that the style of one element may take. A few functions that
/// each call the one before twice would otherwise never end.
const MAX_CALLS: usize = 10_000;

/// Finds the functions of an element.
pub trait Calls {
    /// The tree of the style sheet that a value is from.
    fn tree(&self, value: *const Value) -> NodeId;
    /// The function with a name that a tree has, or else one further out, and
    /// the tree that it is from.
    fn find(&self, name: &str, tree: NodeId) -> Option<(Rc<Function>, NodeId)>;
    /// Whether what is in these rules applies.
    fn matches(&self, containers: &[Rc<ContainerQueries>]) -> bool;
}

/// Where a value is, which tells it from others.
pub fn address(value: &Value) -> *const Value {
    match value {
        Value::Custom(_, value) => &raw const **value,
        value => value,
    }
}

/// What is being worked out, each because of the one before.
#[derive(Default)]
pub struct Path {
    /// Those that are part of a cycle have the first one here that they lead to.
    open: Vec<(Rc<str>, Option<usize>)>,
    /// What others led to while they were being worked out.
    cycles: FastMap<Rc<str>, Rc<str>>,
    /// How many calls there were.
    calls: usize,
    /// How many styles are being worked out that units are relative to. The same
    /// function can be called for each of them without leading to itself.
    pub stages: usize,
}

impl Path {
    pub fn is_deep(&self) -> bool {
        self.open.len() >= MAX_DEPTH
    }

    pub fn is_open(&self, name: &str) -> bool {
        self.open.iter().any(|(other, _)| **other == *name)
    }

    pub fn enter(&mut self, name: Rc<str>) {
        self.open.push((name, None));
    }

    /// Notes that what is being worked out leads to something that is, too.
    pub fn close(&mut self, name: &str) {
        let Some(start) = self.open.iter().position(|(other, _)| **other == *name) else { return };
        for (_, first) in &mut self.open[start..] {
            *first = Some(first.map_or(start, |first| first.min(start)));
        }
    }

    /// Whatever leads to something of a cycle that is not closed yet is part of
    /// that cycle.
    pub fn join(&mut self, name: &str) {
        let mut next = self.cycles.get(name).cloned();
        for _ in 0..=self.cycles.len() {
            let Some(name) = next else { return };
            if self.is_open(&name) {
                return self.close(&name);
            }
            next = self.cycles.get(&name).filter(|outer| **outer != name).cloned();
        }
    }

    /// Ends the last one. Returns whether it is in a cycle.
    pub fn leave(&mut self) -> bool {
        let Some((name, first)) = self.open.pop() else { return false };
        let Some(first) = first else {
            // Hardly any page has one.
            if !self.cycles.is_empty() {
                work::extra();
                self.cycles.remove(&name);
            }
            return false;
        };
        let start = self.open.get(first).map_or_else(|| name.clone(), |(start, _)| start.clone());
        self.cycles.insert(name, start);
        true
    }

    /// Takes away the note that the last one is in a cycle.
    pub fn take_mark(&mut self) -> Option<usize> {
        self.open.last_mut()?.1.take()
    }

    /// Adds such a note to what there is.
    pub fn mark(&mut self, mark: Option<usize>) {
        if let Some((_, first)) = self.open.last_mut() {
            *first = match (*first, mark) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
    }
}

/// A value, and whether any of it is from an attribute.
pub type Found = (Vec<Token>, bool);

/// The value of a call in the value of `property`. `None` if it has none.
/// `arguments` has nothing for those that are not there or not valid.
pub fn call(
    outer: &mut dyn Properties,
    property: &str,
    (function, tree): (Rc<Function>, NodeId),
    arguments: Vec<Option<Found>>,
) -> Option<Found> {
    let path = outer.path();
    let name: Rc<str> = format!("({:p} {}", Rc::as_ptr(&function), path.stages).into();
    if path.is_open(&name) {
        path.close(&name);
        return None;
    }
    if path.is_deep() || path.calls >= MAX_CALLS {
        return None;
    }
    path.calls += 1;
    let id = path.calls;
    path.enter(name);
    let (mut locals, mut result): (FastMap<&str, &Tokens>, Option<&Tokens>) = Default::default();
    {
        let Facts { viewport, calls, .. } = outer.facts();
        for local in &function.body {
            let applies = local.media.iter().all(|media| viewport.is_some_and(|v| media.matches(v)))
                && (local.containers.is_empty()
                    || calls.is_some_and(|calls| calls.matches(&local.containers)));
            if !applies {
                continue;
            }
            match &*local.name {
                RESULT => result = Some(&local.value),
                name => _ = locals.insert(name, &local.value),
            }
        }
    }
    let found = {
        let names: Vec<&str> = locals.keys().copied().collect();
        let mut frame = Frame {
            outer: &mut *outer,
            parameters: &function.parameters,
            arguments,
            locals,
            is_body: true,
            id,
            tree,
            done: FastMap::default(),
        };
        // Those that nothing uses can make a cycle, too.
        for parameter in &function.parameters {
            frame.value(&parameter.name, false);
        }
        for name in names {
            frame.value(name, true);
        }
        result.and_then(|tokens| {
            let (value, has_attributes) = substitute(property, tokens, &mut frame)?;
            Some(match &function.returns {
                Some(syntax) => (frame.typed(syntax, &value)?.to_vec(), has_attributes),
                None => (value, has_attributes),
            })
        })
    };
    let is_cyclic = outer.path().leave();
    found.filter(|_| !is_cyclic)
}

/// The custom properties during a call.
struct Frame<'a> {
    /// Those where the call is.
    outer: &'a mut dyn Properties,
    parameters: &'a [Parameter],
    arguments: Vec<Option<Found>>,
    /// What the body sets.
    locals: FastMap<&'a str, &'a Tokens>,
    /// Whether that counts, which it does not in the default of a parameter.
    is_body: bool,
    /// Tells it from other calls.
    id: usize,
    /// Where the function is from.
    tree: NodeId,
    /// The values of locals, which have `true`, and of parameters.
    done: FastMap<(bool, Rc<str>), (Option<Tokens>, bool)>,
}

impl Frame<'_> {
    fn parameter(&self, name: &str) -> Option<usize> {
        self.parameters.iter().position(|parameter| *parameter.name == *name)
    }

    /// Whether the function itself says what a property is, and whether that is
    /// in its body.
    fn own(&self, name: &str) -> Option<bool> {
        if self.is_body && self.locals.contains_key(name) {
            return Some(true);
        }
        self.parameter(name).map(|_| false)
    }

    /// The value of a local or a parameter.
    fn value(&mut self, name: &str, is_local: bool) -> Option<Tokens> {
        let mark: Rc<str> = format!("({}{}{name}", self.id, if is_local { ' ' } else { ':' }).into();
        let key = (is_local, name.into());
        if let Some((tokens, _)) = self.done.get(&key) {
            let tokens = tokens.clone();
            self.outer.path().join(&mark);
            return tokens;
        }
        let path = self.outer.path();
        if path.is_open(&mark) {
            path.close(&mark);
            return None;
        }
        if path.is_deep() {
            return None;
        }
        path.enter(mark);
        let was_body = std::mem::replace(&mut self.is_body, is_local);
        let parameters = self.parameters;
        let found = match (is_local, self.parameter(name)) {
            (true, at) => {
                let tokens = self.locals.get(name).copied().cloned();
                let syntax = at.and_then(|at| parameters[at].syntax.as_ref());
                tokens.and_then(|tokens| self.read(name, &tokens, syntax, is_local))
            }
            (false, Some(at)) => {
                let Parameter { syntax, default, .. } = &parameters[at];
                let given = self.arguments[at].take();
                let given = given.and_then(|(tokens, has_attributes)| {
                    let (tokens, more) = self.settle(name, &tokens, syntax.as_ref(), is_local)?;
                    Some((tokens, has_attributes || more))
                });
                given.or_else(|| self.read(name, default.as_ref()?, syntax.as_ref(), is_local))
            }
            (false, None) => None,
        };
        self.is_body = was_body;
        let is_cyclic = self.outer.path().leave();
        let (tokens, has_attributes) = match found.filter(|_| !is_cyclic) {
            Some((tokens, has_attributes)) => (Some(tokens), has_attributes),
            None => (None, false),
        };
        self.done.insert(key, (tokens.clone(), has_attributes));
        tokens
    }

    /// What a declaration comes to.
    fn read(
        &mut self,
        name: &str,
        tokens: &Tokens,
        syntax: Option<&Syntax>,
        is_local: bool,
    ) -> Option<(Tokens, bool)> {
        if !has_references(tokens) {
            return self.settle(name, tokens, syntax, is_local);
        }
        let (tokens, has_attributes) = substitute(name, tokens, self)?;
        let (tokens, more) = self.settle(name, &tokens, syntax, is_local)?;
        Some((tokens, has_attributes || more))
    }

    /// The same once nothing in it stands for something else.
    fn settle(
        &mut self,
        name: &str,
        tokens: &[Token],
        syntax: Option<&Syntax>,
        is_local: bool,
    ) -> Option<(Tokens, bool)> {
        let mut value = Cursor::new(tokens);
        value.trim();
        match wide_keyword(value) {
            Some(Value::Initial) if is_local && self.parameter(name).is_some() => {
                let tokens = self.value(name, false)?;
                let is_from_attribute = self.done.get(&(false, name.into())).is_some_and(|(_, has)| *has);
                Some((tokens, is_from_attribute))
            }
            Some(Value::Inherit) => {
                let mut tokens = self.outer.get(name)?;
                if let Some(syntax) = syntax {
                    tokens = self.outer.typed(syntax, &tokens)?;
                }
                Some((tokens, self.outer.is_from_attribute(name)))
            }
            Some(_) => None,
            None => match syntax {
                Some(syntax) => Some((self.outer.typed(syntax, value.tokens())?, false)),
                None => Some((value.tokens().into(), false)),
            },
        }
    }
}

impl Properties for Frame<'_> {
    fn get(&mut self, name: &str) -> Option<Tokens> {
        match self.own(name) {
            Some(is_local) => self.value(name, is_local),
            None => self.outer.get(name),
        }
    }

    fn inherited(&mut self, name: &str) -> Option<Tokens> {
        self.outer.get(name)
    }

    fn inherits_attribute(&self, name: &str) -> bool {
        self.outer.is_from_attribute(name)
    }

    fn place(&self) -> Option<[usize; 2]> {
        self.outer.place()
    }

    fn facts(&self) -> Facts<'_> {
        self.outer.facts()
    }

    fn initial(&mut self, name: &str) -> Option<Tokens> {
        if self.own(name).is_none() {
            return self.outer.initial(name);
        }
        // What the call gives it.
        self.parameter(name).and_then(|_| self.value(name, false))
    }

    fn compared(&mut self, name: &str, value: &[Token]) -> Option<Tokens> {
        if self.own(name).is_none() {
            return self.outer.compared(name, value);
        }
        let parameters = self.parameters;
        let syntax = self.parameter(name).and_then(|at| parameters[at].syntax.as_ref());
        match syntax {
            Some(syntax) => self.outer.typed(syntax, value),
            None => Some(value.into()),
        }
    }

    fn typed(&mut self, syntax: &Syntax, value: &[Token]) -> Option<Tokens> {
        self.outer.typed(syntax, value)
    }

    fn numeric(&mut self, value: &[Token]) -> Option<Numeric> {
        self.outer.numeric(value)
    }

    fn is_from_attribute(&self, name: &str) -> bool {
        match self.own(name) {
            Some(is_local) => self.done.get(&(is_local, name.into())).is_some_and(|(_, has)| *has),
            None => self.outer.is_from_attribute(name),
        }
    }

    fn function(&self, name: &str) -> Option<(Rc<Function>, NodeId)> {
        self.outer.facts().calls?.find(name, self.tree)
    }

    fn path(&mut self) -> &mut Path {
        self.outer.path()
    }

    fn binds(&self, name: &str) -> bool {
        self.own(name).is_some() || self.outer.binds(name)
    }

    fn is_call(&self) -> bool {
        true
    }
}
