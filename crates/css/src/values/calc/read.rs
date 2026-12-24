//! Reading math functions into calculation trees.

use super::{
    ANGLE, Calc, FLEX, FREQUENCY, Hint, LENGTH, MAX_DEPTH, MathFn, PERCENT, RESOLUTION, Rounding, TIME, Type,
    finite, is_math_function, simplify,
};
use crate::syntax::{Cursor, Token};
use crate::values::Length;

/// Reads a length or percentage, or a math function for one.
pub fn parse_length(cursor: &mut Cursor) -> Option<Length> {
    parse_length_with(cursor, Hint::Length)
}

/// Reads a length without percentages, as `border-width` wants.
pub fn parse_length_strict(cursor: &mut Cursor) -> Option<Length> {
    parse_length_with(cursor, Hint::None)
}

fn parse_length_with(cursor: &mut Cursor, hint: Hint) -> Option<Length> {
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, hint)?;
    if !ty.is(LENGTH) {
        return None;
    }
    let calc = simplify(calc, hint);
    *cursor = ahead;
    Some(match calc {
        Calc::Length(length) => {
            let value = plain_value(&length);
            if value.is_finite() && value >= 0.0 {
                length
            } else {
                // Negative and non-finite results are clamped where the property wants them.
                Length::Calc(Calc::Length(length).into())
            }
        }
        other => Length::Calc(other.into()),
    })
}

/// Reads a plain number, or a math function for one.
pub fn parse_number(cursor: &mut Cursor) -> Option<f32> {
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, Hint::None)?;
    if !ty.is_number() {
        return None;
    }
    let Calc::Number(n) = simplify(calc, Hint::None) else { return None };
    *cursor = ahead;
    Some(finite(n))
}

/// Reads a number, or a percentage as a part of one.
pub fn share(cursor: &mut Cursor) -> Option<f32> {
    match cursor.peek()? {
        Token::Number(n) => {
            let n = *n;
            cursor.next();
            return Some(n);
        }
        Token::Percentage(percent) => {
            let percent = *percent;
            cursor.next();
            return Some(percent / 100.0);
        }
        _ => {}
    }
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, Hint::Percent)?;
    let calc = simplify(calc, Hint::Percent);
    let result = match calc {
        Calc::Number(n) if ty.is_number() => Some(finite(n)),
        Calc::Length(Length::Percent(p)) if ty.is_percent() => Some(finite(p / 100.0)),
        other if ty.is_percent() && only_percent_values(&other) => {
            Some(finite(other.compute(&plain_value) / 100.0))
        }
        _ => None,
    };
    if result.is_some() {
        *cursor = ahead;
    }
    result
}

fn plain_value(length: &Length) -> f32 {
    match *length {
        Length::Px(n)
        | Length::Em(n)
        | Length::Rem(n)
        | Length::Font(n, _)
        | Length::RootFont(n, _)
        | Length::Vw(n)
        | Length::Vh(n)
        | Length::Vmin(n)
        | Length::Vmax(n)
        | Length::Vi(n)
        | Length::Vb(n)
        | Length::Viewport(n, _)
        | Length::Percent(n) => n,
        Length::Calc(_) => 0.0,
    }
}

fn only_percent_values(calc: &Calc) -> bool {
    match calc {
        Calc::Number(_) | Calc::Length(Length::Percent(_)) => true,
        Calc::Length(_) => false,
        Calc::Angle(_) | Calc::Time(_) | Calc::Frequency(_) | Calc::Resolution(_) | Calc::Flex(_) => true,
        Calc::Sum(list) | Calc::Product(list) => list.iter().all(only_percent_values),
        Calc::Negate(inner) | Calc::Invert(inner) | Calc::Scale(_, inner) => only_percent_values(inner),
        Calc::Call(_, args) => args.iter().all(only_percent_values),
    }
}

/// Reads an angle, in radians.
pub fn parse_angle(cursor: &mut Cursor) -> Option<f32> {
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, Hint::None)?;
    if !ty.is(ANGLE) {
        return None;
    }
    let calc = simplify(calc, Hint::None);
    let Calc::Angle(degrees) = calc else { return None };
    *cursor = ahead;
    let degrees = if degrees.is_finite() { degrees } else { 0.0 };
    Some(degrees.to_radians())
}

