//! Custom properties: <https://drafts.csswg.org/css-variables/>

pub use super::custom_map::{CustomProperties, Tokens};
use super::presentation::with_units;
use super::registered::{Definition, Registry};
use super::typed::{self, Flaw, Stage};
use crate::hash::FastMap;
use crate::syntax::{Cursor, Token};
use crate::values::syntax::Syntax;
use crate::values::{Declaration, Unparsed, Value, parse_property, scheme, wide_keyword};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

/// The most tokens a value may grow to. A few properties that each use the
/// one before twice would otherwise fill up memory.
const MAX_TOKENS: usize = 16_384;
/// The longest chain of properties that refer to each other.
const MAX_DEPTH: usize = 200;

/// Values that effects set, whatever declarations say.
pub type Fixed = FastMap<Rc<str>, Option<Tokens>>;

/// Works out the custom properties of an element. `declarations` must be in
/// ascending order of precedence. Also tells whether some of them need more
/// than `stage` knows. These have no value so far.
pub fn compute(
    declarations: &[&Declaration],
    parent: &CustomProperties,
    substitutions: &Substitutions,
    stage: &Stage,
    fixed: &Fixed,
) -> (CustomProperties, bool) {
    let parent = match (parent.registry(), substitutions.initial.registry()) {
        (None, Some(_)) => &substitutions.initial,
        _ => parent,
    };
    let mut specified: FastMap<Rc<str>, &Value> = FastMap::default();
    for declaration in declarations {
        if let Value::Custom(name, value) = &declaration.value {
            specified.insert(name.clone(), value);
        }
    }
    let own = substitutions.inherited(parent);
    if specified.is_empty() && fixed.is_empty() {
        return (own, false);
    }
    let mut resolver = Resolver {
        specified: &specified,
        parent,
        own: &own,
        fixed,
        substitutions,
        stage,
        is_early: false,
        done: FastMap::default(),
        path: Vec::new(),
    };
    let mut values: Fixed = specified.keys().map(|name| (name.clone(), resolver.property(name))).collect();
    values.extend(fixed.iter().map(|(name, value)| (name.clone(), value.clone())));
    let is_early = resolver.is_early;
    (own.with(values), is_early)
}

struct Resolver<'a> {
    specified: &'a FastMap<Rc<str>, &'a Value>,
    parent: &'a CustomProperties,
    /// What there is without any declaration.
    own: &'a CustomProperties,
    fixed: &'a Fixed,
    substitutions: &'a Substitutions,
    stage: &'a Stage<'a>,
    /// Whether something was not known yet.
    is_early: bool,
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

    /// What a value comes to if the property says what it takes.
    fn typed(&mut self, name: &str, tokens: Tokens, is_direct: bool) -> Option<Tokens> {
        let Some(definition) = self.own.definition(name) else { return Some(tokens) };
        let compute = || typed::compute(&definition.syntax, &tokens, self.stage);
        // Others are new each time.
        let result = if is_direct {
            self.substitutions.typed(&tokens, Rc::as_ptr(definition), compute)
        } else {
            compute()
        };
        match result {
            Ok(tokens) => Some(tokens),
            Err(Flaw::Unfit) => self.own.get(name).cloned(),
            Err(Flaw::Early) => {
                self.is_early = true;
                None
            }
        }
    }

    fn property(&mut self, name: &str) -> Option<Tokens> {
        if let Some(value) = self.fixed.get(name) {
            return value.clone();
        }
        if let Some(done) = self.done.get(name).cloned() {
            self.join_cycle(&done);
            return done.tokens;
        }
        let Some((name, value)) = self.specified.get_key_value(name) else {
            return self.own.get(name).cloned();
        };
        if self.path.iter().any(|(other, _)| other == name) {
            self.close_cycle(name);
            return None;
        }
        let (parent, own) = (self.parent, self.own);
        let keyword = |keyword: &Value| match keyword {
            Value::Inherit => parent.get(name).cloned(),
            Value::Initial => own.registry().and_then(|registry| registry.initial(name)).cloned(),
            _ => own.get(name).cloned(),
        };
        let mut cycle = None;
        let tokens = match *value {
            Value::Tokens(tokens) if !has_references(tokens) => self.typed(name, tokens.clone(), true),
            Value::Tokens(tokens) if self.path.len() < MAX_DEPTH => {
                self.path.push((name.clone(), None));
                let result = substitute(tokens, &mut |name| self.property(name));
                let first = self.path.last().and_then(|(_, first)| *first);
                cycle = first.map(|first| self.path[first].0.clone());
                self.path.pop();
                let tokens = result.filter(|_| cycle.is_none());
                match (tokens.as_ref().and_then(|t| wide_keyword(Cursor::new(t))), tokens) {
                    (Some(word), _) => keyword(&word),
                    (None, Some(tokens)) => self.typed(name, tokens.into(), false),
                    (None, None) => match own.definition(name) {
                        Some(definition) if definition.syntax != Syntax::Any => keyword(&Value::Unset),
                        _ => None,
                    },
                }
            }
            // A chain that is too long.
            Value::Tokens(_) => None,
            word => keyword(word),
        };
        self.done.insert(name.clone(), Done { tokens: tokens.clone(), cycle });
        tokens
    }
}

