//! Values of custom properties that say what they may be:
//! <https://drafts.css-houdini.org/css-properties-values-api/#calculation-of-computed-values>
//!
//! They stay tokens, so that `var()` can put them anywhere.

use super::Viewport;
use super::custom_map::Tokens;
use crate::cssom::color_text;
use crate::cssom::sums;
use crate::cssom::transforms::matrix;
use crate::syntax::{Cursor, Token, tokenize};
use crate::values::calc::{self, Calc, Rounding};
use crate::values::color_space::{AnyColor, HueMethod, Space};
use crate::values::image::{Image, image};
use crate::values::mix::{How, sum};
use crate::values::syntax::{Count, Kind, Part, Syntax, is_reserved};
use crate::values::transform::{self, Transform, transforms};
use crate::values::{Color, Length, LengthPercentage, length, number, parse_any, scheme};

/// What is known when values are worked out.
pub struct Stage<'a> {
    /// Resolves all but percentages. `None` if it is too early for that.
    pub length: &'a dyn Fn(&Length) -> Option<LengthPercentage>,
    /// Whether colors are those for the dark.
    pub dark: Option<bool>,
    /// What `currentcolor` becomes. Otherwise it stays.
    pub current: Option<Color>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// It is not what the property takes.
    Unfit,
    /// It depends on something that is not known yet.
    Early,
}

type Worked<T = ()> = Result<T, Flaw>;

/// Resolves a length that is the same for all elements.
pub fn absolute(length: &Length, viewport: Viewport) -> Option<LengthPercentage> {
    let Viewport { width, height, .. } = viewport;
    Some(LengthPercentage::Px(match length {
        Length::Px(n) => *n,
        Length::Vw(n) => n * width / 100.0,
        Length::Vh(n) => n * height / 100.0,
        Length::Vmin(n) => n * width.min(height) / 100.0,
        Length::Vmax(n) => n * width.max(height) / 100.0,
        Length::Percent(n) => return Some(LengthPercentage::Percent(*n)),
        Length::Calc(calc) => {
            if !calc.all(&|leaf| absolute(leaf, viewport).is_some()) {
                return None;
            }
            let calc = calc.map(&|leaf| match absolute(leaf, viewport) {
                Some(LengthPercentage::Px(n)) => Length::Px(n),
                Some(LengthPercentage::Percent(n)) => Length::Percent(n),
                Some(LengthPercentage::Calc(calc)) => Length::Calc(calc),
                None => Length::Px(0.0),
            });
            if calc.is_nan() {
                return Some(LengthPercentage::ZERO);
            }
            let calc = LengthPercentage::Calc(calc.into());
            return Some(if calc.has_percentage() { calc } else { LengthPercentage::Px(calc.resolve(0.0)) });
        }
        _ => return None,
    }))
}

/// For values that are worked out already.
fn settled(length: &Length) -> Option<LengthPercentage> {
    absolute(length, Viewport::screen(0.0, 0.0))
}

/// Takes one word, or a function with all that is in it.
fn take_one<'a>(cursor: &mut Cursor<'a>) -> Cursor<'a> {
    let all = cursor.tokens();
    let close = match cursor.next() {
        Some(Token::Function(_) | Token::OpenParen) => Some(Token::CloseParen),
        Some(Token::OpenSquare) => Some(Token::CloseSquare),
        Some(Token::OpenCurly) => Some(Token::CloseCurly),
        _ => None,
    };
    if let Some(close) = close {
        cursor.block(&close);
    }
    Cursor::new(&all[..all.len() - cursor.tokens().len()])
}

/// The values in a list, or the only one.
fn items<'a>(part: &Part, tokens: &'a [Token]) -> Worked<Vec<Cursor<'a>>> {
    let mut cursor = Cursor::new(tokens);
    cursor.trim();
    if cursor.is_empty() {
        return Err(Flaw::Unfit);
    }
    Ok(if part.count == Count::Spaced || part.kind == Kind::Transforms {
        let mut all = Vec::new();
        while !cursor.is_empty() {
            all.push(take_one(&mut cursor));
            cursor.skip_whitespace();
        }
        all
    } else if part.count == Count::Listed {
        let mut all = cursor.split_commas();
        all.iter_mut().for_each(Cursor::trim);
        all
    } else {
        vec![cursor]
    })
}

