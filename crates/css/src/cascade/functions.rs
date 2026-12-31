//! Functions in values that stand for something else:
//! <https://drafts.csswg.org/css-values-5/#arbitrary-substitution>

use super::calls::{Calls, Path, call};
use super::custom_map::Tokens;
use crate::Viewport;
use crate::hash::FastHasher;
use crate::selectors::Namespaces;
use crate::syntax::container::{Feature, Numeric, OwnStyle, style_query};
use crate::syntax::function::Function;
use crate::syntax::{Condition, Cursor, MediaQueryList, Token, is_supported, tokenize};
use crate::values::registered::Syntax;
use crate::values::{Value, property, wide_keyword};
use spook_dom::NodeId;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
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
    /// Where random choices start: the same for all of a document, or only for
    /// this element if the argument is set.
    pub chance: Option<&'a dyn Fn(bool) -> u64>,
    /// Set once a value depends on what the element around has.
    pub asks_parent: Option<&'a Cell<bool>>,
    /// The functions that pages define.
    pub calls: Option<&'a dyn Calls>,
}

/// Knows the properties of an element.
pub trait Properties {
    fn get(&mut self, name: &str) -> Option<Tokens>;
    /// What the element around has, or the place where a function is called.
    fn inherited(&mut self, name: &str) -> Option<Tokens>;
    /// Whether the value that `inherited` gave is from an attribute.
    fn inherits_attribute(&self, name: &str) -> bool;
    /// Which of its siblings the element is and how many there are, even where
    /// that is usually kept for later.
    fn place(&self) -> Option<[usize; 2]>;
    fn facts(&self) -> Facts<'_>;
    /// The initial value of a property, if it is registered with one.
    fn initial(&mut self, name: &str) -> Option<Tokens>;
    /// What a value comes to for a property. `None` if it does not fit.
    fn compared(&mut self, name: &str, value: &[Token]) -> Option<Tokens>;
    /// The computed value of something with this form. `None` if it does not
    /// have it.
    fn typed(&mut self, syntax: &Syntax, value: &[Token]) -> Option<Tokens>;
    /// A style range has numeric operands even in an untyped property.
    fn numeric(&mut self, value: &[Token]) -> Option<Numeric>;
    /// Whether the value that `get` gave is from an attribute.
    fn is_from_attribute(&self, name: &str) -> bool;
    /// A function that a page defines, and the tree that it is from.
    fn function(&self, name: &str) -> Option<(Rc<Function>, NodeId)>;
    /// What is being worked out.
    fn path(&mut self) -> &mut Path;
    /// Whether a function that is being called sets a property.
    fn binds(&self, _name: &str) -> bool {
        false
    }
    /// Whether these are the properties during a call.
    fn is_call(&self) -> bool {
        false
    }
}

/// Which functions there are, without the ones that only `content` has.
fn is_function(name: &str) -> bool {
    ["var", "env", "if", "attr", "ident", "inherit", "random-item"]
        .iter()
        .any(|own| name.eq_ignore_ascii_case(own))
        || is_count(name)
        || is_custom(name)
}

