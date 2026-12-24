//! What a custom property or an attribute may hold:
//! <https://drafts.css-houdini.org/css-properties-values-api/#syntax-strings>

use super::color::Color;
use super::{Declaration, Length, number, parse_property, wide_keyword};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// Everything, or one of these.
#[derive(Clone, Debug, PartialEq)]
pub enum Syntax {
    Any,
    One(Vec<Component>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Component {
    pub kind: Kind,
    pub list: Option<Separator>,
}

/// What is between the entries of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Separator {
    Space,
    Comma,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Angle,
    Color,
    CustomIdent,
    Image,
    Integer,
    Length,
    LengthPercentage,
    Number,
    Percentage,
    Resolution,
    String,
    Time,
    TransformFunction,
    TransformList,
    Url,
    Word(Rc<str>),
}

const KINDS: [(&str, Kind); 15] = [
    ("angle", Kind::Angle),
    ("color", Kind::Color),
    ("custom-ident", Kind::CustomIdent),
    ("image", Kind::Image),
    ("integer", Kind::Integer),
    ("length", Kind::Length),
    ("length-percentage", Kind::LengthPercentage),
    ("number", Kind::Number),
    ("percentage", Kind::Percentage),
    ("resolution", Kind::Resolution),
    ("string", Kind::String),
    ("time", Kind::Time),
    ("transform-function", Kind::TransformFunction),
    ("transform-list", Kind::TransformList),
    ("url", Kind::Url),
];

const ANGLES: &[&str] = &["deg", "grad", "rad", "turn"];
const TIMES: &[&str] = &["s", "ms"];
const RESOLUTIONS: &[&str] = &["dpi", "dpcm", "dppx", "x"];

impl Syntax {
    /// Reads a `syntax` descriptor without its quotes.
    #[cfg(test)]
    pub fn parse(text: &str) -> Option<Self> {
        Self::read(Cursor::new(&crate::syntax::tokenize(text)))
    }

    /// The same for tokens, which is how `type()` has it.
    pub fn read(mut cursor: Cursor) -> Option<Self> {
        cursor.trim();
        if let [Token::Delim('*')] = cursor.tokens() {
            return Some(Self::Any);
        }
        let mut all = Vec::new();
        loop {
            cursor.skip_whitespace();
            all.push(Component::parse(&mut cursor)?);
            cursor.skip_whitespace();
            if cursor.is_empty() {
                return Some(Self::One(all));
            }
            if !cursor.eat(&Token::Delim('|')) {
                return None;
            }
        }
    }

    /// Whether a value has this form. The words for all properties never do.
    pub fn matches(&self, tokens: &[Token]) -> bool {
        let mut cursor = Cursor::new(tokens);
        cursor.trim();
        match self {
            Self::Any => true,
            Self::One(all) => {
                !cursor.is_empty()
                    && wide_keyword(cursor).is_none()
                    && all.iter().any(|component| component.matches(cursor))
            }
        }
    }

    /// Whether addresses are fine here.
    pub fn has_addresses(&self) -> bool {
        match self {
            Self::Any => false,
            Self::One(all) => all.iter().any(|component| matches!(component.kind, Kind::Url | Kind::Image)),
        }
    }
}

impl Component {
    fn parse(cursor: &mut Cursor) -> Option<Self> {
        let kind = match cursor.next()? {
            Token::Delim('<') => {
                let Token::Ident(name) = cursor.next()? else { return None };
                let (_, kind) = KINDS.iter().find(|(own, _)| own == name)?;
                cursor.eat(&Token::Delim('>')).then(|| kind.clone())?
            }
            Token::Ident(word) if is_custom_ident(word) => Kind::Word(word.as_str().into()),
            _ => return None,
        };
        let list = match cursor.peek() {
            Some(Token::Delim('+')) => Some(Separator::Space),
            Some(Token::Hash(_)) => return None,
            Some(Token::Delim('#')) => Some(Separator::Comma),
            _ => None,
        };
        if list.is_some() {
            cursor.next();
            // That is a list by itself.
            if kind == Kind::TransformList {
                return None;
            }
        }
        Some(Self { kind, list })
    }

