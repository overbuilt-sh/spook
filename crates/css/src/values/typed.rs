//! Computed values of registered custom properties, and what is between them:
//! <https://drafts.css-houdini.org/css-properties-values-api/#calculation-of-computed-values>

use super::calc::{with_lengths, with_signs};
use super::mix::{How, sum};
use super::registered::{Component, Kind, Separator, Syntax};
use super::transform::{self, Transform};
use super::{Color, Length, LengthPercentage, number, property, scheme, viewport_length, wide_keyword};
use crate::cssom::{color_text, length_text, simplify_sums, transform_functions};
use crate::syntax::{Cursor, Token, tokenize};

/// What some values depend on.
#[derive(Clone, Copy)]
pub struct Measure<'a> {
    /// Leaves only percentages.
    pub length: &'a dyn Fn(&Length) -> LengthPercentage,
    pub sides: scheme::Sides,
}

/// Lengths that are computed already, or say nothing about an element.
pub fn absolute_length(length: &Length) -> LengthPercentage {
    viewport_length(length, [0.0; 2])
}

/// What must be known about an element before its values can be computed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// Its font, the direction of its lines or its color scheme.
    pub font: bool,
    pub line: bool,
    /// Its `accent-color` and with that the color of its text.
    pub accent: bool,
    /// The same for the root element.
    pub root_font: bool,
    pub root_line: bool,
    pub container: bool,
}

impl Needs {
    pub fn of(tokens: &[Token]) -> Self {
        let mut needs = Self { accent: scheme::uses_accent(tokens), ..Self::default() };
        for token in tokens {
            match token {
                Token::Dimension(_, unit) => match unit.as_str() {
                    "em" | "ex" | "ch" | "cap" | "ic" => needs.font = true,
                    "vi" | "svi" | "lvi" | "dvi" | "vb" | "svb" | "lvb" | "dvb" => needs.font = true,
                    "lh" => needs.line = true,
                    "rem" | "rex" | "rch" | "rcap" | "ric" => needs.root_font = true,
                    "rlh" => needs.root_line = true,
                    unit if unit.starts_with("cq") => {
                        (needs.container, needs.font) = (true, true);
                    }
                    _ => {}
                },
                Token::Ident(_) | Token::Function(_) if !needs.font => {
                    needs.font = scheme::has_two_sides("color", std::slice::from_ref(token));
                }
                _ => {}
            }
        }
        needs
    }
}

fn is_anchor_query(name: &str) -> bool {
    name.eq_ignore_ascii_case("anchor") || name.eq_ignore_ascii_case("anchor-size")
}

/// Whether a value is the same for all elements of a document.
pub fn is_independent(tokens: &[Token]) -> bool {
    let is_relative = |unit: &str| {
        unit.starts_with("cq")
            || ["em", "ex", "ch", "cap", "ic", "lh"].contains(&unit.strip_prefix('r').unwrap_or(unit))
    };
    !tokens.iter().any(|token| match token {
        Token::Dimension(_, unit) => is_relative(unit),
        Token::Function(name) => {
            is_anchor_query(name)
                || ["sibling-index", "sibling-count"].iter().any(|own| name.eq_ignore_ascii_case(own))
        }
        _ => false,
    })
}

/// A value that can be added to others of its kind.
#[derive(Clone, Debug, PartialEq)]
enum Typed {
    Length(LengthPercentage),
    /// An amount of a unit. Plain numbers have an empty one.
    Amount(f32, &'static str),
    Integer(f32),
    Percentage(f32),
    Color(Color),
    /// Text that only stands for itself.
    Other(Vec<Token>),
}

impl Syntax {
    /// The computed value, or `None` if a value does not have this form. Lists
    /// have one space or comma between their entries.
    pub fn compute(&self, tokens: &[Token], measure: &Measure) -> Option<Vec<Token>> {
        let Self::One(all) = self else { return Some(tokens.to_vec()) };
        // Most values are just this.
        if let [Token::Dimension(_, unit)] = tokens
            && unit == "px"
            && all.iter().any(|component| matches!(component.kind, Kind::Length | Kind::LengthPercentage))
        {
            return Some(tokens.to_vec());
        }
        let replaced;
        let mut cursor = Cursor::new(tokens);
        let length = |length: &Length| (measure.length)(length).resolve(1.0);
        // Typed custom properties cannot query anchors. Check after substitution
        // and before reducing math functions that could hide a nested query.
        let mut has_sign = false;
        for token in tokens {
            if let Token::Function(name) = token {
                if is_anchor_query(name) {
                    return None;
                }
                has_sign |= name.eq_ignore_ascii_case("sign");
            }
        }
        if has_sign {
            replaced = with_signs(tokens, &length)?;
            cursor = Cursor::new(&replaced);
        }
        cursor.trim();
        if cursor.is_empty() || wide_keyword(cursor).is_some() {
            return None;
        }
        let read = |cursor: Cursor| {
            all.iter().find_map(|component| {
                let items = component.items(cursor)?;
                let items: Option<Vec<_>> =
                    items.iter().map(|item| Some(component.kind.read(*item, measure)?.write())).collect();
                Some(component.join(items?))
            })
        };
        read(cursor).or_else(|| {
            // Lengths can also make numbers.
            let replaced = with_lengths(tokens, &length)?;
            let mut cursor = Cursor::new(&replaced);
            cursor.trim();
            read(cursor)
        })
    }

