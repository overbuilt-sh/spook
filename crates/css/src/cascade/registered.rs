//! Custom properties that say what they are:
//! <https://drafts.css-houdini.org/css-properties-values-api/>

use super::Viewport;
use super::custom::has_references;
use super::custom_map::Tokens;
use super::typed::{Stage, absolute, compute};
use crate::cssom::{DeclarationText, quoted, write_tokens};
use crate::hash::FastMap;
use crate::syntax::{Cursor, PropertyRule, Stylesheet, Token, tokenize};
use crate::values::syntax::Syntax;
use crate::values::{Value, custom_value, wide_keyword};
use std::rc::Rc;

/// What is known about a custom property.
#[derive(Clone, Debug, PartialEq)]
pub struct Definition {
    pub syntax: Syntax,
    pub inherits: bool,
    /// The value where nothing sets one.
    pub initial: Option<Tokens>,
}

/// A property that a script registers.
#[derive(Clone, Debug)]
pub struct Registration {
    pub name: Rc<str>,
    definition: Rc<Definition>,
}

impl Registration {
    /// `None` if something about it is not valid.
    pub fn new(name: &str, syntax: &str, inherits: bool, initial: Option<&str>) -> Option<Self> {
        if !is_name(name) {
            return None;
        }
        let syntax = Syntax::parse(syntax)?;
        let initial = match initial {
            Some(text) => Some(initial_value(&syntax, Cursor::new(&tokenize(text)))?),
            None => None,
        };
        Some(Self { name: name.into(), definition: Definition { syntax, inherits, initial }.into() })
    }

    /// A style sheet that has nothing but these.
    pub fn sheet(all: &[Self]) -> Stylesheet {
        let rule = |one: &Self| PropertyRule {
            media: Vec::new(),
            name: one.name.clone(),
            definition: one.definition.clone(),
        };
        Stylesheet { properties: all.iter().map(rule).collect(), ..Stylesheet::default() }
    }
}

fn is_name(name: &str) -> bool {
    name.starts_with("--") && name.len() > 2
}

/// An initial value has to mean the same for every element.
fn initial_value(syntax: &Syntax, mut value: Cursor) -> Option<Tokens> {
    value.trim();
    // These would end the declaration that it is in.
    let ends = |token: &Token| matches!(token, Token::Semicolon | Token::Delim('!'));
    let mut rest = value;
    rest.take_until(ends);
    if !rest.is_empty() || wide_keyword(value).is_some() || has_references(value.tokens()) {
        return None;
    }
    let Value::Tokens(tokens) = custom_value(value)? else { return None };
    let length = |length: &_| absolute(length, Viewport::screen(0.0, 0.0));
    let stage = Stage { length: &length, dark: Some(false), current: None };
    compute(syntax, &tokens, &stage).ok()?;
    Some(tokens)
}

/// Reads an `@property`: its name, what it says, and that as text.
pub fn property_rule(
    mut prelude: Cursor,
    mut block: Cursor,
) -> Option<(String, Definition, Vec<DeclarationText>)> {
    prelude.trim();
    let [Token::Ident(name)] = prelude.tokens() else { return None };
    if !is_name(name) {
        return None;
    }
    let (mut syntax, mut inherits, mut initial) = (("*".to_owned(), Syntax::Any), true, None);
    while !block.is_empty() {
        let mut item = block.take_until(|token| *token == Token::Semicolon);
        block.next();
        item.trim();
        let Some(Token::Ident(descriptor)) = item.next() else { continue };
        item.skip_whitespace();
        if !item.eat(&Token::Colon) {
            continue;
        }
        item.trim();
        match (descriptor.to_ascii_lowercase().as_str(), item.tokens()) {
            ("syntax", [Token::String(text)]) => {
                if let Some(parsed) = Syntax::parse(text) {
                    syntax = (text.clone(), parsed);
                }
            }
            ("inherits", [Token::Ident(word)]) => match word.to_ascii_lowercase().as_str() {
                "true" => inherits = true,
                "false" => inherits = false,
                _ => {}
            },
            ("initial-value", _) => initial = Some(item),
            _ => {}
        }
    }
    let (text, syntax) = syntax;
    let mut texts = vec![("syntax", quoted(&text)), ("inherits", inherits.to_string())];
    let initial = match initial {
        Some(value) => {
            texts.push(("initial-value", write_tokens(value.tokens())));
            Some(initial_value(&syntax, value)?)
        }
        None => None,
    };
    let text =
        |(name, value): (&str, String)| DeclarationText { name: name.to_owned(), value, important: false };
    let texts = texts.into_iter().map(text).collect();
    Some((name.clone(), Definition { syntax, inherits, initial }, texts))
}

/// All that count in a document.
#[derive(Debug, Default)]
pub struct Registry {
    all: FastMap<Rc<str>, Rc<Definition>>,
    /// With the computed values where nothing sets one.
    initial: FastMap<Rc<str>, Option<Tokens>>,
    /// The names of those that do not inherit.
    own: Vec<Rc<str>>,
}

impl Registry {
    /// The last one with a name counts.
    pub fn new<'a>(rules: impl Iterator<Item = &'a PropertyRule>, viewport: Viewport) -> Self {
        let mut registry = Self::default();
        for rule in rules.filter(|rule| rule.media.iter().all(|media| media.matches(viewport))) {
            registry.all.insert(rule.name.clone(), rule.definition.clone());
        }
        let length = |length: &_| absolute(length, viewport);
        let stage = Stage { length: &length, dark: Some(false), current: None };
        for (name, definition) in &registry.all {
            let initial = definition.initial.as_ref();
            let initial = initial.and_then(|tokens| compute(&definition.syntax, tokens, &stage).ok());
            registry.initial.insert(name.clone(), initial);
            if !definition.inherits {
                registry.own.push(name.clone());
            }
        }
        registry
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Rc<Definition>> {
        self.all.get(name)
    }

    pub fn initial(&self, name: &str) -> Option<&Tokens> {
        self.initial.get(name)?.as_ref()
    }

    pub fn initials(&self) -> &FastMap<Rc<str>, Option<Tokens>> {
        &self.initial
    }

    pub fn uninherited(&self) -> &[Rc<str>] {
        &self.own
    }
}
