//! Custom properties: <https://drafts.csswg.org/css-variables/>

pub use super::custom_map::{CustomProperties, Tokens};
use super::presentation::with_units;
use crate::hash::FastMap;
use crate::syntax::{Cursor, Token};
use crate::values::{Declaration, Unparsed, Value, parse_property, scheme, wide_keyword};
use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

/// The most tokens a value may grow to. A few properties that each use the
/// one before twice would otherwise fill up memory.
const MAX_TOKENS: usize = 16_384;
/// The longest chain of properties that refer to each other.
const MAX_DEPTH: usize = 200;

/// Works out the custom properties of an element. `declarations` must be in
/// ascending order of precedence.
pub fn compute(declarations: &[&Declaration], parent: &CustomProperties) -> CustomProperties {
    let mut specified: FastMap<Rc<str>, &Value> = FastMap::default();
    for declaration in declarations {
        if let Value::Custom(name, value) = &declaration.value {
            specified.insert(name.clone(), value);
        }
    }
    if specified.is_empty() {
        return parent.clone();
    }
    let mut resolver = Resolver { specified: &specified, parent, done: FastMap::default(), path: Vec::new() };
    parent.with(specified.keys().map(|name| (name.clone(), resolver.property(name))).collect())
}

struct Resolver<'a> {
    specified: &'a FastMap<Rc<str>, &'a Value>,
    parent: &'a CustomProperties,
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
        let tokens = match *value {
            Value::Tokens(tokens) if !has_references(tokens) => Some(tokens.clone()),
            Value::Tokens(tokens) if self.path.len() < MAX_DEPTH => {
                self.path.push((name.clone(), None));
                let result = substitute(tokens, &mut |name| self.property(name));
                let first = self.path.last().and_then(|(_, first)| *first);
                cycle = first.map(|first| self.path[first].0.clone());
                self.path.pop();
                let tokens = result.filter(|_| cycle.is_none());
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
        self.done.insert(name.clone(), Done { tokens: tokens.clone(), cycle });
        tokens
    }
}

pub fn has_references(tokens: &[Token]) -> bool {
    tokens.iter().any(|t| matches!(t, Token::Function(name) if name == "var" || name == "env"))
}

/// Replaces every `var()`. `None` if one has neither a value nor a fallback.
pub(super) fn substitute(
    tokens: &[Token],
    lookup: &mut dyn FnMut(&str) -> Option<Tokens>,
) -> Option<Vec<Token>> {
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