    /// Mixes two computed values. `None` if there is nothing between them.
    /// `currents` are the colors of the text.
    pub fn mix(&self, a: &[Token], b: &[Token], currents: [Color; 2], how: How) -> Option<Vec<Token>> {
        let Self::One(all) = self else { return None };
        let measure = &Measure { length: &absolute_length, sides: Default::default() };
        // Values of different kinds have nothing between them.
        let own = |tokens| {
            let mut found = all.iter().enumerate();
            found.find_map(|(at, component)| Some((at, component.items(Cursor::new(tokens))?)))
        };
        let ((at, first), (other, second)) = (own(a)?, own(b)?);
        let component = all.get(at).filter(|_| at == other)?;
        let is_function = component.kind == Kind::TransformFunction;
        // Many functions side by side are like a list.
        if component.kind == Kind::TransformList || is_function && component.list == Some(Separator::Space) {
            return mix_transforms(a, b, how);
        }
        if first.len() != second.len() {
            return None;
        }
        let mix = |(a, b): (Cursor, Cursor)| {
            if is_function {
                // One cannot become two, so the amounts are added up.
                let how = if how == How::Add { How::Accumulate } else { how };
                return mix_transforms(a.tokens(), b.tokens(), how);
            }
            let [a, b] = [a, b].map(|item| component.kind.read(item, measure));
            Some(a?.mix(&b?, currents, how)?.write())
        };
        Some(component.join(first.into_iter().zip(second).map(mix).collect::<Option<_>>()?))
    }
}

impl Component {
    /// The entries of a value, if all of them are of this kind.
    fn items<'a>(&self, mut cursor: Cursor<'a>) -> Option<Vec<Cursor<'a>>> {
        cursor.trim();
        let items = match self.list {
            None => vec![cursor],
            Some(Separator::Comma) => {
                let mut items = cursor.split_commas();
                items.iter_mut().for_each(Cursor::trim);
                items
            }
            Some(Separator::Space) => {
                let mut items = Vec::new();
                while !cursor.is_empty() {
                    items.push(cursor.take_until(|token| *token == Token::Whitespace));
                    cursor.skip_whitespace();
                }
                items
            }
        };
        items.iter().all(|item| self.kind.matches(*item)).then_some(items)
    }

    fn join(&self, items: Vec<Vec<Token>>) -> Vec<Token> {
        let separator: &[Token] = match self.list {
            Some(Separator::Comma) => &[Token::Comma, Token::Whitespace],
            _ => &[Token::Whitespace],
        };
        items.join(separator)
    }
}

/// The unit that all others of a kind are a fixed part of, and that part.
fn common(kind: &Kind, unit: &str) -> Option<f32> {
    Some(match (kind, unit) {
        (Kind::Angle, "deg") | (Kind::Time, "s") | (Kind::Resolution, "dppx" | "x") => 1.0,
        (Kind::Angle, "grad") => 0.9,
        (Kind::Angle, "rad") => 1f32.to_degrees(),
        (Kind::Angle, "turn") => 360.0,
        (Kind::Time, "ms") => 0.001,
        (Kind::Resolution, "dpi") => 1.0 / 96.0,
        (Kind::Resolution, "dpcm") => 2.54 / 96.0,
        _ => return None,
    })
}