/// Reads a time, in milliseconds.
pub fn parse_time(cursor: &mut Cursor) -> Option<f64> {
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, Hint::None)?;
    if !ty.is(TIME) {
        return None;
    }
    let calc = simplify(calc, Hint::None);
    let Calc::Time(seconds) = calc else { return None };
    *cursor = ahead;
    Some(f64::from(finite(seconds)) * 1000.0)
}

/// Reads a resolution, in dots per CSS pixel.
pub fn parse_resolution(cursor: &mut Cursor) -> Option<f32> {
    if let Some(Token::Dimension(n, unit)) = cursor.peek() {
        let dppx = resolution_dppx(unit)?;
        let n = *n;
        cursor.next();
        return Some(n * dppx);
    }
    let mut ahead = *cursor;
    let (calc, ty) = math(&mut ahead, Hint::None)?;
    if !ty.is(RESOLUTION) {
        return None;
    }
    let calc = simplify(calc, Hint::None);
    let Calc::Resolution(dppx) = calc else { return None };
    *cursor = ahead;
    Some(if dppx.is_finite() {
        dppx.max(0.0)
    } else if dppx.is_nan() || dppx.is_sign_negative() {
        0.0
    } else {
        finite(dppx)
    })
}

/// How percentages are typed where a property needs a single value.
pub(crate) fn math_hint(property: &str) -> Hint {
    if property.contains("color")
        || matches!(property, "background" | "border" | "fill" | "stroke" | "outline")
    {
        return Hint::Percent;
    }
    match property {
        "opacity"
        | "shape-image-threshold"
        | "fill-opacity"
        | "stroke-opacity"
        | "flood-opacity"
        | "stop-opacity"
        | "scale"
        | "font-width"
        | "font-stretch" => Hint::Percent,
        "line-height" => Hint::Length,
        _ => Hint::None,
    }
}

/// How percentages are typed when serializing a property's specified value.
pub(crate) fn property_hint(property: &str) -> Hint {
    match property {
        "opacity"
        | "shape-image-threshold"
        | "fill-opacity"
        | "stroke-opacity"
        | "flood-opacity"
        | "stop-opacity"
        | "scale"
        | "font-width"
        | "font-stretch" => Hint::Percent,
        _ => Hint::Length,
    }
}

/// Reads a math function at the cursor, with the given percent typing.
fn math(cursor: &mut Cursor, hint: Hint) -> Option<(Calc, Type)> {
    let mut ahead = *cursor;
    let Token::Function(name) = ahead.next()? else { return None };
    if !is_math_function(name) {
        return None;
    }
    let body = ahead.block(&Token::CloseParen);
    let result = function(name, body, hint, 0)?;
    *cursor = ahead;
    Some(result)
}

/// The type of an already read calculation.
pub(super) fn tree_type(calc: &Calc, hint: Hint) -> Option<Type> {
    Some(match calc {
        Calc::Number(_) => Type::empty(),
        Calc::Length(Length::Percent(_)) => match hint {
            Hint::Length => Type::of(LENGTH),
            Hint::Percent => Type::of(PERCENT),
            Hint::None => return None,
        },
        Calc::Length(_) => Type::of(LENGTH),
        Calc::Angle(_) => Type::of(ANGLE),
        Calc::Time(_) => Type::of(TIME),
        Calc::Frequency(_) => Type::of(FREQUENCY),
        Calc::Resolution(_) => Type::of(RESOLUTION),
        Calc::Flex(_) => Type::of(FLEX),
        Calc::Sum(list) | Calc::Product(list) => {
            let (first, rest) = list.split_first()?;
            let mut total = tree_type(first, hint)?;
            let is_sum = matches!(calc, Calc::Sum(_));
            for item in rest {
                let ty = tree_type(item, hint)?;
                total = if is_sum { total.add(ty)? } else { total.multiply(ty)? };
            }
            total
        }
        Calc::Negate(inner) | Calc::Scale(_, inner) => tree_type(inner, hint)?,
        Calc::Invert(inner) => tree_type(inner, hint)?.invert(),
        Calc::Call(function, args) => call_type(*function, args, hint)?,
    })
}