pub fn has_references(tokens: &[Token]) -> bool {
    tokens.iter().any(|t| matches!(t, Token::Function(name) if name == "var" || name == "env"))
}

/// Replaces every `var()`. `None` if one has neither a value nor a fallback.
fn substitute(tokens: &[Token], lookup: &mut dyn FnMut(&str) -> Option<Tokens>) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    expand(Cursor::new(tokens), lookup, &mut out, 0).then_some(out)
}

fn expand(
    mut cursor: Cursor,
    lookup: &mut dyn FnMut(&str) -> Option<Tokens>,
    out: &mut Vec<Token>,
    depth: usize,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let mut valid = true;
    while let Some(token) = cursor.next() {
        if out.len() > MAX_TOKENS {
            return false;
        }
        let environment = match token {
            Token::Function(name) if name == "var" => false,
            Token::Function(name) if name == "env" => true,
            _ => {
                out.push(token.clone());
                continue;
            }
        };
        let mut body = cursor.block(&Token::CloseParen);
        let mut name = body.take_until(|t| *t == Token::Comma);
        name.trim();
        let value = match name.tokens() {
            // What a page passes to its pictures is kept with a name that no
            // property has.
            [Token::Ident(name)] if environment => {
                safe_area(name).or_else(|| lookup(&format!("env({name}")).filter(|_| name.starts_with("--")))
            }
            [Token::Ident(name)] if name.starts_with("--") => lookup(name),
            _ => None,
        };
        // The fallback counts for cycles even when it is not needed.
        let fallback = body.next().is_some();
        let start = out.len();
        let usable = !fallback || expand(body, lookup, out, depth + 1);
        if let Some(value) = value {
            out.truncate(start);
            out.extend(value.iter().cloned());
        } else {
            valid &= fallback && usable;
        }
    }
    valid && out.len() <= MAX_TOKENS
}

/// Nothing covers the edges of the window: <https://drafts.csswg.org/css-env/>
fn safe_area(name: &str) -> Option<Tokens> {
    name.starts_with("safe-area-inset-").then(|| Rc::new([Token::Dimension(0.0, "px".into())]) as Tokens)
}

/// Whether every `var()` in a value is well formed.
pub fn is_valid(tokens: &[Token], depth: usize) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(function) = token else { continue };
        if function != "var" {
            continue;
        }
        let mut body = cursor.block(&Token::CloseParen);
        // The name may turn out not to be one, which leaves the fallback.
        let mut name = body.take_until(|t| *t == Token::Comma);
        name.trim();
        if name.is_empty() || depth > MAX_DEPTH {
            return false;
        }
        body.next();
        let bad =
            |t: &Token| matches!(t, Token::Semicolon | Token::Delim('!') | Token::BadString | Token::BadUrl);
        let mut rest = body;
        rest.take_until(bad);
        if !rest.is_empty() || !is_valid(body.tokens(), depth + 1) {
            return false;
        }
    }
    true
}

type Parsed = (Rc<Unparsed>, CustomProperties, Rc<[Declaration]>);