    fn matches(&self, mut cursor: Cursor) -> bool {
        match self.list {
            None => self.kind.matches(cursor),
            Some(Separator::Comma) => cursor.split_commas().into_iter().all(|mut part| {
                part.trim();
                self.kind.matches(part)
            }),
            Some(Separator::Space) => {
                while !cursor.is_empty() {
                    if !self.kind.matches(cursor.take_until(|token| *token == Token::Whitespace)) {
                        return false;
                    }
                    cursor.skip_whitespace();
                }
                true
            }
        }
    }
}

impl Kind {
    fn matches(&self, mut cursor: Cursor) -> bool {
        let tokens = cursor.tokens();
        let is_one_of = |property: &str| {
            let mut found: Vec<Declaration> = Vec::new();
            parse_property(property, cursor, false, &mut found);
            !found.is_empty()
        };
        let is_none = matches!(tokens, [Token::Ident(word)] if word.eq_ignore_ascii_case("none"));
        let has_unit = |units: &[&str]| {
            match tokens {
            [Token::Dimension(_, unit)] => units.iter().any(|own| unit.eq_ignore_ascii_case(own)),
            [Token::Function(_), ..] => tokens.iter().any(
                |token| matches!(token, Token::Dimension(_, unit) if units.iter().any(|own| unit.eq_ignore_ascii_case(own))),
            ),
            _ => false,
        }
        };
        match self {
            Self::Angle => has_unit(ANGLES),
            Self::Time => has_unit(TIMES),
            Self::Resolution => has_unit(RESOLUTIONS),
            Self::Color => is_one_of("color") && (Color::parse(&mut cursor).is_some() || !tokens.is_empty()),
            Self::CustomIdent => matches!(tokens, [Token::Ident(word)] if is_custom_ident(word)),
            Self::Word(own) => matches!(tokens, [Token::Ident(word)] if **own == **word),
            Self::Image => !is_none && is_one_of("list-style-image"),
            Self::Integer => match tokens {
                [Token::Number(number)] => number.fract() == 0.0,
                [Token::Function(_), ..] => is_one_of("order"),
                _ => false,
            },
            Self::Length => Length::without_percentages(&mut cursor).is_some() && cursor.is_empty(),
            Self::LengthPercentage => is_one_of("text-indent"),
            Self::Number => number(&mut cursor).is_some() && cursor.is_empty(),
            Self::Percentage => match tokens {
                [Token::Percentage(_)] => true,
                [Token::Function(_), ..] => {
                    is_one_of("text-indent")
                        && tokens.iter().any(|token| matches!(token, Token::Percentage(_)))
                }
                _ => false,
            },
            Self::String => matches!(tokens, [Token::String(_)]),
            Self::Url => {
                matches!(tokens, [Token::Url(_)])
                    || matches!(tokens, [Token::Function(name), Token::String(_), Token::CloseParen] if name.eq_ignore_ascii_case("url"))
            }
            Self::TransformFunction => {
                let mut rest = cursor;
                rest.next();
                rest.block(&Token::CloseParen);
                !is_none && rest.is_empty() && is_one_of("transform")
            }
            Self::TransformList => !is_none && is_one_of("transform"),
        }
    }
}

fn is_custom_ident(word: &str) -> bool {
    !crate::values::WIDE_KEYWORDS.iter().chain(&["default"]).any(|own| word.eq_ignore_ascii_case(own))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    #[test]
    fn values_match_their_syntax() {
        for (syntax, good, bad) in [
            ("*", "a { b } 1px", ""),
            ("<length>", "calc(1px + 2em)", "10%"),
            ("<length-percentage>", "10%", "red"),
            ("<number>", "-1.5", "1px"),
            ("<integer>", "4", "4.5"),
            ("<color>", "light-dark(red, #fff)", "none"),
            ("<angle> | auto", "auto", "Auto 1deg"),
            ("<angle> | auto", "3turn", "3"),
            ("<length>+", "1px  2px", "1px, 2px"),
            ("<custom-ident>#", "a, b", "a, inherit"),
            ("<string>", "'x'", "x"),
            ("<transform-list>", "scale(2) rotate(1deg)", "none"),
            ("<transform-function>", "scale(2)", "scale(2) rotate(1deg)"),
        ] {
            let syntax = Syntax::parse(syntax).unwrap_or_else(|| panic!("{syntax}"));
            assert!(syntax.matches(&tokenize(good)), "{syntax:?} {good}");
            assert!(bad.is_empty() || !syntax.matches(&tokenize(bad)), "{syntax:?} {bad}");
        }
        for wrong in
            ["", "<length", "< length>", "<wrong>", "a |", "inherit", "<transform-list>+", "a b", "*|a"]
        {
            assert_eq!(Syntax::parse(wrong), None, "{wrong}");
        }
    }
}