/// Whether only a page can define this function.
fn is_custom(name: &str) -> bool {
    name.starts_with("--")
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

/// Whether something in a value stands for others that nobody knows without its
/// element, so that not even its parts are known:
/// <https://drafts.csswg.org/css-values-5/#arbitrary-substitution>
pub fn has_substitutions(tokens: &[Token]) -> bool {
    let is_one = |name: &str| {
        let names = ["var", "env", "if", "attr", "inherit", "random-item"];
        is_custom(name) || names.iter().any(|own| name.eq_ignore_ascii_case(own))
    };
    tokens.iter().any(|token| matches!(token, Token::Function(name) if is_one(name)))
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
    let calls =
        |name: &str| tokens.iter().any(|token| matches!(token, Token::Function(word) if is(word, name)));
    // An `if()` may ask what the element around has.
    has(&|word| is(word, "attr") || is_count(word))
        || calls("inherit")
        || calls("random-item")
        // Functions can be others in another tree, and ask for containers.
        || tokens.iter().any(|token| matches!(token, Token::Function(word) if is_custom(word)))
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
        let is = |name: &str| function.eq_ignore_ascii_case(name);
        if !is_custom(function)
            && !["var", "if", "attr", "ident", "inherit", "random-item"].into_iter().any(is)
        {
            continue;
        }
        let mut body = cursor.block(&Token::CloseParen);
        if depth > MAX_DEPTH {
            return false;
        }
        if is_custom(function) || is("ident") || is("random-item") {
            let is_right = if is_custom(function) {
                has_arguments(body)
            } else if is("ident") {
                is_one_value(body)
            } else {
                has_items(body)
            };
            if !is_right || !is_valid(body.tokens(), depth + 1) {
                return false;
            }
            continue;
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
        if name.is_empty() || has_broken(name) {
            return false;
        }
        body.next();
        if has_broken(body) || !is_valid(body.tokens(), depth + 1) {
            return false;
        }
    }
    true
}

/// Whether anything outside of brackets may not be part of a value.
fn has_broken(mut value: Cursor) -> bool {
    value.take_until(is_broken);
    !value.is_empty()
}

/// Whether all brackets that are closed were opened before. The end of a style
/// sheet closes those that are left.
fn is_balanced(value: Cursor) -> bool {
    let mut open = Vec::new();
    value.tokens().iter().all(|token| {
        match token {
            Token::Function(_) | Token::OpenParen => open.push(Token::CloseParen),
            Token::OpenSquare => open.push(Token::CloseSquare),
            Token::OpenCurly => open.push(Token::CloseCurly),
            Token::CloseParen | Token::CloseSquare | Token::CloseCurly => {
                return open.pop().as_ref() == Some(token);
            }
            _ => {}
        }
        true
    })
}

/// Whether something can be the value of a declaration with nothing after it.
pub fn is_value(value: Cursor) -> bool {
    !has_broken(value) && is_balanced(value) && is_valid(value.tokens(), 0)
}

/// Whether a function of a page can be called with these:
/// <https://drafts.csswg.org/css-mixins-1/#typedef-dashed-function>
fn has_arguments(mut body: Cursor) -> bool {
    body.trim();
    let is_right = |part: Cursor| {
        // This is kept for arguments with names.
        let mut start = part;
        start.skip_whitespace();
        let is_named = matches!(start.next(), Some(Token::Ident(name)) if name.starts_with("--")) && {
            start.skip_whitespace();
            start.peek() == Some(&Token::Colon)
        };
        !is_named && unwrapped(part).is_some_and(|inside| !inside.is_empty() && !has_broken(inside))
    };
    body.is_empty() || is_balanced(body) && body.split_commas().into_iter().all(is_right)
}

/// Whether there is something without commas, semicolons or braces.
fn is_one_value(mut value: Cursor) -> bool {
    value.trim();
    let is_right = !value.is_empty() && is_balanced(value) && !has_broken(value);
    value.take_until(|token| matches!(token, Token::Comma | Token::OpenCurly));
    is_right && value.is_empty()
}

/// What is in the braces around a whole argument, or the argument. `None` if
/// the braces are only around a part of it.
fn unwrapped(mut argument: Cursor) -> Option<Cursor> {
    argument.trim();
    let mut rest = argument;
    if !rest.eat(&Token::OpenCurly) {
        rest.take_until(|token| *token == Token::OpenCurly);
        return rest.is_empty().then_some(argument);
    }
    let mut inside = rest.block(&Token::CloseCurly);
    inside.trim();
    rest.is_empty().then_some(inside)
}

/// Whether these are a key and what to choose from. Only the key has to be
/// something.
fn has_items(body: Cursor) -> bool {
    let parts = body.split_commas();
    let mut key = parts[0];
    key.trim();
    parts.len() > 1
        && !key.is_empty()
        && is_balanced(body)
        && parts.iter().all(|part| unwrapped(*part).is_some_and(|inside| !has_broken(inside)))
}

/// How many random choices there are in a value.
fn choices(value: Cursor) -> usize {
    let is_choice =
        |token: &&Token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("random-item"));
    value.tokens().iter().filter(is_choice).count()
}

