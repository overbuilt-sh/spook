//! What a custom property or an attribute may hold:
//! <https://drafts.css-houdini.org/css-properties-values-api/#syntax-strings>

use super::color::Color;
use super::typed::is_independent;
use super::{Declaration, Length, Value, number, parse_property, wide_keyword};
use crate::cascade::has_references;
use crate::cssom::write_tokens;
use crate::syntax::{Cursor, Token, tokenize};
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

/// What a page says about a custom property:
/// <https://drafts.css-houdini.org/css-properties-values-api/#registering-custom-properties>
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub name: Rc<str>,
    pub syntax: Syntax,
    pub inherits: bool,
    /// As written.
    pub initial: Option<Rc<[Token]>>,
}

impl Registration {
    /// `None` if the initial value is not one, or not the same everywhere.
    pub fn new(name: &str, syntax: Syntax, inherits: bool, initial: Option<&[Token]>) -> Option<Self> {
        let initial = match initial {
            Some(tokens) => Some(initial_value(name, &syntax, tokens)?),
            None => None,
        };
        Some(Self { name: name.into(), syntax, inherits, initial })
    }

    /// The same for an initial value as text, in which `absolute` makes
    /// addresses absolute.
    pub fn parse(
        name: &str,
        syntax: Syntax,
        inherits: bool,
        initial: Option<&str>,
        absolute: &dyn Fn(&str) -> Option<String>,
    ) -> Option<Self> {
        let tokens = initial.map(|text| {
            let mut tokens = tokenize(text);
            crate::syntax::resolve_addresses(&mut tokens, absolute);
            tokens
        });
        Self::new(name, syntax, inherits, tokens.as_deref())
    }

    /// Whether values are more than text, so that they are computed.
    pub fn is_typed(&self) -> bool {
        self.syntax != Syntax::Any
    }
}

fn initial_value(name: &str, syntax: &Syntax, tokens: &[Token]) -> Option<Rc<[Token]>> {
    let is_outside = |token: &Token| matches!(token, Token::Semicolon | Token::Delim('!'));
    let mut all = Cursor::new(tokens);
    all.take_until(is_outside);
    if !all.is_empty() || has_references(tokens) {
        return None;
    }
    let mut parsed = Vec::new();
    parse_property(name, Cursor::new(tokens), false, &mut parsed);
    let Some(Declaration { value: Value::Custom(_, value), .. }) = parsed.pop() else { return None };
    // The words for all properties are something else.
    let Value::Tokens(tokens) = &*value else { return None };
    let is_right = *syntax == Syntax::Any || is_independent(tokens) && syntax.matches(tokens);
    is_right.then(|| tokens.clone())
}

/// An `@property`: <https://drafts.css-houdini.org/css-properties-values-api/#at-property-rule>
pub struct PropertyRule {
    pub registration: Registration,
    /// The descriptor without its quotes.
    pub syntax: String,
}

impl PropertyRule {
    /// Descriptors that are not valid do nothing, but the initial value has to
    /// fit in the end.
    pub fn parse(mut prelude: Cursor, mut block: Cursor) -> Option<Self> {
        prelude.trim();
        let [Token::Ident(name)] = prelude.tokens() else { return None };
        if !is_custom_name(name) {
            return None;
        }
        let (mut syntax, mut inherits, mut initial) = (("*".to_owned(), Syntax::Any), true, None);
        while !block.is_empty() {
            let mut item = block.take_until(|token| *token == Token::Semicolon);
            block.next();
            item.skip_whitespace();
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
                ("inherits", [Token::Ident(word)]) => {
                    if word.eq_ignore_ascii_case("true") || word.eq_ignore_ascii_case("false") {
                        inherits = word.eq_ignore_ascii_case("true");
                    }
                }
                ("initial-value", tokens) => initial = Some(tokens),
                _ => {}
            }
        }
        let (syntax, parsed) = syntax;
        Some(Self { registration: Registration::new(name, parsed, inherits, initial)?, syntax })
    }
}

impl PropertyRule {
    /// The shorter form, such as `--a <length>: 1px`.
    pub fn short(mut statement: Cursor) -> Option<Self> {
        statement.trim();
        let Some(Token::Ident(name)) = statement.next() else { return None };
        if !is_custom_name(name) {
            return None;
        }
        statement.skip_whitespace();
        let mut syntax = "*".to_owned();
        match statement.peek() {
            None | Some(Token::Colon) => {}
            Some(Token::Function(function)) if function == "type" => {
                statement.next();
                write_tokens(statement.block(&Token::CloseParen).tokens()).trim().clone_into(&mut syntax);
            }
            // Only one kind goes without `type()`.
            Some(Token::Delim('<')) => {
                let own = statement.take_until(|token| matches!(token, Token::Colon | Token::Delim('|')));
                write_tokens(own.tokens()).trim().clone_into(&mut syntax);
            }
            Some(_) => return None,
        }
        statement.skip_whitespace();
        let initial = match statement.next() {
            None => None,
            Some(Token::Colon) => {
                statement.trim();
                Some(statement.tokens())
            }
            Some(_) => return None,
        };
        let registration = Registration::new(name, Syntax::parse(&syntax)?, true, initial)?;
        Some(Self { registration, syntax })
    }
}

