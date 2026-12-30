//! Functions in values that stand for something else:
//! <https://drafts.csswg.org/css-values-5/#arbitrary-substitution>

use super::custom_map::Tokens;
use crate::Viewport;
use crate::syntax::container::{Feature, Numeric, OwnStyle, style_query};
use crate::syntax::{Condition, Cursor, MediaQueryList, Token, is_supported, tokenize};
use crate::values::registered::Syntax;
use crate::values::wide_keyword;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The most tokens a value may grow to. A few properties that each use the
/// one before twice would otherwise fill up memory.
pub const MAX_TOKENS: usize = 16_384;
/// The longest chain of properties that refer to each other.
pub const MAX_DEPTH: usize = 200;

type Attribute<'a> = &'a dyn Fn(&str) -> Option<String>;

/// What functions can ask about an element, apart from its properties.
#[derive(Clone, Copy, Default)]
pub struct Facts<'a> {
    /// The value of an attribute.
    pub attribute: Option<Attribute<'a>>,
    /// Which of its siblings it is, from 1, and how many there are.
    pub place: Option<&'a dyn Fn() -> [usize; 2]>,
    pub viewport: Option<Viewport>,
}

/// Knows the properties of an element.
pub trait Properties {
    fn get(&mut self, name: &str) -> Option<Tokens>;
    /// What the element around has.
    fn inherited(&self, name: &str) -> Option<Tokens>;
    fn facts(&self) -> Facts<'_>;
    /// The initial value of a property, if it is registered with one.
    fn initial(&self, name: &str) -> Option<Tokens>;
    /// What a value comes to for a property. `None` if it does not fit.
    fn compared(&mut self, name: &str, value: &[Token]) -> Option<Tokens>;
    /// A style range has numeric operands even in an untyped property.
    fn numeric(&mut self, value: &[Token]) -> Option<Numeric>;
    /// Whether the value that `get` gave is from an attribute.
    fn is_from_attribute(&self, name: &str) -> bool;
}

/// Which functions there are, without the ones that only `content` has.
fn is_function(name: &str) -> bool {
    ["var", "env", "if", "attr"].iter().any(|own| name.eq_ignore_ascii_case(own)) || is_count(name)
}

fn is_count(name: &str) -> bool {
    name.eq_ignore_ascii_case("sibling-index") || name.eq_ignore_ascii_case("sibling-count")
}

/// Whether a value counts siblings.
pub fn has_counts(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| matches!(token, Token::Function(name) if is_count(name)))
}

pub fn has_references(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| matches!(token, Token::Function(name) if is_function(name)))
}

/// Whether a value has to wait for its element. `content` knows plain
/// attributes by itself.
pub fn waits(property: &str, tokens: &[Token]) -> bool {
    if property != "content" {
        return has_references(tokens);
    }
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { continue };
        if !name.eq_ignore_ascii_case("attr") {
            if is_function(name) {
                return true;
            }
            continue;
        }
        let mut body = cursor.block(&Token::CloseParen);
        body.trim();
        if !matches!(body.tokens(), [Token::Ident(_)]) {
            return true;
        }
    }
    false
}

/// Whether a value is another one for each element, whatever its properties are.
pub fn is_own(tokens: &[Token]) -> bool {
    let is = |word: &str, other: &str| word.eq_ignore_ascii_case(other);
    let has = |test: &dyn Fn(&str) -> bool| {
        tokens.iter().any(|token| matches!(token, Token::Function(word) | Token::Ident(word) if test(word)))
    };
    // An `if()` may ask what the element around has.
    has(&|word| is(word, "attr") || is_count(word))
        || has(&|word| is(word, "if")) && has(&|word| is(word, "inherit") || is(word, "unset"))
}

/// The same value with numbers for what counts siblings.
pub fn with_counts(tokens: &[Token], [index, count]: [usize; 2]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        match token {
            Token::Function(name) if is_count(name) => {
                let is_plain =
                    cursor.block(&Token::CloseParen).tokens().iter().all(|t| *t == Token::Whitespace);
                let count = if name.eq_ignore_ascii_case("sibling-index") { index } else { count };
                out.push(if is_plain { Token::Number(count as f32) } else { Token::BadString });
            }
            _ => out.push(token.clone()),
        }
    }
    out
}

