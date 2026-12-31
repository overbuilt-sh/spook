//! The rule that has documents take part in view transitions when users go from
//! one to another:
//! <https://drafts.csswg.org/css-view-transitions-2/#view-transition-rule>

use super::{Cursor, Token};
use crate::selectors::valid_view_type;

/// What a rule says. `None` stands for what it does not have, or not in a way
/// that is valid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavigationRule {
    pub is_auto: Option<bool>,
    pub types: Option<Vec<String>>,
}

impl NavigationRule {
    /// `None` if there is something before the block.
    pub fn parse(prelude: Cursor, mut block: Cursor) -> Option<Self> {
        if prelude.tokens().iter().any(|token| *token != Token::Whitespace) {
            return None;
        }
        let mut found = Self::default();
        while !block.is_empty() {
            let mut item = block.take_until(|token| *token == Token::Semicolon);
            block.next();
            item.skip_whitespace();
            let Some(Token::Ident(name)) = item.next() else { continue };
            item.skip_whitespace();
            if !item.eat(&Token::Colon) {
                continue;
            }
            item.trim();
            if name.eq_ignore_ascii_case("navigation") {
                found.is_auto = match item.tokens() {
                    [Token::Ident(word)] if word.eq_ignore_ascii_case("auto") => Some(true),
                    [Token::Ident(word)] if word.eq_ignore_ascii_case("none") => Some(false),
                    _ => found.is_auto,
                };
            } else if name.eq_ignore_ascii_case("types") {
                found.types = types(item).or(found.types);
            }
        }
        Some(found)
    }
}

fn types(value: Cursor) -> Option<Vec<String>> {
    if matches!(value.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none")) {
        return Some(Vec::new());
    }
    let words = value.tokens().iter().filter(|token| **token != Token::Whitespace);
    let word = |token: &Token| match token {
        // Only the lower case is kept for browsers.
        Token::Ident(word) if word.starts_with("-ua-") => None,
        Token::Ident(word) => {
            let is_right = word.to_ascii_lowercase().starts_with("-ua-") || valid_view_type(word);
            is_right.then(|| word.to_string())
        }
        _ => None,
    };
    words.map(word).collect::<Option<Vec<_>>>().filter(|words| !words.is_empty())
}