fn call_type(function: MathFn, args: &[Calc], hint: Hint) -> Option<Type> {
    Some(match function {
        MathFn::Sign
        | MathFn::Sqrt
        | MathFn::Pow
        | MathFn::Exp
        | MathFn::Log
        | MathFn::Sin
        | MathFn::Cos
        | MathFn::Tan
        | MathFn::Progress { .. }
        | MathFn::SiblingIndex
        | MathFn::SiblingCount => Type::empty(),
        MathFn::Asin | MathFn::Acos | MathFn::Atan | MathFn::Atan2 => Type::of(ANGLE),
        MathFn::Abs => tree_type(args.first()?, hint)?,
        MathFn::Min
        | MathFn::Max
        | MathFn::Clamp
        | MathFn::Round(_)
        | MathFn::Mod
        | MathFn::Rem
        | MathFn::Hypot => {
            let (first, rest) = args.split_first()?;
            let mut total = tree_type(first, hint)?;
            for item in rest {
                total = total.add(tree_type(item, hint)?)?;
            }
            total
        }
    })
}

/// Reads comma-separated calculations and their common type.
fn arguments(parts: Vec<Cursor>, hint: Hint, depth: usize) -> Option<(Vec<Calc>, Option<Type>)> {
    let mut arguments = Vec::with_capacity(parts.len());
    let mut total: Option<Type> = None;
    for part in parts {
        let (calc, ty) = sum(part, hint, depth)?;
        total = Some(match total {
            None => ty,
            Some(known) => known.add(ty)?,
        });
        arguments.push(calc);
    }
    Some((arguments, total))
}