/// Whether all functions in a value are well formed.
pub fn is_valid(tokens: &[Token], depth: usize) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(function) = token else { continue };
        let is_var = function.eq_ignore_ascii_case("var");
        if !is_var && !function.eq_ignore_ascii_case("if") && !function.eq_ignore_ascii_case("attr") {
            continue;
        }
        let mut body = cursor.block(&Token::CloseParen);
        if depth > MAX_DEPTH {
            return false;
        }
        if function.eq_ignore_ascii_case("if") {
            if !branches(body)
                .all(|branch| branch.is_some_and(|(_, value)| is_valid(value.tokens(), depth + 1)))
            {
                return false;
            }
            continue;
        }
        // The name may turn out not to be one, which leaves the fallback.
        let mut name = body.take_until(|t| *t == Token::Comma);
        name.trim();
        if name.is_empty() {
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

/// The conditions in an `if()` and what they lead to. `None` for something
/// that is not one.
fn branches(mut body: Cursor) -> impl Iterator<Item = Option<(Cursor, Cursor)>> {
    let mut is_first = true;
    std::iter::from_fn(move || {
        body.skip_whitespace();
        if body.is_empty() && !is_first {
            return None;
        }
        is_first = false;
        let mut branch = body.take_until(|token| *token == Token::Semicolon);
        body.next();
        let mut condition = branch.take_until(|token| *token == Token::Colon);
        condition.trim();
        if condition.is_empty() || !branch.eat(&Token::Colon) {
            return Some(None);
        }
        branch.skip_whitespace();
        Some(Some((condition, branch)))
    })
}

/// A value with something else in the place of all functions, and whether any
/// of that is from an attribute.
pub fn substitute(tokens: &[Token], properties: &mut dyn Properties) -> Option<(Vec<Token>, bool)> {
    let mut out = Substitution { properties, tokens: Vec::new(), has_attributes: false };
    if !out.expand(Cursor::new(tokens), 0) {
        return None;
    }
    // <https://drafts.csswg.org/css-values-5/#attr-security>
    if out.has_attributes && has_addresses(&out.tokens) {
        return None;
    }
    Some((out.tokens, out.has_attributes))
}

/// Whether there are any addresses in a value.
fn names_addresses(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| matches!(token, Token::Url(_))) || has_addresses(tokens)
}

/// Whether strings in a value are addresses.
fn has_addresses(tokens: &[Token]) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { continue };
        if !["image-set", "-webkit-image-set", "image", "src", "url"]
            .iter()
            .any(|own| name.eq_ignore_ascii_case(own))
        {
            continue;
        }
        let mut body = cursor.block(&Token::CloseParen);
        while let Some(token) = body.next() {
            match token {
                Token::String(_) => return true,
                Token::Function(name) if name.eq_ignore_ascii_case("type") => {
                    _ = body.block(&Token::CloseParen)
                }
                _ => {}
            }
        }
    }
    false
}

struct Substitution<'a> {
    properties: &'a mut dyn Properties,
    tokens: Vec<Token>,
    has_attributes: bool,
}

