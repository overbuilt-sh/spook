//! Custom properties: <https://drafts.csswg.org/css-variables/>

use crate::syntax::{Cursor, Token};
use crate::values::{Declaration, Unparsed, Value, parse_property, wide_keyword};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The most tokens a value may grow to. A few properties that each use the
/// one before twice would otherwise fill up memory.
const MAX_TOKENS: usize = 16_384;
/// The longest chain of properties that refer to each other.
const MAX_DEPTH: usize = 200;

type Tokens = Rc<[Token]>;

/// An element's custom properties. Elements that set none share their parent's.
pub type CustomProperties = Rc<HashMap<Rc<str>, Tokens>>;

/// Works out the custom properties of an element. `declarations` must be in
/// ascending order of precedence.
pub fn compute(declarations: &[&Declaration], parent: &CustomProperties) -> CustomProperties {
    let mut specified: HashMap<Rc<str>, &Value> = HashMap::new();
    for declaration in declarations {
        if let Value::Custom(name, value) = &declaration.value {
            specified.insert(name.clone(), value);
        }
    }
    if specified.is_empty() {
        return parent.clone();
    }
    let mut own = (**parent).clone();
    let mut resolver = Resolver { specified: &specified, parent, done: HashMap::new(), path: Vec::new() };
    for name in specified.keys() {
        match resolver.property(name) {
            Some(tokens) => own.insert(name.clone(), tokens),
            None => own.remove(name),
        };
    }
    Rc::new(own)
}

struct Resolver<'a> {
    specified: &'a HashMap<Rc<str>, &'a Value>,
    parent: &'a CustomProperties,
    done: HashMap<Rc<str>, Option<Tokens>>,
    /// The properties being worked out, each because of the one before, and
    /// whether they turned out to be part of a cycle.
    path: Vec<(Rc<str>, bool)>,
}

impl Resolver<'_> {
    fn property(&mut self, name: &str) -> Option<Tokens> {
        if let Some(done) = self.done.get(name) {
            return done.clone();
        }
        let Some((name, value)) = self.specified.get_key_value(name) else {
            return self.parent.get(name).cloned();
        };
        if let Some(start) = self.path.iter().position(|(n, _)| n == name) {
            self.path[start..].iter_mut().for_each(|(_, cyclic)| *cyclic = true);
            return None;
        }
        let inherited = || self.parent.get(name).cloned();
        let result = match *value {
            Value::Tokens(tokens) if !has_references(tokens) => Some(tokens.clone()),
            Value::Tokens(tokens) if self.path.len() < MAX_DEPTH => {
                self.path.push((name.clone(), false));
                let result = substitute(tokens, &mut |name| self.property(name));
                let cyclic = self.path.pop().is_some_and(|(_, cyclic)| cyclic);
                let tokens = result.filter(|_| !cyclic);
                match tokens.as_ref().and_then(|t| wide_keyword(Cursor::new(t))) {
                    None => tokens.map(Into::into),
                    Some(Value::Initial) => None,
                    Some(_) => inherited(),
                }
            }
            Value::Inherit | Value::Unset | Value::Revert => inherited(),
            _ => None,
        };
        self.done.insert(name.clone(), result.clone());
        result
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
            [Token::Ident(name)] if environment => safe_area(name),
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

/// Parses declarations again once their `var()`s are known. Elements that
/// share custom properties and rules share the result.
#[derive(Default)]
pub struct Substitutions {
    parsed: RefCell<HashMap<(*const Unparsed, *const ()), Parsed>>,
}

impl Substitutions {
    pub fn resolve<'a>(
        &self,
        declaration: &'a Declaration,
        custom: &CustomProperties,
    ) -> Cow<'a, Declaration> {
        let Value::Unparsed(unparsed) = &declaration.value else { return Cow::Borrowed(declaration) };
        // Keeping both alive in the map keeps their addresses from being reused.
        let key = (Rc::as_ptr(unparsed), Rc::as_ptr(custom).cast());
        let mut parsed = self.parsed.borrow_mut();
        let (.., longhands) = parsed.entry(key).or_insert_with(|| {
            let mut longhands = Vec::new();
            if let Some(tokens) = substitute(&unparsed.tokens, &mut |name| custom.get(name).cloned()) {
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