fn function(name: &str, mut body: Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let mut strategy = None;
    let mut no_clamp = false;
    if lower == "round" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && let Some(how) = rounding(word)
        {
            strategy = Some(how);
            body.next();
            body.skip_whitespace();
            if !body.eat(&Token::Comma) {
                return None;
            }
        }
    } else if lower == "progress" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && word.eq_ignore_ascii_case("no-clamp")
        {
            no_clamp = true;
            body.next();
            body.skip_whitespace();
        }
    }
    let parts = body.split_commas();
    match lower.as_str() {
        "calc" | "-webkit-calc" => {
            if parts.len() != 1 {
                return None;
            }
            let part = parts.into_iter().next()?;
            sum(part, hint, depth + 1)
        }
        "min" | "max" => {
            let (arguments, total) = arguments(parts, hint, depth + 1)?;
            let total = total?;
            if arguments.is_empty() {
                return None;
            }
            let function = if lower == "min" { MathFn::Min } else { MathFn::Max };
            Some((Calc::Call(function, arguments), total))
        }
        "clamp" => {
            if parts.len() != 3 {
                return None;
            }
            let mut arguments: [Option<Calc>; 3] = [None, None, None];
            let mut total: Option<Type> = None;
            for (slot, part) in arguments.iter_mut().zip(parts) {
                let mut part = part;
                part.trim();
                let is_none =
                    matches!(part.tokens(), [Token::Ident(word)] if word.eq_ignore_ascii_case("none"));
                if is_none {
                    *slot = None;
                    continue;
                }
                let (calc, ty) = sum(part, hint, depth + 1)?;
                total = Some(match total {
                    None => ty,
                    Some(known) => known.add(ty)?,
                });
                *slot = Some(calc);
            }
            let total = total?;
            let [least, value, most] = arguments;
            let value = value?;
            Some(match (least, most) {
                (None, None) => (value, total),
                (None, Some(most)) => (Calc::Call(MathFn::Min, vec![value, most]), total),
                (Some(least), None) => (Calc::Call(MathFn::Max, vec![least, value]), total),
                (Some(least), Some(most)) => (Calc::Call(MathFn::Clamp, vec![least, value, most]), total),
            })
        }
        "round" | "mod" | "rem" => {
            let (mut arguments, total) = arguments(parts, hint, depth + 1)?;
            let total = total?;
            if lower == "round" {
                if arguments.len() == 1 {
                    if !total.is_number() {
                        return None;
                    }
                    arguments.push(Calc::Number(1.0));
                } else if arguments.len() != 2 {
                    return None;
                }
                let how = strategy.unwrap_or(Rounding::Nearest);
                Some((Calc::Call(MathFn::Round(how), arguments), total))
            } else {
                if arguments.len() != 2 {
                    return None;
                }
                let function = if lower == "mod" { MathFn::Mod } else { MathFn::Rem };
                Some((Calc::Call(function, arguments), total))
            }
        }
        "abs" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            Some((Calc::Call(MathFn::Abs, vec![calc]), ty))
        }
        "sign" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, _) = sum(part, hint, depth + 1)?;
            Some((Calc::Call(MathFn::Sign, vec![calc]), Type::empty()))
        }
        "hypot" => {
            let (arguments, total) = arguments(parts, hint, depth + 1)?;
            let total = total?;
            if arguments.is_empty() {
                return None;
            }
            Some((Calc::Call(MathFn::Hypot, arguments), total))
        }
        "sqrt" | "exp" | "log" => {
            let count = parts.len();
            if (lower == "log" && !(count == 1 || count == 2)) || (lower != "log" && count != 1) {
                return None;
            }
            let (arguments, total) = arguments(parts, hint, depth + 1)?;
            if !total.is_some_and(Type::is_number) {
                return None;
            }
            let function = match lower.as_str() {
                "sqrt" => MathFn::Sqrt,
                "exp" => MathFn::Exp,
                _ => MathFn::Log,
            };
            Some((Calc::Call(function, arguments), Type::empty()))
        }
        "pow" => {
            let [first, second] = <[Cursor; 2]>::try_from(parts).ok()?;
            let (first, first_ty) = sum(first, hint, depth + 1)?;
            let (second, second_ty) = sum(second, hint, depth + 1)?;
            if !first_ty.is_number() || !second_ty.is_number() {
                return None;
            }
            Some((Calc::Call(MathFn::Pow, vec![first, second]), Type::empty()))
        }
        "sin" | "cos" | "tan" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            if !(ty.is_number() || ty.is(ANGLE)) {
                return None;
            }
            let function = match lower.as_str() {
                "sin" => MathFn::Sin,
                "cos" => MathFn::Cos,
                _ => MathFn::Tan,
            };
            Some((Calc::Call(function, vec![calc]), Type::empty()))
        }
        "asin" | "acos" | "atan" => {
            let [part] = <[Cursor; 1]>::try_from(parts).ok()?;
            let (calc, ty) = sum(part, hint, depth + 1)?;
            if !ty.is_number() {
                return None;
            }
            let function = match lower.as_str() {
                "asin" => MathFn::Asin,
                "acos" => MathFn::Acos,
                _ => MathFn::Atan,
            };
            Some((Calc::Call(function, vec![calc]), Type::of(ANGLE)))
        }
        "atan2" => {
            let [first, second] = <[Cursor; 2]>::try_from(parts).ok()?;
            let (first, first_ty) = sum(first, hint, depth + 1)?;
            let (second, second_ty) = sum(second, hint, depth + 1)?;
            if !first_ty.add(second_ty)?.is_supported() {
                return None;
            }
            Some((Calc::Call(MathFn::Atan2, vec![first, second]), Type::of(ANGLE)))
        }
        "progress" => {
            if parts.len() != 3 {
                return None;
            }
            let (arguments, total) = arguments(parts, hint, depth + 1)?;
            if !total?.is_supported() {
                return None;
            }
            Some((Calc::Call(MathFn::Progress { no_clamp }, arguments), Type::empty()))
        }
        "sibling-index" | "sibling-count" => {
            let [mut part] = <[Cursor; 1]>::try_from(parts).ok()?;
            part.trim();
            if !part.is_empty() {
                return None;
            }
            let function = if lower == "sibling-index" { MathFn::SiblingIndex } else { MathFn::SiblingCount };
            Some((Calc::Call(function, Vec::new()), Type::empty()))
        }
        _ => None,
    }
}

