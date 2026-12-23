//! <https://drafts.csswg.org/css-syntax/#parsing>

use super::condition::Condition;
use super::{Cursor, MediaQueryList, Token, tokenize};
use crate::selectors::{SelectorList, parse_selectors};
use crate::values::{Declaration, parse_property};
use std::rc::Rc;

/// How deeply conditional rules may nest before their contents are ignored.
const MAX_RULE_DEPTH: usize = 32;

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub selectors: SelectorList,
    pub declarations: Rc<[Declaration]>,
    /// Every enclosing `@media` condition; all must match.
    pub media: Vec<Rc<MediaQueryList>>,
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub(crate) rules: Vec<StyleRule>,
}

impl Stylesheet {
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }
}

pub fn parse_stylesheet(css: &str) -> Stylesheet {
    let tokens = tokenize(css);
    let mut sheet = Stylesheet::default();
    parse_rules(Cursor::new(&tokens), &mut Vec::new(), &mut sheet);
    sheet
}

fn parse_rules(mut cursor: Cursor, media: &mut Vec<Rc<MediaQueryList>>, sheet: &mut Stylesheet) {
    loop {
        cursor.skip_whitespace();
        match cursor.peek() {
            None => return,
            Some(Token::HtmlComment) => _ = cursor.next(),
            Some(Token::AtKeyword(name)) => {
                cursor.next();
                let prelude = cursor.take_until(|t| matches!(t, Token::Semicolon | Token::OpenCurly));
                if cursor.next() != Some(&Token::OpenCurly) {
                    continue;
                }
                let block = cursor.block(&Token::CloseCurly);
                if media.len() >= MAX_RULE_DEPTH {
                    continue;
                }
                match name.as_str() {
                    "media" => media.push(Rc::new(MediaQueryList::parse(prelude))),
                    // Holds for every page, but still counts towards the depth.
                    "supports" if supports(prelude) => media.push(Rc::default()),
                    _ => continue,
                }
                parse_rules(block, media, sheet);
                media.pop();
            }
            Some(_) => {
                let prelude = cursor.take_until(|t| *t == Token::OpenCurly);
                if cursor.next().is_none() {
                    return;
                }
                let block = cursor.block(&Token::CloseCurly);
                let Some(selectors) = parse_selectors(prelude) else { continue };
                let declarations = parse_declaration_block(block);
                if !declarations.is_empty() {
                    sheet.rules.push(StyleRule {
                        selectors,
                        declarations: declarations.into(),
                        media: media.clone(),
                    });
                }
            }
        }
    }
}

/// <https://drafts.csswg.org/css-conditional/#at-supports>
fn supports(prelude: Cursor) -> bool {
    let test = |function: Option<&str>, mut body: Cursor| match function {
        None => {
            let mut rest = body;
            rest.take_until(|t| *t == Token::Semicolon);
            Some(rest.is_empty() && !parse_declaration_block(body).is_empty())
        }
        Some("selector") => {
            body.trim();
            Some(parse_selectors(body).is_some_and(|list| list.0.len() == 1))
        }
        Some("font-tech" | "font-format" | "at-rule") => Some(false),
        Some(_) => None,
    };
    Condition::parse(prelude, &test).and_then(|c| c.evaluate(&|supported| *supported)) == Some(true)
}

/// Parses the contents of a `style` attribute.
pub fn parse_declarations(css: &str) -> Vec<Declaration> {
    parse_declaration_block(Cursor::new(&tokenize(css)))
}

fn parse_declaration_block(mut cursor: Cursor) -> Vec<Declaration> {
    let mut declarations = Vec::new();
    while !cursor.is_empty() {
        let mut item = cursor.take_until(|t| *t == Token::Semicolon);
        cursor.next();
        item.skip_whitespace();
        let Some(Token::Ident(name)) = item.next() else { continue };
        item.skip_whitespace();
        if !item.eat(&Token::Colon) {
            continue;
        }
        let value = item.take_until(|t| *t == Token::Delim('!'));
        let important = if item.next().is_some() {
            item.trim();
            match item.next() {
                Some(Token::Ident(word)) if word.eq_ignore_ascii_case("important") && item.is_empty() => true,
                _ => continue,
            }
        } else {
            false
        };
        parse_property(name, value, important, &mut declarations);
    }
    declarations
}
