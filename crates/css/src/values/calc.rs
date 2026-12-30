//! Math functions: <https://drafts.csswg.org/css-values/#math>
//!
//! Numbers are worked out while parsing. Lengths stay a tree until every unit
//! in it is known, which for percentages is during layout.

use super::Length;
use super::anchor::AnchorFunction;
use crate::syntax::{Cursor, Token};

/// How deeply math functions and parentheses may nest.
const MAX_DEPTH: usize = 32;

/// An expression whose result is a length.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Length(Length),
    Sum(Vec<Calc>),
    Scale(f32, Box<Calc>),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Abs(Box<Calc>),
    Round(Rounding, Box<[Calc; 2]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    ToZero,
    /// `mod()`, with the sign of the divisor.
    Mod,
    /// `rem()`, with the sign of the dividend.
    Rem,
}

impl From<Length> for Calc {
    fn from(length: Length) -> Self {
        match length {
            Length::Calc(calc) => (*calc).clone(),
            length => Self::Length(length),
        }
    }
}

impl Calc {
    /// Replaces every leaf.
    pub fn map(&self, leaf: &impl Fn(&Length) -> Length) -> Self {
        let all = |list: &[Self]| list.iter().map(|c| c.map(leaf)).collect();
        match self {
            Self::Length(length) => match leaf(length) {
                Length::Calc(inner) => (*inner).clone(),
                length => Self::Length(length),
            },
            Self::Sum(list) => Self::Sum(all(list)),
            Self::Min(list) => Self::Min(all(list)),
            Self::Max(list) => Self::Max(all(list)),
            Self::Scale(factor, inner) => Self::Scale(*factor, Box::new(inner.map(leaf))),
            Self::Abs(inner) => Self::Abs(Box::new(inner.map(leaf))),
            Self::Round(how, pair) => Self::Round(*how, Box::new([pair[0].map(leaf), pair[1].map(leaf)])),
        }
    }

    /// The same for something this many times as large, once it is computed.
    pub fn zoomed(&self, by: f32) -> Self {
        self.map(&|leaf| match leaf {
            Length::Px(px) => Length::Px(px * by),
            Length::Anchor(function) => Length::Anchor(function.zoomed(by).into()),
            other => other.clone(),
        })
    }

    pub fn has_percentage(&self) -> bool {
        !self.all(&|length| !matches!(length, Length::Percent(_) | Length::Anchor(_)))
    }

    pub fn has_anchor(&self) -> bool {
        !self.all(&|length| !matches!(length, Length::Anchor(_)))
    }

    /// Whether it has percentages and nothing else.
    pub fn is_percentage(&self) -> bool {
        self.all(&|length| matches!(length, Length::Percent(_)))
    }

    /// Whether something is true for every leaf.
    fn all(&self, is_so: &impl Fn(&Length) -> bool) -> bool {
        let all = |list: &[Self]| list.iter().all(|calc| calc.all(is_so));
        match self {
            Self::Length(length) => is_so(length),
            Self::Sum(list) | Self::Min(list) | Self::Max(list) => all(list),
            Self::Scale(_, inner) | Self::Abs(inner) => inner.all(is_so),
            Self::Round(_, pair) => all(&pair[..]),
        }
    }

    /// Whether some part is not a number, which makes all of it zero.
    pub fn is_nan(&self) -> bool {
        match self {
            Self::Length(_) => false,
            Self::Sum(list) | Self::Min(list) | Self::Max(list) => list.iter().any(Self::is_nan),
            Self::Scale(factor, inner) => factor.is_nan() || inner.is_nan(),
            Self::Abs(inner) => inner.is_nan(),
            Self::Round(_, pair) => pair.iter().any(Self::is_nan),
        }
    }

    /// The result in pixels, given what each leaf comes to.
    pub fn evaluate(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        finite(self.compute(leaf))
    }

    /// The same, but it may not be finite.
    pub fn compute(&self, leaf: &impl Fn(&Length) -> f32) -> f32 {
        let all = |list: &[Self]| list.iter().map(|c| c.compute(leaf)).collect::<Vec<_>>();
        match self {
            Self::Length(length) => leaf(length),
            Self::Sum(list) => all(list).iter().sum(),
            Self::Scale(factor, inner) => factor * inner.compute(leaf),
            Self::Min(list) => all(list).into_iter().fold(f32::INFINITY, f32::min),
            Self::Max(list) => all(list).into_iter().fold(f32::NEG_INFINITY, f32::max),
            Self::Abs(inner) => inner.compute(leaf).abs(),
            Self::Round(how, pair) => round(*how, pair[0].compute(leaf), pair[1].compute(leaf)),
        }
    }
}