/// Whether there are any.
pub fn has_choices(value: &[Token]) -> bool {
    choices(Cursor::new(value)) > 0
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

/// The value of a property, which may be a shorthand, with something else in the
/// place of all functions, and whether any of that is from an attribute.
pub fn substitute(
    property: &str,
    tokens: &[Token],
    properties: &mut dyn Properties,
) -> Option<(Vec<Token>, bool)> {
    let mut out =
        Substitution { property, properties, tokens: Vec::new(), has_attributes: false, choices: 0 };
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

/// Where the value of a name is from.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Own,
    Parent,
    Environment,
}

struct Substitution<'a> {
    property: &'a str,
    properties: &'a mut dyn Properties,
    tokens: Vec<Token>,
    has_attributes: bool,
    /// How many random choices there were before.
    choices: usize,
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
                // Those of pages keep their capitals.
                Token::Function(name) if is_custom(name) => Some(name.clone()),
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
                "ident" => self.name(body, depth + 1),
                "random-item" => self.random_item(body, depth + 1),
                "inherit" => self.property(body, Source::Parent, depth),
                "env" => self.property(body, Source::Environment, depth),
                name if is_custom(name) => self.call(name, body, depth + 1),
                _ => self.property(body, Source::Own, depth),
            };
        }
        valid && self.tokens.len() <= MAX_TOKENS
    }

    /// A function that a page defines:
    /// <https://drafts.csswg.org/css-mixins-1/#replace-a-dashed-function>
    fn call(&mut self, name: &str, mut body: Cursor, depth: usize) -> bool {
        let Some(found) = self.properties.function(name) else { return false };
        body.trim();
        let parts = if body.is_empty() { Vec::new() } else { body.split_commas() };
        let parameters = &found.0.parameters;
        let is_missing = |at: usize| parts.get(at).is_none() && parameters[at].default.is_none();
        if parts.len() > parameters.len() || (0..parameters.len()).any(is_missing) {
            return false;
        }
        let had_attributes = std::mem::take(&mut self.has_attributes);
        let argument = |at: usize| {
            self.has_attributes = false;
            let tokens = self.apart(unwrapped(*parts.get(at)?)?, depth)?;
            Some((tokens, self.has_attributes))
        };
        let arguments = (0..parameters.len()).map(argument).collect();
        self.has_attributes = had_attributes;
        let Some((tokens, has)) = call(&mut *self.properties, self.property, found, arguments) else {
            return false;
        };
        self.has_attributes |= has;
        self.tokens.extend(tokens);
        true
    }

    /// `var()`, `env()` and `inherit()`
    fn property(&mut self, mut body: Cursor, source: Source, depth: usize) -> bool {
        let mut name = body.take_until(|t| *t == Token::Comma);
        name.trim();
        let replaced;
        let mut is_told = false;
        if has_references(name.tokens()) {
            let had_attributes = std::mem::take(&mut self.has_attributes);
            let tokens = self.apart(name, depth + 1);
            is_told = self.has_attributes;
            self.has_attributes |= had_attributes;
            let Some(tokens) = tokens else { return false };
            replaced = tokens;
            name = Cursor::new(&replaced);
            name.trim();
        }
        let mut is_from_attribute = false;
        let value = match name.tokens() {
            // What a page passes to its pictures is kept with a name that no
            // property has.
            [Token::Ident(name)] if source == Source::Environment => safe_area(name)
                .or_else(|| self.properties.get(&format!("env({name}")).filter(|_| name.starts_with("--"))),
            [Token::Ident(name)] if source == Source::Parent && name.starts_with("--") => {
                let value = self.properties.inherited(name);
                is_from_attribute = self.properties.inherits_attribute(name);
                value
            }
            [Token::Ident(name)] if name.starts_with("--") => {
                let value = self.properties.get(name);
                is_from_attribute = self.properties.is_from_attribute(name);
                value
            }
            _ => None,
        };
        // The fallback counts for cycles even when it is not needed, except in
        // functions.
        let fallback = body.next().is_some();
        let (start, had_attributes) = (self.tokens.len(), self.has_attributes);
        let is_needless = value.is_some() && self.properties.is_call();
        let usable = !fallback || is_needless || self.expand(body, depth + 1);
        let Some(value) = value else { return fallback && usable };
        // Which address a page asks for could tell what is in the attribute.
        if is_told && names_addresses(&value) {
            return false;
        }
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

    /// A name made of parts: <https://drafts.csswg.org/css-values-5/#ident>
    fn name(&mut self, body: Cursor, depth: usize) -> bool {
        let Some(mut tokens) = self.apart(body, depth) else { return false };
        if has_counts(&tokens) {
            let Some(place) = self.properties.place() else { return false };
            tokens = with_counts(&tokens, place);
        }
        let (mut name, mut parts) = (String::new(), Cursor::new(&tokens));
        parts.trim();
        while let Some(token) = parts.peek() {
            if let Token::Ident(text) | Token::String(text) = token {
                name.push_str(text);
                parts.next();
            } else if let Some(Value::Number(number)) = property::integer(&mut parts) {
                name.push_str(&(number as i64).to_string());
            } else {
                return false;
            }
            parts.skip_whitespace();
        }
        if name.is_empty() {
            return false;
        }
        self.tokens.push(Token::Ident(name));
        true
    }

    /// One of several values: <https://drafts.csswg.org/css-values-5/#random-item>
    fn random_item(&mut self, body: Cursor, depth: usize) -> bool {
        self.choices += 1;
        let (index, all) = (self.choices, choices(body));
        let parts = body.split_commas();
        let had_attributes = std::mem::take(&mut self.has_attributes);
        let key = unwrapped(parts[0]).and_then(|key| self.apart(key, depth));
        let is_told = self.has_attributes;
        self.has_attributes |= had_attributes;
        let Some(at) = key.and_then(|key| self.chance(Cursor::new(&key), index)) else { return false };
        let items = &parts[1..];
        let chosen = ((at * items.len() as f64) as usize).min(items.len().saturating_sub(1));
        let Some(item) = items.get(chosen).and_then(|item| unwrapped(*item)) else { return false };
        // Others keep their numbers, whichever is chosen here.
        self.choices = index + parts[..=chosen].iter().map(|part| choices(*part)).sum::<usize>();
        let start = self.tokens.len();
        let is_valid = self.expand(item, depth);
        self.choices = index + all;
        is_valid && !(is_told && names_addresses(&self.tokens[start..]))
    }

    /// A number from 0 to 1 that is always the same for the same key:
    /// <https://drafts.csswg.org/css-values-5/#random-caching>
    fn chance(&self, mut key: Cursor, index: usize) -> Option<f64> {
        let (mut name, mut property, mut is_own) = (None, None, false);
        key.trim();
        if key.is_empty() {
            return None;
        }
        let mut is_first = true;
        while let Some(token) = key.next() {
            let Token::Ident(word) = token else { return None };
            let is = |other: &str| word.eq_ignore_ascii_case(other);
            key.skip_whitespace();
            if is_first && is("auto") && key.is_empty() {
                is_own = true;
                property = Some(format!("ua-early-{}-{index}", self.property));
            } else if is_first && is("fixed") {
                let number = property::number(&mut key)?;
                key.skip_whitespace();
                return (key.is_empty() && (0.0..=1.0).contains(&number)).then_some(number.into());
            } else if word.starts_with("--") && name.is_none() {
                name = Some(word.as_str());
            } else if is("element-scoped") && !is_own {
                is_own = true;
            } else if property.is_some() {
                return None;
            } else if is("property-scoped") {
                property = Some(format!("ua-early-{}", self.property));
            } else if is("property-index-scoped") {
                property = Some(format!("ua-early-{}-{index}", self.property));
            } else if word.get(..3).is_some_and(|start| start.eq_ignore_ascii_case("ua-")) {
                property = Some(word.clone());
            } else {
                return None;
            }
            is_first = false;
        }
        let start = self.properties.facts().chance.map_or(0, |chance| chance(is_own));
        let mut hasher = FastHasher::default();
        (start, name, property).hash(&mut hasher);
        // The hasher leaves some bits that hardly change.
        let mut bits = hasher.finish();
        bits = (bits ^ bits >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ bits >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        bits ^= bits >> 31;
        Some((bits >> 11) as f64 / (1_u64 << 53) as f64)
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
                "supports" => {
                    let names = Namespaces::default();
                    Some(Test::Known(is_supported(body, &names) || is_supported(wrapped, &names)))
                }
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
        let initial = self.properties.borrow_mut().initial(property);
        let Some(value) = value else {
            return own.is_some() && (own != initial || self.properties.borrow().binds(property));
        };
        let mut value = Cursor::new(value);
        value.trim();
        if let [Token::Ident(word)] = value.tokens() {
            let is = |other: &str| word.eq_ignore_ascii_case(other);
            if is("initial") {
                return own == initial;
            }
            if is("inherit") || is("unset") {
                return own == self.properties.borrow_mut().inherited(property);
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