fn separate(part: &Part, out: &mut Vec<Token>) {
    if !out.is_empty() {
        out.push(if part.count == Count::Listed { Token::Comma } else { Token::Whitespace });
    }
}

/// The computed value for a syntax.
pub fn compute(syntax: &Syntax, tokens: &Tokens, stage: &Stage) -> Worked<Tokens> {
    let Syntax::OneOf(parts) = syntax else { return Ok(tokens.clone()) };
    for part in parts {
        match compute_part(part, tokens, stage) {
            Err(Flaw::Unfit) => {}
            Err(Flaw::Early) => return Err(Flaw::Early),
            Ok(out) if out == **tokens => return Ok(tokens.clone()),
            Ok(out) => return Ok(out.into()),
        }
    }
    Err(Flaw::Unfit)
}

fn compute_part(part: &Part, tokens: &[Token], stage: &Stage) -> Worked<Vec<Token>> {
    let mut out = Vec::new();
    for item in items(part, tokens)? {
        separate(part, &mut out);
        compute_item(&part.kind, item, stage, &mut out)?;
    }
    Ok(out)
}

fn whole<T>(mut item: Cursor, read: impl FnOnce(&mut Cursor) -> Option<T>) -> Worked<T> {
    read(&mut item).filter(|_| item.is_empty()).ok_or(Flaw::Unfit)
}

fn compute_item(kind: &Kind, item: Cursor, stage: &Stage, out: &mut Vec<Token>) -> Worked {
    match kind {
        Kind::Length | Kind::Percentage | Kind::LengthPercentage => {
            let length = whole(item, length)?;
            let fits = match (kind, &length) {
                (Kind::LengthPercentage, _) => true,
                (Kind::Length, Length::Calc(calc)) => !calc.has_percentage(),
                (Kind::Length, length) => !matches!(length, Length::Percent(_)),
                (_, Length::Calc(calc)) => is_share(calc),
                (_, length) => matches!(length, Length::Percent(_)),
            };
            if !fits {
                return Err(Flaw::Unfit);
            }
            write_length(&(stage.length)(&length).ok_or(Flaw::Early)?, out);
        }
        Kind::Number => out.push(Token::Number(whole(item, number)?)),
        Kind::Integer => {
            let n = whole(item, number)?;
            let is_plain = matches!(item.tokens(), [Token::Number(_)]);
            if is_plain && n.fract() != 0.0 {
                return Err(Flaw::Unfit);
            }
            out.push(Token::Number((n + 0.5).floor()));
        }
        Kind::Angle | Kind::Time | Kind::Resolution => {
            out.push(Token::Dimension(amount(kind, item).ok_or(Flaw::Unfit)?, unit(kind).to_owned()));
        }
        Kind::Text => match item.tokens() {
            [text @ Token::String(_)] => out.push(text.clone()),
            _ => return Err(Flaw::Unfit),
        },
        Kind::Name => match item.tokens() {
            [Token::Ident(word)] if !is_reserved(word) => out.push(Token::Ident(word.clone())),
            _ => return Err(Flaw::Unfit),
        },
        Kind::Word(own) => match item.tokens() {
            [Token::Ident(word)] if **word == **own => out.push(Token::Ident(word.clone())),
            _ => return Err(Flaw::Unfit),
        },
        Kind::Url => out.push(Token::Url(address(item).ok_or(Flaw::Unfit)?)),
        Kind::Color => {
            let sided;
            let mut item = item;
            if scheme::has_two_sides("color", item.tokens()) {
                // It has to be right on both sides, and wrong ones are no colors at any time.
                whole(item, |cursor| parse_any(cursor, Some(Color::BLACK), 0))?;
                sided = scheme::one_side(item.tokens(), stage.dark.ok_or(Flaw::Early)?);
                item = Cursor::new(&sided);
                item.trim();
            }
            if let Ok(color) = whole(item, |cursor| parse_any(cursor, stage.current, 0)) {
                write_color(color, out);
            } else {
                whole(item, |cursor| parse_any(cursor, Some(Color::BLACK), 0))?;
                out.extend(item.tokens().iter().map(|token| match token {
                    Token::Ident(word) => Token::Ident(word.to_ascii_lowercase()),
                    token => token.clone(),
                }));
            }
        }
        Kind::Image => {
            let sided;
            let mut item = item;
            let has_sides = scheme::has_two_sides("background", item.tokens());
            if has_sides {
                sided = scheme::one_side(item.tokens(), stage.dark.ok_or(Flaw::Early)?);
                item = Cursor::new(&sided);
                item.trim();
            }
            if whole(item, image)? == Image::None && !has_sides {
                return Err(Flaw::Unfit);
            }
            match address(item) {
                Some(address) => out.push(Token::Url(address)),
                None => write_with_lengths(item.tokens(), stage, out)?,
            }
        }
        Kind::Transform | Kind::Transforms => {
            let mut cursor = item;
            let Some(Token::Function(name)) = cursor.next() else { return Err(Flaw::Unfit) };
            let body = cursor.block(&Token::CloseParen);
            if !cursor.is_empty() || transforms(item).is_none() {
                return Err(Flaw::Unfit);
            }
            out.push(Token::Function(name.clone()));
            for (index, mut argument) in body.split_commas().into_iter().enumerate() {
                if index > 0 {
                    out.push(Token::Comma);
                }
                argument.trim();
                compute_argument(argument, stage, out)?;
            }
            out.push(Token::CloseParen);
        }
    }
    Ok(())
}