/// Overflow and division by zero must not spread through layout.
pub fn finite(value: f32) -> f32 {
    if value.is_nan() { 0.0 } else { value.clamp(-1e9, 1e9) }
}

fn round(how: Rounding, value: f32, step: f32) -> f32 {
    match how {
        Rounding::Nearest => (value / step + 0.5).floor() * step,
        Rounding::Up => (value / step).ceil() * step,
        Rounding::Down => (value / step).floor() * step,
        Rounding::ToZero => (value / step).trunc() * step,
        Rounding::Mod => value - (value / step).floor() * step,
        Rounding::Rem => value % step,
    }
}

/// What a math function came to.
enum Term {
    Number(f32),
    /// In radians, until consumed by an angle-valued property or a function
    /// such as sin() that returns a dimensionless number.
    Angle(f32),
    Length(Calc),
}

/// Reads a math function that results in a length or percentage.
pub fn parse_length(cursor: &mut Cursor) -> Option<Length> {
    match parse(cursor)? {
        Term::Length(Calc::Length(length)) => Some(length),
        Term::Length(calc) => Some(Length::Calc(calc.into())),
        Term::Number(_) | Term::Angle(_) => None,
    }
}

/// Reads a math function that results in a plain number.
pub fn parse_number(cursor: &mut Cursor) -> Option<f32> {
    match parse(cursor)? {
        Term::Number(n) => Some(finite(n)),
        Term::Length(_) | Term::Angle(_) => None,
    }
}

pub fn parse_angle(cursor: &mut Cursor) -> Option<f32> {
    match parse(cursor)? {
        Term::Angle(n) => Some(finite(n)),
        Term::Length(_) | Term::Number(_) => None,
    }
}

/// Reads a number, or a percentage as a part of one. Either can be a math
/// function.
pub fn share(cursor: &mut Cursor) -> Option<f32> {
    let share = match cursor.peek()? {
        Token::Number(n) => *n,
        Token::Percentage(percent) => percent / 100.0,
        _ => {
            return match parse(cursor)? {
                Term::Number(n) => Some(finite(n)),
                Term::Angle(_) => None,
                Term::Length(calc) => {
                    let is_share = |length: &Length| matches!(length, Length::Percent(_));
                    let part = |length: &Length| match length {
                        Length::Percent(percent) => percent / 100.0,
                        _ => 0.0,
                    };
                    calc.all(&is_share).then(|| calc.evaluate(&part))
                }
            };
        }
    };
    cursor.next();
    Some(share)
}

/// Replaces every `sign()` of a length by its result, which only an element
/// knows. `None` if one of them is wrong.
pub fn with_signs(tokens: &[Token], result: &dyn Fn(&Length) -> f32) -> Option<Vec<Token>> {
    replace_signs(tokens, result, 0)
}

const MATH: [&str; 22] = [
    "calc",
    "-webkit-calc",
    "min",
    "max",
    "clamp",
    "hypot",
    "abs",
    "sign",
    "round",
    "mod",
    "rem",
    "sqrt",
    "pow",
    "exp",
    "log",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
];

/// Whether what is in a function is worked out, or replaced by something else.
pub fn is_calculated(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    MATH.contains(&&*name) || matches!(&*name, "var" | "env" | "attr")
}

/// Whether there is a `sign()` of a percentage where only lengths can be parts
/// of something: in functions other than those for math, or anywhere if `all`.
pub fn has_loose_sign(tokens: &[Token], all: bool) -> bool {
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else { continue };
        let name = name.to_ascii_lowercase();
        let body = cursor.block(&Token::CloseParen).tokens();
        let is_loose = match &*name {
            "sign" => all && body.iter().any(|token| matches!(token, Token::Percentage(_))),
            _ => false,
        };
        if is_loose || has_loose_sign(body, all || !MATH.contains(&&*name)) {
            return true;
        }
    }
    false
}