impl Substitution<'_> {
    /// Adds a value. Returns whether that was possible.
    fn expand(&mut self, mut cursor: Cursor, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        let mut valid = true;
        while let Some(token) = cursor.next() {
            if self.tokens.len() > MAX_TOKENS {
                return false;
            }
            let Some(name) = (match token {
                Token::Function(name) if is_function(name) => Some(name.to_ascii_lowercase()),
                _ => None,
            }) else {
                self.tokens.push(token.clone());
                continue;
            };
            if is_count(&name) {
                match self.properties.facts().place {
                    Some(place) => {
                        let [index, count] = place();
                        let body = cursor.block(&Token::CloseParen);
                        valid &= body.tokens().iter().all(|token| *token == Token::Whitespace);
                        let number = if name == "sibling-index" { index } else { count };
                        self.tokens.push(Token::Number(number as f32));
                    }
                    None => self.tokens.push(token.clone()),
                }
                continue;
            }
            let body = cursor.block(&Token::CloseParen);
            valid &= match name.as_str() {
                "if" => self.choose(body, depth + 1),
                "attr" => self.attribute(body, depth + 1),
                name => self.property(body, name == "env", depth),
            };
        }
        valid && self.tokens.len() <= MAX_TOKENS
    }

    /// `var()` and `env()`
    fn property(&mut self, mut body: Cursor, environment: bool, depth: usize) -> bool {
        let mut name = body.take_until(|t| *t == Token::Comma);
        name.trim();
        let replaced;
        if has_references(name.tokens()) {
            let Some(tokens) = self.apart(name, depth + 1) else { return false };
            replaced = tokens;
            name = Cursor::new(&replaced);
            name.trim();
        }
        let mut is_from_attribute = false;
        let value = match name.tokens() {
            // What a page passes to its pictures is kept with a name that no
            // property has.
            [Token::Ident(name)] if environment => safe_area(name)
                .or_else(|| self.properties.get(&format!("env({name}")).filter(|_| name.starts_with("--"))),
            [Token::Ident(name)] if name.starts_with("--") => {
                let value = self.properties.get(name);
                is_from_attribute = self.properties.is_from_attribute(name);
                value
            }
            _ => None,
        };
        // The fallback counts for cycles even when it is not needed.
        let fallback = body.next().is_some();
        let (start, had_attributes) = (self.tokens.len(), self.has_attributes);
        let usable = !fallback || self.expand(body, depth + 1);
        let Some(value) = value else { return fallback && usable };
        self.tokens.truncate(start);
        self.has_attributes = had_attributes || is_from_attribute;
        let place = self.properties.facts().place;
        match place.filter(|_| value.iter().any(|t| matches!(t, Token::Function(name) if is_count(name)))) {
            Some(place) => {
                let place = place();
                self.tokens.extend(with_counts(&value, place));
            }
            None => self.tokens.extend(value.iter().cloned()),
        }
        true
    }

    /// The value of something that is not a part of this one.
    fn apart(&mut self, cursor: Cursor, depth: usize) -> Option<Vec<Token>> {
        let outer = std::mem::take(&mut self.tokens);
        let is_valid = self.expand(cursor, depth);
        let own = std::mem::replace(&mut self.tokens, outer);
        is_valid.then_some(own)
    }

    /// <https://drafts.csswg.org/css-values-5/#if-notation>
    fn choose(&mut self, body: Cursor, depth: usize) -> bool {
        let had_attributes = std::mem::take(&mut self.has_attributes);
        for branch in branches(body) {
            let Some((condition, value)) = branch else { return false };
            let is_else =
                matches!(condition.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("else"));
            if is_else || self.is_so(condition, depth) {
                let (start, is_from_attribute) = (self.tokens.len(), self.has_attributes);
                let is_valid = self.expand(value, depth);
                self.has_attributes |= had_attributes;
                // Which address a page asks for could tell what is in the attribute.
                return is_valid && !(is_from_attribute && names_addresses(&self.tokens[start..]));
            }
        }
        self.has_attributes |= had_attributes;
        true
    }

    fn is_so(&mut self, condition: Cursor, depth: usize) -> bool {
        let Some(tokens) = self.apart(condition, depth) else { return false };
        let viewport = self.properties.facts().viewport;
        let test = |function: Option<&str>, body: Cursor| {
            let function = function?.to_ascii_lowercase();
            let mut wrapped = vec![Token::OpenParen];
            wrapped.extend(body.tokens().iter().cloned());
            wrapped.push(Token::CloseParen);
            let wrapped = Cursor::new(&wrapped);
            match function.as_str() {
                "style" => style_query(body).map(Test::Style),
                "media" => {
                    let is_so = |query: Cursor| MediaQueryList::parse(query).matches(viewport?).then_some(());
                    Some(Test::Known(is_so(body).or_else(|| is_so(wrapped)).is_some()))
                }
                "supports" => Some(Test::Known(is_supported(body) || is_supported(wrapped))),
                _ => None,
            }
        };
        let own = Own { properties: RefCell::new(&mut *self.properties), has_attributes: Cell::new(false) };
        let decide = |test: &Test| match test {
            Test::Known(is_so) => Some(*is_so),
            Test::Style(feature) => feature.decide(&own),
        };
        let condition = Condition::parse(Cursor::new(&tokens), &test);
        let is_so = condition.and_then(|condition| condition.decide(&decide)) == Some(true);
        self.has_attributes |= own.has_attributes.get();
        is_so
    }

    /// <https://drafts.csswg.org/css-values-5/#attr-notations>
    fn attribute(&mut self, mut body: Cursor, depth: usize) -> bool {
        let Some(asked) = self.apart(body.take_until(|t| *t == Token::Comma), depth) else { return false };
        let has_fallback = body.next().is_some();
        self.has_attributes = true;
        if let Some(value) = self.attribute_value(Cursor::new(&asked), has_fallback, depth) {
            self.tokens.extend(value);
            return true;
        }
        has_fallback && self.expand(body, depth)
    }

    fn attribute_value(&mut self, mut asked: Cursor, has_fallback: bool, depth: usize) -> Option<Vec<Token>> {
        asked.trim();
        let mut name = match asked.next()? {
            Token::Ident(name) => name.as_str(),
            // Without a namespace.
            Token::Delim('|') => match asked.next()? {
                Token::Ident(name) => name.as_str(),
                _ => return None,
            },
            _ => return None,
        };
        let qualified;
        if asked.peek() == Some(&Token::Delim('|')) {
            asked.next();
            let Token::Ident(local) = asked.next()? else { return None };
            qualified = format!("{name}|{local}");
            name = &qualified;
        }
        asked.skip_whitespace();
        let kind = match asked.next() {
            None => AttributeKind::Raw,
            Some(Token::Ident(word)) if word.eq_ignore_ascii_case("raw-string") => AttributeKind::Raw,
            Some(Token::Ident(word)) if word.eq_ignore_ascii_case("number") => AttributeKind::Number,
            Some(Token::Ident(unit)) if is_unit(unit) => AttributeKind::Unit(unit.to_ascii_lowercase()),
            Some(Token::Delim('%')) => AttributeKind::Percentage,
            Some(Token::Function(word)) if word.eq_ignore_ascii_case("type") => {
                let syntax = Syntax::read(asked.block(&Token::CloseParen))?;
                // These would let a style sheet send what is on the page elsewhere.
                AttributeKind::Typed(Some(syntax).filter(|syntax| !syntax.has_addresses())?)
            }
            Some(_) => return None,
        };
        asked.skip_whitespace();
        if !asked.is_empty() {
            return None;
        }
        let value = self.properties.facts().attribute?(name);
        if kind == AttributeKind::Raw {
            return value.or_else(|| (!has_fallback).then(String::new)).map(|text| vec![Token::String(text)]);
        }
        let tokens = tokenize(value?.trim_ascii());
        let number = match tokens.as_slice() {
            [Token::Number(number)] => Some(*number),
            _ => None,
        };
        Some(vec![match kind {
            AttributeKind::Raw => return None,
            AttributeKind::Number => Token::Number(number?),
            AttributeKind::Percentage => Token::Percentage(number?),
            AttributeKind::Unit(unit) => Token::Dimension(number?, unit),
            AttributeKind::Typed(syntax) => {
                let is_known = is_valid(&tokens, 0) && !tokens.iter().any(is_broken);
                let value = self.apart(Cursor::new(&tokens).take_until(|_| !is_known), depth)?;
                return (is_known && syntax.matches(&value)).then_some(value);
            }
        }])
    }
}