/// Parses declarations again once their `var()`s and the scheme are known. Elements that
/// share custom properties and rules share the result.
#[derive(Default)]
pub struct Substitutions {
    parsed: RefCell<FastMap<(*const Unparsed, *const (), bool), Parsed>>,
    /// What the outermost element inherits.
    initial: CustomProperties,
    /// What children start with, by all that their parent has, which is first.
    inherited: RefCell<FastMap<*const (), [CustomProperties; 2]>>,
    /// Values that are the same for all elements, by where they are written
    /// and what they are for.
    typed: RefCell<FastMap<(*const Token, *const Definition), Typed>>,
}

/// The written value, and the computed one.
type Typed = (Tokens, Result<Tokens, Flaw>);

/// More results than this are not worth their memory.
const MAX_PARSED: usize = 50_000;

impl Substitutions {
    pub fn new(registry: Registry) -> Self {
        Self { initial: CustomProperties::initial(registry.into()), ..Self::default() }
    }

    /// What there is in an element that sets nothing.
    fn inherited(&self, parent: &CustomProperties) -> CustomProperties {
        let Some(registry) = parent.registry().filter(|registry| !registry.uninherited().is_empty()) else {
            return parent.clone();
        };
        let mut known = self.inherited.borrow_mut();
        let [_, own] = known.entry(parent.address()).or_insert_with(|| {
            let reset = |name: &Rc<str>| {
                let initial = registry.initial(name);
                (parent.get(name) != initial).then(|| (name.clone(), initial.cloned()))
            };
            let own = parent.with(registry.uninherited().iter().filter_map(reset).collect());
            [parent.clone(), own]
        });
        own.clone()
    }

    /// Values that wait for something are different in each element.
    fn typed(
        &self,
        tokens: &Tokens,
        definition: *const Definition,
        compute: impl FnOnce() -> Result<Tokens, Flaw>,
    ) -> Result<Tokens, Flaw> {
        let key = (tokens.as_ptr(), definition);
        if let Some((_, known)) = self.typed.borrow().get(&key) {
            return if *known == Err(Flaw::Early) { compute() } else { known.clone() };
        }
        let result = compute();
        self.typed.borrow_mut().insert(key, (tokens.clone(), result.clone()));
        result
    }

    /// Lets go of old results if there are many.
    pub fn trim(&mut self) {
        if self.inherited.get_mut().len() > MAX_PARSED {
            self.inherited.get_mut().clear();
        }
        if self.typed.get_mut().len() > MAX_PARSED {
            self.typed.get_mut().clear();
        }
        if self.parsed.get_mut().len() > MAX_PARSED {
            self.parsed.get_mut().clear();
        }
    }

    pub fn resolve<'a>(
        &self,
        declaration: &'a Declaration,
        custom: &CustomProperties,
        dark: bool,
    ) -> Cow<'a, Declaration> {
        let Value::Unparsed(unparsed) = &declaration.value else { return Cow::Borrowed(declaration) };
        // Keeping both alive in the map keeps their addresses from being reused.
        let key = (Rc::as_ptr(unparsed), custom.address(), dark);
        let mut parsed = self.parsed.borrow_mut();
        let (.., longhands) = parsed.entry(key).or_insert_with(|| {
            let mut longhands = Vec::new();
            if let Some(tokens) = substitute(&unparsed.tokens, &mut |name| custom.get(name).cloned()) {
                let tokens = match scheme::has_two_sides(&unparsed.property, &tokens) {
                    true => scheme::one_side(&tokens, dark),
                    false => tokens,
                };
                let tokens = if unparsed.is_plain { with_units(tokens) } else { tokens };
                parse_property(&unparsed.property, Cursor::new(&tokens), false, &mut longhands);
            }
            (unparsed.clone(), custom.clone(), longhands.into())
        });
        let value = longhands.iter().rev().find(|d| d.property == declaration.property);
        // Invalid at computed-value time is the same as `unset`.
        let logical = declaration.logical || value.is_some_and(|d| d.logical);
        let value = value.map_or(Value::Unset, |d| d.value.clone());
        Cow::Owned(Declaration { value, logical, ..*declaration })
    }
}