fn replace_signs(tokens: &[Token], result: &dyn Fn(&Length) -> f32, depth: usize) -> Option<Vec<Token>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut cursor = Cursor::new(tokens);
    let mut out = Vec::with_capacity(tokens.len());
    while let Some(token) = cursor.next() {
        if !matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("sign")) {
            out.push(token.clone());
            continue;
        }
        let mut body = replace_signs(cursor.block(&Token::CloseParen).tokens(), result, depth + 1)?;
        // Known gap: there are no containers yet, and without one these are
        // parts of the window.
        for token in &mut body {
            if let Token::Dimension(_, unit) = token
                && let Some(side) = unit.strip_prefix("cq")
            {
                *unit = format!("v{side}");
            }
        }
        let sign = match sum(Cursor::new(&body), 1)? {
            Term::Number(n) | Term::Angle(n) => n,
            Term::Length(calc) => {
                let is_part = |length: &Length| matches!(length, Length::Percent(_));
                // Known gap: what these are parts of is only known in layout.
                if calc.has_percentage() && !calc.all(&is_part) {
                    return None;
                }
                result(&Length::Calc(calc.into()))
            }
        };
        out.push(Token::Number(if sign == 0.0 || sign.is_nan() { 0.0 } else { sign.signum() }));
    }
    Some(out)
}

/// Reads a math function, or leaves the cursor where it was.
fn parse(cursor: &mut Cursor) -> Option<Term> {
    let mut ahead = *cursor;
    let Token::Function(name) = ahead.next()? else { return None };
    let term = function(name, ahead.block(&Token::CloseParen), 0)?;
    *cursor = ahead;
    Some(term)
}