fn rounding(word: &str) -> Option<Rounding> {
    Some(match word.to_ascii_lowercase().as_str() {
        "nearest" => Rounding::Nearest,
        "up" => Rounding::Up,
        "down" => Rounding::Down,
        "to-zero" => Rounding::ToZero,
        _ => return None,
    })
}

/// Reads one math function from its body, for serializing specified values.
pub(super) fn parse_function(name: &str, body: &[Token], hint: Hint) -> Option<Calc> {
    let mut cursor = Cursor::new(body);
    cursor.trim();
    function(name, cursor, hint, 0).map(|(calc, _)| calc)
}

/// `a + b - c`. The operators need white space around them.
fn sum(mut cursor: Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    cursor.skip_whitespace();
    let (first, mut total) = product(&mut cursor, hint, depth)?;
    let mut terms = vec![first];
    loop {
        let spaced = cursor.skip_whitespace();
        let negative = match cursor.next() {
            None => break,
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            Some(_) => return None,
        };
        if !spaced || !cursor.skip_whitespace() {
            return None;
        }
        let (term, term_ty) = product(&mut cursor, hint, depth)?;
        total = total.add(term_ty)?;
        terms.push(if negative { Calc::Negate(Box::new(term)) } else { term });
    }
    let calc = if terms.len() == 1 { terms.pop()? } else { Calc::Sum(terms) };
    Some((calc, total))
}

/// `a * b / c`.
fn product(cursor: &mut Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    let (first, mut total) = value(cursor, hint, depth)?;
    let mut factors = vec![first];
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divide = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.skip_whitespace();
        let (factor, factor_ty) = value(&mut ahead, hint, depth)?;
        total = if divide { total.multiply(factor_ty.invert())? } else { total.multiply(factor_ty)? };
        factors.push(if divide { Calc::Invert(Box::new(factor)) } else { factor });
        *cursor = ahead;
    }
    let calc = if factors.len() == 1 { factors.pop()? } else { Calc::Product(factors) };
    Some((calc, total))
}

fn value(cursor: &mut Cursor, hint: Hint, depth: usize) -> Option<(Calc, Type)> {
    if depth > MAX_DEPTH {
        return None;
    }
    match cursor.peek()? {
        Token::Number(n) => {
            let n = *n;
            cursor.next();
            Some((Calc::Number(n), Type::empty()))
        }
        Token::Percentage(percent) => {
            let percent = *percent;
            let ty = match hint {
                Hint::None => return None,
                Hint::Length => Type::of(LENGTH),
                Hint::Percent => Type::of(PERCENT),
            };
            cursor.next();
            Some((Calc::Length(Length::Percent(percent)), ty))
        }
        Token::OpenParen => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            sum(body, hint, depth + 1)
        }
        Token::Function(name) => {
            let name = name.clone();
            cursor.next();
            function(&name, cursor.block(&Token::CloseParen), hint, depth + 1)
        }
        Token::Ident(word) => {
            let n = match word.to_ascii_lowercase().as_str() {
                "pi" => std::f32::consts::PI,
                "e" => std::f32::consts::E,
                "infinity" => f32::INFINITY,
                "-infinity" => f32::NEG_INFINITY,
                "nan" => f32::NAN,
                _ => return None,
            };
            cursor.next();
            Some((Calc::Number(n), Type::empty()))
        }
        Token::Dimension(_, _) => dimension(cursor),
        _ => None,
    }
}

fn dimension(cursor: &mut Cursor) -> Option<(Calc, Type)> {
    let (n, unit) = match cursor.peek()? {
        Token::Dimension(n, unit) => (*n, unit.clone()),
        _ => return None,
    };
    if let Some(degrees) = angle_degrees(&unit) {
        cursor.next();
        return Some((Calc::Angle(n * degrees), Type::of(ANGLE)));
    }
    if let Some(seconds) = time_seconds(&unit) {
        cursor.next();
        return Some((Calc::Time(n * seconds), Type::of(TIME)));
    }
    if let Some(dppx) = resolution_dppx(&unit) {
        cursor.next();
        return Some((Calc::Resolution(n * dppx), Type::of(RESOLUTION)));
    }
    if unit == "fr" {
        cursor.next();
        return Some((Calc::Flex(n), Type::of(FLEX)));
    }
    if unit == "hz" {
        cursor.next();
        return Some((Calc::Frequency(n), Type::of(FREQUENCY)));
    }
    if unit == "khz" {
        cursor.next();
        return Some((Calc::Frequency(n * 1000.0), Type::of(FREQUENCY)));
    }
    let length = super::super::property::simple_length(cursor)?;
    Some((Calc::Length(length), Type::of(LENGTH)))
}