/// How much something comes to. Math functions know lengths, and others are
/// added up in the same way.
fn amount(kind: &Kind, cursor: Cursor) -> Option<f32> {
    let part = |token: &Token| match token {
        Token::Dimension(n, unit) => common(kind, unit).map(|part| n * part),
        Token::Percentage(n) if *kind == Kind::Percentage => Some(*n),
        _ => None,
    };
    if let [token] = cursor.tokens() {
        return part(token);
    }
    let as_lengths = cursor.tokens().iter().map(|token| match token {
        Token::Dimension(..) | Token::Percentage(_) => {
            part(token).map(|n| Token::Dimension(n, "px".to_owned()))
        }
        token => Some(token.clone()),
    });
    let tokens: Vec<Token> = as_lengths.collect::<Option<_>>()?;
    let mut cursor = Cursor::new(&tokens);
    let length = Length::without_percentages(&mut cursor).filter(|_| cursor.is_empty())?;
    Some(match length {
        Length::Px(n) => n,
        Length::Calc(calc) => LengthPercentage::Calc(calc).resolve(0.0),
        _ => return None,
    })
}

impl Kind {
    fn read(&self, value: Cursor, measure: &Measure) -> Option<Typed> {
        let sided;
        let mut cursor = value;
        if matches!(self, Self::Color | Self::Image) && scheme::has_two_sides("color", value.tokens()) {
            sided = scheme::one_side(value.tokens(), measure.sides);
            cursor = Cursor::new(&sided);
        }
        let start = cursor;
        Some(match self {
            Self::Length | Self::LengthPercentage => {
                let length = property::length(&mut cursor).filter(|_| cursor.is_empty())?;
                let length = (measure.length)(&length);
                match sum(&length) {
                    Some(_) => Typed::Length(length),
                    // Known gap: these jump from one to the other in animations.
                    None => Typed::Other(absolute(start.tokens(), measure)),
                }
            }
            Self::Number => Typed::Amount(number(&mut cursor)?, ""),
            Self::Integer => Typed::Integer(number(&mut cursor)?),
            Self::Percentage => Typed::Percentage(amount(self, cursor)?),
            Self::Angle => Typed::Amount(amount(self, cursor)?, "deg"),
            Self::Time => Typed::Amount(amount(self, cursor)?, "s"),
            Self::Resolution => Typed::Amount(amount(self, cursor).filter(|amount| *amount >= 0.0)?, "dppx"),
            Self::Color => match Color::parse(&mut cursor) {
                Some(color) if cursor.is_empty() => Typed::Color(color),
                // It has the color of the text in it, which others inherit as such.
                _ => Typed::Other(start.tokens().iter().map(lower).collect()),
            },
            Self::Image | Self::Url | Self::TransformFunction | Self::TransformList => {
                Typed::Other(absolute(start.tokens(), measure))
            }
            Self::CustomIdent | Self::String | Self::Word(_) => Typed::Other(start.tokens().to_vec()),
        })
    }
}

fn lower(token: &Token) -> Token {
    match token {
        Token::Ident(word) if word.eq_ignore_ascii_case("currentcolor") => {
            Token::Ident("currentcolor".to_owned())
        }
        token => token.clone(),
    }
}

/// The same with absolute units, and with sums worked out.
fn absolute(tokens: &[Token], measure: &Measure) -> Vec<Token> {
    let one = |token: &Token| {
        let Token::Dimension(n, unit) = token else { return token.clone() };
        if let Some(part) = common(&Kind::Angle, unit) {
            return Token::Dimension(n * part, "deg".to_owned());
        }
        let length = property::simple_length(&mut Cursor::new(std::slice::from_ref(token)));
        match length.map(|length| (measure.length)(&length)) {
            Some(LengthPercentage::Px(px)) => Token::Dimension(px, "px".to_owned()),
            _ => token.clone(),
        }
    };
    let simple = simplify_sums(&tokens.iter().map(one).collect::<Vec<_>>());
    let mut out: Vec<Token> = Vec::with_capacity(simple.len());
    let mut rest = simple.as_slice();
    loop {
        rest = match rest {
            [Token::Function(name), value, Token::CloseParen, rest @ ..]
                if name.eq_ignore_ascii_case("calc") && !matches!(value, Token::Ident(_)) =>
            {
                out.push(value.clone());
                rest
            }
            [Token::Function(name), Token::String(address), Token::CloseParen, rest @ ..]
                if name.eq_ignore_ascii_case("url") =>
            {
                out.push(Token::Url(address.clone()));
                rest
            }
            [Token::Comma, rest @ ..] => {
                out.extend([Token::Comma, Token::Whitespace]);
                match rest {
                    [Token::Whitespace, rest @ ..] => rest,
                    rest => rest,
                }
            }
            [token, rest @ ..] => {
                out.push(token.clone());
                rest
            }
            [] => return out,
        }
    }
}