fn function(name: &str, mut body: Cursor, depth: usize) -> Option<Term> {
    if depth > MAX_DEPTH {
        return None;
    }
    if matches!(name, "anchor" | "anchor-size") {
        let function = AnchorFunction::parse(name, body)?;
        return Some(Term::Length(Calc::Length(Length::Anchor(function.into()))));
    }
    let mut how = Rounding::Nearest;
    if name == "round" {
        body.skip_whitespace();
        if let Some(Token::Ident(word)) = body.peek()
            && let Some(rounding) = rounding(word)
        {
            how = rounding;
            body.next();
            body.skip_whitespace();
            if !body.eat(&Token::Comma) {
                return None;
            }
        }
    }
    let mut arguments =
        body.split_commas().into_iter().map(|c| sum(c, depth + 1)).collect::<Option<Vec<_>>>()?;
    let count = arguments.len();
    match name {
        "calc" | "-webkit-calc" if count == 1 => arguments.pop(),
        "min" | "max" | "hypot" => combine(name, arguments),
        // A maximum below the minimum loses to it.
        "clamp" if count == 3 => {
            let highest = arguments.pop()?;
            let value = combine("min", vec![arguments.pop()?, highest])?;
            combine("max", vec![arguments.pop()?, value])
        }
        "abs" => match arguments.pop().filter(|_| count == 1)? {
            Term::Number(n) => Some(Term::Number(n.abs())),
            Term::Angle(n) => Some(Term::Angle(n.abs())),
            Term::Length(calc) => Some(Term::Length(Calc::Abs(Box::new(calc)))),
        },
        "round" | "mod" | "rem" => {
            let how = match name {
                "mod" => Rounding::Mod,
                "rem" => Rounding::Rem,
                _ => how,
            };
            if name == "round" && count == 1 {
                arguments.push(Term::Number(1.0));
            }
            match <[Term; 2]>::try_from(arguments).ok()? {
                [Term::Number(a), Term::Number(b)] => Some(Term::Number(round(how, a, b))),
                [Term::Angle(a), Term::Angle(b)] => Some(Term::Angle(round(how, a, b))),
                [Term::Length(a), Term::Length(b)] => Some(Term::Length(Calc::Round(how, Box::new([a, b])))),
                _ => None,
            }
        }
        _ => {
            let numbers = arguments.iter().map(|term| match term {
                Term::Number(n) => Some(*n),
                Term::Angle(n) if matches!(name, "sin" | "cos" | "tan" | "sign") => Some(*n),
                Term::Length(_) | Term::Angle(_) => None,
            });
            number_function(name, &numbers.collect::<Option<Vec<_>>>()?).map(Term::Number)
        }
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

fn number_function(name: &str, arguments: &[f32]) -> Option<f32> {
    Some(match (name, arguments) {
        ("sqrt", [n]) => n.sqrt(),
        ("pow", [n, power]) => n.powf(*power),
        ("exp", [n]) => n.exp(),
        ("log", [n]) => n.ln(),
        ("log", [n, base]) => n.log(*base),
        ("sin", [n]) => n.sin(),
        ("cos", [n]) => n.cos(),
        ("tan", [n]) => n.tan(),
        ("sign", [n]) if *n != 0.0 => n.signum(),
        ("sign", [_]) => 0.0,
        _ => return None,
    })
}

/// Joins arguments that must all be of the same type.
fn combine(name: &str, arguments: Vec<Term>) -> Option<Term> {
    let angles = matches!(arguments.first(), Some(Term::Angle(_)));
    let mut numbers = Vec::new();
    let mut lengths = Vec::new();
    for argument in arguments {
        match argument {
            Term::Number(n) if !angles => numbers.push(n),
            Term::Angle(n) if angles => numbers.push(n),
            Term::Length(calc) => lengths.push(calc),
            _ => return None,
        }
    }
    if lengths.is_empty() {
        let numbers = numbers.into_iter();
        let result = match name {
            "min" => numbers.fold(f32::INFINITY, f32::min),
            "max" => numbers.fold(f32::NEG_INFINITY, f32::max),
            _ => numbers.map(|n| n * n).sum::<f32>().sqrt(),
        };
        return Some(if angles { Term::Angle(result) } else { Term::Number(result) });
    }
    match name {
        _ if !numbers.is_empty() => None,
        "min" => Some(Term::Length(Calc::Min(lengths))),
        "max" => Some(Term::Length(Calc::Max(lengths))),
        _ => None,
    }
}

/// `a + b - c`. The operators need white space around them.
fn sum(mut cursor: Cursor, depth: usize) -> Option<Term> {
    cursor.skip_whitespace();
    let mut total = product(&mut cursor, depth)?;
    loop {
        let spaced = cursor.skip_whitespace();
        let negative = match cursor.next() {
            None => return Some(total),
            Some(Token::Delim('+')) => false,
            Some(Token::Delim('-')) => true,
            Some(_) => return None,
        };
        if !spaced || !cursor.skip_whitespace() {
            return None;
        }
        total = match (total, product(&mut cursor, depth)?) {
            (Term::Number(a), Term::Number(b)) => Term::Number(if negative { a - b } else { a + b }),
            (Term::Angle(a), Term::Angle(b)) => Term::Angle(if negative { a - b } else { a + b }),
            (Term::Length(a), Term::Length(b)) => {
                let b = if negative { Calc::Scale(-1.0, Box::new(b)) } else { b };
                Term::Length(match a {
                    Calc::Sum(mut list) => {
                        list.push(b);
                        Calc::Sum(list)
                    }
                    a => Calc::Sum(vec![a, b]),
                })
            }
            _ => return None,
        };
    }
}

/// `a * b / c`. A number scales a dimension; like angles cancel in a ratio.
fn product(cursor: &mut Cursor, depth: usize) -> Option<Term> {
    let mut result = value(cursor, depth)?;
    // Factors gather here, so that long products do not make deep trees.
    let mut factor = 1.0;
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        let divide = match ahead.next() {
            Some(Token::Delim('*')) => false,
            Some(Token::Delim('/')) => true,
            _ => break,
        };
        ahead.skip_whitespace();
        match (value(&mut ahead, depth)?, divide) {
            (Term::Number(n), false) => factor *= n,
            (Term::Number(n), true) => factor /= n,
            (Term::Angle(n), true) => {
                let Term::Angle(a) = result else { return None };
                result = Term::Number(a / n);
            }
            (Term::Angle(n), false) => {
                let Term::Number(a) = result else { return None };
                result = Term::Angle(a * n);
            }
            (Term::Length(length), false) => {
                let Term::Number(n) = result else { return None };
                factor *= n;
                result = Term::Length(length);
            }
            (Term::Length(_), true) => return None,
        }
        *cursor = ahead;
    }
    Some(match result {
        result if factor == 1.0 => result,
        Term::Number(n) => Term::Number(n * factor),
        Term::Angle(n) => Term::Angle(n * factor),
        Term::Length(length) => Term::Length(Calc::Scale(factor, Box::new(length))),
    })
}

fn value(cursor: &mut Cursor, depth: usize) -> Option<Term> {
    match cursor.peek()? {
        Token::Number(n) => {
            cursor.next();
            Some(Term::Number(*n))
        }
        Token::OpenParen => {
            cursor.next();
            let body = cursor.block(&Token::CloseParen);
            if depth > MAX_DEPTH { None } else { sum(body, depth + 1) }
        }
        Token::Function(name) => {
            cursor.next();
            function(name, cursor.block(&Token::CloseParen), depth + 1)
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
            Some(Term::Number(n))
        }
        Token::Dimension(n, unit) if angle(*n, unit).is_some() => {
            cursor.next();
            angle(*n, unit).map(Term::Angle)
        }
        _ => super::property::simple_length(cursor).map(|l| Term::Length(Calc::Length(l))),
    }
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
