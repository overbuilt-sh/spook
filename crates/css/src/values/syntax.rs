//! What values a custom property may have:
//! <https://drafts.css-houdini.org/css-properties-values-api/#syntax-strings>

use super::wide_keyword;
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Syntax {
    /// `*`, which takes everything.
    Any,
    /// The first of these that fits counts.
    OneOf(Vec<Part>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub kind: Kind,
    pub count: Count,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    One,
    /// `+`, with white space between them.
    Spaced,
    /// `#`, with commas between them.
    Listed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Length,
    Number,
    Percentage,
    LengthPercentage,
    Text,
    Color,
    Image,
    Url,
    Integer,
    Angle,
    Time,
    Resolution,
    Transform,
    /// `<transform-list>`, whose number of functions can change on the way.
    Transforms,
    Name,
    /// Just this word.
    Word(Rc<str>),
}

/// Whether authors cannot use a word as a name of their own.
pub fn is_reserved(word: &str) -> bool {
    word.eq_ignore_ascii_case("default")
        || wide_keyword(Cursor::new(&[Token::Ident(word.to_owned())])).is_some()
}

impl Syntax {
    pub fn parse(text: &str) -> Option<Self> {
        let is_space = |c: char| c.is_ascii_whitespace();
        let text = text.trim_matches(is_space);
        if text == "*" {
            return Some(Self::Any);
        }
        text.split('|')
            .map(|part| Part::parse(part.trim_matches(is_space)))
            .collect::<Option<_>>()
            .map(Self::OneOf)
    }
}

impl Part {
    fn parse(text: &str) -> Option<Self> {
        let (name, count) = if let Some(name) = text.strip_suffix('+') {
            (name, Count::Spaced)
        } else if let Some(name) = text.strip_suffix('#') {
            (name, Count::Listed)
        } else {
            (text, Count::One)
        };
        let kind = match name.strip_prefix('<') {
            Some(name) => Kind::named(name.strip_suffix('>')?)?,
            None => {
                // White space at the end belongs to what is escaped before it.
                let is_whole = !name.ends_with(|c: char| c.is_ascii_whitespace()) && !name.contains("/*");
                match &tokenize(name)[..] {
                    [Token::Ident(word)] if is_whole && !is_reserved(word) => {
                        Kind::Word(word.as_str().into())
                    }
                    _ => return None,
                }
            }
        };
        // It is a list by itself.
        (kind != Kind::Transforms || count == Count::One).then_some(Self { kind, count })
    }
}

impl Kind {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "length" => Self::Length,
            "number" => Self::Number,
            "percentage" => Self::Percentage,
            "length-percentage" => Self::LengthPercentage,
            "string" => Self::Text,
            "color" => Self::Color,
            "image" => Self::Image,
            "url" => Self::Url,
            "integer" => Self::Integer,
            "angle" => Self::Angle,
            "time" => Self::Time,
            "resolution" => Self::Resolution,
            "transform-function" => Self::Transform,
            "transform-list" => Self::Transforms,
            "custom-ident" => Self::Name,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_right_ones_are_read() {
        for text in ["*", " * ", "<length>", "<length>|<percentage>", " <color># | foo+ ", "banan\\61", "--a"]
        {
            assert!(Syntax::parse(text).is_some(), "{text}");
        }
        for text in [
            "",
            "|",
            "<length> | *",
            "*+",
            "<Length>",
            "< length>",
            "<length",
            "<length> +",
            "<length>++",
            "<length>+#",
            "<transform-list>+",
            "foo bar",
            "foo+bar",
            "foo+ bar",
            "initial",
            "<length>|INHERIT",
            "default",
        ] {
            assert!(Syntax::parse(text).is_none(), "{text}");
        }
    }
}