impl Typed {
    fn mix(&self, other: &Self, currents: [Color; 2], how: How) -> Option<Self> {
        Some(match (self, other) {
            (Self::Length(a), Self::Length(b)) => Self::Length(how.length(a, b)),
            (Self::Amount(a, unit), Self::Amount(b, _)) => {
                // Nothing is less dense than this.
                let least = if *unit == "dppx" { 0.0 } else { f32::MIN };
                Self::Amount(how.number(*a, *b).max(least), unit)
            }
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(how.number(*a, *b)),
            (Self::Percentage(a), Self::Percentage(b)) => Self::Percentage(how.number(*a, *b)),
            (a, b) => {
                let color = |typed: &Self, current| match typed {
                    Self::Color(color) => Some(*color),
                    Self::Other(tokens) => current_color(tokens, current),
                    _ => None,
                };
                Self::Color(how.color(color(a, currents[0])?, color(b, currents[1])?))
            }
        })
    }

    fn write(&self) -> Vec<Token> {
        vec![match self {
            Self::Length(LengthPercentage::Px(n)) => Token::Dimension(*n, "px".to_owned()),
            Self::Length(LengthPercentage::Percent(n)) | Self::Percentage(n) => Token::Percentage(*n),
            Self::Length(length) => return tokenize(&length_text(length)),
            Self::Amount(n, "") => Token::Number(*n),
            Self::Amount(n, unit) => Token::Dimension(*n, (*unit).to_owned()),
            // Halves go up.
            Self::Integer(n) => Token::Number((n + 0.5).floor()),
            Self::Color(color) => return tokenize(&color_text(*color)),
            Self::Other(tokens) => return tokens.clone(),
        }]
    }
}

/// A color that may be made of that of the text.
fn current_color(tokens: &[Token], current: Color) -> Option<Color> {
    let mut cursor = Cursor::new(tokens);
    Color::parse_with(&mut cursor, current).filter(|_| cursor.is_empty())
}

/// A computed value with the color of the text filled in, as scripts see it.
pub fn resolved(syntax: &Syntax, tokens: &[Token], current: Color) -> Option<Vec<Token>> {
    let has_current =
        |token: &Token| matches!(token, Token::Ident(word) if word.eq_ignore_ascii_case("currentcolor"));
    let Syntax::One(all) = syntax else { return None };
    if !tokens.iter().any(has_current) {
        return None;
    }
    let component = all.iter().find(|component| component.items(Cursor::new(tokens)).is_some())?;
    if component.kind != Kind::Color {
        return None;
    }
    let one = |item: Cursor| {
        let color = current_color(item.tokens(), current);
        color.map_or_else(|| item.tokens().to_vec(), |color| tokenize(&color_text(color)))
    };
    Some(component.join(component.items(Cursor::new(tokens))?.into_iter().map(one).collect()))
}