/// Works out one of the arguments of a function that transforms.
fn compute_argument(argument: Cursor, stage: &Stage, out: &mut Vec<Token>) -> Worked {
    if let Some(degrees) = amount(&Kind::Angle, argument) {
        out.push(Token::Dimension(degrees, "deg".to_owned()));
    } else if let Ok(n) = whole(argument, number) {
        out.push(Token::Number(n));
    } else if let Ok(length) = whole(argument, length) {
        write_length(&(stage.length)(&length).ok_or(Flaw::Early)?, out);
    } else {
        out.extend(argument.tokens().iter().cloned());
    }
    Ok(())
}

fn write_with_lengths(tokens: &[Token], stage: &Stage, out: &mut Vec<Token>) -> Worked {
    for token in tokens {
        let mut cursor = Cursor::new(std::slice::from_ref(token));
        match length(&mut cursor).filter(|_| matches!(token, Token::Dimension(..))) {
            Some(length) => write_length(&(stage.length)(&length).ok_or(Flaw::Early)?, out),
            None => out.push(token.clone()),
        }
    }
    Ok(())
}

fn unit(kind: &Kind) -> &'static str {
    match kind {
        Kind::Angle => "deg",
        Kind::Time => "s",
        _ => "dppx",
    }
}

/// How much something is in the unit for its kind.
fn amount(kind: &Kind, item: Cursor) -> Option<f32> {
    let is_plain = matches!(item.tokens(), [Token::Dimension(..)]);
    if let Some((found, n)) = sums::single(item) {
        let is_right = found == unit(kind);
        return match kind {
            Kind::Resolution if n < 0.0 => (is_right && !is_plain).then_some(0.0),
            _ => is_right.then_some(n),
        };
    }
    // Other functions make radians of all angles, which numbers look like.
    let is_angle =
        |token: &Token| matches!(token, Token::Dimension(n, unit) if calc::angle(*n, unit).is_some());
    if *kind != Kind::Angle || !item.tokens().iter().any(is_angle) {
        return None;
    }
    whole(item, calc::parse_number).ok().map(f32::to_degrees)
}

