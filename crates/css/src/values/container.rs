//! Boxes that others can ask for their size:
//! <https://drafts.csswg.org/css-conditional-5/#container-features>

use super::contain::Containment;
use super::property::{Value, keyword};
use super::wide_keyword;
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

/// `container-type`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ContainerType {
    #[default]
    Normal,
    Inline,
    Size,
}

impl ContainerType {
    pub(crate) fn containment(self) -> Containment {
        let is_container = self != Self::Normal;
        Containment {
            width: is_container,
            height: self == Self::Size,
            style: is_container,
            ..Default::default()
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Inline => "inline-size",
            Self::Size => "size",
        }
    }
}

/// `container-name`, if there is one.
pub type ContainerNames = Option<Rc<Vec<Rc<str>>>>;

/// Whether a container can have this name.
pub fn is_container_name(name: &str) -> bool {
    let is = |word: &&str| name.eq_ignore_ascii_case(word);
    let tokens = tokenize(name);
    let is_wide =
        matches!(tokens.as_slice(), [Token::Ident(_)]) && wide_keyword(Cursor::new(&tokens)).is_some();
    !["none", "and", "or", "not", "default"].iter().any(is) && !is_wide
}

pub fn container_type(cursor: &mut Cursor) -> Option<Value> {
    use ContainerType::{Inline, Normal, Size};
    keyword(cursor, &[("normal", Normal), ("inline-size", Inline), ("size", Size)]).map(Value::ContainerType)
}

pub fn container_name(cursor: &mut Cursor) -> Option<Value> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(Value::ContainerName(None));
    }
    let mut names: Vec<Rc<str>> = Vec::new();
    while let Some(Token::Ident(name)) = cursor.peek() {
        if !is_container_name(name) {
            return None;
        }
        names.push(name.as_str().into());
        cursor.next();
        cursor.skip_whitespace();
    }
    (!names.is_empty()).then(|| Value::ContainerName(Some(names.into())))
}

/// `container`: a name, and a type after a slash.
pub fn container(mut cursor: Cursor) -> Option<[Value; 2]> {
    let name = container_name(&mut cursor)?;
    cursor.skip_whitespace();
    let kind = if cursor.eat(&Token::Delim('/')) {
        cursor.skip_whitespace();
        container_type(&mut cursor)?
    } else {
        Value::ContainerType(ContainerType::Normal)
    };
    cursor.skip_whitespace();
    cursor.is_empty().then_some([name, kind])
}