fn is_broken(token: &Token) -> bool {
    matches!(token, Token::BadString | Token::BadUrl | Token::Semicolon | Token::Delim('!'))
}

#[derive(PartialEq)]
enum AttributeKind {
    Raw,
    Number,
    Percentage,
    Unit(String),
    Typed(Syntax),
}

fn is_unit(unit: &str) -> bool {
    let units = ["deg", "grad", "rad", "turn", "s", "ms", "hz", "khz", "dpi", "dpcm", "dppx", "x", "fr"];
    units.iter().any(|own| unit.eq_ignore_ascii_case(own)) || {
        let one = [Token::Dimension(1.0, unit.to_owned())];
        crate::values::Length::without_percentages(&mut Cursor::new(&one)).is_some()
    }
}

/// Nothing covers the edges of the window: <https://drafts.csswg.org/css-env/>
fn safe_area(name: &str) -> Option<Tokens> {
    name.starts_with("safe-area-inset-").then(|| Rc::new([Token::Dimension(0.0, "px".into())]) as Tokens)
}

enum Test {
    Known(bool),
    Style(Feature),
}

/// The element itself, for `style()` in an `if()`.
struct Own<'a> {
    properties: RefCell<&'a mut dyn Properties>,
    /// Whether anything that was asked for is from an attribute.
    has_attributes: Cell<bool>,
}

impl Own<'_> {
    fn get(&self, property: &str) -> Option<Tokens> {
        let own = self.properties.borrow_mut().get(property);
        if self.properties.borrow().is_from_attribute(property) {
            self.has_attributes.set(true);
        }
        own
    }
}

impl OwnStyle for Own<'_> {
    fn numeric(&self, value: &[Token]) -> Option<Numeric> {
        let own;
        let value = if let [Token::Ident(name)] = value {
            own = self.get(name)?;
            &*own
        } else {
            value
        };
        self.properties.borrow_mut().numeric(value)
    }

    fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool {
        let own = self.get(property);
        let initial = self.properties.borrow().initial(property);
        let Some(value) = value else { return own.is_some() && own != initial };
        let mut value = Cursor::new(value);
        value.trim();
        if let [Token::Ident(word)] = value.tokens() {
            let is = |other: &str| word.eq_ignore_ascii_case(other);
            if is("initial") {
                return own == initial;
            }
            if is("inherit") || is("unset") {
                return own == self.properties.borrow().inherited(property);
            }
            if wide_keyword(value).is_some() {
                return false;
            }
        }
        let Some(own) = own else { return false };
        let value = self.properties.borrow_mut().compared(property, value.tokens());
        value.is_some_and(|value| {
            let mut own = Cursor::new(&own);
            own.trim();
            own.tokens() == &*value
        })
    }
}