fn mix_transforms(a: &[Token], b: &[Token], how: How) -> Option<Vec<Token>> {
    let read = |tokens: &[Token]| -> Option<Vec<Transform<LengthPercentage>>> {
        let list = transform::transforms(Cursor::new(tokens))?;
        Some(list.iter().map(|one| one.map(&absolute_length)).collect())
    };
    let names = |tokens: &[Token]| -> Vec<String> {
        let mut cursor = Cursor::new(tokens);
        let mut names = Vec::new();
        while let Some(token) = cursor.next() {
            if let Token::Function(name) = token {
                names.push(name.clone());
                cursor.block(&Token::CloseParen);
            }
        }
        names
    };
    let mixed = transform::mix(&read(a)?, &read(b)?, how)?;
    let (mut first, second) = (names(a), names(b));
    if how == How::Add {
        first.extend(second);
    } else {
        // Two different functions of a kind come to a more general one.
        for (at, name) in second.into_iter().enumerate() {
            match first.get_mut(at) {
                Some(own) if *own != name => own.clear(),
                Some(_) => {}
                None => first.push(name),
            }
        }
    }
    Some(tokenize(&transform_functions(&mixed, &first)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::write_tokens;

    fn measure<T>(run: impl FnOnce(&Measure) -> T) -> T {
        let length = |length: &Length| match length {
            Length::Em(n) => LengthPercentage::Px(n * 10.0),
            Length::Px(n) => LengthPercentage::Px(*n),
            Length::Percent(n) => LengthPercentage::Percent(*n),
            Length::Calc(calc) => {
                let calc = calc.map(&|leaf| match leaf {
                    Length::Em(n) => Length::Px(n * 10.0),
                    leaf => leaf.clone(),
                });
                let calc = LengthPercentage::Calc(calc.into());
                if calc.has_percentage() { calc } else { LengthPercentage::Px(calc.resolve(0.0)) }
            }
            _ => LengthPercentage::ZERO,
        };
        run(&Measure { length: &length, sides: scheme::Sides { dark: true, accent: None } })
    }

    #[test]
    fn values_are_computed() {
        for (syntax, value, computed) in [
            ("*", "calc(1em + 1px)", "calc(1em + 1px)"),
            ("<length>", "calc(1em + 1px)", "11px"),
            ("<length>#", "4em ,9px", "40px, 9px"),
            ("<length-percentage>+", "calc(50% + 1em)  4px", "calc(50% + 10px) 4px"),
            ("<integer>+", "15 calc(2.4) calc(2.6)", "15 2 3"),
            ("<number>", "calc(24 / 10)", "2.4"),
            ("<percentage>", "calc(13% + 37%)", "50%"),
            ("<angle>", "calc(360deg + 400grad)", "720deg"),
            ("<time>", "calc(1000ms + 1s)", "2s"),
            ("<resolution>", "96dpi", "1dppx"),
            ("<color>", "#badbee33", "rgba(186, 219, 238, 0.2)"),
            ("<color>", "light-dark(red, lime)", "rgb(0, 255, 0)"),
            ("<color>", "CurrentColor", "currentcolor"),
            ("tomato | <color>", "tomato", "tomato"),
            (
                "<transform-list>",
                "scale(calc(2 + 2)) translateX(calc(11em + 10%))",
                "scale(4) translateX(calc(10% + 110px))",
            ),
            ("<url>+", "url(a) url('b')", "url(\"a\") url(\"b\")"),
        ] {
            let own = Syntax::parse(syntax).unwrap();
            let found = measure(|measure| own.compute(&tokenize(value), measure));
            assert_eq!(
                found.map(|tokens| write_tokens(&tokens)).as_deref(),
                Some(computed),
                "{syntax} {value}"
            );
        }
        let length = Syntax::parse("<length>").unwrap();
        assert_eq!(measure(|measure| length.compute(&tokenize("10%"), measure)), None);
    }

    #[test]
    fn values_are_mixed_by_their_kind() {
        let half = How::Between(0.5);
        for (syntax, a, b, how, mixed) in [
            ("<length>", "10px", "20px", half, Some("15px")),
            ("<length-percentage>", "10px", "20%", half, Some("calc(10% + 5px)")),
            ("<integer>", "1", "2", half, Some("2")),
            ("<length>+", "10px 20px", "20px 40px", half, Some("15px 30px")),
            ("<length>+", "10px 20px", "20px", half, None),
            ("<color>", "rgb(0, 0, 0)", "currentcolor", half, Some("rgb(100, 0, 0)")),
            ("<number>", "1", "2", How::Add, Some("3")),
            ("<transform-list>", "translateX(10px)", "translateX(20px)", half, Some("translateX(15px)")),
            ("<transform-list>", "scale(2)", "rotate(1deg)", How::Add, Some("scale(2) rotate(1deg)")),
            ("<transform-function>", "scaleX(2)", "scaleX(3)", How::Add, Some("scaleX(4)")),
            ("<length> | <angle>", "1px", "2deg", half, None),
            ("a | b", "a", "b", half, None),
            ("*", "1px", "2px", half, None),
        ] {
            let own = Syntax::parse(syntax).unwrap();
            let current = Color::rgb(200, 0, 0);
            let found = own.mix(&tokenize(a), &tokenize(b), [current; 2], how);
            assert_eq!(found.map(|tokens| write_tokens(&tokens)).as_deref(), mixed, "{syntax} {a} {b}");
        }
    }

    #[test]
    fn colors_are_filled_in() {
        let own = Syntax::parse("<color>").unwrap();
        let red = Color::rgb(255, 0, 0);
        let text = |value: &str| resolved(&own, &tokenize(value), red).map(|tokens| write_tokens(&tokens));
        assert_eq!(text("currentcolor").as_deref(), Some("rgb(255, 0, 0)"));
        assert_eq!(text("rgb(1, 2, 3)"), None);
    }
}