fn angle_degrees(unit: &str) -> Option<f32> {
    Some(match unit {
        "deg" => 1.0,
        "grad" => 0.9,
        "turn" => 360.0,
        "rad" => 1.0f32.to_degrees(),
        _ => return None,
    })
}

fn time_seconds(unit: &str) -> Option<f32> {
    Some(match unit {
        "s" => 1.0,
        "ms" => 0.001,
        _ => return None,
    })
}

fn resolution_dppx(unit: &str) -> Option<f32> {
    Some(match unit {
        "x" | "dppx" => 1.0,
        "dpi" => 1.0 / 96.0,
        "dpcm" => 2.54 / 96.0,
        _ => return None,
    })
}

/// An angle in radians, which is also what `sin()` makes of a plain number.
pub fn angle(n: f32, unit: &str) -> Option<f32> {
    Some(match unit {
        "deg" => n.to_radians(),
        "grad" => (n * 0.9).to_radians(),
        "turn" => n * std::f32::consts::TAU,
        "rad" => n,
        _ => return None,
    })
}

/// Replaces every math function that results in a plain number, angle, time,
/// resolution or flex by its value. Lengths stay trees, which their properties
/// read themselves.
pub(crate) fn resolve_math_tokens(
    tokens: &[Token],
    hint: Hint,
    resolve: &dyn Fn(&Length) -> f32,
    check_only: bool,
    siblings: [u32; 2],
) -> Option<Vec<Token>> {
    resolve_tokens(tokens, hint, resolve, check_only, siblings, 0)
}

fn resolve_tokens(
    tokens: &[Token],
    hint: Hint,
    resolve: &dyn Fn(&Length) -> f32,
    check_only: bool,
    siblings: [u32; 2],
    depth: usize,
) -> Option<Vec<Token>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let leaf = |length: &Length| match *length {
        Length::Percent(p) if hint == Hint::Percent => p,
        _ => resolve(length),
    };
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::with_capacity(tokens.len());
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else {
            out.push(token.clone());
            continue;
        };
        let body = cursor.block(&Token::CloseParen);
        if !is_math_function(name) {
            out.push(token.clone());
            out.extend(resolve_tokens(body.tokens(), hint, resolve, check_only, siblings, depth + 1)?);
            out.push(Token::CloseParen);
            continue;
        }
        let mut trimmed = body;
        trimmed.trim();
        let (calc, ty) = function(name, trimmed, hint, depth + 1)?;
        if ty.is(LENGTH) {
            out.push(token.clone());
            out.extend(body.tokens().iter().cloned());
            out.push(Token::CloseParen);
            continue;
        }
        let calc = calc.substitute_siblings(siblings[0], siblings[1]);
        let calc = simplify(calc, hint);
        let mut value = calc.compute(&leaf);
        if check_only && value == 0.0 {
            value = 1.0;
        }
        let replacement = if ty.is_number() {
            Some(Token::Number(finite(value)))
        } else if ty.is(ANGLE) {
            Some(Token::Dimension(finite(value), "deg".to_owned()))
        } else if ty.is(TIME) {
            Some(Token::Dimension(finite(value), "s".to_owned()))
        } else if ty.is(RESOLUTION) {
            Some(Token::Dimension(finite(value), "dppx".to_owned()))
        } else if ty.is(FLEX) {
            Some(Token::Dimension(finite(value), "fr".to_owned()))
        } else if ty.is_percent() {
            Some(Token::Percentage(finite(value)))
        } else {
            None
        };
        out.push(replacement?);
    }
    Some(out)
}