fn address(item: Cursor) -> Option<String> {
    match item.tokens() {
        [Token::Url(address)] => Some(address.clone()),
        [Token::Function(name), rest @ ..] if name == "url" => {
            let mut rest = Cursor::new(rest).block(&Token::CloseParen);
            rest.trim();
            match rest.tokens() {
                [Token::String(address)] => Some(address.clone()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether all of it are percentages.
fn is_share(calc: &Calc) -> bool {
    calc.all(&|leaf| matches!(leaf, Length::Percent(_)))
}

fn px(n: f32) -> Token {
    Token::Dimension(n, "px".to_owned())
}

fn write_length(length: &LengthPercentage, out: &mut Vec<Token>) {
    match length {
        LengthPercentage::Px(n) => out.push(px(*n)),
        LengthPercentage::Percent(n) => out.push(Token::Percentage(*n)),
        LengthPercentage::Calc(calc) => match sum(length) {
            Some([_, percent]) if is_share(calc) => out.push(Token::Percentage(percent)),
            Some([fixed, percent]) => {
                let sign = if fixed < 0.0 { '-' } else { '+' };
                let space = Token::Whitespace;
                out.extend([Token::Function("calc".to_owned()), Token::Percentage(percent), space.clone()]);
                out.extend([Token::Delim(sign), space, px(fixed.abs()), Token::CloseParen]);
            }
            None => {
                let is_plain = matches!(**calc, Calc::Sum(_) | Calc::Scale(..) | Calc::Length(_));
                if is_plain {
                    out.push(Token::Function("calc".to_owned()));
                }
                write_calc(calc, out);
                if is_plain {
                    out.push(Token::CloseParen);
                }
            }
        },
    }
}

fn write_calc(calc: &Calc, out: &mut Vec<Token>) {
    fn list(name: &str, all: &[Calc], out: &mut Vec<Token>) {
        out.push(Token::Function(name.to_owned()));
        for (index, one) in all.iter().enumerate() {
            if index > 0 {
                out.push(Token::Comma);
            }
            write_calc(one, out);
        }
        out.push(Token::CloseParen);
    }
    match calc {
        Calc::Length(Length::Percent(n)) => out.push(Token::Percentage(*n)),
        Calc::Length(Length::Px(n)) => out.push(px(*n)),
        Calc::Length(Length::Calc(inner)) => write_calc(inner, out),
        // No others are left in a computed value.
        Calc::Length(_) => out.push(px(0.0)),
        Calc::Sum(all) => {
            out.push(Token::OpenParen);
            for (index, one) in all.iter().enumerate() {
                if index > 0 {
                    out.extend([Token::Whitespace, Token::Delim('+'), Token::Whitespace]);
                }
                write_calc(one, out);
            }
            out.push(Token::CloseParen);
        }
        Calc::Scale(factor, inner) => {
            out.extend([Token::OpenParen, Token::Number(*factor), Token::Whitespace]);
            out.extend([Token::Delim('*'), Token::Whitespace]);
            write_calc(inner, out);
            out.push(Token::CloseParen);
        }
        Calc::Min(all) => list("min", all, out),
        Calc::Max(all) => list("max", all, out),
        Calc::Abs(inner) => list("abs", std::slice::from_ref(inner), out),
        Calc::Round(how, pair) => {
            let strategy = match how {
                Rounding::Mod => return list("mod", &pair[..], out),
                Rounding::Rem => return list("rem", &pair[..], out),
                Rounding::Nearest => "nearest",
                Rounding::Up => "up",
                Rounding::Down => "down",
                Rounding::ToZero => "to-zero",
            };
            out.extend([Token::Function("round".to_owned()), Token::Ident(strategy.to_owned())]);
            for one in pair.iter() {
                out.push(Token::Comma);
                write_calc(one, out);
            }
            out.push(Token::CloseParen);
        }
    }
}

fn write_color(color: AnyColor, out: &mut Vec<Token>) {
    if color.legacy {
        out.extend(tokenize(&color_text(color.to_srgb())));
        return;
    }
    let color = match color.space {
        Space::Hsl | Space::Hwb => color.convert(Space::Srgb),
        _ => color,
    };
    let name = color.space.name().to_owned();
    if matches!(color.space, Space::Lab | Space::Lch | Space::Oklab | Space::Oklch) {
        out.push(Token::Function(name));
    } else {
        out.extend([Token::Function("color".to_owned()), Token::Ident(name), Token::Whitespace]);
    }
    let one = |n: f64| if n.is_nan() { Token::Ident("none".to_owned()) } else { Token::Number(n as f32) };
    for (index, value) in color.values.into_iter().enumerate() {
        if index > 0 {
            out.push(Token::Whitespace);
        }
        out.push(one(value));
    }
    if color.alpha != 1.0 {
        out.extend([Token::Whitespace, Token::Delim('/'), Token::Whitespace, one(color.alpha)]);
    }
    out.push(Token::CloseParen);
}

/// The value as scripts see it, in which `currentcolor` is a color.
pub fn resolved(syntax: &Syntax, tokens: &Tokens, current: Color) -> Tokens {
    let is_current = |token: &Token| matches!(token, Token::Ident(word) if word == "currentcolor");
    if !tokens.iter().any(is_current) {
        return tokens.clone();
    }
    let stage = Stage { length: &settled, dark: Some(false), current: Some(current) };
    compute(syntax, tokens, &stage).unwrap_or_else(|_| tokens.clone())
}

/// What is between two computed values, or what they come to together. `None`
/// if they have nothing between them.
pub fn mix(syntax: &Syntax, a: &[Token], b: &[Token], how: How, currents: [Color; 2]) -> Option<Tokens> {
    let Syntax::OneOf(parts) = syntax else { return None };
    let stage = Stage { length: &settled, dark: Some(false), current: None };
    let fits = |tokens: &[Token]| parts.iter().position(|part| compute_part(part, tokens, &stage).is_ok());
    let part = fits(a).filter(|index| fits(b) == Some(*index)).map(|index| &parts[index])?;
    let (first, second) = (items(part, a).ok()?, items(part, b).ok()?);
    let mut out = Vec::new();
    if part.kind == Kind::Transforms {
        mix_transforms(&first, &second, how, &mut out)?;
        return Some(out.into());
    }
    if first.len() != second.len() {
        return None;
    }
    for (a, b) in first.into_iter().zip(second) {
        separate(part, &mut out);
        mix_item(&part.kind, a, b, how, currents, &mut out)?;
    }
    Some(out.into())
}

fn mix_item(
    kind: &Kind,
    a: Cursor,
    b: Cursor,
    how: How,
    currents: [Color; 2],
    out: &mut Vec<Token>,
) -> Option<()> {
    match kind {
        Kind::Length | Kind::Percentage | Kind::LengthPercentage => mix_lengths(a, b, how, out)?,
        Kind::Number | Kind::Integer => {
            let n = how.number(whole(a, number).ok()?, whole(b, number).ok()?);
            out.push(Token::Number(if *kind == Kind::Integer { (n + 0.5).floor() } else { n }));
        }
        Kind::Angle | Kind::Time | Kind::Resolution => {
            let n = how.number(amount(kind, a)?, amount(kind, b)?);
            let n = if *kind == Kind::Resolution { n.max(0.0) } else { n };
            out.push(Token::Dimension(n, unit(kind).to_owned()));
        }
        Kind::Color => {
            let color = |item, current| whole(item, |cursor| parse_any(cursor, Some(current), 0)).ok();
            let (a, b) = (color(a, currents[0])?, color(b, currents[1])?);
            write_color(
                match how {
                    How::Between(at) if !(a.legacy && b.legacy) => {
                        a.mix(b, at.into(), Space::Oklab, HueMethod::Shorter)
                    }
                    _ => how.color(a.to_srgb(), b.to_srgb()).into(),
                },
                out,
            );
        }
        Kind::Transform => {
            let how = if how == How::Add { How::Accumulate } else { how };
            mix_transforms(&[a], &[b], how, out)?;
        }
        Kind::Text | Kind::Image | Kind::Url | Kind::Name | Kind::Word(_) | Kind::Transforms => return None,
    }
    Some(())
}

fn mix_lengths(a: Cursor, b: Cursor, how: How, out: &mut Vec<Token>) -> Option<()> {
    let read = |item| settled(&whole(item, length).ok()?);
    write_length(&how.length(&read(a)?, &read(b)?), out);
    Some(())
}

fn mix_transforms(a: &[Cursor], b: &[Cursor], how: How, out: &mut Vec<Token>) -> Option<()> {
    let mut put = |tokens: Vec<Token>| {
        if !out.is_empty() {
            out.push(Token::Whitespace);
        }
        out.extend(tokens);
    };
    if how == How::Add {
        a.iter().chain(b).for_each(|item| put(item.tokens().to_vec()));
        return Some(());
    }
    // The same functions stay what they are.
    let pairs = || a.iter().zip(b).map(|(a, b)| mix_function(*a, *b, how)).collect::<Option<Vec<_>>>();
    if a.len() == b.len()
        && let Some(all) = pairs()
    {
        all.into_iter().for_each(put);
        return Some(());
    }
    let read = |items: &[Cursor]| {
        let one = |item: &Cursor| {
            let list = transforms(*item)?;
            list.first().map(|one| one.map(&|length| settled(length).unwrap_or(LengthPercentage::ZERO)))
        };
        items.iter().map(one).collect::<Option<Vec<_>>>()
    };
    transform::mix(&read(a)?, &read(b)?, how)?.iter().map(transform_tokens).for_each(put);
    Some(())
}

/// Mixes two functions with the same name by their arguments.
fn mix_function(mut a: Cursor, mut b: Cursor, how: How) -> Option<Vec<Token>> {
    let (Some(Token::Function(name)), Some(Token::Function(other))) = (a.next(), b.next()) else {
        return None;
    };
    let is_simple = ["translate", "scale", "rotate", "skew"].iter().any(|start| name.starts_with(start));
    if name != other || !is_simple || name == "rotate3d" {
        return None;
    }
    let [mut first, mut second] = [a, b].map(|mut body| body.block(&Token::CloseParen).split_commas());
    first.iter_mut().chain(&mut second).for_each(Cursor::trim);
    if first.len() != second.len() {
        return None;
    }
    let mut out = vec![Token::Function(name.clone())];
    for (index, (a, b)) in first.into_iter().zip(second).enumerate() {
        if index > 0 {
            out.push(Token::Comma);
        }
        if name.starts_with("scale") {
            let factor = |item| whole(item, calc::share).ok();
            out.push(Token::Number(how.numbers(factor(a)?, factor(b)?, 1.0)));
        } else if name.starts_with("translate") {
            mix_lengths(a, b, how, &mut out)?;
        } else {
            // A zero needs no unit.
            let angle = |item: Cursor| match item.tokens() {
                [Token::Number(0.0)] => Some(0.0),
                _ => amount(&Kind::Angle, item),
            };
            out.push(Token::Dimension(how.number(angle(a)?, angle(b)?), "deg".to_owned()));
        }
    }
    out.push(Token::CloseParen);
    Some(out)
}

fn transform_tokens(transform: &Transform<LengthPercentage>) -> Vec<Token> {
    let function = |name: &str, arguments: &[Token]| {
        let mut out = vec![Token::Function(name.to_owned())];
        for (index, argument) in arguments.iter().enumerate() {
            if index > 0 {
                out.push(Token::Comma);
            }
            out.push(argument.clone());
        }
        out.push(Token::CloseParen);
        out
    };
    let degrees = |angle: f32| Token::Dimension(angle.to_degrees(), "deg".to_owned());
    match transform {
        Transform::Translate(by) => {
            let is_flat = by[2] == LengthPercentage::ZERO;
            let mut out = vec![Token::Function(if is_flat { "translate" } else { "translate3d" }.to_owned())];
            for (index, length) in by[..if is_flat { 2 } else { 3 }].iter().enumerate() {
                if index > 0 {
                    out.push(Token::Comma);
                }
                write_length(length, &mut out);
            }
            out.push(Token::CloseParen);
            out
        }
        Transform::Scale([x, y, 1.0]) => function("scale", &[*x, *y].map(Token::Number)),
        Transform::Scale(by) => function("scale3d", &by.map(Token::Number)),
        Transform::Rotate([0.0, 0.0, 1.0], angle) => function("rotate", &[degrees(*angle)]),
        Transform::Rotate([x, y, z], angle) => {
            let axis = [*x, *y, *z].map(Token::Number);
            function("rotate3d", &[axis.as_slice(), &[degrees(*angle)]].concat())
        }
        Transform::Skew(angles) => function("skew", &angles.map(degrees)),
        Transform::Perspective(None) => function("perspective", &[Token::Ident("none".to_owned())]),
        Transform::Perspective(Some(distance)) => function("perspective", &[px(distance.resolve(0.0))]),
        Transform::Matrix(_) | Transform::Mixed(_) => tokenize(&matrix(&transform.fixed_matrix())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::write_tokens;

    fn computed(syntax: &str, value: &str) -> Result<String, Flaw> {
        let length = |length: &Length| match length {
            Length::Em(n) => Some(LengthPercentage::Px(n * 10.0)),
            length => absolute(length, Viewport::screen(1000.0, 500.0)),
        };
        let stage = Stage { length: &length, dark: Some(false), current: None };
        let syntax = Syntax::parse(syntax).expect("a syntax");
        compute(&syntax, &tokenize(value).into(), &stage).map(|tokens| write_tokens(&tokens))
    }

    #[test]
    fn values_are_worked_out() {
        for (syntax, value, result) in [
            ("<length>", "14em", "140px"),
            ("<length>", "0", "0px"),
            ("<length>", "1in", "96px"),
            ("<length>#", "4em ,10vw", "40px, 100px"),
            ("<length>+", "4em 9px", "40px 9px"),
            ("<length-percentage>", "calc(3px - 2%)", "calc(-2% + 3px)"),
            ("<integer>", "calc(2.6 + 3.1)", "6"),
            ("<angle>", "400grad", "360deg"),
            ("<time>", "calc(1000ms + 1s)", "2s"),
            ("<resolution>", "calc(1dppx + 96dpi)", "2dppx"),
            ("<color>", "TOMATO", "rgb(255, 99, 71)"),
            ("<color>", "currentColor", "currentcolor"),
            ("<color>", "oklch(0.5 0.1 20)", "oklch(0.5 0.1 20)"),
            ("tomato | <color>", "tomato", "tomato"),
            ("<url>", "url('a')", "url(\"a\")"),
            ("*", " a  b", "a b"),
        ] {
            assert_eq!(computed(syntax, value).as_deref(), Ok(result), "{syntax} {value}");
        }
    }

    #[test]
    fn others_do_not_fit() {
        for (syntax, value) in [
            ("<length>", "10"),
            ("<length>", "10%"),
            ("<length>", "calc(5px + 10%)"),
            ("<length>+", "2px, 7px"),
            ("<length>#", "2px 7px"),
            ("<percentage>", "0"),
            ("<resolution>", "-5dpi"),
            ("<image>", "none"),
            ("<color>+", "yellow, blue"),
            ("<transform-function>", "scale()"),
            ("banana", "bAnAnA"),
            ("<custom-ident>", "default"),
            ("<length>+", ""),
        ] {
            assert_eq!(computed(syntax, value), Err(Flaw::Unfit), "{syntax} {value}");
        }
        assert_eq!(computed("<length>", "1rem"), Err(Flaw::Early));
    }

    #[test]
    fn values_are_mixed() {
        let mixed = |syntax: &str, a: &str, b: &str, how: How| {
            let syntax = Syntax::parse(syntax).expect("a syntax");
            let mixed = mix(&syntax, &tokenize(a), &tokenize(b), how, [Color::BLACK; 2]);
            mixed.map(|tokens| write_tokens(&tokens))
        };
        let half = How::Between(0.5);
        for (syntax, a, b, how, result) in [
            ("<length>", "0px", "10px", half, Some("5px")),
            ("<length-percentage>", "10%", "10px", half, Some("calc(5% + 5px)")),
            ("<length>#", "0px, 4px", "10px, 8px", half, Some("5px, 6px")),
            ("<length>+", "0px", "10px 8px", half, None),
            ("<integer>", "0", "5", half, Some("3")),
            ("<number> | <length>", "1", "2px", half, None),
            ("<color>", "rgb(0, 0, 0)", "rgb(200, 100, 0)", half, Some("rgb(100, 50, 0)")),
            ("<transform-list>", "scale(2)", "scale(4)", half, Some("scale(3)")),
            ("<transform-list>", "scale(2)", "scale(4)", How::Accumulate, Some("scale(5)")),
            ("<transform-list>", "scale(2)", "rotate(4deg)", How::Add, Some("scale(2) rotate(4deg)")),
            ("a | b", "a", "b", half, None),
            ("*", "1", "2", half, None),
        ] {
            assert_eq!(mixed(syntax, a, b, how).as_deref(), result, "{syntax} {a} {b}");
        }
    }
}