/// What is between `@property` and a semicolon, or `None` if a block with
/// descriptors comes instead.
pub fn short_property<'a>(cursor: &mut Cursor<'a>) -> Option<Cursor<'a>> {
    let mut ahead = *cursor;
    ahead.take_until(|token| matches!(token, Token::Semicolon | Token::OpenCurly | Token::Colon));
    if ahead.peek() == Some(&Token::OpenCurly) {
        return None;
    }
    let statement = cursor.take_until(|token| *token == Token::Semicolon);
    cursor.next();
    Some(statement)
}

/// Whether a custom property may have this name. Just the dashes are reserved.
pub fn is_custom_name(name: &str) -> bool {
    name.starts_with("--") && name.len() > 2
}

const ANGLES: &[&str] = &["deg", "grad", "rad", "turn"];
const TIMES: &[&str] = &["s", "ms"];
const RESOLUTIONS: &[&str] = &["dpi", "dpcm", "dppx", "x"];

impl Syntax {
    /// Reads a `syntax` descriptor without its quotes.
    pub fn parse(text: &str) -> Option<Self> {
        Self::read(Cursor::new(&tokenize(text)))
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

    /// As it is written.
    pub fn text(&self) -> String {
        match self {
            Self::Any => "*".to_owned(),
            Self::One(all) => all.iter().map(Component::text).collect::<Vec<_>>().join(" | "),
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
    fn text(&self) -> String {
        let mut text = match (&self.kind, KINDS.iter().find(|(_, kind)| *kind == self.kind)) {
            (Kind::Word(word), _) => write_tokens(&[Token::Ident(word.to_string())]),
            (_, name) => format!("<{}>", name.map_or("", |(name, _)| *name)),
        };
        text.push_str(match self.list {
            Some(Separator::Space) => "+",
            Some(Separator::Comma) => "#",
            None => "",
        });
        text
    }

    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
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
            Some(Token::Hash(..)) => return None,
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
    pub(super) fn matches(&self, mut cursor: Cursor) -> bool {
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
            Self::Resolution => {
                !matches!(tokens, [Token::Dimension(n, _)] if *n < 0.0) && has_unit(RESOLUTIONS)
            }
            Self::Color => is_one_of("color") && (Color::parse(&mut cursor).is_some() || !tokens.is_empty()),
            Self::CustomIdent => matches!(tokens, [Token::Ident(word)] if is_custom_ident(word)),
            Self::Word(own) => matches!(tokens, [Token::Ident(word)] if **own == **word),
            Self::Image => !is_none && cursor.split_commas().len() == 1 && is_one_of("background-image"),
            Self::Integer => match tokens {
                [Token::Number(number)] => number.fract() == 0.0,
                [Token::Function(_), ..] => number(&mut cursor).is_some() && cursor.is_empty(),
                _ => false,
            },
            Self::Length => Length::without_percentages(&mut cursor).is_some() && cursor.is_empty(),
            Self::LengthPercentage => is_one_of("offset-distance"),
            Self::Number => number(&mut cursor).is_some() && cursor.is_empty(),
            Self::Percentage => match tokens {
                [Token::Percentage(_)] => true,
                [Token::Function(_), ..] => {
                    is_one_of("offset-distance")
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
        for (syntax, initial, is_right) in [
            ("*", "foo(){}", true),
            ("*", "", true),
            ("*", "inherit", false),
            ("*", "var(--a)", false),
            ("*", "semi;colon", false),
            ("<length>", "10vw", true),
            ("<length>", "calc(4px + 3em)", false),
            ("<length>", "1rlh", false),
            ("<number>|foo", "foo", true),
        ] {
            let syntax = Syntax::parse(syntax).unwrap();
            let found = Registration::new("--a", syntax, true, Some(&tokenize(initial)));
            assert_eq!(found.is_some(), is_right, "{initial}");
        }
        for wrong in
            ["", "<length", "< length>", "<wrong>", "a |", "inherit", "<transform-list>+", "a b", "*|a"]
        {
            assert_eq!(Syntax::parse(wrong), None, "{wrong}");
        }
    }
}
