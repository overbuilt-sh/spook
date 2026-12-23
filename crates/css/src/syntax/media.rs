//! <https://drafts.csswg.org/mediaqueries/>, limited to media types and
//! width/height/color-scheme features joined by `and`.

use super::{Cursor, Token};
use crate::Viewport;

#[derive(Clone, Debug, PartialEq)]
enum Condition {
    Type {
        matches: bool,
    },
    MinWidth(f32),
    MaxWidth(f32),
    MinHeight(f32),
    MaxHeight(f32),
    /// Unsupported features evaluate to "unknown", which never matches.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
struct MediaQuery {
    negated: bool,
    conditions: Vec<Condition>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaQueryList(Vec<MediaQuery>);

impl MediaQueryList {
    pub fn parse(cursor: Cursor) -> Self {
        let mut all = cursor;
        all.skip_whitespace();
        if all.is_empty() {
            return Self(Vec::new());
        }
        Self(cursor.split_commas().into_iter().map(parse_query).collect())
    }

    pub fn matches(&self, viewport: Viewport) -> bool {
        self.0.is_empty() || self.0.iter().any(|q| q.matches(viewport))
    }
}

impl MediaQuery {
    fn matches(&self, viewport: Viewport) -> bool {
        if self.conditions.contains(&Condition::Unknown) {
            return false;
        }
        let all = self.conditions.iter().all(|c| match *c {
            Condition::Type { matches } => matches,
            Condition::MinWidth(w) => viewport.width >= w,
            Condition::MaxWidth(w) => viewport.width <= w,
            Condition::MinHeight(h) => viewport.height >= h,
            Condition::MaxHeight(h) => viewport.height <= h,
            Condition::Unknown => false,
        });
        all != self.negated
    }
}

fn parse_query(mut cursor: Cursor) -> MediaQuery {
    let mut query = MediaQuery { negated: false, conditions: Vec::new() };
    loop {
        cursor.skip_whitespace();
        let condition = match cursor.next() {
            None => break,
            Some(Token::Ident(word)) => match word.to_ascii_lowercase().as_str() {
                "not" => {
                    query.negated = true;
                    continue;
                }
                "and" | "only" => continue,
                "all" | "screen" => Condition::Type { matches: true },
                "or" => Condition::Unknown,
                _ => Condition::Type { matches: false },
            },
            Some(Token::OpenParen) => parse_feature(cursor.block(&Token::CloseParen)),
            Some(_) => Condition::Unknown,
        };
        query.conditions.push(condition);
    }
    if query.conditions.is_empty() {
        query.conditions.push(Condition::Unknown);
    }
    query
}

fn parse_feature(mut cursor: Cursor) -> Condition {
    cursor.skip_whitespace();
    let Some(Token::Ident(name)) = cursor.next() else { return Condition::Unknown };
    cursor.skip_whitespace();
    if !cursor.eat(&Token::Colon) {
        return Condition::Unknown;
    }
    cursor.skip_whitespace();
    let length = match cursor.next() {
        Some(Token::Dimension(value, unit)) => match unit.as_str() {
            "px" => *value,
            // Relative units in media queries use the initial font size.
            "em" | "rem" => *value * 16.0,
            _ => return Condition::Unknown,
        },
        Some(Token::Number(0.0)) => 0.0,
        Some(Token::Ident(value)) if name.eq_ignore_ascii_case("prefers-color-scheme") => {
            return Condition::Type { matches: value.eq_ignore_ascii_case("light") };
        }
        _ => return Condition::Unknown,
    };
    match name.to_ascii_lowercase().as_str() {
        "min-width" => Condition::MinWidth(length),
        "max-width" => Condition::MaxWidth(length),
        "min-height" => Condition::MinHeight(length),
        "max-height" => Condition::MaxHeight(length),
        _ => Condition::Unknown,
    }
}
