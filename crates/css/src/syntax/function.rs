//! Functions that pages define:
//! <https://drafts.csswg.org/css-mixins-1/#defining-custom-functions>

use super::{ContainerQueries, Cursor, MediaQueryList, Token, is_supported};
use crate::cascade::{has_references, is_value};
use crate::selectors::Namespaces;
use crate::values::registered::{Component, Syntax, is_custom_name};
use crate::values::wide_keyword;
use std::rc::Rc;

/// How deeply conditions may nest before their contents are ignored.
const MAX_DEPTH: usize = 128;

/// What the descriptor for the value of a call is called.
pub const RESULT: &str = "result";

#[derive(Debug)]
pub struct Function {
    pub name: Rc<str>,
    pub parameters: Vec<Parameter>,
    /// `None` if it can return anything.
    pub returns: Option<Syntax>,
    /// The last one for a name that applies counts.
    pub body: Vec<Local>,
}

#[derive(Debug)]
pub struct Parameter {
    pub name: Rc<str>,
    /// `None` if it can be anything.
    pub syntax: Option<Syntax>,
    pub default: Option<Rc<[Token]>>,
}

/// A declaration in the body of a function.
#[derive(Debug)]
pub struct Local {
    /// That of a custom property, or [`RESULT`].
    pub name: Rc<str>,
    pub value: Rc<[Token]>,
    /// Every `@media` around it.
    pub media: Vec<Rc<MediaQueryList>>,
    /// The same for `@container`.
    pub containers: Vec<Rc<ContainerQueries>>,
}

impl Function {
    pub fn parse(prelude: Cursor, block: Cursor, namespaces: &Namespaces) -> Option<Self> {
        let mut function = Self::declared(prelude)?;
        let around = Around { media: Vec::new(), containers: Vec::new(), depth: 0, namespaces };
        around.read(block, &mut function.body);
        Some(function)
    }

    /// The function without its body.
    pub fn declared(mut prelude: Cursor) -> Option<Self> {
        prelude.trim();
        let Token::Function(name) = prelude.next()? else { return None };
        if !is_custom_name(name) {
            return None;
        }
        let mut inside = prelude.block(&Token::CloseParen);
        inside.trim();
        let mut parameters: Vec<Parameter> = Vec::new();
        for part in if inside.is_empty() { Vec::new() } else { inside.split_commas() } {
            let parameter = Parameter::parse(part)?;
            if parameters.iter().any(|other| other.name == parameter.name) {
                return None;
            }
            parameters.push(parameter);
        }
        prelude.skip_whitespace();
        let mut returns = None;
        if !prelude.is_empty() {
            if !matches!(prelude.next(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case("returns")) {
                return None;
            }
            prelude.skip_whitespace();
            returns = Some(css_type(&mut prelude)?).filter(|syntax| *syntax != Syntax::Any);
            if !prelude.is_empty() {
                return None;
            }
        }
        Some(Self { name: name.as_str().into(), parameters, returns, body: Vec::new() })
    }
}

impl Parameter {
    /// Reads `--name <type>: default`, where the last two may be missing.
    fn parse(mut part: Cursor) -> Option<Self> {
        part.trim();
        let Token::Ident(name) = part.next()? else { return None };
        if !is_custom_name(name) {
            return None;
        }
        part.skip_whitespace();
        let syntax = match part.peek() {
            None | Some(Token::Colon) => None,
            Some(_) => Some(css_type(&mut part)?).filter(|syntax| *syntax != Syntax::Any),
        };
        part.skip_whitespace();
        let default = match part.next() {
            None => None,
            Some(Token::Colon) => {
                part.trim();
                let tokens = part.tokens();
                let fits = |syntax: &Syntax| {
                    has_references(tokens) || wide_keyword(part).is_some() || syntax.matches(tokens)
                };
                if part.is_empty() || !is_value(part) || !syntax.as_ref().is_none_or(fits) {
                    return None;
                }
                Some(tokens.into())
            }
            Some(_) => return None,
        };
        Some(Self { name: name.as_str().into(), syntax, default })
    }
}

/// One kind of value, or anything in `type()`:
/// <https://drafts.csswg.org/css-mixins-1/#typedef-css-type>
fn css_type(cursor: &mut Cursor) -> Option<Syntax> {
    if let Some(Token::Function(word)) = cursor.peek()
        && word.eq_ignore_ascii_case("type")
    {
        cursor.next();
        return Syntax::read(cursor.block(&Token::CloseParen));
    }
    Component::parse(cursor).map(|component| Syntax::One(vec![component]))
}

/// What a part of a body is in.
struct Around<'a> {
    media: Vec<Rc<MediaQueryList>>,
    containers: Vec<Rc<ContainerQueries>>,
    depth: usize,
    namespaces: &'a Namespaces,
}

impl Around<'_> {
    fn read(&self, mut cursor: Cursor, out: &mut Vec<Local>) {
        loop {
            cursor.skip_whitespace();
            let Some(token) = cursor.peek() else { return };
            let Token::AtKeyword(name) = token else {
                if let Some((name, value)) = descriptor(&mut cursor) {
                    let (media, containers) = (self.media.clone(), self.containers.clone());
                    out.push(Local { name: name.into(), value: value.tokens().into(), media, containers });
                }
                continue;
            };
            cursor.next();
            let prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
            if cursor.next() != Some(&Token::OpenCurly) {
                continue;
            }
            let block = cursor.block(&Token::CloseCurly);
            if self.depth >= MAX_DEPTH {
                continue;
            }
            let mut inner = Around {
                media: self.media.clone(),
                containers: self.containers.clone(),
                depth: self.depth + 1,
                namespaces: self.namespaces,
            };
            match name.as_str() {
                "media" => inner.media.push(MediaQueryList::parse(prelude).into()),
                "container" => match ContainerQueries::parse(prelude) {
                    Some(queries) => inner.containers.push(queries.into()),
                    None => continue,
                },
                "supports" if is_supported(prelude, self.namespaces) => {}
                _ => continue,
            }
            inner.read(block, out);
        }
    }
}

/// Reads up to the next semicolon, or past the end of something else that has a
/// block. Returns the name and the value if that is right in a function.
pub fn descriptor<'a>(cursor: &mut Cursor<'a>) -> Option<(&'a str, Cursor<'a>)> {
    let mut ahead = *cursor;
    let name = match ahead.next() {
        Some(Token::Ident(name)) => Some(name.as_str()),
        _ => None,
    };
    ahead.skip_whitespace();
    let Some(name) = name.filter(|_| ahead.eat(&Token::Colon)) else {
        cursor.take_until(|token| matches!(token, Token::Semicolon | Token::OpenCurly));
        if cursor.next() == Some(&Token::OpenCurly) {
            cursor.block(&Token::CloseCurly);
        }
        return None;
    };
    let mut value = ahead.take_until(|token| *token == Token::Semicolon);
    ahead.next();
    *cursor = ahead;
    value.trim();
    let name = if name.eq_ignore_ascii_case(RESULT) { RESULT } else { name };
    // Nothing in here can be important.
    ((name == RESULT || is_custom_name(name)) && is_value(value)).then_some((name, value))
}
